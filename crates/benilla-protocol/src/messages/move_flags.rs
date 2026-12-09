//! The movement flag word, `MovementFlags`, in 3.3.5a's layout: the word the client keeps in the
//! movement block at `+0x44` and the one the wire carries. It is the only layout benilla uses.

use std::fmt;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, BitXor, Not};

/// A movement flag word.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct MoveFlags(u32);

pub const NONE: MoveFlags = MoveFlags(0);
pub const FORWARD: MoveFlags = MoveFlags(0x1);
pub const BACKWARD: MoveFlags = MoveFlags(0x2);
pub const STRAFE_LEFT: MoveFlags = MoveFlags(0x4);
pub const STRAFE_RIGHT: MoveFlags = MoveFlags(0x8);
pub const LEFT: MoveFlags = MoveFlags(0x10);
pub const RIGHT: MoveFlags = MoveFlags(0x20);
pub const PITCH_UP: MoveFlags = MoveFlags(0x40);
pub const PITCH_DOWN: MoveFlags = MoveFlags(0x80);
pub const WALKING: MoveFlags = MoveFlags(0x100);
/// The status carries a transport tail: the pose in the transport's frame.
pub const ON_TRANSPORT: MoveFlags = MoveFlags(0x200);
pub const DISABLE_GRAVITY: MoveFlags = MoveFlags(0x400);
pub const ROOT: MoveFlags = MoveFlags(0x800);
/// Airborne, the fall clock running; the status carries the jump tail.
pub const FALLING: MoveFlags = MoveFlags(0x1000);
/// The fall has dropped far enough to count (latched by `0x75cf80`).
pub const FALLING_FAR: MoveFlags = MoveFlags(0x2000);
pub const PENDING_STOP: MoveFlags = MoveFlags(0x4000);
pub const PENDING_STRAFE_STOP: MoveFlags = MoveFlags(0x8000);
pub const PENDING_FORWARD: MoveFlags = MoveFlags(0x1_0000);
pub const PENDING_BACKWARD: MoveFlags = MoveFlags(0x2_0000);
pub const PENDING_STRAFE_LEFT: MoveFlags = MoveFlags(0x4_0000);
pub const PENDING_STRAFE_RIGHT: MoveFlags = MoveFlags(0x8_0000);
/// Set by a launch or a root taken while falling, made a root by the fall stop (`0x9884b8`).
pub const PENDING_ROOT: MoveFlags = MoveFlags(0x10_0000);
pub const SWIMMING: MoveFlags = MoveFlags(0x20_0000);
/// Set by the ascend start (`0x9898e0`), cleared with [`DESCENDING`] by its stop
/// (`0x989940`).
pub const ASCENDING: MoveFlags = MoveFlags(0x40_0000);
pub const DESCENDING: MoveFlags = MoveFlags(0x80_0000);
/// Set and cleared only by `SMSG_MOVE_SET_CAN_FLY` / `UNSET` (`0x6ef860` events 47, 48).
pub const CAN_FLY: MoveFlags = MoveFlags(0x100_0000);
pub const FLYING: MoveFlags = MoveFlags(0x200_0000);
/// The status carries the spline elevation.
pub const SPLINE_ELEVATION: MoveFlags = MoveFlags(0x400_0000);
/// A spline moves the unit; a mover block carries it.
pub const SPLINE_ENABLED: MoveFlags = MoveFlags(0x800_0000);
pub const WATERWALKING: MoveFlags = MoveFlags(0x1000_0000);
/// Feather fall: terminal speed 7 yd/s.
pub const FALLING_SLOW: MoveFlags = MoveFlags(0x2000_0000);
pub const HOVER: MoveFlags = MoveFlags(0x4000_0000);

/// The four direction bits.
pub const DIRECTIONS: MoveFlags = MoveFlags(0xf);
/// The two turn bits.
pub const TURNS: MoveFlags = MoveFlags(0x30);
/// The two pitch bits.
pub const PITCHES: MoveFlags = MoveFlags(0xc0);

impl MoveFlags {
    /// The word with no bit set.
    pub const fn empty() -> Self {
        Self(0)
    }

    /// The word as the wire carries it.
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// The word's bits.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether any bit of `other` is set.
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The word with `other`'s bits set too.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The word without `other`'s bits.
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    /// Sets or clears `other`'s bits.
    pub fn set(&mut self, other: Self, on: bool) {
        if on {
            self.insert(other);
        } else {
            self.remove(other);
        }
    }
}

impl BitOr for MoveFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for MoveFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for MoveFlags {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for MoveFlags {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl BitXor for MoveFlags {
    type Output = Self;
    fn bitxor(self, rhs: Self) -> Self {
        Self(self.0 ^ rhs.0)
    }
}

impl Not for MoveFlags {
    type Output = Self;
    fn not(self) -> Self {
        Self(!self.0)
    }
}

impl fmt::Debug for MoveFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MoveFlags({:#010x})", self.0)
    }
}

impl fmt::LowerHex for MoveFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bits_are_the_wires() {
        assert_eq!(ON_TRANSPORT.bits(), 0x200);
        assert_eq!(ROOT.bits(), 0x800);
        assert_eq!(FALLING.bits(), 0x1000);
        assert_eq!(FALLING_FAR.bits(), 0x2000);
        assert_eq!(PENDING_ROOT.bits(), 0x10_0000);
        assert_eq!(FLYING.bits(), 0x200_0000);
        assert_eq!(SPLINE_ENABLED.bits(), 0x800_0000);
    }

    #[test]
    fn contains_needs_every_bit_and_intersects_any() {
        let w = FORWARD | FALLING;
        assert!(w.contains(FALLING));
        assert!(!w.contains(FALLING | ROOT));
        assert!(w.intersects(FALLING | ROOT));
        let mut v = w;
        v.set(FORWARD, false);
        assert_eq!(v, FALLING);
    }
}
