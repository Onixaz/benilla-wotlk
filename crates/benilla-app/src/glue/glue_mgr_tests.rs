use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use super::*;
use benilla_protocol::{RealmInfo, SessionEnd};
use benilla_session::char_select::ClientState;
use benilla_session::net::io::LoginRequest;
use benilla_session::net::{LoginAbandon, LoginSubmit, RosterFailedMessage, WorldAuthMessage};

/// The manager with both agreements accepted, the way a returning player's CVars seed it.
pub(super) fn accepted() -> GlueMgr {
    let mut n = [NoticeState::default(); 5];
    n[GlueNotice::Tos as usize] = NoticeState::from_cvar("1");
    n[GlueNotice::Eula as usize] = NoticeState::from_cvar("1");
    GlueMgr {
        notices: Some(n),
        ..GlueMgr::default()
    }
}

fn open(which: &'static str, key: Option<&'static str>) -> Outgoing {
    Outgoing::Open {
        which,
        text: key.map(Text::Key),
        data: None,
    }
}

fn failed(refusal: Option<LoginRefusal>, terminal: bool) -> LoginFailedMessage {
    LoginFailedMessage {
        refusal,
        reason: "test".into(),
        terminal,
    }
}

/// The logon result's arms, after the handlers' clamp past `0x0f`: 0x0E is a success, and a proof's
/// 0x0A reports nothing.
#[test]
fn a_realmd_refusal_maps_through_the_references_table() {
    use benilla_protocol::LogonReply::{Challenge, Proof};
    let cases = [
        (0x00, (4, 0x00)),
        (0x01, (5, 0x0b)),
        (0x02, (5, 0x0b)),
        (0x03, (5, 0x0d)),
        (0x04, (5, 0x07)),
        (0x05, (5, 0x07)),
        (0x06, (5, 0x0f)),
        (0x07, (5, 0x10)),
        (0x08, (5, 0x11)),
        (0x09, (5, 0x0e)),
        (0x0a, (6, 0x00)),
        (0x0b, (5, 0x0b)),
        (0x0c, (5, 0x12)),
        (0x0d, (5, 0x0b)),
        (0x0e, (4, 0x00)),
        (0x0f, (5, 0x13)),
        (0x10, (5, 0x14)),
        (0xff, (5, 0x14)),
    ];
    for (byte, want) in cases {
        assert_eq!(realmd_result(byte, Challenge), Some(want), "{byte:#04x}");
    }
    assert_eq!(
        realmd_result(0x0a, Proof),
        None,
        "a proof's 0x0A is swallowed"
    );
    assert_eq!(realmd_result(0x04, Proof), Some((5, 0x07)));
}

/// A proof's 0x0A leaves the logon's dialog as it stands.
#[test]
fn a_proof_0x0a_changes_no_dialog() {
    let mut m = accepted();
    m.login("a".into(), "b".into(), &mut Vec::new());
    m.on_stage(LoginStage::Connecting, true);
    m.tick();
    m.outbox.clear();
    m.on_failed(&failed(Some(LoginRefusal::LogonProof(0x0a)), false));
    m.tick();
    assert!(m.outbox.is_empty(), "{:?}", m.outbox);
    assert_eq!(m.state, ScreenState::Logon);
}

/// The session skips the reference's agreement guard, then keeps the state and credential guards.
#[test]
fn login_guards_then_starts_the_logon() {
    let mut asks = Vec::new();
    let mut m = GlueMgr::default();
    m.login(String::new(), "b".into(), &mut asks);
    assert_eq!(m.outbox, [open("OKAY", Some("LOGIN_ENTER_NAME"))]);
    m.outbox.clear();
    m.login("a".into(), String::new(), &mut asks);
    assert_eq!(m.outbox, [open("OKAY", Some("LOGIN_ENTER_PASSWORD"))]);
    assert!(asks.is_empty());
    m.outbox.clear();

    m.login("a".into(), "b".into(), &mut asks);
    assert_eq!(m.state, ScreenState::Logon);
    assert_eq!(m.outbox, [open("CANCEL", None)]);
    assert!(matches!(
        asks.as_slice(),
        [GlueLogin::Submit { account, password }] if account == "a" && password == "b"
    ));
    m.login("a".into(), "b".into(), &mut asks);
    assert_eq!(asks.len(), 1, "a second login waits for state 0");
}

/// The logon's dialogs come off its `(state, result)` pair once per change; the authenticated state
/// moves to the world connect on the same tick.
#[test]
fn the_logon_shows_each_state_once_then_connects() {
    let mut m = accepted();
    m.login("a".into(), "b".into(), &mut Vec::new());
    m.outbox.clear();
    m.tick();
    assert!(m.outbox.is_empty(), "the cleared cells show nothing");
    m.on_stage(LoginStage::Connecting, true);
    m.tick();
    m.tick();
    assert_eq!(m.outbox, [open("CANCEL", Some("LOGIN_STATE_CONNECTING"))]);
    m.outbox.clear();
    m.on_logon_done();
    m.tick();
    assert_eq!(
        m.outbox,
        [open("CANCEL", Some("LOGIN_STATE_AUTHENTICATED"))]
    );
    assert_eq!(m.state, ScreenState::Connect);
}

/// A logon refusal raises its `LOGIN_*` text, with `LOGIN_FAILED`'s connection help, and state 0;
/// a dial that never connected ends on the disconnect it reports last. Parental control opens its
/// own type with its URL's key.
#[test]
fn a_logon_refusal_opens_its_result_and_ends_the_logon() {
    let refusal = |key, help| Outgoing::Refusal { key, help };
    for (refusal, out) in [
        (
            Some(LoginRefusal::Logon(0x04)),
            refusal("LOGIN_UNKNOWN_ACCOUNT", false),
        ),
        (
            Some(LoginRefusal::Logon(0x05)),
            refusal("LOGIN_UNKNOWN_ACCOUNT", false),
        ),
        (
            Some(LoginRefusal::Logon(0x01)),
            refusal("LOGIN_FAILED", true),
        ),
        (
            Some(LoginRefusal::Logon(0x03)),
            refusal("LOGIN_BANNED", false),
        ),
        (None, refusal("DISCONNECTED", false)),
        (
            Some(LoginRefusal::Logon(0x0f)),
            Outgoing::Open {
                which: "PARENTAL_CONTROL",
                text: Some(Text::Key("LOGIN_PARENTALCONTROL")),
                data: Some("AUTH_PARENTAL_CONTROL_URL".into()),
            },
        ),
    ] {
        let mut m = accepted();
        m.login("a".into(), "b".into(), &mut Vec::new());
        m.outbox.clear();
        m.on_failed(&failed(refusal, false));
        m.tick();
        assert_eq!(m.outbox, [out], "{refusal:?}");
        assert_eq!(m.state, ScreenState::Idle);
    }
}

/// One realm, `name`, as realmd lists it.
pub(super) fn realm(name: &str) -> RealmInfo {
    RealmInfo {
        name: name.into(),
        address: "127.0.0.1:8085".into(),
        population: 1.0,
        characters: 0,
        realm_type: 0,
        flags: 0,
        lock: 0,
        version: [0; 3],
        build: 0,
        category: 1,
        id: 1,
    }
}

/// The world connect's failure arm: the status text, `OKAY_WITH_URL` with the URL key for the five
/// codes, then the realm list over it (`CLOSE_STATUS_DIALOG` and the rebuild); `AUTH_FAILED`
/// instead goes from the character screen back to login.
#[test]
fn a_world_refusal_opens_its_status_and_url() {
    let connected = || {
        let mut m = accepted();
        m.state = ScreenState::Connect;
        m.holder = vec![realm("Fake")];
        m
    };
    let update = |key| Outgoing::Update {
        text: Text::Key(key),
        button: None,
    };
    let mut m = connected();
    m.on_failed(&failed(Some(LoginRefusal::World(0x1c)), false));
    m.tick();
    assert_eq!(
        m.outbox,
        [
            update("AUTH_BANNED"),
            Outgoing::Open {
                which: "OKAY_WITH_URL",
                text: Some(Text::Key("AUTH_BANNED")),
                data: Some("AUTH_BANNED_URL".into()),
            },
            Outgoing::Teardown,
            Outgoing::Close,
            Outgoing::Rebuild,
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);

    let mut m = connected();
    m.screen = "charselect".into();
    m.on_failed(&failed(Some(LoginRefusal::World(0x0d)), false));
    m.tick();
    assert_eq!(
        m.outbox,
        [
            update("AUTH_FAILED"),
            open("OKAY", Some("AUTH_FAILED")),
            Outgoing::Screen("login")
        ]
    );

    let mut m = connected();
    m.on_failed(&failed(None, false));
    m.tick();
    assert_eq!(
        m.outbox,
        [
            update("RESPONSE_FAILED_TO_CONNECT"),
            open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT")),
            Outgoing::Teardown,
            Outgoing::Close,
            Outgoing::Rebuild,
        ]
    );
    assert!(
        m.park_out.is_empty(),
        "the held list is raised, not asked for"
    );

    // With no realm held the arm asks for the list.
    let mut m = connected();
    m.holder.clear();
    m.on_failed(&failed(None, false));
    m.tick();
    assert_eq!(
        m.outbox,
        [
            update("RESPONSE_FAILED_TO_CONNECT"),
            open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT")),
            Outgoing::Teardown,
            open("CANCEL", Some("REALM_LIST_IN_PROGRESS")),
        ]
    );
    assert_eq!(m.state, ScreenState::RealmList);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Realm(RealmRequest::Refresh)]
    ));
}

/// The world connect re-texts the dialog from its operation each frame: nothing while the connect
/// runs, `RESPONSE_CONNECTED` when it completes, nothing while the authentication runs, then
/// `AUTH_OK` and the character screen.
#[test]
fn the_world_connect_shows_each_completion() {
    let mut m = accepted();
    m.login("a".into(), "b".into(), &mut Vec::new());
    m.on_logon_done();
    m.tick();
    assert_eq!(m.state, ScreenState::Connect);
    m.outbox.clear();
    m.tick();
    assert!(m.outbox.is_empty(), "the running connect's text is empty");
    m.on_stage(LoginStage::WorldConnected, true);
    m.tick();
    assert_eq!(
        m.outbox,
        [Outgoing::Update {
            text: Text::Key("RESPONSE_CONNECTED"),
            button: None
        }]
    );
    m.outbox.clear();
    m.tick();
    assert!(
        m.outbox.is_empty(),
        "the running authentication's text is empty"
    );
    m.on_world_authenticated(realm("Fake"), 0);
    m.tick();
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("AUTH_OK"),
                button: None
            },
            Outgoing::Teardown,
            Outgoing::Screen("charselect")
        ]
    );
}

/// The authentication response ends the world connect: the status text, state 0, the roster torn
/// down and the character screen up. A roster is no part of it, and neither is one a request did
/// not ask for.
#[test]
fn the_authentication_puts_the_character_screen_up() {
    let mut m = accepted();
    m.state = ScreenState::Connect;
    let alpha = || vec![crate::glue::char_select::test_character(7, "Alpha")];
    m.on_roster(alpha(), RosterCause::Asked, 0);
    m.on_roster(alpha(), RosterCause::Park, 0);
    m.tick();
    assert!(
        m.outbox.is_empty() && m.state == ScreenState::Connect,
        "a roster does not complete the connect: {:?}",
        m.outbox
    );
    m.on_world_authenticated(realm("Fake"), 0);
    m.tick();
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("AUTH_OK"),
                button: None,
            },
            Outgoing::Teardown,
            Outgoing::Screen("charselect"),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
    assert!(m.connected);
    assert_eq!(m.realm.as_ref().map(|r| r.name.as_str()), Some("Fake"));
    assert!(m.roster.is_empty() && m.park_out.is_empty());
}

