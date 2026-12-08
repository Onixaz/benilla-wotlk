//! Leaving: the game menu's Logout and Exit Game, from the request to the countdown dialog and the
//! process exit. The server owns the clock: it answers `CMSG_LOGOUT_REQUEST` with
//! `SMSG_LOGOUT_RESPONSE { u32 reason, u8 instant }`:
//!
//! - `reason != 0`: refused (in combat, jumping or falling, frozen).
//! - `instant == 1`: out at once (resting, on a taxi, or a GM-level account), with no dialog.
//! - otherwise a 20 s server timer runs, which the CAMP dialog counts down and `CancelLogout()`
//!   calls off.
//!
//! The verbs run inside their call ([`run_request`]): the request (`0x6b1930`) and the cancel
//! (`0x6b18c0`) send and set the session's bytes before they return. The handlers fire at their
//! step: the response shows `ERR_LOGOUT_FAILED` for every refusal, does nothing for an instant
//! logout, as the completion follows, and otherwise fires `PLAYER_CAMPING` or `PLAYER_QUITING`
//! from the quit byte (`0x6b08b0`), which the stock dialogs hang off (`UIParent.lua`). A logout
//! still pending when the session's in-game flag changes is cancelled with `LOGOUT_CANCEL`
//! (`0x6b1840`): at our player's init, a new world's load, the completion's head and an in-game
//! login refusal's head. Quit is a logout that closes the process on completion, after the game's
//! destroy (`0x6b21cb`).

use benilla_ui::script::SessionRequest;
use bevy::prelude::*;

use crate::net::{ClientCommand, NetCommands};
use crate::ui_script::live::UiEvents;

/// The refusal line for every non-zero reason, never `PLAYER_LOGOUT_FAILED_ERROR`: message `0x19a`
/// of the error display (`0x6b08e2`), a key so the player's `GlobalStrings.lua` supplies it.
const LOGOUT_FAILED_KEY: &str = "ERR_LOGOUT_FAILED";

/// The session's logout bytes.
#[derive(Resource, Default)]
pub(crate) struct LogoutState {
    /// The in-game flag (`[conn+0x2f54]`): set at our player's init (`0x6e8199`), cleared at a new
    /// world's load (`0x403b82`), the logout's completion (`0x6b218e`) and a character login
    /// refusal (`0x6b2081`); a request outside the game does nothing (`0x6b194b`).
    in_game: bool,
    /// The quit byte (`[conn+0x2f58]`): every request stores it (`0x6b1980`), the completion
    /// closes the process on it (`0x6b21b8`).
    quitting: bool,
    /// The pending byte (`[conn+0x2f59]`): a request is out and unanswered. A second request bails
    /// silently while it is set (`0x6b193f`), and the idle handler skips its thirty-minute leg on
    /// it; `ForceLogout` bypasses it and does not set it.
    pending: bool,
}

impl LogoutState {
    /// The pending byte, as the reference returns it.
    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    /// The in-game flag (`[conn+0x2f54]`), as the cinematic trigger reads it (`0x6e2f4e`).
    pub(crate) fn is_in_game(&self) -> bool {
        self.in_game
    }

    /// The bytes after our player's init, for a test that starts in the game.
    #[cfg(test)]
    pub(crate) fn in_game() -> Self {
        Self {
            in_game: true,
            ..Self::default()
        }
    }
}

/// A session verb inside its call, with the `World` lent.
pub(crate) fn run_request(world: &mut World, request: SessionRequest) {
    match request {
        // `0x510430`, `0x510450`: the request with the quit byte, not instant.
        SessionRequest::Logout => character_logout(world, false, false),
        SessionRequest::Quit => character_logout(world, true, false),
        // `0x5109f0` -> `0x6b21f0`: the instant flavour, quit byte 0.
        SessionRequest::ForceLogout => character_logout(world, false, true),
        SessionRequest::CancelLogout => abort_logout(world),
        // `0x510a00` -> `0x4033c0`: the process closes.
        SessionRequest::ForceQuit => {
            info!("logout: force quit");
            world.write_message(AppExit::Success);
        }
        // `0x52230a`: the request byte; the rebuild is `ui_script::run_pending_reload`'s, in the UI
        // idle (`0x52b03e`).
        SessionRequest::ReloadUi => {
            if let Some(mut reload) = world.get_resource_mut::<crate::ui_script::ReloadUiPending>()
            {
                reload.0 = true;
            }
        }
        // Esc out of a cinematic: `StopCinematic` has no binding and no native caller, as
        // `CinematicFrame.xml`'s `OnKeyDown` is the whole skip path.
        SessionRequest::StopCinematic => {
            if !world.contains_resource::<crate::cinematic::Cinematic>() {
                return;
            }
            world.resource_scope(|world, mut cinematic: Mut<crate::cinematic::Cinematic>| {
                crate::cinematic::stop(&mut cinematic, world.get_resource::<NetCommands>());
            });
        }
    }
}

