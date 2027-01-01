//! Small server notices and what they drive: the light override, the server's UI clock, the arena
//! and refer-a-friend errors, the level grant offer, the inebriation lines, the message of the day,
//! a GM's whois and rwhois answers, realm-first awards and the one-line [`WorldNotice`]s. Each
//! handler fires its events and adds its lines at its step; the verbs read and send through
//! [`NoticesLive`] inside their calls. The dance moves and dance-cache answers are read and
//! dropped: nothing built reads them, as `PlayDance` is not.

use benilla_ui::script::UiScript;
use std::time::{Duration, Instant};

use benilla_protocol::messages::{
    ChatMessage, InebriationThreshold, ObjectType, RWhois, ServerFirstAchievement, WorldNotice,
    CHAT_MSG_ACHIEVEMENT,
};
use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::ScriptValue;
use bevy::prelude::*;

use crate::net::NetHandlerApp;
use crate::ui_host::script::live::UiEvents;
use crate::units::names::NameCache;
use crate::windows::action::signals::SignalSink;
use crate::windows::chat::ChatSink as _;
use benilla_session::net::{ClientCommand, NetCommands, NetStatus, SelfGuid};
use benilla_ui::frames::action::errors::{FillArg, UiError};
use benilla_ui::frames::chat::event::{ChatEvent, ChatEventKind};

/// How often the UI clock is asked for in world (`0x5488f0`: `now + 20000`).
const UI_TIME_REQUEST_EVERY: Duration = Duration::from_secs(20);

/// How often a timer row redraws (`0x5488f0`: `now + 1000`).
const UI_TIMER_EVENT_EVERY: Duration = Duration::from_secs(1);

/// The server's UI clock less the local clock, and when it is asked for next; reset with the
/// session, as `0x548570` zeroes both at world init.
#[derive(Resource, Default)]
pub(crate) struct UiClock {
    offset: i32,
    next_request: Option<Instant>,
    /// When `WORLD_STATE_UI_TIMER_UPDATE` may fire next; none fires at the next check, as the
    /// world init arms it to now (`0x548570`).
    next_timer_event: Option<Instant>,
}

impl UiClock {
    /// The UI clock now, Unix seconds (`0x548700`): `time()` plus the offset.
    pub(crate) fn now(&self) -> i32 {
        (benilla_ui::civil::unix_seconds() as i32).wrapping_add(self.offset)
    }
}

/// The pending refer-a-friend granter (`0xbd08b8`).
#[derive(Resource, Default)]
pub(crate) struct LevelGrant {
    granter: Option<u64>,
}

/// The message of the day (`0xbea7fc`), its lines joined by `\n`, as `SMSG_MOTD` writes it; `None`
/// while its buffer is unallocated: before any line and after the free (`0x95d6d6`).
#[derive(Resource, Default)]
pub(crate) struct KbMotd(Option<String>);

pub(crate) struct NoticesPlugin;

impl Plugin for NoticesPlugin {
    fn build(&self, app: &mut App) {
        use SessionEventKind as K;
        app.init_resource::<UiClock>()
            .init_resource::<LevelGrant>()
            .init_resource::<KbMotd>()
            .net_handler(K::OverrideLight, on_override_light)
            .net_handler(K::UiTime, on_ui_time)
            .net_handler(K::ArenaError, on_arena_error)
            .net_handler(K::ReferAFriendFailure, on_refer_a_friend_failure)
            .net_handler(K::ProposeLevelGrant, on_propose_level_grant)
            .net_handler(K::InebriationThreshold, on_inebriation)
            .net_handler(K::LearnedDanceMoves, on_dance_moves)
            .net_handler(K::DanceRecord, on_dance_cache)
            .net_handler(K::InvalidateDance, on_dance_cache)
            .net_handler(K::Motd, on_motd)
            .net_handler(K::Whois, on_whois)
            .net_handler(K::RWhois, on_rwhois)
            .net_handler(K::ServerFirstAchievement, on_server_first)
            .net_handler(K::Notice, on_notice)
            .net_handler(K::Disconnected, on_session_end)
            .add_systems(
                Update,
                // The world update's last call (`0x5488f0` at `0x4fabbc`), ahead of the render whose
                // impact keys raise `UNIT_COMBAT` (`0x81c9c0` at `0x79ac08`).
                world_state_ui_timers
                    .run_if(world_state_ui_timers_due)
                    .run_if(crate::ui_host::script::ui_layer_was_painted)
                    .in_set(crate::game_loop::WorldStep::StateTimers),
            );
    }
}

/// `SMSG_OVERRIDE_LIGHT` (`0x526530`): the lighting blend takes it over the transition.
fn on_override_light(
    In(ev): In<SessionEvent>,
    mut overrides: ResMut<benilla_world::lighting::LightOverrides>,
) {
    if let SessionEvent::OverrideLight(p) = ev {
        debug!(
            "net: light {} overridden by {} over {} ms",
            p.light, p.override_id, p.transition_ms
        );
        overrides.apply(p.light, p.override_id, p.transition_ms);
    }
}

/// `SMSG_WORLD_STATE_UI_TIMER_UPDATE` (`0x5486e0`): the offset to the local clock.
fn on_ui_time(In(ev): In<SessionEvent>, mut clock: ResMut<UiClock>) {
    if let SessionEvent::UiTime(time) = ev {
        clock.offset = (time as i32).wrapping_sub(benilla_ui::civil::unix_seconds() as i32);
    }
}

/// `SMSG_ARENA_ERROR` (`0x6cce90`): code 0 names the team type twice, 1 and 2 are bare, any other
/// shows nothing.
fn arena_error(error: u32, team_type: Option<u8>) -> Option<UiError> {
    match error {
        0 => {
            let t = i64::from(team_type.unwrap_or(0));
            Some(UiError::args(
                "ERR_ARENA_NO_TEAM_II",
                vec![FillArg::D(t), FillArg::D(t)],
            ))
        }
        1 => Some(UiError::key("ERR_ARENA_EXPIRED_CAIS")),
        2 => Some(UiError::key("ERR_LFG_CANT_USE_BATTLEGROUND")),
        _ => None,
    }
}

fn on_arena_error(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::ArenaError { error, team_type } = ev {
        if let Some(line) = arena_error(error, team_type) {
            ui.line(line);
        }
    }
}

