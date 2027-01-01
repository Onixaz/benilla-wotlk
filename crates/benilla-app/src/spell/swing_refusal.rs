//! The melee swing refusal: what the client does with the server's answers to a
//! `CMSG_ATTACKSWING` it will not honour.
//!
//! Six opcodes, four arms: `0x145` NOTINRANGE and `0x146` BADFACING latch a message; `0x148`
//! DEADTARGET, `0x149` CANT_ATTACK and `0x14e` `SMSG_CANCEL_COMBAT` (whose body is arm 4's byte for
//! byte) stop the attack silently; `0x147` NOTSTANDING is never registered, and vmangos never sends
//! it.
//!
//! The server sends a refusal only on its edge (vmangos `Unit.cpp:406-472`), so the repeat the
//! player sees is the client's own latch and cooldown:
//!
//! ```text
//! (0x145 NOTINRANGE)  latch(1)
//! (0x146 BADFACING)   latch(2)
//! (0x148 DEADTARGET / 0x149 CANT_ATTACK)          ; no message, StopAttack only
//!
//! latch(c):   code = c ; due = now                           ; the code + "show at"
//!
//! the local player's tick:
//!             this is the active player          else out
//!             [this+0xa20] != 0                  else out   ; an attack target is set
//!             now - due >= 0                     else out
//!             code == 1 -> error 0xd8 | == 2 -> error 0xd7 | else out
//!             due = now + 0xfa0                             ; re-arm, 4000 ms
//! ```
//!
//! So the first line shows on the next tick and repeats every 4 s while the latch stands. A landed
//! swing clears it: when the attacker is the active player and the victim resolves,
//! `SMSG_ATTACKERSTATEUPDATE`'s arm calls a routine whose first act is `latch(0)`. A second refusal
//! rewrites the deadline to now, defeating the cooldown, and the re-arm precedes the print, so it
//! happens even when the string is missing. Both edges ride one message ([`SwingRefusalEdge`]) so
//! they are consumed in packet order.

use std::time::Duration;

use benilla_protocol::messages::AttackSwingError;
use bevy::prelude::*;

use crate::units::creature_anim::Engaged;
use crate::windows::action::signals::{QueuedSignals, SignalSink};
use benilla_session::net::SelfPlayer;
use benilla_ui::frames::action::errors::UiError;

/// The reference's re-arm interval.
const REPEAT: Duration = Duration::from_millis(0xfa0);

/// One edge of the swing-refusal seam, off the net drain in packet order.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) enum SwingRefusalEdge {
    /// The server refused our swing with a latching code (`0x145`/`0x146`); the silent arm and
    /// `SMSG_CANCEL_COMBAT` tear down in their handler's turn ([`crate::units::creature_anim`]).
    Refused(AttackSwingError),
    /// One of our swings landed on a victim we can see. The write site applies both gates: the
    /// attacker is the local player and the victim resolves as a unit; benilla checks presence
    /// only, which is equivalent since the victim is always a unit or player.
    Landed,
}

/// The latched refusal: the reference's code and due time (the absolute time the next line shows).
/// `None` is code 0, whose timestamp the tick never reads.
#[derive(Resource, Default)]
struct SwingRefusal(Option<(Latched, Duration)>);

/// The two refusals that latch; arm 4 writes no latch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Latched {
    /// Code 1: error `0xd8`, `ERR_BADATTACKPOS`.
    NotInRange,
    /// Code 2: error `0xd7`, `ERR_BADATTACKFACING`.
    BadFacing,
}

impl Latched {
    /// The `GlobalStrings.lua` key the reference's error id resolves to.
    const fn key(self) -> &'static str {
        match self {
            Self::NotInRange => "ERR_BADATTACKPOS",
            Self::BadFacing => "ERR_BADATTACKFACING",
        }
    }
}

impl SwingRefusal {
    /// `latch(code)` (`0x6cee70`): latch the refusal, due now.
    fn latch(&mut self, code: Latched, now: Duration) {
        self.0 = Some((code, now));
    }

    /// `latch(0)`: drop the latch.
    fn clear(&mut self) {
        self.0 = None;
    }
}

/// Consume this frame's edges in packet order: latch a refusal, clear on a landing.
fn apply_swing_refusals(
    mut edges: MessageReader<SwingRefusalEdge>,
    time: Res<Time>,
    mut refusal: ResMut<SwingRefusal>,
) {
    for edge in edges.read() {
        match edge {
            SwingRefusalEdge::Refused(AttackSwingError::NotInRange) => {
                debug!("swing refused: out of range");
                refusal.latch(Latched::NotInRange, time.elapsed());
            }
            SwingRefusalEdge::Refused(AttackSwingError::BadFacing) => {
                debug!("swing refused: bad facing");
                refusal.latch(Latched::BadFacing, time.elapsed());
            }
            // The silent arm never writes an edge: its handler tears down in its turn.
            SwingRefusalEdge::Refused(AttackSwingError::DeadOrUnattackable) => {}
            SwingRefusalEdge::Landed => refusal.clear(),
        }
    }
}