/// `GetCharacterListUpdate`'s host half: state 3, the `CHAR_LIST_RETRIEVING` dialog and a
/// `CMSG_CHAR_ENUM` on every call; the reply that was asked for completes the query and the next
/// tick closes the dialog and loads the roster.
#[test]
fn the_character_list_query_loads_the_roster_on_its_reply() {
    let done = [
        Outgoing::Update {
            text: Text::Key("CHAR_LIST_RETRIEVED"),
            button: None,
        },
        Outgoing::Close,
        Outgoing::Roster,
    ];
    let mut m = accepted();
    m.connected = true;
    for (id, name) in [(7, "Alpha"), (8, "Bravo")] {
        m.get_character_list();
        assert_eq!(m.state, ScreenState::CharList);
        assert_eq!(m.outbox, [open("CANCEL", Some("CHAR_LIST_RETRIEVING"))]);
        assert!(matches!(
            m.park_out.as_slice(),
            [ParkRequest::Char(CharRequest::Enumerate)]
        ));
        m.park_out.clear();
        m.outbox.clear();
        m.tick();
        assert!(m.outbox.is_empty(), "a running query shows no text");
        // Rosters nothing asked for are not this screen's.
        for cause in [RosterCause::Park, RosterCause::Changed] {
            m.on_roster(
                vec![crate::glue::char_select::test_character(1, "Stray")],
                cause,
                0,
            );
        }
        m.tick();
        assert!(m.outbox.is_empty());
        assert!(m.roster.iter().all(|c| c.name != "Stray"));
        m.on_roster(
            vec![crate::glue::char_select::test_character(id, name)],
            RosterCause::Asked,
            0,
        );
        m.tick();
        assert_eq!(m.outbox, done);
        assert_eq!(m.state, ScreenState::Idle);
        assert_eq!((m.roster[0].name.as_str(), m.characters), (name, 1));
        m.outbox.clear();
    }
}

/// A reply completes the character list query as the status set does: a reply that lands between
/// the Cancel and the tick that takes it turns the cancel into a load, as the reference's does. One
/// that comes once the query is over (the realm list the cancel raised), or to an operation that is
/// not the query's (a realm change's connect), or from another link, completes nothing.
#[test]
fn a_late_roster_reply_is_dropped_unless_it_lands_before_the_tick() {
    let late = || vec![crate::glue::char_select::test_character(9, "Late")];
    let mut m = accepted();
    m.connected = true;
    m.get_character_list();
    m.park_out.clear();
    m.status_dialog_click(&mut Vec::new());
    m.tick();
    assert_eq!(m.state, ScreenState::RealmList);
    m.outbox.clear();
    m.on_roster(late(), RosterCause::Asked, 0);
    m.tick();
    assert!(
        m.roster.is_empty(),
        "no roster after the tick took the cancel"
    );
    assert!(
        !m.outbox.iter().any(|o| matches!(o, Outgoing::Roster)),
        "{:?}",
        m.outbox
    );

    // A reply in the frame of the Cancel, before the tick takes it: the status set overwrites the
    // cancelled status, so the query succeeds and the roster loads (after the teardown the click
    // made).
    let mut m = accepted();
    m.connected = true;
    m.get_character_list();
    m.status_dialog_click(&mut Vec::new());
    m.on_roster(late(), RosterCause::Asked, 0);
    m.outbox.clear();
    m.tick();
    assert_eq!(m.state, ScreenState::Idle);
    assert!(m.outbox.iter().any(|o| matches!(o, Outgoing::Roster)));
    assert_eq!(m.roster[0].name, "Late");

    // Deviation: the reference's handler completes whichever operation is current; a reply while
    // a realm change's connect is the operation completes nothing here.
    let mut m = accepted();
    m.connected = true;
    m.holder = vec![realm("Fake")];
    m.get_character_list();
    m.connect_to_realm("fake");
    assert_eq!(m.state, ScreenState::Connect);
    m.on_roster(late(), RosterCause::Asked, 0);
    m.tick();
    assert_eq!(
        m.state,
        ScreenState::Connect,
        "the roster is not the connect's"
    );
    assert!(m.roster.is_empty());
    assert!(
        !m.op.done,
        "the connect is still waiting on its own answer: {:?}",
        m.op
    );

    // Another link's reply (the world session before a realm change) is not this link's.
    let mut m = accepted();
    m.connected = true;
    m.on_world_authenticated(realm("Fake"), 5);
    m.get_character_list();
    m.on_roster(late(), RosterCause::Asked, 4);
    m.tick();
    assert!(m.roster.is_empty() && !m.op.done);
    m.on_roster(late(), RosterCause::Asked, 5);
    assert!(m.op.done && m.op.ok);
}

/// A Warden exchange benilla cannot answer ends the roster ask with its words (a terminal
/// failure): the query completes failed and the next tick opens `OKAY` with them, where state 3
/// would otherwise stand on its `CANCEL` dialog for ever. The link is gone.
#[test]
fn a_terminal_failure_fails_the_character_list_query_with_its_words() {
    let mut m = accepted();
    m.connected = true;
    m.get_character_list();
    m.park_out.clear();
    m.outbox.clear();
    m.on_failed(&failed(None, true));
    m.tick();
    let words = || Text::Raw("test".into());
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: words(),
                button: None,
            },
            Outgoing::Open {
                which: "OKAY",
                text: Some(words()),
                data: None,
            },
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
    assert!(!m.connected);
}

/// A roster ask that failed on the stream completes the query `CHAR_LIST_FAILED`, which the tick
/// opens as `OKAY`, instead of leaving the retrieving dialog up; one of another link changes
/// nothing.
#[test]
fn a_failed_roster_ask_opens_okay_with_char_list_failed() {
    let mut m = accepted();
    m.connected = true;
    m.on_world_authenticated(realm("Fake"), 3);
    m.get_character_list();
    m.outbox.clear();
    m.on_roster_failed(2);
    m.tick();
    assert!(m.outbox.is_empty() && !m.op.done, "another link's failure");
    m.on_roster_failed(3);
    m.tick();
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("CHAR_LIST_FAILED"),
                button: None,
            },
            open("OKAY", Some("CHAR_LIST_FAILED")),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
}

/// The world server's authentication of an attempt a Cancel or a disconnect has passed is not the
/// screen's: the manager does not take the link.
#[test]
fn an_authentication_behind_the_abandon_generation_is_dropped() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, abandon) = stock_app();
    abandon.store(1, Ordering::SeqCst);
    let auth = |generation| WorldAuthMessage {
        realm: realm("Fake"),
        epoch: 1,
        generation,
    };
    app.world_mut().write_message(auth(0));
    app.update();
    assert!(!app.world().resource::<GlueMgr>().connected);
    app.world_mut().write_message(auth(1));
    app.update();
    assert!(app.world().resource::<GlueMgr>().connected);
}

/// With no world link fails the query `RESPONSE_FAILED_TO_CONNECT` at once, and the arm opens
/// `OKAY` with that text and goes to state 0.
#[test]
fn a_character_list_query_with_no_link_fails_okay() {
    let mut m = accepted();
    m.get_character_list();
    assert!(m.park_out.is_empty());
    m.outbox.clear();
    m.tick();
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("RESPONSE_FAILED_TO_CONNECT"),
                button: None,
            },
            open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT")),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
}

/// The dialog's Cancel in state 3 completes the query cancelled and tears the roster down; the next
/// tick tears it down again and raises the realm list (`RequestRealmList(1)`).
#[test]
fn cancelling_the_character_list_raises_the_realm_list() {
    let mut m = accepted();
    m.connected = true;
    m.get_character_list();
    m.park_out.clear();
    m.outbox.clear();
    m.status_dialog_click(&mut Vec::new());
    assert_eq!(m.outbox, [Outgoing::Teardown]);
    m.outbox.clear();
    m.tick();
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("RESPONSE_CANCELLED"),
                button: None,
            },
            Outgoing::Teardown,
            open("CANCEL", Some("REALM_LIST_IN_PROGRESS")),
        ]
    );
    assert_eq!(m.state, ScreenState::RealmList);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Realm(RealmRequest::Refresh)]
    ));
}

/// Change Realm with the world up drops the session before the connect's query.
#[test]
fn change_realm_with_the_world_up_leaves_it_first() {
    let mut m = accepted();
    m.holder = vec![realm("Fake")];
    m.connected = true;
    m.connect_to_realm("fake");
    assert!(matches!(
        m.park_out.as_slice(),
        [
            ParkRequest::Realm(RealmRequest::Leave),
            ParkRequest::Realm(RealmRequest::Refresh)
        ]
    ));
    assert_eq!(m.state, ScreenState::Connect);
    assert!(!m.connected);
    assert_eq!(m.selected.as_ref().map(|r| r.name.as_str()), Some("Fake"));

    let mut m = accepted();
    m.holder = vec![realm("Fake")];
    m.connect_to_realm("Fake");
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Realm(RealmRequest::Refresh)]
    ));
}

/// The queue re-texts the dialog every frame while the world connect waits.
#[test]
fn the_queue_retexts_every_frame() {
    let mut m = accepted();
    m.state = ScreenState::Connect;
    m.on_queued(Some(40), Some("Realm".into()), 1000);
    m.tick();
    m.tick();
    assert_eq!(m.outbox, [Outgoing::Queue, Outgoing::Queue]);
}

/// `StatusDialogClick` by state: the logon is cancelled; the world connect completes
/// `RESPONSE_CANCELLED`, whose failure arm shows no dialog, drops the world attempt alone and
/// raises the realm list; a query is cancelled to state 0; idle does nothing.
#[test]
fn status_dialog_click_cancels_by_state() {
    let mut asks = Vec::new();
    let mut m = accepted();
    m.status_dialog_click(&mut asks);
    assert!(asks.is_empty());
    m.state = ScreenState::Logon;
    m.status_dialog_click(&mut asks);
    assert_eq!(m.state, ScreenState::Idle);
    assert!(matches!(asks.as_slice(), [GlueLogin::Abandon]));

    let mut asks = Vec::new();
    let mut m = accepted();
    m.holder = vec![realm("Fake")];
    m.state = ScreenState::Connect;
    m.op = Operation::begin(OpKind::Auth, STATUS_AUTHENTICATING);
    m.status_dialog_click(&mut asks);
    assert!(asks.is_empty(), "the logon stays up");
    assert_eq!(m.state, ScreenState::Connect, "the next tick takes it");
    m.tick();
    assert_eq!(
        m.outbox,
        [
            Outgoing::Teardown,
            Outgoing::Update {
                text: Text::Key("RESPONSE_CANCELLED"),
                button: None
            },
            Outgoing::Teardown,
            Outgoing::Close,
            Outgoing::Rebuild
        ],
        "the click and the failure arm tear the roster down; no failure dialog for a cancel"
    );
    assert!(matches!(m.login_out.as_slice(), [GlueLogin::CancelWorld]));
    assert_eq!(m.state, ScreenState::Idle);

    let mut m = accepted();
    m.request_realm_list(false);
    assert_eq!(m.state, ScreenState::RealmList);
    m.status_dialog_click(&mut asks);
    assert_eq!(m.state, ScreenState::Idle);
    m.tick();
    assert!(m.outbox.is_empty(), "a cancelled query reports nothing");
}