/// `SMSG_REFER_A_FRIEND_FAILURE` (`0x526530` -> `0x5219e0`): codes 1-13; the two level caps read
/// 60, and 9 and 13 name a player, the wire carrying a name for 9 only.
fn refer_a_friend_error(error: u32, name: &str) -> Option<UiError> {
    let level_cap = |key| UiError::args(key, vec![FillArg::D(60)]);
    Some(match error {
        1 => UiError::key("ERR_REFER_A_FRIEND_NOT_REFERRED_BY"),
        2 => UiError::key("ERR_REFER_A_FRIEND_TARGET_TOO_HIGH"),
        3 => UiError::key("ERR_REFER_A_FRIEND_INSUFFICIENT_GRANTABLE_LEVELS"),
        4 => UiError::key("ERR_REFER_A_FRIEND_TOO_FAR"),
        5 => UiError::key("ERR_REFER_A_FRIEND_DIFFERENT_FACTION"),
        6 => UiError::key("ERR_REFER_A_FRIEND_NOT_NOW"),
        7 => level_cap("ERR_REFER_A_FRIEND_GRANT_LEVEL_MAX_I"),
        8 => UiError::key("ERR_GENERIC_NO_TARGET"),
        9 => UiError::s("ERR_TARGET_NOT_IN_GROUP_S", name),
        10 => level_cap("ERR_REFER_A_FRIEND_SUMMON_LEVEL_MAX_I"),
        11 => UiError::key("ERR_REFER_A_FRIEND_SUMMON_COOLDOWN"),
        12 => UiError::key("ERR_REFER_A_FRIEND_INSUF_EXPAN_LVL"),
        13 => UiError::s("ERR_REFER_A_FRIEND_SUMMON_OFFLINE_S", name),
        _ => return None,
    })
}

fn on_refer_a_friend_failure(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::ReferAFriendFailure { error, name } = ev {
        if let Some(line) = refer_a_friend_error(error, &name) {
            ui.line(line);
        }
    }
}

/// The line a [`WorldNotice`] shows, if any. The petition offer's name comes from the cache alone,
/// never asked for (`0x5cea37`); the AFK report shows none here ([`afk_report`]).
fn notice_line(notice: WorldNotice, names: &NameCache) -> Option<UiError> {
    Some(match notice {
        WorldNotice::PlayerBindError => UiError::key("ERR_DEATHBINDALREADYBOUND"),
        // `0x522180`: reasons 0-2, any other silent.
        WorldNotice::RemovedFromPvpQueue { reason } => UiError::key(match reason {
            0 => "ERR_REMOVE_FROM_PVP_QUEUE_GRANT_LEVEL",
            1 => "ERR_REMOVE_FROM_PVP_QUEUE_XP_GAIN",
            2 => "ERR_REMOVE_FROM_PVP_QUEUE_FACTION_CHANGE",
            _ => return None,
        }),
        WorldNotice::InvalidPromotionCode => UiError::key("ERR_INVALID_PROMOTION_CODE"),
        WorldNotice::OfferPetitionError { player } => {
            UiError::s("ERR_ALREADY_IN_ARENA_TEAM_S", names.peek(player)?)
        }
        WorldNotice::ArenaTeamChangeFailedQueued { failed } => {
            if failed == 0 {
                return None;
            }
            UiError::key("ERR_ARENA_TEAM_CHANGE_FAILED_QUEUED")
        }
        WorldNotice::BattlegroundInfoThrottled => UiError::key("ERR_BATTLEGROUND_INFO_THROTTLED"),
        WorldNotice::PlayTimeWarning { flags, seconds } => play_time_warning(flags, seconds)?,
        WorldNotice::ReportPvpAfkResult { .. }
        | WorldNotice::ReferAFriendExpired { .. }
        | WorldNotice::TalentsInvoluntarilyReset { .. } => return None,
    })
}

/// `SMSG_PLAY_TIME_WARNING` (`0x6cd2de`-`0x6cd367`): the first warning flag set names the time left
/// as `"%2d:%02d"` hours and minutes (`0x6cd2d3`); with none, the sign bit is the bare unhealthy
/// line.
fn play_time_warning(flags: u32, seconds: i32) -> Option<UiError> {
    let minutes = seconds / 60;
    let left = format!("{:2}:{:02}", minutes / 60, minutes % 60);
    for (bit, key) in [
        (0x1000, "ERR_APPROACHING_PARTIAL_PLAY_TIME"),
        (0x4000_0000, "ERR_APPROACHING_PARTIAL_PLAY_TIME_2"),
        (0x2000, "ERR_APPROACHING_NO_PLAY_TIME"),
        (0x2000_0000, "ERR_APPROACHING_NO_PLAY_TIME_2"),
    ] {
        if flags & bit != 0 {
            return Some(UiError::s(key, left));
        }
    }
    ((flags as i32) < 0).then(|| UiError::key("ERR_UNHEALTHY_TIME"))
}

/// `SMSG_REPORT_PVP_AFK_RESULT` (`0x6e3fe5`): result 5 turns `enablePVPNotifyAFK` on and 6 off,
/// each only from the other state, and the switch prints its system line's key.
fn afk_report(result: u8, enabled: bool) -> Option<(&'static str, &'static str)> {
    match (result, enabled) {
        (5, false) => Some(("1", "PVP_REPORT_AFK_SYSTEM_ENABLED")),
        (6, true) => Some(("0", "PVP_REPORT_AFK_SYSTEM_DISABLED")),
        _ => None,
    }
}

/// The notices' handlers (`0x526642`, `0x526eca`, `0x6e3fe5`, ...): each event, chat line and refusal line at its step in the handler, with the `World` lent.
fn on_notice(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::Notice(notice) = ev else {
        return;
    };
    debug!("net: {notice:?}");
    let fire = |world: &mut World, event: &'static str, args: Vec<ScriptValue>| {
        crate::ui_host::script::live::with_live_world(world, |s| s.fire_event(event, args));
    };
    match notice {
        // `SMSG_REFER_A_FRIEND_EXPIRED`: the friend slot's link cleared (`0x526636` -> `0x6b3f90`), then the event
        // (`0x526642`). The party and raid records' links (`0x52660f`, `0x52661c`) are not kept.
        WorldNotice::ReferAFriendExpired { friend } => {
            if let Some(mut social) =
                world.get_resource_mut::<crate::windows::social::SocialState>()
            {
                social.clear_recruit_a_friend(friend);
            }
            return fire(world, "FRIENDLIST_UPDATE", Vec::new());
        }
        // `0x526eca`: the byte as `%b`.
        WorldNotice::TalentsInvoluntarilyReset { flag } => {
            return fire(
                world,
                "TALENTS_INVOLUNTARILY_RESET",
                vec![ScriptValue::Bool(flag)],
            );
        }
        WorldNotice::ReportPvpAfkResult { result } => {
            let Some(cvars) = world.get_resource::<crate::host::cvars::Cvars>() else {
                return;
            };
            let enabled = cvars.flag("enablePVPNotifyAFK") == Some(true);
            let Some((value, key)) = afk_report(result, enabled) else {
                return;
            };
            crate::host::cvars::set(world, "enablePVPNotifyAFK", value);
            // The VM's text lookup shows a missing key as itself (`0x819d40`).
            let text = crate::ui_host::script::live::with_live_world(world, |s| {
                crate::windows::chat::combat::global_string(s, key)
            })
            .flatten()
            .unwrap_or_else(|| key.to_string());
            return crate::windows::chat::add_chat_line_now(world, 0, text);
        }
        _ => {}
    }
    let line = world
        .get_resource::<NameCache>()
        .and_then(|names| notice_line(notice, names));
    if let Some(line) = line {
        crate::windows::action::show_line_in_world(world, "ui_notices", line);
    }
}

