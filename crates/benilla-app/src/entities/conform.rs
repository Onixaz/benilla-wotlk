//! Terrain conform: a model whose M2 has `GlobalModelFlags & 3` of 1 pitches to the ground (mounts,
//! quadrupeds) and of 3 pitches and rolls (low wide bodies: kodo, basilisk, crab), wild or mounted
//! alike. Over that, the sequence playing on bone 0 blends in the full ground basis when its flags
//! ask (`0x82dd80`): Death eases it in, so a body falls onto the slope it dies on. The tilt is one
//! [`ConformNode`] the root bones hang under, so a rider tilts with its mount while the unit's yaw
//! and collider stay upright. `WOW_NO_MOUNT_TILT=1` disables it.

use std::sync::Arc;

use avian3d::prelude::SpatialQuery;
use benilla_assets::ModelAnimations;
use bevy::animation::transition::AnimationTransitions;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;

use crate::creature_anim::select::unify;
use crate::creature_anim::{move_flags, MovementState};
use crate::net::{CreatureSwimming, RemoteMotion, Spline, UnitMoveModes};

/// Ray envelope around the unit's feet: start this far up, reach this far down past the feet.
const TILT_PROBE_UP: f32 = 2.0;
const TILT_PROBE_DOWN: f32 = 4.0;
/// The walkable cutoff (about cos 89°): a steeper face targets world-up.
const TILT_WALKABLE_Y: f32 = 0.0175;
/// The freeze band (about cos 69.07°): steeper ground holds the last stance.
const TILT_FREEZE_Y: f32 = 0.3572;
/// The up-vector smoothing: the residual toward the target decays by `0.0018^dt`.
const TILT_DECAY: f32 = 0.0018;
/// cos(0.01): a unit tilted past this is still easing level (`0x719b80`).
const SWIM_SETTLED_UP_Y: f32 = 0.99995;

/// What a display's transform can tilt by: its header dispatch and its tilting sequences.
#[derive(Clone)]
pub(super) struct ConformSpec {
    /// The model's `GlobalModelFlags & 3` dispatch mode (1 = pitch, 3 = pitch + roll).
    pub(super) mode: u8,
    /// `(file slot, mode)` for each sequence whose flags `& 0xE` are 2, 4 or 8.
    pub(super) sequences: Arc<[(usize, u8)]>,
}

/// The tilt carrier a model's root bones hang under, a child of the unit spawned when the display
/// can tilt at all ([`ConformSpec`]); [`conform_units`] writes its rotation, the stage.
#[derive(Component)]
pub(super) struct ConformNode {
    /// The unit whose feet sample the ground and whose yaw frames it: for a mount child, the host.
    pub(super) unit: Entity,
    /// The entity whose animation player drives the model: the unit, or the mount child.
    pub(super) model: Entity,
    pub(super) spec: ConformSpec,
    /// A corpse object: its ground normal is sampled once and held (`0x7066b0`), not smoothed.
    pub(super) corpse: bool,
}

/// Spawn a conform node under `parent` for a model that can tilt, and return it.
pub(super) fn spawn_node(commands: &mut Commands, parent: Entity, node: ConformNode) -> Entity {
    let node = commands
        .spawn((node, Transform::default(), Visibility::default()))
        .id();
    commands.entity(parent).add_child(node);
    node
}

/// The sequence half of `0x82dd80`: how much of the full ground basis replaces the header
/// dispatch, from bone 0's sequence mode, its clip time and duration (seconds) and its rate. Modes
/// 2 and 4 ramp over the first half of the sequence (`t = time / (duration / 2)`, the rate
/// cancels), a still clock counting as complete and a reversed one as not begun; 4 is the
/// complement; 8 is full; any other mode, a combined one included, is none.
fn sequence_blend(mode: u8, time: f32, duration: f32, speed: f32) -> f32 {
    match mode {
        2 | 4 => {
            let blend = if speed == 0.0 {
                1.0
            } else if speed > 0.0 {
                let half = duration * 0.5;
                if half > 0.0 {
                    (time / half).clamp(0.0, 1.0)
                } else {
                    1.0
                }
            } else {
                0.0
            };
            if mode == 4 {
                1.0 - blend
            } else {
                blend
            }
        }
        8 => 1.0,
        _ => 0.0,
    }
}

