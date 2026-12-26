//! A rig's chain from its bones' locals to the world: the fold into model space, the `flags & 0x7`
//! arm included since the anchors are seated from it, and the chain from the rig's frame with the
//! billboard bones faced to the camera, rig-relative, with its palette rows. The arm runs in both,
//! each on its own chain, so it is not applied twice.

use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;

use crate::billboard::{billboard_basis, parent_arm_matrix};
use crate::rig_palette::{rig_rows_into, RigPalettes, RigSkin};

use super::RigPose;

/// The pose post-pass window: the locals writers after the evaluator, before the model compose.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PosePost;

/// Translate a composed rig-relative frame back into world space.
pub(super) fn shift(g: GlobalTransform, origin: Vec3) -> GlobalTransform {
    let mut a = g.affine();
    a.translation += bevy::math::Vec3A::from(origin);
    GlobalTransform::from(a)
}

/// One rig's chain and its replaced bones from `root_g`, the root frame `[model+0xfc]` (for a
/// rider, its seat anchor), passed translation-zeroed.
fn rig_worlds(
    rig: &RigPose,
    root_g: GlobalTransform,
    cam: Option<(Vec3, Vec3, Vec3)>,
) -> (Vec<GlobalTransform>, Vec<bool>) {
    let (mut worlds, mut touched) = (Vec::new(), Vec::new());
    rig_worlds_into(rig, root_g, cam, &mut worlds, &mut touched);
    (worlds, touched)
}

/// [`rig_worlds`] appended to `worlds` and `touched`, which the animate keeps across rigs
/// and frames: the rig's bone `i` lands at the lengths they had on entry, plus `i`.
fn rig_worlds_into(
    rig: &RigPose,
    root_g: GlobalTransform,
    cam: Option<(Vec3, Vec3, Vec3)>,
    all_worlds: &mut Vec<GlobalTransform>,
    all_touched: &mut Vec<bool>,
) {
    let n = rig.locals.len();
    let base = all_worlds.len();
    all_worlds.reserve(n);
    all_touched.resize(base + n, false);
    let touched = &mut all_touched[base..];
    for i in 0..n {
        let parent = usize::try_from(rig.parents[i]).ok().filter(|&p| p < i);
        let parent_world = match parent {
            Some(p) => all_worlds[base + p],
            None => root_g,
        };
        // The arm first: it rewrites the billboard's input.
        let mut g = match rig.arms[i] {
            Some(arm) => {
                touched[i] = true;
                GlobalTransform::from(parent_arm_matrix(
                    arm,
                    parent_world.affine(),
                    root_g.affine(),
                    rig.binds[i],
                ))
            }
            None => parent_world,
        }
        .mul_transform(rig.locals[i]);
        if let (Some(kind), Some((fwd, right, up))) = (rig.kinds[i], cam) {
            let (scale, rot, translation) = g.to_scale_rotation_translation();
            g = GlobalTransform::from(Transform {
                translation,
                rotation: billboard_basis(kind, rot, fwd, right, up),
                scale,
            });
            touched[i] = true;
        } else if !touched[i] {
            touched[i] = parent.is_some_and(|p| touched[p]);
        }
        all_worlds.push(g);
    }
}

/// Seed a rig's rows from its composed pose when the doodad lane claims its slot mid-frame, as
/// the skinned mesh swaps in that same frame.
pub(crate) fn seed_rig_rows(
    rig: &RigPose,
    root_g: GlobalTransform,
    skin: &RigSkin,
    ibp: &[Mat4],
    palettes: &mut RigPalettes,
) {
    let origin = crate::rig_palette::rebase_origin(root_g.translation());
    let root_rel = crate::rig_palette::rebase_global(root_g, origin);
    let (worlds, _) = rig_worlds(rig, root_rel, None);
    palettes.write_rig_worlds(skin, &worlds, ibp, origin);
}

/// One rig's world chain, the bones it replaced and its palette rows, built off the shared state:
/// ranges into its [`ComposedChunk`]'s buffers.
pub(super) struct RigWorlds {
    pub(super) origin: Vec3,
    pub(super) bones: std::ops::Range<usize>,
    /// `None` without a slot or before its inverse bind poses load.
    pub(super) rows: Option<std::ops::Range<usize>>,
}

