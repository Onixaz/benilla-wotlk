//! The move events that re-pick a unit's base animation (`0x73ed10`): the opcode a move runs
//! decides, never a changed movement flag or speed.

use benilla_movement::block::MoveBlock;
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

/// Whether a relay's move flushed off the queue re-picks (`0x6ed7e0`): as one taken in its turn, but
/// a pose (`0x6ed15a`) and a run or walk mode (`0x6ed1ad`, `0x6ed1bb`) send no event.
pub(crate) fn flushed_relay_repicks(verb: RelayVerb, flags: u32) -> bool {
    !matches!(verb, RelayVerb::Pose | RelayVerb::RunMode) && queued_relay_repicks(verb, flags)
}

/// Whether a quiet landing that took the word `old` to `now` re-picks by its moves: `0x40f` differs
/// (`0x73d33f`-`0x73d34d`). A far fall's (`0x73d329`), or a `jumped` one's (`0x73d320`), plays its
/// own anim.
fn landing_repicks(old: u32, now: u32, jumped: bool) -> bool {
    !lands_loud(old, jumped) && (old ^ now) & 0x40f != 0
}

/// Whether the landing from the word `old` plays an anim: a `jumped` one (`0x73d324`) or a far
/// fall's (`0x73d329`).
fn lands_loud(old: u32, jumped: bool) -> bool {
    jumped || old & move_flags::FALLING_FAR.bits() != 0
}

/// Whether the fall of the word `old` ended by the word `now`.
fn lands(old: u32, now: u32) -> bool {
    let falling = move_flags::FALLING.bits();
    old & falling != 0 && now & falling == 0
}

/// Whether halting the word `flags` re-picks (`0x6e9980`): the turn's and the strafe's stops are
/// events (`0x6e99c4`, `0x6e9a3a`), the forward or backward move's is not (`0x6e9a43`). A pending
/// root has dropped them all ahead (`0x9884b8`).
pub(crate) fn halt_repicks(flags: u32) -> bool {
    let turns = move_flags::LEFT | move_flags::RIGHT;
    let strafes = move_flags::STRAFE_LEFT | move_flags::STRAFE_RIGHT;
    flags & PENDING_ROOT == 0 && flags & (turns | strafes).bits() != 0
}

/// Whether a unit that travelled `was` and now travels `now` stopped in between, all in one frame:
/// the opposite move starts only from a stop, and the shuffle of a body that `eases` onto its facing
/// is asked for by the update's poll (`0x73e364`-`0x73e3d1`), behind the stop's own event.
pub(crate) fn stops_between(was: MoveFlags, now: MoveFlags, eases: bool) -> bool {
    let swapped = |a: MoveFlags, b: MoveFlags| {
        (was.contains(a) && now.contains(b)) || (was.contains(b) && now.contains(a))
    };
    if was.is_empty() || now.is_empty() {
        return !was.is_empty() && eases;
    }
    (was & now).is_empty()
        && (swapped(move_flags::FORWARD, move_flags::BACKWARD)
            || swapped(move_flags::STRAFE_LEFT, move_flags::STRAFE_RIGHT))
}

/// The flag of a root that waits for the fall's end (`0x9884b1`).
const PENDING_ROOT: u32 = 0x10_0000;

/// What an event's pick found, where the frame's own state does not say it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Found {
    /// The event came after the update's last landing, so its pick is over the landing's anim.
    pub(crate) past_landing: bool,
    /// The forward or backward move still set, and its base speed: a halt's last event runs ahead
    /// of that move's stop, which is none (`0x6e9a43`).
    pub(crate) walk: Option<(MoveFlags, f32)>,
    /// The update's landing, whether or not an event came.
    pub(crate) landed: Option<Landed>,
}

/// A landing as `0x73d2b0` found the unit, which its anim is picked from whatever the word is by
/// the update's end.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Landed {
    /// Its stamp ([`crate::net::MoveEventCue::stamp`]), 0 before the cue is told.
    pub(crate) stamp: u64,
    pub(crate) flags: MoveFlags,
    /// The base speed (`0x73d39f`).
    pub(crate) speed: f32,
    /// Whether it plays an anim (`0x73d324`, `0x73d329`): a jump's, a parabola's or a far fall's.
    pub(crate) loud: bool,
    /// A quiet landing's own re-pick (`0x73d34d`).
    pub(crate) repicks: bool,
}

