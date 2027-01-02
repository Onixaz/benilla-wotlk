//! The glue manager, host side, under the stock glue screens: the screen-state machine of the
//! reference's glue update (`screenState`) over the native login engine. The IO thread's parks and
//! [`crate::glue::login`]'s policy still do the network; this maps their messages onto the
//! reference's screen states and fires the glue events the stock GlueXML answers: the status dialog
//! (`OPEN_STATUS_DIALOG`, `UPDATE_STATUS_DIALOG`, `CLOSE_STATUS_DIALOG`), `SET_GLUE_SCREEN` and
//! `DISCONNECTED_FROM_SERVER`, each at its arm of the glue idle (`0x4dab40`), and it serves the
//! glue core's verbs ([`benilla_ui::script::GlueRequest`]) inside their calls.
//!
//! The login, in the reference's order:
//!
//! 1. `DefaultServerLogin` reaches the glue login. With the TOS and the EULA accepted and the
//!    state idle, an empty account or password opens an `OKAY` dialog (`LOGIN_ENTER_NAME`,
//!    `LOGIN_ENTER_PASSWORD`); otherwise the logon's cells reset to -1, the state goes to 1, a
//!    `CANCEL` dialog opens with no text and the logon starts.
//! 2. Every frame in state 1 the logon's `(state, result)` pair raises a dialog when it changes: a
//!    failure (login state 5) opens `OKAY` with the result's `LOGIN_*` text, `CONNECTION_HELP` for
//!    `LOGIN_FAILED`; any other state but 11 and 12 opens `CANCEL` with its `LOGIN_STATE_*` text.
//!    Authenticated (login state 4) sets the final latch, on which the state goes 0 then 2; a
//!    failure cancels the logon and goes to 0.
//! 3. State 2, the world connect, runs client-services operations: the connect (which fetches the
//!    realm list and dials the realm `realmName` names), then the authentication (begun once the
//!    connect completes `RESPONSE_CONNECTED`). Every frame re-texts the dialog with the operation's
//!    status text, empty while it runs (which `GlueDialog_OnEvent` ignores), so each completion
//!    shows; in the queue (`AUTH_WAIT_QUEUE`) the text is the queue's, with the button relabelled
//!    `CHANGE_REALM`. The authentication's success puts `charselect` up; a failure opens `OKAY`
//!    with the status's text, or `OKAY_WITH_URL` with the URL key for the five codes, and goes
//!    to 0.
//!
//! `StatusDialogClick` is the dialog button's verb, a jump on the state: state 1 cancels the logon,
//! states 2 and 4 complete the operation `RESPONSE_CANCELLED`.
//!
//! The realm list, the same machine's other half:
//!
//! 1. The connect's first act is a realm list query (after the logon the logon's own list is the
//!    reply). On the reply a realm already selected this process is dialled; else the `realmName`
//!    CVar names one, first match by name, case folded; else the connect fails
//!    `REALM_LIST_REALM_NOT_FOUND`. A query with no answer fails it `REALM_LIST_FAILED`.
//! 2. State 2's failure arm, for any status but `AUTH_FAILED`, raises the list over the screen:
//!    `CLOSE_STATUS_DIALOG`, which takes the failure's `OKAY` back down, then the rebuild, whose
//!    tail fires `GET_PREFERRED_REALM_INFO` (`GlueParent`'s `SetGlueScreen("realmwizard")`) for an
//!    account with no characters that has chosen no realm this session, else `OPEN_REALM_LIST`.
//!    With no realm held it asks for the list instead. `RESPONSE_CANCELLED` shows no dialog and
//!    drops the world socket alone, so the realmd link stays up for the next pick.
//! 3. `RequestRealmList` is state 4 and a query, with the `CANCEL` dialog `REALM_LIST_IN_PROGRESS`
//!    when asked. State 4's frame re-texts the dialog; a success goes to 0, closes the dialog and
//!    rebuilds, which is how the stock list's five-second refresh redraws; a failure opens `OKAY`
//!    and goes to 0.
//! 4. `ChangeRealm` reaches the realm connect: the realm selected, state 2, the `CANCEL` dialog
//!    `GAME_SERVER_LOGIN`, and the connect. `RealmListDialogCancelled` closes the realmd link on
//!    the login screen only; `CancelRealmListQuery` cancels state 4 only.
//!
//! The list itself, its categories, sort and the verbs that read it are the glue VM's
//! ([`benilla_ui::script::GlueRealm`]); the manager fills its holder and runs its rebuild where
//! the glue update does. `SUGGEST_REALM_WRONG_PVP` and `SUGGEST_REALM_WRONG_CATEGORY` are in the
//! event table but no glue code fires them: no event-signal site passes 19 or 20.
//!
//! The character list, the other half of the character screen's show:
//!
//! 1. The connect's success tears the roster down (`UPDATE_SELECTED_CHARACTER` with 1,
//!    `CHARACTER_LIST_UPDATE`) and puts `charselect` up, whose `OnShow` calls
//!    `GetCharacterListUpdate`. The glue VM clears its records in the call; the tail is state 3,
//!    the `CHAR_LIST_RETRIEVING` dialog and the query, which is a `CMSG_CHAR_ENUM` on the parked
//!    world session.
//! 2. The world connect completes with the authentication response, not with a roster; the IO
//!    thread fetches none of its own under the stock screen, so every call sends, in order with the
//!    realm requests on the one park channel. A reply from the current link (the world session's
//!    epoch) to that request completes the query, as the status set does, so one that lands before
//!    the tick that takes a Cancel turns it into a load. A roster of another cause or link, or one
//!    with no query pending, is dropped ([`GlueMgr::on_roster`]).
//! 3. State 3's frame re-texts the dialog and acts on the completed query: success closes the
//!    dialog and loads the roster (`lastCharacterIndex` selected, `CHARACTER_LIST_UPDATE`); an
//!    empty roster with no realm chosen asks for the realm list instead and fires no update. A
//!    cancel (the dialog's button) tears the roster down and raises the realm list; another failure
//!    opens `OKAY`. The roster is torn down on the world connect's failure arm too.
//!
//! The native login reports a logon as one blocking step, so of the logon's states only
//! `CONNECTING` and `AUTHENTICATED` are seen; its refusals map through the reference's own
//! byte-to-result table ([`realmd_result`]).

use bevy::prelude::*;

use benilla_protocol::{Character, LoginRefusal, LoginStage, RealmInfo, RosterCause};
use benilla_ui::script::{
    GlueCharacter, GlueNotice, GlueRealm, GlueRealmCells, GlueRequest, GlueSelectCells, GlueServer,
    NoticeState, ScriptValue, UiScript, VmKind,
};

use crate::glue::login::GlueLogin;
use crate::net::DisconnectedMessage;
use benilla_session::login::queue::QueueEstimate;
use benilla_session::net::{
    CharListMessage, CharRequest, LoginFailedMessage, LoginQueuedMessage, LoginStageMessage,
    ParkRequest, RealmListMessage, RealmRequest, RosterFailedMessage, WorldAuthMessage,
};

/// The glue manager's `screenState`, named by the functions that set each value: the states the
/// login, the realm list, the character list and the character services reach.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ScreenState {
    /// No operation (and every terminal arm).
    #[default]
    Idle = 0,
    /// The realmd logon (the glue login).
    Logon = 1,
    /// The world connect: realm list, dial and authentication.
    Connect = 2,
    /// The character list query (from `GetCharacterListUpdate`).
    CharList = 3,
    /// A realm list query (`RequestRealmList`).
    RealmList = 4,
    /// A character create (`0x4d8c60`), until its result.
    CreateCharacter = 5,
    /// A character delete, until its result.
    DeleteCharacter = 6,
    /// A rename (`0x4d8d20`), until its result.
    RenameCharacter = 7,
    /// A declension (`0x4d9a40`), until its result.
    DeclineCharacter = 8,
    /// A customize, race or faction change (`0x4d8e10`, `0x4d9040`, `0x4d8f20`), until its result.
    CustomizeCharacter = 9,
    /// The world entry (`0x4d9bd0`), until the world is up.
    EnterWorld = 10,
    /// A refused character login back at `charselect` (the game teardown stores 11 at `0x4066a0`),
    /// its `OKAY` up until pressed.
    WorldLogin = 11,
}

/// The logon's `LOGIN_STATE_*` keys by login state (13 entries).
const LOGIN_STATE_KEYS: [&str; 13] = [
    "LOGIN_STATE_INITIALIZED",
    "LOGIN_STATE_CONNECTING",
    "LOGIN_STATE_HANDSHAKING",
    "LOGIN_STATE_AUTHENTICATING",
    "LOGIN_STATE_AUTHENTICATED",
    "LOGIN_STATE_FAILED",
    "LOGIN_STATE_DOWNLOADFILE",
    "LOGIN_STATE_PIN",
    "LOGIN_STATE_PIN_WAIT",
    "LOGIN_STATE_CHECKINGVERSIONS",
    "RESPONSE_CONNECTED",
    "LOGIN_STATE_DISCONNECTED",
    "LOGIN_STATE_SURVEY",
];

/// The logon's `LOGIN_*` keys by result (21 entries).
const LOGIN_RESULT_KEYS: [&str; 21] = [
    "LOGIN_OK",
    "LOGIN_INVALID_CHALLENGE_MESSAGE",
    "LOGIN_SRP_ERROR",
    "LOGIN_INVALID_PROOF_MESSAGE",
    "LOGIN_BAD_SERVER_PROOF",
    "LOGIN_INVALID_RECODE_MESSAGE",
    "LOGIN_BAD_SERVER_RECODE_PROOF",
    "LOGIN_UNKNOWN_ACCOUNT",
    "LOGIN_UNKNOWN_ACCOUNT_PIN",
    "LOGIN_UNKNOWN_ACCOUNT_CALL",
    "LOGIN_INCORRECT_PASSWORD",
    "LOGIN_FAILED",
    "LOGIN_SERVER_DOWN",
    "LOGIN_BANNED",
    "LOGIN_BADVERSION",
    "LOGIN_ALREADYONLINE",
    "LOGIN_NOTIME",
    "LOGIN_DBBUSY",
    "LOGIN_SUSPENDED",
    "LOGIN_PARENTALCONTROL",
    "DISCONNECTED",
];

/// The client-services status keys (`0xad91f0`, 104 entries), the response codes a status or result
/// byte indexes directly (`0x6b0f40`).
const STATUS_KEYS: [&str; 0x68] = [
    "RESPONSE_SUCCESS",
    "RESPONSE_FAILURE",
    "RESPONSE_CANCELLED",
    "RESPONSE_DISCONNECTED",
    "RESPONSE_FAILED_TO_CONNECT",
    "RESPONSE_CONNECTED",
    "RESPONSE_VERSION_MISMATCH",
    "CSTATUS_CONNECTING",
    "CSTATUS_NEGOTIATING_SECURITY",
    "CSTATUS_NEGOTIATION_COMPLETE",
    "CSTATUS_NEGOTIATION_FAILED",
    "CSTATUS_AUTHENTICATING",
    "AUTH_OK",
    "AUTH_FAILED",
    "AUTH_REJECT",
    "AUTH_BAD_SERVER_PROOF",
    "AUTH_UNAVAILABLE",
    "AUTH_SYSTEM_ERROR",
    "AUTH_BILLING_ERROR",
    "AUTH_BILLING_EXPIRED",
    "AUTH_VERSION_MISMATCH",
    "AUTH_UNKNOWN_ACCOUNT",
    "AUTH_INCORRECT_PASSWORD",
    "AUTH_SESSION_EXPIRED",
    "AUTH_SERVER_SHUTTING_DOWN",
    "AUTH_ALREADY_LOGGING_IN",
    "AUTH_LOGIN_SERVER_NOT_FOUND",
    "AUTH_WAIT_QUEUE",
    "AUTH_BANNED",
    "AUTH_ALREADY_ONLINE",
    "AUTH_NO_TIME",
    "AUTH_DB_BUSY",
    "AUTH_SUSPENDED",
    "AUTH_PARENTAL_CONTROL",
    "AUTH_LOCKED_ENFORCED",
    "REALM_LIST_IN_PROGRESS",
    "REALM_LIST_SUCCESS",
    "REALM_LIST_FAILED",
    "REALM_LIST_INVALID",
    "REALM_LIST_REALM_NOT_FOUND",
    "ACCOUNT_CREATE_IN_PROGRESS",
    "ACCOUNT_CREATE_SUCCESS",
    "ACCOUNT_CREATE_FAILED",
    "CHAR_LIST_RETRIEVING",
    "CHAR_LIST_RETRIEVED",
    "CHAR_LIST_FAILED",
    "CHAR_CREATE_IN_PROGRESS",
    "CHAR_CREATE_SUCCESS",
    "CHAR_CREATE_ERROR",
    "CHAR_CREATE_FAILED",
    "CHAR_CREATE_NAME_IN_USE",
    "CHAR_CREATE_DISABLED",
    "CHAR_CREATE_PVP_TEAMS_VIOLATION",
    "CHAR_CREATE_SERVER_LIMIT",
    "CHAR_CREATE_ACCOUNT_LIMIT",
    "CHAR_CREATE_SERVER_QUEUE",
    "CHAR_CREATE_ONLY_EXISTING",
    "CHAR_CREATE_EXPANSION",
    "CHAR_CREATE_EXPANSION_CLASS",
    "CHAR_CREATE_LEVEL_REQUIREMENT",
    "CHAR_CREATE_UNIQUE_CLASS_LIMIT",
    "CHAR_CREATE_CHARACTER_IN_GUILD",
    "CHAR_CREATE_RESTRICTED_RACECLASS",
    "CHAR_CREATE_CHARACTER_CHOOSE_RACE",
    "CHAR_CREATE_CHARACTER_ARENA_LEADER",
    "CHAR_CREATE_CHARACTER_DELETE_MAIL",
    "CHAR_CREATE_CHARACTER_SWAP_FACTION",
    "CHAR_CREATE_CHARACTER_RACE_ONLY",
    "CHAR_CREATE_CHARACTER_GOLD_LIMIT",
    "CHAR_CREATE_FORCE_LOGIN",
    "CHAR_DELETE_IN_PROGRESS",
    "CHAR_DELETE_SUCCESS",
    "CHAR_DELETE_FAILED",
    "CHAR_DELETE_FAILED_LOCKED_FOR_TRANSFER",
    "CHAR_DELETE_FAILED_GUILD_LEADER",
    "CHAR_DELETE_FAILED_ARENA_CAPTAIN",
    "CHAR_LOGIN_IN_PROGRESS",
    "CHAR_LOGIN_SUCCESS",
    "CHAR_LOGIN_NO_WORLD",
    "CHAR_LOGIN_DUPLICATE_CHARACTER",
    "CHAR_LOGIN_NO_INSTANCES",
    "CHAR_LOGIN_FAILED",
    "CHAR_LOGIN_DISABLED",
    "CHAR_LOGIN_NO_CHARACTER",
    "CHAR_LOGIN_LOCKED_FOR_TRANSFER",
    "CHAR_LOGIN_LOCKED_BY_BILLING",
    "CHAR_LOGIN_LOCKED_BY_MOBILE_AH",
    "CHAR_NAME_SUCCESS",
    "CHAR_NAME_FAILURE",
    "CHAR_NAME_NO_NAME",
    "CHAR_NAME_TOO_SHORT",
    "CHAR_NAME_TOO_LONG",
    "CHAR_NAME_INVALID_CHARACTER",
    "CHAR_NAME_MIXED_LANGUAGES",
    "CHAR_NAME_PROFANE",
    "CHAR_NAME_RESERVED",
    "CHAR_NAME_INVALID_APOSTROPHE",
    "CHAR_NAME_MULTIPLE_APOSTROPHES",
    "CHAR_NAME_THREE_CONSECUTIVE",
    "CHAR_NAME_INVALID_SPACE",
    "CHAR_NAME_CONSECUTIVE_SPACES",
    "CHAR_NAME_RUSSIAN_CONSECUTIVE_SILENT_CHARACTERS",
    "CHAR_NAME_RUSSIAN_SILENT_CHARACTER_AT_BEGINNING_OR_END",
    "CHAR_NAME_DECLENSION_DOESNT_MATCH_BASE_NAME",
];