/// One thread's composed rigs over flat buffers, kept across frames so the steady state allocates
/// nothing.
#[derive(Default)]
pub(super) struct ComposedChunk {
    pub(super) rigs: Vec<(Entity, RigWorlds)>,
    pub(super) worlds: Vec<GlobalTransform>,
    pub(super) touched: Vec<bool>,
    pub(super) rows: Vec<[[f32; 4]; 3]>,
}

impl ComposedChunk {
    pub(super) fn clear(&mut self) {
        self.rigs.clear();
        self.worlds.clear();
        self.touched.clear();
        self.rows.clear();
    }
}

/// One rig's chain and rows from `root_g`, the frame its bones hang under.
pub(super) fn compose_worlds_from(
    rig: &RigPose,
    skin: Option<&RigSkin>,
    root_g: GlobalTransform,
    ibps: &Assets<SkinnedMeshInverseBindposes>,
    cam_basis: Option<(Vec3, Vec3, Vec3)>,
    out: &mut ComposedChunk,
) -> RigWorlds {
    // Rig-relative, which translation-equivariant steps allow: at ~9.5 k yards an f32 ULP (~1 mm)
    // per matmul, fresh each frame, shimmers. `WOW_NO_RIG_REBASE=1` turns it off.
    let origin = crate::rig_palette::rebase_origin(root_g.translation());
    let root_rel = crate::rig_palette::rebase_global(root_g, origin);
    let start = out.worlds.len();
    // Plain rigs (no parent-arm or camera billboard) already folded `rig.model`: shifted into
    // rig-relative world space without a `Transform::compute_affine()` per bone.
    if !rig.has_special && rig.model.len() == rig.locals.len() {
        let root_a = root_rel.affine();
        out.worlds.reserve(rig.model.len());
        out.touched
            .resize(out.touched.len() + rig.model.len(), false);
        for &m in &rig.model {
            out.worlds.push(GlobalTransform::from(root_a * m));
        }
    } else {
        rig_worlds_into(rig, root_rel, cam_basis, &mut out.worlds, &mut out.touched);
    }
    let bones = start..out.worlds.len();
    let rows = skin.and_then(|s| {
        let ibp = ibps.get(&s.ibp)?;
        let at = out.rows.len();
        rig_rows_into(s, &out.worlds[bones.clone()], ibp, &mut out.rows);
        Some(at..out.rows.len())
    });
    RigWorlds {
        origin,
        bones,
        rows,
    }
}

/// Orders the pose post-passes ahead of the animate.
pub fn plugin(app: &mut App) {
    app.configure_sets(
        PostUpdate,
        PosePost
            // The scene render's animate (`0x821a20` at `0x79ac13`): each model's bones posed
            // (`0x82f0f0` at `0x821b4e`).
            .in_set(crate::schedule::WorldWork::Scene)
            .after(bevy::app::AnimationSystems)
            .before(bevy::transform::TransformSystems::Propagate),
    );
}

#[cfg(test)]
mod tests {
    use benilla_assets::{ModelJoint, ModelSkeleton};
    use benilla_formats::BillboardKind;

    use super::*;

    fn skeleton(joints: Vec<ModelJoint>) -> ModelSkeleton {
        ModelSkeleton {
            joints,
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        }
    }

    fn joint(parent: i16, t: Vec3) -> ModelJoint {
        ModelJoint {
            parent,
            local_translation: t,
            billboard: None,
            parent_arm: None,
        }
    }