/// One update's re-picks of a unit's base, in their order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Repicks {
    due: bool,
    found: Found,
}

impl Repicks {
    /// An event ran; `repicks` whether it re-picks.
    pub(crate) fn event(&mut self, repicks: bool) {
        if repicks {
            self.due = true;
            self.found.past_landing = true;
            self.found.walk = None;
        }
    }

    /// The word went from `old` to the one of `b` in a step or a status, a landing if a fall ended
    /// (`0x73d2b0`), `jumped` one whose fall started with a vertical speed.
    pub(crate) fn stepped(&mut self, old: u32, b: &MoveBlock, jumped: bool) {
        if lands(old, b.flags) {
            self.landed(old, b, jumped);
        }
    }

    /// A path of the flags `path` ran out over the word `old`: a falling or a parabolic one lands,
    /// the parabolic one loud (`0x6eb1bf`-`0x6eb1cc`), any other is an event (`0x6eb1f5`).
    pub(crate) fn path_ended(&mut self, path: u32, old: u32, b: &MoveBlock) {
        use benilla_movement::spline::{FALLS, PARABOLIC};
        if path & (FALLS | PARABOLIC) != 0 {
            self.landed(old, b, path & PARABOLIC != 0);
        } else {
            self.event(true);
        }
    }

    /// A path of the flags `path` stopped short of running out: a parabolic one lands loud
    /// (`0x6eae89`-`0x6eae9c`), any other tells nothing.
    pub(crate) fn path_stopped(&mut self, path: u32, b: &MoveBlock) {
        if path & benilla_movement::spline::PARABOLIC != 0 {
            self.landed(0, b, true);
        }
    }

    /// The landing of the word `old` in the one of `b` (`0x73d2b0`).
    fn landed(&mut self, old: u32, b: &MoveBlock, jumped: bool) {
        let repicks = landing_repicks(old, b.flags, jumped);
        let loud = lands_loud(old, jumped);
        if !loud && self.found.landed.is_some() {
            // Over the update's earlier landing a quiet one is its re-pick alone (`0x73d34d`).
            self.event(repicks);
            return;
        }
        self.found = Found {
            landed: Some(Landed {
                stamp: 0,
                flags: MoveFlags::from_bits(b.flags),
                speed: b.move_speed(false) as f32,
                loud,
                repicks,
            }),
            ..Default::default()
        };
    }

    /// The halt of the word `flags`, moving at base speed `speed` (`0x6e9980`).
    pub(crate) fn halted(&mut self, flags: u32, speed: f32) {
        if halt_repicks(flags) {
            self.event(true);
            let on = MoveFlags::from_bits(flags) & (move_flags::FORWARD | move_flags::BACKWARD);
            self.found.walk = (!on.is_empty()).then_some((on, speed));
        }
    }

    /// The cue to [tell](crate::net::MoveEventCue::tell) the unit's body, once; `None` with neither
    /// an event nor a landing.
    pub(crate) fn take(&mut self) -> Option<crate::net::MoveEventCue> {
        let Self { due, mut found } = std::mem::take(self);
        if let Some(l) = &mut found.landed {
            l.stamp = crate::net::MoveEventCue::stamp();
        }
        if due {
            Some(crate::net::MoveEventCue::finding(found))
        } else {
            found.landed.map(|_| crate::net::MoveEventCue(0, found))
        }
    }

    /// Whether any is due.
    #[cfg(test)]
    pub(crate) fn due(&self) -> bool {
        self.due || self.found.landed.is_some_and(|l| l.repicks)
    }
}

/// The turn the per-frame poll wants over the word `flags` (`0x73e2e0`-`0x73e3bc`, off under
/// `0x2e0100f`), empty for none.
pub(super) fn polled_turn(flags: MoveFlags) -> MoveFlags {
    if flags.intersects(move_flags::TURN_LATCH_VOID) {
        return MoveFlags::empty();
    }
    flags & (move_flags::LEFT | move_flags::RIGHT)
}

/// The shuffle of a turn, the left ahead (`0x73e382`-`0x73e3b7`, `0x71e1b1`-`0x71e1d7`).
fn turn_shuffle(turn: MoveFlags) -> Option<u16> {
    if turn.intersects(move_flags::LEFT) {
        Some(super::select::SHUFFLE_LEFT)
    } else {
        turn.intersects(move_flags::RIGHT)
            .then_some(super::select::SHUFFLE_RIGHT)
    }
}