/// The five world statuses whose failure dialog carries a help URL, `{code, urlKey}` records
/// (stride 0x24), walked.
const URL_STATUSES: [(u8, &str); 5] = [
    (0x1c, "AUTH_BANNED_URL"),
    (0x1f, "AUTH_DB_BUSY_URL"),
    (0x1e, "AUTH_NO_TIME_URL"),
    (0x20, "AUTH_SUSPENDED_URL"),
    (0x21, "AUTH_PARENTAL_CONTROL_URL"),
];

/// Login states, the reference's numbers.
const LOGIN_CONNECTING: i32 = 1;
const LOGIN_AUTHENTICATED: i32 = 4;
const LOGIN_FAILED_STATE: i32 = 5;
const LOGIN_DOWNLOADFILE: i32 = 6;
const LOGIN_PIN_WAIT: i32 = 8;

/// Results.
const RESULT_LOGIN_FAILED: i32 = 0x0b;
const RESULT_PARENTAL_CONTROL: i32 = 0x13;
const RESULT_DISCONNECTED: i32 = 0x14;

/// World statuses.
const STATUS_RESPONSE_FAILURE: u8 = 0x01;
const STATUS_CANCELLED: u8 = 0x02;
const STATUS_FAILED_TO_CONNECT: u8 = 0x04;
const STATUS_RESPONSE_CONNECTED: u8 = 0x05;
const STATUS_CONNECTING: u8 = 0x07;
const STATUS_AUTHENTICATING: u8 = 0x0b;
const STATUS_AUTH_OK: u8 = 0x0c;
const STATUS_AUTH_FAILED: u8 = 0x0d;
const STATUS_WAIT_QUEUE: u8 = 0x1b;
const STATUS_REALM_LIST_IN_PROGRESS: u8 = 0x23;
const STATUS_REALM_LIST_SUCCESS: u8 = 0x24;
const STATUS_REALM_LIST_FAILED: u8 = 0x25;
const STATUS_REALM_LIST_REALM_NOT_FOUND: u8 = 0x27;
const STATUS_CHAR_LIST_RETRIEVING: u8 = 0x2b;
const STATUS_CHAR_LIST_RETRIEVED: u8 = 0x2c;
const STATUS_CHAR_LIST_FAILED: u8 = 0x2d;

/// What a realmd result byte becomes, `(login state, result)`: the logon's auth-result dispatch
/// after the handlers' clamp of a byte past `0x0f` to `0xff`. 0x00 and 0x0E take the success arm,
/// authenticated; the unknown account and the wrong password share one arm (result 7 with no PIN);
/// a challenge's 0x0A is the patch state. A proof's 0x0A never gets here: the logon-proof handler
/// returns on it, so the logon reports nothing and its dialog stands (`None`).
pub(crate) fn realmd_result(byte: u8, reply: benilla_protocol::LogonReply) -> Option<(i32, i32)> {
    if byte == 0x0a && reply == benilla_protocol::LogonReply::Proof {
        return None;
    }
    let byte = if byte > 0x0f { 0xff } else { byte };
    let result = match byte {
        0x00 | 0x0e => return Some((LOGIN_AUTHENTICATED, 0)),
        0x03 => 0x0d,
        0x04 | 0x05 => 0x07,
        0x06 => 0x0f,
        0x07 => 0x10,
        0x08 => 0x11,
        0x09 => 0x0e,
        0x0a => return Some((LOGIN_DOWNLOADFILE, 0)),
        0x0c => 0x12,
        0x0f => 0x13,
        0xff => RESULT_DISCONNECTED,
        // 0x01, 0x02, 0x0b, 0x0d: the default arm.
        _ => RESULT_LOGIN_FAILED,
    };
    Some((LOGIN_FAILED_STATE, result))
}

/// A client-services operation (`[svc+0x1b10]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum OpKind {
    /// `COP_CONNECT` (2).
    #[default]
    Connect,
    /// The authentication (3).
    Auth,
    /// `COP_GET_REALMS` (9, `0x5ab840`).
    GetRealms,
    /// The character list (6).
    CharList,
}

/// The operation record, as the operation's begin and status set write it: its status code
/// (`[svc+0x1b14]`), completed (`[svc+0x1b08]`) and succeeded (`[svc+0x1b0c]`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Operation {
    kind: OpKind,
    status: u8,
    done: bool,
    ok: bool,
    /// The text of a failure the reference has no status for, shown in place of the status's.
    raw: Option<String>,
    /// A connect or a query whose realm list reply has not come (dispatches the reply on the
    /// operation pending).
    awaiting_list: bool,
}

impl OpKind {
    fn log_name(self) -> &'static str {
        match self {
            OpKind::Connect => "COP_CONNECT",
            OpKind::Auth => "COP_AUTHENTICATE",
            OpKind::GetRealms => "COP_GET_REALMS",
            OpKind::CharList => "COP_GET_CHARACTERS",
        }
    }
}

fn log_status_code(status: u8) -> std::borrow::Cow<'static, str> {
    STATUS_KEYS
        .get(usize::from(status))
        .copied()
        .map(std::borrow::Cow::Borrowed)
        .unwrap_or_else(|| std::borrow::Cow::Owned(status.to_string()))
}

fn log_grunt_state(state: i32, result: i32) {
    let state_key = usize::try_from(state)
        .ok()
        .and_then(|i| LOGIN_STATE_KEYS.get(i).copied())
        .unwrap_or("UNKNOWN");
    let result_key = usize::try_from(result)
        .ok()
        .and_then(|i| LOGIN_RESULT_KEYS.get(i).copied())
        .unwrap_or("UNKNOWN");
    crate::runtime::client_logs::log_grunt(state_key, result_key, "");
}

impl Operation {
    fn begin(kind: OpKind, status: u8) -> Self {
        let code = log_status_code(status);
        crate::runtime::client_logs::log_client_connection(
            "Initiating",
            kind.log_name(),
            &code,
            "",
        );
        Operation {
            kind,
            status,
            awaiting_list: matches!(kind, OpKind::Connect | OpKind::GetRealms),
            ..Default::default()
        }
    }

    fn complete(&mut self, ok: bool, status: u8) {
        self.status = status;
        self.ok = ok;
        self.done = true;
        let code = log_status_code(status);
        crate::runtime::client_logs::log_client_connection(
            "Completed",
            self.kind.log_name(),
            &code,
            if ok { "result=TRUE" } else { "result=FALSE" },
        );
    }

    /// The status's text: its key once completed, none while it runs.
    fn text(&self) -> Option<Text> {
        if !self.done {
            return None;
        }
        Some(match &self.raw {
            Some(t) => Text::Raw(t.clone()),
            None => status_text(self.status).0,
        })
    }
}

/// A glue string by key or as given.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Text {
    Key(&'static str),
    Raw(String),
}

/// One glue event the manager fires into the glue VM.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outgoing {
    /// `OPEN_STATUS_DIALOG(which[, text[, data]])` (event 3).
    Open {
        which: &'static str,
        text: Option<Text>,
        data: Option<String>,
    },
    /// A logon refusal's `OPEN_STATUS_DIALOG`, its type picked from its text at the fire (`help`:
    /// `LOGIN_FAILED`'s connection help).
    Refusal { key: &'static str, help: bool },
    /// `UPDATE_STATUS_DIALOG(text[, button])` (event 4).
    Update { text: Text, button: Option<Text> },
    /// The queue's per-frame re-text, composed at the fire from the ring.
    Queue,
    /// `SET_GLUE_SCREEN(name)` (event 0).
    Screen(&'static str),
    /// `DISCONNECTED_FROM_SERVER` (event 2), with the stored kick reason (`0x4dab0c`).
    Disconnected(u8),
    /// `CLOSE_STATUS_DIALOG` (event 5).
    Close,
    /// The realm list rebuild over the holder, which fires `OPEN_REALM_LIST` or
    /// `GET_PREFERRED_REALM_INFO`.
    Rebuild,
    /// The roster teardown: `UPDATE_SELECTED_CHARACTER` with 1, then `CHARACTER_LIST_UPDATE`.
    Teardown,
    /// The roster load over the roster the last reply left.
    Roster,
    /// `SELECT_LAST_CHARACTER`, after a create.
    SelectLast,
    /// `SELECT_FIRST_CHARACTER`, after a delete.
    SelectFirst,
    /// `SHOW_SERVER_ALERT(text)` (event 21): the alert's text after its prefix.
    ServerAlert(String),
    /// `FORCE_RENAME_CHARACTER(key)` (event 23), a rename's refusal.
    ForceRename(Text),
    /// `FORCE_DECLINE_CHARACTER("CHAR_DECLINE_FAILED")` (event 24).
    ForceDecline,
    /// The roster record with this guid redrawn from the manager's, then `CHARACTER_LIST_UPDATE`.
    Updated(u64),
    /// `SERVER_SPLIT_NOTICE(clientState, splitState, date)` (event 32), `SMSG_REALM_SPLIT`'s
    /// fields as `%d%d%s` (`0x4d8200`).
    SplitNotice(benilla_protocol::messages::RealmSplit),
}

/// The logon's notification cells: the latest `(state, result)` and the pair last shown, -1 when
/// none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LoginCells {
    state: i32,
    result: i32,
    shown_state: i32,
    shown_result: i32,
}

impl Default for LoginCells {
    fn default() -> Self {
        LoginCells {
            state: -1,
            result: -1,
            shown_state: -1,
            shown_result: -1,
        }
    }
}

/// The host side of the glue manager.
#[derive(Resource, Default)]
pub(crate) struct GlueMgr {
    pub(crate) state: ScreenState,
    /// A rename's or a declension's success for this guid, which enters the world from its handler
    /// when it is the selected record (`0x4da17b`, `0x4da22e`).
    enter_after: Option<u64>,
    /// Rows a character service's answer changed, for the app's roster
    /// ([`crate::glue::char_select`]).
    changed_rows: Vec<Character>,
    cells: LoginCells,
    /// Authenticated, waiting for the next tick.
    auth_final: bool,
    /// The four agreements, read once from their CVars.
    notices: Option<[NoticeState; 5]>,
    /// The world connection is up (`[svc+0x1b00]`).
    connected: bool,
    /// The realm this session connected to.
    realm: Option<benilla_protocol::RealmInfo>,
    /// State 2's operation.
    op: Operation,
    /// The refused character login's `CHAR_LOGIN_*` status, which state 11 shows.
    char_login_refusal: &'static str,
    queue: QueueEstimate,
    queue_realm: Option<String>,
    /// The current glue screen's name, as the VM's `SetCurrentScreen` last set it.
    screen: String,
    outbox: Vec<Outgoing>,
    /// The glue VM this manager last served, by session.
    vm: Option<u64>,
    /// The realm holder: the realms the last list reply carried.
    holder: Vec<RealmInfo>,
    /// The holder changed since the VM was last seeded.
    holder_moved: bool,
    /// The selected realm and its copy: the realm the next connect dials, set by the first
    /// selection and kept for the process.
    selected: Option<RealmInfo>,
    /// `[svc+0x1ae4]`: the last roster's character count.
    characters: u16,
    /// The roster the last character list reply left in client services (`[svc+0x1ae8]`), which
    /// the roster load walks.
    roster: Vec<Character>,
    /// The number of the world session the link is (`WorldAuthMessage::epoch`): the roster
    /// replies of any other are not this link's.
    link: u64,
    /// The select verbs' cells, carried from one glue VM to the next.
    select_cells: GlueSelectCells,
    /// The realm list's sort and selection cells, carried from one glue VM to the next.
    realm_cells: GlueRealmCells,
    /// The manager moved [`Self::realm_cells`], for the next seed.
    cells_moved: bool,
    /// Realm and character requests for the IO thread in the order they were made, sent as the
    /// step that made them ends, on its one ordered channel.
    park_out: Vec<ParkRequest>,
    /// Asks of the login engine the per-frame arms made, sent with the verbs' own.
    login_out: Vec<GlueLogin>,
    /// The server alert's fetch while it runs, started once per process at the glue init.
    alert_fetch: Option<crossbeam_channel::Receiver<Option<Vec<u8>>>>,
    /// The text a finished fetch left for the next frame (`alertReady`, and the buffer past its
    /// prefix).
    alert_ready: Option<String>,
    /// The index `EnterWorld` writes to `lastCharacterIndex` before it returns.
    last_character: Option<i32>,
    /// The scripted run's character (`WOW_CHAR` or its `.probe-identity` entry), picked once on
    /// the stock screen as a player would: its row selected, then the screen's Enter World.
    scripted_pick: Option<String>,
    /// [`Self::scripted_pick`] waits for the stock roster to have loaded.
    roster_loaded: bool,
    /// A roster loaded since the AddOn registry was last built: the AddOns screen's characters.
    addons_stale: bool,
    /// The scripted pick was read, on the first glue VM: it answers the first roster only.
    scripted_read: bool,
    /// The glue VM that holds the select screen's fallback stage; the race catalog can land after
    /// the VM is seated.
    staged_vm: Option<u64>,
    /// The glue VM that holds the create screen's tables.
    create_vm: Option<u64>,
}