/// A session that is over fires `DISCONNECTED_FROM_SERVER`; an unattended reconnect does not; in
/// the world connect, a completed failed operation opens `OKAY` with its text instead, and a
/// running one still fires the event.
#[test]
fn a_lost_session_fires_disconnected() {
    let mut m = accepted();
    m.on_disconnected(SessionEnd::Lost, false, 0);
    assert!(m.outbox.is_empty());
    m.on_disconnected(SessionEnd::Lost, true, 5);
    assert_eq!(
        m.outbox,
        [Outgoing::Disconnected(5)],
        "the stored kick reason rides along"
    );

    let mut m = accepted();
    m.state = ScreenState::Connect;
    m.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
    m.on_disconnected(SessionEnd::Lost, true, 0);
    assert_eq!(m.outbox, [Outgoing::Disconnected(0)]);

    let mut m = accepted();
    m.state = ScreenState::Connect;
    m.op.complete(false, STATUS_FAILED_TO_CONNECT);
    m.on_disconnected(SessionEnd::Lost, true, 0);
    assert_eq!(m.outbox, [open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT"))]);
    assert_eq!(m.state, ScreenState::Idle);
}

/// A logout or a refused login keeps the world link, so the character screen that comes back up
/// finds it connected (`0x4dda50`) and its `GetCharacterListUpdate` sends the roster ask on it,
/// with no dialog of a disconnect.
#[test]
fn a_logout_keeps_the_link_for_the_screens_roster_ask() {
    let mut m = accepted();
    m.connected = true;
    m.on_disconnected(SessionEnd::LoggedOut, false, 0);
    assert!(m.connected, "the link is kept");
    assert!(m.outbox.is_empty());
    m.get_character_list();
    let (_, park) = m.take_asks();
    assert!(
        matches!(park[..], [ParkRequest::Char(CharRequest::Enumerate)]),
        "the ask goes out on the link"
    );
    assert!(!m.op.done, "and waits for its reply");
}

fn paid_change(existing: Option<(u64, u32)>) -> benilla_ui::script::GlueCharCreate {
    benilla_ui::script::GlueCharCreate {
        name: "Newname".into(),
        race: 3,
        class: 1,
        sex: 1,
        skin: 2,
        face: 3,
        hair_style: 4,
        hair_color: 5,
        facial_hair: 6,
        existing,
    }
}

/// `0x4e0380`: an existing character's customize flags pick the service, each state 9 with its
/// `CANCEL` text, and the request carries the screen's look.
#[test]
fn a_paid_change_sends_the_service_its_flags_pick() {
    use benilla_protocol::messages::opcode;
    for (flags, op, key) in [
        (
            0x1,
            opcode::CMSG_CHAR_CUSTOMIZE,
            "CHAR_CUSTOMIZE_IN_PROGRESS",
        ),
        (
            0x1_0000,
            opcode::CMSG_CHAR_FACTION_CHANGE,
            "FACTION_CHANGE_IN_PROGRESS",
        ),
        (
            0x10_0000,
            opcode::CMSG_CHAR_RACE_CHANGE,
            "RACE_CHANGE_IN_PROGRESS",
        ),
    ] {
        let mut m = accepted();
        m.connected = true;
        m.create_character(paid_change(Some((0x2A, flags))));
        assert_eq!(m.state, ScreenState::CustomizeCharacter);
        assert_eq!(m.outbox, [open("CANCEL", Some(key))]);
        let (_, park) = m.take_asks();
        let [ParkRequest::Char(CharRequest::Service { opcode: sent, body })] = &park[..] else {
            panic!("one service request, got {}", park.len());
        };
        assert_eq!(*sent, op);
        // guid, name, then gender, skin, hair colour, hair style, facial hair, face (and race).
        let mut want = 0x2Au64.to_le_bytes().to_vec();
        want.extend_from_slice(b"Newname\0");
        want.extend_from_slice(&[1, 2, 5, 4, 6, 3]);
        if op != opcode::CMSG_CHAR_CUSTOMIZE {
            want.push(3);
        }
        assert_eq!(body, &want);
    }
}

/// `0x4da090`: the dialog closes; a success renames the record, clears its rename and declension
/// flags and enters the world for the selected record; a refusal answers `FORCE_RENAME_CHARACTER`.
#[test]
fn a_rename_answer_renames_the_record_or_asks_again() {
    use benilla_protocol::messages::CharRenameResult;
    let mut m = accepted();
    m.connected = true;
    let mut c = crate::glue::char_select::test_character(0x2A, "Oldname");
    c.flags = benilla_protocol::CHARACTER_FLAG_RENAME | 0x0200_0000 | 0x2;
    m.roster = vec![c];
    m.rename_character(0x2A, "Newname");
    assert_eq!(m.state, ScreenState::RenameCharacter);
    m.outbox.clear();
    m.on_rename(CharRenameResult {
        result: 0,
        renamed: Some((0x2A, "Newname".into())),
    });
    assert_eq!(m.state, ScreenState::Idle);
    assert_eq!(m.roster[0].name, "Newname");
    assert_eq!(
        m.roster[0].flags, 0x2,
        "the rename and declension flags cleared"
    );
    assert_eq!(m.outbox, [Outgoing::Close, Outgoing::Updated(0x2A)]);
    assert_eq!(m.enter_after, Some(0x2A));

    for (code, key) in [
        (0x32, "CHAR_CREATE_NAME_IN_USE"),
        (0x31, "CHAR_RENAME_FAILED"),
    ] {
        let mut m = accepted();
        m.on_rename(CharRenameResult {
            result: code,
            renamed: None,
        });
        assert_eq!(
            m.outbox,
            [Outgoing::Close, Outgoing::ForceRename(Text::Key(key))]
        );
        assert_eq!(m.enter_after, None);
    }
}

/// `0x4d9190` and `0x4d92d0`: a success applies the look (and a race change's race), clears the
/// paid-service flags and puts the character screen up; a refusal opens `OKAY` with its text.
#[test]
fn a_change_answer_applies_the_look_or_opens_its_refusal() {
    use benilla_protocol::messages::{CharAppearance, CharChangeResult};
    let mut m = accepted();
    let mut c = crate::glue::char_select::test_character(0x2A, "Oldname");
    c.race = 1;
    c.customize_flags = 0x0011_0001 | 0x8;
    m.roster = vec![c];
    let look = CharAppearance {
        guid: 0x2A,
        name: "Oldname".into(),
        gender: 1,
        skin: 2,
        face: 3,
        hair_style: 4,
        hair_color: 5,
        facial_hair: 6,
        race: 0,
    };
    m.on_change(
        CharChangeResult {
            result: 0,
            applied: Some(look.clone()),
        },
        false,
    );
    let c = &m.roster[0];
    assert_eq!(
        (
            c.gender,
            c.skin,
            c.face,
            c.hair_style,
            c.hair_color,
            c.facial_hair
        ),
        (1, 2, 3, 4, 5, 6)
    );
    assert_eq!(c.race, 1, "a customize keeps the race");
    assert_eq!(c.customize_flags, 0x8);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Updated(0x2A),
            Outgoing::Close,
            Outgoing::Screen("charselect")
        ]
    );
    m.outbox.clear();
    m.on_change(
        CharChangeResult {
            result: 0,
            applied: Some(CharAppearance { race: 10, ..look }),
        },
        true,
    );
    assert_eq!(m.roster[0].race, 10);

    for (code, faction, key) in [
        (0x31, false, "CHAR_CUSTOMIZE_FAILED"),
        (0x32, true, "CHAR_CREATE_NAME_IN_USE"),
        (0x3d, true, "CHAR_FACTION_CHANGE_STILL_IN_GUILD"),
        (0x45, true, "CHAR_FACTION_CHANGE_FORCE_LOGIN"),
        (0x31, true, "CHAR_FACTION_CHANGE_FAILED"),
    ] {
        let mut m = accepted();
        m.on_change(
            CharChangeResult {
                result: code,
                applied: None,
            },
            faction,
        );
        assert_eq!(m.outbox, [open("OKAY", Some(key))], "{code:#x}");
    }
}

/// `0x4da190`: the dialog closes; a refusal answers `FORCE_DECLINE_CHARACTER`, a success flags the
/// record declined and enters the world for the selected one.
#[test]
fn a_declension_answer_flags_the_record_or_asks_again() {
    use benilla_protocol::messages::DeclinedNamesResult;
    let mut m = accepted();
    m.roster = vec![crate::glue::char_select::test_character(0x2A, "Name")];
    m.on_declined(DeclinedNamesResult { result: 1, guid: 0 });
    assert_eq!(m.outbox, [Outgoing::Close, Outgoing::ForceDecline]);
    m.outbox.clear();
    m.on_declined(DeclinedNamesResult {
        result: 0,
        guid: 0x2A,
    });
    assert_eq!(m.outbox, [Outgoing::Close]);
    assert_eq!(m.roster[0].flags & 0x0200_0000, 0x0200_0000);
    assert_eq!(m.enter_after, Some(0x2A));
}

/// `SMSG_REALM_SPLIT` (`0x4d8200`) fires `SERVER_SPLIT_NOTICE` from its handler (`0x4d8258`) with
/// its two states as `%d` and the date, which `GlueParent.lua` stores for the character screen.
#[test]
fn a_realm_split_answer_fires_the_split_notice() {
    use bevy::ecs::system::RunSystemOnce;
    let mut w = World::new();
    let script = UiScript::new_glue().unwrap();
    script
        .run(
            "probe = CreateFrame('Frame') probe:RegisterEvent('SERVER_SPLIT_NOTICE')              probe:SetScript('OnEvent', function(self, event, a, b, c)              SPLIT = a .. ',' .. b .. ',' .. c end)",
        )
        .unwrap();
    w.insert_resource(accepted());
    w.insert_non_send_resource(script);
    let split = benilla_protocol::messages::RealmSplit {
        client_state: 0xFFFF_FFFF,
        split_state: 1,
        date: "01/01/01".into(),
    };
    w.run_system_once_with(
        on_realm_split,
        benilla_protocol::SessionEvent::RealmSplit(split),
    )
    .unwrap();
    assert!(w.resource::<GlueMgr>().outbox.is_empty());
    assert_eq!(
        w.non_send_resource::<UiScript>()
            .eval::<String>("return SPLIT")
            .unwrap(),
        "-1,1,01/01/01"
    );
}

// ── The stock screens over the native login, end to end ─────────────────────────────────────────

/// An app with the manager, the native login's glue asks and the stock glue VM on the login
/// screen. Returns it, the credentials channel and the abandon generation.
pub(super) fn stock_app() -> (
    App,
    crossbeam_channel::Receiver<LoginRequest>,
    Arc<AtomicU64>,
) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let abandon = Arc::new(AtomicU64::new(0));
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<GlueMgr>()
        .init_resource::<crate::glue::login::LoginIntent>()
        .insert_resource(benilla_session::realmlist::Realmlist::unpinned(
            benilla_session::realmlist::DEFAULT_REALMLIST,
        ))
        .insert_resource(LoginSubmit(tx))
        .insert_resource(LoginAbandon(abandon.clone()))
        .insert_resource(State::new(ClientState::Login))
        .init_resource::<NextState<ClientState>>()
        .add_message::<LoginStageMessage>()
        .add_message::<LoginQueuedMessage>()
        .add_message::<LoginFailedMessage>()
        .add_message::<CharListMessage>()
        .add_message::<WorldAuthMessage>()
        .add_message::<RosterFailedMessage>()
        .add_message::<RealmListMessage>()
        .add_message::<DisconnectedMessage>()
        .add_message::<benilla_session::net::CharActionResultMessage>()
        .add_message::<GlueLogin>()
        .init_resource::<crate::ui_host::script::server_alert::Launched>()
        .add_message::<AppExit>()
        .init_resource::<crate::ui_host::portrait::GluePreview>()
        .add_systems(
            Update,
            (
                // A verb a test ran with no `World` lent acts here, ahead of the idle.
                crate::frames::lua_api::calls::apply_recorded_calls,
                drive_glue_mgr,
                super::super::glue_scene::feed_stock_glue_preview,
                crate::glue::login::answer_glue,
            )
                .chain(),
        );
    let mut s = UiScript::new_glue().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.register_cvars(crate::runtime::cvars::registered_pairs());
    let _ = crate::ui_host::script::glue::load_glue(&mut s);
    seat_glue_vm(app.world_mut(), &mut s);
    crate::ui_host::script::glue::set_glue_screen(
        &mut s,
        crate::ui_host::script::glue::GlueScreen::Login,
    );
    let _ = s.take_errors();
    app.insert_non_send_resource(s);
    app.update();
    (app, rx, abandon)
}