/// Whether the unit may play a turn's shuffle (`0x71de90`), the poll's gate and the pick's
/// (`0x71e186`): not off the ground, under a held one-shot (`0x71df13`) or with the anim `torso`
/// refusing it.
pub(super) fn may_turn(state: &super::MovementState, held: bool, torso: Option<u16>) -> bool {
    !state.off_the_ground() && !held && !torso.is_some_and(refuses_turn)
}

/// Whether the torso's behaviour refuses the polled turn (`0x71dede`-`0x71df11`): an emote
/// (`0x71d940`), a spell cast (`0x71d380`), a thrown (`0x71da20`), bow (`0x71da60`) or rifle anim
/// (`0x71daa0`).
pub(super) fn refuses_turn(behavior: u16) -> bool {
    super::select::is_cast_anim(behavior)
        || super::select::is_emote_anim(behavior)
        || matches!(behavior, 107 | 111 | 112 | 46 | 105 | 109 | 49 | 106 | 110)
}

/// The move events the driver has seen on its unit, and how many there were.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) struct MovesSeen {
    /// Whether a pass ran: the first only takes the state.
    seeded: bool,
    /// The stamps of the unit's last move event and monster move.
    cues: (u64, u64),
    /// The stamp of its last landing.
    landing: u64,
    /// The path walk's own bits ([`super::MovementState::path`]).
    path: MoveFlags,
    /// The events so far, which the pick keys on.
    pub(super) count: u64,
}

impl MovesSeen {
    /// Whether `stamp` is an own move event's not yet taken.
    pub(super) fn is_new(&self, stamp: u64) -> bool {
        self.seeded && self.cues.0 != stamp
    }

    /// The landing of a cue if it is one not yet taken.
    pub(super) fn landing(&self, found: Found) -> Option<Landed> {
        found
            .landed
            .filter(|l| self.seeded && l.stamp != self.landing)
    }

    /// Takes the stamps, the landing and the path walk of this pass, a new model's first one too, whose
    /// display change plays no landing (`0x73e410`); whether they hold a new event, `quiet` the landing's own.
    pub(super) fn take(
        &mut self,
        cues: (u64, u64),
        landing: Option<Landed>,
        quiet: bool,
        path: Option<MoveFlags>,
    ) -> bool {
        let walked = path.is_some_and(|p| p != self.path);
        let new = self.seeded && (self.cues != cues || quiet || walked);
        (self.seeded, self.cues, self.path) = (true, cues, path.unwrap_or_default());
        self.landing = landing.map_or(self.landing, |l| l.stamp);
        self.count += u64::from(new);
        new
    }

    /// Takes the turn this pass polls over the anim `base` requested on bone 0; whether it re-picks:
    /// each pass that anim is not the turn's own shuffle (`0x73e3bc`), a turn's end never
    /// (`0x73e3ac`, which `0x71de90` refuses).
    pub(super) fn polls(&mut self, turn: MoveFlags, base: Option<u16>) -> bool {
        let new = turn_shuffle(turn).is_some_and(|shuffle| base != Some(shuffle));
        self.count += u64::from(new);
        new
    }
}

#[cfg(test)]
mod tests {
    use super::super::{AirState, MovementState};
    use super::*;

    const FALLING: u32 = move_flags::FALLING.bits();
    const FORWARD: u32 = move_flags::FORWARD.bits();

    fn word(flags: u32) -> MoveBlock {
        MoveBlock {
            flags,
            run_speed: 7.0,
            ..Default::default()
        }
    }

    #[test]
    fn a_flushed_pose_or_run_mode_sends_no_event() {
        for verb in [RelayVerb::Pose, RelayVerb::RunMode] {
            assert!(queued_relay_repicks(verb, FORWARD));
            assert!(!flushed_relay_repicks(verb, FORWARD), "{verb:?}");
        }
        let speed = RelayVerb::Value(Some(SpeedKind::Run));
        for verb in [speed, RelayVerb::Teleport, RelayVerb::Root(true)] {
            assert!(flushed_relay_repicks(verb, FORWARD), "{verb:?}");
        }
        assert!(!flushed_relay_repicks(speed, 0));
    }