impl GlueMgr {
    /// Read the cells the VM's verbs move: the realm list's, the select screen's and the current
    /// screen's name. A VM not yet seated holds none of the manager's.
    fn pull(&mut self, script: &UiScript) {
        if self.vm != Some(script.session()) {
            return;
        }
        self.screen = script.glue_screen();
        self.realm_cells = script.glue_realm_cells();
        self.select_cells = script.glue_select_cells();
    }

    /// The record the last character list reply carried for `guid`: what the scene drive builds the
    /// selected character from (the reference reads the select record's own copy).
    pub(crate) fn roster_character(&self, guid: u64) -> Option<&Character> {
        self.roster.iter().find(|c| c.guid == guid)
    }

    /// The alert fetch the glue init began.
    pub(crate) fn set_alert_fetch(&mut self, fetch: crossbeam_channel::Receiver<Option<Vec<u8>>>) {
        self.alert_fetch = Some(fetch);
    }

    /// A finished fetch's alert becomes ready; one that found none, or died, ends the wait.
    fn poll_alert(&mut self) {
        let Some(fetch) = &self.alert_fetch else {
            return;
        };
        match fetch.try_recv() {
            Ok(alert) => {
                self.alert_fetch = None;
                self.alert_ready = alert.map(|text| String::from_utf8_lossy(&text).into_owned());
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
            Err(crossbeam_channel::TryRecvError::Disconnected) => self.alert_fetch = None,
        }
    }

    /// The top of the glue update: a ready alert first runs the status dialog's button (the
    /// screen state's cancel), fires `SHOW_SERVER_ALERT` with the text, and is spent.
    fn show_alert(&mut self, asks: &mut Vec<GlueLogin>) {
        if let Some(text) = self.alert_ready.take() {
            self.status_dialog_click(asks);
            self.outbox.push(Outgoing::ServerAlert(text));
        }
    }

    fn notice(&self, notice: GlueNotice) -> NoticeState {
        let mut state = self.notices.map(|n| n[notice as usize]).unwrap_or_default();
        // Deviation from 3.3.5a: skip the first-run agreement screens for this session. Keep the
        // read* CVars unchanged; treating a notice as handled is not recording acceptance.
        state.accepted = true;
        state.show_notice = false;
        state
    }

    fn open(&mut self, which: &'static str, text: Option<Text>) {
        self.outbox.push(Outgoing::Open {
            which,
            text,
            data: None,
        });
    }

    /// The glue login.
    fn login(&mut self, account: String, password: String, asks: &mut Vec<GlueLogin>) {
        if !self.notice(GlueNotice::Tos).accepted
            || !self.notice(GlueNotice::Eula).accepted
            || self.state != ScreenState::Idle
        {
            return;
        }
        if account.is_empty() {
            self.open("OKAY", Some(Text::Key("LOGIN_ENTER_NAME")));
            return;
        }
        if password.is_empty() {
            self.open("OKAY", Some(Text::Key("LOGIN_ENTER_PASSWORD")));
            return;
        }
        self.begin_logon();
        asks.push(GlueLogin::Submit { account, password });
    }

    /// Login's own state edge: the cells cleared, the latch down, state 1, and the `CANCEL` dialog
    /// with no text.
    fn begin_logon(&mut self) {
        self.cells = LoginCells::default();
        self.auth_final = false;
        self.state = ScreenState::Logon;
        self.open("CANCEL", None);
    }

    /// `StatusDialogClick`.
    fn status_dialog_click(&mut self, asks: &mut Vec<GlueLogin>) {
        match self.state {
            // The pending operation's callback; none is pending outside an operation.
            ScreenState::Idle => {}
            // The logon cancelled, state 0.
            ScreenState::Logon => {
                asks.push(GlueLogin::Abandon);
                self.state = ScreenState::Idle;
            }
            // (states 2 and 3): the operation completes `RESPONSE_CANCELLED` and the roster is torn
            // down. A world connect's next tick takes the failure arm without a dialog, dropping
            // the world socket and raising the realm list; a character list's asks for the list
            // again.
            ScreenState::Connect | ScreenState::CharList => {
                self.op.complete(false, STATUS_CANCELLED);
                self.outbox.push(Outgoing::Teardown);
            }
            // `0x4d98d0`'s state-11 arm: state 0, and the roster asked for.
            ScreenState::WorldLogin => {
                self.state = ScreenState::Idle;
                self.get_character_list();
            }
            // (states 4, 5, 6 and 10): the operation cancelled, state 0, nothing sent.
            ScreenState::RealmList
            | ScreenState::CreateCharacter
            | ScreenState::DeleteCharacter
            | ScreenState::EnterWorld => {
                self.op.complete(false, STATUS_CANCELLED);
                self.state = ScreenState::Idle;
            }
            // (states 7, 8 and 9): state 0; the service's answer still lands.
            ScreenState::RenameCharacter
            | ScreenState::DeclineCharacter
            | ScreenState::CustomizeCharacter => self.state = ScreenState::Idle,
        }
    }

    /// The asks the per-frame arms made of the login engine and of the IO thread.
    fn take_asks(&mut self) -> (Vec<GlueLogin>, Vec<ParkRequest>) {
        (
            std::mem::take(&mut self.login_out),
            std::mem::take(&mut self.park_out),
        )
    }

    /// The tail of `GetCharacterListUpdate`: state 3, the `CHAR_LIST_RETRIEVING` dialog and the
    /// query (operation 6 at status `0x2a`, then `CMSG_CHAR_ENUM` on the world link). With no
    /// link the operation fails `RESPONSE_FAILED_TO_CONNECT` at once. State 11, a refused character
    /// login (`0x4d95c0`'s first test), returns before any of it.
    fn get_character_list(&mut self) {
        if self.state == ScreenState::WorldLogin {
            return;
        }
        self.state = ScreenState::CharList;
        self.open("CANCEL", Some(Text::Key("CHAR_LIST_RETRIEVING")));
        self.op = Operation::begin(OpKind::CharList, STATUS_CHAR_LIST_RETRIEVING);
        if !self.connected {
            self.op.complete(false, STATUS_FAILED_TO_CONNECT);
        } else {
            self.park_out.push(CharRequest::Enumerate.into());
        }
    }

    /// The glue character create (`0x4d8c60`): state 5, the `CHAR_CREATE_IN_PROGRESS` dialog and
    /// the request. A paid change of an existing character is not built: it fails in the dialog.
    fn create_character(&mut self, c: benilla_ui::script::GlueCharCreate) {
        if let Some((guid, flags)) = c.existing {
            self.change_character(guid, flags, c);
            return;
        }
        self.state = ScreenState::CreateCharacter;
        self.open("CANCEL", Some(Text::Key("CHAR_CREATE_IN_PROGRESS")));
        if !self.connected {
            self.state = ScreenState::Idle;
            self.open("OKAY", Some(status_text(STATUS_FAILED_TO_CONNECT).0));
            return;
        }
        self.park_out.push(
            CharRequest::Create(benilla_protocol::CharCreateReq {
                name: c.name,
                race: c.race,
                class: c.class,
                gender: c.sex,
                skin: c.skin,
                face: c.face,
                hair_style: c.hair_style,
                hair_color: c.hair_color,
                facial_hair: c.facial_hair,
            })
            .into(),
        );
    }

    /// A paid change of an existing character (`0x4e0380`): its customize flags pick a race change
    /// (`0x100000`), a faction change (`0x10000`) or a customize, each state 9, its `CANCEL` dialog
    /// and the request, which carries the create screen's look.
    fn change_character(&mut self, guid: u64, flags: u32, c: benilla_ui::script::GlueCharCreate) {
        use benilla_protocol::messages::{self, opcode};
        if guid == 0 || c.name.is_empty() {
            return;
        }
        let (op, key) = if flags & 0x0010_0000 != 0 {
            (opcode::CMSG_CHAR_RACE_CHANGE, "RACE_CHANGE_IN_PROGRESS")
        } else if flags & 0x0001_0000 != 0 {
            (
                opcode::CMSG_CHAR_FACTION_CHANGE,
                "FACTION_CHANGE_IN_PROGRESS",
            )
        } else {
            (opcode::CMSG_CHAR_CUSTOMIZE, "CHAR_CUSTOMIZE_IN_PROGRESS")
        };
        let req = messages::CharChangeReq {
            guid,
            name: c.name,
            gender: c.sex,
            skin: c.skin,
            face: c.face,
            hair_style: c.hair_style,
            hair_color: c.hair_color,
            facial_hair: c.facial_hair,
            race: c.race,
        };
        let body = if op == opcode::CMSG_CHAR_CUSTOMIZE {
            messages::char_customize(&req)
        } else {
            messages::char_faction_change(&req)
        };
        self.service(ScreenState::CustomizeCharacter, key, op, body);
    }

    /// `RenameCharacter` past its checks (`0x4d8d20`): state 7, `CHAR_RENAME_IN_PROGRESS` and the
    /// request.
    fn rename_character(&mut self, guid: u64, name: &str) {
        use benilla_protocol::messages::{self, opcode};
        let body = messages::char_rename(guid, name);
        self.service(
            ScreenState::RenameCharacter,
            "CHAR_RENAME_IN_PROGRESS",
            opcode::CMSG_CHAR_RENAME,
            body,
        );
    }

    /// `DeclineCharacter` past its checks (`0x4d9a40`): state 8, `CHAR_DECLINE_IN_PROGRESS` and the
    /// request.
    fn decline_character(&mut self, guid: u64, name: &str, cases: &[String; 5]) {
        use benilla_protocol::messages::{self, opcode};
        let body = messages::set_player_declined_names(guid, name, cases);
        self.service(
            ScreenState::DeclineCharacter,
            "CHAR_DECLINE_IN_PROGRESS",
            opcode::CMSG_SET_PLAYER_DECLINED_NAMES,
            body,
        );
    }

    /// A character service's send: its state, the `CANCEL` dialog with its text, the request.
    fn service(&mut self, state: ScreenState, key: &'static str, op: u16, body: Vec<u8>) {
        self.state = state;
        self.open("CANCEL", Some(Text::Key(key)));
        if !self.connected {
            self.state = ScreenState::Idle;
            self.open("OKAY", Some(status_text(STATUS_FAILED_TO_CONNECT).0));
            return;
        }
        self.park_out
            .push(CharRequest::Service { opcode: op, body }.into());
    }

    /// `SMSG_CHAR_RENAME` (`0x4da090`): the dialog closed; a refusal answers
    /// `FORCE_RENAME_CHARACTER`, the name-in-use code with its token, any other with
    /// `CHAR_RENAME_FAILED`; a success renames the record and, for the selected one, enters the
    /// world. Deviation: `CHAR_RENAME_FAILED` goes as its key, where the reference passes its text,
    /// which the stock handler's `_G[message]` cannot read.
    fn on_rename(&mut self, r: benilla_protocol::messages::CharRenameResult) {
        debug!("glue: rename result {:#04x} {:?}", r.result, r.renamed);
        self.state = ScreenState::Idle;
        self.outbox.push(Outgoing::Close);
        let Some((guid, name)) = r.renamed.filter(|_| r.result == 0) else {
            let token = if r.result == 0x32 {
                status_text(0x32).0
            } else {
                Text::Key("CHAR_RENAME_FAILED")
            };
            self.outbox.push(Outgoing::ForceRename(token));
            return;
        };
        if let Some(c) = self.roster.iter_mut().find(|c| c.guid == guid) {
            move_character_state(self.realm.as_ref(), &c.name, &name);
            c.name = name;
            c.flags &= !(benilla_protocol::CHARACTER_FLAG_RENAME | 0x0200_0000);
            self.changed_rows.push(c.clone());
            self.addons_stale = true;
            self.outbox.push(Outgoing::Updated(guid));
        }
        self.enter_after = Some(guid);
    }

    /// `SMSG_CHAR_CUSTOMIZE` (`0x4d9190`) and `SMSG_CHAR_FACTION_CHANGE` (`0x4d92d0`): a refusal
    /// opens `OKAY` with its text; a success applies the look (and a race) to the record, clears
    /// its paid-service flags (`0x110001`), closes the dialog and puts the character screen up.
    fn on_change(&mut self, r: benilla_protocol::messages::CharChangeResult, faction: bool) {
        debug!(
            "glue: {} result {:#04x} {:?}",
            if faction {
                "faction change"
            } else {
                "customize"
            },
            r.result,
            r.applied
        );
        self.state = ScreenState::Idle;
        let Some(a) = r.applied.filter(|_| r.result == 0) else {
            let text = match (r.result, faction) {
                (0x32, _) => status_text(0x32).0,
                (_, false) => Text::Key("CHAR_CUSTOMIZE_FAILED"),
                (0x3d, true) => Text::Key("CHAR_FACTION_CHANGE_STILL_IN_GUILD"),
                (0x3e, true) => Text::Key("CHAR_FACTION_CHANGE_RACECLASS_RESTRICTED"),
                (0x3f, true) => Text::Key("CHAR_FACTION_CHANGE_CHOOSE_RACE"),
                (0x40, true) => Text::Key("CHAR_FACTION_CHANGE_ARENA_LEADER"),
                (0x41, true) => Text::Key("CHAR_FACTION_CHANGE_DELETE_MAIL"),
                (0x42, true) => Text::Key("CHAR_FACTION_CHANGE_SWAP_FACTION"),
                (0x43, true) => Text::Key("CHAR_FACTION_CHANGE_RACE_ONLY"),
                (0x44, true) => Text::Key("CHAR_FACTION_CHANGE_GOLD_LIMIT"),
                (0x45, true) => Text::Key("CHAR_FACTION_CHANGE_FORCE_LOGIN"),
                (_, true) => Text::Key("CHAR_FACTION_CHANGE_FAILED"),
            };
            self.open("OKAY", Some(text));
            return;
        };
        if let Some(c) = self.roster.iter_mut().find(|c| c.guid == a.guid) {
            if c.name != a.name {
                move_character_state(self.realm.as_ref(), &c.name, &a.name);
                c.name = a.name.clone();
                self.addons_stale = true;
            }
            c.gender = a.gender;
            c.skin = a.skin;
            c.face = a.face;
            c.hair_style = a.hair_style;
            c.hair_color = a.hair_color;
            c.facial_hair = a.facial_hair;
            if a.race != 0 {
                c.race = a.race;
            }
            c.customize_flags &= !0x0011_0001;
            self.changed_rows.push(c.clone());
            self.outbox.push(Outgoing::Updated(a.guid));
        }
        self.outbox.push(Outgoing::Close);
        self.outbox.push(Outgoing::Screen("charselect"));
    }

    /// `SMSG_SET_PLAYER_DECLINED_NAMES_RESULT` (`0x4da190`): the dialog closed; a refusal answers
    /// `FORCE_DECLINE_CHARACTER` with `CHAR_DECLINE_FAILED`; a success flags the record declined
    /// (`0x2000000`) and, for the selected one, enters the world.
    fn on_declined(&mut self, r: benilla_protocol::messages::DeclinedNamesResult) {
        debug!("glue: declension result {} for {:#x}", r.result, r.guid);
        self.state = ScreenState::Idle;
        self.outbox.push(Outgoing::Close);
        if r.result != 0 {
            self.outbox.push(Outgoing::ForceDecline);
            return;
        }
        if let Some(c) = self.roster.iter_mut().find(|c| c.guid == r.guid) {
            c.flags |= 0x0200_0000;
        }
        self.enter_after = Some(r.guid);
    }

    /// The glue character delete: state 6, the `CHAR_DELETE_IN_PROGRESS` dialog and the request.
    fn delete_character(&mut self, guid: u64) {
        if guid == 0 {
            return;
        }
        self.state = ScreenState::DeleteCharacter;
        self.open("CANCEL", Some(Text::Key("CHAR_DELETE_IN_PROGRESS")));
        if !self.connected {
            self.state = ScreenState::Idle;
            self.open("OKAY", Some(status_text(STATUS_FAILED_TO_CONNECT).0));
            return;
        }
        self.park_out.push(CharRequest::Delete(guid).into());
    }

    /// The completion of states 5 and 6. A create's success closes the dialog, fires
    /// `SELECT_LAST_CHARACTER` and puts the character screen up, whose show asks for the list; a
    /// delete's fires `SELECT_FIRST_CHARACTER` and asks for the list itself. A failure re-opens
    /// the dialog with `OKAY` and the result's text, state 0.
    fn on_char_result(&mut self, action: benilla_protocol::CharAction, code: u8) {
        use benilla_protocol::{messages, CharAction};
        match (self.state, action) {
            (ScreenState::CreateCharacter, CharAction::Create) => {
                self.state = ScreenState::Idle;
                if code == messages::CHAR_CREATE_SUCCESS {
                    self.outbox.push(Outgoing::Close);
                    self.outbox.push(Outgoing::SelectLast);
                    self.outbox.push(Outgoing::Screen("charselect"));
                } else {
                    self.open("OKAY", Some(status_text(code).0));
                }
            }
            (ScreenState::DeleteCharacter, CharAction::Delete) => {
                self.state = ScreenState::Idle;
                if code == messages::CHAR_DELETE_SUCCESS {
                    self.outbox.push(Outgoing::SelectFirst);
                    self.get_character_list();
                } else {
                    self.open("OKAY", Some(status_text(code).0));
                }
            }
            _ => {}
        }
    }

    /// Take `s` as the glue VM: state 0, the login cells cleared, and the slots that outlive a glue
    /// state seeded into it (the saved account, the realm and select cells, the select screen's
    /// fallback stage). The scripted pick is read with the first VM.
    fn seat(&mut self, s: &mut UiScript, tables: CreateTables, saved_account: &str) {
        self.vm = Some(s.session());
        self.state = ScreenState::Idle;
        self.cells = LoginCells::default();
        self.auth_final = false;
        s.set_glue_saved_account(saved_account);
        s.set_glue_realm_cells(self.realm_cells);
        s.set_glue_select_cells(self.select_cells);
        if !self.scripted_read {
            self.scripted_read = true;
            // A rig picks its own body, which it may have to create first (`capture::probe_rig`).
            self.scripted_pick = crate::runtime::run_mode::fast_path_character()
                .filter(|name| !name.is_empty() && std::env::var_os("WOW_RIG").is_none());
        }
        self.stage(s, tables);
        self.holder_moved = true;
    }

    /// `GetSelectBackgroundModel`'s stage off the roster, race 2's file string, once per VM.
    /// `GetSelectBackgroundModel`'s stage off the roster, race 2's file string, and the tables the
    /// create screen reads ([`glue_create_catalog`]), each once per VM as its tables land.
    fn stage(&mut self, s: &mut UiScript, tables: CreateTables) {
        let vm = Some(s.session());
        if self.staged_vm != vm {
            if let Some(orc) = tables.create.and_then(|c| c.race_file(2)) {
                s.set_glue_default_background(orc);
                self.staged_vm = vm;
            }
        }
        if self.create_vm != vm {
            if let (Some(create), Some(classes), Some(factions)) =
                (tables.create, tables.classes, tables.factions)
            {
                s.set_glue_create_catalog(glue_create_catalog(create, classes, factions));
                self.create_vm = vm;
            }
        }
    }

    /// The glue VM's AddOn registry over the realm's characters.
    fn register_addons(
        &self,
        s: &mut UiScript,
        reply: Option<&benilla_protocol::messages::AddonReply>,
    ) {
        let realm = s
            .cvar(benilla_session::realm_select::CVAR_REALM_NAME)
            .unwrap_or_default();
        let roster: Vec<String> = self.roster.iter().map(|c| c.name.clone()).collect();
        crate::ui_host::script::addons::register_for_glue(s, &realm, &roster, reply);
    }

    /// The glue world entry (`0x4d9bd0`) for the record at the VM's selection: nothing with no
    /// realm selected, no record there or no world link; a record locked for a transfer (flag
    /// `0x4`) or by billing (`0x1000000`) opens `OKAY` with its text, one flagged for a rename
    /// (`0x4000`) answers `FORCE_RENAME_CHARACTER`, neither entering. Otherwise
    /// `lastCharacterIndex` takes the selection and the state goes to 10, whose poll draws the
    /// loading screen, runs the game init with the record (`0x4db8f5`) and only on its next pass
    /// sends the login (`0x4db95a`): the app enters the world on the pick
    /// ([`crate::glue::char_select::WorldEntryCommitted`]) and the UI load owes the login.
    fn enter_world(&mut self, index: i32) -> EnterWorld {
        if self.selected.is_none() || !self.connected {
            return EnterWorld::Nothing;
        }
        let Some(character) = usize::try_from(index).ok().and_then(|i| self.roster.get(i)) else {
            return EnterWorld::Nothing;
        };
        let (guid, flags) = (character.guid, character.flags);
        if flags & 0x4 != 0 {
            self.open("OKAY", Some(Text::Key("CHAR_LOGIN_LOCKED_FOR_TRANSFER")));
            return EnterWorld::Nothing;
        }
        if flags & 0x0100_0000 != 0 {
            self.open("OKAY", Some(Text::Key("CHAR_LOGIN_LOCKED_BY_BILLING")));
            return EnterWorld::Nothing;
        }
        if flags & benilla_protocol::CHARACTER_FLAG_RENAME != 0 {
            return EnterWorld::Rename("CHAR_RENAME_DESCRIPTION");
        }
        self.last_character = Some(index);
        if self.state == ScreenState::EnterWorld {
            return EnterWorld::Nothing;
        }
        self.state = ScreenState::EnterWorld;
        EnterWorld::Picked(guid)
    }

    /// `RequestRealmList`'s body: state 4, the dialog when asked, and the query (`0x5ab840`,
    /// `COP_GET_REALMS` at `REALM_LIST_IN_PROGRESS`).
    fn request_realm_list(&mut self, dialog: bool) {
        self.state = ScreenState::RealmList;
        if dialog {
            self.open("CANCEL", Some(Text::Key("REALM_LIST_IN_PROGRESS")));
        }
        self.op = Operation::begin(OpKind::GetRealms, STATUS_REALM_LIST_IN_PROGRESS);
        self.park_out.push(RealmRequest::Refresh.into());
    }

    /// `CancelRealmListQuery`: in state 4 only, the query completes cancelled and the state goes to
    /// 0; nothing is sent, so a late reply only fills the holder.
    fn cancel_realm_list_query(&mut self) {
        if self.state == ScreenState::RealmList {
            self.op.complete(false, STATUS_CANCELLED);
            self.state = ScreenState::Idle;
        }
    }

    /// The realm connect for the realm `ChangeRealm` named, `realmName` already set to it: the
    /// selection, state 2, the `GAME_SERVER_LOGIN` dialog and the connect. With a world connection
    /// up the reference drops it first and begins the same connect from the disconnect handler;
    /// here the drop is asked first and the connect follows at once, so a failed query finds no
    /// session.
    fn connect_to_realm(&mut self, name: &str) {
        if let Some(r) = select_by_name(&self.holder, name) {
            self.selected = Some(r);
        }
        if self.connected {
            // The world connection drops before anything is asked of realmd.
            self.park_out.push(RealmRequest::Leave.into());
        }
        self.connected = false;
        self.state = ScreenState::Connect;
        self.open("CANCEL", Some(Text::Key("GAME_SERVER_LOGIN")));
        self.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
        self.queue = QueueEstimate::default();
        // The connect's own query.
        self.park_out.push(RealmRequest::Refresh.into());
    }

    /// A realm list reply: the holder filled, then the pending operation's arm. A query's success
    /// is `REALM_LIST_SUCCESS`; a connect's dials the selected realm, or the one `realm_name`
    /// names, and completes only through the dial (the reference sets no status); no answer
    /// fails either `REALM_LIST_FAILED`.
    fn on_realm_list(&mut self, realms: Vec<RealmInfo>, failed: bool, realm_name: &str) {
        if !failed {
            self.holder = realms;
            self.holder_moved = true;
        }
        if !self.op.awaiting_list || self.op.done {
            return;
        }
        self.op.awaiting_list = false;
        if failed {
            self.op.complete(false, STATUS_REALM_LIST_FAILED);
            return;
        }
        match self.op.kind {
            OpKind::GetRealms => self.op.complete(true, STATUS_REALM_LIST_SUCCESS),
            OpKind::Connect => {
                if self.selected.is_none() {
                    self.selected = select_by_name(&self.holder, realm_name);
                }
                match &self.selected {
                    Some(r) => {
                        info!("glue: the connect dials {:?}", r.name);
                        // Stamped with the abandon generation as it is sent.
                        self.park_out.push(
                            RealmRequest::Enter {
                                realm: r.clone(),
                                generation: 0,
                            }
                            .into(),
                        );
                    }
                    None => {
                        info!("glue: realmName {realm_name:?} names no listed realm");
                        self.op.complete(false, STATUS_REALM_LIST_REALM_NOT_FOUND);
                    }
                }
            }
            OpKind::Auth | OpKind::CharList => {}
        }
    }

    /// An unattended run's reconnect, its game still up, has no glue screens to press the realm or
    /// ask for the roster the kept pick answers: the list dials the realm last connected to.
    fn redial(&mut self) {
        let Some(realm) = self.selected.clone() else {
            return;
        };
        info!("glue: the reconnect dials {:?}", realm.name);
        self.park_out.push(
            RealmRequest::Enter {
                realm,
                generation: 0,
            }
            .into(),
        );
    }

    /// A login stage off the IO thread. `glue_up` is whether the stock screens stand: a stage of
    /// an attempt the native policy made on its own (the `WOW_USER` fast path, a resubmit) shows
    /// as a login only there.
    fn on_stage(&mut self, stage: LoginStage, glue_up: bool) {
        match stage {
            LoginStage::Connecting => {
                if self.state == ScreenState::Idle && glue_up {
                    self.begin_logon();
                }
                if self.state == ScreenState::Logon {
                    self.cells.state = LOGIN_CONNECTING;
                    self.cells.result = 0;
                    log_grunt_state(self.cells.state, self.cells.result);
                }
            }
            // The SRP exchange is inside the native logon's one blocking call.
            LoginStage::Authenticating => {}
            // The world dial begins: a logon with no realm list to publish is done.
            LoginStage::Handshaking => self.on_logon_done(),
            // The connect completes `RESPONSE_CONNECTED`.
            LoginStage::WorldConnected => {
                if self.state == ScreenState::Connect && self.op.kind == OpKind::Connect {
                    self.op.complete(true, STATUS_RESPONSE_CONNECTED);
                }
            }
        }
    }

    /// The logon authenticated: login state 4, which arms the final latch.
    fn on_logon_done(&mut self) {
        if self.state == ScreenState::Logon {
            self.cells.state = LOGIN_AUTHENTICATED;
            self.cells.result = 0;
            self.auth_final = true;
            log_grunt_state(self.cells.state, self.cells.result);
        }
    }

    /// A failure before the roster.
    fn on_failed(&mut self, msg: &LoginFailedMessage) {
        match self.state {
            ScreenState::Logon => {
                let cells = match msg.refusal {
                    Some(LoginRefusal::Logon(byte)) => {
                        realmd_result(byte, benilla_protocol::LogonReply::Challenge)
                    }
                    Some(LoginRefusal::LogonProof(byte)) => {
                        realmd_result(byte, benilla_protocol::LogonReply::Proof)
                    }
                    // A dial that never connected reports `LOGIN_SERVER_DOWN` and then the
                    // unexpected disconnect (result `0xff`), so the dialog the next tick shows is
                    // the last, `DISCONNECTED`; a transport failure after the connect is that
                    // disconnect alone.
                    _ => Some((LOGIN_FAILED_STATE, RESULT_DISCONNECTED)),
                };
                if let Some((state, result)) = cells {
                    self.cells.state = state;
                    self.cells.result = result;
                    log_grunt_state(state, result);
                }
            }
            // The character list query's reply never came: a Warden exchange benilla cannot answer
            // ended the roster (the park's `char_enum`), the one failure it reports. The query
            // completes failed with the words, and the link is gone.
            ScreenState::CharList if self.op.kind != OpKind::CharList || self.op.done => {}
            ScreenState::Connect | ScreenState::CharList => {
                if self.state == ScreenState::CharList {
                    self.connected = false;
                }
                let status = match msg.refusal {
                    Some(LoginRefusal::World(code)) => code,
                    Some(LoginRefusal::Logon(_) | LoginRefusal::LogonProof(_)) => {
                        STATUS_RESPONSE_FAILURE
                    }
                    None if msg.terminal => STATUS_RESPONSE_FAILURE,
                    None => STATUS_FAILED_TO_CONNECT,
                };
                self.op.complete(false, status);
                // A Warden exchange benilla cannot answer has no reference status: its own words.
                if msg.terminal && msg.refusal.is_none() {
                    self.op.raw = Some(msg.reason.clone());
                }
            }
            _ => {}
        }
    }

    /// State 2's failure arm: the dialog unless cancelled, state 0, a cancel's world socket
    /// dropped; `AUTH_FAILED` from the character screen goes back to login; every other status
    /// tears the roster down and raises the realm list, or with no realm held asks for one.
    fn world_failed(&mut self) {
        let status = self.op.status;
        if status != STATUS_CANCELLED {
            let (text, code) = match self.op.text() {
                Some(Text::Raw(t)) => (Text::Raw(t), None),
                _ => status_text(status),
            };
            match code.and_then(|c| URL_STATUSES.iter().find(|(s, _)| *s == c)) {
                Some((_, url)) => self.outbox.push(Outgoing::Open {
                    which: "OKAY_WITH_URL",
                    text: Some(text),
                    data: Some(url.to_string()),
                }),
                None => self.open("OKAY", Some(text)),
            }
        }
        self.state = ScreenState::Idle;
        self.connected = false;
        if status == STATUS_CANCELLED {
            self.login_out.push(GlueLogin::CancelWorld);
        }
        if status == STATUS_AUTH_FAILED {
            if self.screen.eq_ignore_ascii_case("charselect") {
                self.outbox.push(Outgoing::Screen("login"));
            }
            return;
        }
        self.outbox.push(Outgoing::Teardown);
        if self.holder.is_empty() {
            self.request_realm_list(true);
        } else {
            self.outbox.push(Outgoing::Close);
            self.outbox.push(Outgoing::Rebuild);
        }
    }

    /// One queue packet: the operation is re-armed as the queue's, status `AUTH_WAIT_QUEUE` and not
    /// complete, and the ring takes a sample.
    fn on_queued(&mut self, position: Option<u32>, realm: Option<String>, now_ms: u32) {
        if self.state != ScreenState::Connect {
            return;
        }
        self.op = Operation::begin(OpKind::Auth, STATUS_WAIT_QUEUE);
        self.queue_realm = realm;
        if let Some(p) = position {
            self.queue.sample(p, now_ms);
        }
    }

    /// A roster reply from the current link stores the roster and completes the operation
    /// `CHAR_LIST_RETRIEVED` through the status set, which overwrites the status whatever it was: a
    /// reply that lands between a Cancel and the tick that takes it turns the cancel into a load,
    /// as the reference's does, and a second reply replaces the first.
    ///
    /// Deviation: the reference's handler completes whichever operation is current; here only the
    /// character list's does, in state 3, and a reply of another cause (a roster nothing of the
    /// screen asked for) or of another link (before a realm change) completes nothing. Those
    /// replies cannot be told from the operation they would be applied to in the reference, which
    /// has one link and one request in flight; here the IO thread's park serves several.
    fn on_roster(&mut self, roster: Vec<Character>, cause: RosterCause, epoch: u64) {
        if cause != RosterCause::Asked
            || epoch != self.link
            || self.state != ScreenState::CharList
            || self.op.kind != OpKind::CharList
        {
            return;
        }
        self.characters = roster.len().min(usize::from(u16::MAX)) as u16;
        self.roster = roster;
        self.op.complete(true, STATUS_CHAR_LIST_RETRIEVED);
    }

    /// The roster ask failed on the stream: the query completes `CHAR_LIST_FAILED`
    /// (status 0, `0x2c`), which the tick opens as `OKAY`. The session ends behind it as a
    /// dropped socket does, so the disconnect handler follows.
    fn on_roster_failed(&mut self, epoch: u64) {
        if epoch != self.link
            || self.state != ScreenState::CharList
            || self.op.kind != OpKind::CharList
        {
            return;
        }
        self.op.complete(false, STATUS_CHAR_LIST_FAILED);
    }

    /// The world server accepted the authentication: the link is up, and in state 2 the
    /// authentication completes `AUTH_OK`, which the tick shows and takes down the success arm.
    fn on_world_authenticated(&mut self, realm: benilla_protocol::RealmInfo, epoch: u64) {
        self.connected = true;
        self.link = epoch;
        self.realm = Some(realm);
        if self.state == ScreenState::Logon {
            // A logon whose world half finished inside one frame.
            self.on_logon_done();
            self.tick();
        }
        if self.state != ScreenState::Connect {
            return;
        }
        self.op = Operation::begin(OpKind::Auth, STATUS_AUTHENTICATING);
        self.op.complete(true, STATUS_AUTH_OK);
    }

    /// The session ended. A logout or a refused character login ends only the world: the link is
    /// kept (reach no close), so the screen's roster ask goes out on it (`IsConnectedToServer`,
    /// `0x4dda50`). Over (`session_over`), the disconnect handler: state 0, and
    /// `DISCONNECTED_FROM_SERVER`, which the stock screens answer with the login screen and the
    /// `DISCONNECTED` dialog. An unattended reconnect is no disconnect to the screens.
    ///
    /// Out of state 2 it fires the event; in state 2 a completed, failed operation opens `OKAY`
    /// with its text instead. The handler's first test, that the dropped connection is
    /// client services' current one (else "Invalid disconnect"), has no native counterpart: the IO
    /// thread holds one session and reports only its own end.
    fn on_disconnected(
        &mut self,
        end: benilla_protocol::SessionEnd,
        session_over: bool,
        kick_reason: u8,
    ) {
        if end == benilla_protocol::SessionEnd::LoggedOut {
            return;
        }
        self.connected = false;
        if !session_over {
            return;
        }
        let was_connect = self.state == ScreenState::Connect;
        self.state = ScreenState::Idle;
        let op = std::mem::take(&mut self.op);
        match op.text() {
            Some(text) if was_connect && !op.ok => self.open("OKAY", Some(text)),
            _ => self.outbox.push(Outgoing::Disconnected(kick_reason)),
        }
    }

    /// The character-login-failed handler (`0x6b2070`): the reason byte cancels the
    /// entry with its status, and the way back to `charselect` enters state 11 (`0x4066a0`).
    fn on_char_login_failed(&mut self, result: u8) {
        self.char_login_refusal = match result {
            1 => "CHAR_LOGIN_NO_WORLD",
            2 => "CHAR_LOGIN_DUPLICATE_CHARACTER",
            3 => "CHAR_LOGIN_NO_INSTANCES",
            4 => "CHAR_LOGIN_DISABLED",
            5 => "CHAR_LOGIN_NO_CHARACTER",
            6 => "CHAR_LOGIN_LOCKED_FOR_TRANSFER",
            7 => "CHAR_LOGIN_LOCKED_BY_BILLING",
            8 => "CHAR_LOGIN_LOCKED_BY_MOBILE_AH",
            _ => "CHAR_LOGIN_FAILED",
        };
        info!(
            "glue: character login refused ({result}) — {}",
            self.char_login_refusal
        );
        self.state = ScreenState::WorldLogin;
    }

    /// The per-frame arms of the glue update that run without a new message.
    fn tick(&mut self) {
        match self.state {
            ScreenState::Logon => {
                // Every login state but PIN_WAIT reaches the dialog arm.
                if self.cells.state != LOGIN_PIN_WAIT {
                    self.show_login_dialog();
                }
                if self.auth_final {
                    // The auth latch moves the state through 0, the idle test passes and the
                    // connect begins at `CSTATUS_CONNECTING`, its ring cleared, with no dialog of
                    // its own; the logon's list is its query's reply.
                    self.state = ScreenState::Connect;
                    self.auth_final = false;
                    self.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
                    self.queue = QueueEstimate::default();
                    return;
                }
                // A failed logon is cancelled and the state goes to 0. The patch state waits on a
                // downloader benilla does not have; its dialog's Cancel ends it.
                if self.cells.state == LOGIN_FAILED_STATE {
                    self.state = ScreenState::Idle;
                }
            }
            ScreenState::Connect => self.tick_connect(),
            // `0x4dab40`'s state-11 arm: the refusal's `OKAY`, signalled every frame.
            ScreenState::WorldLogin => {
                let open = Outgoing::Open {
                    which: "OKAY",
                    text: Some(Text::Key(self.char_login_refusal)),
                    data: None,
                };
                if !self.outbox.contains(&open) {
                    self.outbox.push(open);
                }
            }
            ScreenState::CharList => self.tick_char_list(),
            ScreenState::RealmList => self.tick_realm_list(),
            // State 10's phases are the world entry's here; states 5 to 9 end on their results.
            ScreenState::CreateCharacter
            | ScreenState::DeleteCharacter
            | ScreenState::RenameCharacter
            | ScreenState::DeclineCharacter
            | ScreenState::CustomizeCharacter
            | ScreenState::EnterWorld
            | ScreenState::Idle => {}
        }
    }

    /// State 4's frame: the dialog re-texted, then a completed query's arm, success to state 0, the
    /// dialog closed and the rebuild, failure to `OKAY` with its text and state 0.
    fn tick_realm_list(&mut self) {
        if let Some(text) = self.op.text() {
            self.outbox.push(Outgoing::Update { text, button: None });
        }
        if !self.op.done {
            return;
        }
        self.state = ScreenState::Idle;
        if self.op.ok {
            self.outbox.push(Outgoing::Close);
            self.outbox.push(Outgoing::Rebuild);
        } else {
            let text = self.op.text();
            self.open("OKAY", text);
        }
    }

    /// State 2's frame: the dialog re-texted from the operation, then a completed operation's arm.
    fn tick_connect(&mut self) {
        if self.op.status == STATUS_WAIT_QUEUE {
            self.outbox.push(Outgoing::Queue);
        } else if let Some(text) = self.op.text() {
            self.outbox.push(Outgoing::Update { text, button: None });
        }
        if !self.op.done {
            return;
        }
        if !self.op.ok {
            self.world_failed();
        } else if self.op.kind == OpKind::Connect {
            // The connect done, the authentication begins.
            self.op = Operation::begin(OpKind::Auth, STATUS_AUTHENTICATING);
        } else {
            // State 0, the roster torn down, `charselect`, the queue ring cleared. The screen's own
            // `GetCharacterListUpdate` loads the roster.
            self.state = ScreenState::Idle;
            self.op = Operation::default();
            self.queue = QueueEstimate::default();
            self.outbox.push(Outgoing::Teardown);
            self.outbox.push(Outgoing::Screen("charselect"));
        }
    }

    /// State 3's frame: the dialog re-texted, then a completed query's arm. A cancel tears the
    /// roster down and raises the realm list (`RequestRealmList(1)`); any other failure opens
    /// `OKAY` with its text and goes to state 0; a success goes to state 0, closes the dialog and
    /// loads the roster.
    fn tick_char_list(&mut self) {
        if let Some(text) = self.op.text() {
            self.outbox.push(Outgoing::Update { text, button: None });
        }
        if !self.op.done {
            return;
        }
        if !self.op.ok {
            if self.op.status == STATUS_CANCELLED {
                self.outbox.push(Outgoing::Teardown);
                self.request_realm_list(true);
            } else {
                let text = self.op.text();
                self.open("OKAY", text);
                self.state = ScreenState::Idle;
            }
            return;
        }
        self.state = ScreenState::Idle;
        self.outbox.push(Outgoing::Close);
        self.outbox.push(Outgoing::Roster);
    }

    /// A dialog for the logon's `(state, result)` when it differs from the pair last shown.
    fn show_login_dialog(&mut self) {
        let c = self.cells;
        if c.state == c.shown_state && c.result == c.shown_result {
            return;
        }
        self.cells.shown_state = c.state;
        self.cells.shown_result = c.result;
        if c.state == LOGIN_FAILED_STATE {
            let Some(key) = usize::try_from(c.result)
                .ok()
                .and_then(|r| LOGIN_RESULT_KEYS.get(r))
            else {
                return;
            };
            // Parental control opens its own type with its URL's key, no HTML search (0x4d8104).
            if c.result == RESULT_PARENTAL_CONTROL {
                self.outbox.push(Outgoing::Open {
                    which: "PARENTAL_CONTROL",
                    text: Some(Text::Key(key)),
                    data: Some("AUTH_PARENTAL_CONTROL_URL".into()),
                });
                return;
            }
            self.outbox.push(Outgoing::Refusal {
                key,
                help: c.result == RESULT_LOGIN_FAILED,
            });
            return;
        }
        // No dialog outside the table, for DISCONNECTED (11) or SURVEY (12).
        let Some(key) = usize::try_from(c.state)
            .ok()
            .and_then(|s| LOGIN_STATE_KEYS.get(s))
        else {
            return;
        };
        if c.state == 0x0b || c.state == 0x0c {
            return;
        }
        self.open("CANCEL", Some(Text::Key(key)));
    }
}

/// The realm pick by name: the first realm in the holder whose name matches, case folded, whatever
/// its flags.
fn select_by_name(holder: &[RealmInfo], name: &str) -> Option<RealmInfo> {
    holder
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
        .cloned()
}

/// A realm record as the glue VM's holder takes it.
fn glue_realm(r: &RealmInfo) -> GlueRealm {
    GlueRealm {
        name: r.name.clone(),
        realm_type: r.realm_type,
        flags: r.flags,
        lock: r.lock,
        version: r.version,
        build: r.build,
        population: r.population,
        characters: r.characters,
        category: r.category,
    }
}

/// A world status's text and its code for the URL walk; a code past the table reads
/// `RESPONSE_FAILURE`.
fn status_text(code: u8) -> (Text, Option<u8>) {
    match STATUS_KEYS.get(usize::from(code)) {
        Some(key) => (Text::Key(key), Some(code)),
        None => (
            Text::Key(STATUS_KEYS[usize::from(STATUS_RESPONSE_FAILURE)]),
            Some(STATUS_RESPONSE_FAILURE),
        ),
    }
}

/// The manager, its step in the glue idle and its packet handlers.
pub(crate) fn plugin(app: &mut App) {
    use crate::net::NetHandlerApp;
    use benilla_protocol::SessionEventKind as K;
    app.init_resource::<GlueMgr>()
        // The glue idle (`0x4dab40`), after the frame's packets: the alert, the native
        // login's news and the screen state's arm, each raise with the `World` lent; the
        // status poll's screen move (`0x4dacd1`, `0x4dacf6`). Its world-entry leg is the game's
        // start ([`crate::game_start`]).
        .add_systems(
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Glue),
            (drive_glue_mgr, crate::glue::login::to_select_on_auth).chain(),
        )
        .net_handler(K::RealmSplit, on_realm_split)
        .net_handler(K::CharRename, on_char_service)
        .net_handler(K::CharCustomize, on_char_service)
        .net_handler(K::CharFactionChange, on_char_service)
        .net_handler(K::DeclinedNamesResult, on_char_service);
}

