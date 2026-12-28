//! The direct M2 pose evaluator's baked data: the `AnimationClip`s' keyframes from the same bake
//! walk, flattened per clip, graph node and bone. The evaluator (`benilla_world::rig_anim::pose`)
//! reproduces Bevy's `animate_targets` output exactly, so these must match the clips key for key.

use bevy::animation::animatable::Animatable;
use bevy::animation::graph::AnimationNodeIndex;
use bevy::prelude::*;

/// One channel's keyframes, normalized as `UnevenCore::new` does (stable sort by time, the first
/// sample at a time kept), so [`Self::sample`] matches the clip's curve. Empty: the clip does not
/// key the channel, and the joint keeps its value.
#[derive(Clone)]
pub struct PoseTrack<T> {
    times: Vec<f32>,
    values: Vec<T>,
}

// Manual: the derive would add a needless `T: Default` bound.
impl<T> Default for PoseTrack<T> {
    fn default() -> Self {
        Self {
            times: Vec::new(),
            values: Vec::new(),
        }
    }
}

impl<T: Animatable + Clone> PoseTrack<T> {
    /// Mirrors `keyframe_curve`: one key is a constant, and keys that dedup to fewer than two
    /// times are absent, since Bevy's constructor refuses them.
    pub fn new(keys: &[(f32, T)]) -> Self {
        match keys.len() {
            0 => Self::default(),
            1 => Self {
                times: vec![keys[0].0],
                values: vec![keys[0].1.clone()],
            },
            _ => {
                let mut sorted: Vec<(f32, T)> = keys.to_vec();
                sorted.sort_by(|(t0, _), (t1, _)| t0.total_cmp(t1));
                sorted.dedup_by_key(|(t, _)| *t);
                if sorted.len() < 2 {
                    return Self::default();
                }
                let (times, values) = sorted.into_iter().unzip();
                Self { times, values }
            }
        }
    }

    /// Sample at `t`, clamped into the key span, as Bevy's `uneven_interp` does.
    #[inline]
    pub fn sample(&self, t: f32) -> Option<T> {
        let times = &self.times;
        let len = times.len();
        if len == 0 {
            return None;
        }
        if len == 1 || t <= times[0] {
            return Some(self.values[0].clone());
        }
        let last = len - 1;
        if t >= times[last] {
            return Some(self.values[last].clone());
        }
        // `t` is strictly inside `(times[0], times[last])`, so `partition_point` lands in `1..=last`
        // with `times[i - 1] <= t < times[i]` and no `partial_cmp().unwrap()` branch.
        let i = times.partition_point(|&pt| pt <= t);
        let t0 = times[i - 1];
        if t == t0 {
            return Some(self.values[i - 1].clone());
        }
        let s = (t - t0) / (times[i] - t0);
        Some(T::interpolate(&self.values[i - 1], &self.values[i], s))
    }

    pub fn is_empty(&self) -> bool {
        self.times.is_empty()
    }
}

/// One bone's channels in one clip; a bone with no channel is left out.
#[derive(Clone)]
pub struct PoseBone {
    pub bone: u16,
    pub translation: PoseTrack<Vec3>,
    pub rotation: PoseTrack<Quat>,
    pub scale: PoseTrack<Vec3>,
}

/// One clip's keyed bones, ascending by bone index, which the evaluator's merge walk needs.
#[derive(Clone, Default)]
pub struct PoseClip {
    pub bones: Vec<PoseBone>,
}

impl PoseClip {
    /// Insert a bone in bone order, skipping one with no channel.
    pub fn push(&mut self, bone: PoseBone) {
        if bone.translation.is_empty() && bone.rotation.is_empty() && bone.scale.is_empty() {
            return;
        }
        let at = self.bones.partition_point(|b| b.bone <= bone.bone);
        self.bones.insert(at, bone);
    }

    /// Whether a key moves a bone off its rest: a translation other than the joint's rest offset, a
    /// rotation with any of `x`, `y`, `z` set (or a zero quaternion), or a scale other than one.
    /// Exact, with no tolerance: a clip whose every key is at rest gives every bone its bind local
    /// (with `x = y = z = 0` the rotation matrix is the identity whatever `w`, and interpolating
    /// such keys keeps `x = y = z = 0`), so it draws as the static mesh does, while any other key
    /// poses, however small.
    pub fn moves_bones(&self, skeleton: &crate::ModelSkeleton) -> bool {
        self.bones.iter().any(|b| {
            let rest = skeleton
                .joints
                .get(b.bone as usize)
                .map_or(Vec3::ZERO, |j| j.local_translation);
            b.translation.values.iter().any(|v| *v != rest)
                || b.rotation
                    .values
                    .iter()
                    .any(|q| q.xyz() != Vec3::ZERO || q.w == 0.0)
                || b.scale.values.iter().any(|v| *v != Vec3::ONE)
        })
    }
}

