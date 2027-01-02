//! Characterization of the session module (#1286): the logout events at their handlers' steps with
//! the verbs' sends inside their calls, the movie's `PLAY_MOVIE` in the trigger's turn, and
//! `GetNetStats`, `GetFramerate`, `ReloadUI` and `Screenshot` read or set at the call, through
//! whole frames with the stock UI.

use benilla_protocol::SessionEvent;
use crossbeam_channel::Receiver;

use super::characterization_tests::{pin, Rig, Seen, OBJECT_TYPE_PLAYER};
use benilla_session::net::ClientCommand;

/// The session events.
const EVENTS: &[&str] = &[
    "PLAYER_CAMPING",
    "PLAYER_QUITING",
    "LOGOUT_CANCEL",
    "UI_ERROR_MESSAGE",
    "PLAY_MOVIE",
    "PLAYER_LEAVING_WORLD",
];

/// Run `chunk` with the `World` lent, as a click's script call, and answer what it returns.
fn call(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

/// The logout commands sent since the last take, by name.
fn sent(rx: &Receiver<ClientCommand>) -> Vec<&'static str> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::Logout => Some("CMSG_LOGOUT_REQUEST"),
            ClientCommand::LogoutCancel => Some("CMSG_LOGOUT_CANCEL"),
            ClientCommand::ForceLogout => Some("CMSG_PLAYER_LOGOUT"),
            ClientCommand::CompleteMovie => Some("CMSG_COMPLETE_MOVIE"),
            _ => None,
        })
        .collect()
}

/// Which stock dialog is up: the CAMP or QUIT countdown, or none.
fn dialog(rig: &mut Rig) -> String {
    call(
        rig,
        "local d = '' for i = 1, 4 do local p = _G['StaticPopup' .. i] \
         if p and p:IsShown() then d = d .. p.which end end return d",
    )
}

fn lines(seen: &[Seen]) -> Vec<String> {
    pin(seen, EVENTS, &[])
}

/// Keeps the leave's events through a `SetCVar`: the handler that ends the game takes the VM with
/// it, and the events the rig reads off the VM go too.
const LEAVE_SPY: &str = "RegisterCVar('charzLeave', '') local f = CreateFrame('Frame') \
    for _, e in ipairs({'LOGOUT_CANCEL', 'PLAYER_LEAVING_WORLD', 'PLAYER_LOGOUT'}) do \
      f:RegisterEvent(e) end \
    f:SetScript('OnEvent', function(_, e) SetCVar('charzLeave', GetCVar('charzLeave') .. e .. ' ') \
    end) return ''";

/// What [`LEAVE_SPY`] kept.
fn leave_log(rig: &Rig) -> &str {
    rig.app
        .world()
        .resource::<crate::runtime::cvars::Cvars>()
        .get("charzLeave")
        .unwrap_or_default()
}

fn response(reason: u32, instant: bool) -> SessionEvent {
    SessionEvent::LogoutResponse { reason, instant }
}

fn logged_in() -> Option<(Rig, Receiver<ClientCommand>)> {
    let (mut rig, rx) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER])?;
    rx.try_iter().for_each(drop);
    rig.take();
    Some((rig, rx))
}

/// `Logout()` sends inside its call (`0x6b19c2`) and a second ask while it is pending sends
/// nothing (`0x6b193f`); the timed answer fires `PLAYER_CAMPING` in its turn (`0x6b08d5`), which
/// shows CAMP; `CancelLogout()` sends inside its call and clears the byte (`0x6b1902`), so the
/// server's ack fires nothing (`0x6b0903`).
#[test]
fn a_camp_and_its_cancel() {
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    call(&mut rig, "Logout() Logout() return ''");
    assert_eq!(sent(&rx), ["CMSG_LOGOUT_REQUEST"], "inside the call, once");
    let camp = rig.packets(vec![response(0, false)], 2);
    assert_eq!(lines(&camp), ["PLAYER_CAMPING"]);
    assert_eq!(dialog(&mut rig), "CAMP");
    call(&mut rig, "CancelLogout() return ''");
    assert_eq!(sent(&rx), ["CMSG_LOGOUT_CANCEL"], "inside the call");
    let ack = rig.packets(vec![SessionEvent::LogoutCancelled], 2);
    assert_eq!(lines(&ack), Vec::<String>::new(), "the byte is spent");
    call(&mut rig, "Logout() return ''");
    assert_eq!(sent(&rx), ["CMSG_LOGOUT_REQUEST"], "heard again");
}

