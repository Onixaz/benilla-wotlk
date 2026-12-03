//! Characterization of the guild (#1284): its events and lines fire from the packet handlers, the
//! record and name callbacks and the verbs' calls at 12340's steps, and its verbs read the guild
//! state at the call.

use benilla_protocol::field::{FIELD_PLAYER_GUILDID, FIELD_PLAYER_GUILDRANK};
use benilla_protocol::messages::{
    guild_event, guild_presence, GuildEventLogEntry, GuildEventNotice, GuildPermissions,
    GuildQueryResponse, GuildRoster, GuildRosterMember,
};
use benilla_protocol::SessionEvent;

use super::characterization_tests::{pin, self_values, Rig, OBJECT_TYPE_PLAYER};
use crate::net::ClientCommand;

const GUILD: u32 = 7;
const TIGOLE: u64 = 0x21;
const KAPLAN: u64 = 0x22;

/// Our player at rank 1 of [`GUILD`].
const MEMBER: &[(u16, u32)] = &[
    OBJECT_TYPE_PLAYER,
    (FIELD_PLAYER_GUILDID, GUILD),
    (FIELD_PLAYER_GUILDRANK, 1),
];

const GUILD_VERBS: &[&str] = &["gmembers", "gmotd", "grow1", "granks"];

fn record() -> SessionEvent {
    let mut rank_names: [String; 10] = Default::default();
    rank_names[0] = "Guild Master".into();
    rank_names[1] = "Officer".into();
    SessionEvent::GuildQueryResponse(GuildQueryResponse {
        guild_id: GUILD,
        name: "Legacy".into(),
        rank_names,
        ..Default::default()
    })
}

fn member(guid: u64, name: &str, presence: u8, rank_id: u32) -> GuildRosterMember {
    GuildRosterMember {
        guid,
        presence,
        name: name.into(),
        rank_id,
        level: 80,
        class: 1,
        ..Default::default()
    }
}

fn roster(motd: &str) -> SessionEvent {
    SessionEvent::GuildRoster(GuildRoster {
        motd: motd.into(),
        info: String::new(),
        rank_rights: vec![0xffff_ffff, 0x3, 0x3, 0x3, 0x3],
        rank_bank: vec![Default::default(); 5],
        members: vec![
            member(KAPLAN, "Kaplan", guild_presence::OFFLINE, 1),
            member(TIGOLE, "Tigole", guild_presence::ONLINE, 0),
        ],
    })
}

fn notice(event: u8, params: &[&str], guid: Option<u64>) -> SessionEvent {
    SessionEvent::GuildEvent(GuildEventNotice {
        event,
        params: params.iter().map(|p| (*p).to_string()).collect(),
        guid,
    })
}

fn name_answer(guid: u64, name: &str) -> SessionEvent {
    SessionEvent::PlayerName {
        guid,
        name: name.into(),
        realm: String::new(),
        race: 1,
        class: 1,
        gender: 0,
        declensions: None,
    }
}

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app.insert_resource(crate::net::NetCommands(tx));
    rx
}

/// Run `chunk` with the `World` lent, as a click's script call.
fn call(rig: &mut Rig, chunk: &str) {
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// The unit tooltip's guild line (`0x62141b`-`0x6214ff`): a player's guild record read under the
/// name, a miss asking with the tooltip's rebuild linked (`0x62145b`); the record's answer runs it
/// (`0x61ddd0`), which builds the held unit again with the line.
#[test]
fn the_unit_tooltip_builds_again_with_its_guild_when_the_record_lands() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    let lines = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<String>(
                r#"local t = {}
                   for i = 1, GameTooltip:NumLines() do
                     t[i] = _G["GameTooltipTextLeft" .. i]:GetText() or "nil"
                   end
                   return table.concat(t, "/")"#,
            )
        })
        .expect("a VM")
        .expect("the chunk runs")
    };
    call(
        &mut rig,
        r#"GameTooltip:SetOwner(UIParent, "ANCHOR_NONE"); GameTooltip:SetUnit("player")"#,
    );
    let before = lines(&mut rig);
    assert!(!before.contains("Legacy"), "no record yet: {before}");
    rig.packets(vec![record()], 2);
    let after = lines(&mut rig);
    assert_eq!(
        after.split('/').nth(1),
        Some("Legacy"),
        "the guild under the name: {after}"
    );
}

/// `SMSG_GUILD_ROSTER` (`0x5cc5d0`) with our record held: one bare `GUILD_ROSTER_UPDATE` in the
/// handler's step, the verbs reading the roster sorted and scrubbed, offline members counted and
/// listed by the rank chain with the show-offline word at the CVar's default 1.
#[test]
fn a_roster_fires_once_and_the_verbs_read_it_live() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    rig.packets(vec![record()], 2);
    rig.take();
    let seen = rig.packets(vec![roster("Raid|cff at eight\nsecond")], 2);
    assert_eq!(
        pin(&seen, &["GUILD_ROSTER_UPDATE", "GUILD_MOTD"], GUILD_VERBS),
        ["GUILD_ROSTER_UPDATE | gmembers=2,2 gmotd=Raidcff at eight grow1=Kaplan/Officer granks=5"],
        "bare, no MOTD event from a roster"
    );
}