/// The paid character services' answers, read on the parked link: each raises in the packet's turn.
/// A rename's success closes the dialog (`0x4da0dc`) and updates the record (`0x4da143`) before the
/// handler reads the selection (`0x4da148`) and enters the world for the selected record
/// (`0x4da17b`); a declension's the same (`0x4da1a9`, `0x4da1f6`, `0x4da1fb`, `0x4da22e`).
pub(crate) fn on_char_service(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    use benilla_protocol::SessionEvent;
    step(world, |_, mgr, _| match ev {
        SessionEvent::CharRename(r) => mgr.on_rename(r),
        SessionEvent::CharCustomize(r) => mgr.on_change(r, false),
        SessionEvent::CharFactionChange(r) => mgr.on_change(r, true),
        SessionEvent::DeclinedNamesResult(r) => mgr.on_declined(r),
        _ => {}
    });
    // The answer's own events have fired: the selection is read after them, as its listeners left it.
    step(world, |world, mgr, _| {
        let Some(mut script) = glue_vm(world) else {
            return;
        };
        let Some(guid) = mgr.enter_after.take() else {
            return;
        };
        if script.glue_selected_guid() == Some(guid) {
            enter_world_step(world, mgr, &mut script);
        }
    });
}

/// A renamed character's local state moves with it (`0x4e2870`): its
/// `WTF\Account\<ACCOUNT>\<Realm>\<Name>` folder and the realm-less `WTF\Account\<ACCOUNT>\<Name>`.
fn move_character_state(realm: Option<&RealmInfo>, old: &str, new: &str) {
    let (Some(account), Some(realm)) = (crate::runtime::local_state::account(), realm) else {
        return;
    };
    let moves = [
        (
            crate::runtime::local_state::character_dir(&account, &realm.name, old),
            crate::runtime::local_state::character_dir(&account, &realm.name, new),
        ),
        (
            crate::runtime::local_state::character_legacy_dir(&account, old),
            crate::runtime::local_state::character_legacy_dir(&account, new),
        ),
    ];
    for (from, to) in moves {
        if let (Some(from), Some(to)) = (from, to) {
            if from.exists() {
                if let Err(e) = std::fs::rename(&from, &to) {
                    warn!("glue: moving {} to {}: {e}", from.display(), to.display());
                }
            }
        }
    }
}

