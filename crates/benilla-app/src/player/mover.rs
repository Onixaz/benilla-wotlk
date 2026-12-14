//! The frame's movement step, which the movers share. The player's own body moves on the movement block
//! ([`super::driven`]); a server-path unit on its own ([`crate::net::UnitBody`]).

use bevy::prelude::*;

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
