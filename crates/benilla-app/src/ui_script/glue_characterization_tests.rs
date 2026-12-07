//! The glue screens' characterization (#1392): what a glue verb does inside its call and what the
//! glue idle raises, as an observer registered behind the stock frames sees it, with the verb
//! answers its handler reads and the asks the host has by then.

use super::tests::{char_select_app, dialog, roster3, seen, stock_app, until, vm};
use super::*;

/// The observer: every glue event the manager raises, with the connection flag and the roster's
/// count as its handler reads them; `Mark` brackets a call.
const OBSERVER: &str = r#"
    Pin = {}
    function Mark(text) table.insert(Pin, text) end
    local f = CreateFrame("Frame", "GluePinObserver")
    for _, e in ipairs({
        "OPEN_STATUS_DIALOG", "UPDATE_STATUS_DIALOG", "CLOSE_STATUS_DIALOG", "SET_GLUE_SCREEN",
        "DISCONNECTED_FROM_SERVER", "CHARACTER_LIST_UPDATE", "UPDATE_SELECTED_CHARACTER",
        "OPEN_REALM_LIST", "FORCE_RENAME_CHARACTER", "SERVER_SPLIT_NOTICE",
    }) do
        f:RegisterEvent(e)
    end
    f:SetScript("OnEvent", function()
        Mark(event .. " " .. tostring(arg1) .. " | connected=" .. tostring(IsConnectedToServer())
            .. " chars=" .. GetNumCharacters())
    end)
"#;

/// Run `lua` with the `World` lent, as the tick and a press run it.
fn run(app: &mut App, lua: &str) {
    crate::ui_script::safe_world::lend(app.world_mut(), |s| s.run(lua))
        .expect("a VM")
        .expect("the chunk runs");
}

/// The observer's lines since the last read.
fn pins(app: &App) -> Vec<String> {
    vm(app)
        .eval::<Vec<String>>("local p = Pin Pin = {} return p")
        .unwrap()
}

/// The asks of the login engine written this frame, by name.
fn logins(app: &App) -> Vec<&'static str> {
    app.world()
        .resource::<Messages<GlueLogin>>()
        .iter_current_update_messages()
        .map(|ask| match ask {
            GlueLogin::Submit { .. } => "submit",
            GlueLogin::Abandon => "abandon",
            GlueLogin::CancelWorld => "cancel world",
            GlueLogin::Disconnect => "disconnect",
            GlueLogin::Quit => "quit",
        })
        .collect()
}

fn state(app: &App) -> ScreenState {
    app.world().resource::<GlueMgr>().state
}

fn strings(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| l.to_string()).collect()
}

/// `DefaultServerLogin` (`0x4dc260` -> `0x4d8a30`) inside its call: state 1, the `CANCEL` dialog
/// (`0x4d8b1f`) and the logon's ask (`0x4d8b2a`), with nothing left for the idle.
#[test]
fn default_server_login_starts_the_logon() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    run(&mut app, OBSERVER);
    run(
        &mut app,
        "Mark('before') DefaultServerLogin('probe', 'secret') Mark('after')",
    );
    assert_eq!(
        pins(&app),
        strings(&[
            "before",
            "OPEN_STATUS_DIALOG CANCEL | connected=nil chars=0",
            "after"
        ])
    );
    assert_eq!(state(&app), ScreenState::Logon);
    assert_eq!(logins(&app), ["submit"]);
    app.update();
    assert!(pins(&app).is_empty(), "the idle has nothing of the verb's");
    assert_eq!(state(&app), ScreenState::Logon);

    // An empty account opens `OKAY` in the call and starts nothing.
    run(&mut app, "StatusDialogClick()");
    app.update();
    let _ = pins(&app);
    run(
        &mut app,
        "Mark('before') DefaultServerLogin('', 'x') Mark('after')",
    );
    assert_eq!(
        pins(&app),
        strings(&[
            "before",
            "OPEN_STATUS_DIALOG OKAY | connected=nil chars=0",
            "after"
        ])
    );
    assert_eq!(state(&app), ScreenState::Idle);
    app.update();
    assert!(pins(&app).is_empty());
}

/// `StatusDialogClick` during the logon (`0x4dc500` -> `0x4d98d0`) cancels it inside its call.
#[test]
fn status_dialog_click_cancels_the_logon() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    run(&mut app, "DefaultServerLogin('probe', 'secret')");
    assert_eq!(state(&app), ScreenState::Logon);
    app.update();
    app.update();
    run(&mut app, "StatusDialogClick()");
    assert_eq!(state(&app), ScreenState::Idle);
    assert_eq!(logins(&app), ["abandon"]);
    app.update();
    assert_eq!(state(&app), ScreenState::Idle);
    assert!(
        logins(&app).is_empty(),
        "the ask went out once, in the call"
    );
}

/// `DisconnectFromServer` with the world link up (`0x4dda10`): the connection's flag falls inside
/// the call (`0x6b0948`), so the next line reads nil, and the ask is the host's by then.
#[test]
fn disconnect_from_server_drops_the_link() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    app.world_mut().resource_mut::<GlueMgr>().connected = true;
    app.update();
    app.update();
    run(&mut app, OBSERVER);
    run(
        &mut app,
        "Mark(tostring(IsConnectedToServer())) DisconnectFromServer() \
         Mark(tostring(IsConnectedToServer()))",
    );
    assert_eq!(pins(&app), strings(&["1", "nil"]));
    assert_eq!(logins(&app), ["disconnect"]);
    app.update();
    assert!(
        logins(&app).is_empty(),
        "the ask went out once, in the call"
    );
    assert_eq!(
        vm(&app)
            .eval::<Option<f64>>("return IsConnectedToServer()")
            .unwrap(),
        None
    );
    assert!(pins(&app).is_empty(), "the verb raises nothing");
}