/// `SMSG_PROPOSE_LEVEL_GRANT` (`0x513fd0`): an offer while one is pending is ignored
/// (`0x513fde`); a cached granter's name fires `LEVEL_GRANT_PROPOSED` now, a miss leaves the
/// callback on its record (`0x513ff8`), and the granter is held after either (`0x51401a`).
fn on_propose_level_grant(
    In(ev): In<SessionEvent>,
    mut grant: ResMut<LevelGrant>,
    names: Res<NameCache>,
    mut name_waits: Option<ResMut<crate::units::names::NameWaits>>,
    net: Res<NetCommands>,
    mut ui: ResMut<UiEvents>,
) {
    let SessionEvent::ProposeLevelGrant { granter } = ev else {
        return;
    };
    if grant.granter.is_some() {
        return;
    }
    let Some(name) = names.resolve(granter, &net).map(str::to_string) else {
        if let Some(waits) = name_waits.as_deref_mut() {
            waits.wait(
                crate::units::names::NameKey::Player(granter),
                crate::units::names::NameWait::LevelGrant,
            );
        }
        grant.granter = Some(granter);
        return;
    };
    ui.fire("LEVEL_GRANT_PROPOSED", vec![ScriptValue::Str(name)]);
    ui.world(move |world| world.resource_mut::<LevelGrant>().granter = Some(granter));
}

/// `SMSG_CROSSED_INEBRIATION_THRESHOLD` (`0x6d01b0`): with no item the line at once; with one,
/// at once when its record is cached, else from the record's callback (`0x6d01f8`).
fn on_inebriation(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::InebriationThreshold(p) = ev {
        ui.world(move |world| inebriation(world, p));
    }
}

fn inebriation(world: &mut World, p: InebriationThreshold) {
    let (player, threshold) = (p.player, p.threshold);
    if p.item == 0 {
        return inebriation_line_now(world, player, threshold, 0);
    }
    let cached = {
        let items = world.resource::<crate::items::Items>();
        let net = world.resource::<NetCommands>();
        items.template(p.item, player, net).is_some()
    };
    if cached {
        return inebriation_line_now(world, player, threshold, p.item);
    }
    if let Some(mut waits) = world.get_non_send_resource_mut::<crate::items::RecordWaits>() {
        let wait = crate::items::RecordWait::Inebriation { player, threshold };
        waits.wait(p.item, wait, false);
    }
}

/// The item record's callback (`0x6cfff0`), found or not: the line reads the record again.
pub(crate) fn inebriation_record_landed(world: &mut World, item: u32, player: u64, threshold: u32) {
    inebriation_line_now(world, player, threshold, item);
}

/// The line (`0x6cfff0`): nothing without the player object (`0x6d001f`); with a cached record,
/// `DRUNK_MESSAGE_ITEM_*` and its link, else `DRUNK_MESSAGE_*`, as a system line added at once.
fn inebriation_line_now(world: &mut World, player: u64, threshold: u32, item: u32) {
    let is_player = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|index| index.0.get(&player).copied())
        .and_then(|e| world.get::<benilla_session::net::ObjectStore>(e))
        .is_some_and(|o| o.0.object_type() == Some(ObjectType::Player));
    if !is_player {
        return;
    }
    let is_self = world.resource::<SelfGuid>().0 == Some(player);
    let link = (item != 0)
        .then(|| {
            world
                .resource::<crate::items::Items>()
                .template_cached(item)
        })
        .flatten()
        .map(|t| benilla_ui::frames::items::item_link(item, &t.name, t.quality));
    let Some(script) = world.get_non_send_resource::<UiScript>() else {
        return;
    };
    let get = |key: &str| crate::windows::chat::combat::global_string(script, key);
    let name = unit_name(world, player, script);
    let Some(text) = inebriation_line(&get, threshold, is_self, &name, link.as_deref()) else {
        return;
    };
    crate::windows::chat::add_chat_line_now(world, 0, text);
}

/// The player's unit name with `follow` on (`0x6d00d2` -> `0x72a000`): an image-aura holder is
/// named by its caster (out of view by guid, `0x72a18a` -> `0x74d750`), else its name record,
/// asked on a miss (`0x72a115`); else the string lookup of `UNKNOWNOBJECT` (`0x72a256`), the
/// static text when that is empty (`0x72a267`).
fn unit_name(world: &World, guid: u64, script: &UiScript) -> String {
    crate::units::nameplates::world_unit_name(world, guid, true)
        .text(|| script.unknown_being(), || script.unknown_object())
}

/// `SMSG_LEARNED_DANCE_MOVES` (`0x5758a0`) stores the mask only the unbuilt dance studio reads.
fn on_dance_moves(In(ev): In<SessionEvent>) {
    if let SessionEvent::LearnedDanceMoves(mask) = ev {
        debug!("net: learned dance moves {mask:#x} — no dance studio, dropped");
    }
}

/// `SMSG_DANCE_QUERY_RESPONSE` (`0x635ab0`) and `SMSG_INVALIDATE_DANCE` (`0x6354f0`) fill and trim
/// the cache only the unbuilt dance studio reads.
fn on_dance_cache(In(ev): In<SessionEvent>) {
    match ev {
        SessionEvent::DanceRecord { id, record } => {
            debug!(
                "net: dance {id} {} — no dance studio, dropped",
                if record.is_some() {
                    "answered"
                } else {
                    "unknown"
                }
            );
        }
        SessionEvent::InvalidateDance { id } => {
            debug!("net: dance {id} invalidated — no dance studio, nothing cached");
        }
        _ => {}
    }
}