/// One graph node: the [`PoseClip`] it plays and its mask bits, which skip a bone whose mask
/// groups they intersect. Every node's weight is 1.0, so none is stored.
#[derive(Clone, Copy)]
pub struct PoseNode {
    pub clip: u32,
    pub mask: u64,
    /// A masked node's targeted subtree root: the lowest bone index with `mask` clear, 0 for the
    /// unmasked base. A bone reached by two masked nodes takes the larger root (the nearer key
    /// bone, whose primary sequence `0x82b270` reads at `0x82b280`).
    pub mask_root: u16,
}

/// A model's baked pose source, filled beside the `AnimationGraph` it mirrors.
#[derive(Clone, Default)]
pub struct PoseSource {
    /// The pose twin of each built clip (sequence clips in build order, then the grip clip).
    pub clips: Vec<PoseClip>,
    /// Dense by `AnimationNodeIndex::index()`; `None` for the root/unused slots.
    pub nodes: Vec<Option<PoseNode>>,
    /// Dense by `AnimationNodeIndex::index()`; `u32::MAX` for non-base/unused slots. Gives
    /// `playing_seq` an O(1) lookup from base clip node to M2 `seq_index`.
    pub node_seq: Vec<u32>,
    /// Per bone: the mask-group bits it belongs to (the `add_target_to_mask_group` calls).
    pub bone_masks: Vec<u64>,
    /// Present key bones `(key_bone_id, skeleton_bone)` for `key_bone_id < 35` (`0x756f80`).
    pub key_bones: Vec<(u8, u16)>,
}

impl PoseSource {
    /// Record `node` as playing `clip` under `mask`; call it beside each `graph.add_clip*`.
    pub fn set_node(&mut self, node: AnimationNodeIndex, clip: u32, mask: u64) {
        let i = node.index();
        if self.nodes.len() <= i {
            self.nodes.resize(i + 1, None);
        }
        let mask_root = if mask == 0 {
            0
        } else {
            self.bone_masks
                .iter()
                .position(|&m| m & mask == 0)
                .map_or(u16::MAX, |b| b as u16)
        };
        self.nodes[i] = Some(PoseNode {
            clip,
            mask,
            mask_root,
        });
    }

    /// Record `node` as the base clip for M2 `seq_index`.
    pub fn set_node_seq(&mut self, node: AnimationNodeIndex, seq_index: usize) {
        let i = node.index();
        if self.node_seq.len() <= i {
            self.node_seq.resize(i + 1, u32::MAX);
        }
        self.node_seq[i] = seq_index as u32;
    }

    /// O(1) lookup of M2 `seq_index` for a base clip graph node.
    #[inline]
    pub fn seq_for_node(&self, node: AnimationNodeIndex) -> Option<usize> {
        self.node_seq
            .get(node.index())
            .copied()
            .filter(|&s| s != u32::MAX)
            .map(|s| s as usize)
    }

    /// The [`PoseNode`] for a graph node, if the evaluator knows it.
    #[inline]
    pub fn node(&self, node: AnimationNodeIndex) -> Option<PoseNode> {
        self.nodes.get(node.index()).copied().flatten()
    }