pub(super) fn vm(app: &App) -> &UiScript {
    app.world().non_send_resource::<UiScript>()
}

/// The dialog the stock `GlueDialog` shows: its type and text, or `None` when hidden.
pub(super) fn dialog(app: &App) -> Option<(String, String)> {
    let (shown, which, text) = vm(app)
        .eval::<(bool, String, String)>(
            "return GlueDialog:IsShown() == 1, GlueDialog.which or '', GlueDialogText:GetText() or ''",
        )
        .unwrap();
    shown.then_some((which, text))
}

/// Type into the stock boxes and press Login, as `AccountLogin_Login` does.
/// The agreements accepted as `TOSAccept` does, which then shows the next or starts the Scan.dll
/// check (`AccountLogin_ShowUserAgreements`); the next frame's idle tick fires `SCANDLL_ERROR`,
/// whose handler continues anyway and shows the login fields.
fn accept_agreements(app: &mut App) {
    vm(app)
        .run("AcceptEULA() AcceptTOS() AccountLogin_ShowUserAgreements()")
        .unwrap();
    app.update();
    app.update();
}

pub(super) fn type_and_login(app: &mut App) {
    vm(app)
        .run(
            "AccountLoginAccountEdit:SetText('probe') AccountLoginPasswordEdit:SetText('secret') \
             AccountLogin_Login()",
        )
        .unwrap();
    app.update();
}

/// `DisconnectFromServer` zeroes the screen state with the operation in flight, so the roster reply
/// of a query the character screen's Exit left behind cannot complete it on the login screen and
/// raise the realm list.
#[test]
fn disconnecting_from_the_server_ends_the_query_in_flight() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _abandon) = stock_app();
    {
        let mut mgr = app.world_mut().resource_mut::<GlueMgr>();
        mgr.connected = true;
        mgr.get_character_list();
    }
    vm(&app).run("DisconnectFromServer()").unwrap();
    app.update();
    let mgr = app.world().resource::<GlueMgr>();
    assert_eq!(mgr.state, ScreenState::Idle);
    assert!(!mgr.connected && mgr.op.kind != OpKind::CharList);

    // With no world connection the verb only cancels the logon: the state stands.
    app.world_mut().resource_mut::<GlueMgr>().state = ScreenState::RealmList;
    vm(&app).run("DisconnectFromServer()").unwrap();
    app.update();
    assert_eq!(
        app.world().resource::<GlueMgr>().state,
        ScreenState::RealmList
    );
}

/// The select verbs' cells are C globals in the reference, so a glue rebuild finds them as they
/// were: the manager seeds a new VM with the last one's, and keeps the VM's as it moves them.
#[test]
fn the_select_cells_outlive_the_glue_vm() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _abandon) = stock_app();
    let cells = GlueSelectCells {
        selected: 2,
        facing: 0.5,
        built: true,
    };
    {
        let mut mgr = app.world_mut().resource_mut::<GlueMgr>();
        mgr.select_cells = cells;
        mgr.vm = None;
    }
    app.update();
    assert_eq!(vm(&app).glue_select_cells(), cells);
    vm(&app).run("SetCharacterSelectFacing(90)").unwrap();
    app.update();
    let moved = app.world().resource::<GlueMgr>().select_cells;
    assert!(
        (moved.facing - 90f32.to_radians()).abs() < 1e-5,
        "{moved:?}"
    );
}

/// The first login skips every stock agreement page without changing its saved CVars, then Login
/// reaches the native login with the typed credentials under the `CANCEL` dialog.
#[test]
fn the_stock_login_reaches_the_native_login_and_shows_its_status() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, rx, _) = stock_app();

    // A first launch shows the login fields while the reference's agreement CVars remain unset.
    assert_eq!(
        vm(&app)
            .eval::<(bool, bool, String, String, String, String)>(
                "return TOSFrame:IsShown() == 1, AccountLoginUI:IsShown() == 1, \
                 GetCVar('readTOS'), GetCVar('readEULA'), GetCVar('readScanning'), GetCVar('readContest')"
            )
            .unwrap(),
        (false, true, "0".into(), "0".into(), "0".into(), "0".into()),
        "the login screen bypasses the agreements without recording acceptance"
    );
    type_and_login(&mut app);
    let req = rx.try_recv().expect("the native login gets the attempt");
    assert_eq!((req.user.as_str(), req.pass.as_str()), ("probe", "secret"));
    let (which, _) = dialog(&app).expect("the status dialog is up");
    assert_eq!(which, "CANCEL");
    assert_eq!(app.world().resource::<GlueMgr>().state, ScreenState::Logon);

    app.world_mut().write_message(LoginStageMessage {
        stage: LoginStage::Connecting,
    });
    app.update();
    let connecting = vm(&app).global_text("LOGIN_STATE_CONNECTING");
    assert_eq!(dialog(&app), Some(("CANCEL".into(), connecting)));

    app.world_mut()
        .write_message(failed(Some(LoginRefusal::Logon(0x04)), false));
    app.update();
    // The stock text is HTML, so the refusal opens `OKAY_HTML` and the markup goes to `GlueDialogHTML`.
    let unknown = vm(&app).global_text("LOGIN_UNKNOWN_ACCOUNT");
    assert!(unknown.to_ascii_uppercase().contains("<HTML>"));
    let (which, _) = dialog(&app).expect("the refusal dialog is up");
    assert_eq!(which, "OKAY_HTML");
    assert_eq!(
        vm(&app)
            .eval::<(bool, bool)>(
                "return GlueDialogHTML:IsShown() == 1, GlueDialogText:IsShown() == 1"
            )
            .unwrap(),
        (true, false),
        "the HTML type shows the HTML region instead of the plain text"
    );
    assert_eq!(app.world().resource::<GlueMgr>().state, ScreenState::Idle);
}

/// The status dialog's Cancel is `StatusDialogClick`, which abandons the native attempt.
#[test]
fn the_status_dialogs_cancel_abandons_the_attempt() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, rx, abandon) = stock_app();
    accept_agreements(&mut app);
    type_and_login(&mut app);
    assert!(rx.try_recv().is_ok());
    vm(&app).run("GlueDialogButton1:Click()").unwrap();
    app.update();
    assert_eq!(
        abandon.load(Ordering::SeqCst),
        1,
        "Cancel bumps the abandon generation"
    );
    assert_eq!(app.world().resource::<GlueMgr>().state, ScreenState::Idle);
    assert_eq!(dialog(&app), None);
}

/// The login screen is built from the stock GlueXML with no address readout or server editor.
#[test]
fn the_login_screen_has_no_realmlist_control() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (app, _rx, _) = stock_app();
    assert_eq!(
        vm(&app)
            .eval::<(bool, bool, bool)>(
                "return BenillaRealmlistButton == nil, BenillaRealmlistText == nil, \
                 GlueDialogTypes.BENILLA_REALMLIST == nil"
            )
            .unwrap(),
        (true, true, true)
    );
    assert!(vm(&app).errors().is_empty(), "{:?}", vm(&app).errors());
}

// ── The stock screens over the IO thread and a fake realmd ──────────────────────────────────────

use crate::net::io::fake::{self, FakeRealm};

/// The IO thread's events, pumped into the app's messages as `net::session` does.
#[derive(Resource)]
struct IoEvents(crossbeam_channel::Receiver<benilla_protocol::SessionEvent>);

/// World dials the IO thread began (`LoginStage::Handshaking`).
#[derive(Resource, Default)]
struct WorldDials(usize);

fn pump(
    events: Res<IoEvents>,
    mut dials: ResMut<WorldDials>,
    mut stages: MessageWriter<LoginStageMessage>,
    mut lists: MessageWriter<RealmListMessage>,
    mut failures: MessageWriter<LoginFailedMessage>,
    mut rosters: MessageWriter<CharListMessage>,
    mut auths: MessageWriter<WorldAuthMessage>,
    mut failed_rosters: MessageWriter<RosterFailedMessage>,
    mut queued: MessageWriter<LoginQueuedMessage>,
) {
    use benilla_protocol::SessionEvent as E;
    for ev in events.0.try_iter() {
        match ev {
            E::LoginStage { stage } => {
                if stage == LoginStage::Handshaking {
                    dials.0 += 1;
                }
                stages.write(LoginStageMessage { stage });
            }
            E::RealmList { realms, failed } => {
                lists.write(RealmListMessage { realms, failed });
            }
            E::LoginFailed {
                refusal,
                reason,
                terminal,
                dial: _,
            } => {
                failures.write(LoginFailedMessage {
                    refusal,
                    reason,
                    terminal,
                });
            }
            E::CharacterList {
                characters,
                realm,
                cause,
                epoch,
                generation: _,
            } => {
                rosters.write(CharListMessage {
                    characters,
                    realm,
                    cause,
                    epoch,
                });
            }
            E::WorldAuthenticated {
                realm,
                epoch,
                generation,
                ..
            } => {
                auths.write(WorldAuthMessage {
                    realm,
                    epoch,
                    generation,
                });
            }
            E::RosterFailed { epoch } => {
                failed_rosters.write(RosterFailedMessage { epoch });
            }
            E::LoginQueued { position, realm } => {
                queued.write(LoginQueuedMessage { position, realm });
            }
            _ => {}
        }
    }
}

/// The stock login screen, agreements accepted, over the IO thread's cycle and a fake realmd
/// listing `realms`; `realm_name` is the persisted `realmName`.
pub(super) fn live_app(
    realms: impl FnOnce(&str) -> Vec<FakeRealm>,
    realm_name: &str,
) -> (App, fake::Realmd) {
    let (app, realmd, _) = live_app_with(realms, realm_name, &[]);
    (app, realmd)
}

