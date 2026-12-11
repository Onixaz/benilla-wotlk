//! The flags a mover asks the world's facet query with: which kinds of geometry it collides with.

use crate::block::MoveBlock;
use crate::flags::{FLYING, FLY_INTO_WATER, SWIMMING, WATER_WALKING, WATER_WALK_AT_ANY_PITCH};

/// The query bits every mover asks for; a unit the client controls asks [`CONTROLLED`], any
/// other [`UNCONTROLLED`].
pub const CONTROLLED: u32 = 0x0010_0111;
/// [`CONTROLLED`] with `0x2000` added, for a unit the client does not control.
pub const UNCONTROLLED: u32 = 0x0010_2111;
/// Asked for the unit this client moves.
pub const ACTIVE_MOVER: u32 = 0x8000_0000;
/// The liquid surfaces: a flyer meets them, and the liquid list's gather asks for them alone.
pub const LIQUID: u32 = 0x2_0000;
/// Liquid surfaces for a water walker that is not swimming.
pub const WATER_SURFACE: u32 = 0x1_0000;
/// Asked in flight.
pub const IN_FLIGHT: u32 = 0x200;
/// Asked for a ghost.
pub const GHOST: u32 = 0x8000;
/// Keeps only the facets a body can stand on, `n.z ≥ cos 50°`.
pub const WALKABLE_ONLY: u32 = 0x4000;

/// The steepest downward pitch at which a water walker still stands on liquid (`0xa37f60`,
/// `−0.6457718`).
const WATER_WALK_PITCH: f32 = f32::from_bits(0xbf25_514d);

/// What the query asks of the unit that owns the block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mover {
    /// The client controls the unit (`0x716710`), the answer the crate's other
    /// `locally_controlled` arguments carry.
    pub locally_controlled: bool,
    /// The unit is the one this client moves: bit `0x400` of the unit's state word at
    /// `unit+0xa30` (`0x714ac0`).
    pub active_mover: bool,
    /// The unit is a player (type mask `0x10`) whose `PLAYER_FLAGS` has the ghost bit, `0x10`.
    pub ghost: bool,
}

/// The query flags (`0x75e3d0`). A water walker that is not swimming adds the liquid surfaces
/// while it pitches above `−0.6457718` (not at a NaN pitch) or holds
/// [`WATER_WALK_AT_ANY_PITCH`]; a flyer adds [`IN_FLIGHT`], and the liquid unless it holds
/// [`FLY_INTO_WATER`].
pub fn collides_with(b: &MoveBlock, m: &Mover) -> u32 {
    let mut q = if m.locally_controlled {
        CONTROLLED
    } else {
        UNCONTROLLED
    };
    if m.active_mover {
        q |= ACTIVE_MOVER;
    }
    if b.flags & WATER_WALKING != 0 && b.flags & SWIMMING == 0 {
        // `0x75e420`: only an ordered `limit < pitch` passes; NaN falls to the second word.
        if f64::from(WATER_WALK_PITCH) < f64::from(b.pitch)
            || b.flags2 & WATER_WALK_AT_ANY_PITCH != 0
        {
            q |= WATER_SURFACE;
        }
    }
    if b.flags & FLYING != 0 {
        q |= IN_FLIGHT;
        if b.flags2 & FLY_INTO_WATER == 0 {
            q |= LIQUID;
        }
    }
    if m.ghost {
        q |= GHOST;
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walker(pitch: f32, flags2: u16) -> MoveBlock {
        MoveBlock {
            flags: WATER_WALKING,
            pitch,
            flags2,
            ..MoveBlock::default()
        }
    }

    #[test]
    fn a_water_walker_stands_on_liquid_above_the_pitch_limit() {
        let m = Mover::default();
        let above = f32::from_bits(WATER_WALK_PITCH.to_bits() - 1);
        assert_eq!(
            collides_with(&walker(above, 0), &m),
            UNCONTROLLED | WATER_SURFACE
        );
        assert_eq!(
            collides_with(&walker(WATER_WALK_PITCH, 0), &m),
            UNCONTROLLED
        );
        assert_eq!(collides_with(&walker(f32::NAN, 0), &m), UNCONTROLLED);
        assert_eq!(
            collides_with(&walker(f32::NAN, WATER_WALK_AT_ANY_PITCH), &m),
            UNCONTROLLED | WATER_SURFACE
        );
    }

    #[test]
    fn a_flyer_meets_liquid_unless_it_flies_into_water() {
        let m = Mover {
            locally_controlled: true,
            active_mover: true,
            ghost: true,
        };
        let mut b = MoveBlock {
            flags: FLYING,
            ..MoveBlock::default()
        };
        let base = CONTROLLED | ACTIVE_MOVER | GHOST | IN_FLIGHT;
        assert_eq!(collides_with(&b, &m), base | LIQUID);
        b.flags2 = FLY_INTO_WATER;
        assert_eq!(collides_with(&b, &m), base);
    }
}