    /// `RidingHorse`'s seat, in the model pass: under a swinging spine, the `flags = 0x6` bone
    /// keeps the model's orientation and rides the spine's position.
    #[test]
    fn a_flags_0x6_seat_bone_discards_the_gallop_before_the_anchors_are_seated() {
        let sk = skeleton(vec![
            joint(-1, Vec3::ZERO),
            joint(0, Vec3::Y), // the spine, which swings
            ModelJoint {
                parent: 1,
                local_translation: Vec3::new(0.0, 0.5, 0.25),
                billboard: None,
                parent_arm: Some(benilla_formats::ParentArm {
                    ignore_translate: false,
                    basis: benilla_formats::ParentBasis::RootBasis,
                }),
            },
        ]);
        let mut rig = RigPose::new(Entity::PLACEHOLDER, &sk);
        for step in 0..16 {
            let swing = (step as f32 - 7.5) * 0.05; // ±21°, the horse's measured stride
            rig.locals[1].rotation = Quat::from_rotation_x(swing);
            rig.compose();
            let (_, seat_rot, seat_pos) = rig.model[2].to_scale_rotation_translation();
            assert!(
                seat_rot.angle_between(Quat::IDENTITY) < 1e-4,
                "the seat keeps the model's orientation at spine swing {swing}: got {seat_rot:?}"
            );
            // It still rides the spine: the pivot is where the animated parent put it.
            let want = rig.model[1].transform_point3(Vec3::new(0.0, 0.5, 0.25));
            assert!(
                (seat_pos - want).length() < 1e-4,
                "the seat travels with the gallop at swing {swing}: {seat_pos} vs {want}"
            );
        }
        // The sweep must actually have moved the seat, or the assertions above are vacuous.
        rig.locals[1].rotation = Quat::from_rotation_x(0.4);
        rig.compose();
        let far = rig.model[2].translation;
        rig.locals[1].rotation = Quat::from_rotation_x(-0.4);
        rig.compose();
        assert!(
            (Vec3::from(far) - Vec3::from(rig.model[2].translation)).length() > 0.1,
            "the spine sweep really does carry the seat"
        );
    }

    #[test]
    fn compose_matches_entity_propagation() {
        let sk = skeleton(vec![
            joint(-1, Vec3::new(1.0, 2.0, 3.0)),
            joint(0, Vec3::Y),
            joint(1, Vec3::X),
        ]);
        let mut rig = RigPose::new(Entity::PLACEHOLDER, &sk);
        rig.locals[0].rotation = Quat::from_rotation_y(0.7);
        rig.locals[1].scale = Vec3::new(2.0, 1.0, 0.5);
        rig.locals[1].rotation = Quat::from_rotation_x(-0.3);
        rig.compose();
        // Compared as matrices: decomposing two identical affines can NaN an `angle_between`.
        let mut g = GlobalTransform::IDENTITY;
        for i in 0..3 {
            g = g.mul_transform(rig.locals[i]);
            let oracle = Mat4::from(g.affine());
            let ours = Mat4::from(rig.model[i]);
            assert!(
                oracle.abs_diff_eq(ours, 1e-5),
                "bone {i}: {oracle} vs {ours}"
            );
        }
    }

    #[test]
    fn world_pass_matches_the_entity_billboard_law() {
        let sk = skeleton(vec![
            ModelJoint {
                parent: -1,
                local_translation: Vec3::new(5.0, 1.0, 0.0),
                billboard: Some(BillboardKind::LockZ),
                parent_arm: None,
            },
            joint(0, Vec3::Y),
            ModelJoint {
                parent: 1,
                local_translation: Vec3::Y,
                billboard: None,
                parent_arm: Some(benilla_formats::ParentArm {
                    ignore_translate: false,
                    basis: benilla_formats::ParentBasis::RootDirection,
                }),
            },
        ]);
        let mut rig = RigPose::new(Entity::PLACEHOLDER, &sk);
        rig.locals[0].scale = Vec3::splat(2.0);
        rig.locals[1].scale = Vec3::splat(0.5);
        rig.locals[1].rotation = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        rig.compose();
        let root_rot = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        // The identity camera frame: looking down −Z, up Y, right X.
        let cam = (-Vec3::Z, Vec3::X, Vec3::Y);
        let (worlds, touched) = rig_worlds(
            &rig,
            GlobalTransform::from(Transform::from_rotation(root_rot)),
            Some(cam),
        );
        assert_eq!(touched, vec![true; 3], "the whole chain is replaced");
        // Bone 0: pivot at the root-rotated authored spot, scale kept, upright, facing the viewer.
        let (s0, r0, t0) = worlds[0].to_scale_rotation_translation();
        assert!((t0 - root_rot * Vec3::new(5.0, 1.0, 0.0)).length() < 1e-4);
        assert!((s0 - Vec3::splat(2.0)).length() < 1e-5, "scale preserved");
        assert!((r0 * Vec3::Y).dot(Vec3::Y) > 0.999, "kept axis upright");
        assert!((r0 * -Vec3::Z).dot(Vec3::Z) > 0.999, "faces the camera");
        // Bone 1 chains onto the replaced parent: one parent-scaled unit up the new Y.
        let (s1, _, t1) = worlds[1].to_scale_rotation_translation();
        assert!((t1 - (t0 + r0 * (Vec3::Y * 2.0))).length() < 1e-4, "{t1}");
        assert!((s1 - Vec3::ONE).length() < 1e-5, "2 × 0.5 scale chain");
        // Bone 2 (`flags & 0x4`): pivot from the animated parent, basis from the model root.
        let (_, r2, t2) = worlds[2].to_scale_rotation_translation();
        let expect_t = worlds[1].transform_point(Vec3::Y);
        assert!((t2 - expect_t).length() < 1e-4, "pivot rides the parent");
        assert!(
            r2.angle_between(root_rot) < 1e-3,
            "basis comes from the model root, not the parent bone"
        );
    }