/// `Quit()` stores the quit byte (`0x6b1980`), so the timed answer fires `PLAYER_QUITING`
/// (`0x6b08c4`); an instant answer fires nothing (`0x6b08c0`).
#[test]
fn a_quit_and_an_instant_logout() {
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    call(&mut rig, "Quit() return ''");
    assert_eq!(sent(&rx), ["CMSG_LOGOUT_REQUEST"]);
    let quit = rig.packets(vec![response(0, false)], 2);
    assert_eq!(lines(&quit), ["PLAYER_QUITING"]);
    assert_eq!(dialog(&mut rig), "QUIT");
    let instant = rig.packets(vec![response(0, true)], 2);
    assert_eq!(lines(&instant), Vec::<String>::new());
}

/// A refusal shows `ERR_LOGOUT_FAILED` in its turn (`0x6b08e7`), then clears the byte
/// (`0x6b08ef`), so the next ask is sent.
#[test]
fn a_refused_logout_shows_its_line_and_can_be_asked_again() {
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    let failed = call(&mut rig, "return ERR_LOGOUT_FAILED");
    call(&mut rig, "Logout() return ''");
    assert_eq!(sent(&rx), ["CMSG_LOGOUT_REQUEST"]);
    let refused = rig.packets(vec![response(1, false)], 2);
    assert_eq!(
        lines(&refused),
        [format!("UI_ERROR_MESSAGE {failed}")],
        "the line, no dialog"
    );
    assert_eq!(dialog(&mut rig), "");
    call(&mut rig, "Logout() return ''");
    assert_eq!(sent(&rx), ["CMSG_LOGOUT_REQUEST"]);
}

/// A cancel from the server's side: the ack fires `LOGOUT_CANCEL` while the byte is set and clears
/// it (`0x6b0913`, `0x6b091b`), which hides CAMP; the stock dialog's hide then calls
/// `CancelLogout()`, which sends inside that call. In one frame with the timed answer, the order is
/// the wire's: the answer then the ack shows and hides CAMP; the ack then the answer cancels a
/// countdown never shown, then shows it.
#[test]
fn a_server_cancel_in_both_packet_orders() {
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    call(&mut rig, "Logout() return ''");
    sent(&rx);
    let both = rig.packets(vec![response(0, false), SessionEvent::LogoutCancelled], 2);
    assert_eq!(lines(&both), ["PLAYER_CAMPING", "LOGOUT_CANCEL"]);
    assert_eq!(dialog(&mut rig), "");
    let hide = sent(&rx);

    call(&mut rig, "Logout() return ''");
    assert_eq!(sent(&rx), ["CMSG_LOGOUT_REQUEST"]);
    let swapped = rig.packets(vec![SessionEvent::LogoutCancelled, response(0, false)], 2);
    assert_eq!(lines(&swapped), ["LOGOUT_CANCEL", "PLAYER_CAMPING"]);
    assert_eq!(dialog(&mut rig), "CAMP");
    assert_eq!(
        hide,
        ["CMSG_LOGOUT_CANCEL"],
        "CAMP's hide cancels in its call"
    );
}

/// The completion's head fires `LOGOUT_CANCEL` for a pending logout ahead of the game's destroy
/// (`0x6b218e` -> `0x6b18a4`, before `0x6b21b0`), and a quit closes the process (`0x6b21cb`).
#[test]
fn the_completion_cancels_a_pending_logout_before_the_destroy() {
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    call(&mut rig, "Quit() return ''");
    rig.packets(vec![response(0, false)], 2);
    sent(&rx);
    call(&mut rig, LEAVE_SPY);
    rig.packets(vec![SessionEvent::LoggedOut], 2);
    assert_eq!(
        leave_log(&rig),
        "LOGOUT_CANCEL PLAYER_LEAVING_WORLD PLAYER_LOGOUT "
    );
    assert_eq!(
        rig.app
            .world_mut()
            .resource_mut::<bevy::ecs::message::Messages<bevy::app::AppExit>>()
            .drain()
            .count(),
        1,
        "the quit byte closes"
    );
}

