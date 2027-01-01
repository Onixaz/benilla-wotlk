//! Characterization of the dungeon finder (#1284): its packets run their transitions at the
//! handler's step with the lines and events in 12340's order, the verbs read and send at the call,
//! and the engine outlives a `/reload` as 12340 keeps it.

use benilla_protocol::messages::{LfgDungeonReward, LfgPacket, LfgUpdate};
use benilla_protocol::SessionEvent;

use super::characterization_tests::{pin, Rig, OBJECT_TYPE_PLAYER};
use benilla_session::net::ClientCommand;

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rx
}

/// Evaluate `chunk` with the `World` lent, as a script call between frames.
fn eval(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

/// The first random dungeon the tables hold: a type-6 row.
fn a_random_dungeon(rig: &mut Rig) -> Option<u32> {
    let id = eval(
        rig,
        "for i = 1, 400 do local n, t = GetLFGDungeonInfo(i) \
           if n and t == 6 then return tostring(i) end end return ''",
    );
    id.parse().ok()
}

/// `SMSG_LFG_UPDATE_PLAYER` joining the queue (`0x55bdc0`): the join's sound and line come before
/// the copy and `LFG_UPDATE(false)` (`0x55c2d5`, `0x55c339`, `0x55c381`), all in the handler's
/// step.
#[test]
fn a_join_shows_its_line_before_lfg_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let Some(dungeon) = a_random_dungeon(&mut rig) else {
        return;
    };
    rig.take();
    let seen = rig.packets(
        vec![SessionEvent::Lfg(LfgPacket::UpdatePlayer(LfgUpdate {
            update_type: 6,
            // The player update's one joined byte, which the parser reads into both.
            joined: true,
            lfg_joined: true,
            queued: true,
            slots: vec![dungeon | 6 << 24],
            ..Default::default()
        }))],
        2,
    );
    let order = pin(
        &seen,
        &["CHAT_MSG_SYSTEM", "LFG_UPDATE", "UI_ERROR_MESSAGE"],
        &[],
    );
    assert_eq!(order.len(), 2, "{order:?}");
    assert!(order[0].starts_with("CHAT_MSG_SYSTEM"), "{order:?}");
    assert_eq!(order[1], "LFG_UPDATE false");
}

/// The engine is the game's: after `SMSG_LFG_PLAYER_INFO` and a `/reload`, the random list
/// reads as the packet left it, with no new answer.
#[test]
fn a_reload_keeps_the_engine() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let Some(dungeon) = a_random_dungeon(&mut rig) else {
        return;
    };
    rig.packets(
        vec![SessionEvent::Lfg(LfgPacket::PlayerInfo {
            rewards: vec![LfgDungeonReward {
                slot: dungeon | 6 << 24,
                base_money: 100,
                ..Default::default()
            }],
            locks: Vec::new(),
        })],
        2,
    );
    let before = eval(&mut rig, "return tostring(GetNumRandomDungeons())");
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    assert_eq!(
        eval(&mut rig, "return tostring(GetNumRandomDungeons())"),
        before,
        "the reloaded UI reads the engine the packet filled"
    );
    assert_ne!(before, "0", "the packet filled the random list");
    assert_eq!(
        eval(
            &mut rig,
            &format!("return tostring((select(2, GetLFGDungeonRewards({dungeon}))))")
        ),
        "100",
        "and the rewards it carried"
    );
}

/// The verbs act inside their call: `SetLFGRoles` fires `LFG_ROLE_UPDATE` before it returns
/// (`0x553e0b`), and the lock ask sends in its call, three per ten seconds, refused past them.
#[test]
fn the_verbs_send_and_fire_inside_their_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let rx = tap(&mut rig);
    let log = eval(
        &mut rig,
        "LOG = {} local f = CreateFrame('Frame') f:RegisterEvent('LFG_ROLE_UPDATE') \
         f:SetScript('OnEvent', function(_, e) LOG[#LOG + 1] = e end) \
         SetLFGRoles(false, true, false, true) \
         local seen = table.concat(LOG, ',') \
         local a, b, c, d = RequestLFDPlayerLockInfo(), RequestLFDPlayerLockInfo(), \
           RequestLFDPlayerLockInfo(), RequestLFDPlayerLockInfo() \
         return seen .. '|' .. tostring(a) .. ',' .. tostring(b) .. ',' .. tostring(c) .. ',' .. tostring(d)",
    );
    assert_eq!(
        log, "LFG_ROLE_UPDATE|true,true,true,false",
        "three per ten seconds"
    );
    let asks = rx
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::Lfg(benilla_ui::script::LfgRequest::PlayerLockInfo)
            )
        })
        .count();
    assert_eq!(asks, 3, "each allowed ask sent in its call");
}