    /// The skeleton bone index for M2 `KeyBoneID` `key_bone_id` (`0..35`), if the model carries it.
    #[inline]
    pub fn key_bone(&self, key_bone_id: u8) -> Option<u16> {
        self.key_bones
            .iter()
            .find_map(|&(k, b)| (k == key_bone_id).then_some(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::animation::animation_curves::AnimatableKeyframeCurve;
    use bevy::math::curve::Curve;

    /// A clip moves a bone only where a key leaves the bone's rest, by any amount: its rest offset
    /// for a translation (the joint's `local_translation`, which the bake adds to the file's
    /// delta), no axis for a rotation, one for a scale. 12340 samples such keys too, but they give the
    /// bind pose.
    #[test]
    fn a_clip_moves_a_bone_only_where_a_key_leaves_its_rest() {
        let rest = Vec3::new(0.0, 1.5, 0.2);
        let skeleton = crate::ModelSkeleton {
            joints: vec![crate::ModelJoint {
                parent: -1,
                local_translation: rest,
                billboard: None,
                parent_arm: None,
            }],
            ..Default::default()
        };
        let clip =
            |translation: &[(f32, Vec3)], rotation: &[(f32, Quat)], scale: &[(f32, Vec3)]| {
                let mut c = PoseClip::default();
                c.push(PoseBone {
                    bone: 0,
                    translation: PoseTrack::new(translation),
                    rotation: PoseTrack::new(rotation),
                    scale: PoseTrack::new(scale),
                });
                c
            };
        let rests = clip(
            &[(0.0, rest), (0.5, rest)],
            &[(0.0, Quat::IDENTITY), (0.5, -Quat::IDENTITY)],
            &[(0.0, Vec3::ONE)],
        );
        assert!(
            !rests.moves_bones(&skeleton),
            "keys at the rest pose move nothing"
        );
        assert!(
            clip(&[(0.0, rest + Vec3::new(0.0, -0.186, 0.0))], &[], &[]).moves_bones(&skeleton),
            "a translation off the rest offset moves the bone"
        );
        assert!(
            !clip(&[(0.0, Vec3::ZERO)], &[], &[]).moves_bones(&crate::ModelSkeleton::default()),
            "…measured from the bone's own rest: a bone missing from the skeleton rests at zero"
        );
        assert!(
            clip(&[], &[(0.0, Quat::from_rotation_z(0.5))], &[]).moves_bones(&skeleton),
            "a rotation off the identity moves the bone"
        );
        assert!(
            clip(&[], &[], &[(0.0, Vec3::splat(1.1))]).moves_bones(&skeleton),
            "a scale off one moves the bone"
        );
        // No tolerance: 0.01 rad is a `w` of 0.9999875, inside the old 1e-4 band, and a turn of
        // 0.6° that 12340 draws.
        assert!(
            clip(&[], &[(0.0, Quat::from_rotation_z(0.01))], &[]).moves_bones(&skeleton),
            "a small rotation moves the bone"
        );
        assert!(
            clip(&[(0.0, rest + Vec3::new(0.0, 0.0, 1.0e-5))], &[], &[]).moves_bones(&skeleton),
            "a small translation moves the bone"
        );
        assert!(
            clip(&[], &[], &[(0.0, Vec3::new(1.0, 1.0, 1.00001))]).moves_bones(&skeleton),
            "a small scale moves the bone"
        );
        assert!(
            !clip(&[], &[(0.0, Quat::from_xyzw(0.0, 0.0, 0.0, 0.99999994))], &[])
                .moves_bones(&skeleton),
            "a rotation with no axis is the identity whatever its `w`, as the basis change leaves it"
        );
    }

    #[test]
    fn track_matches_the_bevy_keyframe_curve() {
        let vkeys = [
            (0.1, Vec3::new(1.0, 2.0, 3.0)),
            (0.35, Vec3::new(-2.0, 0.5, 4.0)),
            (0.4, Vec3::new(0.0, 1.0, 0.0)),
            (1.2, Vec3::new(5.0, -1.0, 2.0)),
        ];
        let track = PoseTrack::new(&vkeys);
        let curve = AnimatableKeyframeCurve::new(vkeys).unwrap();
        for i in 0..=1400 {
            let t = -0.1 + i as f32 * 0.001;
            assert_eq!(
                track.sample(t).unwrap(),
                curve.sample_clamped(t),
                "Vec3 diverges at t={t}"
            );
        }

        let qkeys = [
            (0.0, Quat::from_rotation_y(0.3)),
            (0.25, Quat::from_rotation_x(1.4)),
            // A >90° step, exercising slerp's shortest-path sign handling.
            (0.6, Quat::from_axis_angle(Vec3::new(0.6, 0.8, 0.0), 2.9)),
        ];
        let track = PoseTrack::new(&qkeys);
        let curve = AnimatableKeyframeCurve::new(qkeys).unwrap();
        for i in 0..=800 {
            let t = -0.05 + i as f32 * 0.001;
            assert_eq!(
                track.sample(t).unwrap(),
                curve.sample_clamped(t),
                "Quat diverges at t={t}"
            );
        }
    }

    #[test]
    fn presence_and_dedup_mirror_the_curve_constructor() {
        assert!(PoseTrack::<Vec3>::new(&[]).sample(0.5).is_none());

        let single = PoseTrack::new(&[(0.7, Vec3::X)]);
        for t in [-1.0, 0.0, 0.7, 3.0] {
            assert_eq!(single.sample(t), Some(Vec3::X));
        }

        let dup = PoseTrack::new(&[
            (0.0, Vec3::X),
            (0.5, Vec3::Y),
            (0.5, Vec3::Z),
            (1.0, Vec3::X),
        ]);
        let curve = AnimatableKeyframeCurve::new([
            (0.0, Vec3::X),
            (0.5, Vec3::Y),
            (0.5, Vec3::Z),
            (1.0, Vec3::X),
        ])
        .unwrap();
        for i in 0..=1000 {
            let t = i as f32 * 0.001;
            assert_eq!(dup.sample(t).unwrap(), curve.sample_clamped(t), "t={t}");
        }

        // Two keys at one time: Bevy's constructor fails, so the channel is absent.
        assert!(PoseTrack::new(&[(0.5, Vec3::X), (0.5, Vec3::Y)])
            .sample(0.5)
            .is_none());
    }

    #[test]
    fn clip_bones_stay_sorted() {
        let bone = |i: u16| PoseBone {
            bone: i,
            translation: PoseTrack::new(&[(0.0, Vec3::X)]),
            rotation: PoseTrack::default(),
            scale: PoseTrack::default(),
        };
        let mut clip = PoseClip::default();
        for i in [3u16, 1, 2, 7, 0] {
            clip.push(bone(i));
        }
        clip.push(PoseBone {
            bone: 5,
            translation: PoseTrack::default(),
            rotation: PoseTrack::default(),
            scale: PoseTrack::default(),
        });
        let order: Vec<u16> = clip.bones.iter().map(|b| b.bone).collect();
        assert_eq!(
            order,
            vec![0, 1, 2, 3, 7],
            "sorted; the empty bone 5 dropped"
        );
    }
}