/// The blend for a node's model this frame: its main animation's clip, looked up by node, through
/// the display's tilting sequences; none while nothing plays or the clip does not tilt.
fn node_blend(
    spec: &ConformSpec,
    clock: Option<(&AnimationPlayer, &AnimationTransitions, &ModelAnimations)>,
) -> f32 {
    if spec.sequences.is_empty() {
        return 0.0;
    }
    let Some((player, transitions, anims)) = clock else {
        return 0.0;
    };
    let Some(node) = transitions.get_main_animation() else {
        return 0.0;
    };
    let Some(clip) = anims.clips.iter().find(|c| c.node == node) else {
        return 0.0;
    };
    let Some(&(_, mode)) = spec.sequences.iter().find(|(s, _)| *s == clip.seq_index) else {
        return 0.0;
    };
    let Some(active) = player.animation(node) else {
        return 0.0;
    };
    let time = if clip.looping && clip.duration > 0.0 {
        active.seek_time().rem_euclid(clip.duration)
    } else {
        active.seek_time()
    };
    sequence_blend(mode, time, clip.duration, active.speed())
}

/// The smoothed up-vector's target for one sampled face normal: world-up on a miss or an unwalkable
/// face, `None` (hold the stance) in the freeze band, else the normal.
fn tilt_target(sampled: Option<Vec3>) -> Option<Vec3> {
    match sampled {
        Some(n) if n.y < TILT_WALKABLE_Y => Some(Vec3::Y),
        Some(n) if n.y < TILT_FREEZE_Y => None,
        Some(n) => Some(n),
        None => Some(Vec3::Y),
    }
}

/// Whether the swim/fly matrix replaces the ground tilt (`0x71fd80`), easing back level included.
fn in_swim_matrix(flags: u32, unit_rotation: Quat) -> bool {
    flags & (move_flags::SWIMMING | move_flags::FLYING) != 0
        && (flags & (move_flags::FORWARD | move_flags::BACKWARD) != 0
            || (unit_rotation * Vec3::Y).y < SWIM_SETTLED_UP_Y)
}

/// The flag dispatch in the unit's local frame: flag 1 keeps left horizontal, a pure pitch of
/// `atan2(n.z, n.y)` without roll; flag 3 takes the normal as up; any other, flag 2 included, is
/// level. No clamp, no easing: all smoothing is upstream.
fn conform_rotation(mode: u8, n_local: Vec3) -> Quat {
    match mode {
        1 => Quat::from_rotation_x(n_local.z.atan2(n_local.y)),
        3 => {
            let up = n_local.normalize_or_zero();
            // left = up × forward, in the Bevy local frame (forward −Z, left −X, up +Y).
            let left = up.cross(Vec3::NEG_Z);
            if up == Vec3::ZERO || left.length_squared() < 1e-6 {
                return Quat::IDENTITY; // degenerate normal (≈ along the facing axis)
            }
            let left = left.normalize();
            let fwd = left.cross(up).normalize();
            Quat::from_mat3(&Mat3::from_cols(-left, up, -fwd))
        }
        _ => Quat::IDENTITY,
    }
}

/// The model's tilt for one local up-vector: the header dispatch, with the full ground basis
/// blended over it by `blend` (`0x82dd80`; the basis is `0x824a80`'s, flag 3's).
fn tilt_rotation(mode: u8, blend: f32, n_local: Vec3) -> Quat {
    let base = conform_rotation(mode, n_local);
    if blend <= 0.0 {
        return base;
    }
    base.slerp(conform_rotation(3, n_local), blend.min(1.0))
}