/// A roster read before our guild's record is cached answers the empty row and leaves the roster
/// callback (`0x5cca2e`); the record's answer fires a bare `GUILD_ROSTER_UPDATE` per callback
/// (`0x5cc990`), the row named in it.
#[test]
fn a_record_miss_fires_the_roster_update_when_the_record_lands() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    let seen = rig.packets(vec![roster("")], 2);
    assert_eq!(
        pin(&seen, &["GUILD_ROSTER_UPDATE"], &["grow1"]),
        ["GUILD_ROSTER_UPDATE | grow1=nil/nil"]
    );
    let seen = rig.packets(vec![record()], 2);
    let updates = pin(&seen, &["GUILD_ROSTER_UPDATE"], &["grow1"]);
    assert!(
        !updates.is_empty()
            && updates
                .iter()
                .all(|u| u == "GUILD_ROSTER_UPDATE | grow1=Kaplan/Officer"),
        "one bare update per callback the misses left: {updates:?}"
    );
}

/// `GE_MOTD` (`0x6d9444`): `GUILD_MOTD` fires before the store, so its listener reads the old
/// MOTD, then `GUILD_ROSTER_UPDATE(1)` reads the new one; no line from the handler.
#[test]
fn the_motd_event_fires_before_its_store() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    rig.packets(vec![record(), roster("Old")], 2);
    rig.take();
    let seen = rig.packets(vec![notice(guild_event::MOTD, &["New\nline"], None)], 2);
    assert_eq!(
        pin(&seen, &["GUILD_MOTD", "GUILD_ROSTER_UPDATE"], &["gmotd"]),
        [
            "GUILD_MOTD New | gmotd=Old",
            "GUILD_ROSTER_UPDATE 1 | gmotd=New"
        ]
    );
}

/// The shared tail (`0x6d98a4`): a join's line, then `GUILD_ROSTER_UPDATE(1)`; an invitation's
/// `GUILD_INVITE_REQUEST` before its line (`0x6cc3e5`, `0x6cc3fa`).
#[test]
fn a_guild_event_shows_its_line_then_updates_the_roster() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    rig.packets(vec![record(), roster("")], 2);
    rig.take();
    let seen = rig.packets(
        vec![
            notice(guild_event::JOINED, &["Furor"], Some(0x30)),
            SessionEvent::GuildInvite {
                inviter: "Thrall".into(),
                guild: "Horde".into(),
            },
        ],
        2,
    );
    let order = pin(
        &seen,
        &[
            "CHAT_MSG_SYSTEM",
            "GUILD_ROSTER_UPDATE",
            "GUILD_INVITE_REQUEST",
        ],
        &[],
    );
    assert_eq!(order.len(), 4, "{order:?}");
    assert!(order[0].starts_with("CHAT_MSG_SYSTEM"), "{order:?}");
    assert_eq!(order[1], "GUILD_ROSTER_UPDATE 1");
    assert_eq!(order[2], "GUILD_INVITE_REQUEST Thrall Horde");
    assert!(order[3].starts_with("CHAT_MSG_SYSTEM"), "{order:?}");
}

/// The verbs act inside their call: `SortGuildRoster` fires `GUILD_ROSTER_UPDATE` in it
/// (`0x5ca937`), the show-offline CVar's callback re-sorts and fires (`0x5ca8a6`), `GuildRoster()`
/// sends once per 10 s (`0x5ca9b0`), and `QueryGuildEventLog()` sends (`0x5cc470`).
#[test]
fn the_verbs_act_inside_their_call() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    rig.packets(vec![record(), roster("")], 2);
    rig.take();
    let rx = tap(&mut rig);
    call(
        &mut rig,
        "CHARZ_SORTED = 0 \
         local f = CreateFrame('Frame') f:RegisterEvent('GUILD_ROSTER_UPDATE') \
         f:SetScript('OnEvent', function() CHARZ_SORTED = CHARZ_SORTED + 1 end) \
         SortGuildRoster('level') CHARZ_AFTER_SORT = CHARZ_SORTED \
         SetGuildRosterShowOffline(false) CHARZ_AFTER_SHOW = GetNumGuildMembers() \
         GuildRoster() GuildRoster() QueryGuildEventLog()",
    );
    let lua = |rig: &Rig, chunk: &str| {
        rig.app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<i64>(chunk)
            .unwrap()
    };
    assert_eq!(
        lua(&rig, "return CHARZ_AFTER_SORT"),
        1,
        "in the sort's call"
    );
    assert_eq!(lua(&rig, "return CHARZ_SORTED"), 2, "and the word's change");
    assert_eq!(
        lua(&rig, "return CHARZ_AFTER_SHOW"),
        1,
        "the word off: online only"
    );
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(
        matches!(
            sent.as_slice(),
            [
                ClientCommand::GuildRosterRequest,
                ClientCommand::GuildEventLogQuery
            ]
        ),
        "the second roster ask is throttled: {sent:?}"
    );
}

