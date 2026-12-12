//! The steps the server-driven and remote movers share: the liquid floor a server ride may stand
//! on, and the frame's movement step. The player's own body moves on the movement block
//! ([`super::driven`]); a server-path unit on its own ([`crate::net::UnitBody`]).

use bevy::prelude::*;

use super::WATER_WALK_PITCH_FLOOR;

/// The trace-mask arm as a predicate: the liquid surface a server ride may stand on this frame, or
/// `None`. Its three gates, in the reference's order:
/// - `water_walking` ORs the two ADT liquid layers into the walk trace's class mask, which is the
///   whole of the flag: the surface is swept geometry at its raw Z.
/// - `!swimming`: the swim trace takes the same layers as a bound above, so the grant does not
///   eject a swimmer, who stands on the water once the depth compare ends SWIMMING under
///   `0.75·h − 1/36`.
/// - `mover_pitch` strictly above [`WATER_WALK_PITCH_FLOOR`]: aiming lower drops the layers and
///   sinks the body into the swim, the reference's way back into the water.
pub(super) fn water_floor(
    water_walking: bool,
    swimming: bool,
    mover_pitch: f32,
    surface_y: Option<f32>,
) -> Option<f32> {
    (water_walking && !swimming && mover_pitch > WATER_WALK_PITCH_FLOOR)
        .then_some(surface_y)
        .flatten()
}

/// The most movement one frame runs (`0x6f0a12`); only a spline, on absolute time, takes the gap.
pub(crate) const MAX_MOVE_STEP: std::time::Duration = std::time::Duration::from_millis(250);

/// This frame's movement step, under [`MAX_MOVE_STEP`].
pub(crate) fn move_step<T: Default>(time: &Time<T>) -> std::time::Duration {
    time.delta().min(MAX_MOVE_STEP)
}

#[cfg(test)]
#[test]
fn a_long_frame_moves_at_most_the_last_250_ms() {
    let mut time = Time::<()>::default();
    time.advance_by(std::time::Duration::from_millis(16));
    assert_eq!(move_step(&time), std::time::Duration::from_millis(16));
    time.advance_by(std::time::Duration::from_secs(4));
    assert_eq!(move_step(&time), MAX_MOVE_STEP);
}