/// Conform every tilting model to the ground under its unit: one face normal per unit from a
/// down-ray against the body's ground (the reference averages its walkable contact normals,
/// the movement block's `+0x24`; the two agree on a uniform slope), smoothed on the up-vector. A
/// corpse object samples once and holds it, unsmoothed (`0x7066b0`/`0x7068d0`).
///
/// Deviation: the reference updates every unit every frame; here a unit is tracked only while its
/// model tilts (a flagged header, or a tilting sequence's blend above zero), and a parked rig
/// skips its ray and re-seeds at the slope on waking, to bound the cost at one ray per tilting
/// unit on screen. Nothing shows: an untilted unit's vector is never read, and a first-sight seed
/// at the slope seats a mount-up or a death at once, as the reference's settled vector would.
///
/// Deviation: the reference blends the two bases' matrices linearly; this slerps their rotations,
/// which keeps the body's length mid-blend (a 30° ease shrinks the reference's by 3.4% at worst).
/// The corpse's normal is one down-ray's face, not the average of the up-facing faces under its
/// box; they agree on one slope and differ only on a corpse astride a crease.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn conform_units(
    time: Res<Time>,
    spatial: SpatialQuery,
    ground: Query<(), With<benilla_world::collision::WalkGround>>,
    units: Query<
        (
            &Transform,
            Has<benilla_world::rig_anim::AnimParked>,
            Option<&MovementState>,
            Option<&RemoteMotion>,
            Option<&Spline>,
            Has<CreatureSwimming>,
            Option<&UnitMoveModes>,
        ),
        Without<ConformNode>,
    >,
    mut nodes: Query<(&ConformNode, &mut Transform)>,
    clocks: Query<(&AnimationPlayer, &AnimationTransitions, &ModelAnimations)>,
    mut ups: Local<EntityHashMap<Vec3>>,
    mut disabled: Local<Option<bool>>,
    mut census_at: Local<f32>,
) {
    if *disabled.get_or_insert_with(|| std::env::var_os("WOW_NO_MOUNT_TILT").is_some()) {
        return;
    }
    let filter = benilla_world::collision::WorldCollision::body_filter();
    let decay = TILT_DECAY.powf(time.delta_secs());
    let mut seen = EntityHashSet::default();
    let mut max_pitch: Option<(Entity, f32)> = None;
    let mut count = 0usize;
    for (node, mut node_tf) in &mut nodes {
        let Ok((unit_tf, parked, movement, remote, spline, swimming, modes)) = units.get(node.unit)
        else {
            continue;
        };
        if parked {
            ups.remove(&node.unit);
            continue;
        }
        let flags = unify(movement, remote, spline, swimming, modes).flags;
        // The swim/fly matrix skips the tilt and keeps the ground normal as it was (`0x71fd80`).
        if in_swim_matrix(flags, unit_tf.rotation) {
            seen.insert(node.unit);
            ups.entry(node.unit).or_insert(Vec3::Y);
            node_tf.rotation = Quat::IDENTITY;
            continue;
        }
        let blend = node_blend(&node.spec, clocks.get(node.model).ok());
        // Nothing to tilt: an unflagged header with no sequence blend stays level, untracked.
        if !matches!(node.spec.mode, 1 | 3) && blend <= 0.0 {
            node_tf.rotation = Quat::IDENTITY;
            continue;
        }
        let probe = |spatial: &SpatialQuery| {
            let origin = unit_tf.translation + Vec3::Y * TILT_PROBE_UP;
            spatial
                .cast_ray_predicate(
                    origin,
                    Dir3::NEG_Y,
                    TILT_PROBE_UP + TILT_PROBE_DOWN,
                    true,
                    &filter,
                    &|e| ground.contains(e),
                )
                .map(|hit| hit.normal)
        };
        if node.corpse {
            // Sampled once, an up-facing face only, else the level default (`0x7066b0`).
            seen.insert(node.unit);
            ups.entry(node.unit)
                .or_insert_with(|| probe(&spatial).filter(|n| n.y > 0.0).unwrap_or(Vec3::Y));
        } else if seen.insert(node.unit) {
            // Sample and smooth once per unit per frame: a unit can host two tilting visuals (a
            // flagged body over a mount), and stepping twice would square the decay.
            // A unit on a flying spline eases level here: its flying pitch and bank are on the unit
            // transform, from `sample_splines`, whatever the model flags. The probe misses in the
            // air, so `tilt_target` yields world-up.
            let target = tilt_target(probe(&spatial));
            let s = ups
                .entry(node.unit)
                .or_insert_with(|| target.unwrap_or(Vec3::Y));
            if let Some(t) = target {
                *s = t + (*s - t) * decay;
            }
        }
        let Some(&s) = ups.get(&node.unit) else {
            continue;
        };
        let n_local = unit_tf.rotation.inverse() * s;
        node_tf.rotation = tilt_rotation(node.spec.mode, blend, n_local);
        count += 1;
        let pitch = n_local.z.atan2(n_local.y);
        if max_pitch.is_none_or(|(_, p)| pitch.abs() > p.abs()) {
            max_pitch = Some((node.unit, pitch));
        }
    }
    ups.retain(|e, _| seen.contains(e));
    let now = time.elapsed_secs();
    if now >= *census_at {
        *census_at = now + 1.0;
        if let Some((e, p)) = max_pitch {
            debug!(
                "terrain conform: {count} conforming units, max pitch {p:+.3} rad on {e} ({} tracked)",
                ups.len(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::animation::graph::AnimationNodeIndex;

    #[test]
    fn tilt_target_bands_match_the_byte_gates() {
        assert_eq!(tilt_target(None), Some(Vec3::Y));
        assert_eq!(tilt_target(Some(Vec3::new(1.0, 0.01, 0.0))), Some(Vec3::Y));
        assert_eq!(tilt_target(Some(Vec3::new(0.9, 0.2, 0.0))), None);
        let n = Vec3::new(0.0, 0.9, 0.3).normalize();
        assert_eq!(tilt_target(Some(n)), Some(n));
    }

    #[test]
    fn conform_rotation_matches_the_flag_dispatch() {
        for mode in [0u8, 1, 2, 3] {
            let q = conform_rotation(mode, Vec3::Y);
            assert!(
                q.angle_between(Quat::IDENTITY) < 1e-3,
                "level is identity (mode {mode})"
            );
        }
        let uphill = Vec3::new(0.0, 0.9, 0.3).normalize();
        let q1 = conform_rotation(1, uphill);
        let fwd = q1 * Vec3::NEG_Z;
        assert!(fwd.y > 0.05, "flag 1 uphill tips the nose up, got {fwd}");
        let side = Vec3::new(0.3, 0.9, 0.0).normalize();
        assert!(
            conform_rotation(1, side).angle_between(Quat::IDENTITY) < 1e-3,
            "flag 1 discards pure roll"
        );
        let q3 = conform_rotation(3, side);
        assert!(
            (q3 * Vec3::Y - side).length() < 1e-4,
            "flag 3 up = the normal verbatim"
        );
        assert!(
            conform_rotation(3, uphill).angle_between(q1) < 1e-3,
            "flag 3 reduces to flag 1 without roll"
        );
        assert!(conform_rotation(2, uphill).angle_between(Quat::IDENTITY) < 1e-3);
    }

    #[test]
    fn the_swim_matrix_gate_is_both_halves() {
        let level = Quat::from_rotation_y(1.0);
        let pitched = level * Quat::from_rotation_x(0.2);
        let fly = move_flags::FLYING;
        assert!(in_swim_matrix(fly | move_flags::FORWARD, level));
        assert!(in_swim_matrix(
            move_flags::SWIMMING | move_flags::BACKWARD,
            level
        ));
        assert!(in_swim_matrix(fly, pitched), "still easing level");
        let banked = level * Quat::from_rotation_z(0.2);
        assert!(in_swim_matrix(fly, banked), "a hover still banking");
        assert!(!in_swim_matrix(fly, level), "a settled hover tilts");
        assert!(!in_swim_matrix(fly | move_flags::STRAFE_LEFT, level));
        assert!(!in_swim_matrix(move_flags::FORWARD, pitched), "on foot");
        assert!(!in_swim_matrix(move_flags::CAN_FLY, pitched));
    }

    #[test]
    fn sequence_blend_follows_the_flag_modes() {
        // Mode 2 eases in over the first half of the sequence, whatever its rate.
        assert_eq!(sequence_blend(2, 0.0, 2.0, 1.0), 0.0);
        assert!((sequence_blend(2, 0.5, 2.0, 1.0) - 0.5).abs() < 1e-6);
        assert!((sequence_blend(2, 0.5, 2.0, 3.0) - 0.5).abs() < 1e-6);
        assert_eq!(sequence_blend(2, 1.0, 2.0, 1.0), 1.0);
        assert_eq!(sequence_blend(2, 2.0, 2.0, 1.0), 1.0);
        // A still clock (a held last frame) is complete; a reversed one has not begun.
        assert_eq!(sequence_blend(2, 0.0, 2.0, 0.0), 1.0);
        assert_eq!(sequence_blend(2, 1.9, 2.0, -1.0), 0.0);
        // Mode 4 is the complement, mode 8 is full, and no other mode tilts.
        assert!((sequence_blend(4, 0.25, 2.0, 1.0) - 0.75).abs() < 1e-6);
        assert_eq!(sequence_blend(4, 0.0, 2.0, 0.0), 0.0);
        assert_eq!(sequence_blend(8, 0.0, 2.0, -1.0), 1.0);
        for mode in [0, 6, 10, 14] {
            assert_eq!(sequence_blend(mode, 1.0, 2.0, 1.0), 0.0, "mode {mode}");
        }
    }

    #[test]
    fn tilt_rotation_blends_the_full_basis_over_the_header() {
        let side = Vec3::new(0.3, 0.9, 0.0).normalize();
        // An unflagged body: level unblended, the normal as up fully blended, halfway between.
        assert!(tilt_rotation(0, 0.0, side).angle_between(Quat::IDENTITY) < 1e-4);
        assert!((tilt_rotation(0, 1.0, side) * Vec3::Y - side).length() < 1e-4);
        let full = Vec3::Y.angle_between(side);
        let half = tilt_rotation(0, 0.5, side).angle_between(Quat::IDENTITY);
        assert!((half - full * 0.5).abs() < 1e-4, "{half} vs {full}");
        // A pitch-only header gains the roll it discards.
        assert!(tilt_rotation(1, 0.0, side).angle_between(Quat::IDENTITY) < 1e-4);
        assert!((tilt_rotation(1, 1.0, side) * Vec3::Y - side).length() < 1e-4);
    }

    /// A one-clip model whose clip sits in file slot 7, as `node`.
    fn death_model(node: AnimationNodeIndex, looping: bool) -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![benilla_assets::AnimClip {
                anim_id: 1,
                seq_index: 7,
                node,
                looping,
                duration: 2.0,
                move_speed: 0.0,
                blend_time: 0.0,
                bounds_center: Vec3::ZERO,
                bounds_radius: 0.0,
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
                events: Vec::new().into(),
                arm_nodes: None,
                upper_node: None,
                frequency: 0,
                replay: (0, 0),
                poses_bones: true,
            }],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    #[test]
    fn node_blend_reads_the_main_clips_sequence_mode_and_clock() {
        let node = AnimationNodeIndex::new(3);
        let anims = death_model(node, false);
        let spec = |sequences: &[(usize, u8)]| ConformSpec {
            mode: 0,
            sequences: Arc::from(sequences),
        };
        let mut player = AnimationPlayer::default();
        let mut transitions = AnimationTransitions::new();
        let dying = spec(&[(7, 2)]);
        // Nothing playing: no blend.
        assert_eq!(
            node_blend(&dying, Some((&player, &transitions, &anims))),
            0.0
        );
        transitions
            .play(&mut player, node, std::time::Duration::ZERO)
            .seek_to(0.5);
        let blend = node_blend(&dying, Some((&player, &transitions, &anims)));
        assert!(
            (blend - 0.5).abs() < 1e-6,
            "a quarter through Death, {blend}"
        );
        // The corpse's held last frame: rate 0, full tilt.
        player.animation_mut(node).unwrap().set_speed(0.0);
        assert_eq!(
            node_blend(&dying, Some((&player, &transitions, &anims))),
            1.0
        );
        // Another file slot's flags, or none, do not tilt this clip.
        assert_eq!(
            node_blend(&spec(&[(6, 8)]), Some((&player, &transitions, &anims))),
            0.0
        );
        assert_eq!(
            node_blend(&spec(&[]), Some((&player, &transitions, &anims))),
            0.0
        );
        assert_eq!(node_blend(&dying, None), 0.0);
    }

    #[test]
    fn a_looping_mode_two_clip_restarts_its_ramp_each_pass() {
        let node = AnimationNodeIndex::new(1);
        let anims = death_model(node, true);
        let spec = ConformSpec {
            mode: 0,
            sequences: Arc::from([(7, 2)]),
        };
        let mut player = AnimationPlayer::default();
        let mut transitions = AnimationTransitions::new();
        transitions
            .play(&mut player, node, std::time::Duration::ZERO)
            .repeat()
            .seek_to(4.5);
        let blend = node_blend(&spec, Some((&player, &transitions, &anims)));
        assert!((blend - 0.5).abs() < 1e-6, "{blend}");
    }

    /// One `conform_units` pass over a unit pitched 0.5 rad, in a world with no ground.
    fn node_rotation(unit: impl Bundle) -> Quat {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<avian3d::collider_tree::ColliderTrees>();
        let rotation = Quat::from_rotation_x(0.5);
        let unit = world.spawn((Transform::from_rotation(rotation), unit)).id();
        let node = world
            .spawn((
                ConformNode {
                    unit,
                    model: unit,
                    spec: ConformSpec {
                        mode: 1,
                        sequences: Arc::from([]),
                    },
                    corpse: false,
                },
                Transform::default(),
            ))
            .id();
        world.run_system_once(conform_units).unwrap();
        world.get::<Transform>(node).unwrap().rotation
    }

    #[test]
    fn a_unit_in_the_swim_matrix_keeps_its_pitch_on_the_mesh() {
        let moving = |flags| MovementState {
            flags,
            ..Default::default()
        };
        let flattened = |q: Quat| (q.angle_between(Quat::IDENTITY) - 0.5).abs() < 1e-3;
        assert!(flattened(node_rotation(moving(move_flags::FORWARD))));
        for kept in [
            node_rotation(moving(move_flags::FLYING | move_flags::FORWARD)),
            node_rotation(moving(move_flags::SWIMMING | move_flags::FORWARD)),
            node_rotation(UnitMoveModes(move_flags::FLYING)),
            node_rotation(CreatureSwimming),
        ] {
            assert_eq!(kept, Quat::IDENTITY);
        }
    }
}