    /// The world pass appends every rig of a chunk to one buffer: a rig's chain read from the
    /// buffer is the chain it composes alone, whatever the rigs before it left there.
    #[test]
    fn an_appended_rig_composes_as_it_does_alone() {
        let first_sk = skeleton(vec![
            joint(-1, Vec3::X),
            joint(0, Vec3::Y),
            joint(1, Vec3::Z),
        ]);
        let mut first = RigPose::new(Entity::PLACEHOLDER, &first_sk);
        first.locals[1].rotation = Quat::from_rotation_x(0.7);
        first.compose();
        let second_sk = skeleton(vec![joint(-1, Vec3::Z), joint(0, Vec3::X)]);
        let mut second = RigPose::new(Entity::PLACEHOLDER, &second_sk);
        second.locals[0].rotation = Quat::from_rotation_y(-0.3);
        second.locals[1].scale = Vec3::splat(1.5);
        second.compose();
        let root = |z| GlobalTransform::from_translation(Vec3::new(1.0, 2.0, z));

        let (mut worlds, mut touched) = (Vec::new(), Vec::new());
        rig_worlds_into(&first, root(3.0), None, &mut worlds, &mut touched);
        let at = worlds.len();
        rig_worlds_into(&second, root(-4.0), None, &mut worlds, &mut touched);

        let (alone, alone_touched) = rig_worlds(&second, root(-4.0), None);
        assert_eq!(worlds[at..], alone[..]);
        assert_eq!(touched[at..], alone_touched[..]);
        assert_eq!(worlds[..at], rig_worlds(&first, root(3.0), None).0[..]);
    }