/// The agreements' accepts set their CVar inside the call (`0x4d7e40`, `0x4d7f00`); one a changed
/// text re-armed at -2 goes to -1 (`0x4d7e6f`), the scan's to 1 whatever it held.
#[test]
fn accepting_an_agreement_sets_its_cvar() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    run(
        &mut app,
        "Pin = {} AcceptTOS() AcceptScanning() \
         table.insert(Pin, GetCVar('readTOS') .. GetCVar('readScanning'))",
    );
    assert_eq!(pins(&app), strings(&["11"]));
    app.update();
    assert_eq!(
        vm(&app)
            .eval::<String>("return GetCVar('readTOS') .. GetCVar('readScanning')")
            .unwrap(),
        "11"
    );
    run(
        &mut app,
        "SetCVar('readEULA', '-2') SetCVar('readScanning', '-2') AcceptEULA() AcceptScanning() \
         table.insert(Pin, GetCVar('readEULA') .. ' ' .. GetCVar('readScanning'))",
    );
    assert_eq!(pins(&app), strings(&["-1 1"]));
}

/// `RequestRealmList(1)` (`0x4d9610`) and `CancelRealmListQuery` (`0x4d9590`) inside their calls:
/// state 4 and the query's dialog (`0x4d9648`), then state 0.
#[test]
fn request_realm_list_opens_its_query() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    run(&mut app, OBSERVER);
    run(&mut app, "Mark('before') RequestRealmList(1) Mark('after')");
    assert_eq!(state(&app), ScreenState::RealmList);
    let lines = pins(&app);
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(
        lines[0] == "before"
            && lines[1].starts_with("OPEN_STATUS_DIALOG CANCEL")
            && lines[2] == "after",
        "{lines:?}"
    );
    run(&mut app, "CancelRealmListQuery()");
    assert_eq!(state(&app), ScreenState::Idle);
}

/// `LaunchURL` (`0x4dc1c0`) reaches the host's opener inside its call, once.
#[test]
fn launch_url_reaches_the_host() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    let launched = |app: &App| {
        app.world()
            .resource::<crate::ui_script::server_alert::Launched>()
            .0
            .len()
    };
    run(&mut app, "LaunchURL('http://www.worldofwarcraft.com/news')");
    assert_eq!(launched(&app), 1);
    app.update();
    assert_eq!(launched(&app), 1);
}

/// The world connect to the character screen over a fake world server, as the observer sees the
/// glue idle raise it (`0x4dab40`), each event at its step: the roster's teardown, the screen
/// (`0x4db5c4`), whose show asks for the list and opens the retrieving dialog in that step
/// (`0x4d95f8`); then the completion's re-text (`0x4db5ec`) and the close (`0x4db676`) ahead of the
/// load (`0x4db67e`), both still reading the empty roster.
#[test]
fn the_connect_raises_the_character_screen_and_its_roster() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _realmd, _world) = char_select_app(&roster3(), "1", true);
    run(&mut app, OBSERVER);
    until(&mut app, "the roster", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    assert_eq!(dialog(&app), None);
    // The dialog's re-texts repeat per frame while the query runs, for as many frames as the
    // reply takes: they are left out, and one of each other run is kept.
    let mut lines = pins(&app);
    lines.retain(|l| !l.contains("Retrieving character list"));
    lines.dedup();
    let from = lines
        .iter()
        .position(|l| l.starts_with("UPDATE_SELECTED_CHARACTER"))
        .expect("the teardown");
    assert_eq!(
        lines[from..],
        strings(&[
            "UPDATE_SELECTED_CHARACTER 1 | connected=1 chars=0",
            "CHARACTER_LIST_UPDATE nil | connected=1 chars=0",
            "SET_GLUE_SCREEN charselect | connected=1 chars=0",
            "OPEN_STATUS_DIALOG CANCEL | connected=1 chars=0",
            "UPDATE_STATUS_DIALOG Character list retrieved | connected=1 chars=0",
            "CLOSE_STATUS_DIALOG nil | connected=1 chars=0",
            "UPDATE_SELECTED_CHARACTER 2 | connected=1 chars=3",
            "CHARACTER_LIST_UPDATE nil | connected=1 chars=3",
        ])
    );
}

/// `EnterWorld` on the character screen (`0x4dc510` -> `0x4d9bd0`) commits inside its call: state
/// 10 and the world entry, once.
#[test]
fn enter_world_commits_the_pick() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _realmd, _world) = char_select_app(&roster3(), "1", true);
    app.init_resource::<Messages<crate::char_select::WorldEntryCommitted>>();
    until(&mut app, "the roster", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    let committed = |app: &App| {
        app.world()
            .resource::<Messages<crate::char_select::WorldEntryCommitted>>()
            .iter_current_update_messages()
            .map(|m| m.guid)
            .collect::<Vec<_>>()
    };
    run(&mut app, "EnterWorld()");
    assert_eq!(state(&app), ScreenState::EnterWorld);
    assert_eq!(committed(&app), [0x12]);
    app.update();
    assert_eq!(state(&app), ScreenState::EnterWorld);
}
