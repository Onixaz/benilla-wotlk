//! The movement modes the server grants a unit we do not control: the `SMSG_SPLINE_MOVE_*` state.

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_protocol::SplineMode;
use bevy::prelude::*;

use crate::units::creature_anim::move_flags;

/// A streamed unit's server-granted movement modes as `MOVEMENTFLAGS` bits: root, water-walk,
/// feather-fall, hover, walk-mode and swim. The reference keeps one flags dword per unit
/// (the movement object at unit `+0x788`, word `+0x44`); the granted half is kept apart from
/// [`super::RemoteMotion::flags`] because the relay merge rewrites that word from every pose and a
/// creature sends none. Every unit's create or movement block seeds it with the block's standing
/// bits ([`standing_bits`], `0x6f1520` zeroes the word and merges), a creature's as a player's.
/// Absent means no modes; once inserted it lives as long as the entity, as the reference's word
/// lives as long as the unit.
#[derive(Component, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct UnitMoveModes(pub(crate) MoveFlags);

/// The pending input latches `0x4000..=0x8_0000` and spline-enabled `0x800_0000`.
const LATCHES_AND_SPLINE: MoveFlags = move_flags::PENDING_STOP
    .union(move_flags::PENDING_STRAFE_STOP)
    .union(move_flags::PENDING_FORWARD)
    .union(move_flags::PENDING_BACKWARD)
    .union(move_flags::PENDING_STRAFE_LEFT)
    .union(move_flags::PENDING_STRAFE_RIGHT)
    .union(move_flags::SPLINE_ENABLED);

/// A flags word without its motion bits: what a path leaves (`0x98c770` writes the direction).
pub(crate) const fn standing_bits(flags: MoveFlags) -> MoveFlags {
    flags.difference(
        move_flags::INTEGRATED
            .union(move_flags::FALLING_FAR)
            .union(LATCHES_AND_SPLINE)
            .union(move_flags::ON_TRANSPORT),
    )
}

/// What the flight stop (`0x98c240`, `and 0xfd3fff3f`) takes off the word: flight, the climb and
/// the pitch bits. `CAN_FLY` stays.
const FLIGHT_STOP_CLEARS: MoveFlags = move_flags::FLYING
    .union(move_flags::ASCENDING)
    .union(move_flags::DESCENDING)
    .union(move_flags::PITCH_UP)
    .union(move_flags::PITCH_DOWN);

impl UnitMoveModes {
    /// A falling path's install ends a flight (`0x98c851`-`0x98c865`), and nothing on a unit that
    /// does not fly.
    pub(crate) fn stop_flying(&mut self) {
        if self.0.intersects(move_flags::FLYING) {
            self.0.remove(FLIGHT_STOP_CLEARS);
        }
    }

    /// `apply` is the bit's direction; the run/walk opcodes' inversion is folded at the parse
    /// ([`SplineMode::WalkMode`]).
    pub(crate) fn set(&mut self, mode: SplineMode, apply: bool) {
        if apply {
            self.0.insert(mode.flag());
        } else {
            self.0.remove(mode.flag());
        }
    }

    /// `MOVEFLAG_ROOT`: the unit cannot move, jump or be splined; the reference's server-position
    /// apply refuses while the bit is set.
    pub(crate) fn rooted(self) -> bool {
        self.0.intersects(move_flags::ROOT)
    }
}

/// A unit we do not control holds the second flags word's swim-to-fly bit (`0x4000`): from
/// `MSG_MOVE_UPDATE_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY` (`0x6ef1c0`) or its acked grant. Only the
/// active mover reads it (`0x75e3d0`), so it is kept for a take-over, which puts it in the word.
#[derive(Component, Default, Clone, Copy, PartialEq, Eq, Debug)]
#[component(storage = "SparseSet")]
pub(crate) struct SwimFlyTransition;

// `MOVEFLAG_FALLING_SLOW` has no accessor: only our mover (`MoveModes::feather_fall`) and relayed
// players (their own pose flags) fall; a creature rides its spline and never does.

/// What the root apply clears from the flags word, as an AND mask: the direction, turn and pitch
/// bits (`0xff`), the pending input latches (`0xfc000`), ascending and descending; `ROOT`
/// survives. A one-shot wipe, not a gate: with no direction bits the unit fails the integration
/// test (`move_flags::INTEGRATED`) and stops rather than coasting. 3.3.5a's apply (`0x9884b8`,
/// `and 0xff203f00`) also clears [`move_flags::PENDING_ROOT`].
pub(crate) const ROOT_APPLY_WIPE: MoveFlags = MoveFlags::from_bits(0xff30_3f00);