/// [`live_app`] over a world server whose account holds `roster`; also returns the world server.
fn live_app_with(
    realms: impl FnOnce(&str) -> Vec<FakeRealm>,
    realm_name: &str,
    roster: &[benilla_protocol::Character],
) -> (App, fake::Realmd, fake::World) {
    let (realmd, world) = fake::servers(realms);
    world.set_roster(roster);
    // The race and class rows the roster's names come from, off the player's own chain.
    let data = benilla_formats::wow_data().expect("callers skip without an install");
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let cycles = fake::spawn_cycles_asking();
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<GlueMgr>()
        .init_resource::<crate::glue::login::LoginIntent>()
        .insert_resource(benilla_session::realmlist::Realmlist::unpinned(
            &realmd.addr,
        ))
        .insert_resource(LoginSubmit(cycles.login.clone()))
        .insert_resource(LoginAbandon(cycles.abandon.clone()))
        .insert_resource(benilla_session::net::RealmChoice(cycles.realm.clone()))
        .insert_resource(benilla_session::net::CharPick(cycles.pick.clone()))
        .insert_resource(benilla_session::realm_select::Realms::us_client())
        .insert_resource(crate::units::entities::CharCreate(
            benilla_formats::CharCreateCatalog::load(&mut chain).expect("ChrRaces"),
        ))
        .insert_resource(crate::units::entities::Creatures::from_catalog(
            benilla_formats::load_creature_catalog(&mut chain).expect("creatures"),
        ))
        .insert_resource(crate::runtime::chr_classes::ChrClassTable(
            benilla_formats::load_chr_classes(&mut chain).expect("ChrClasses"),
        ))
        .insert_resource(crate::game_world::area::AreaTableRes(
            benilla_formats::AreaTableCatalog::from_rows(vec![
                (141, area_row("Teldrassil")),
                (12, area_row("Elwynn Forest")),
            ]),
        ))
        .insert_resource(IoEvents(cycles.events.clone()))
        .init_resource::<WorldDials>()
        .insert_resource(State::new(ClientState::Login))
        .init_resource::<NextState<ClientState>>()
        .add_message::<LoginStageMessage>()
        .add_message::<LoginQueuedMessage>()
        .add_message::<LoginFailedMessage>()
        .add_message::<CharListMessage>()
        .add_message::<WorldAuthMessage>()
        .add_message::<RosterFailedMessage>()
        .add_message::<RealmListMessage>()
        .add_message::<DisconnectedMessage>()
        .add_message::<benilla_session::net::CharActionResultMessage>()
        .add_message::<GlueLogin>()
        .init_resource::<crate::ui_host::script::server_alert::Launched>()
        .add_message::<AppExit>()
        .init_resource::<crate::ui_host::portrait::GluePreview>()
        .add_systems(
            Update,
            (
                pump,
                crate::frames::lua_api::calls::apply_recorded_calls,
                drive_glue_mgr,
                super::super::glue_scene::feed_stock_glue_preview,
                crate::glue::login::answer_glue,
            )
                .chain(),
        );
    let mut s = UiScript::new_glue().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.register_cvars(crate::runtime::cvars::registered_pairs());
    s.set_cvar_host(benilla_session::realm_select::CVAR_REALM_NAME, realm_name);
    let _ = crate::ui_host::script::glue::load_glue(&mut s);
    crate::ui_host::script::glue::set_glue_screen(
        &mut s,
        crate::ui_host::script::glue::GlueScreen::Login,
    );
    s.run("AcceptEULA() AcceptTOS() AccountLogin_ShowUserAgreements()")
        .unwrap();
    let _ = s.take_errors();
    app.insert_non_send_resource(s);
    app.update();
    // The cycles' ends stay alive with the app's resources.
    std::mem::forget(cycles);
    (app, realmd, world)
}

/// An `AreaTable` row named `name`, the columns the roster does not read at their defaults.
fn area_row(name: &str) -> benilla_formats::AreaTableRow {
    benilla_formats::AreaTableRow {
        map_id: 0,
        zone_id: 0,
        explore_flag: 0,
        flags: 0,
        faction_group_mask: 0,
        exploration_level: -1,
        name: name.into(),
        ambient_multiplier: 0.0,
    }
}

/// Run frames, the VM's own tick between them, until `done` holds.
pub(super) fn until(app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let deadline = std::time::Instant::now() + fake::WAIT;
    while !done(app) {
        if std::time::Instant::now() >= deadline {
            let m = app.world().resource::<GlueMgr>();
            panic!(
                "timed out waiting for {what}: state {:?}, op {:?}, holder {}, screen {:?}, \
                 dialog {:?}, errors {:?}",
                m.state,
                m.op,
                m.holder.len(),
                m.screen,
                dialog(app),
                vm(app).errors()
            );
        }
        app.update();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Type the fake realmd's account into the stock boxes and press Login.
fn log_in(app: &mut App) {
    vm(app)
        .run(&format!(
            "AccountLoginAccountEdit:SetText('{}') AccountLoginPasswordEdit:SetText('{}') \
             AccountLogin_Login()",
            fake::USER,
            fake::PASS
        ))
        .unwrap();
    app.update();
}

pub(super) fn shown(app: &App, frame: &str) -> bool {
    vm(app)
        .eval::<bool>(&format!("return {frame}:IsShown() == 1"))
        .unwrap()
}

fn screen_up(app: &App) -> bool {
    let m = app.world().resource::<GlueMgr>();
    m.state == ScreenState::Idle && m.connected
}

/// A launch whose `realmName` names no realm, for an account the session has seen no roster of
/// and with no realm chosen: the connect fails `REALM_LIST_REALM_NOT_FOUND`, its `OKAY` comes
/// down, and `GET_PREFERRED_REALM_INFO` puts the realm wizard up (#834). Its location buttons are
/// the Region's categories holding a realm; Suggest with PvP asks `SetPreferredInfo`, whose
/// `SUGGEST_REALM` the character screen answers with `ChangeRealm` (`CharacterSelect.lua:273`).
#[test]
fn a_fresh_account_is_asked_for_a_realm_and_suggested_one() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, realmd) = live_app(
        |world| {
            let mut pvp = FakeRealm::new("Bravo", world);
            pvp.realm_type = 1;
            let mut oz = FakeRealm::new("Oz", world);
            oz.category = 5;
            vec![FakeRealm::new("Alpha", world), pvp, oz]
        },
        "",
    );
    log_in(&mut app);
    until(&mut app, "the realm wizard", |app| {
        shown(app, "RealmWizard")
    });
    assert_eq!(dialog(&app), None, "the not-found OKAY is taken back down");
    assert_eq!(app.world().resource::<GlueMgr>().state, ScreenState::Idle);
    assert_eq!(
        vm(&app)
            .eval::<(String, String, bool)>(
                "return RealmWizardLocationButton1Text:GetText(), \
                 RealmWizardLocationButton2Text:GetText(), \
                 RealmWizardLocationButton3:IsShown() == 1"
            )
            .unwrap(),
        ("United States".into(), "Oceanic".into(), false),
        "one location per category holding a realm"
    );

    vm(&app)
        .run(
            "RealmWizardLocationButton1:Click() RealmWizardGameTypeButton2:Click() \
             RealmWizardSuggest:Click()",
        )
        .unwrap();
    until(&mut app, "the character screen", screen_up);
    assert_eq!(
        vm(&app)
            .cvar(benilla_session::realm_select::CVAR_REALM_NAME)
            .as_deref(),
        Some("Bravo"),
        "ChangeRealm sets realmName"
    );
    assert_eq!(
        realmd.logons(),
        1,
        "the realm was dialled on the logon's link"
    );
}

/// A launch whose `realmName` names no realm, once a realm has been chosen this session, raises
/// the realm list over the login screen, its tabs the two categories. Cancel there closes the
/// realmd link and the next login is taken (#833); the close button leaves the link up, and the
/// next login is taken too; a row and Okay then reach the character screen.
#[test]
fn closing_the_realm_list_lets_the_next_login_through() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, realmd) = live_app(
        |world| {
            let mut oz = FakeRealm::new("Oz", world);
            oz.category = 5;
            vec![FakeRealm::new("Alpha", world), oz]
        },
        "Gone",
    );
    app.world_mut().resource_mut::<GlueMgr>().realm_cells.chosen = Some(0);
    // The fresh VM takes the cells on the next frame.
    app.world_mut().resource_mut::<GlueMgr>().vm = None;
    app.update();

    log_in(&mut app);
    until(&mut app, "the realm list", |app| shown(app, "RealmList"));
    assert!(
        shown(&app, "AccountLogin"),
        "the list stands over the login screen"
    );
    assert_eq!(dialog(&app), None);
    assert_eq!(
        vm(&app)
            .eval::<(String, String, bool)>(
                "return RealmListTab1:GetText(), RealmListTab2:GetText(), \
                 RealmListTab2:IsShown() == 1"
            )
            .unwrap(),
        ("United States".into(), "Oceanic".into(), true)
    );

    vm(&app).run("RealmListCancelButton:Click()").unwrap();
    until(&mut app, "the realmd link to close", |_| realmd.open() == 0);
    assert!(!shown(&app, "RealmList") && shown(&app, "AccountLogin"));
    log_in(&mut app);
    until(&mut app, "the list after the second login", |app| {
        shown(app, "RealmList")
    });
    assert_eq!(realmd.logons(), 2);

    vm(&app).run("RealmListCloseButton:Click()").unwrap();
    app.update();
    assert_eq!(realmd.open(), 1, "the close button leaves the link up");
    log_in(&mut app);
    until(&mut app, "the list after the third login", |app| {
        shown(app, "RealmList")
    });
    assert_eq!(realmd.logons(), 3);

    vm(&app)
        .run("RealmListRealmButton1:Click() RealmListOkButton:Click()")
        .unwrap();
    until(&mut app, "the character screen", screen_up);
    assert_eq!(
        vm(&app)
            .cvar(benilla_session::realm_select::CVAR_REALM_NAME)
            .as_deref(),
        Some("Alpha")
    );
}

/// The stock list shows a locked realm as "Locked", and a realm flagged `0x04` with its version
/// after the name.
#[test]
fn the_stock_list_shows_a_locked_realm_and_a_realms_version() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _realmd) = live_app(
        |world| {
            let mut alpha = FakeRealm::new("Alpha", world);
            alpha.lock = 1;
            let mut beta = FakeRealm::new("Beta", world);
            beta.flags = 0x04;
            beta.build = ([3, 3, 5], 12340);
            vec![alpha, beta]
        },
        "Gone",
    );
    app.world_mut().resource_mut::<GlueMgr>().realm_cells.chosen = Some(0);
    // The fresh VM takes the cells on the next frame.
    app.world_mut().resource_mut::<GlueMgr>().vm = None;
    app.update();

    log_in(&mut app);
    until(&mut app, "the realm list", |app| shown(app, "RealmList"));
    assert_eq!(
        vm(&app)
            .eval::<(String, String, String, bool)>(
                "return RealmListRealmButton1:GetText(), RealmListRealmButton1Load:GetText(), \
                 RealmListRealmButton2:GetText(), \
                 RealmListRealmButton2Load:GetText() == REALM_LOCKED"
            )
            .unwrap(),
        (
            "Alpha".into(),
            "Locked".into(),
            "Beta (3.3.5)".into(),
            false
        )
    );
    assert_eq!(vm(&app).errors(), Vec::<String>::new());
}

/// A server that lists no realm: the connect fails `REALM_LIST_REALM_NOT_FOUND`, the failure arm
/// finds the holder empty and asks for the list, and the empty reply's rebuild puts the wizard up;
/// nothing dials a fallback.
#[test]
fn an_empty_realm_list_asks_again_and_shows_it() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, realmd) = live_app(|_| Vec::new(), "");
    log_in(&mut app);
    until(&mut app, "the realm wizard", |app| {
        shown(app, "RealmWizard")
    });
    assert_eq!(realmd.lists(), 2, "the logon's list and the arm's query");
    assert_eq!(
        app.world().resource::<WorldDials>().0,
        0,
        "no fallback dial"
    );
}

// ── The character screen's roster over the IO thread and a fake world server ────────────────────

/// Three characters: a living night elf druid in Teldrassil, a ghost human warrior in Elwynn, and
/// a gnome mage in a zone `AreaTable` has no row for.
pub(super) fn roster3() -> Vec<benilla_protocol::Character> {
    let mut alpha = crate::glue::char_select::test_character(0x11, "Alpha");
    (
        alpha.race,
        alpha.class,
        alpha.gender,
        alpha.level,
        alpha.zone,
    ) = (4, 11, 1, 12, 141);
    let mut bravo = crate::glue::char_select::test_character(0x12, "Bravo");
    (bravo.race, bravo.class, bravo.level, bravo.zone) = (1, 1, 60, 12);
    bravo.flags = benilla_protocol::CHARACTER_FLAG_GHOST;
    let mut charlie = crate::glue::char_select::test_character(0x13, "Charlie");
    (charlie.race, charlie.class, charlie.level, charlie.zone) = (7, 8, 3, 9999);
    vec![alpha, bravo, charlie]
}