/// `SMSG_REALM_SPLIT` (`0x4d8200`), read on the parked link, fires its glue event in the packet's
/// turn (`0x4d8258`).
pub(crate) fn on_realm_split(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    if let benilla_protocol::SessionEvent::RealmSplit(s) = ev {
        debug!("glue: realm split {s:?}");
        step(world, |_, mgr, _| mgr.outbox.push(Outgoing::SplitNotice(s)));
    }
}

/// The native login's messages the manager reads, as one parameter.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct LoginNews<'w, 's> {
    stages: MessageReader<'w, 's, LoginStageMessage>,
    failures: MessageReader<'w, 's, LoginFailedMessage>,
    queued: MessageReader<'w, 's, LoginQueuedMessage>,
    rosters: MessageReader<'w, 's, CharListMessage>,
    world_auths: MessageReader<'w, 's, WorldAuthMessage>,
    roster_failures: MessageReader<'w, 's, RosterFailedMessage>,
    realm_lists: MessageReader<'w, 's, RealmListMessage>,
    disconnects: MessageReader<'w, 's, DisconnectedMessage>,
    results: MessageReader<'w, 's, benilla_session::net::CharActionResultMessage>,
}

/// The scripted run's pick on the stock screen, once its roster has loaded: the named row's
/// `CharacterSelect_SelectCharacter` and the screen's own `CharacterSelect_EnterWorld`, the calls
/// a click on the row and on Enter World make, run with the `World` lent. A name off the roster
/// leaves the screen up.
fn scripted_pick(world: &mut World) {
    let chunk = with_mgr(world, |_, mgr| {
        if !std::mem::take(&mut mgr.roster_loaded) {
            return None;
        }
        let name = mgr.scripted_pick.take()?;
        let Some(row) = mgr
            .roster
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(&name))
        else {
            warn!("glue: WOW_CHAR={name} not on this account — showing the roster");
            return None;
        };
        info!(
            "glue: WOW_CHAR={name} — picking row {} on the stock screen",
            row + 1
        );
        Some(format!(
            "CharacterSelect_SelectCharacter({}) CharacterSelect_EnterWorld()",
            row + 1
        ))
    })
    .flatten();
    let Some(chunk) = chunk else {
        return;
    };
    if glue_vm(world).is_none() {
        return;
    }
    crate::ui_host::script::safe_world::lend(world, |s| {
        if let Err(e) = s.run(&chunk) {
            warn!("glue: the scripted pick raised: {e}");
        }
    });
    settle(world);
}

