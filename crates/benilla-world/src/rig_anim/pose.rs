//! The M2 pose evaluator: poses each rig from its [`AnimPlayer`] and the baked [`PoseSource`]
//! using 12340's per-bone two-slot smoothstep blend (`0x82f0f0`, `0x828680`).

use std::ops::DerefMut;

use benilla_assets::{ModelAnimations, ModelSkeleton, PoseLerp, PoseSource};
use bevy::app::AnimationSystems;
use bevy::math::Affine3A;
use bevy::prelude::*;
use bevy::transform::TransformSystems;

use super::player::{advance_anim_clock, AnimClock, AnimPlayer, EvaluatedBone};
use super::AnimParked;
use crate::vis_chain::VisChainOnly;

/// A rig's pose buffer, one local per bone in skeleton order, on the [`AnimPlayer`]'s entity;
/// writers raise [`Self::pose_dirty`], and `compose` folds the locals into model space.
#[derive(Component)]
pub struct RigPose {
    /// The model frame: the holder, its conform node or a mounted rider's seat anchor.
    pub joints_root: Entity,
    /// Per-bone local TRS, in skeleton order.
    pub locals: Vec<Transform>,
    /// Per-bone model-space affines, `flags & 0x7` arm included; the anchors are seated from these.
    pub model: Vec<Affine3A>,
    pub parents: Vec<i16>,
    /// The bone's billboard flag (`0x08/0x10/0x20/0x40`), faced to the camera by the world pass.
    pub(crate) kinds: Vec<Option<benilla_formats::BillboardKind>>,
    /// Bone flags `0x1/0x2/0x4`: how the parent matrix is rebuilt from the model root.
    pub(crate) arms: Vec<Option<benilla_formats::ParentArm>>,
    /// Bind-pose local translations, the pivots the arm preserves; `locals` hold the animated ones.
    pub(crate) binds: Vec<Vec3>,
    pub(crate) has_billboard: bool,
    /// A bone billboards or carries a parent arm, so the world pass's override walk runs.
    pub(crate) has_special: bool,
    /// Consumer anchors by bone, children of [`Self::joints_root`], re-seated by the animate.
    pub anchors: Vec<(u16, Entity)>,
    /// `locals` changed since the last animate; starts raised so the bind pose is written.
    pub pose_dirty: bool,
    /// The frame the last animate posed the bones from: a moved one re-poses the skin even when
    /// `pose_dirty` is clear. `None` while no animate reaches the model: made since, unlinked or parked.
    pub(crate) last_root: Option<Affine3A>,
    /// Out of the scene's animate list: no frame pass poses it (`0x821a20` walks linked models
    /// only), whether or not it has parked.
    pub(crate) unlinked: bool,
    /// The camera of the scene the rig stands in, whose facing its billboard bones take: a model
    /// frame walks its own scene with its own camera (`0x95ff39`); `None` for the world's.
    pub view: Option<Entity>,
}

impl RigPose {
    /// The rig at bind pose, composed; anchors come from [`Self::anchor_for`].
    pub fn new(joints_root: Entity, skeleton: &ModelSkeleton) -> Self {
        let locals: Vec<Transform> = skeleton
            .joints
            .iter()
            .map(|j| Transform::from_translation(j.local_translation))
            .collect();
        let mut rig = Self {
            joints_root,
            model: vec![Affine3A::IDENTITY; locals.len()],
            locals,
            parents: skeleton.joints.iter().map(|j| j.parent).collect(),
            kinds: skeleton.joints.iter().map(|j| j.billboard).collect(),
            arms: skeleton.joints.iter().map(|j| j.parent_arm).collect(),
            binds: skeleton
                .joints
                .iter()
                .map(|j| j.local_translation)
                .collect(),
            has_billboard: skeleton.joints.iter().any(|j| j.billboard.is_some()),
            has_special: skeleton
                .joints
                .iter()
                .any(|j| j.billboard.is_some() || j.parent_arm.is_some()),
            anchors: Vec::new(),
            pose_dirty: true,
            last_root: None,
            unlinked: false,
            view: None,
        };
        rig.compose();
        rig
    }