/// The reference's per-player tick (`0x6d5eb0`), gated in its order: an attack target set
/// ([`Engaged`] is `[+0xa20]`), the cooldown, then the code; it re-arms only when a line shows. It
/// runs once per rendered frame, as an `Update` system does.
fn show_swing_refusal(world: &mut World) {
    crate::ui_host::script_calls::raising_step(world, show_swing_refusal_body);
}

/// [`show_swing_refusal`]'s body: what it raises fires as the step returns.
fn show_swing_refusal_body(
    time: Res<Time>,
    mut refusal: ResMut<SwingRefusal>,
    engaged: Query<(), (With<SelfPlayer>, With<Engaged>)>,
    mut lines: QueuedSignals,
) {
    let Some((code, due)) = refusal.0 else {
        return;
    };
    if engaged.is_empty() {
        return; // `[+0xa20] == 0`: no attack target
    }
    let now = time.elapsed();
    if now < due {
        return;
    }
    refusal.0 = Some((code, now + REPEAT));
    // The tick's line shows in the tick, as its message display runs there.
    lines.line(UiError::key(code.key()));
}

/// Entering the world drops the latch: the reference clears it from the game's initialization,
/// which runs once per world entry.
fn on_world_enter(mut refusal: ResMut<SwingRefusal>) {
    refusal.clear();
}

pub(crate) struct SwingRefusalPlugin;

impl Plugin for SwingRefusalPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SwingRefusal>()
            .add_message::<SwingRefusalEdge>()
            .add_systems(
                Update,
                // In the poll after the drain that writes the edges and the rank pass, before the
                // feeds; chained so a refusal latches before the tick.
                (apply_swing_refusals, show_swing_refusal)
                    .chain()
                    .in_set(crate::game_loop::NetStep::Raise)
                    .after(crate::windows::action::ActionRanks)
                    .before(crate::ui_host::script::UiFeed),
            )
            .add_systems(
                OnEnter(benilla_session::char_select::ClientState::InWorld),
                on_world_enter,
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// The latch makes the line due immediately; the re-arm is 4 s later.
    #[test]
    fn the_first_line_is_immediate_and_the_repeat_is_four_seconds() {
        let mut r = SwingRefusal::default();
        r.latch(Latched::NotInRange, secs(100));
        assert_eq!(
            r.0,
            Some((Latched::NotInRange, secs(100))),
            "due now, not in 4 s"
        );
        assert_eq!(secs(100) + REPEAT, Duration::from_millis(104_000));
    }

    /// A second refusal defeats the 4 s cooldown: the latch writes the deadline unconditionally.
    #[test]
    fn a_second_refusal_packet_defeats_the_cooldown() {
        let mut r = SwingRefusal::default();
        r.latch(Latched::NotInRange, secs(100));
        // The tick shows the line and re-arms for 104 s,
        r.0 = Some((Latched::NotInRange, secs(100) + REPEAT));
        // and a second packet one second later puts it due now.
        r.latch(Latched::BadFacing, secs(101));
        assert_eq!(r.0, Some((Latched::BadFacing, secs(101))));
    }

    /// A landed swing clears it.
    #[test]
    fn a_landed_swing_clears_the_latch() {
        let mut r = SwingRefusal::default();
        r.latch(Latched::BadFacing, secs(5));
        r.clear();
        assert_eq!(r.0, None);
    }

    /// The keys are the catalog's error rows `0xe7` and `0xe6`.
    #[test]
    fn the_two_keys_are_the_reference_error_ids() {
        let pos = benilla_ui::messages::by_key(Latched::NotInRange.key()).expect("0xe7 is a row");
        let facing = benilla_ui::messages::by_key(Latched::BadFacing.key()).expect("0xe6 is a row");
        assert_eq!(pos.id, 0xe7);
        assert_eq!(facing.id, 0xe6);
        // Both go to the red error line, by the catalog's own `kind`.
        assert_eq!(pos.kind, benilla_ui::messages::MsgKind::Error);
        assert_eq!(facing.kind, benilla_ui::messages::MsgKind::Error);
    }

    /// The line shows inside the tick, its due time already moved on (`0xfa0` ms), so the next tick
    /// is silent.
    #[test]
    fn the_line_shows_inside_the_tick() {
        let mut rig = crate::ui_host::script_calls::raise_step_tests::RaiseRig::new(
            &["UI_ERROR_MESSAGE"],
            "(...)",
        );
        rig.lua("ERR_BADATTACKFACING = 'facing'");
        let me = rig.me;
        rig.world().entity_mut(me).insert(Engaged(0x9));
        rig.world()
            .resource_mut::<SwingRefusal>()
            .latch(Latched::BadFacing, Duration::ZERO);
        assert_eq!(rig.frame(show_swing_refusal), ["UI_ERROR_MESSAGE facing 1"]);
        assert!(rig.frame(show_swing_refusal).is_empty(), "re-armed");
    }
}
