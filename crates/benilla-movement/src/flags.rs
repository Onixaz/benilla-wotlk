//! The movement flag word (`+0x44`) in 3.3.5a's own layout, the one the client keeps and the wire
//! carries (`MovementFlags`). Only the bits the transcribed functions read are named.

/// `MOVEMENTFLAG_FALLING`: airborne, the fall clock (`+0x80`) running.
pub const FALLING: u32 = 0x1000;
/// `MOVEMENTFLAG_FALLING_FAR`: the fall has dropped far enough to count (latched by
/// [`crate::fall::latch_far_fall`]).
pub const FALLING_FAR: u32 = 0x2000;
/// `MOVEMENTFLAG_SPLINE_ELEVATION`: a climb up a step is under way; `+0x88` holds the
/// height it started from.
pub const SPLINE_ELEVATION: u32 = 0x0400_0000;
/// `MOVEMENTFLAG_SAFE_FALL`: feather fall, terminal speed 7 yd/s.
pub const SAFE_FALL: u32 = 0x2000_0000;
/// `MOVEMENTFLAG_SWIMMING`: in water; the body sweeps the liquid facets at three quarters of its
/// height.
pub const SWIMMING: u32 = 0x20_0000;