    /// The last landing decides what the pick is over, and the last event which one it is.
    #[test]
    fn an_updates_re_picks_know_the_landing_they_follow() {
        let past = |f: &dyn Fn(&mut Repicks)| {
            let mut r = Repicks::default();
            f(&mut r);
            r.take().map(|c| (c.0 != 0).then_some(c.1.past_landing))
        };
        let land = |r: &mut Repicks| r.stepped(FALLING | FORWARD, &word(FORWARD), true);
        assert_eq!(past(&|r| land(r)), Some(None), "its own anim, no event");
        assert_eq!(past(&|r| r.event(false)), None);
        assert_eq!(past(&|r| r.event(true)), Some(Some(true)));
        assert_eq!(
            past(&|r| {
                land(r);
                r.event(true);
            }),
            Some(Some(true))
        );
        assert_eq!(
            past(&|r| {
                r.event(true);
                land(r);
            }),
            Some(Some(false))
        );
        assert_eq!(
            past(&|r| {
                r.event(true);
                land(r);
                r.event(false);
            }),
            Some(Some(false)),
            "an event that re-picks nothing"
        );
        let mut r = Repicks::default();
        r.event(true);
        assert!(r.take().is_some());
        assert_eq!(r.take(), None, "once");
    }

    /// The landing keeps the word and base speed it found whatever follows (`0x73d358`-`0x73d39f`);
    /// a quiet one over it is its re-pick alone (`0x73d34d`), a loud one a landing of its own.
    #[test]
    fn an_update_tells_the_word_its_landing_found() {
        const FAR: u32 = move_flags::FALLING_FAR.bits();
        let mut r = Repicks::default();
        r.stepped(FALLING | FORWARD, &word(FORWARD), true);
        r.event(true);
        r.stepped(FALLING | FORWARD, &word(0), false);
        let l = r.take().and_then(|c| c.1.landed).expect("told");
        assert_eq!((l.flags, l.speed), (move_flags::FORWARD, 7.0));
        assert!(l.loud, "the jump's, not the quiet one's over it");
        r.stepped(FALLING, &word(0), false);
        let l = r.take().and_then(|c| c.1.landed).expect("told");
        assert!(!l.loud);
        r.stepped(FALLING, &word(0), true);
        r.stepped(FALLING | FAR, &word(FORWARD), false);
        let l = r.take().and_then(|c| c.1.landed).expect("told");
        assert_eq!(l.flags, move_flags::FORWARD, "the loud one after it");
        assert!(l.loud, "far");
    }

    /// A path that ran out lands if it fell or flew a parabola, the parabola loud whatever the word
    /// says of a fall (`0x6eb1bf`-`0x6eb1cc`); any other's end is an event (`0x6eb1f5`).
    #[test]
    fn a_paths_end_lands_or_is_an_event() {
        use benilla_movement::spline::{FALLS, PARABOLIC};
        for (path, old, event, loud) in [
            (0, FORWARD, true, None),
            (FALLS, FORWARD, false, Some(false)),
            (PARABOLIC, FORWARD, false, Some(true)),
            (PARABOLIC, FORWARD | FALLING, true, Some(true)),
        ] {
            let mut r = Repicks::default();
            r.path_ended(path, old, &word(0));
            r.stepped(old, &word(0), false);
            let cue = r.take().expect("told");
            assert_eq!(cue.0 != 0, event, "{path:#x} {old:#x}");
            assert_eq!(cue.1.landed.map(|l| l.loud), loud, "{path:#x} {old:#x}");
        }
        let mut r = Repicks::default();
        r.path_ended(FALLS, FORWARD, &word(0));
        assert!(r.due(), "a quiet landing whose move stopped re-picks");
    }

    /// A path stopped short lands a parabola loud (`0x6eae9c`) and tells nothing of another.
    #[test]
    fn a_path_stopped_short_lands_only_a_parabola() {
        use benilla_movement::spline::{FALLS, PARABOLIC};
        for (path, loud) in [(0, None), (FALLS, None), (PARABOLIC, Some(true))] {
            let mut r = Repicks::default();
            r.path_stopped(path, &word(move_flags::ROOT.bits()));
            let cue = r.take();
            assert!(cue.is_none_or(|c| c.0 == 0), "{path:#x}: no event");
            let landed = cue.and_then(|c| c.1.landed);
            assert_eq!(landed.map(|l| l.loud), loud, "{path:#x}");
        }
    }