/// An in-game `SMSG_CHARACTER_LOGIN_FAILED` clears the in-game flag at its head (`0x6b2076`-
/// `0x6b2081`): a pending logout fires `LOGOUT_CANCEL` and its byte clears (`0x6b18a4`,
/// `0x6b18ac`), so no stale byte cancels at the next login's player init.
#[test]
fn an_in_game_login_refusal_cancels_a_pending_logout() {
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    call(&mut rig, "Logout() return ''");
    rig.packets(vec![response(0, false)], 2);
    sent(&rx);
    call(&mut rig, LEAVE_SPY);
    rig.packets(vec![SessionEvent::CharacterLoginFailed { result: 0x01 }], 2);
    assert_eq!(
        leave_log(&rig),
        "LOGOUT_CANCEL PLAYER_LEAVING_WORLD PLAYER_LOGOUT "
    );
    assert_eq!(
        sent(&rx),
        ["CMSG_LOGOUT_CANCEL"],
        "CAMP's hide cancels in its call"
    );
    let world = rig.app.world_mut();
    assert!(!world
        .resource::<crate::frames::logout::LogoutState>()
        .pending());
    world.resource_mut::<super::live::UiEvents>().set_aside();
    crate::frames::logout::set_in_game(world, true);
    let next = world.resource::<super::live::UiEvents>().names();
    assert!(!next.contains(&"LOGOUT_CANCEL"), "{next:?}");
}

/// `SMSG_TRIGGER_MOVIE` with our player held fires `PLAY_MOVIE` in its turn (`0x523632` ->
/// `0x51d797`), with the file's name and the row's volume; `GameMovieFinished()`'s stop sends
/// `CMSG_COMPLETE_MOVIE` inside its call (`0x5188c5`), once per movie (`0x518879`). With
/// `gxResolution` unpicked the lookup reads the rig's 1280-wide window, so the `_1024` file plays,
/// as it does at the stock `1024x768` (`0x518765`).
#[test]
fn a_movie_plays_in_the_trigger_s_turn() {
    // The movie's `.avi` lies loose in the install's locale folder.
    let _loose = crate::runtime::loose_files::lay_install();
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    let seen = rig.packets(vec![SessionEvent::TriggerMovie { movie_id: 14 }], 1);
    assert_eq!(
        lines(&seen),
        ["PLAY_MOVIE INTERFACE\\CINEMATICS\\WOW_WRATHGATE_1024 100"],
        "in the trigger's frame"
    );
    assert!(sent(&rx).is_empty());
    call(&mut rig, "GameMovieFinished() return ''");
    assert_eq!(sent(&rx), ["CMSG_COMPLETE_MOVIE"], "inside the call");
    call(&mut rig, "GameMovieFinished() return ''");
    assert!(sent(&rx).is_empty(), "one end per movie");
}

/// A movie triggered before our player exists starts silently (`0x52362e`) and fires nothing
/// once the player arrives: the movie's play (`0x51d710`) has no other caller.
#[test]
fn a_movie_before_our_player_never_plays() {
    let Some((mut rig, _rx)) = Rig::login_tapped(
        vec![SessionEvent::TriggerMovie { movie_id: 14 }],
        &[OBJECT_TYPE_PLAYER],
    ) else {
        return;
    };
    rig.run(3);
    assert_eq!(lines(&rig.take()), Vec::<String>::new());
}