    /// The rig posed from `player` as it stands at `now_ms`: a key that falls as its model is made
    /// animates it then (`0x830dc0` at `0x83110b`).
    pub fn posed_from(mut self, player: &AnimPlayer, anims: &ModelAnimations, now_ms: i64) -> Self {
        pose_one(player, anims, now_ms, &mut &mut self);
        self.compose();
        self
    }

    /// Fold `locals` into `model`, the `flags & 0x7` arm included since the anchors are seated
    /// from it; a model frame is a similarity, so this agrees with the world pass's arm. M2 bones
    /// are parent-sorted; a malformed child whose parent follows it composes from the root.
    pub(crate) fn compose(&mut self) {
        for i in 0..self.locals.len() {
            let local = self.locals[i].compute_affine();
            let parent = match usize::try_from(self.parents[i]).ok().filter(|&p| p < i) {
                Some(p) => self.model[p],
                None => Affine3A::IDENTITY,
            };
            self.model[i] = match self.arms[i] {
                Some(arm) => crate::billboard::parent_arm_matrix(
                    arm,
                    parent,
                    Affine3A::IDENTITY,
                    self.binds[i],
                ),
                None => parent,
            } * local;
        }
    }

    /// Take the rig off the frame's pose passes, or back on with its pose due.
    pub fn set_unlinked(rig: &mut Mut<Self>, unlinked: bool) {
        if rig.unlinked != unlinked {
            let rig = rig.bypass_change_detection();
            rig.unlinked = unlinked;
            rig.pose_dirty |= !unlinked;
            // No animate reaches it now, so nothing it posed answers for a key (`0x830ddf`).
            rig.last_root = None;
        }
    }

    /// Whether `bone` is `root` or descends from it in this rig's hierarchy.
    pub fn in_bone_subtree(&self, bone: u16, root: u16) -> bool {
        in_rig_subtree(&self.parents, usize::from(bone), usize::from(root))
    }

    /// Whether `bone` faces the camera or is rebuilt from the model's root, or hangs from one that
    /// is: it stands where the animate puts it, off its parent's product.
    pub fn rebuilt(&self, bone: u16) -> bool {
        (0..self.parents.len())
            .filter(|&b| self.kinds[b].is_some() || self.arms[b].is_some())
            .any(|b| in_rig_subtree(&self.parents, usize::from(bone), b))
    }

    /// `bone`'s model-space pivot at bind pose: the bind translations summed up its chain.
    pub fn bind_pivot(&self, bone: u16) -> Option<Vec3> {
        let mut at = usize::from(bone);
        let mut pivot = *self.binds.get(at)?;
        // Parent-sorted, so a walk ends; the bound guards a malformed loop.
        for _ in 0..self.binds.len() {
            match usize::try_from(self.parents[at]).ok().filter(|&p| p < at) {
                Some(p) => {
                    pivot += self.binds[p];
                    at = p;
                }
                None => break,
            }
        }
        Some(pivot)
    }

    /// For a rig drawn by an off-world camera (a portrait booth): drops the billboard kinds, which
    /// the world pass would face to the `WorldCamera`; the camera-free parent arms stay.
    pub fn without_camera_billboards(mut self) -> Self {
        self.kinds.iter_mut().for_each(|k| *k = None);
        self.has_billboard = false;
        self.has_special = self.arms.iter().any(Option::is_some);
        self
    }

    /// The anchor entity for `bone`, spawned on first demand at the current composed pose under
    /// [`Self::joints_root`]; `rig` is the [`RigPose`] holder.
    pub fn anchor_for(
        &mut self,
        commands: &mut Commands,
        rig: Entity,
        bone: u16,
    ) -> Option<Entity> {
        if let Some(&(_, anchor)) = self.anchors.iter().find(|&&(b, _)| b == bone) {
            return Some(anchor);
        }
        let m = self.model.get(bone as usize)?;
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        // Chain-only visibility: the anchor draws nothing, but its subtree inherits the hide.
        let anchor = commands
            .spawn((
                Transform {
                    translation,
                    rotation,
                    scale,
                },
                Visibility::default(),
                RigAnchor { rig, bone },
            ))
            .vis_chain_only()
            .id();
        commands.entity(self.joints_root).add_child(anchor);
        self.anchors.push((bone, anchor));
        if self.has_special {
            // The next animate seats it, a rebuilt bone's place being its own.
            self.pose_dirty = true;
        }
        Some(anchor)
    }

