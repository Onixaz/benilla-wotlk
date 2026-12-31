//! The direct M2 pose evaluator's baked data: per-sequence bone keyframes and skeleton metadata
//! read by `benilla_world::rig_anim`.

use bevy::prelude::*;

/// The two mixes of a [`PoseTrack`] channel's value.
pub trait PoseLerp: Clone {
    /// From one key of a track to the next.
    fn lerp_keys(&self, next: &Self, s: f32) -> Self;
    /// From the current sequence's value to the outgoing one's.
    fn lerp_pose(&self, other: &Self, s: f32) -> Self;
}

/// A rotation between two keys of a track: the straight mix, normalised (`0x982630`), which takes
/// the keys' signs as authored and not the shorter arc.
#[inline]
pub(super) fn mix_rotation_keys(a: Quat, b: Quat, s: f32) -> Quat {
    let mixed = a + (b - a) * s;
    // Two opposite keys pass through zero, which has no direction to keep.
    if mixed.length_squared() > f32::EPSILON {
        mixed.normalize()
    } else {
        a
    }
}

impl PoseLerp for Vec3 {
    #[inline]
    fn lerp_keys(&self, next: &Self, s: f32) -> Self {
        self.lerp(*next, s)
    }

    #[inline]
    fn lerp_pose(&self, other: &Self, s: f32) -> Self {
        self.lerp(*other, s)
    }
}

impl PoseLerp for Quat {
    #[inline]
    fn lerp_keys(&self, next: &Self, s: f32) -> Self {
        mix_rotation_keys(*self, *next, s)
    }

    /// The shorter arc (`0x982460` at `0x8289c7`).
    #[inline]
    fn lerp_pose(&self, other: &Self, s: f32) -> Self {
        self.slerp(*other, s)
    }
}

/// One channel's keyframes, sorted by time with duplicates removed. Empty: the clip does not key
/// the channel, and the joint keeps its bind value.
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

impl<T: PoseLerp> PoseTrack<T> {
    /// Build a track from `(seconds, value)` keys: one key is a constant, and keys that dedup to
    /// fewer than two times are dropped.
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