/// What `EnterWorld` did ([`GlueMgr::enter_world`]).
enum EnterWorld {
    /// A guard returned, or a flag arm opened its dialog.
    Nothing,
    /// The record is flagged for a rename: `FORCE_RENAME_CHARACTER` with this text.
    Rename(&'static str),
    /// The pick is on its way.
    Picked(u64),
}

/// The CVars each agreement is read from and written to.
fn notice_cvar(notice: GlueNotice) -> &'static str {
    match notice {
        GlueNotice::Tos => "readTOS",
        GlueNotice::Eula => "readEULA",
        GlueNotice::TerminationWithoutNotice => "readTerminationWithoutNotice",
        GlueNotice::Scanning => "readScanning",
        GlueNotice::Contest => "readContest",
    }
}

/// The glue VM while there is one: another handle on it, for a step that runs no Lua.
fn glue_vm(world: &World) -> Option<UiScript> {
    world
        .get_non_send_resource::<UiScript>()
        .filter(|s| s.vm_kind() == VmKind::Glue)
        .map(|s| s.share())
}

/// `f` over the manager, off the `World` for the length of it: it raises nothing, so no listener's
/// verb looks for the manager meanwhile.
fn with_mgr<R>(world: &mut World, f: impl FnOnce(&mut World, &mut GlueMgr) -> R) -> Option<R> {
    let mut mgr = world.remove_resource::<GlueMgr>()?;
    let out = f(world, &mut mgr);
    world.insert_resource(mgr);
    Some(out)
}

/// One step of the manager: `f` over it with the cells the VM moved read first, then
/// [`settle`]. The asks `f` makes of the login engine go out ahead of the arms' own.
fn step(world: &mut World, f: impl FnOnce(&mut World, &mut GlueMgr, &mut Vec<GlueLogin>)) {
    let vm = glue_vm(world);
    step_on(world, vm.as_ref(), f);
}

/// [`step`] on `vm`, the glue VM the step raises into: the `World`'s, or the calling one while
/// the lifecycle still holds it outside the `World` ([`run_request`]).
fn step_on(
    world: &mut World,
    vm: Option<&UiScript>,
    f: impl FnOnce(&mut World, &mut GlueMgr, &mut Vec<GlueLogin>),
) {
    with_mgr(world, |world, mgr| {
        if let Some(script) = vm {
            mgr.pull(script);
        }
        let mut logins = Vec::new();
        f(world, mgr, &mut logins);
        mgr.login_out.splice(0..0, logins);
    });
    settle_on(world, vm);
}

/// The end of a step, as 12340 raises in place: the VM's slots follow the manager, its asks go out
/// in the order made, and each event the step left fires with the `World` lent. A listener's own
/// verb runs nested inside its event ([`run_request`]), and what an event leaves is settled before
/// the next fires. With no glue VM the events wait for one.
fn settle(world: &mut World) {
    let vm = glue_vm(world);
    settle_on(world, vm.as_ref());
}

/// [`settle`] on `vm` ([`step_on`]).
fn settle_on(world: &mut World, vm: Option<&UiScript>) {
    let batch = with_mgr(world, |world, mgr| {
        send_asks(world, mgr);
        let mut script = vm?.share();
        seed(
            mgr,
            &mut script,
            world.get_resource::<benilla_session::realm_select::Realms>(),
        );
        Some(std::mem::take(&mut mgr.outbox))
    })
    .flatten()
    .unwrap_or_default();
    let Some(vm) = vm else {
        return;
    };
    for out in batch {
        fire(world, vm, out);
        settle_on(world, Some(vm));
    }
}

/// A glue verb's act inside its call: the manager's function the verb calls in 12340, its events
/// fired and its asks made before the verb returns. It acts on `vm`, the VM that called: the glue
/// build runs its files and its first screen before the lifecycle seats that VM in the `World`.
pub(crate) fn run_request(world: &mut World, vm: &UiScript, request: GlueRequest) {
    step_on(world, Some(vm), |world, mgr, logins| {
        apply_request(world, mgr, &mut vm.share(), logins, request);
    });
}

/// [`run_request`]'s step, by verb.
fn apply_request(
    world: &mut World,
    mgr: &mut GlueMgr,
    s: &mut UiScript,
    logins: &mut Vec<GlueLogin>,
    request: GlueRequest,
) {
    match request {
        // `0x4dc260` -> `0x4d8a30`: the dialog (`0x4d8b1f`), then the logon (`0x4d8b2a`).
        GlueRequest::Login(c) => mgr.login(c.account, c.password, logins),
        // `0x4dc500` -> `0x4d98d0`.
        GlueRequest::StatusDialogClick => mgr.status_dialog_click(logins),
        // `Config.wtf`'s `accountName` (`0x401ba7`), which `SetSavedAccountName` sets (`0x4dbec0`).
        GlueRequest::SetSavedAccountName(name) => {
            if let Some(mut cvars) = world.get_resource_mut::<crate::runtime::cvars::Cvars>() {
                cvars.set(crate::glue::login::CVAR_ACCOUNT_NAME, &name);
            }
        }
        GlueRequest::Accept(notice) => {
            let n = mgr.notices.get_or_insert([NoticeState::default(); 5]);
            n[notice as usize] = NoticeState {
                accepted: true,
                show_notice: false,
            };
            // The three agreements a changed text re-arms keep their mark, -2 going to -1
            // (`0x4d7e40`, `0x4d7e80`, `0x4d7ec0`); the scan's and the contest's take 1
            // (`0x4d7f00`, `0x4d7f30`).
            let name = notice_cvar(notice);
            let rearmed = !matches!(notice, GlueNotice::Scanning | GlueNotice::Contest)
                && s.cvar(name).is_some_and(|v| atoi(&v) == -2);
            set_cvar(world, s, name, if rearmed { "-1" } else { "1" });
        }
        // `0x4dc070`, `0x4dc1a0`, `0x4dc0c0`, `0x4dc130`: the sound starts and stops in the call.
        GlueRequest::PlayGlueMusic(file) => {
            crate::sound::glue_music(world, crate::sound::GlueMusicRequest::Play(file));
        }
        GlueRequest::StopGlueMusic => {
            crate::sound::glue_music(world, crate::sound::GlueMusicRequest::Stop);
        }
        GlueRequest::PlayGlueAmbience { name, fade } => {
            crate::sound::glue_music(
                world,
                crate::sound::GlueMusicRequest::Ambience { name, fade },
            );
        }
        GlueRequest::StopGlueAmbience => {
            crate::sound::glue_music(world, crate::sound::GlueMusicRequest::StopAmbience);
        }
        // `0x4dda10`: the connection's flag falls in the call (`0x6b0948`), then the logoff.
        GlueRequest::DisconnectFromServer => {
            // The disconnect handler zeroes the state, the operation in flight with it, so
            // no reply completes on the login screen.
            if mgr.connected || mgr.state == ScreenState::Connect {
                mgr.state = ScreenState::Idle;
                mgr.op = Operation::default();
            }
            mgr.connected = false;
            logins.push(GlueLogin::Disconnect);
        }
        // `0x4dc050` -> `0x4d8350`.
        GlueRequest::QuitGame => logins.push(GlueLogin::Quit),
        // `0x4dc1c0`, past the whitelist the verb applied.
        GlueRequest::LaunchUrl(url) => crate::ui_host::script::server_alert::launch(world, &url),
        // `0x4d9610`.
        GlueRequest::RequestRealmList { dialog } => mgr.request_realm_list(dialog),
        // `0x4d9590`.
        GlueRequest::CancelRealmListQuery => mgr.cancel_realm_list_query(),
        // The login manager's cancel: nothing else moves, so no dialog shows.
        GlueRequest::CancelLogon => logins.push(GlueLogin::Abandon),
        // `0x4d8bd0`.
        GlueRequest::ChangeRealm(name) => mgr.connect_to_realm(&name),
        // `0x4d95c0`; the VM cleared the roster in the verb.
        GlueRequest::GetCharacterList => mgr.get_character_list(),
        // `0x4dc510` -> `0x4d9bd0`.
        GlueRequest::EnterWorld => enter_world_step(world, mgr, s),
        // `0x4dce60` -> `0x4d99e0`.
        GlueRequest::CancelLogin => logins.push(GlueLogin::Abandon),
        GlueRequest::CreateCharacter(c) => mgr.create_character(c),
        GlueRequest::DeleteCharacter(guid) => mgr.delete_character(guid),
        GlueRequest::RenameCharacter { guid, name } => mgr.rename_character(guid, &name),
        GlueRequest::DeclineCharacter { guid, name, cases } => {
            mgr.decline_character(guid, &name, &cases);
        }
        // `0x4dcac0`: each dirty node written in the call.
        GlueRequest::SaveAddOns(lists) => {
            let realm = s
                .cvar(benilla_session::realm_select::CVAR_REALM_NAME)
                .unwrap_or_default();
            crate::ui_host::script::addons::save_glue_addons(&realm, &lists);
        }
        // The sound effects and the credits music have no glue player yet.
        GlueRequest::StopAllSfx(_) | GlueRequest::PlayCreditsMusic(_) => {}
        // `0x4de390`: a bare `CMSG_READY_FOR_ACCOUNT_DATA_TIMES` on the world link.
        GlueRequest::ReadyForAccountDataTimes => {
            if mgr.connected {
                mgr.park_out
                    .push(benilla_session::net::CharRequest::AccountDataReady.into());
            }
        }
        // `0x4de2e0` and `0x4de250`: a `CMSG_REALM_SPLIT` on the world link.
        GlueRequest::RealmSplit(state) => {
            if mgr.connected {
                mgr.park_out
                    .push(benilla_session::net::CharRequest::RealmSplit(state).into());
            }
        }
        // `0x4dc520`: the capture's request, with the glue's callback (`0x4d8540`).
        GlueRequest::Screenshot => {
            crate::runtime::screenshot::request_capture(
                world,
                crate::runtime::screenshot::Asker::Glue,
            );
        }
    }
}