/// The stock login for `roster`, `lastCharacterIndex` as given, a realm chosen or not, with the
/// events the roster fires logged into the VM's `EVENTS`.
///
/// `GetNumAddOns` is the add-on list's verb, which this screen's `OnShow` reaches first
/// (`UpdateAddonButton`, `AddonList.lua:4`) and which the glue VM does not have yet; the test
/// defines it empty, or the show raises there and never asks for the list.
pub(super) fn char_select_app(
    roster: &[benilla_protocol::Character],
    last: &str,
    chosen: bool,
) -> (App, fake::Realmd, fake::World) {
    char_select_app_on(
        |world| vec![FakeRealm::new("Alpha", world)],
        &[roster],
        last,
        chosen,
    )
}

/// [`char_select_app`] over `realms`, the account holding `rosters[n]` on the world session
/// that begins `n`th (the last repeats).
fn char_select_app_on(
    realms: impl FnOnce(&str) -> Vec<FakeRealm>,
    rosters: &[&[benilla_protocol::Character]],
    last: &str,
    chosen: bool,
) -> (App, fake::Realmd, fake::World) {
    let (mut app, realmd, world) = live_app_with(realms, "Alpha", rosters[0]);
    world.set_rosters(rosters);
    if chosen {
        app.world_mut().resource_mut::<GlueMgr>().realm_cells.chosen = Some(0);
        // The fresh VM takes the cells on the next frame.
        app.world_mut().resource_mut::<GlueMgr>().vm = None;
    }
    {
        let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
        script.set_cvar_engine("lastCharacterIndex", last);
        script
            .run(
                "function GetNumAddOns() return 0 end \
                 EVENTS = {} \
                 local f = CreateFrame('Frame', 'RosterListener') \
                 f:SetScript('OnEvent', function() \
                   table.insert(EVENTS, event .. ' ' .. tostring(arg1)) end) \
                 f:RegisterEvent('CHARACTER_LIST_UPDATE') \
                 f:RegisterEvent('UPDATE_SELECTED_CHARACTER')",
            )
            .unwrap();
    }
    app.update();
    log_in(&mut app);
    (app, realmd, world)
}

/// How many times the listener saw `event`.
pub(super) fn seen(app: &App, event: &str) -> usize {
    vm(app)
        .eval::<usize>(&format!(
            "local n = 0 for _, e in ipairs(EVENTS) do \
               if string.find(e, '^{event}') then n = n + 1 end end return n"
        ))
        .unwrap()
}

/// The stock login reaches the character screen, which asks for its list as it shows: the
/// roster is the reply the IO thread enumerated on its own (one `CMSG_CHAR_ENUM` in all), the
/// rows read it through `GetCharacterInfo`, `lastCharacterIndex` is the selection (0-based, so
/// "1" is the second row), and the flow raises no Lua error. A second `GetCharacterListUpdate`
/// clears the list at the call, shows the retrieving dialog and asks the server again with a
/// `CMSG_CHAR_ENUM` that is the six bytes the client sends: size 4, opcode 0x37 in four.
#[test]
fn the_stock_login_loads_the_roster_into_character_select() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _realmd, world) = char_select_app(&roster3(), "1", false);
    until(&mut app, "the roster", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    assert!(shown(&app, "CharacterSelect"));
    assert_eq!(dialog(&app), None, "the retrieving dialog is closed");
    assert_eq!(vm(&app).errors(), Vec::<String>::new());
    assert_eq!(
        world.enumerations(),
        1,
        "the first ask takes the held reply"
    );

    let text = |app: &App, name: &str| {
        vm(app)
            .eval::<String>(&format!("return {name}:GetText() or ''"))
            .unwrap()
    };
    let row = |app: &App, i: usize| {
        (
            text(app, &format!("CharSelectCharacterButton{i}ButtonTextName")),
            text(app, &format!("CharSelectCharacterButton{i}ButtonTextInfo")),
            text(
                app,
                &format!("CharSelectCharacterButton{i}ButtonTextLocation"),
            ),
        )
    };
    let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(row(&app, 1), s("Alpha", "Level 12 Druid", "Teldrassil"));
    assert_eq!(
        row(&app, 2),
        s("Bravo", "Level 60 Warrior (Ghost)", "Elwynn Forest")
    );
    assert_eq!(row(&app, 3), s("Charlie", "Level 3 Mage", ""));
    assert!(!shown(&app, "CharSelectCharacterButton4"));
    assert_eq!(text(&app, "CharSelectCharacterName"), "Bravo");
    assert_eq!(
        vm(&app)
            .eval::<(i64, f64, String)>(
                "return CharacterSelect.selectedIndex, GetNumCharacters(), \
                 CharacterSelect.currentModel"
            )
            .unwrap(),
        (2, 3.0, "Human".to_string()),
        "lastCharacterIndex 1 selects the second row, and its race file string is the background"
    );
    assert_eq!(vm(&app).glue_selected_guid(), Some(0x12));
    assert_eq!(
        vm(&app).glue_select_background().as_deref(),
        Some("Interface\\Glues\\Models\\UI_Human\\UI_Human.m2"),
        "SetBackgroundModel reached SetCharSelectBackground for the selected race"
    );

    // Asked again: the list clears at the call, the dialog shows, the reply reloads it.
    vm(&app).run("GetCharacterListUpdate()").unwrap();
    assert_eq!(
        vm(&app).eval::<f64>("return GetNumCharacters()").unwrap(),
        0.0
    );
    let before = seen(&app, "CHARACTER_LIST_UPDATE");
    app.update();
    assert_eq!(
        dialog(&app),
        Some(("CANCEL".into(), "Retrieving character list".into()))
    );
    until(&mut app, "the second roster", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") > before
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    assert_eq!(dialog(&app), None);
    assert_eq!(vm(&app).errors(), Vec::<String>::new());
    assert_eq!(
        text(&app, "CharSelectCharacterButton3ButtonTextName"),
        "Charlie"
    );
    assert_eq!(world.enumerations(), 2);
    let enums: Vec<Vec<u8>> = world
        .packets
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p[2..4] == [0x37, 0x00])
        .cloned()
        .collect();
    assert_eq!(enums, vec![vec![0x00, 0x04, 0x37, 0x00, 0x00, 0x00]; 2]);
}

/// An empty roster: the teardown at the connect and the load both select -1, which fires
/// `UPDATE_SELECTED_CHARACTER` with 1, and each `CHARACTER_LIST_UPDATE` the screen takes ends in
/// its `SelectCharacter(0)`, which fires it again (`0x4e45fa`). With no realm chosen this session
/// the load asks for the realm list and fires no `CHARACTER_LIST_UPDATE`, and the list's rebuild
/// puts the realm wizard up (an account with no characters); with a realm chosen it fires the
/// update and the screen stays, with no rows.
#[test]
fn an_empty_roster_asks_for_the_realm_list_only_with_no_realm_chosen() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, realmd, _) = char_select_app(&[], "0", false);
    until(&mut app, "the realm wizard", |app| {
        shown(app, "RealmWizard")
    });
    assert_eq!(
        seen(&app, "CHARACTER_LIST_UPDATE"),
        1,
        "the teardown's, and not the load's"
    );
    assert_eq!(seen(&app, "UPDATE_SELECTED_CHARACTER"), 3);
    assert_eq!(realmd.lists(), 2, "the logon's list and the load's query");
    assert_eq!(vm(&app).errors(), Vec::<String>::new());

    let (mut app, realmd, _) = char_select_app(&[], "0", true);
    until(&mut app, "the roster load", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    for _ in 0..20 {
        app.update();
    }
    assert!(shown(&app, "CharacterSelect") && !shown(&app, "RealmWizard"));
    assert!(!shown(&app, "RealmList"));
    assert_eq!(seen(&app, "CHARACTER_LIST_UPDATE"), 2);
    assert_eq!(seen(&app, "UPDATE_SELECTED_CHARACTER"), 4);
    assert_eq!(realmd.lists(), 1, "no realm list was asked for");
    assert_eq!(
        vm(&app)
            .eval::<(f64, i64, bool)>(
                "return GetNumCharacters(), CharacterSelect.selectedIndex, \
                 CharSelectCharacterButton1:IsShown() == 1"
            )
            .unwrap(),
        (0.0, 1, false),
        "the last UPDATE_SELECTED_CHARACTER's 1 is the screen's index"
    );
    assert_eq!(vm(&app).errors(), Vec::<String>::new());
}

// ── The stock screens' scenes through the glue booth ────────────────────────────────────────────

fn preview(app: &App) -> &crate::ui_host::portrait::GluePreview {
    app.world()
        .resource::<crate::ui_host::portrait::GluePreview>()
}

/// The stock login's `AccountLogin` pane drives the glue booth: `UI_MainMenu_Northrend` (any
/// account off a streaming trial) under the pane's own fog, `AccountLogin.xml`'s `<FogColor>` and
/// `fogFar`, with nobody standing in it.
#[test]
fn the_stock_login_stands_the_main_menu_in_the_glue_booth() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (app, _rx, _abandon) = stock_app();
    let p = preview(&app);
    assert_eq!(
        p.scene,
        Some(crate::ui_host::portrait::GlueScene::MainMenuNorthrend)
    );
    assert!(p.look.is_none());
    let fog = p.fog.expect("the main menu fogs");
    assert_eq!((fog.near, fog.far), (0.0, 1200.0));
    for (got, want) in fog.rgb.iter().zip([0.25, 0.06, 0.015]) {
        assert!((got - want).abs() < 1.0 / 255.0, "{:?}", fog.rgb);
    }
}

