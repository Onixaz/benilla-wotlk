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
    crate::ui_host::script::safe_world::lend(app.world_mut(), |s| s.run(lua))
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
            .resource::<crate::ui_host::script::server_alert::Launched>()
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
    app.init_resource::<Messages<benilla_session::char_select::WorldEntryCommitted>>();
    until(&mut app, "the roster", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    let committed = |app: &App| {
        app.world()
            .resource::<Messages<benilla_session::char_select::WorldEntryCommitted>>()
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

/// The park requests made so far, as the IO thread would meet them.
fn park(rx: &crossbeam_channel::Receiver<ParkRequest>) -> Vec<String> {
    use benilla_protocol::messages::opcode;
    rx.try_iter()
        .map(|ask| match ask {
            ParkRequest::Char(CharRequest::Enumerate) => "enumerate".to_string(),
            ParkRequest::Char(CharRequest::Create(c)) => format!("create {}", c.name),
            ParkRequest::Char(CharRequest::Delete(guid)) => format!("delete {guid:#x}"),
            ParkRequest::Char(CharRequest::AccountDataReady) => "account data ready".to_string(),
            ParkRequest::Char(CharRequest::RealmSplit(state)) => format!("realm split {state:#x}"),
            ParkRequest::Char(CharRequest::Service { opcode: op, body }) => match op {
                opcode::CMSG_CHAR_RENAME => format!("rename {} bytes", body.len()),
                opcode::CMSG_SET_PLAYER_DECLINED_NAMES => format!("decline {} bytes", body.len()),
                other => format!("service {other:#x}"),
            },
            ParkRequest::Realm(RealmRequest::Leave) => "leave".to_string(),
            ParkRequest::Realm(RealmRequest::Refresh) => "refresh".to_string(),
            ParkRequest::Realm(RealmRequest::Enter { realm, .. }) => {
                format!("enter {}", realm.name)
            }
            ParkRequest::Realm(RealmRequest::Close) => "close".to_string(),
            _ => "other".to_string(),
        })
        .collect()
}

/// A park channel the test reads itself, in place of the IO thread.
fn park_channel(world: &mut World) -> crossbeam_channel::Receiver<ParkRequest> {
    let (tx, rx) = crossbeam_channel::unbounded();
    world.insert_resource(benilla_session::net::RealmChoice(
        benilla_session::net::ParkSender::Park(tx, std::marker::PhantomData),
    ));
    rx
}

/// The glue verbs that send on the parked link put their request on it inside the call, once:
/// `RenameCharacter`, `DeclineCharacter`, `DeleteCharacter`, `CreateCharacter`,
/// `ReadyForAccountDataTimes` (`0x4de390`), `RequestRealmSplitInfo` (`0x4de2e0`),
/// `SetRealmSplitState` (`0x4de250`), `GetCharacterListUpdate` (`0x4d95c0`, its dialog `0x4d95f8`)
/// and `ChangeRealm` (`0x4d8bd0`, its dialog `0x4d8c3f`). No frame runs between the calls.
#[test]
fn the_sending_verbs_send_inside_their_call() {
    let data = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    let rx = park_channel(app.world_mut());
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let create = benilla_formats::CharCreateCatalog::load(&mut chain).expect("ChrRaces");
    let classes = benilla_formats::load_chr_classes(&mut chain).expect("ChrClasses");
    let factions = benilla_formats::load_faction_catalog(&mut chain).expect("FactionTemplate");
    {
        let mut s = vm(&app).share();
        s.set_account_expansion(2);
        s.set_glue_create_catalog(glue_create_catalog(&create, &classes, &factions));
    }
    // The world link up, a realm in the holder and a record flagged for a rename on the roster.
    let mut c = crate::glue::char_select::test_character(0x2A, "Oldname");
    c.flags = benilla_protocol::CHARACTER_FLAG_RENAME;
    step(app.world_mut(), |_, mgr, _| {
        mgr.connected = true;
        mgr.roster = vec![c];
        mgr.holder = vec![super::tests::realm("Alpha")];
        mgr.holder_moved = true;
        mgr.outbox.push(Outgoing::Roster);
    });
    crate::ui_host::script::safe_world::lend(app.world_mut(), |s| s.rebuild_glue_realms());
    assert_eq!(vm(&app).glue_roster_guids(), [0x2A]);
    assert!(park(&rx).is_empty());
    run(&mut app, OBSERVER);

    let sends = |app: &mut App, lua: &str| {
        run(app, &format!("Mark('before') {lua} Mark('after')"));
        let lines = pins(app);
        assert_eq!(lines.first().map(String::as_str), Some("before"), "{lua}");
        assert_eq!(lines.last().map(String::as_str), Some("after"), "{lua}");
        (park(&rx), lines[1..lines.len() - 1].to_vec())
    };
    let opened = |lines: &[String]| {
        lines
            .iter()
            .filter(|l| l.starts_with("OPEN_STATUS_DIALOG CANCEL"))
            .count()
    };

    let (sent, lines) = sends(&mut app, "RenameCharacter(1, 'Newname')");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("rename "), "{sent:?}");
    assert_eq!(opened(&lines), 1, "{lines:?}");
    assert_eq!(state(&app), ScreenState::RenameCharacter);

    let (sent, lines) = sends(&mut app, "DeclineCharacter(1, 'a', 'b', 'c', 'd', 'e')");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("decline "), "{sent:?}");
    assert_eq!(opened(&lines), 1, "{lines:?}");
    assert_eq!(state(&app), ScreenState::DeclineCharacter);

    let (sent, lines) = sends(&mut app, "DeleteCharacter(1)");
    assert_eq!(sent, ["delete 0x2a"]);
    assert_eq!(opened(&lines), 1, "{lines:?}");
    assert_eq!(state(&app), ScreenState::DeleteCharacter);

    let (sent, lines) = sends(
        &mut app,
        "SetCharCustomizeFrame('CharacterCreate') ResetCharCustomize() CreateCharacter('Pinname')",
    );
    assert_eq!(sent, ["create Pinname"]);
    assert_eq!(opened(&lines), 1, "{lines:?}");
    assert_eq!(state(&app), ScreenState::CreateCharacter);

    let (sent, lines) = sends(&mut app, "ReadyForAccountDataTimes()");
    assert_eq!(sent, ["account data ready"]);
    assert!(lines.is_empty(), "{lines:?}");

    let (sent, _) = sends(&mut app, "RequestRealmSplitInfo() SetRealmSplitState(2)");
    assert_eq!(sent, ["realm split 0xffffffff", "realm split 0x2"]);

    let (sent, lines) = sends(&mut app, "GetCharacterListUpdate()");
    assert_eq!(sent, ["enumerate"]);
    assert_eq!(opened(&lines), 1, "{lines:?}");
    assert_eq!(state(&app), ScreenState::CharList);

    // The world link drops ahead of the connect's own query, and the flag reads down in the call.
    let (sent, lines) = sends(
        &mut app,
        "ChangeRealm(1, 1) Mark('connected=' .. tostring(IsConnectedToServer()))",
    );
    assert_eq!(sent, ["leave", "refresh"]);
    assert_eq!(opened(&lines), 1, "{lines:?}");
    assert_eq!(lines.last().map(String::as_str), Some("connected=nil"));
    assert_eq!(state(&app), ScreenState::Connect);

    app.update();
    assert!(
        park(&rx).is_empty(),
        "each request went out once, in its call"
    );
}