/// `atoi`: an optional sign and the leading digits, 0 with none.
fn atoi(text: &str) -> i64 {
    let text = text.trim_start();
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    sign * digits[..end].parse::<i64>().unwrap_or(0)
}

/// The glue world entry inside its caller (`0x4d9bd0`), for the VM's selection: a rename's flag
/// answers `FORCE_RENAME_CHARACTER` (`0x4d9cb0`); a pick sets `lastCharacterIndex` (`0x4d9d82`),
/// raises the loading screen (`0x4d9ecd`), saves `Config.wtf` (`0x4d9ed8`) and commits the entry the
/// idle's state-10 arm runs.
fn enter_world_step(world: &mut World, mgr: &mut GlueMgr, s: &mut UiScript) {
    let index = s.glue_select_cells().selected;
    let entry = mgr.enter_world(index);
    if let Some(index) = mgr.last_character.take() {
        set_cvar(
            world,
            s,
            benilla_session::char_select::CVAR_LAST_CHARACTER,
            &index.to_string(),
        );
    }
    match entry {
        EnterWorld::Nothing => {}
        EnterWorld::Rename(text) => mgr.outbox.push(Outgoing::ForceRename(Text::Key(text))),
        EnterWorld::Picked(guid) => {
            if let Some(mut roster) =
                world.get_resource_mut::<benilla_session::char_select::Roster>()
            {
                roster.pending_pick = Some(guid);
            }
            // The raise (`0x4d9ecd`), ahead of this pass's paint, which leaves the glue out under it.
            crate::ui_host::loading_screen::raise_for_entry(world);
            crate::runtime::cvars::save_config_now(world);
            if let Some(mut m) = world
                .get_resource_mut::<Messages<benilla_session::char_select::WorldEntryCommitted>>()
            {
                m.write(benilla_session::char_select::WorldEntryCommitted { guid });
            }
        }
    }
}

/// Enter World pressed on row `row` of `roster`, over a connected realm.
#[cfg(test)]
pub(crate) fn enter_world_at(world: &mut World, roster: Vec<Character>, row: i32) {
    let mut script = UiScript::new_glue().expect("a glue VM");
    script.set_glue_select_cells(benilla_ui::script::GlueSelectCells {
        selected: row,
        ..script.glue_select_cells()
    });
    let mut mgr = GlueMgr {
        connected: true,
        selected: Some(tests::realm("Alpha")),
        roster,
        ..tests::accepted()
    };
    enter_world_step(world, &mut mgr, &mut script);
}

/// A glue verb's CVar write, in the host's table inside the call (`0x7668c0`): the one store the
/// verb's next read answers from (`0x4d7e49`), so the VM's row takes it before the verb returns;
/// the VM's own row alone where no table stands.
fn set_cvar(world: &mut World, s: &mut UiScript, name: &str, value: &str) {
    match world.get_resource_mut::<crate::runtime::cvars::Cvars>() {
        Some(mut cvars) => {
            cvars.set(name, value);
            crate::runtime::cvars::after_host_step(world, s.lua());
        }
        None => s.set_cvar_host(name, value),
    }
}

/// What the idle's head leaves for its raises.
struct Head {
    /// The stock glue screens own the frame.
    glue_up: bool,
    /// The AddOn reply landed: `ADDON_LIST_UPDATE`.
    addon_list: bool,
}

/// The glue idle's head, which raises nothing: the agreements read once, a new glue VM seated, the
/// tables and the AddOn registry that landed since, and a finished alert fetch taken.
#[allow(clippy::too_many_arguments)]
fn head(
    mut mgr: ResMut<GlueMgr>,
    vm: Option<NonSend<UiScript>>,
    cvars: Option<Res<crate::runtime::cvars::Cvars>>,
    mut roster: Option<ResMut<benilla_session::char_select::Roster>>,
    realms: Option<Res<benilla_session::realm_select::Realms>>,
    create: Option<Res<crate::units::entities::CharCreate>>,
    classes: Option<Res<crate::runtime::chr_classes::ChrClassTable>>,
    state: Option<Res<State<benilla_session::char_select::ClientState>>>,
    addon_reply: Option<Res<benilla_session::net::AddonInfoReply>>,
    factions: Option<Res<crate::target::ring::Factions>>,
    expansion: Option<Res<benilla_session::net::AccountExpansion>>,
) -> Head {
    let mut script = vm
        .as_deref()
        .filter(|s| s.vm_kind() == VmKind::Glue)
        .map(|s| s.share());
    let in_world =
        state.is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld);
    let glue_up = script.is_some() && !in_world;

    // The agreements, read once off the VM's CVar mirror once the sync has seeded it.
    if mgr.notices.is_none() {
        if let Some(s) = script.as_ref() {
            let values: Option<Vec<String>> = GlueNotice::ALL
                .iter()
                .map(|n| s.cvar(notice_cvar(*n)))
                .collect();
            if let Some(values) = values {
                let mut n = [NoticeState::default(); 5];
                for (notice, value) in GlueNotice::ALL.iter().zip(&values) {
                    n[*notice as usize] = NoticeState::from_cvar(value);
                }
                mgr.notices = Some(n);
            }
        }
    }

    // A new glue VM is the glue build: state 0, its slots seeded, and the realm list's C globals
    // carried over, which outlive the Lua state. A VM the lifecycle seated before its first screen
    // ([`seat_glue_vm`]) is already the manager's.
    let tables = CreateTables {
        create: create.as_deref().map(|c| &c.0),
        classes: classes.as_deref().map(|c| &c.0),
        factions: factions.as_deref().map(|f| f.catalog()),
    };
    let mut fresh_vm = false;
    let mut addon_list = false;
    if let Some(s) = script.as_mut() {
        if mgr.vm != Some(s.session()) {
            let saved = cvars
                .as_deref()
                .and_then(|c| c.get(crate::glue::login::CVAR_ACCOUNT_NAME))
                .unwrap_or_default()
                .to_string();
            mgr.seat(s, tables, &saved);
            fresh_vm = true;
        }
        mgr.stage(s, tables);
        // `GetAccountExpansionLevel` and the create screen's gates read the authentication's byte.
        if let Some(e) = expansion.as_deref() {
            s.set_account_expansion(e.0);
        }
        // The AddOn registry as the server's reply lands; a new VM had it at its seat.
        if let Some(reply) = addon_reply.as_ref() {
            if fresh_vm || reply.is_changed() || std::mem::take(&mut mgr.addons_stale) {
                mgr.register_addons(s, reply.0.as_ref());
            }
            // The reply's arrival, and nothing else, fires `ADDON_LIST_UPDATE` (`0x6b1b70`); the
            // world entry's own rewrite of it is not an arrival.
            addon_list = reply.is_changed()
                && reply.0.is_some()
                && glue_up
                && mgr.state != ScreenState::EnterWorld;
        }
        if let Some(r) = realms.as_ref() {
            if fresh_vm || r.is_changed() {
                let (categories, types) = r.glue_setup();
                s.set_glue_realm_setup(categories, types);
            }
        }
        // The rows a character service's answer changed, for the app's roster.
        if let Some(roster) = roster.as_deref_mut() {
            for row in std::mem::take(&mut mgr.changed_rows) {
                roster.replace_row(row);
            }
        }
    } else if in_world {
        // In the world the glue is torn down, and the entry's second phase leaves state 0.
        mgr.state = ScreenState::Idle;
    }
    mgr.poll_alert();
    Head {
        glue_up,
        addon_list,
    }
}

/// One piece of the native login's news, in the order the idle takes it.
enum News {
    Stage(LoginStage),
    CharResult(benilla_protocol::CharAction, u8),
    /// The logon's list ended the logon.
    LogonDone,
    Queued(Option<u32>, Option<String>),
    /// An authenticated logon moves to the world connect before the world's own news.
    AuthTick,
    RealmList(Vec<RealmInfo>, bool),
    Failed(LoginFailedMessage),
    WorldAuth(RealmInfo, u64),
    RosterFailed(u64),
    Roster(Vec<Character>, RosterCause, u64),
    Disconnected(DisconnectedMessage),
}

/// The native login's messages since the last idle, in the order the manager takes them: the
/// logon's own first, its list ending it ahead of the connect that list answers.
fn read_news(
    mut news: LoginNews,
    abandon: Option<Res<benilla_session::net::LoginAbandon>>,
) -> Vec<News> {
    let mut out = Vec::new();
    out.extend(news.stages.read().map(|m| News::Stage(m.stage)));
    out.extend(
        news.results
            .read()
            .map(|m| News::CharResult(m.action, m.code)),
    );
    let lists: Vec<News> = news
        .realm_lists
        .read()
        .map(|m| News::RealmList(m.realms.clone(), m.failed))
        .collect();
    if !lists.is_empty() {
        out.push(News::LogonDone);
    }
    out.extend(
        news.queued
            .read()
            .map(|m| News::Queued(m.position, m.realm.clone())),
    );
    out.push(News::AuthTick);
    out.extend(lists);
    out.extend(news.failures.read().map(|m| News::Failed(m.clone())));
    // A session of an attempt a Cancel or a disconnect has passed is not the screen's.
    let generation = benilla_session::net::LoginAbandon::now(abandon.as_deref());
    out.extend(
        news.world_auths
            .read()
            .filter(|m| m.generation == generation)
            .map(|m| News::WorldAuth(m.realm.clone(), m.epoch)),
    );
    out.extend(
        news.roster_failures
            .read()
            .map(|m| News::RosterFailed(m.epoch)),
    );
    out.extend(
        news.rosters
            .read()
            .map(|m| News::Roster(m.characters.clone(), m.cause, m.epoch)),
    );
    out.extend(
        news.disconnects
            .read()
            .map(|m| News::Disconnected(m.clone())),
    );
    out
}

/// The glue idle (`0x4dab40`), under the stock glue screens: a ready alert (`0x4dabcd`), the
/// Scan.dll check's end (`0x4db9a8`), the native login's news and the screen state's arm, each
/// event fired where its step leaves it with the `World` lent ([`settle`]), then the scripted
/// run's pick.
pub(crate) fn drive_glue_mgr(world: &mut World) {
    if !world.contains_resource::<GlueMgr>() {
        return;
    }
    let Some(Head {
        glue_up,
        addon_list,
    }) = crate::ui_host::script_calls::step_ran(world.run_system_cached(head))
    else {
        return;
    };
    let now_ms = world
        .get_resource::<Time>()
        .map_or(0, |t| t.elapsed().as_millis() as u32);
    if addon_list {
        crate::ui_host::script::safe_world::raise(world, "ADDON_LIST_UPDATE", Vec::new());
    }
    // The alert a finished fetch left, shown before anything else this frame.
    if glue_up {
        step(world, |_, mgr, logins| mgr.show_alert(logins));
        // The glue manager's idle arm for the Scan.dll check.
        crate::ui_host::script::safe_world::lend(world, |s| s.run_glue_scan_tick());
    }
    let news = crate::ui_host::script_calls::step_ran(world.run_system_cached(read_news));
    for item in news.unwrap_or_default() {
        step(world, |world, mgr, _| match item {
            News::Stage(stage) => mgr.on_stage(stage, glue_up),
            News::CharResult(action, code) => mgr.on_char_result(action, code),
            News::LogonDone => mgr.on_logon_done(),
            News::Queued(position, realm) => mgr.on_queued(position, realm, now_ms),
            News::AuthTick => {
                if mgr.auth_final {
                    mgr.tick();
                }
            }
            News::RealmList(realms, failed) => {
                // The name a connect resolves.
                let name = glue_vm(world)
                    .and_then(|s| s.cvar(benilla_session::realm_select::CVAR_REALM_NAME))
                    .unwrap_or_default();
                mgr.on_realm_list(realms, failed, &name);
                if !glue_up && !failed {
                    mgr.redial();
                }
            }
            News::Failed(msg) => mgr.on_failed(&msg),
            News::WorldAuth(realm, epoch) => {
                mgr.on_world_authenticated(realm, epoch);
                if !glue_up {
                    mgr.park_out.push(CharRequest::Enumerate.into());
                }
            }
            News::RosterFailed(epoch) => mgr.on_roster_failed(epoch),
            News::Roster(characters, cause, epoch) => mgr.on_roster(characters, cause, epoch),
            News::Disconnected(msg) => {
                mgr.on_disconnected(msg.end, msg.session_over, msg.kick_reason);
            }
        });
    }
    step(world, |_, mgr, _| mgr.tick());
    scripted_pick(world);
}

/// A refused character login, in its handler (`0x6b20a7` -> `0x4066a0`), ahead of the character
/// screen it comes back to.
pub(crate) fn character_login_refused(world: &mut World, result: u8) {
    if let Some(mut mgr) = world.get_resource_mut::<GlueMgr>() {
        mgr.on_char_login_failed(result);
    }
}

/// Send the asks made so far: the login engine's, and the park requests in the order they were
/// made, the realm requests stamped with the abandon generation as they go. The login engine reads
/// its asks later in the frame, where 12340 starts the logon in the call (`0x4d8b2a`, #1752).
fn send_asks(world: &mut World, mgr: &mut GlueMgr) {
    let (logins, park_asks) = mgr.take_asks();
    if !logins.is_empty() {
        if let Some(mut asks) = world.get_resource_mut::<Messages<GlueLogin>>() {
            for ask in logins {
                asks.write(ask);
            }
        }
    }
    let now = benilla_session::net::LoginAbandon::now(
        world.get_resource::<benilla_session::net::LoginAbandon>(),
    );
    if let Some(choice) = world.get_resource::<benilla_session::net::RealmChoice>() {
        for mut ask in park_asks {
            if let ParkRequest::Realm(RealmRequest::Enter { generation, .. }) = &mut ask {
                *generation = now;
            }
            let _ = choice.0.send_request(ask);
        }
    }
}

/// The DBC catalogs the roster's strings come from.
struct RosterNames<'a> {
    areas: Option<&'a benilla_formats::AreaTableCatalog>,
    create: Option<&'a benilla_formats::CharCreateCatalog>,
    classes: Option<&'a benilla_formats::ChrClasses>,
    creatures: Option<&'a crate::units::entities::Creatures>,
}