/// The logout request (`0x6b1930`): nothing while one is pending unless `instant`, nor outside
/// the game; else the quit byte, the pending byte unless `instant`, then `CMSG_LOGOUT_REQUEST` or,
/// `instant`, `CMSG_PLAYER_LOGOUT`.
pub(crate) fn character_logout(world: &mut World, quit: bool, instant: bool) {
    let Some(mut state) = world.get_resource_mut::<LogoutState>() else {
        return;
    };
    // `0x6b193f`-`0x6b1951`.
    if (state.pending && !instant) || !state.in_game {
        return;
    }
    // `0x6b1980`, `0x6b1988`.
    state.quitting = quit;
    if !instant {
        state.pending = true;
    }
    // Logged: instant or timed is the server's call.
    info!("logout: requested (quit={quit}, instant={instant})");
    // `0x6b19a7`-`0x6b19c2`.
    let command = if instant {
        ClientCommand::ForceLogout
    } else {
        ClientCommand::Logout
    };
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(command);
    }
}

/// `CancelLogout()`'s abort (`0x6b18c0`): `CMSG_LOGOUT_CANCEL`, then the pending byte clears
/// (`0x6b1902`), so the server's ack fires nothing. The quit byte stays.
fn abort_logout(world: &mut World) {
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::LogoutCancel);
    }
    if let Some(mut state) = world.get_resource_mut::<LogoutState>() {
        state.pending = false;
    }
}

/// The session's in-game flag (`0x6b1840`): stored, then a pending logout fires `LOGOUT_CANCEL`
/// (`0x6b18a4`) and clears (`0x6b18ac`).
fn mark_in_game(state: &mut LogoutState, ui: &mut UiEvents, in_game: bool) {
    state.in_game = in_game;
    if state.pending {
        ui.fire("LOGOUT_CANCEL", Vec::new());
        ui.world(clear_pending);
    }
}

/// [`mark_in_game`] from a step over the `World`: a new world's load clears it (`0x403b82`), our
/// player's init sets it again (`0x6e8199`).
pub(crate) fn set_in_game(world: &mut World, in_game: bool) {
    if !world.contains_resource::<LogoutState>() {
        return;
    }
    world.resource_scope(|world, mut ui: Mut<UiEvents>| {
        mark_in_game(&mut world.resource_mut::<LogoutState>(), &mut ui, in_game);
    });
}

fn clear_pending(world: &mut World) {
    world.resource_mut::<LogoutState>().pending = false;
}

pub struct UiLogoutPlugin;

impl Plugin for UiLogoutPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.init_resource::<LogoutState>();
    }
}

/// The logout response and cancel-ack handlers.
mod net {
    use benilla_protocol::{SessionEvent, SessionEventKind};
    use bevy::prelude::*;

    use super::{clear_pending, LogoutState, LOGOUT_FAILED_KEY};
    use crate::net::NetHandlerApp;
    use crate::ui_action::signals::SignalSink;
    use crate::ui_script::live::UiEvents;

    pub(super) fn register(app: &mut App) {
        use SessionEventKind as K;
        app.net_handler(K::LogoutResponse, on_logout_response)
            .net_handler(K::LogoutCancelled, on_logout_cancel_ack)
            .net_handler(K::Disconnected, on_disconnect);
    }

    /// The link's loss (`0x6b12d0`): the pending byte clears with no event (`0x6b12fd`); the quit
    /// and in-game bytes stay.
    pub(super) fn on_disconnect(In(_): In<SessionEvent>, mut state: ResMut<LogoutState>) {
        state.pending = false;
    }