/// The glue music verbs act inside their call (`0x4dc070`, `0x4dc0c0`, `0x4dc130`, `0x4dc1a0`):
/// the theme has taken each, in call order, when the chunk returns, with no frame run.
#[test]
fn the_glue_music_verbs_act_inside_their_call() {
    use crate::sound::GlueMusicRequest as R;
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    crate::sound::glue_music_rig(app.world_mut());
    run(
        &mut app,
        "PlayGlueMusic('GS_LichKing') PlayGlueAmbience('GlueScreenIntro', 4.0)",
    );
    let (taken, track) = crate::sound::glue_music_taken(app.world_mut());
    assert_eq!(
        taken,
        [
            R::Play("GS_LichKing".into()),
            R::Ambience {
                name: "GlueScreenIntro".into(),
                fade: Some(4.0)
            },
        ]
    );
    assert_eq!(
        track, "GS_LichKing",
        "the remembered name is set in the call"
    );
    run(&mut app, "StopGlueAmbience() StopGlueMusic()");
    let (taken, track) = crate::sound::glue_music_taken(app.world_mut());
    assert_eq!(taken, [R::StopAmbience, R::Stop]);
    assert_eq!(track, "", "and forgotten in the call (`0x4dc1a0`)");
    app.update();
    assert!(crate::sound::glue_music_taken(app.world_mut()).0.is_empty());
}