    /// What a frame tells after an earlier telling keeps the landing before its event, and puts its
    /// landing past the event before it.
    #[test]
    fn a_cue_keeps_the_order_of_what_it_is_told() {
        let event = |cue: &mut crate::net::MoveEventCue| {
            let mut r = Repicks::default();
            r.event(true);
            cue.tell(r.take().expect("told"));
        };
        let land = |cue: &mut crate::net::MoveEventCue| {
            let mut r = Repicks::default();
            r.stepped(FALLING, &word(0), true);
            cue.tell(r.take().expect("told"));
        };
        let mut cue = crate::net::MoveEventCue::default();
        land(&mut cue);
        event(&mut cue);
        assert!(cue.1.landed.is_some() && cue.1.past_landing);
        land(&mut cue);
        assert!(cue.1.landed.is_some() && !cue.1.past_landing);
    }

    /// A landing alone leaves an event not yet taken standing.
    #[test]
    fn a_landing_leaves_the_event_a_body_holds() {
        let mut cue = crate::net::MoveEventCue::next();
        let event = cue.0;
        let mut r = Repicks::default();
        r.stepped(FALLING | FORWARD, &word(FORWARD), true);
        cue.tell(r.take().expect("told"));
        assert_eq!(cue.0, event);
        assert!(cue.1.landed.is_some());
        r.event(true);
        cue.tell(r.take().expect("told"));
        assert_ne!(cue.0, event);
    }

    /// A halt's event finds the forward or backward move and its speed (`0x6e9a43`), a later one
    /// does not; a pending root has dropped the moves and turns first (`0x9884b8`).
    #[test]
    fn a_halts_re_pick_finds_the_move_its_stop_leaves() {
        let walk = |flags: MoveFlags| {
            let mut r = Repicks::default();
            r.halted(flags.bits(), 7.0);
            r.take().map(|c| c.1.walk)
        };
        let (fwd, back) = (move_flags::FORWARD, move_flags::BACKWARD);
        assert_eq!(walk(MoveFlags::empty()), None);
        assert_eq!(walk(fwd), None);
        assert_eq!(walk(fwd | move_flags::LEFT), Some(Some((fwd, 7.0))));
        assert_eq!(
            walk(back | move_flags::STRAFE_LEFT),
            Some(Some((back, 7.0)))
        );
        assert_eq!(walk(move_flags::STRAFE_RIGHT), Some(None));
        let rooted = MoveFlags::from_bits(PENDING_ROOT);
        assert_eq!(walk(rooted | fwd | move_flags::RIGHT), None);
        let mut r = Repicks::default();
        r.halted((fwd | move_flags::LEFT).bits(), 7.0);
        r.event(true);
        assert_eq!(r.take().unwrap().1.walk, None, "the later event");
    }

    /// `0x71de90` over `0x71c720`: a falling path skips the gravity tests (`0x71c735`), a flying one
    /// alone is off the ground (`0x71c74b`), as is the second word's `0x4` (`0x71c752`).
    #[test]
    fn a_turn_plays_on_the_ground_with_nothing_held() {
        use benilla_movement::block::{MoveBlock, SplineFall};
        let on = |flags: u32, flags2: u16, spline: Option<u32>| MovementState {
            flags: MoveFlags::from_bits(flags),
            air: Some(AirState::of(&MoveBlock {
                flags,
                flags2,
                spline: spline.map(|flags| SplineFall {
                    flags,
                    ..Default::default()
                }),
                ..Default::default()
            })),
            ..Default::default()
        };
        let gravity = move_flags::DISABLE_GRAVITY.bits();
        let hover = move_flags::HOVER.bits();
        for (state, want) in [
            (on(0, 0, None), true),
            (on(0, 0x4, None), false),
            (on(gravity, 0, None), false),
            (on(hover, 0, None), false),
            (on(move_flags::SWIMMING.bits(), 0, None), false),
            (on(move_flags::FLYING.bits(), 0, None), false),
            (on(0, 0, Some(0x2000)), false),
            (on(0, 0, Some(0x2000 | 0x400)), true),
            (on(gravity, 0x4, Some(0x200)), true),
            (on(hover, 0, Some(0x200)), false),
        ] {
            assert_eq!(
                may_turn(&state, false, None),
                want,
                "{:?} {:?}",
                state.flags,
                state.air
            );
            assert_eq!(
                may_turn(&state, false, Some(5)),
                want,
                "{:?} {:?}",
                state.flags,
                state.air
            );
            assert!(!may_turn(&state, true, None), "a held one-shot");
            assert!(!may_turn(&state, false, Some(60)), "an emote");
        }
    }
}