/// `SMSG_MOTD` (`0x551660`): the stored message freed (`0x551695`), then per line a `\n` after the
/// first, its `CHAT_MSG_SYSTEM` line flagged `"MOTD"` (`0x5516e1`) and the line appended
/// (`0x5516f2`), then `KNOWLEDGE_BASE_SYSTEM_MOTD_UPDATED` (`0x551706`), each at its step.
fn on_motd(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
    let SessionEvent::Motd(lines) = ev else {
        return;
    };
    debug!("net: message of the day, {} line(s)", lines.len());
    ui.world(|world| world.resource_mut::<KbMotd>().0 = None);
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 {
            ui.world(|world| motd_append(world, "\n"));
        }
        ui.push_event(motd_line(&line));
        ui.world(move |world| motd_append(world, &line));
    }
    ui.fire("KNOWLEDGE_BASE_SYSTEM_MOTD_UPDATED", Vec::new());
}

/// `0x95d870`: an append grows the buffer even for "" (`0x95d892`), so any line allocates it.
fn motd_append(world: &mut World, text: &str) {
    world
        .resource_mut::<KbMotd>()
        .0
        .get_or_insert_with(String::new)
        .push_str(text);
}

fn motd_line(line: &str) -> ChatEvent {
    ChatEvent {
        flag: "MOTD".into(),
        ..ChatEvent::text_only(ChatEventKind::System, line.to_string())
    }
}

/// `SMSG_WHOIS` (`0x6b3280`) writes its text to the console, which prints to the log here.
fn on_whois(In(ev): In<SessionEvent>, echo: Option<ResMut<crate::host::console::ConsoleEcho>>) {
    if let SessionEvent::Whois(text) = ev {
        match echo {
            Some(mut echo) => echo.print(text),
            None => info!("console: {text}"),
        }
    }
}

/// `SMSG_RWHOIS` (`0x6b32c0`) goes to the console alone.
fn on_rwhois(
    In(ev): In<SessionEvent>,
    mut echo: Option<ResMut<crate::host::console::ConsoleEcho>>,
) {
    if let SessionEvent::RWhois(answer) = ev {
        for line in rwhois_lines(&answer) {
            match echo.as_mut() {
                Some(echo) => echo.print(line),
                None => info!("console: {line}"),
            }
        }
    }
}

/// The rwhois console lines: one for a failure or no match, else per account its name, then each
/// line. Deviation: the wording is benilla's own, and the highlighted line (`0x6b33a5`) is marked
/// with `>` where the reference colours it, the echo having no colour.
fn rwhois_lines(answer: &RWhois) -> Vec<String> {
    match answer {
        RWhois::Failed => vec!["rwhois: the lookup failed".into()],
        RWhois::NotFound => vec!["rwhois: no account found".into()],
        RWhois::Accounts(accounts) => accounts
            .iter()
            .flat_map(|a| {
                let lines = a.lines.iter().enumerate().map(|(i, line)| {
                    let mark = if i as u32 == a.highlight { '>' } else { ' ' };
                    format!("{mark} {line}")
                });
                std::iter::once(format!("rwhois: account {}", a.account)).chain(lines)
            })
            .collect(),
    }
}

/// `SMSG_SERVER_FIRST_ACHIEVEMENT` (`0x50b010`): its line composed and added at the step.
fn on_server_first(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
    let SessionEvent::ServerFirstAchievement(a) = ev else {
        return;
    };
    debug!(
        "net: server first {} by {:?} (linked {})",
        a.achievement, a.name, a.linked
    );
    ui.world(move |world| {
        let msg = world
            .get_non_send_resource::<UiScript>()
            .and_then(|script| {
                let get = |key: &str| crate::windows::chat::combat::global_string(script, key);
                server_first_line(&get, &a)
            });
        if let Some(msg) = msg {
            crate::windows::chat::add_now(world, crate::windows::chat::ChatLine::Wire { msg });
        }
    });
}

/// The realm-first line (`0x50b010`): `PLAYER_SERVER_FIRST_ACHIEVEMENT` with the name twice when
/// it links, else `SERVER_FIRST_ACHIEVEMENT` with it once, as `CHAT_MSG_ACHIEVEMENT` from the
/// earner to the earner, whose `$a` names the award.
fn server_first_line(
    get: &dyn Fn(&str) -> Option<String>,
    a: &ServerFirstAchievement,
) -> Option<ChatMessage> {
    use benilla_ui::strings::{fill, Arg};
    let name = Arg::S(&a.name);
    let text = if a.linked {
        fill(&get("PLAYER_SERVER_FIRST_ACHIEVEMENT")?, &[name, name])
    } else {
        fill(&get("SERVER_FIRST_ACHIEVEMENT")?, &[name])
    };
    Some(ChatMessage {
        chat_type: CHAT_MSG_ACHIEVEMENT,
        language: 0,
        sender_guid: a.guid,
        target_guid: a.guid,
        sender_name: Some(a.name.clone()),
        receiver_name: None,
        channel: None,
        text,
        chat_tag: 0,
        achievement: a.achievement,
        // The add takes the line as type `0x30` (`0x50b0cd`).
        wire_type: benilla_protocol::messages::wotlk_chat_type::ACHIEVEMENT,
        sender_word: 0,
        gm: false,
    })
}

/// The session's end zeroes the clock (`0x548570`) and drops the offer (`0x528c30`).
fn on_session_end(
    In(_): In<SessionEvent>,
    mut clock: ResMut<UiClock>,
    mut grant: ResMut<LevelGrant>,
    mut name_waits: Option<ResMut<crate::units::names::NameWaits>>,
) {
    *clock = UiClock::default();
    *grant = LevelGrant::default();
    if let Some(waits) = name_waits.as_deref_mut() {
        waits.cancel(|w| {
            matches!(
                w,
                crate::units::names::NameWait::LevelGrant
                    | crate::units::names::NameWait::GrantRefusal(_)
            )
        });
    }
}

/// Non-exclusive gate for [`world_state_ui_timers`]: skips the exclusive world borrow on frames
/// where neither the 20 s time-request timer nor the 1 s timer-row event is due.
fn world_state_ui_timers_due(
    clock: Res<UiClock>,
    status: Res<NetStatus>,
    self_guid: Res<SelfGuid>,
) -> bool {
    if !status.connected || self_guid.0.is_none() {
        return false;
    }
    let now = Instant::now();
    clock.next_request.is_none_or(|at| now >= at)
        || clock.next_timer_event.is_none_or(|at| now >= at)
}