    /// The world point `offset` under `bone` at the composed pose, without an anchor entity; it
    /// skips the camera billboard, which no attachment point or event marker sits on.
    pub fn posed_point(
        &self,
        root_global: &GlobalTransform,
        bone: u16,
        offset: Vec3,
    ) -> Option<Vec3> {
        let m = self.model.get(bone as usize)?;
        Some(
            root_global
                .affine()
                .transform_point3(m.transform_point3(offset)),
        )
    }
}

/// On every consumer anchor: the rig and bone it stands for. The body twist's model-frame walk
/// splices through it (a mounted rider's chain crosses the mount's seat bone).
#[derive(Component)]
pub struct RigAnchor {
    /// The rig holder, the entity carrying [`RigPose`].
    pub rig: Entity,
    pub bone: u16,
}

/// On a rig's `joints_root` inside another rig's anchor subtree (a rider's seat anchor under the
/// mount's attachment-0 anchor): the animate poses the rig after the one it hangs on.
#[derive(Component)]
pub struct RigFrame(pub Entity);

/// Whether `bone` is `root` or descends from `root` in `parents`.
fn in_rig_subtree(parents: &[i16], mut bone: usize, root: usize) -> bool {
    for _ in 0..parents.len() {
        if bone == root {
            return true;
        }
        match parents
            .get(bone)
            .copied()
            .and_then(|p| usize::try_from(p).ok())
            .filter(|&p| p < bone)
        {
            Some(p) => bone = p,
            None => return false,
        }
    }
    false
}

/// Step every live player's clocks (freeze shift, outgoing expiration, vehicle key-bone ride
/// resume) even on rigs without a [`RigPose`] or parked rigs (`0x82f0f0`).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub fn step_anim_players(
    clock: Res<AnimClock>,
    // A model frame's scene that stands gets no time advance (`0x81c9c0` is its frame's update
    // alone, `0x960313`), until [`super::resume_scene`] moves its clocks on.
    mut players: Query<(&mut AnimPlayer, Option<&ModelAnimations>), Without<super::SceneStopped>>,
) {
    let now_ms = clock.now_ms;
    players.par_iter_mut().for_each(|(mut player, anims)| {
        let p = player.bypass_change_detection();
        p.step_clocks(now_ms);
        if let Some(anims) = anims {
            p.resume_vehicle_rides(anims, &clock);
        }
    });
}

/// Pose every live rig from its [`AnimPlayer`] and [`PoseSource`] (`0x82f0f0`).
///
/// A rig of a model frame's standing scene poses at the time its scene stood
/// ([`super::SceneStopped`]): 12340 poses a frame's models at their scene's time, which stands
/// while the frame is hidden and is zero in a round portrait (`0x6196bb`, never advanced).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub fn evaluate_rig_poses(
    clock: Res<AnimClock>,
    mut rigs: Query<
        (
            &AnimPlayer,
            &ModelAnimations,
            &mut RigPose,
            Option<&super::SceneStopped>,
        ),
        Without<AnimParked>,
    >,
) {
    let now_ms = clock.now_ms;
    rigs.par_iter_mut()
        .for_each(|(player, anims, mut rig, stopped)| {
            if rig.unlinked {
                return;
            }
            let at = stopped.map_or(now_ms, super::SceneStopped::since_ms);
            pose_one(player, anims, at, &mut rig);
        });
}

