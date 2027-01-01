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
//! our player's pre-animate (0x6d5eb0), in the scene's render:
//!             this is the active player          else out
//!             [this+0xa20] != 0                  else out   ; an attack target is set
//!             now - due >= 0                     else out
//!             code == 1 -> error 0xd8 | == 2 -> error 0xd7 | else out
//!             due = now + 0xfa0                             ; re-arm, 4000 ms
//! ```
//!
//! So the first line shows in the frame's render and repeats every 4 s while the latch stands. A
//! landed swing clears it: when the attacker is the active player and the victim resolves,
//! `SMSG_ATTACKERSTATEUPDATE`'s arm calls a routine whose first act is `latch(0)`. A second refusal
//! rewrites the deadline to now, defeating the cooldown, and the re-arm precedes the print, so it
//! happens even when the string is missing. Each packet's handler writes the latch itself.

use std::time::Duration;

use benilla_protocol::messages::AttackSwingError;
use bevy::prelude::*;

use crate::units::creature_anim::Engaged;
use benilla_session::net::SelfPlayer;
use benilla_ui::frames::action::errors::UiError;

/// The reference's re-arm interval.
const REPEAT: Duration = Duration::from_millis(0xfa0);

/// The latched refusal: the reference's code and due time (the absolute time the next line shows).
/// `None` is code 0, whose timestamp the tick never reads.
#[derive(Resource, Default)]
pub(crate) struct SwingRefusal(Option<(Latched, Duration)>);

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

    /// The server refused our swing with a latching code (`0x145`/`0x146`), inside its handler. The
    /// silent arm writes no latch: it tears down in its handler, as `SMSG_CANCEL_COMBAT` does
    /// ([`crate::units::creature_anim`]).
    pub(crate) fn refused(&mut self, error: AttackSwingError, now: Duration) {
        debug!("swing refused: {error:?}");
        match error {
            AttackSwingError::NotInRange => self.latch(Latched::NotInRange, now),
            AttackSwingError::BadFacing => self.latch(Latched::BadFacing, now),
            AttackSwingError::DeadOrUnattackable => {}
        }
    }

    /// `latch(0)`: drop the latch, as the handler of a swing of ours that landed on a unit does.
    pub(crate) fn clear(&mut self) {
        self.0 = None;
    }
}

/// The latch's leg of our player's pre-animate (`0x6d5eb0`), which shows its line inside the
/// render's scene, ahead of what the units' keys raise: here the first of the key rounds, nothing
/// before them running a listener.
pub(crate) fn show_swing_refusal(world: &mut World) {
    let Ok(Some(code)) = world.run_system_cached(line_due) else {
        return;
    };
    crate::windows::action::show_line_in_world(world, "swing", UiError::key(code.key()));
    crate::ui_host::script::live::fire_handler_events(world);
}

/// The line due now, its next due time moved on. The gates in the reference's order: an attack
/// target set ([`Engaged`] is `[+0xa20]`), the cooldown, then the code; it re-arms only when a line
/// shows.
fn line_due(
    time: Res<Time>,
    mut refusal: ResMut<SwingRefusal>,
    engaged: Query<(), (With<SelfPlayer>, With<Engaged>)>,
) -> Option<Latched> {
    let (code, due) = refusal.0?;
    if engaged.is_empty() {
        return None; // `[+0xa20] == 0`: no attack target
    }
    let now = time.elapsed();
    if now < due {
        return None;
    }
    refusal.0 = Some((code, now + REPEAT));
    Some(code)
}

/// Whether a refusal is latched.
fn latched(refusal: Res<SwingRefusal>) -> bool {
    refusal.0.is_some()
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
            .add_systems(
                PostUpdate,
                show_swing_refusal
                    .run_if(latched)
                    .in_set(crate::units::creature_anim::KeyRounds)
                    .before(crate::units::creature_anim::route_swing_impacts),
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

    /// The line shows in the scene's render (`0x6d5eb0`), its due time already moved on (`0xfa0` ms):
    /// the next one waits out the four seconds, and a landed swing ends it.
    #[test]
    fn the_line_shows_in_our_players_pre_animate_every_four_seconds() {
        let mut rig = crate::ui_host::script_calls::raise_step_tests::RaiseRig::new(
            &["UI_ERROR_MESSAGE"],
            "(...)",
        );
        rig.lua("ERR_BADATTACKFACING = 'facing'");
        let frame = |rig: &mut crate::ui_host::script_calls::raise_step_tests::RaiseRig,
                     secs: f32| {
            rig.advance(secs);
            show_swing_refusal(rig.world());
            rig.heard()
        };
        let now = rig.world().resource::<Time>().elapsed();
        rig.world()
            .resource_mut::<SwingRefusal>()
            .refused(AttackSwingError::BadFacing, now);
        assert!(frame(&mut rig, 0.1).is_empty(), "no attack target");
        let me = rig.me;
        rig.world().entity_mut(me).insert(Engaged(0x9));
        assert_eq!(frame(&mut rig, 0.1), ["UI_ERROR_MESSAGE facing 1"]);
        assert!(frame(&mut rig, 3.5).is_empty(), "re-armed");
        assert_eq!(frame(&mut rig, 0.6), ["UI_ERROR_MESSAGE facing 1"]);
        rig.world().resource_mut::<SwingRefusal>().clear();
        assert!(frame(&mut rig, 5.0).is_empty(), "a landed swing");
    }
}