/// A roster entry as the glue VM's records take it (`0x4e3170`). The race and class names are
/// the `Name_Lang` of the race and class rows (`ChrRaces` `+0x44`, `ChrClasses` `+0x14`) at the
/// enUS slot (the one locale benilla reads, #429), the file string the race row's (`ChrRaces` column 15), and the model flag
/// whether the race row's body for the gender resolves to a model. A race, class or zone with no row reads
/// empty, empty, nil as the reference's does, and so does one whose catalog did not load.
fn glue_character(c: &Character, names: &RosterNames) -> GlueCharacter {
    let text = |s: Option<&str>| s.unwrap_or_default().to_string();
    GlueCharacter {
        guid: c.guid,
        name: c.name.clone(),
        race: text(names.create.and_then(|r| r.race_name(c.race))),
        class: text(names.classes.and_then(|k| k.name(u32::from(c.class)))),
        level: c.level,
        zone: names.areas.and_then(|a| a.name(c.zone)).map(str::to_string),
        file_string: text(names.create.and_then(|r| r.race_file(c.race))),
        gender: c.gender,
        flags: c.flags,
        customize_flags: c.customize_flags,
        background: text(if c.class == 6 {
            names.classes.and_then(|k| k.file(6))
        } else {
            let race = match c.race {
                7 => 3,
                8 => 2,
                r => r,
            };
            names.create.and_then(|r| r.race_file(race))
        }),
        // The race row's display for the gender, then its model rows.
        model: names
            .create
            .and_then(|r| r.body_display(c.race, c.gender))
            .is_some_and(|display| names.creatures.is_some_and(|k| k.resolves_model(display))),
        race_id: c.race,
        class_id: c.class,
        dials: [c.skin, c.face, c.hair_style, c.hair_color, c.facial_hair],
    }
}

/// The DBC tables the create screen is built from; any one missing leaves it unseeded.
#[derive(Clone, Copy, Default)]
struct CreateTables<'a> {
    create: Option<&'a benilla_formats::CharCreateCatalog>,
    classes: Option<&'a benilla_formats::ChrClasses>,
    factions: Option<&'a benilla_formats::FactionCatalog>,
}

/// The create screen's tables: every `ChrRaces` row with its faction group's names (the race's
/// `FactionTemplate` group mask, then `FactionGroup.dbc`), every `ChrClasses` row, `CharBaseInfo`,
/// the `CharSections` grid per (race, sex) with a body, the hair tokens per race, and `NameGen.dbc`.
fn glue_create_catalog(
    create: &benilla_formats::CharCreateCatalog,
    classes: &benilla_formats::ChrClasses,
    factions: &benilla_formats::FactionCatalog,
) -> benilla_ui::script::GlueCreateCatalog {
    use benilla_ui::script::{
        GlueCreateCatalog, GlueCreateClass, GlueCreateRace, GlueCustomizeGrid,
    };
    let races = create
        .race_rows()
        .iter()
        .map(|r| {
            let mask = factions
                .template(r.faction_template)
                .map_or(0, |t| t.group_mask);
            GlueCreateRace {
                id: r.id,
                flags: r.flags,
                required_expansion: r.required_expansion.min(255) as u8,
                name: r.name.clone(),
                name_female: r.name_female.clone(),
                name_male: r.name_male.clone(),
                file: r.file.clone(),
                faction_name: factions.faction_group_name(mask).unwrap_or_default().into(),
                faction_internal: factions
                    .faction_group_internal_name(mask)
                    .unwrap_or_default()
                    .into(),
            }
        })
        .collect::<Vec<_>>();
    let mut customize = std::collections::HashMap::new();
    let mut hair = std::collections::HashMap::new();
    for r in &races {
        for sex in [0u8, 1] {
            if let (Some(g), Some(_)) = (
                create.section_grid(r.id, sex),
                create.body_display(r.id, sex),
            ) {
                customize.insert(
                    (r.id, sex),
                    GlueCustomizeGrid {
                        sections: g.sections.clone(),
                        facial_hair_styles: g.facial_hair_styles,
                    },
                );
            }
        }
        if let Some(h) = create.hair_customization(r.id) {
            let facial = [0u8, 1].map(|sex| {
                create
                    .facial_hair_customization(r.id, sex)
                    .unwrap_or("NORMAL")
                    .to_string()
            });
            hair.insert(r.id, (h.to_string(), facial));
        }
    }
    GlueCreateCatalog {
        races,
        classes: classes
            .names()
            .iter()
            .map(|c| GlueCreateClass {
                id: c.id.min(255) as u8,
                required_expansion: c.required_expansion.min(255) as u8,
                name: c.name.clone(),
                name_female: c.female.clone(),
                name_male: c.male.clone(),
                file: c.file.clone(),
            })
            .collect(),
        base_info: create.base_info().to_vec(),
        customize,
        hair,
        names: create
            .name_gen()
            .iter()
            .map(|n| (n.name.clone(), n.race.min(255) as u8, n.sex.min(255) as u8))
            .collect(),
    }
}

/// The glue VM's slots, from the manager's state: a copy 12340 has none of, until the verbs read
/// the manager through the lent view (#1752).
fn seed(
    mgr: &mut GlueMgr,
    script: &mut UiScript,
    realms: Option<&benilla_session::realm_select::Realms>,
) {
    for notice in GlueNotice::ALL {
        let want = mgr.notice(notice);
        if script.glue_notice(notice) != want {
            script.set_glue_notice(notice, want);
        }
    }
    script.set_glue_connected(mgr.connected);
    if std::mem::take(&mut mgr.cells_moved) {
        script.set_glue_realm_cells(mgr.realm_cells);
    }
    if std::mem::take(&mut mgr.holder_moved) {
        script.set_glue_realms(mgr.holder.iter().map(glue_realm).collect());
    }
    script.set_glue_realm_characters(mgr.characters);
    // `realmName` names the realm the session dials; the flags come off the connected realm's
    // `Cfg_Configs` row.
    let (name, pvp, rp) = match &mgr.realm {
        Some(r) if mgr.connected => {
            let (pvp, rp) = realms.map_or((false, false), |x| x.pvp_rp(r.realm_type));
            (r.name.clone(), pvp, rp)
        }
        _ => (
            script
                .cvar(benilla_session::realm_select::CVAR_REALM_NAME)
                .unwrap_or_default(),
            false,
            false,
        ),
    };
    script.set_glue_server(GlueServer { name, pvp, rp });
}

/// What an outbox entry raises, resolved against the manager and the VM's strings.
enum Raise {
    Event(&'static str, Vec<ScriptValue>),
    /// The realm list's rebuild, which fires `OPEN_REALM_LIST` or `GET_PREFERRED_REALM_INFO`.
    Rebuild,
    /// The roster's teardown and its two events.
    Teardown,
    /// The roster's load and its events.
    Roster(Vec<GlueCharacter>),
    /// One record redrawn, then `CHARACTER_LIST_UPDATE`.
    Updated(GlueCharacter),
}

/// Fire one outbox entry into the glue VM with the `World` lent, then take what it left: the
/// cells its listeners moved, and the roster load's ask for the realm list.
fn fire(world: &mut World, vm: &UiScript, out: Outgoing) {
    let now_ms = world
        .get_resource::<Time>()
        .map_or(0, |t| t.elapsed().as_millis() as u32);
    let Some(raise) = with_mgr(world, |world, mgr| {
        let script = vm;
        let names = RosterNames {
            areas: world
                .get_resource::<crate::game_world::area::AreaTableRes>()
                .map(|a| &a.0),
            create: world
                .get_resource::<crate::units::entities::CharCreate>()
                .map(|c| &c.0),
            classes: world
                .get_resource::<crate::runtime::chr_classes::ChrClassTable>()
                .map(|c| &c.0),
            creatures: world.get_resource::<crate::units::entities::Creatures>(),
        };
        resolve(mgr, script, now_ms, &names, out)
    })
    .flatten() else {
        return;
    };
    let loaded = matches!(raise, Raise::Roster(_));
    // The roster load asks for the realm list when no realm has been chosen (`RequestRealmList(1)`).
    let ask_realms =
        crate::ui_host::script::safe_world::lend_to(world, &mut vm.share(), |script| match raise {
            Raise::Event(event, args) => {
                script.fire_event(event, args);
                false
            }
            Raise::Rebuild => {
                script.rebuild_glue_realms();
                false
            }
            Raise::Teardown => {
                script.teardown_glue_roster();
                false
            }
            Raise::Roster(roster) => script.load_glue_roster(roster),
            Raise::Updated(character) => {
                script.update_glue_character(character);
                false
            }
        });
    with_mgr(world, |_, mgr| {
        mgr.pull(vm);
        if ask_realms {
            mgr.request_realm_list(true);
        }
        if loaded {
            mgr.roster_loaded = true;
            mgr.addons_stale = true;
        }
    });
}

/// What `out` raises, its texts resolved through the VM's own strings; `None` for a record that
/// is gone.
fn resolve(
    mgr: &GlueMgr,
    script: &UiScript,
    now_ms: u32,
    names: &RosterNames,
    out: Outgoing,
) -> Option<Raise> {
    let text = |t: &Text| match t {
        Text::Key(k) => script.global_text(k),
        Text::Raw(s) => s.clone(),
    };
    let event = |name: &'static str, args: Vec<ScriptValue>| Some(Raise::Event(name, args));
    match out {
        Outgoing::Open {
            which,
            text: t,
            data,
        } => {
            let mut args = vec![ScriptValue::Str(which.to_string())];
            if t.is_some() || data.is_some() {
                args.push(t.map_or(ScriptValue::Nil, |t| ScriptValue::Str(text(&t))));
            }
            if let Some(d) = data {
                args.push(ScriptValue::Str(d));
            }
            event("OPEN_STATUS_DIALOG", args)
        }
        Outgoing::Refusal { key, help } => {
            let text = script.global_text(key);
            // 12340 opens the HTML type when the text holds `<HTML>`, case folded (0x4d8150).
            let html = text.to_ascii_uppercase().contains("<HTML>");
            let which = match (html, help) {
                (true, true) => "CONNECTION_HELP_HTML",
                (true, false) => "OKAY_HTML",
                (false, true) => "CONNECTION_HELP",
                (false, false) => "OKAY",
            };
            event(
                "OPEN_STATUS_DIALOG",
                vec![ScriptValue::Str(which.into()), ScriptValue::Str(text)],
            )
        }
        Outgoing::Update { text: t, button } => {
            let mut args = vec![ScriptValue::Str(text(&t))];
            if let Some(b) = button {
                args.push(ScriptValue::Str(text(&b)));
            }
            event("UPDATE_STATUS_DIALOG", args)
        }
        Outgoing::Queue => {
            let body = mgr
                .queue
                .text_by(now_ms, mgr.queue_realm.as_deref(), |key| {
                    script.global_text(key)
                });
            let button = script.global_text("CHANGE_REALM");
            event(
                "UPDATE_STATUS_DIALOG",
                vec![ScriptValue::Str(body), ScriptValue::Str(button)],
            )
        }
        Outgoing::Screen(name) => {
            event("SET_GLUE_SCREEN", vec![ScriptValue::Str(name.to_string())])
        }
        Outgoing::Disconnected(reason) => event(
            "DISCONNECTED_FROM_SERVER",
            vec![ScriptValue::Int(i64::from(reason))],
        ),
        Outgoing::Close => event("CLOSE_STATUS_DIALOG", Vec::new()),
        Outgoing::Rebuild => Some(Raise::Rebuild),
        Outgoing::Teardown => Some(Raise::Teardown),
        Outgoing::SelectLast => event("SELECT_LAST_CHARACTER", Vec::new()),
        Outgoing::SelectFirst => event("SELECT_FIRST_CHARACTER", Vec::new()),
        Outgoing::ServerAlert(text) => event("SHOW_SERVER_ALERT", vec![ScriptValue::Str(text)]),
        Outgoing::ForceRename(t) => {
            let key = match t {
                Text::Key(k) => k.to_string(),
                Text::Raw(s) => s,
            };
            event("FORCE_RENAME_CHARACTER", vec![ScriptValue::Str(key)])
        }
        Outgoing::ForceDecline => event(
            "FORCE_DECLINE_CHARACTER",
            vec![ScriptValue::Str("CHAR_DECLINE_FAILED".into())],
        ),
        Outgoing::Updated(guid) => mgr
            .roster
            .iter()
            .find(|c| c.guid == guid)
            .map(|c| Raise::Updated(glue_character(c, names))),
        Outgoing::SplitNotice(s) => event(
            "SERVER_SPLIT_NOTICE",
            vec![
                ScriptValue::Int(i64::from(s.client_state as i32)),
                ScriptValue::Int(i64::from(s.split_state as i32)),
                ScriptValue::Str(s.date),
            ],
        ),
        Outgoing::Roster => Some(Raise::Roster(
            mgr.roster
                .iter()
                .map(|c| glue_character(c, names))
                .collect(),
        )),
    }
}

/// Seat a new glue VM before its first `SET_GLUE_SCREEN`: the manager takes it ([`GlueMgr::seat`])
/// and seeds the realm setup, the AddOn registry and the per-frame slots (the connection, the
/// server), so the screen's `OnShow` reads them as the reference's glue build leaves them
/// (the glue resume `0x4da5f0` before the screen is set).
pub(crate) fn seat_glue_vm(world: &mut World, script: &mut UiScript) {
    let Some(mut mgr) = world.remove_resource::<GlueMgr>() else {
        return;
    };
    let create = world.get_resource::<crate::units::entities::CharCreate>();
    let tables = CreateTables {
        create: create.map(|c| &c.0),
        classes: world
            .get_resource::<crate::runtime::chr_classes::ChrClassTable>()
            .map(|c| &c.0),
        factions: world
            .get_resource::<crate::target::ring::Factions>()
            .map(|f| f.catalog()),
    };
    let saved = world
        .get_resource::<crate::runtime::cvars::Cvars>()
        .and_then(|c| {
            c.get(crate::glue::login::CVAR_ACCOUNT_NAME)
                .map(str::to_string)
        })
        .unwrap_or_default();
    mgr.seat(script, tables, &saved);
    if let Some(r) = world.get_resource::<benilla_session::realm_select::Realms>() {
        let (categories, types) = r.glue_setup();
        script.set_glue_realm_setup(categories, types);
    }
    let reply = world
        .get_resource::<benilla_session::net::AddonInfoReply>()
        .and_then(|r| r.0.clone());
    mgr.register_addons(script, reply.as_ref());
    seed(
        &mut mgr,
        script,
        world.get_resource::<benilla_session::realm_select::Realms>(),
    );
    world.insert_resource(mgr);
}

#[cfg(test)]
#[path = "glue_mgr_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "glue_characterization_tests.rs"]
mod characterization;