/// The install's first random dungeon (a type-6 row), as `GetLFGDungeonInfo` lists it.
fn first_random_dungeon() -> Option<u32> {
    let data = benilla_formats::wow_data_or_skip!(None);
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let catalog = crate::windows::lfg::read_catalog(&mut chain).expect("the dungeon tables");
    catalog
        .dungeons
        .iter()
        .filter(|d| d.type_id == 6)
        .map(|d| d.id as u32)
        .min()
}

/// 12340 initializes the dungeon finder before it sends the login (`0x405540` -> `0x55d440`), so
/// its handlers take the whole login burst: `SMSG_LFG_PLAYER_INFO` in the frame `Connected` lands,
/// ahead of our create, is still read after the in-game UI loads.
#[test]
fn a_dungeon_finder_packet_in_the_login_burst_outlives_the_initialization() {
    let Some(dungeon) = first_random_dungeon() else {
        return;
    };
    let info = SessionEvent::Lfg(LfgPacket::PlayerInfo {
        rewards: vec![LfgDungeonReward {
            slot: dungeon | 6 << 24,
            base_money: 100,
            ..Default::default()
        }],
        locks: Vec::new(),
    });
    let Some(mut rig) = Rig::login_after(vec![info], &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    assert_ne!(
        eval(&mut rig, "return tostring(GetNumRandomDungeons())"),
        "0",
        "the burst's packet filled the random list"
    );
    assert_eq!(
        eval(
            &mut rig,
            &format!("return tostring((select(2, GetLFGDungeonRewards({dungeon}))))")
        ),
        "100",
    );
}

/// The world entry's battlefield part (`0x528230`), then the dungeon finder's status and lock asks
/// (`0x528267` -> `0x557240`), the arena teams' roster asks (`0x52826c` -> `0x5a3dc0`), the guild
/// bank's withdrawn-money ask (`0x52827b` -> `0x5a56f0`), the guild's rights (`0x528280` ->
/// `0x5cb900`), then the calendar's pending-invite count (`0x528285` -> `0x5be2a0`).
#[test]
fn the_world_entry_asks_in_the_cascade_order_through_the_calendar() {
    use benilla_protocol::field::FIELD_PLAYER_FIELD_ARENA_TEAM_INFO_1_1 as TEAM;
    use benilla_protocol::field::FIELD_PLAYER_GUILDID;
    use benilla_session::net::ArenaTeamCommand;
    use benilla_ui::script::LfgRequest;

    let Some((_rig, rx)) = Rig::login_tapped(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER, (TEAM, 7), (FIELD_PLAYER_GUILDID, 9)],
    ) else {
        return;
    };
    let sends: Vec<&str> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::BattlefieldStatusRequest => Some("battlefield status"),
            ClientCommand::Lfg(LfgRequest::GetStatus) => Some("lfg status"),
            ClientCommand::Lfg(LfgRequest::PlayerLockInfo) => Some("lfg locks"),
            ClientCommand::ArenaTeam(ArenaTeamCommand::Roster { .. }) => Some("arena roster"),
            ClientCommand::GuildBankMoneyWithdrawnRequest => Some("bank money"),
            ClientCommand::GuildPermissionsRequest => Some("guild rights"),
            ClientCommand::Calendar(benilla_protocol::messages::CalendarCommand::GetNumPending) => {
                Some("calendar pending")
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        sends,
        [
            "battlefield status",
            "lfg status",
            "lfg locks",
            "arena roster",
            "bank money",
            "guild rights",
            "calendar pending"
        ]
    );
}