    /// Sample at `t` seconds, clamped into the key span.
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
        Some(self.values[i - 1].lerp_keys(&self.values[i], s))
    }

    /// Sample at `ms` milliseconds, clamped into the key span.
    #[inline]
    pub fn sample_ms(&self, ms: u32) -> Option<T> {
        self.sample(ms as f32 / 1000.0)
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

    /// Look up `bone`'s tracks in O(log n) over the bone-sorted table.
    #[inline]
    pub fn bone(&self, bone: u16) -> Option<&PoseBone> {
        self.bones
            .binary_search_by_key(&bone, |b| b.bone)
            .ok()
            .map(|i| &self.bones[i])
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

/// A model's baked pose source, indexed directly by clip index into `ModelAnimations::clips`.
#[derive(Clone, Default)]
pub struct PoseSource {
    /// One pose clip per entry in `ModelAnimations::clips`, at the same index.
    pub clips: Vec<PoseClip>,
    /// Present key bones `(key_bone_id, skeleton_bone)` for `key_bone_id < 35` (`0x756f80`).
    pub key_bones: Vec<(u8, u16)>,
    /// Upper-body split bone: key-bone 4 (SpineLow), else 6 (Head).
    pub upper_bone: Option<u16>,
    /// Right and left arm roots (shoulder key bones 2/3 walked from hand attachments 1/2).
    pub arm_bones: Option<(u16, u16)>,
    /// Finger key bones `(right 8..=12, left 13..=17)` (`0x4e7700`).
    pub finger_bones: [Vec<u16>; 2],
    /// Parent bone index per skeleton bone (`-1` for root), for bone-subtree event filtering (`0x83104d`).
    pub bone_parents: Vec<i16>,
    /// `KeyBoneID` per skeleton bone (`-1` for none), for sequence completion eligibility (`0x82e7bb`).
    pub bone_key_ids: Vec<i16>,
}

impl PoseSource {
    /// The skeleton bone index for M2 `KeyBoneID` `key_bone_id` (`0..35`), if the model carries it.
    #[inline]
    pub fn key_bone(&self, key_bone_id: u8) -> Option<u16> {
        self.key_bones
            .iter()
            .find_map(|&(k, b)| (k == key_bone_id).then_some(b))
    }

    /// Whether `event_bone` passes 12340's bone filter for `bone_state` (`0x83104d`-`0x83108c`):
    /// bone 0 skips the filter; for a non-root bone state, an event passes if its bone's parent
    /// is `-1` (`0xffff`) or walking parent indices from `event_bone` reaches `bone_state`.
    #[inline]
    pub fn event_matches_bone(&self, bone_state: u16, event_bone: u16) -> bool {
        if bone_state == 0 {
            return true;
        }
        let Some(&first_parent) = self.bone_parents.get(usize::from(event_bone)) else {
            return false;
        };
        if first_parent < 0 {
            return true;
        }
        let mut parent = first_parent;
        for _ in 0..self.bone_parents.len() {
            if parent as u16 == bone_state {
                return true;
            }
            let Some(&next) = self
                .bone_parents
                .get(usize::try_from(parent).ok().unwrap_or(usize::MAX))
            else {
                return false;
            };
            if next < 0 {
                return false;
            }
            parent = next;
        }
        false
    }

    /// Whether `bone` is eligible to queue a sequence completion callback (`0x82e7bb`-`0x82e7c6`):
    /// bone 0, or any bone with a `KeyBoneID != -1`.
    #[inline]
    pub fn bone_has_completion(&self, bone: u16) -> bool {
        bone == 0
            || self
                .bone_key_ids
                .get(usize::from(bone))
                .is_some_and(|&k| k != -1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn track_interpolates_and_clamps_vectors_and_quats() {
        let vkeys = [
            (0.1, Vec3::new(1.0, 2.0, 3.0)),
            (0.35, Vec3::new(-2.0, 0.5, 4.0)),
            (0.4, Vec3::new(0.0, 1.0, 0.0)),
            (1.2, Vec3::new(5.0, -1.0, 2.0)),
        ];
        let track = PoseTrack::new(&vkeys);
        assert_eq!(track.sample(-0.1), Some(vkeys[0].1));
        assert_eq!(track.sample(0.1), Some(vkeys[0].1));
        assert_eq!(track.sample(1.5), Some(vkeys[3].1));
        let mid = track.sample(0.225).unwrap();
        assert!(mid.abs_diff_eq(vkeys[0].1.lerp(vkeys[1].1, 0.5), 1e-6));

        let qkeys = [
            (0.0, Quat::from_rotation_y(0.3)),
            (0.25, Quat::from_rotation_x(1.4)),
            // A step past 90°, where the straight mix and the arc part.
            (0.6, Quat::from_axis_angle(Vec3::new(0.6, 0.8, 0.0), 2.9)),
        ];
        let track = PoseTrack::new(&qkeys);
        assert_eq!(track.sample(-0.05), Some(qkeys[0].1));
        assert_eq!(track.sample(0.8), Some(qkeys[2].1));
        let qmid = track.sample(0.425).unwrap();
        assert!(qmid.dot(qkeys[1].1.slerp(qkeys[2].1, 0.5)).abs() > 0.99999);
        // Off the middle the straight mix (`0x982630`) lags the arc: a quarter of the way through
        // a 120° turn it stands at 27.8°, not 30°.
        let turn = [(0.0, Quat::IDENTITY), (1.0, Quat::from_rotation_y(2.0944))];
        let at = PoseTrack::new(&turn).sample(0.25).unwrap();
        assert!((at.to_axis_angle().1.to_degrees() - 27.8).abs() < 0.5);
        // The keys' signs are taken as authored: no shorter arc.
        let flipped = [(0.0, Quat::IDENTITY), (1.0, -Quat::from_rotation_y(0.2))];
        let at = PoseTrack::new(&flipped).sample(0.25).unwrap();
        assert!(at.angle_between(Quat::IDENTITY) < 0.1 && at.y < 0.0);
    }

    #[test]
    fn presence_and_dedup_handle_single_and_duplicate_keys() {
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
        // First key at 0.5 wins after dedup.
        assert_eq!(dup.sample(0.5), Some(Vec3::Y));
        assert!(dup
            .sample(0.25)
            .unwrap()
            .abs_diff_eq(Vec3::X.lerp(Vec3::Y, 0.5), 1e-6));

        // Two keys at one time dedup to one and drop.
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