    #[test]
    fn plain_rigs_touch_nothing() {
        let sk = skeleton(vec![joint(-1, Vec3::X), joint(0, Vec3::Y)]);
        let mut rig = RigPose::new(Entity::PLACEHOLDER, &sk);
        rig.locals[0].rotation = Quat::from_rotation_z(0.4);
        rig.compose();
        let root = GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 7.0));
        let (worlds, touched) = rig_worlds(&rig, root, None);
        assert_eq!(touched, vec![false; 2]);
        for (i, w) in worlds.iter().enumerate() {
            let expect = GlobalTransform::from(root.affine() * rig.model[i]);
            assert!(
                (w.translation() - expect.translation()).length() < 1e-5,
                "bone {i}"
            );
        }
    }

    /// One idling chain composed at Goldshire's coordinates and rig-relative, each scored by how
    /// its error against an f64 oracle changes per frame: at ~9.5 k yards an f32 ULP is ~0.98 mm,
    /// re-rounded every frame; rig-relative it is ~0.1 µm.
    #[test]
    fn the_rebased_chain_does_not_re_round_at_world_scale_every_frame() {
        use bevy::math::{DAffine3, DVec3};

        // Goldshire (`.go xyz -9464 62 56 0`), not integers, as 9464.0 is exact in f32.
        const ROOT: Vec3 = Vec3::new(-9464.31, 62.17, 56.91);
        const AMP: [f32; 6] = [0.010, 0.012, 0.008, 0.015, 0.020, 0.014]; // a breathing idle

        let sk = skeleton(vec![
            joint(-1, Vec3::ZERO),
            joint(0, Vec3::new(0.0, 1.02, 0.0)),
            joint(1, Vec3::new(0.0, 0.34, 0.0)),
            joint(2, Vec3::new(0.21, 0.26, 0.0)),
            joint(3, Vec3::new(0.0, -0.31, 0.0)),
            joint(4, Vec3::new(0.0, -0.29, 0.0)),
        ]);
        let mut rig = RigPose::new(Entity::PLACEHOLDER, &sk);
        let tip = sk.joints.len() - 1;
        // A facing and two-axis swings, or the motion can miss the large world axis.
        let root_yaw = Quat::from_rotation_y(0.9);

        // The same chain in f64, from an identity root: the truth both routes are scored against.
        let oracle = |rig: &RigPose| -> DVec3 {
            let mut w: Vec<DAffine3> = Vec::with_capacity(rig.locals.len());
            for i in 0..rig.locals.len() {
                let l = DAffine3::from_scale_rotation_translation(
                    rig.locals[i].scale.as_dvec3(),
                    rig.locals[i].rotation.as_dquat(),
                    rig.locals[i].translation.as_dvec3(),
                );
                w.push(
                    match usize::try_from(rig.parents[i]).ok().filter(|&p| p < i) {
                        Some(p) => w[p] * l,
                        None => l,
                    },
                );
            }
            w[tip].translation
        };

        let root_abs =
            GlobalTransform::from(Transform::from_translation(ROOT).with_rotation(root_yaw));
        let root_rel = GlobalTransform::from(Transform::from_rotation(root_yaw));
        let (mut abs_err, mut rel_err): (Vec<DVec3>, Vec<DVec3>) = (Vec::new(), Vec::new());
        let mut truths: Vec<DVec3> = Vec::new();
        for step in 0..180 {
            let phase = std::f32::consts::TAU * step as f32 / 90.0; // a 1.5 s idle loop at 60 fps
            for (i, amp) in AMP.iter().enumerate() {
                let a = phase + i as f32 * 0.7;
                rig.locals[i].rotation =
                    Quat::from_rotation_x(amp * a.sin()) * Quat::from_rotation_z(amp * a.cos());
            }
            let truth = root_yaw.as_dquat() * oracle(&rig);
            truths.push(truth);
            let abs = rig_worlds(&rig, root_abs, None).0[tip].translation();
            let rel = rig_worlds(&rig, root_rel, None).0[tip].translation();
            abs_err.push(abs.as_dvec3() - (truth + ROOT.as_dvec3()));
            rel_err.push(rel.as_dvec3() - truth);
        }
        let jitter = |e: &[DVec3]| e.windows(2).map(|w| w[1].distance(w[0])).sum::<f64>() / 179.0;
        let (abs_j, rel_j) = (jitter(&abs_err), jitter(&rel_err));
        // The tip's real per-frame motion, the yardstick for the noise.
        let signal = jitter(&truths);

        // Measured with `--nocapture` (yards): abs_j 7.4e-4, rel_j 1.0e-7, signal 1.6e-3.
        eprintln!(
            "abs_err mean={:.3e} rel_err mean={:.3e} abs_j={abs_j:.3e} rel_j={rel_j:.3e} \
             signal={signal:.3e} noise/signal abs={:.2} rel={:.5}",
            abs_err.iter().map(|e| e.length()).sum::<f64>() / 180.0,
            rel_err.iter().map(|e| e.length()).sum::<f64>() / 180.0,
            abs_j / signal,
            rel_j / signal,
        );
        // The idle must move the tip, or every number above measures nothing.
        assert!(
            signal > 1e-4,
            "the idle really does move the tip: {signal:.3e}"
        );
        assert!(
            abs_j > 3e-4,
            "the absolute route spends a world-scale ULP per frame — got {abs_j:.3e} yd. If this \
             ever fails, the rig-relative rebase has lost its reason here (or the rig above has \
             drifted into missing the large world axis again) — re-derive before deleting."
        );
        assert!(
            abs_j / signal > 0.1,
            "…and it is a large fraction of the real motion, which is why it READS as shake: \
             {:.2}",
            abs_j / signal
        );
        assert!(
            rel_j < 1e-6,
            "the rebased chain holds sub-micron — got {rel_j:.3e} yd"
        );
        assert!(
            abs_j / rel_j > 100.0,
            "the rebase is worth ≥2 orders of magnitude: {abs_j:.3e} vs {rel_j:.3e} yd/frame"
        );
    }
}
