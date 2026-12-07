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

/// `DefaultServerLogin`: today nothing moves in the call, and the drive after the tick takes the
/// request: state 1, the `CANCEL` dialog and the logon's ask.
#[test]
fn default_server_login_starts_the_logon() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    run(&mut app, OBSERVER);
    run(
        &mut app,
        "Mark('before') DefaultServerLogin('probe', 'secret') Mark('after')",
    );
    assert_eq!(pins(&app), strings(&["before", "after"]));
    assert_eq!(state(&app), ScreenState::Idle);
    assert!(logins(&app).is_empty());
    app.update();
    assert_eq!(
        pins(&app),
        strings(&["OPEN_STATUS_DIALOG CANCEL | connected=nil chars=0"])
    );
    assert_eq!(state(&app), ScreenState::Logon);
    assert_eq!(logins(&app), ["submit"]);

    // An empty account opens `OKAY` and starts nothing.
    run(&mut app, "StatusDialogClick()");
    app.update();
    let _ = pins(&app);
    run(
        &mut app,
        "Mark('before') DefaultServerLogin('', 'x') Mark('after')",
    );
    assert_eq!(pins(&app), strings(&["before", "after"]));
    app.update();
    assert_eq!(
        pins(&app),
        strings(&["OPEN_STATUS_DIALOG OKAY | connected=nil chars=0"])
    );
    assert_eq!(state(&app), ScreenState::Idle);
}

/// `StatusDialogClick` during the logon: today the state stands through the call and the drive
/// cancels the logon.
#[test]
fn status_dialog_click_cancels_the_logon() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    run(&mut app, "DefaultServerLogin('probe', 'secret')");
    app.update();
    assert_eq!(state(&app), ScreenState::Logon);
    app.update();
    run(&mut app, "StatusDialogClick()");
    assert_eq!(state(&app), ScreenState::Logon);
    assert!(logins(&app).is_empty());
    app.update();
    assert_eq!(state(&app), ScreenState::Idle);
    assert_eq!(logins(&app), ["abandon"]);
}

/// `DisconnectFromServer` with the world link up: today the flag reads 1 through the call and the
/// drive drops the link.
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
    assert_eq!(pins(&app), strings(&["1", "1"]));
    assert!(logins(&app).is_empty());
    app.update();
    assert_eq!(logins(&app), ["disconnect"]);
    assert_eq!(
        vm(&app)
            .eval::<Option<f64>>("return IsConnectedToServer()")
            .unwrap(),
        None
    );
    assert!(pins(&app).is_empty(), "the verb raises nothing");
}

/// The agreements' accepts: today the CVar reads its old value through the call and takes "1" at
/// the drive.
#[test]
fn accepting_an_agreement_sets_its_cvar() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    run(
        &mut app,
        "Pin = {} AcceptTOS() AcceptScanning() \
         table.insert(Pin, GetCVar('readTOS') .. GetCVar('readScanning'))",
    );
    assert_eq!(pins(&app), strings(&["00"]));
    app.update();
    assert_eq!(
        vm(&app)
            .eval::<String>("return GetCVar('readTOS') .. GetCVar('readScanning')")
            .unwrap(),
        "11"
    );
}

/// `RequestRealmList(1)` and `CancelRealmListQuery`: today the state stands through each call and
/// the drive opens the query's dialog, then cancels it.
#[test]
fn request_realm_list_opens_its_query() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    run(&mut app, OBSERVER);
    run(&mut app, "Mark('before') RequestRealmList(1) Mark('after')");
    assert_eq!(pins(&app), strings(&["before", "after"]));
    assert_eq!(state(&app), ScreenState::Idle);
    app.update();
    assert_eq!(state(&app), ScreenState::RealmList);
    let lines = pins(&app);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("OPEN_STATUS_DIALOG CANCEL"),
        "{lines:?}"
    );
    run(&mut app, "CancelRealmListQuery()");
    assert_eq!(state(&app), ScreenState::RealmList);
    app.update();
    assert_eq!(state(&app), ScreenState::Idle);
}

/// `LaunchURL`: today nothing reaches the host in the call.
#[test]
fn launch_url_reaches_the_host() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    let launched = |app: &App| {
        app.world()
            .resource::<Messages<crate::ui_script::server_alert::LaunchUrl>>()
            .iter_current_update_messages()
            .count()
    };
    run(&mut app, "LaunchURL('http://www.worldofwarcraft.com/news')");
    assert_eq!(launched(&app), 0);
    app.update();
    assert_eq!(launched(&app), 1);
}

/// The world connect to the character screen over a fake world server, as the observer sees the
/// drive raise it: the roster's teardown, the screen, whose show asks for the list, the retrieving
/// dialog a frame behind its ask, and the load. Today every event of a frame fires after the
/// drive's whole pass, so the completion's re-text already reads the loaded roster.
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
            "UPDATE_STATUS_DIALOG Character list retrieved | connected=1 chars=3",
            "CLOSE_STATUS_DIALOG nil | connected=1 chars=3",
            "UPDATE_SELECTED_CHARACTER 2 | connected=1 chars=3",
            "CHARACTER_LIST_UPDATE nil | connected=1 chars=3",
        ])
    );
}

/// `EnterWorld` on the character screen: today nothing commits in the call, and the drive takes
/// the pick: state 10 and the world entry.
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
    assert_eq!(state(&app), ScreenState::Idle);
    assert!(committed(&app).is_empty());
    app.update();
    assert_eq!(state(&app), ScreenState::EnterWorld);
    assert_eq!(committed(&app), [0x12]);
}