/// The agreements' accepts over the host's CVar table, the one store 12340 has: the verb's set
/// (`0x4d7e6f` -> `0x7668c0`) is what the next read of the same call answers, so a second accept
/// of an agreement re-armed at -2 reads the -1 the first wrote (`0x4d7e49`) and writes 1.
#[test]
fn an_accept_reads_the_cvar_its_last_accept_wrote() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    app.world_mut()
        .insert_resource(crate::runtime::cvars::Cvars::default());
    run(
        &mut app,
        "Pin = {} AcceptTOS() AcceptScanning() \
         table.insert(Pin, GetCVar('readTOS') .. GetCVar('readScanning'))",
    );
    assert_eq!(pins(&app), strings(&["11"]));
    let table = |app: &App, name: &str| {
        app.world()
            .resource::<crate::runtime::cvars::Cvars>()
            .get(name)
            .map(str::to_string)
    };
    assert_eq!(table(&app, "readTOS").as_deref(), Some("1"));
    run(
        &mut app,
        "SetCVar('readEULA', '-2') AcceptEULA() table.insert(Pin, GetCVar('readEULA')) \
         AcceptEULA() table.insert(Pin, GetCVar('readEULA'))",
    );
    assert_eq!(pins(&app), strings(&["-1", "1"]));
    assert_eq!(table(&app, "readEULA").as_deref(), Some("1"));
}

/// A logout to the character screen builds the glue VM and shows its screen before the lifecycle
/// seats that VM in the `World`: the verbs `CharacterSelect_OnShow` calls there act on the VM that
/// called, inside the call, so the list's ask (`0x4d95c0`), the account data's (`0x4de390`) and
/// the realm split's (`0x4de2e0`) are on the link when the install returns, and the boot's
/// `SetGlueScreen` starts the theme (`0x4dc070`).
#[test]
fn a_verb_called_while_the_glue_vm_installs_acts_in_its_call() {
    let _ = benilla_formats::wow_data_or_skip!();
    let mut world = World::new();
    let rx = park_channel(&mut world);
    world.insert_resource(GlueMgr {
        connected: true,
        ..super::tests::accepted()
    });
    world.init_resource::<Messages<GlueLogin>>();
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    crate::sound::glue_music_rig(&mut world);
    crate::game_destroy::destroy_game(&mut world, crate::game_destroy::GameEnd::Logout);
    let script = world.non_send_resource::<UiScript>();
    assert_eq!(script.vm_kind(), VmKind::Glue);
    let sent = park(&rx);
    assert!(sent.contains(&"enumerate".to_string()), "{sent:?}");
    assert!(sent.contains(&"account data ready".to_string()), "{sent:?}");
    assert!(
        sent.contains(&"realm split 0xffffffff".to_string()),
        "{sent:?}"
    );
    assert_eq!(world.resource::<GlueMgr>().state, ScreenState::CharList);
    assert!(
        script.share().take_script_calls().is_empty(),
        "nothing is left for a later frame"
    );

    // The boot: the login screen's show plays the theme inside the first `SetGlueScreen`.
    let mut world = World::new();
    world.insert_resource(super::tests::accepted());
    world.init_resource::<Messages<GlueLogin>>();
    crate::sound::glue_music_rig(&mut world);
    crate::frames::lifecycle::setup_script(&mut world);
    let (taken, track) = crate::sound::glue_music_taken(&mut world);
    assert!(
        taken
            .iter()
            .any(|r| matches!(r, crate::sound::GlueMusicRequest::Play(_))),
        "{taken:?}"
    );
    assert!(!track.is_empty());
}