/// The world-state UI's two timers in world (`0x5488f0`): `CMSG_WORLD_STATE_UI_TIMER_UPDATE` every
/// 20 s, the first at once; then at most once a second `WORLD_STATE_UI_TIMER_UPDATE`, while any
/// admitted row is a timer (type 3). The second-long wait restarts whether or not one fired. The
/// event fires inside the step, as the update raises it (`0x548958`).
fn world_state_ui_timers(world: &mut World) {
    crate::ui_host::script_calls::raising_step(world, world_state_ui_timers_body);
}

/// [`world_state_ui_timers`]'s body: what it raises fires as the step returns.
fn world_state_ui_timers_body(
    mut clock: ResMut<UiClock>,
    status: Res<NetStatus>,
    self_guid: Res<SelfGuid>,
    net: Res<NetCommands>,
    catalog: Option<Res<crate::windows::world_state::WorldStateUiRes>>,
    states: Option<Res<crate::game_world::world_state::WorldStates>>,
    ui: Option<ResMut<UiEvents>>,
) {
    if !status.connected || self_guid.0.is_none() {
        return;
    }
    let now = Instant::now();
    if clock.next_request.is_none_or(|at| now >= at) {
        clock.next_request = Some(now + UI_TIME_REQUEST_EVERY);
        let _ = net.0.send(ClientCommand::UiTimeRequest);
    }
    if clock.next_timer_event.is_some_and(|at| now < at) {
        return;
    }
    clock.next_timer_event = Some(now + UI_TIMER_EVENT_EVERY);
    let timer_row = catalog.zip(states).is_some_and(|(catalog, states)| {
        crate::windows::world_state::has_timer_row(&catalog, &states)
    });
    if let Some(mut ui) = ui.filter(|_| timer_row) {
        ui.fire("WORLD_STATE_UI_TIMER_UPDATE", Vec::new());
    }
}

/// The inebriation line (`0x6cfff0`), `CHAT_MSG_SYSTEM`: with an item, `DRUNK_MESSAGE_ITEM_*` and
/// its link, else `DRUNK_MESSAGE_*`; ours takes `_SELF`, another's `_OTHER` with its name. The
/// suffix is the threshold plus one.
fn inebriation_line(
    get: &dyn Fn(&str) -> Option<String>,
    threshold: u32,
    is_self: bool,
    name: &str,
    link: Option<&str>,
) -> Option<String> {
    use benilla_ui::strings::{fill, Arg};
    let n = threshold + 1;
    let (key, args): (String, Vec<Arg>) = match (link, is_self) {
        (Some(link), true) => (format!("DRUNK_MESSAGE_ITEM_SELF{n}"), vec![Arg::S(link)]),
        (Some(link), false) => (
            format!("DRUNK_MESSAGE_ITEM_OTHER{n}"),
            vec![Arg::S(name), Arg::S(link)],
        ),
        (None, true) => (format!("DRUNK_MESSAGE_SELF{n}"), vec![Arg::S(name)]),
        (None, false) => (format!("DRUNK_MESSAGE_OTHER{n}"), vec![Arg::S(name)]),
    };
    get(&key).map(|t| fill(&t, &args))
}

/// What the notices' verbs read and write at their call.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct NoticesLive<'w> {
    clock: Option<Res<'w, UiClock>>,
    motd: Option<Res<'w, KbMotd>>,
    grant: Option<ResMut<'w, LevelGrant>>,
    echo: Option<ResMut<'w, crate::host::console::ConsoleEcho>>,
}

impl NoticesLive<'_> {
    /// `0x548700`.
    pub(crate) fn ui_time_now(&self) -> Option<i32> {
        self.clock.as_ref().map(|c| c.now())
    }

    /// `0x551fb0` reads `0xbea7fc`'s buffer: `None` while it is unallocated.
    pub(crate) fn motd(&self) -> Option<String> {
        self.motd.as_ref().and_then(|m| m.0.clone())
    }

    /// `AcceptLevelGrant` (`0x521b00`) sends to the pending granter and forgets it;
    /// `DeclineLevelGrant` (`0x517d20`) only forgets it.
    pub(crate) fn answer_level_grant(&mut self, accept: bool, net: Option<&NetCommands>) {
        let Some(granter) = self.grant.as_mut().and_then(|g| g.granter.take()) else {
            return;
        };
        if let (true, Some(net)) = (accept, net) {
            let _ = net.0.send(ClientCommand::AcceptLevelGrant { granter });
        }
    }

    /// A summon refusal's name (`0x523341`): cached, else the line waits on the record's
    /// callback (`0x523210`).
    pub(crate) fn refusal_name(
        &mut self,
        code: u8,
        guid: u64,
        names: Option<&NameCache>,
        name_waits: Option<&mut crate::units::names::NameWaits>,
        net: Option<&NetCommands>,
    ) -> Option<String> {
        let (names, net) = (names?, net?);
        if let Some(name) = names.resolve(guid, net) {
            return Some(name.to_string());
        }
        if let Some(waits) = name_waits {
            waits.wait(
                crate::units::names::NameKey::Player(guid),
                crate::units::names::NameWait::GrantRefusal(code),
            );
        }
        None
    }

    /// `ConsoleAddMessage`'s line (`0x512090`), to the log without a console.
    pub(crate) fn console_print(&mut self, text: String) {
        match self.echo.as_mut() {
            Some(echo) => echo.print(text),
            None => info!("console: {text}"),
        }
    }
}

/// The level grant offer's callback at its turn on `guid`'s record: on a name it fires the event
/// with it (`0x513f70`).
pub(crate) fn grant_callback(world: &mut World, guid: u64, named: bool) {
    if let Some(name) = named_record(world, guid, named) {
        world
            .resource_mut::<UiEvents>()
            .fire("LEVEL_GRANT_PROPOSED", vec![ScriptValue::Str(name)]);
    }
}

/// A summon refusal's callback at its turn on `guid`'s record: on a name it shows its line with
/// it (`0x523251`).
pub(crate) fn refusal_callback(world: &mut World, guid: u64, named: bool, code: u8) {
    if let Some(line) = named_record(world, guid, named)
        .and_then(|name| refer_a_friend_error(u32::from(code), &name))
    {
        world.resource_mut::<UiEvents>().line(line);
    }
}

