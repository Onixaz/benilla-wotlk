//! The movement flag word (`+0x44`) in 3.3.5a's own layout, the one the client keeps and the wire
//! carries (`MovementFlags`). Only the bits the transcribed functions read are named.

/// `MOVEMENTFLAG_FORWARD`.
pub const FORWARD: u32 = 0x1;
/// `MOVEMENTFLAG_BACKWARD`.
pub const BACKWARD: u32 = 0x2;
/// `MOVEMENTFLAG_STRAFE_LEFT`.
pub const STRAFE_LEFT: u32 = 0x4;
/// `MOVEMENTFLAG_STRAFE_RIGHT`.
pub const STRAFE_RIGHT: u32 = 0x8;
/// The four bits that move the unit along the ground.
pub const MOVING: u32 = FORWARD | BACKWARD | STRAFE_LEFT | STRAFE_RIGHT;
/// `MOVEMENTFLAG_LEFT`: turning left.
pub const LEFT: u32 = 0x10;
/// `MOVEMENTFLAG_RIGHT`: turning right.
pub const RIGHT: u32 = 0x20;
/// `MOVEMENTFLAG_PITCH_UP`.
pub const PITCH_UP: u32 = 0x40;
/// `MOVEMENTFLAG_PITCH_DOWN`.
pub const PITCH_DOWN: u32 = 0x80;
/// The flags that keep a unit on the movers list (`0x6eaf50`, `0x6ef860`): the moves, turns and
/// pitches, a fall, an ascent or descent.
pub const KEEPS_LISTED: u32 = 0x00c0_10ff;
/// `MOVEMENTFLAG_WALKING`: walk mode.
pub const WALKING: u32 = 0x100;
/// `MOVEMENTFLAG_ONTRANSPORT`.
pub const ON_TRANSPORT: u32 = 0x200;
/// `MOVEMENTFLAG_DISABLE_GRAVITY`: the body neither falls nor moves on the ground.
pub const DISABLE_GRAVITY: u32 = 0x400;
/// `MOVEMENTFLAG_ROOT`.
pub const ROOT: u32 = 0x800;
/// `MOVEMENTFLAG_PENDING_STOP`: a move stop waits for the fall to end.
pub const PENDING_STOP: u32 = 0x4000;
/// `MOVEMENTFLAG_PENDING_STRAFE_STOP`.
pub const PENDING_STRAFE_STOP: u32 = 0x8000;
/// `MOVEMENTFLAG_PENDING_FORWARD`: a forward start waits for the fall to end.
pub const PENDING_FORWARD: u32 = 0x1_0000;
/// `MOVEMENTFLAG_PENDING_BACKWARD`.
pub const PENDING_BACKWARD: u32 = 0x2_0000;
/// `MOVEMENTFLAG_PENDING_STRAFE_LEFT`.
pub const PENDING_STRAFE_LEFT: u32 = 0x4_0000;
/// `MOVEMENTFLAG_PENDING_STRAFE_RIGHT`.
pub const PENDING_STRAFE_RIGHT: u32 = 0x8_0000;
/// `MOVEMENTFLAG_CAN_FLY`.
pub const CAN_FLY: u32 = 0x100_0000;
/// `MOVEMENTFLAG_PENDING_ROOT`: a root waits for the fall to end.
pub const PENDING_ROOT: u32 = 0x10_0000;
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
/// `MOVEMENTFLAG_ASCENDING`.
pub const ASCENDING: u32 = 0x40_0000;
/// `MOVEMENTFLAG_DESCENDING`.
pub const DESCENDING: u32 = 0x80_0000;
/// `MOVEMENTFLAG_FLYING`: in flight.
pub const FLYING: u32 = 0x0200_0000;
/// `MOVEMENTFLAG_HOVER`: held a set height over the ground (`+0xb4`).
pub const HOVER: u32 = 0x4000_0000;
/// `MOVEMENTFLAG_WATERWALKING`: walks on liquid surfaces.
pub const WATER_WALKING: u32 = 0x1000_0000;

/// The second flag word (`+0x48`, 16 bits on the block and the wire): a water walker stands on
/// liquid whatever its pitch.
pub const WATER_WALK_AT_ANY_PITCH: u16 = 0x200;
/// The second flag word: a flyer passes through liquid surfaces rather than meeting them.
pub const FLY_INTO_WATER: u16 = 0x4000;