/// A rename's answer for the selected record (`0x4da090`): `CLOSE_STATUS_DIALOG` (`0x4da0dc`) and
/// the record's redraw (`0x4da143`) fire before the handler reads the selection (`0x4da148`) and
/// enters the world (`0x4da17b`), so their listeners read `lastCharacterIndex` as it was and the
/// entry's write (`0x4d9d82`) follows them.
#[test]
fn a_rename_answer_closes_its_dialog_before_it_enters_the_world() {
    use bevy::ecs::system::RunSystemOnce;
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _) = stock_app();
    app.init_resource::<Messages<benilla_session::char_select::WorldEntryCommitted>>();
    let mut renamed = crate::glue::char_select::test_character(0x2A, "Oldname");
    renamed.flags = benilla_protocol::CHARACTER_FLAG_RENAME;
    step(app.world_mut(), |_, mgr, _| {
        mgr.connected = true;
        mgr.selected = Some(super::tests::realm("Alpha"));
        mgr.roster = vec![
            crate::glue::char_select::test_character(0x11, "First"),
            renamed,
        ];
        mgr.outbox.push(Outgoing::Roster);
    });
    run(
        &mut app,
        r#"SelectCharacter(2)
           Pin = {}
           local f = CreateFrame("Frame")
           f:RegisterEvent("CLOSE_STATUS_DIALOG")
           f:RegisterEvent("CHARACTER_LIST_UPDATE")
           f:SetScript("OnEvent", function()
               table.insert(Pin, event .. " last=" .. GetCVar("lastCharacterIndex"))
           end)"#,
    );
    assert_eq!(vm(&app).glue_selected_guid(), Some(0x2A));
    step(app.world_mut(), |_, mgr, _| {
        mgr.state = ScreenState::RenameCharacter;
    });
    app.world_mut()
        .run_system_once_with(
            on_char_service,
            benilla_protocol::SessionEvent::CharRename(
                benilla_protocol::messages::CharRenameResult {
                    result: 0,
                    renamed: Some((0x2A, "Newname".into())),
                },
            ),
        )
        .unwrap();
    let lines = pins(&app);
    assert_eq!(
        lines.first().map(String::as_str),
        Some("CLOSE_STATUS_DIALOG last=0"),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.starts_with("CHARACTER_LIST_UPDATE")),
        "{lines:?}"
    );
    assert!(lines.iter().all(|l| l.ends_with("last=0")), "{lines:?}");
    assert_eq!(state(&app), ScreenState::EnterWorld);
    assert_eq!(
        vm(&app).cvar("lastCharacterIndex").as_deref(),
        Some("1"),
        "the entry's write follows the answer's events"
    );
    let committed: Vec<u64> = app
        .world()
        .resource::<Messages<benilla_session::char_select::WorldEntryCommitted>>()
        .iter_current_update_messages()
        .map(|m| m.guid)
        .collect();
    assert_eq!(committed, [0x2A]);
}