/// `MSG_GUILD_EVENT_LOG_QUERY` (`0x5ca6a0`) with names not cached: no event until the last name's
/// callback (`0x5ca460`), which fires `GUILD_EVENT_LOG_UPDATE` in the name answer's step.
#[test]
fn the_event_log_announces_once_its_last_name_lands() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    rig.packets(vec![record()], 2);
    rig.take();
    let seen = rig.packets(
        vec![SessionEvent::GuildEventLog(vec![GuildEventLogEntry {
            kind: 3,
            player1: TIGOLE,
            player2: KAPLAN,
            rank: 1,
            age: 60,
        }])],
        2,
    );
    assert!(pin(&seen, &["GUILD_EVENT_LOG_UPDATE"], &[]).is_empty());
    let seen = rig.packets(vec![name_answer(TIGOLE, "Tigole")], 2);
    assert!(pin(&seen, &["GUILD_EVENT_LOG_UPDATE"], &[]).is_empty());
    let seen = rig.packets(vec![name_answer(KAPLAN, "Kaplan")], 2);
    assert_eq!(
        pin(&seen, &["GUILD_EVENT_LOG_UPDATE"], &["gevents", "gevent1"]),
        ["GUILD_EVENT_LOG_UPDATE | gevents=1 gevent1=promote/Tigole/Kaplan"]
    );
}

/// `MSG_GUILD_PERMISSIONS` (`0x5cb9f0`): one rank's record, then a bare `GUILD_ROSTER_UPDATE`; our
/// rank's watch (`0x6d1ae0`) asks the rights again, then fires a bare `PLAYER_GUILD_UPDATE`.
#[test]
fn permissions_and_the_rank_watch() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    rig.packets(vec![record(), roster("")], 2);
    rig.take();
    let seen = rig.packets(
        vec![SessionEvent::GuildPermissions(GuildPermissions {
            rank: 1,
            rights: 0x10,
            ..Default::default()
        })],
        2,
    );
    assert_eq!(
        pin(&seen, &["GUILD_ROSTER_UPDATE"], &["ginvite"]),
        ["GUILD_ROSTER_UPDATE | ginvite=1"]
    );
    let rx = tap(&mut rig);
    let seen = rig.packets(vec![self_values(&[(FIELD_PLAYER_GUILDRANK, 2)])], 2);
    assert_eq!(
        pin(&seen, &["PLAYER_GUILD_UPDATE"], &[]),
        ["PLAYER_GUILD_UPDATE"]
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [
            ClientCommand::GuildPermissionsRequest,
            ClientCommand::GuildBankMoneyWithdrawnRequest
        ]
    ));
}

/// A `/reload` keeps the guild state, which 12340 resets only at game init (`0x5cd0b0`); the world
/// entry's guild bank step (`0x5a56f0`) asks the withdrawn money, then the guild's step (`0x5cb900`)
/// clears the MOTD after `PLAYER_ENTERING_WORLD` and asks `MSG_GUILD_PERMISSIONS` alone.
#[test]
fn a_reload_keeps_the_roster_and_the_world_entry_clears_the_motd() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    rig.packets(vec![record(), roster("Raid")], 2);
    rig.take();
    let rx = tap(&mut rig);
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run("ReloadUI()")
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_ENTERING_WORLD", "GUILD_ROSTER_UPDATE"],
            &["gmembers", "gmotd"]
        ),
        ["PLAYER_ENTERING_WORLD | gmembers=2,2 gmotd=Raid"]
    );
    assert_eq!(rig.live_now().verbs["gmotd"], "", "cleared after the entry");
    let sent: Vec<&str> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::GuildBankMoneyWithdrawnRequest => Some("bank money"),
            ClientCommand::GuildPermissionsRequest => Some("permissions"),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["bank money", "permissions"]);
}

/// The in-game UI's init registers `guildShowOffline` after the guild's game init, and the
/// registration runs its callback (`0x52b823`, `0x52baa3` -> `0x51d9b0` -> `0x512730`): the word
/// follows the CVar from the load, so the stock checkbox and the count agree; a reload runs it
/// again (`0x52af40`).
#[test]
fn the_show_offline_word_follows_the_cvar_from_the_ui_load() {
    let Some(mut rig) = Rig::login(MEMBER) else {
        return;
    };
    rig.packets(vec![record(), roster("")], 2);
    rig.take();
    assert_eq!(
        rig.live_now().verbs["gmembers"],
        "2,2",
        "the CVar's default 1"
    );
    call(&mut rig, "SetGuildRosterShowOffline(false)");
    assert_eq!(rig.live_now().verbs["gmembers"], "1,2");
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run("ReloadUI()")
        .unwrap();
    rig.run(4);
    rig.take();
    assert_eq!(
        rig.live_now().verbs["gmembers"],
        "1,2",
        "the reload's registration keeps the word at the CVar's 0"
    );
}