/// `GetNetStats` reads the connection's counters at the call (`0x6320d0`), `GetFramerate` the
/// frame-time ring (`0x77f440`); `ReloadUI` sets its byte (`0x52230a`) and `Screenshot` its
/// request (`0x4a855c`) inside the call.
#[test]
fn the_session_verbs_read_and_set_at_the_call() {
    let Some((mut rig, _rx)) = logged_in() else {
        return;
    };
    {
        let ping = rig
            .app
            .world()
            .resource::<benilla_session::net::PingShared>();
        let mut clock = benilla_assets::LockRecover::lock_recover(&*ping.0);
        clock.open();
        clock.file_rtt(40);
        clock.file_rtt(61);
    }
    assert_eq!(
        call(&mut rig, "return select(3, GetNetStats())"),
        "50",
        "the truncating mean"
    );
    let ring = rig.app.world().resource::<super::FrameTimeRing>().0;
    assert_eq!(
        call(&mut rig, "return string.format('%.4f', GetFramerate())"),
        format!("{:.4}", ring.framerate()),
        "the ring as it stands"
    );
    call(&mut rig, "Screenshot() return ''");
    assert_eq!(
        crate::runtime::screenshot::asked(rig.app.world()),
        Some(crate::runtime::screenshot::Asker::Game),
        "stored in the call"
    );
    call(&mut rig, "ReloadUI() return ''");
    assert!(
        rig.app
            .world()
            .resource::<crate::frames::lifecycle::ReloadUiPending>()
            .0
    );
}

/// The link's loss clears the pending byte with no event (`0x6b12fd`), so the next login's world
/// load and player init (`0x403b82`, `0x6e8199` -> `0x6b1840`) find none to cancel and fire no
/// `LOGOUT_CANCEL`. The request is still unanswered, so no CAMP dialog's hide cancels it.
#[test]
fn a_lost_link_drops_a_pending_logout_silently() {
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    call(&mut rig, "Logout() return ''");
    assert_eq!(sent(&rx), ["CMSG_LOGOUT_REQUEST"]);
    let lost = rig.packets(
        vec![SessionEvent::Disconnected {
            reason: "socket".into(),
            end: benilla_protocol::SessionEnd::Lost,
        }],
        2,
    );
    assert!(
        !lines(&lost).iter().any(|l| l == "LOGOUT_CANCEL"),
        "{:?}",
        lines(&lost)
    );
    assert!(sent(&rx).is_empty(), "nothing calls the logout off");
    let world = rig.app.world_mut();
    assert!(!world
        .resource::<crate::frames::logout::LogoutState>()
        .pending());
    world.resource_mut::<super::live::UiEvents>().set_aside();
    crate::frames::logout::set_in_game(world, false);
    crate::frames::logout::set_in_game(world, true);
    let next = world.resource::<super::live::UiEvents>().names();
    assert!(!next.contains(&"LOGOUT_CANCEL"), "{next:?}");
}

/// A new world's load clears the in-game flag at its head (`0x403b82` -> `0x6b1840`): a pending
/// logout fires `LOGOUT_CANCEL` ahead of the world's leave, and a request before our player's init
/// sets the flag again sends nothing (`0x6b194b`).
#[test]
fn a_new_world_cancels_a_pending_logout_before_its_leave() {
    let Some((mut rig, rx)) = logged_in() else {
        return;
    };
    call(&mut rig, "Logout() return ''");
    rig.packets(vec![response(0, false)], 2);
    sent(&rx);
    let port = SessionEvent::Worldport {
        map_id: 1,
        position: [0.0; 3],
        orientation: 0.0,
        needs_ack: true,
    };
    let seen = rig.packets(vec![port], 3);
    let order = lines(&seen);
    assert_eq!(
        order.first().map(String::as_str),
        Some("LOGOUT_CANCEL"),
        "{order:?}"
    );
    assert!(
        order.iter().any(|l| l == "PLAYER_LEAVING_WORLD"),
        "{order:?}"
    );
    assert_eq!(
        sent(&rx),
        ["CMSG_LOGOUT_CANCEL"],
        "CAMP's hide cancels in its call"
    );
    call(&mut rig, "Logout() return ''");
    assert!(
        sent(&rx).is_empty(),
        "out of the game until our player's init"
    );
}