/// The record's name a callback reads, none on a denial.
fn named_record(world: &World, guid: u64, named: bool) -> Option<String> {
    if !named {
        return None;
    }
    world
        .get_resource::<NameCache>()
        .and_then(|n| n.peek(guid))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client with the notice handler, the chat windows and a VM logging `events`.
    fn notice_client(events: &[&str]) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<NameCache>()
            .init_resource::<crate::units::names::NameWaits>()
            .init_resource::<crate::host::cvars::Cvars>()
            .init_resource::<crate::windows::chat::ChatWindows>();
        let _wire = crate::windows::chat::insert_add_resources(app.world_mut());
        // A fixture's registration, out of the built client's census.
        let register = <App as NetHandlerApp>::net_handler;
        register(&mut app, SessionEventKind::Notice, on_notice);
        let script = UiScript::new().unwrap();
        let registers: String = events
            .iter()
            .map(|e| {
                format!(
                    "f:RegisterEvent(\"{e}\")
"
                )
            })
            .collect();
        script
            .run(&format!(
                "SEEN = {{}} PVP_REPORT_AFK_SYSTEM_DISABLED = \"Reporting off\"
                local f = CreateFrame(\"Frame\")
                {registers}
                f:SetScript(\"OnEvent\", function(_, e, a) SEEN[#SEEN + 1] = e .. \" \" .. tostring(a) end)"
            ))
            .unwrap();
        app.insert_non_send_resource(script);
        app
    }

    fn seen(app: &App) -> String {
        app.world()
            .non_send_resource::<UiScript>()
            .eval("return table.concat(SEEN, ',')")
            .unwrap()
    }

    /// The handlers' events fire inside the handler (`0x526642`, `0x526eca`), and the AFK report's switch adds its chat line there too (`0x6e3fe5`, `0x509dd0`), not from a later feed.
    #[test]
    fn a_notices_event_and_chat_line_fire_in_the_handlers_turn() {
        let mut app = notice_client(&[
            "FRIENDLIST_UPDATE",
            "TALENTS_INVOLUNTARILY_RESET",
            "CHAT_MSG_SYSTEM",
        ]);
        crate::net::handlers::dispatch(
            app.world_mut(),
            vec![
                SessionEvent::Notice(WorldNotice::ReferAFriendExpired { friend: 0 }),
                SessionEvent::Notice(WorldNotice::TalentsInvoluntarilyReset { flag: true }),
                SessionEvent::Notice(WorldNotice::ReportPvpAfkResult { result: 6 }),
            ],
        );
        assert_eq!(
            seen(&app),
            "FRIENDLIST_UPDATE nil,TALENTS_INVOLUNTARILY_RESET true,CHAT_MSG_SYSTEM Reporting off"
        );
        assert_eq!(
            app.world()
                .resource::<crate::host::cvars::Cvars>()
                .flag("enablePVPNotifyAFK"),
            Some(false)
        );
    }

    #[test]
    fn rwhois_prints_its_arms_and_marks_the_highlighted_line() {
        assert_eq!(rwhois_lines(&RWhois::Failed).len(), 1);
        assert_eq!(rwhois_lines(&RWhois::NotFound).len(), 1);
        assert!(rwhois_lines(&RWhois::Accounts(Vec::new())).is_empty());
        let account = benilla_protocol::messages::RWhoisAccount {
            account: "ACC".into(),
            lines: vec!["one".into(), "two".into()],
            highlight: 1,
        };
        assert_eq!(
            rwhois_lines(&RWhois::Accounts(vec![account])),
            ["rwhois: account ACC", "  one", "> two"]
        );
    }

    fn text(e: &UiError) -> Option<String> {
        let get = |key: &str| {
            Some(
                match key {
                    "ERR_ARENA_NO_TEAM_II" => "You are not in a %dv%d arena team.",
                    "ERR_REFER_A_FRIEND_GRANT_LEVEL_MAX_I" => {
                        "You cannot grant levels to players level %d or higher"
                    }
                    "ERR_TARGET_NOT_IN_GROUP_S" => "%s is not in your party.",
                    _ => return None,
                }
                .to_string(),
            )
        };
        crate::windows::action::ui_error_text(e, &get)
    }

    /// `0x6cce90` and `0x5219e0`: each code's message and arguments.
    #[test]
    fn the_error_codes_take_their_messages() {
        assert_eq!(
            text(&arena_error(0, Some(3)).unwrap()).as_deref(),
            Some("You are not in a 3v3 arena team.")
        );
        assert_eq!(arena_error(1, None).unwrap().key, "ERR_ARENA_EXPIRED_CAIS");
        assert!(arena_error(7, None).is_none());
        assert_eq!(
            text(&refer_a_friend_error(7, "").unwrap()).as_deref(),
            Some("You cannot grant levels to players level 60 or higher")
        );
        assert_eq!(
            text(&refer_a_friend_error(9, "Bob").unwrap()).as_deref(),
            Some("Bob is not in your party.")
        );
        assert!(refer_a_friend_error(0, "").is_none());
        assert!(refer_a_friend_error(14, "").is_none());
    }

    /// `0x6e3492`, `0x522180`, `0x526656`, `0x5cea46`, `0x6e40b7`, `0x6cbea0`: each notice's line,
    /// the petition offer's only with a cached name and the queue removal's only for reasons 0-2.
    #[test]
    fn each_world_notice_shows_its_line() {
        let mut names = NameCache::default();
        names.insert_player(0x2A, "Brisca".into(), None);
        let line = |n| notice_line(n, &names);
        use WorldNotice as N;
        assert_eq!(
            line(N::PlayerBindError),
            Some(UiError::key("ERR_DEATHBINDALREADYBOUND"))
        );
        for (reason, key) in [
            (0, "ERR_REMOVE_FROM_PVP_QUEUE_GRANT_LEVEL"),
            (1, "ERR_REMOVE_FROM_PVP_QUEUE_XP_GAIN"),
            (2, "ERR_REMOVE_FROM_PVP_QUEUE_FACTION_CHANGE"),
        ] {
            assert_eq!(
                line(N::RemovedFromPvpQueue { reason }),
                Some(UiError::key(key))
            );
        }
        assert_eq!(line(N::RemovedFromPvpQueue { reason: 3 }), None);
        assert_eq!(
            line(N::InvalidPromotionCode),
            Some(UiError::key("ERR_INVALID_PROMOTION_CODE"))
        );
        assert_eq!(
            line(N::OfferPetitionError { player: 0x2A }),
            Some(UiError::s("ERR_ALREADY_IN_ARENA_TEAM_S", "Brisca"))
        );
        assert_eq!(line(N::OfferPetitionError { player: 0x2B }), None);
        assert_eq!(
            line(N::ArenaTeamChangeFailedQueued { failed: 1 }),
            Some(UiError::key("ERR_ARENA_TEAM_CHANGE_FAILED_QUEUED"))
        );
        assert_eq!(line(N::ArenaTeamChangeFailedQueued { failed: 0 }), None);
        assert_eq!(
            line(N::BattlegroundInfoThrottled),
            Some(UiError::key("ERR_BATTLEGROUND_INFO_THROTTLED"))
        );
        assert_eq!(line(N::ReportPvpAfkResult { result: 5 }), None);
    }

    /// `0x6cd2de`-`0x6cd367`: the first flag in the handler's order wins, the seconds read as
    /// `"%2d:%02d"`, and the sign bit alone is the bare unhealthy line.
    #[test]
    fn a_play_time_warning_names_the_time_left_by_its_first_flag() {
        assert_eq!(
            play_time_warning(0x1000 | 0x2000, 3_900),
            Some(UiError::s("ERR_APPROACHING_PARTIAL_PLAY_TIME", " 1:05"))
        );
        assert_eq!(
            play_time_warning(0x4000_0000, 45_000),
            Some(UiError::s("ERR_APPROACHING_PARTIAL_PLAY_TIME_2", "12:30"))
        );
        assert_eq!(
            play_time_warning(0x2000, 59),
            Some(UiError::s("ERR_APPROACHING_NO_PLAY_TIME", " 0:00"))
        );
        assert_eq!(
            play_time_warning(0x2000_0000 | 0x8000_0000, 600),
            Some(UiError::s("ERR_APPROACHING_NO_PLAY_TIME_2", " 0:10"))
        );
        assert_eq!(
            play_time_warning(0x8000_0000, 600),
            Some(UiError::key("ERR_UNHEALTHY_TIME"))
        );
        assert_eq!(play_time_warning(0x1, 600), None);
    }

    /// `0x6e3fe5`-`0x6e4040`: each result flips the CVar only from the other state.
    #[test]
    fn the_afk_report_result_switches_the_cvar_once() {
        assert_eq!(
            afk_report(5, false),
            Some(("1", "PVP_REPORT_AFK_SYSTEM_ENABLED"))
        );
        assert_eq!(afk_report(5, true), None);
        assert_eq!(
            afk_report(6, true),
            Some(("0", "PVP_REPORT_AFK_SYSTEM_DISABLED"))
        );
        assert_eq!(afk_report(6, false), None);
        assert_eq!(afk_report(4, false), None);
    }

    /// `0x6cfff0`'s four forms.
    #[test]
    fn the_inebriation_line_picks_its_form() {
        let get = |key: &str| {
            Some(
                match key {
                    "DRUNK_MESSAGE_SELF2" => "You feel tipsy.  Whee!",
                    "DRUNK_MESSAGE_OTHER3" => "%s looks drunk.",
                    "DRUNK_MESSAGE_ITEM_SELF4" => "You feel completely smashed after that %s.",
                    "DRUNK_MESSAGE_ITEM_OTHER1" => "%s is looking sober from the %s.",
                    _ => return None,
                }
                .to_string(),
            )
        };
        assert_eq!(
            inebriation_line(&get, 1, true, "Me", None).as_deref(),
            Some("You feel tipsy.  Whee!")
        );
        assert_eq!(
            inebriation_line(&get, 2, false, "Bob", None).as_deref(),
            Some("Bob looks drunk.")
        );
        assert_eq!(
            inebriation_line(&get, 3, true, "Me", Some("[Ale]")).as_deref(),
            Some("You feel completely smashed after that [Ale].")
        );
        assert_eq!(
            inebriation_line(&get, 0, false, "Bob", Some("[Ale]")).as_deref(),
            Some("Bob is looking sober from the [Ale].")
        );
    }

    /// `0x5488f0`: in world, `WORLD_STATE_UI_TIMER_UPDATE` fires at the first check while a timer
    /// row is admitted, then waits a second; with no timer row it never fires.
    #[test]
    fn the_timer_event_fires_once_a_second_only_for_a_timer_row() {
        use benilla_formats::{WorldStateUiCatalog, WorldStateUiRow};
        let row = |area_id, ui_type| WorldStateUiRow {
            map_id: 571,
            area_id,
            phase_shift: 0,
            icon: String::new(),
            text: "Next Battle: %4354k".into(),
            tooltip: String::new(),
            state_variable: 3801,
            ui_type,
            dynamic_icon: String::new(),
            dynamic_tooltip: String::new(),
            extended_ui: String::new(),
            extended_ui_state: [0; 3],
        };
        let mut app = notice_client(&["WORLD_STATE_UI_TIMER_UPDATE"]);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut states = crate::game_world::world_state::WorldStates::default();
        states.init_scope(571, 4197, 4197);
        let w = app.world_mut();
        w.insert_resource(NetStatus {
            connected: true,
            last_reason: None,
        });
        w.insert_resource(SelfGuid(Some(1)));
        w.insert_resource(NetCommands(tx));
        w.init_resource::<UiClock>();
        w.init_resource::<UiEvents>();
        w.insert_resource(states);
        // Wintergrasp's timer row beside its plain "Alliance Controlled" row.
        w.insert_resource(crate::windows::world_state::WorldStateUiRes(
            WorldStateUiCatalog::from_rows(vec![(212, row(4197, 3)), (210, row(4197, 0))]),
        ));
        world_state_ui_timers(w);
        world_state_ui_timers(w);
        assert_eq!(
            seen(&app),
            "WORLD_STATE_UI_TIMER_UPDATE nil",
            "once, then the wait"
        );

        let w = app.world_mut();
        w.resource_mut::<UiClock>().next_timer_event = None;
        w.insert_resource(crate::windows::world_state::WorldStateUiRes(
            WorldStateUiCatalog::from_rows(vec![(210, row(4197, 0))]),
        ));
        world_state_ui_timers(w);
        assert_eq!(
            seen(&app),
            "WORLD_STATE_UI_TIMER_UPDATE nil",
            "no timer row, no event"
        );
    }

    /// `0x513fd0` keeps the first offer, its name missing so the record's callback holds the event
    /// (`0x513f70`); the answers forget it inside their calls and only an accept sends
    /// (`0x521b00`, `0x517d20`).
    #[test]
    fn the_first_offer_holds_and_only_an_accept_sends() {
        use bevy::ecs::system::RunSystemOnce;
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = World::new();
        w.init_resource::<LevelGrant>();
        w.init_resource::<NameCache>();
        w.init_resource::<crate::units::names::NameWaits>();
        w.init_resource::<UiEvents>();
        w.insert_resource(NetCommands(tx));
        for granter in [0x2A, 0x2B] {
            w.run_system_once_with(
                on_propose_level_grant,
                SessionEvent::ProposeLevelGrant { granter },
            )
            .unwrap();
        }
        assert_eq!(w.resource::<LevelGrant>().granter, Some(0x2A));
        assert!(w.resource::<UiEvents>().is_empty(), "no name yet");
        let asked: Vec<_> = rx.try_iter().collect();
        assert!(matches!(
            asked.as_slice(),
            [ClientCommand::NameQuery { guid: 0x2A }]
        ));
        w.resource_mut::<NameCache>()
            .insert_player(0x2A, "Brisca".into(), None);
        crate::units::names::run_waits_now(&mut w, crate::units::names::NameKey::Player(0x2A));
        assert_eq!(
            w.resource::<UiEvents>().lines(),
            ["LEVEL_GRANT_PROPOSED Brisca"]
        );
        let answer = |w: &mut World, accept: bool| {
            w.run_system_once(move |mut live: NoticesLive, net: Res<NetCommands>| {
                live.answer_level_grant(accept, Some(&net));
            })
            .unwrap();
        };
        answer(&mut w, false);
        assert!(rx.try_iter().next().is_none(), "a decline sends nothing");
        assert_eq!(w.resource::<LevelGrant>().granter, None);
        answer(&mut w, true);
        assert!(rx.try_iter().next().is_none(), "none pending, nothing sent");
        w.resource_mut::<LevelGrant>().granter = Some(0x2A);
        answer(&mut w, true);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::AcceptLevelGrant { granter: 0x2A }]
        ));
    }

    /// `0x50b010`: the linked form fills the name twice, the plain form once; both keep `$a` for
    /// the achievement lane's expansion, from and about the earner.
    #[test]
    fn a_server_first_formats_by_its_link_flag() {
        let get = |key: &str| {
            Some(
                match key {
                    "PLAYER_SERVER_FIRST_ACHIEVEMENT" => "[%s|%s] $a",
                    "SERVER_FIRST_ACHIEVEMENT" => "<%s> $a",
                    _ => return None,
                }
                .to_string(),
            )
        };
        let mut a = ServerFirstAchievement {
            name: "Bob".into(),
            guid: 0x2A,
            achievement: 457,
            linked: true,
        };
        let msg = server_first_line(&get, &a).unwrap();
        assert_eq!(msg.text, "[Bob|Bob] $a");
        assert_eq!(msg.chat_type, CHAT_MSG_ACHIEVEMENT);
        assert_eq!((msg.sender_guid, msg.target_guid), (0x2A, 0x2A));
        assert_eq!(msg.sender_name.as_deref(), Some("Bob"));
        assert_eq!(msg.achievement, 457);
        a.linked = false;
        assert_eq!(server_first_line(&get, &a).unwrap().text, "<Bob> $a");
        assert!(server_first_line(&|_: &str| None, &a).is_none());
    }

    /// `0x551660`: a system line flagged `MOTD` per line, the message grown line by line around
    /// them, then the event; `KBSystem_GetMOTD` reads it at each step.
    #[test]
    fn the_motd_prints_each_line_and_grows_the_message_around_them() {
        use bevy::ecs::system::RunSystemOnce;
        let line = motd_line("Hello");
        assert_eq!(line.kind, Some(ChatEventKind::System));
        assert_eq!((line.text.as_str(), line.flag.as_str()), ("Hello", "MOTD"));
        let mut w = World::new();
        w.insert_resource(KbMotd(Some("old".into())));
        w.init_resource::<UiEvents>();
        w.run_system_once_with(on_motd, SessionEvent::Motd(vec!["a".into(), "b".into()]))
            .unwrap();
        assert_eq!(
            w.resource::<UiEvents>().chat_texts(),
            ["a", "b"],
            "each line added in the handler's turn"
        );
        assert_eq!(
            UiEvents::walk_for_test(&mut w),
            [
                "<world>",
                "<chat>",
                "<world>",
                "<world>",
                "<chat>",
                "<world>",
                "KNOWLEDGE_BASE_SYSTEM_MOTD_UPDATED"
            ],
            "freed, line, appended, newline, line, appended, then the event"
        );
        assert_eq!(w.resource::<KbMotd>().0.as_deref(), Some("a\nb"));
        // 0x551695 frees the buffer; with no line nothing reallocates it, and the verb reads nil.
        w.run_system_once_with(on_motd, SessionEvent::Motd(Vec::new()))
            .unwrap();
        UiEvents::walk_for_test(&mut w);
        assert_eq!(w.resource::<KbMotd>().0, None);
        // 0x95d892: a lone empty line still allocates it, so the verb reads "".
        w.run_system_once_with(on_motd, SessionEvent::Motd(vec![String::new()]))
            .unwrap();
        UiEvents::walk_for_test(&mut w);
        assert_eq!(w.resource::<KbMotd>().0.as_deref(), Some(""));
    }

    /// The timer event fires inside the check, before any later system, with the second-long wait
    /// already begun (`0x548958`).
    #[test]
    fn the_timer_event_fires_inside_its_check() {
        use benilla_formats::{WorldStateUiCatalog, WorldStateUiRow};
        let mut rig = crate::ui_host::script_calls::raise_step_tests::RaiseRig::new(
            &["WORLD_STATE_UI_TIMER_UPDATE"],
            "",
        );
        let mut states = crate::game_world::world_state::WorldStates::default();
        states.init_scope(571, 4197, 4197);
        let w = rig.world();
        w.resource_mut::<NetStatus>().connected = true;
        w.insert_resource(states);
        w.insert_resource(crate::windows::world_state::WorldStateUiRes(
            WorldStateUiCatalog::from_rows(vec![(
                212,
                WorldStateUiRow {
                    map_id: 571,
                    area_id: 4197,
                    phase_shift: 0,
                    icon: String::new(),
                    text: "Next Battle: %4354k".into(),
                    tooltip: String::new(),
                    state_variable: 3801,
                    ui_type: 3,
                    dynamic_icon: String::new(),
                    dynamic_tooltip: String::new(),
                    extended_ui: String::new(),
                    extended_ui_state: [0; 3],
                },
            )]),
        ));
        assert_eq!(
            rig.frame(world_state_ui_timers),
            ["WORLD_STATE_UI_TIMER_UPDATE 1"]
        );
        assert!(rig.frame(world_state_ui_timers).is_empty());
    }
}