/// Pose one rig from its [`AnimPlayer`] at `now_ms` (`0x82f0f0`, `0x828680`).
pub(super) fn pose_one(
    player: &AnimPlayer,
    anims: &ModelAnimations,
    now_ms: i64,
    rig: &mut impl DerefMut<Target = RigPose>,
) {
    let src = &anims.pose;
    let armed = player.armed_bones();
    if armed.is_empty() || rig.locals.is_empty() {
        return;
    }

    // Fast path: only bone 0 is armed (doodads, GameObjects, spell effects, mounts, idle units).
    // Every bone inherits bone 0's current, outgoing and blend weight directly.
    if armed.len() == 1 && armed[0].0 == 0 {
        let state = &armed[0].1;
        let Some(cur_idx) = state.current.clip else {
            return;
        };
        let Some(cur_clip) = src.clips.get(usize::from(cur_idx)) else {
            return;
        };
        let cur_t = state.current.sample_time_secs(now_ms);
        let remaining = state.blend_end_ms - now_ms;
        let out_info = state
            .outgoing
            .clip
            .filter(|_| remaining > 0)
            .and_then(|out_idx| {
                let out_ms = state.outgoing.sample_outgoing_ms(now_ms);
                let cur_ms = state.current.sample_time_ms(now_ms);
                if out_idx == cur_idx && out_ms == cur_ms {
                    return None;
                }
                let w = super::player::smoothstep_weight(
                    remaining,
                    state.inv_blend_ms,
                    state.amplitude,
                );
                (w > 0.0)
                    .then(|| {
                        src.clips
                            .get(usize::from(out_idx))
                            .map(|c| (c, out_ms as f32 / 1000.0, w))
                    })
                    .flatten()
            });

        rig.pose_dirty = true;
        match out_info {
            None => {
                for pb in &cur_clip.bones {
                    let Some(tf) = rig.locals.get_mut(usize::from(pb.bone)) else {
                        continue;
                    };
                    if let Some(v) = pb.translation.sample(cur_t) {
                        tf.translation = v;
                    }
                    if let Some(v) = pb.rotation.sample(cur_t) {
                        tf.rotation = v;
                    }
                    if let Some(v) = pb.scale.sample(cur_t) {
                        tf.scale = v;
                    }
                }
            }
            Some((out_clip, out_t, w)) => {
                blend_two_clips(cur_clip, cur_t, out_clip, out_t, w, rig);
            }
        }
        return;
    }

    // General path: multiple bones armed (upper-body swing, sheath arms, closed hands, vehicles).
    thread_local! {
        static EVAL: std::cell::RefCell<Vec<EvaluatedBone>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    EVAL.with(|cell| {
        let mut eval = cell.borrow_mut();
        player.evaluate_bones(&rig.parents, now_ms, &mut eval);
        pose_from_evaluated(src, &eval, rig);
    });
}

/// Merge-walk two bone-sorted clips across the whole skeleton, blending `current` toward
/// `outgoing` by `w` (`0x828680`). Unkeyed channels fall back to the bone's bind pose.
fn blend_two_clips(
    cur: &benilla_assets::PoseClip,
    cur_t: f32,
    out: &benilla_assets::PoseClip,
    out_t: f32,
    w: f32,
    rig: &mut RigPose,
) {
    let (mut ci, mut oi) = (0usize, 0usize);
    let (clen, olen) = (cur.bones.len(), out.bones.len());
    while ci < clen || oi < olen {
        let cb = cur.bones.get(ci).map(|b| b.bone);
        let ob = out.bones.get(oi).map(|b| b.bone);
        let (bone, cur_b, out_b) = match (cb, ob) {
            (Some(a), Some(b)) if a == b => {
                let res = (a, Some(&cur.bones[ci]), Some(&out.bones[oi]));
                ci += 1;
                oi += 1;
                res
            }
            (Some(a), Some(b)) if a < b => {
                let res = (a, Some(&cur.bones[ci]), None);
                ci += 1;
                res
            }
            (Some(a), None) => {
                let res = (a, Some(&cur.bones[ci]), None);
                ci += 1;
                res
            }
            (_, Some(b)) => {
                let res = (b, None, Some(&out.bones[oi]));
                oi += 1;
                res
            }
            (None, None) => break,
        };
        let bi = usize::from(bone);
        let Some(tf) = rig.locals.get_mut(bi) else {
            continue;
        };
        let bind_t = rig.binds[bi];
        sample_blended_bone(cur_b, cur_t, out_b, out_t, w, bind_t, tf);
    }
}

/// Pose each bone from its inherited [`EvaluatedBone`] (`0x82f0f0`, `0x828680`).
fn pose_from_evaluated(src: &PoseSource, eval: &[EvaluatedBone], rig: &mut RigPose) {
    rig.pose_dirty = true;
    for (bi, ev) in eval.iter().enumerate() {
        let bone = bi as u16;
        let cur_b = ev
            .current_clip
            .and_then(|c| src.clips.get(usize::from(c)))
            .and_then(|c| c.bone(bone));
        let cur_t = ev.current_time_ms as f32 / 1000.0;
        if ev.blend_weight > 0.0 {
            let out_b = ev
                .outgoing_clip
                .and_then(|c| src.clips.get(usize::from(c)))
                .and_then(|c| c.bone(bone));
            if cur_b.is_some() || out_b.is_some() {
                let out_t = ev.outgoing_time_ms as f32 / 1000.0;
                let bind_t = rig.binds[bi];
                sample_blended_bone(
                    cur_b,
                    cur_t,
                    out_b,
                    out_t,
                    ev.blend_weight,
                    bind_t,
                    &mut rig.locals[bi],
                );
            }
        } else if let Some(pb) = cur_b {
            let tf = &mut rig.locals[bi];
            if let Some(v) = pb.translation.sample(cur_t) {
                tf.translation = v;
            }
            if let Some(v) = pb.rotation.sample(cur_t) {
                tf.rotation = v;
            }
            if let Some(v) = pb.scale.sample(cur_t) {
                tf.scale = v;
            }
        }
    }
}

/// Sample one bone from `cur` and `out`, interpolating `cur` toward `out` by `w` (`0x828680`).
#[inline]
fn sample_blended_bone(
    cur: Option<&benilla_assets::PoseBone>,
    cur_t: f32,
    out: Option<&benilla_assets::PoseBone>,
    out_t: f32,
    w: f32,
    bind_t: Vec3,
    tf: &mut Transform,
) {
    let ct = cur.and_then(|b| b.translation.sample(cur_t));
    let ot = out.and_then(|b| b.translation.sample(out_t));
    if ct.is_some() || ot.is_some() {
        tf.translation = ct.unwrap_or(bind_t).lerp_pose(&ot.unwrap_or(bind_t), w);
    }
    let cr = cur.and_then(|b| b.rotation.sample(cur_t));
    let or = out.and_then(|b| b.rotation.sample(out_t));
    if cr.is_some() || or.is_some() {
        tf.rotation = cr
            .unwrap_or(Quat::IDENTITY)
            .lerp_pose(&or.unwrap_or(Quat::IDENTITY), w);
    }
    let cs = cur.and_then(|b| b.scale.sample(cur_t));
    let os = out.and_then(|b| b.scale.sample(out_t));
    if cs.is_some() || os.is_some() {
        tf.scale = cs
            .unwrap_or(Vec3::ONE)
            .lerp_pose(&os.unwrap_or(Vec3::ONE), w);
    }
}

/// Register the scene clock, player upkeep, and evaluator before the pose post-passes.
pub fn plugin(app: &mut App) {
    app.init_resource::<AnimClock>().add_systems(
        PostUpdate,
        (advance_anim_clock, step_anim_players, evaluate_rig_poses)
            .chain()
            // The scene's time advance (`0x81c9c0` at `0x79ac08`) ahead of the animate that samples
            // the bones off it (`0x821a20` at `0x79ac13`).
            .in_set(crate::schedule::WorldWork::Scene)
            .in_set(AnimationSystems)
            .before(TransformSystems::Propagate),
    );
}

#[cfg(test)]
mod tests {
    use benilla_assets::{AnimClip, ModelJoint, PoseBone, PoseClip, PoseTrack};

    use super::*;
    use crate::rig_anim::ArmParams;

    fn test_clip(anim_id: u16, duration: f32, blend_time: f32) -> AnimClip {
        AnimClip {
            anim_id,
            seq_index: anim_id as usize,
            looping: true,
            duration,
            move_speed: 0.0,
            blend_time,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        }
    }

    fn skeleton(parents: &[i16]) -> ModelSkeleton {
        ModelSkeleton {
            joints: parents
                .iter()
                .map(|&parent| ModelJoint {
                    parent,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    /// A rig of a standing frame scene poses at the time its scene stood, the world's at the
    /// world's time: 12340 poses a frame's models at their scene's time (`0x832260` reads it),
    /// which stands while the frame is hidden and is zero in a round portrait (`0x6196bb`).
    #[test]
    fn a_standing_scenes_rig_poses_at_the_time_it_stood() {
        let mut ramp = benilla_assets::PoseClip::default();
        ramp.push(benilla_assets::PoseBone {
            bone: 0,
            translation: benilla_assets::PoseTrack::new(&[
                (0.0, Vec3::ZERO),
                (2.0, Vec3::new(20.0, 0.0, 0.0)),
            ]),
            rotation: benilla_assets::PoseTrack::default(),
            scale: benilla_assets::PoseTrack::default(),
        });
        let mut clip = crate::rig_anim::scene_stop_test_clip(2.0);
        clip.seq_index = 0;
        let anims = ModelAnimations {
            clips: vec![clip],
            pose: std::sync::Arc::new(benilla_assets::PoseSource {
                clips: vec![ramp],
                bone_parents: vec![-1],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &anims.clips[0],
            crate::rig_anim::ArmParams::default(),
            &AnimClock::at(10_000),
        );
        let mut app = App::new();
        app.insert_resource(AnimClock::at(15_000))
            .add_systems(Update, evaluate_rig_poses);
        let sk = skeleton(&[-1]);
        let standing = app
            .world_mut()
            .spawn((
                anims.clone(),
                player.clone(),
                RigPose::new(Entity::PLACEHOLDER, &sk),
                crate::rig_anim::SceneStopped::at(std::time::Duration::from_millis(11_300)),
            ))
            .id();
        let running = app
            .world_mut()
            .spawn((
                anims.clone(),
                player.clone(),
                RigPose::new(Entity::PLACEHOLDER, &sk),
            ))
            .id();
        app.update();
        let x = |e: Entity| {
            app.world().get::<RigPose>(e).unwrap().locals[0]
                .translation
                .x
        };
        // Armed outside the walk, the sequence starts at 10,001 (`0x826bde`): the standing rig
        // is 1,299 ms in at 11,300, the running one 4,999 ms in at 15,000, 999 ms into its pass.
        assert!(
            (x(standing) - 12.99).abs() < 1e-3,
            "1.299 s in: {}",
            x(standing)
        );
        assert!(
            (x(running) - 9.99).abs() < 1e-3,
            "the world's 4.999 s, 0.999 s into its pass: {}",
            x(running)
        );
    }

    /// Two-slot smoothstep blend on bone 0 interpolates between current and outgoing poses with
    /// `(3 - 2t) * t * t`.
    #[test]
    fn smoothstep_blends_current_and_outgoing_poses() {
        let mut c0 = PoseClip::default();
        c0.push(PoseBone {
            bone: 0,
            translation: PoseTrack::new(&[(0.0, Vec3::ZERO)]),
            rotation: PoseTrack::default(),
            scale: PoseTrack::default(),
        });
        let mut c1 = PoseClip::default();
        c1.push(PoseBone {
            bone: 0,
            translation: PoseTrack::new(&[(0.0, Vec3::new(10.0, 0.0, 0.0))]),
            rotation: PoseTrack::default(),
            scale: PoseTrack::default(),
        });
        let anims = ModelAnimations {
            clips: vec![test_clip(0, 1.0, 0.2), test_clip(5, 1.0, 0.2)],
            pose: std::sync::Arc::new(PoseSource {
                clips: vec![c0, c1],
                bone_parents: vec![-1],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &anims.clips[0],
            ArmParams::default(),
            &AnimClock::at(100),
        );
        player.arm_bone(
            0,
            1,
            &anims.clips[1],
            ArmParams {
                blend: true,
                ..Default::default()
            },
            &AnimClock::at(200),
        );

        let mut rig = RigPose::new(Entity::PLACEHOLDER, &skeleton(&[-1]));
        // 50 ms into 200 ms blend: t = 0.75, smoothstep = 0.84375 toward outgoing (0) from current (10).
        // Result = lerp(10, 0, 0.84375) = 1.5625.
        pose_one(&player, &anims, 250, &mut &mut rig);
        assert!((rig.locals[0].translation.x - 1.5625).abs() < 1e-4);

        // 100 ms in: t = 0.5, smoothstep = 0.5 -> x = 5.0.
        pose_one(&player, &anims, 300, &mut &mut rig);
        assert!((rig.locals[0].translation.x - 5.0).abs() < 1e-4);

        // 200 ms in (blend end): x = 10.0.
        pose_one(&player, &anims, 400, &mut &mut rig);
        assert!((rig.locals[0].translation.x - 10.0).abs() < 1e-4);
    }

    /// Upper-body arm on bone 1 poses bones 1 and 2 while bone 0 and its other child (bone 3) keep
    /// the base pose.
    #[test]
    fn key_bone_arm_overrides_only_its_subtree() {
        let clip_at = |x: f32| {
            let mut c = PoseClip::default();
            for b in 0..4u16 {
                c.push(PoseBone {
                    bone: b,
                    translation: PoseTrack::new(&[(0.0, Vec3::new(x, 0.0, 0.0))]),
                    rotation: PoseTrack::default(),
                    scale: PoseTrack::default(),
                });
            }
            c
        };
        let parents = [-1, 0, 1, 0];
        let anims = ModelAnimations {
            clips: vec![test_clip(0, 1.0, 0.2), test_clip(16, 1.0, 0.2)],
            pose: std::sync::Arc::new(PoseSource {
                clips: vec![clip_at(1.0), clip_at(9.0)],
                bone_parents: parents.to_vec(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &anims.clips[0],
            ArmParams::default(),
            &AnimClock::at(100),
        );
        player.arm_bone(
            1,
            1,
            &anims.clips[1],
            ArmParams::default(),
            &AnimClock::at(100),
        );
        let mut rig = RigPose::new(Entity::PLACEHOLDER, &skeleton(&parents));
        pose_one(&player, &anims, 150, &mut &mut rig);
        assert_eq!(rig.locals[0].translation.x, 1.0);
        assert_eq!(rig.locals[1].translation.x, 9.0);
        assert_eq!(rig.locals[2].translation.x, 9.0);
        assert_eq!(rig.locals[3].translation.x, 1.0);
    }

    /// A ride loop on a vehicle key bone comes back after another passenger's one-shot and stops
    /// when its rider leaves (`0x7577e0`, `0x7479e0`).
    #[test]
    fn a_key_bones_ride_loop_lasts_until_its_rider_leaves() {
        let [a, b] = [1, 2].map(|i| Entity::from_raw_u32(i).unwrap());
        let mut loop_clip = test_clip(7, 1.0, 0.0);
        loop_clip.looping = true;
        let mut oneshot = test_clip(8, 0.5, 0.0);
        oneshot.looping = false;
        let mut loop2 = test_clip(9, 1.0, 0.0);
        loop2.looping = true;
        let anims = ModelAnimations {
            clips: vec![loop_clip, oneshot, loop2],
            ..Default::default()
        };
        let mut p = AnimPlayer::default();
        let clock = AnimClock::at(100);
        p.ride_vehicle_key_bone(a, 4, 1, 0, &anims.clips[0], &clock);
        assert_eq!(p.bone_clip(1), Some(0));
        // Another passenger's enter one-shot cuts it.
        p.play_vehicle_key_bone(1, 1, &anims.clips[1], &AnimClock::at(200));
        assert_eq!(p.bone_clip(1), Some(1));
        // Once finished at 800 ms, the ride loop comes back.
        p.resume_vehicle_rides(&anims, &AnimClock::at(800));
        assert_eq!(p.bone_clip(1), Some(0));
        // Second rider joins and leaves: bone stays claimed by `a`.
        p.ride_vehicle_key_bone(b, 4, 1, 2, &anims.clips[2], &AnimClock::at(900));
        p.end_vehicle_ride(b, &AnimClock::at(1000));
        assert_eq!(p.bone_clip(1), Some(2));
        // `a` leaves: bone clears.
        p.end_vehicle_ride(a, &AnimClock::at(1100));
        assert_eq!(p.bone_clip(1), None);
    }
}