/// The glue idle (`0x47dbc0` at `0x47f15b`) polls the connection's status (`0x4dacd1` ->
/// `0x6b1100`) and moves the screen (`0x4dacf6`) ahead of the paint's layer update (`0x47f163`),
/// whose `OnUpdate`s run in the tick: on the built client, the frame that takes the
/// authentication has the move to character select pending when its tick starts.
#[test]
fn the_glue_idles_status_poll_moves_to_character_select_ahead_of_the_on_updates() {
    use benilla_session::char_select::ClientState;
    #[derive(Resource, Default)]
    struct AtTheTick(Vec<bool>);
    let Some(mut rig) = crate::ui_host::script::characterization_tests::Rig::headless(None) else {
        return;
    };
    let app = &mut rig.app;
    app.init_resource::<AtTheTick>().add_systems(
        Update,
        (|next: Res<NextState<ClientState>>, mut seen: ResMut<AtTheTick>| {
            seen.0
                .push(matches!(*next, NextState::Pending(ClientState::CharSelect)));
        })
        .in_set(crate::game_loop::PaintStep::LayerUpdate)
        .before(crate::ui_host::script::extract::tick_script),
    );
    app.update();
    assert_eq!(
        *app.world().resource::<State<ClientState>>(),
        ClientState::Login
    );
    let generation = benilla_session::net::LoginAbandon::now(
        app.world()
            .get_resource::<benilla_session::net::LoginAbandon>(),
    );
    app.world_mut()
        .write_message(benilla_session::net::WorldAuthMessage {
            realm: benilla_protocol::RealmInfo {
                name: "Realm".into(),
                address: "127.0.0.1:8085".into(),
                population: 0.0,
                characters: 0,
                realm_type: 0,
                flags: 0,
                lock: 0,
                version: [0; 3],
                build: 0,
                category: 1,
                id: 1,
            },
            epoch: 1,
            generation,
        });
    app.update();
    assert_eq!(
        app.world().resource::<AtTheTick>().0,
        [false, true],
        "the move is taken in the glue idle, ahead of the frame's OnUpdate"
    );
}

/// What the frame that takes the world server's authentication raises at the glue idle's status
/// poll (`0x4dab40`, `0x4dacd1` -> `0x6b1100`, shown at `0x4dacf6`): the roster's teardown, then
/// the screen's `SET_GLUE_SCREEN`. The stock handler fades the login out first
/// (`GlueScreenExit`), so a paint after them still sees the character screen hidden. The rig runs
/// that paint itself; the idle's place ahead of the real paint is
/// [`the_glue_idles_status_poll_moves_to_character_select_ahead_of_the_on_updates`].
#[test]
fn the_authentications_frame_raises_the_roster_then_the_character_screen() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _realmd, _world) = char_select_app(&roster3(), "1", true);
    run(
        &mut app,
        r#"
        FRAMENO = 0
        Pin = {}
        local f = CreateFrame("Frame", "GluePinFrames")
        for _, e in ipairs({ "SET_GLUE_SCREEN", "CHARACTER_LIST_UPDATE", "UPDATE_SELECTED_CHARACTER" }) do
            f:RegisterEvent(e)
        end
        f:SetScript("OnEvent", function()
            table.insert(Pin, FRAMENO .. " " .. event .. " " .. tostring(arg1))
        end)
        f:SetScript("OnUpdate", function()
            table.insert(Pin, FRAMENO .. " OnUpdate charselect=" .. tostring(CharacterSelect:IsShown() and true or false))
        end)
        "#,
    );
    let mut frame = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let lines = loop {
        frame += 1;
        run(&mut app, &format!("FRAMENO = {frame}"));
        // The rig's frame: its glue step, then a paint with the `OnUpdate`s.
        app.update();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        let lines = pins(&app);
        if lines
            .iter()
            .any(|l| l.contains("SET_GLUE_SCREEN charselect"))
        {
            break lines;
        }
        assert!(std::time::Instant::now() < deadline, "no authentication");
    };
    assert_eq!(
        lines,
        [
            format!("{frame} UPDATE_SELECTED_CHARACTER 1"),
            format!("{frame} UPDATE_SELECTED_CHARACTER 1"),
            format!("{frame} CHARACTER_LIST_UPDATE nil"),
            format!("{frame} SET_GLUE_SCREEN charselect"),
            format!("{frame} OnUpdate charselect=false"),
        ]
    );
}