/// The selected character stands in the select scene: the roster load's selection, then a
/// row's `CharacterSelect_SelectCharacter`, which sets its race's stage under the race's fog
/// (`SetLighting`); the yaw is the facing cell `SetCharacterSelectFacing` writes, and the next select squares it.
#[test]
fn the_stock_select_stands_the_selected_character_at_the_cells_facing() {
    use crate::ui_host::portrait::{GlueLook, GlueScene, SelectLook};
    let _ = benilla_formats::wow_data_or_skip!();
    let mut roster = roster3();
    let mut dwarf = crate::glue::char_select::test_character(0x14, "Delta");
    (dwarf.race, dwarf.zone) = (3, 12);
    roster.push(dwarf);
    let (mut app, _realmd, _world) = char_select_app(&roster, "1", false);
    until(&mut app, "the roster", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    app.update();
    let p = preview(&app);
    assert!(
        p.look == Some(GlueLook::Select(SelectLook::from(&roster[1]))),
        "lastCharacterIndex 1 stands Bravo"
    );
    assert_eq!(p.scene, Some(GlueScene::Human));
    assert_eq!(p.fog.map(|f| f.far), Some(222.0));
    assert_eq!(p.yaw, 0.0);

    vm(&app).run("CharacterSelect_SelectCharacter(1)").unwrap();
    app.update();
    let p = preview(&app);
    assert!(p.look == Some(GlueLook::Select(SelectLook::from(&roster[0]))));
    assert_eq!(p.scene, Some(GlueScene::NightElf));
    assert_eq!(p.fog.map(|f| f.far), Some(611.0));

    vm(&app).run("SetCharacterSelectFacing(90)").unwrap();
    app.update();
    let yaw = preview(&app).yaw;
    assert!((yaw - std::f32::consts::FRAC_PI_2).abs() < 1e-4, "{yaw}");
    vm(&app).run("CharacterSelect_SelectCharacter(3)").unwrap();
    app.update();
    let p = preview(&app);
    assert_eq!(p.yaw, 0.0, "every select zeroes the facing");
    assert_eq!(
        p.scene,
        Some(GlueScene::Dwarf),
        "a gnome stands in Dwarf's stage"
    );
    // The dwarf after the gnome: the stage the scene already holds is kept, so the scene runs on.
    let gnome_stage = p.stage;
    vm(&app).run("CharacterSelect_SelectCharacter(4)").unwrap();
    app.update();
    let p = preview(&app);
    assert_eq!(p.scene, Some(GlueScene::Dwarf));
    assert_eq!(p.stage, gnome_stage);
    // The pane is GlueParent's, the whole 4:3 screen.
    assert_eq!(p.pane, Some([0.0, 1.0, 0.0, 1.0]));
    assert_eq!(vm(&app).errors(), Vec::<String>::new());
}

/// An account with no characters selects index 0, whose stage is race 2's (`0x4e3620`): `UI_Orc`
/// under Orc's fog. A roster that empties goes back to it.
#[test]
fn the_stock_select_stands_the_empty_roster_in_orcs_stage() {
    use crate::ui_host::portrait::GlueScene;
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _realmd, _world) = char_select_app(&[], "0", true);
    until(&mut app, "the roster load", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    app.update();
    let p = preview(&app);
    assert_eq!(p.scene, Some(GlueScene::Orc));
    assert!(p.look.is_none());
    let fog = p.fog.expect("the empty roster's scene is fogged");
    assert_eq!((fog.near, fog.far), (0.0, 270.0));

    let mut tauren = crate::glue::char_select::test_character(0x41, "Moo");
    (tauren.race, tauren.zone) = (6, 12);
    let (mut app, _realmd, world) = char_select_app(&[tauren], "0", true);
    until(&mut app, "the roster load", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    app.update();
    let p = preview(&app);
    assert_eq!(p.scene, Some(GlueScene::Tauren));
    assert_eq!(p.fog.map(|f| f.far), Some(153.0));
    assert!(p.look.is_some());

    world.set_roster(&[]);
    let before = seen(&app, "CHARACTER_LIST_UPDATE");
    vm(&app).run("GetCharacterListUpdate()").unwrap();
    until(&mut app, "the empty roster", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") > before
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    app.update();
    let p = preview(&app);
    assert_eq!(p.scene, Some(GlueScene::Orc));
    assert_eq!(p.fog.map(|f| f.far), Some(270.0));
    assert!(p.look.is_none(), "the records are freed and detached");
    assert_eq!(vm(&app).errors(), Vec::<String>::new());
}

/// The roster's race and class names are the DBC rows' `Name_Lang`, the file string the race row's,
/// and a race or class with no row reads empty; with no catalogs loaded every row is missing.
#[test]
fn the_roster_names_come_from_the_dbc_rows() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let create = benilla_formats::CharCreateCatalog::load(&mut chain).expect("ChrRaces");
    let classes = benilla_formats::load_chr_classes(&mut chain).expect("ChrClasses");
    let creatures = crate::units::entities::Creatures::from_catalog(
        benilla_formats::load_creature_catalog(&mut chain).expect("creatures"),
    );
    let names = RosterNames {
        areas: None,
        create: Some(&create),
        classes: Some(&classes),
        creatures: Some(&creatures),
    };
    let mut c = crate::glue::char_select::test_character(1, "Alpha");
    (c.race, c.class, c.gender) = (5, 9, 1);
    let g = glue_character(&c, &names);
    assert_eq!(
        (
            g.race.as_str(),
            g.class.as_str(),
            g.file_string.as_str(),
            g.model
        ),
        ("Undead", "Warlock", "Scourge", true)
    );
    (c.race, c.class) = (99, 10);
    let g = glue_character(&c, &names);
    assert_eq!(
        (
            g.race.as_str(),
            g.class.as_str(),
            g.file_string.as_str(),
            g.model
        ),
        ("", "", "", false)
    );
    // The race row's display for the gender byte, nothing for any other: a model only for 0 and 1;
    // and none without the model rows behind the display.
    (c.race, c.gender) = (1, 2);
    assert!(!glue_character(&c, &names).model);
    c.gender = 0;
    assert!(glue_character(&c, &names).model);
    let no_models = RosterNames {
        creatures: None,
        ..RosterNames {
            areas: None,
            create: Some(&create),
            classes: Some(&classes),
            creatures: None,
        }
    };
    assert!(!glue_character(&c, &no_models).model);
    let none = RosterNames {
        areas: None,
        create: None,
        classes: None,
        creatures: None,
    };
    c.race = 1;
    let g = glue_character(&c, &none);
    assert_eq!(
        (g.race.as_str(), g.file_string.as_str(), g.model),
        ("", "", false)
    );
}

/// The sequence `GlueDialog`'s SUGGEST_REALM and REALM_IS_FULL `OnAccept` run: the character
/// screen is put up, which asks for its list, and `ChangeRealm` follows in the same Lua call. The
/// reference sends that `CMSG_CHAR_ENUM` on the old link at once and its realm connect then only
/// drops the link, so the old session sees that ask whichever of the two requests the IO thread
/// meets first, its reply completes nothing, and the new realm's session is asked once by the
/// screen's show after the connect and loads its own roster.
///
/// The IO thread is held in an earlier ask's slow reply while both requests queue, so that both
/// are ready when it comes back and its choice between them is random; repeated, so a lost ask
/// shows.
#[test]
fn showing_the_screen_then_changing_realm_asks_the_old_link_once() {
    let _ = benilla_formats::wow_data_or_skip!();
    let mut alpha = crate::glue::char_select::test_character(0x21, "Oldrealm");
    alpha.zone = 12;
    let mut bravo = crate::glue::char_select::test_character(0x31, "Newrealm");
    bravo.zone = 12;
    let (alpha, bravo) = (vec![alpha], vec![bravo]);
    for round in 0..8 {
        let (mut app, _realmd, world) = char_select_app_on(
            |world| {
                vec![
                    FakeRealm::new("Alpha", world),
                    FakeRealm::new("Bravo", world),
                ]
            },
            &[&alpha, &bravo],
            "0",
            true,
        );
        until(&mut app, "the first roster", |app| {
            seen(app, "CHARACTER_LIST_UPDATE") >= 2
                && app.world().resource::<GlueMgr>().state == ScreenState::Idle
        });
        assert_eq!(vm(&app).glue_roster_guids(), [0x21], "round {round}");
        // The list the realm verbs read: built where the wizard's or the list's events build it.
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .rebuild_glue_realms();
        // Odd rounds leave the IO thread idle, so it wakes on whichever request is sent first.
        let busy = round % 2 == 0;
        if busy {
            world.delay_rosters(std::time::Duration::from_millis(150));
            vm(&app).run("GetCharacterListUpdate()").unwrap();
            app.update();
        }
        vm(&app)
            .run("SetGlueScreen('charselect') ChangeRealm(1, 2)")
            .unwrap();
        until(&mut app, "the new realm's roster", |app| {
            app.world().resource::<GlueMgr>().state == ScreenState::Idle
                && vm(app).glue_roster_guids() == [0x31]
        });
        assert_eq!(vm(&app).errors(), Vec::<String>::new(), "round {round}");
        assert_eq!(
            vm(&app)
                .cvar(benilla_session::realm_select::CVAR_REALM_NAME)
                .as_deref(),
            Some("Bravo")
        );
        assert_eq!(
            (world.enumerations_in(0), world.enumerations_in(1)),
            (if busy { 3 } else { 2 }, 1),
            "round {round}: the first show, the slow ask when there was one, the show made with \
             the realm change; then the new realm's own show"
        );
    }
}

/// A reply that comes after its query was cancelled is dropped (the dialog's Cancel while the IO
/// thread is still waiting on the server): the roster the screen holds is not replaced, and the
/// realm list the cancel raises comes up.
#[test]
fn a_roster_reply_after_the_dialogs_cancel_is_dropped() {
    let _ = benilla_formats::wow_data_or_skip!();
    let before = vec![crate::glue::char_select::test_character(0x41, "Before")];
    let (mut app, _realmd, world) = char_select_app(&before, "0", true);
    until(&mut app, "the roster", |app| {
        seen(app, "CHARACTER_LIST_UPDATE") >= 2
            && app.world().resource::<GlueMgr>().state == ScreenState::Idle
    });
    world.set_roster(&[crate::glue::char_select::test_character(0x42, "Later")]);
    world.delay_rosters(std::time::Duration::from_millis(400));
    vm(&app).run("GetCharacterListUpdate()").unwrap();
    app.update();
    assert_eq!(
        app.world().resource::<GlueMgr>().state,
        ScreenState::CharList
    );
    vm(&app).run("StatusDialogClick()").unwrap();
    until(&mut app, "the realm list", |app| shown(app, "RealmList"));
    // The late reply has gone by (the IO thread served the realm list after it).
    assert_eq!(world.enumerations(), 2);
    assert_eq!(
        app.world().resource::<GlueMgr>().roster[0].name,
        "Before",
        "the late reply replaced the held roster"
    );
    assert_eq!(
        vm(&app).eval::<f64>("return GetNumCharacters()").unwrap(),
        0.0,
        "and nothing loaded it"
    );
    assert_eq!(vm(&app).errors(), Vec::<String>::new());
}

// ── The server alert ──

/// A body of the shape the 2007 alert had: the prefix, a dated heading, paragraphs split by blank
/// lines, a list of realm names one to a line, and a final newline; plain text, about 1 KB.
fn alert_body() -> String {
    let mut body = String::from(
        "SERVERALERT:\n[January 17, 2007 - 5:00PM PST]\n\n\
         In order to address player queues on highly populated realms, we are offering free \
         character transfer moves to players on the realms listed below.\n\n\
         Please note: if the populations of these realms are not reduced by free character \
         moves, we will be forced to perform realm splits to reduce their population to \
         acceptable levels.\n\n\
         For full details, please check the latest forum sticky posts.\n\n",
    );
    for realm in [
        "Alexstrasza",
        "Aggramar",
        "Argent Dawn",
        "Azjol-Nerub",
        "Blackwater Raiders",
        "Bloodhoof",
        "Bronzebeard",
        "Cenarius",
        "Doomhammer",
        "Thunderhorn",
        "Whisperwind",
        "Zul'jin",
    ] {
        body.push_str(realm);
        body.push('\n');
    }
    body
}

/// A server that answers the next request with `body` and closes; its URL.
fn serve_body(body: &str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut raw = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    raw.extend_from_slice(body.as_bytes());
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut conn, _)) = listener.accept() {
            // The whole request head first, then the answer.
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            let _ = conn.write_all(&raw);
        }
    });
    format!("http://127.0.0.1:{port}/alert")
}

/// A fetched alert reaches the stock login screen: the status dialog's button runs first, so a
/// logon in flight is abandoned, `SHOW_SERVER_ALERT` fires once with the text after the prefix, and
/// the stock handler shows `ServerAlertFrame` with it.
#[test]
fn a_fetched_alert_cancels_the_logon_and_shows_the_alert_frame() {
    let _ = benilla_formats::wow_data_or_skip!();
    let body = alert_body();
    let url = serve_body(&body);
    let (mut app, rx, abandon) = stock_app();
    vm(&app)
        .run(
            "probe = CreateFrame('Frame') probe:RegisterEvent('SHOW_SERVER_ALERT') \
             probe:SetScript('OnEvent', function(self, event, text) ALERT_ARG = text \
             ALERT_CALLS = (ALERT_CALLS or 0) + 1 end)",
        )
        .unwrap();
    accept_agreements(&mut app);
    type_and_login(&mut app);
    assert!(rx.try_recv().is_ok());
    assert_eq!(app.world().resource::<GlueMgr>().state, ScreenState::Logon);
    assert!(!shown(&app, "ServerAlertFrame"));

    let fetch = crate::ui_host::script::server_alert::spawn_fetch(url);
    app.world_mut()
        .resource_mut::<GlueMgr>()
        .set_alert_fetch(fetch);
    until(&mut app, "the alert frame", |app| {
        shown(app, "ServerAlertFrame")
    });

    // After the prefix, short of the last byte (a bounded string copy of the whole body).
    let want = &body[b"SERVERALERT:".len()..body.len() - 1];
    assert_eq!(vm(&app).eval::<String>("return ALERT_ARG").unwrap(), want);
    assert_eq!(abandon.load(Ordering::SeqCst), 1, "the logon was abandoned");
    assert_eq!(app.world().resource::<GlueMgr>().state, ScreenState::Idle);

    // Once: nothing refires it.
    for _ in 0..5 {
        app.update();
    }
    assert_eq!(vm(&app).eval::<f64>("return ALERT_CALLS").unwrap(), 1.0);
    assert_eq!(vm(&app).errors(), Vec::<String>::new());
}

