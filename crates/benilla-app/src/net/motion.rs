//! Per-frame motion for streamed units between server packets. A [`Spline`] is a server path
//! sampled at constant speed, from `SMSG_MONSTER_MOVE` or joined mid-path from a create block;
//! [`RemoteBody`] is another player's movement block, moved by 12340's movement layer between its
//! relayed statuses; [`UnitBody`] is a server-moved unit's, moved along its path by the same
//! layer. Poses live in raw WoW space on the components;
//! the `Transform` is derived from them and keeps the renderer's baked scale.

use benilla_assets::coords::{wow_rotation_to_bevy, wow_to_bevy};
use bevy::prelude::*;

pub(in crate::net) mod body;
mod facing;
mod modes;
mod relay;
mod remote;
mod spline;
#[cfg(test)]
mod tests;

pub(crate) use body::{
    created_path, gravity_state_changed, monster_move as body_monster_move, path_gait, PathGait,
    UnitBody,
};
pub(super) use body::{mark_spline_drowns, move_spline_units};
pub(crate) use facing::DisplayFacing;
pub(crate) use facing::FacingStep;
pub(crate) use facing::{
    apply_walk_end_facing, bearing as facing_bearing, drive_display_facing, load_chase_rates,
    turn_into_frame, FacingHold, WalkEndFacing,
};
pub(in crate::net) use facing::{face, resolve_facing};
pub(crate) use modes::{standing_bits, SwimFlyTransition, UnitMoveModes};
pub(crate) use relay::{PendingMove, RelayMove};
pub(crate) use remote::jump_seed;
pub(super) use remote::move_remote_units;
#[cfg(test)]
pub(crate) use remote::WatchedBody;
pub(in crate::net) use remote::{apply_move, trace_relay, RelayOutcome};
pub(crate) use remote::{
    flush_relay, keep_relayed_word, leave_transport, relayed_spline_mode, store_queued_speeds,
};
pub(crate) use remote::{RemoteBody, RemoteMotion};
pub(super) use spline::{
    create_spline, mark_swimming_creatures, monster_move_spline, sample_splines,
    trace_create_spline, trace_move_snap,
};
// Named by `NetEntity`'s `require`, which a streamed entity is born with.
pub(super) use spline::SwimStamp;
pub(crate) use spline::{CreatureSwimming, MonsterMoveCue, MoveEventCue, Spline, SplineStopped};

/// The Bevy rotation of a wire yaw (radians about WoW +Z): a Bevy +Y yaw with no 180° offset,
/// unlike doodad and WMO placement.
pub(super) fn wire_yaw(orientation: f32) -> Quat {
    Quat::from_rotation_y(orientation)
}

/// The Bevy rotation of a GameObject placement: its `GAMEOBJECT_ROTATION` quaternion, which the
/// reference's render matrix and collision use; `GAMEOBJECT_FACING` is never consulted for
/// placement.
///
/// vmangos fills `rotation2/3` from the facing when the spawn row leaves them zero
/// (`GameObject::UpdateRotationFields`), so a yaw-only row still sends `rot_z(o)`, and a row with
/// a tilt may send a non-unit quat, which `wow_rotation_to_bevy` normalizes. An absent or all-zero
/// quat (a create block folds absent fields to zero) falls back to the facing, since it would
/// normalize to `NaN`.
pub(super) fn gameobject_rotation(quat: Option<[f32; 4]>, orientation: f32) -> Quat {
    match quat {
        Some(q) if q.iter().map(|c| c * c).sum::<f32>() > 0.5 => wow_rotation_to_bevy(q),
        _ => wire_yaw(orientation),
    }
}

/// A spawn [`Transform`] from a raw-WoW position and a resolved rotation ([`wire_yaw`] or
/// [`gameobject_rotation`]).
pub(super) fn pose_transform(position: [f32; 3], rotation: Quat) -> Transform {
    Transform {
        translation: wow_to_bevy(position),
        rotation,
        ..default()
    }
}

/// Writes a raw-WoW pose onto an existing entity, keeping the renderer's baked scale; an entity
/// not yet query-visible on its spawn frame is skipped, as its spawn pose already placed it.
///
/// A wire pose overrides the local facing turn, so it drops any [`DisplayFacing`] and the smoother
/// re-seeds from this pose, as the reference's resync sets the goal and wipes the ring.
pub(super) fn write_pose(
    commands: &mut Commands,
    transforms: &mut Query<&mut Transform>,
    e: Entity,
    position: [f32; 3],
    rotation: Quat,
) {
    if let Ok(mut t) = transforms.get_mut(e) {
        t.translation = wow_to_bevy(position);
        t.rotation = rotation;
        commands.entity(e).remove::<DisplayFacing>();
    }
}

/// The WoW yaw of a unit rotation, which is always built by [`Quat::from_rotation_y`].
pub(in crate::net) fn yaw_of(rotation: Quat) -> f32 {
    rotation.to_euler(EulerRot::YXZ).0
}
