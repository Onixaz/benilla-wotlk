//! The move events that re-pick a unit's base animation (`0x73ed10`): the opcode a move runs
//! decides, never a changed movement flag or speed.

use benilla_protocol::{RelayVerb, SpeedKind};

use super::move_flags::{self, MoveFlags};

/// The flags under which a run or walk mode or a speed re-picks (`0x73ee01`): the directions,
/// `FALLING`, the ascent and the descent.
const BUSY: MoveFlags = MoveFlags::from_bits(0x00c0_100f);

/// Whether a run or walk mode event re-picks over the word `flags` (`0x73edfb` -> `0x73ee14`).
pub(crate) fn run_mode_repicks(flags: u32) -> bool {
    flags & BUSY.bits() != 0
}

/// Whether the event of a speed set over the word `flags` re-picks (`0x73edfb` -> `0x73ee14`): the
/// seven move speeds, never the turn and pitch rates (`0x73ef11`).
pub(crate) fn speed_repicks(kind: SpeedKind, flags: u32) -> bool {
    !matches!(kind, SpeedKind::TurnRate | SpeedKind::PitchRate) && run_mode_repicks(flags)
}

/// Whether a relayed move taken off the queue re-picks: its executor event (`0x6ef860` ->
/// `0x7413f0`) over the word `flags` it finds.
pub(crate) fn queued_relay_repicks(verb: RelayVerb, flags: u32) -> bool {
    match verb {
        RelayVerb::Pose | RelayVerb::Teleport | RelayVerb::Root(true) | RelayVerb::Gravity => true,
        RelayVerb::RunMode => run_mode_repicks(flags),
        RelayVerb::Value(Some(kind)) => speed_repicks(kind, flags),
        // No event (`0x6f0791`), one the switch passes over (`0x73ef11`), can-fly's bit clear
        // (`0x73ee1e`), or the jump's own play (`0x73ed7f`).
        RelayVerb::Value(None)
        | RelayVerb::Root(false)
        | RelayVerb::Status
        | RelayVerb::Heartbeat
        | RelayVerb::Jump
        | RelayVerb::SwimFlyTransition(_)
        | RelayVerb::Hover
        | RelayVerb::WaterWalk
        | RelayVerb::CanFly => false,
    }
}

/// Whether a landing that took the word `old` to `now` re-picks by its moves: `0x40f` differs
/// (`0x73d33f`-`0x73d34d`). A jump's or a far fall's landing plays its own anim.
pub(crate) fn landing_repicks(old: u32, now: u32) -> bool {
    let (falling, moves) = (move_flags::FALLING.bits(), 0x40f);
    old & falling != 0 && now & falling == 0 && (old ^ now) & moves != 0
}

/// Whether halting the word `flags` re-picks (`0x6e9980`): the turn's and the strafe's stops are
/// events (`0x6e99c4`, `0x6e9a3a`), the forward or backward move's is not (`0x6e9a43`).
pub(crate) fn halt_repicks(flags: u32) -> bool {
    let turns = move_flags::LEFT | move_flags::RIGHT;
    let strafes = move_flags::STRAFE_LEFT | move_flags::STRAFE_RIGHT;
    flags & (turns | strafes).bits() != 0
}

/// The turn the per-frame poll wants over the word `flags` (`0x73e2e0`-`0x73e3bc`, off under
/// `0x2e0100f`), empty for none.
pub(super) fn polled_turn(flags: MoveFlags) -> MoveFlags {
    if flags.intersects(move_flags::TURN_LATCH_VOID) {
        return MoveFlags::empty();
    }
    flags & (move_flags::LEFT | move_flags::RIGHT)
}

/// Whether the torso's behaviour refuses the polled turn (`0x71dede`-`0x71df11`): an emote
/// (`0x71d940`), a spell cast (`0x71d380`), a thrown (`0x71da20`), bow (`0x71da60`) or rifle anim
/// (`0x71daa0`).
pub(super) fn refuses_turn(behavior: u16) -> bool {
    super::select::is_cast_anim(behavior)
        || matches!(behavior,
            60..=74 | 76..=78 | 80..=84 | 113 | 136..=138 | 178 | 185 | 186 | 195
            | 107 | 111 | 112
            | 46 | 105 | 109
            | 49 | 106 | 110)
}

/// The move events the driver has seen on its unit, and how many there were.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) struct MovesSeen {
    /// Whether a pass ran: the first only takes the state.
    seeded: bool,
    /// The stamps of the unit's last move event and monster move.
    cues: (u64, u64),
    /// The path walk's own bits ([`super::MovementState::path`]).
    path: MoveFlags,
    /// The polled turn (`0x73e3d1`).
    turn: MoveFlags,
    /// The events so far, which the pick keys on.
    pub(super) count: u64,
}

impl MovesSeen {
    /// Takes the stamps and the path walk of this pass; whether they hold a new event.
    pub(super) fn take(&mut self, cues: (u64, u64), path: Option<MoveFlags>) -> bool {
        let walked = path.is_some_and(|p| p != self.path);
        let new = self.seeded && (self.cues != cues || walked);
        (self.seeded, self.cues, self.path) = (true, cues, path.unwrap_or_default());
        self.count += u64::from(new);
        new
    }

    /// Takes the turn this pass polls; whether it is a new one, a turn's end being none
    /// (`0x73e3ac`, which `0x71de90` refuses).
    pub(super) fn take_turn(&mut self, turn: MoveFlags) -> bool {
        let new = !turn.is_empty() && turn != self.turn;
        self.turn = turn;
        self.count += u64::from(new);
        new
    }
}