/// A body without the prefix, or a fetch that finds none, shows nothing and leaves the logon be.
#[test]
fn a_body_without_the_prefix_shows_no_alert() {
    let _ = benilla_formats::wow_data_or_skip!();
    let url = serve_body("<html>Not an alert.</html>\n");
    let (mut app, rx, abandon) = stock_app();
    accept_agreements(&mut app);
    type_and_login(&mut app);
    assert!(rx.try_recv().is_ok());
    let fetch = crate::ui_host::script::server_alert::spawn_fetch(url);
    app.world_mut()
        .resource_mut::<GlueMgr>()
        .set_alert_fetch(fetch);
    until(&mut app, "the fetch to end", |app| {
        app.world().resource::<GlueMgr>().alert_fetch.is_none()
    });
    app.update();
    assert!(!shown(&app, "ServerAlertFrame"));
    assert_eq!(abandon.load(Ordering::SeqCst), 0);
    assert_eq!(app.world().resource::<GlueMgr>().state, ScreenState::Logon);
}

/// `LaunchURL` reaches the host's opener, for a whitelisted URL only.
#[test]
fn launch_url_reaches_the_host_for_a_whitelisted_url() {
    let _ = benilla_formats::wow_data_or_skip!();
    let (mut app, _rx, _abandon) = stock_app();
    vm(&app)
        .run("LaunchURL('http://example.com/') LaunchURL('http://www.worldofwarcraft.com/news')")
        .unwrap();
    app.update();
    let launched = &app
        .world()
        .resource::<crate::ui_host::script::server_alert::Launched>()
        .0;
    assert_eq!(launched, &["http://www.worldofwarcraft.com/news"]);
}

/// A refused character login is state 11 (`0x4066a0`): its `CHAR_LOGIN_*` text in `OKAY` every
/// frame, the screen's roster ask held off (`0x4d95c0`), and the `OKAY` asking for it
/// (`0x4d98d0`).
#[test]
fn a_refused_character_login_holds_its_okay_until_pressed() {
    let mut m = GlueMgr {
        connected: true,
        ..accepted()
    };
    m.on_char_login_failed(1);
    m.tick();
    m.tick();
    assert_eq!(m.outbox, [open("OKAY", Some("CHAR_LOGIN_NO_WORLD"))]);
    m.outbox.clear();
    m.get_character_list();
    assert_eq!(m.state, ScreenState::WorldLogin, "the roster ask waits");
    assert!(m.take_asks().1.is_empty());
    m.status_dialog_click(&mut Vec::new());
    assert_eq!(m.state, ScreenState::CharList);
    assert_eq!(
        m.outbox,
        [open("CANCEL", Some("CHAR_LIST_RETRIEVING"))],
        "the OKAY asks for the roster"
    );
    m.on_char_login_failed(9);
    assert_eq!(
        m.char_login_refusal, "CHAR_LOGIN_FAILED",
        "past 8, the default"
    );
}

/// On the install's own grid the create screen offers Human male a Warrior's hair styles alone,
/// leaving out the styles whose rows are the barbershop's, and its Death Knight skins to a Death
/// Knight only (`0x4f39a0`).
#[test]
fn the_create_dials_walk_the_install_grid_by_class() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let create = benilla_formats::CharCreateCatalog::load(&mut chain).expect("ChrRaces");
    let classes = benilla_formats::load_chr_classes(&mut chain).expect("ChrClasses");
    let factions = benilla_formats::load_faction_catalog(&mut chain).expect("FactionTemplate");
    let grid = create.section_grid(1, 0).expect("Human male").clone();
    let row = |id: u32| 1 + classes.names().iter().position(|c| c.id == id).unwrap();
    let vm = |class_row: usize| {
        let mut s = UiScript::new_glue().unwrap();
        s.set_account_expansion(2);
        s.set_glue_create_catalog(glue_create_catalog(&create, &classes, &factions));
        s.run(
            "CreateFrame('ModelFFX', 'CharacterCreate') SetCharCustomizeFrame('CharacterCreate') \
             ResetCharCustomize()",
        )
        .unwrap();
        let human = s
            .eval::<f64>(
                "local t = {GetAvailableRaces()} for i = 2, #t, 3 do \
                 if t[i] == 'Human' then return (i + 1) / 3 end end",
            )
            .unwrap();
        s.run(&format!(
            "SetSelectedRace({human}) SetSelectedSex(3) SetSelectedSex(2) \
             SetSelectedClass({class_row})"
        ))
        .unwrap();
        s
    };
    let dial = |s: &UiScript, i: usize| s.glue_create_look().unwrap().character.dials[i];
    let walk = |s: &UiScript, i: usize, presses: usize| {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..presses {
            s.run(&format!("CycleCharCustomization({}, 1)", i + 1))
                .unwrap();
            seen.insert(dial(s, i));
        }
        seen
    };
    let to_face_0 = |s: &UiScript| {
        for _ in 0..grid.sections[1].len() {
            if dial(s, 1) == 0 {
                return;
            }
            s.run("CycleCharCustomization(2, 1)").unwrap();
        }
        assert_eq!(dial(s, 1), 0, "face 0 reached");
    };
    let skin_flags = |skin: u8| grid.sections[0][0][usize::from(skin)].unwrap();
    let creatable = |f: u32| f & 0x1 != 0 && f & 0xC == 0;
    let offered_styles: std::collections::BTreeSet<u8> = (0..grid.sections[3].len())
        .filter(|&v| grid.sections[3][v].iter().flatten().any(|&f| creatable(f)))
        .map(|v| v as u8)
        .collect();
    assert!(
        offered_styles.len() < grid.sections[3].len(),
        "the barbershop's styles exist"
    );

    let warrior = vm(row(1));
    assert_eq!(
        walk(&warrior, 2, grid.sections[3].len() * 2),
        offered_styles
    );
    to_face_0(&warrior);
    let skins = walk(&warrior, 0, grid.sections[0][0].len() * 2);
    assert!(skins.iter().all(|&s| creatable(skin_flags(s))), "{skins:?}");

    let dk = vm(row(6));
    to_face_0(&dk);
    let skins = walk(&dk, 0, grid.sections[0][0].len() * 2);
    assert!(skins.iter().any(|&s| skin_flags(s) & 0x4 != 0), "{skins:?}");
    assert!(skins.iter().all(|&s| skin_flags(s) & 0x8 == 0), "{skins:?}");
}

/// An HTML refusal text opens the stock HTML type, whose region shows the text without its markup,
/// and the dialog grows by the text's bounds (`GlueDialog.lua` reads `GetBoundsRect`); a plain one
/// keeps the plain type.
#[test]
fn an_html_refusal_shows_its_text_in_the_html_region() {
    let _ = benilla_formats::wow_data_or_skip!();
    for (code, key, help) in [
        (0x04, "LOGIN_UNKNOWN_ACCOUNT", false),
        (0x01, "LOGIN_FAILED", true),
    ] {
        let (mut app, rx, _abandon) = stock_app();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .set_text_measurer(Box::new(crate::ui_host::script::FixedWidthFont(6.0)));
        accept_agreements(&mut app);
        type_and_login(&mut app);
        assert!(rx.try_recv().is_ok());
        app.world_mut()
            .write_message(failed(Some(LoginRefusal::Logon(code)), false));
        app.update();
        let html = vm(&app)
            .global_text(key)
            .to_ascii_uppercase()
            .contains("<HTML>");
        let which = match (html, help) {
            (true, true) => "CONNECTION_HELP_HTML",
            (true, false) => "OKAY_HTML",
            (false, true) => "CONNECTION_HELP",
            (false, false) => "OKAY",
        };
        let (shown, got) = vm(&app)
            .eval::<(bool, String)>("return GlueDialog:IsShown() == 1, GlueDialog.which or ''")
            .unwrap();
        assert!(shown, "{key}");
        assert_eq!(got, which, "{key}");
        if !html {
            continue;
        }
        let (text_shown, line, line_h, bounds_h, frame_h) = vm(&app)
            .eval::<(bool, String, f64, f64, f64)>(
                "local r = GlueDialogHTML:GetRegions()                  return GlueDialogText:IsShown() == 1, r:GetText(), r:GetHeight(),                  select(4, GlueDialogHTML:GetBoundsRect()), GlueDialogHTML:GetHeight()",
            )
            .unwrap();
        assert!(!text_shown, "{key}: the plain text region stays hidden");
        assert!(!line.contains('<') && line.contains("|H"), "{key}: {line}");
        assert!(
            line_h > frame_h,
            "{key}: the wrapped text outgrows the region's own height"
        );
        assert_eq!(bounds_h, line_h, "{key}: the bounds are the text's");
    }
}

/// An unattended run's reconnect with its game still up: no glue screen stands to press the realm or
/// to ask for the roster, so the list dials the realm last connected to, its connect asks for the
/// roster, and the kept pick answers that.
#[test]
fn a_reconnect_under_the_game_dials_its_realm_and_asks_for_the_roster() {
    let (tx, asks) = crossbeam_channel::unbounded();
    let abandon = Arc::new(AtomicU64::new(3));
    let mut world = World::new();
    world.insert_resource(GlueMgr {
        selected: Some(realm("Alpha")),
        ..accepted()
    });
    world.insert_resource(State::new(ClientState::InWorld));
    world.insert_resource(LoginAbandon(abandon.clone()));
    world.insert_resource(benilla_session::net::RealmChoice(
        benilla_session::net::ParkSender::Park(tx, std::marker::PhantomData),
    ));
    world.init_resource::<Messages<LoginStageMessage>>();
    world.init_resource::<Messages<LoginFailedMessage>>();
    world.init_resource::<Messages<LoginQueuedMessage>>();
    world.init_resource::<Messages<CharListMessage>>();
    world.init_resource::<Messages<WorldAuthMessage>>();
    world.init_resource::<Messages<RosterFailedMessage>>();
    world.init_resource::<Messages<RealmListMessage>>();
    world.init_resource::<Messages<DisconnectedMessage>>();
    world.init_resource::<Messages<benilla_session::net::CharActionResultMessage>>();

    world.write_message(RealmListMessage {
        realms: vec![realm("Beta"), realm("Alpha")],
        failed: false,
    });
    drive_glue_mgr(&mut world);
    match asks.try_recv() {
        Ok(ParkRequest::Realm(RealmRequest::Enter { realm, generation })) => {
            assert_eq!((realm.name.as_str(), generation), ("Alpha", 3));
        }
        other => panic!("the list dials the realm: {:?}", other.is_ok()),
    }
    assert!(asks.try_recv().is_err());

    world.write_message(WorldAuthMessage {
        realm: realm("Alpha"),
        epoch: 2,
        generation: 3,
    });
    drive_glue_mgr(&mut world);
    assert!(matches!(
        asks.try_recv(),
        Ok(ParkRequest::Char(CharRequest::Enumerate))
    ));
    assert!(asks.try_recv().is_err());
}