    /// `SMSG_LOGOUT_RESPONSE` (`0x6b08b0`): a refusal shows its line (`0x6b08e7`), then clears the
    /// pending byte (`0x6b08ef`); a timed logout fires `PLAYER_QUITING` on the quit byte, else
    /// `PLAYER_CAMPING` (`0x6b08c4`-`0x6b08d5`); an instant one nothing.
    fn on_logout_response(
        In(ev): In<SessionEvent>,
        state: Res<LogoutState>,
        mut ui: ResMut<UiEvents>,
    ) {
        let SessionEvent::LogoutResponse { reason, instant } = ev else {
            return;
        };
        // Logged: the server's inputs (combat, resting, account level) are invisible from here.
        info!("logout: server answered reason={reason} instant={instant}");
        if reason != 0 {
            ui.line(crate::ui_action::UiError::key(LOGOUT_FAILED_KEY));
            ui.world(clear_pending);
        } else if !instant {
            let event = if state.quitting {
                "PLAYER_QUITING"
            } else {
                "PLAYER_CAMPING"
            };
            ui.fire(event, Vec::new());
        }
    }

    /// `SMSG_LOGOUT_CANCEL_ACK` (`0x6b0900`): `LOGOUT_CANCEL` only while the pending byte is set
    /// (`0x6b0903`), which it then clears (`0x6b091b`). `CancelLogout` clears the byte as it sends,
    /// so only a cancel from the server's side fires.
    fn on_logout_cancel_ack(
        In(ev): In<SessionEvent>,
        state: Res<LogoutState>,
        mut ui: ResMut<UiEvents>,
    ) {
        if !matches!(ev, SessionEvent::LogoutCancelled) || !state.pending {
            return;
        }
        ui.fire("LOGOUT_CANCEL", Vec::new());
        ui.world(clear_pending);
    }
}

/// The in-game flag cleared only while set, as the completion (`0x6b218e`) and a character login
/// refusal (`0x6b2076`-`0x6b2081`) clear it ahead of the game's destroy.
pub(crate) fn leave_game_head(world: &mut World) {
    if !world.contains_resource::<LogoutState>() {
        return;
    }
    world.resource_scope(|world, mut ui: Mut<UiEvents>| {
        let mut state = world.resource_mut::<LogoutState>();
        if state.in_game {
            mark_in_game(&mut state, &mut ui, false);
        }
    });
}

/// `SMSG_LOGOUT_COMPLETE`'s tail, after the game's destroy (`0x6b21b0`): the pending byte clears
/// (`0x6b21bf`) and the quit byte closes the process (`0x6b21b8`-`0x6b21cb`).
pub(crate) fn logout_complete_tail(world: &mut World) {
    let Some(mut state) = world.get_resource_mut::<LogoutState>() else {
        return;
    };
    state.pending = false;
    if state.quitting {
        info!("logout: world session ended — exiting");
        world.write_message(AppExit::Success);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.init_resource::<LogoutState>();
        world.init_resource::<UiEvents>();
        world.init_resource::<crate::ui_script::ReloadUiPending>();
        world.init_resource::<crate::cinematic::Cinematic>();
        world.init_resource::<bevy::ecs::message::Messages<AppExit>>();
        world.insert_resource(NetCommands(tx));
        (world, rx)
    }

    fn state(world: &World) -> (bool, bool, bool) {
        let s = world.resource::<LogoutState>();
        (s.in_game, s.quitting, s.pending)
    }

    fn sent(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<ClientCommand> {
        rx.try_iter().collect()
    }

    /// `0x6b193f`-`0x6b1951`: nothing outside the game, one request while one is pending, and the
    /// instant flavour past the bail without setting the byte.
    #[test]
    fn a_second_logout_while_one_is_pending_is_silent() {
        let (mut world, rx) = world();

        run_request(&mut world, SessionRequest::Logout);
        assert!(sent(&rx).is_empty(), "outside the game nothing is sent");
        assert_eq!(state(&world), (false, false, false));

        world.resource_mut::<LogoutState>().in_game = true;
        run_request(&mut world, SessionRequest::Logout);
        assert!(matches!(sent(&rx)[..], [ClientCommand::Logout]));
        assert_eq!(state(&world), (true, false, true));

        for _ in 0..60 {
            run_request(&mut world, SessionRequest::Quit);
        }
        assert!(sent(&rx).is_empty(), "and not one more packet");
        assert!(
            !world.resource::<LogoutState>().quitting,
            "the bail precedes the quit byte"
        );

        run_request(&mut world, SessionRequest::ForceLogout);
        assert!(matches!(sent(&rx)[..], [ClientCommand::ForceLogout]));
        assert!(
            world.resource::<LogoutState>().pending,
            "force 1 leaves the byte"
        );

        // The cancel sends and clears the byte (`0x6b1902`); the next ask is heard again.
        run_request(&mut world, SessionRequest::CancelLogout);
        assert!(matches!(sent(&rx)[..], [ClientCommand::LogoutCancel]));
        assert!(!world.resource::<LogoutState>().pending);
        run_request(&mut world, SessionRequest::Quit);
        assert!(matches!(sent(&rx)[..], [ClientCommand::Logout]));
        assert_eq!(state(&world), (true, true, true));
    }

    /// `0x5109f0`'s instant request stores quit byte 0 (`0x6b21f0` -> `0x6b1980`), so a quit
    /// refused and then a forced logout do not close the process at the completion.
    #[test]
    fn a_forced_logout_clears_the_quit_byte() {
        let (mut world, _rx) = world();
        world.resource_mut::<LogoutState>().in_game = true;
        run_request(&mut world, SessionRequest::Quit);
        world.resource_mut::<LogoutState>().pending = false;
        assert!(world.resource::<LogoutState>().quitting);
        run_request(&mut world, SessionRequest::ForceLogout);
        assert!(!world.resource::<LogoutState>().quitting);
    }

    /// The link's loss clears the pending byte with no event (`0x6b12fd`); the quit and in-game
    /// bytes stay.
    #[test]
    fn a_lost_link_clears_the_pending_byte_silently() {
        let (mut world, _rx) = world();
        world.resource_mut::<LogoutState>().in_game = true;
        run_request(&mut world, SessionRequest::Quit);
        world
            .run_system_cached_with(
                net::on_disconnect,
                benilla_protocol::SessionEvent::Disconnected {
                    reason: "socket".into(),
                    end: benilla_protocol::SessionEnd::Lost,
                },
            )
            .unwrap();
        assert_eq!(state(&world), (true, true, false));
        assert!(world.resource::<UiEvents>().is_empty());
    }

    /// A character login refusal's head clears the in-game flag only while set (`0x6b2076`-
    /// `0x6b2081`): a pending logout fires `LOGOUT_CANCEL`; out of the game, nothing, and a
    /// request then sends nothing (`0x6b194b`).
    #[test]
    fn a_login_refusal_leaves_the_game_once() {
        let (mut world, rx) = world();
        world.resource_mut::<LogoutState>().in_game = true;
        run_request(&mut world, SessionRequest::Quit);
        sent(&rx);
        leave_game_head(&mut world);
        // `0x6b18a4` then `0x6b18ac`: the event, then the step that clears the byte.
        assert_eq!(
            world.resource::<UiEvents>().names(),
            ["LOGOUT_CANCEL", "<world>"]
        );
        world.resource_mut::<UiEvents>().set_aside();
        clear_pending(&mut world);
        assert_eq!(state(&world), (false, true, false));
        leave_game_head(&mut world);
        assert!(world.resource::<UiEvents>().is_empty());
        run_request(&mut world, SessionRequest::Logout);
        assert!(sent(&rx).is_empty());
    }

    /// The completion's tail (`0x6b21bf`, `0x6b21cb`): the pending byte clears, and only the quit
    /// byte closes the process.
    #[test]
    fn the_logout_tail_clears_the_byte_and_closes_on_quit() {
        for quitting in [false, true] {
            let (mut world, _rx) = world();
            world.resource_mut::<LogoutState>().in_game = true;
            run_request(
                &mut world,
                if quitting {
                    SessionRequest::Quit
                } else {
                    SessionRequest::Logout
                },
            );
            leave_game_head(&mut world);
            world.resource_mut::<UiEvents>().set_aside();
            logout_complete_tail(&mut world);
            assert!(!world.resource::<LogoutState>().pending);
            let exits = world
                .resource_mut::<bevy::ecs::message::Messages<AppExit>>()
                .drain()
                .count();
            assert_eq!(exits, usize::from(quitting), "quit={quitting}");
        }
    }

    /// `ReloadUI` sets the request byte (`0x52230a`) and `ForceQuit` closes (`0x510a00`), each
    /// inside the call.
    #[test]
    fn reload_and_force_quit_act_in_the_call() {
        let (mut world, rx) = world();
        run_request(&mut world, SessionRequest::ReloadUi);
        assert!(world.resource::<crate::ui_script::ReloadUiPending>().0);
        run_request(&mut world, SessionRequest::ForceQuit);
        assert_eq!(
            world
                .resource_mut::<bevy::ecs::message::Messages<AppExit>>()
                .drain()
                .count(),
            1
        );
        assert!(sent(&rx).is_empty());
    }
}
