//! Characterization of the dungeon finder (#1284): its packets run their transitions at the
//! handler's step with the lines and events in 12340's order, the verbs read and send at the call,
//! and the engine outlives a `/reload` as 12340 keeps it.

use benilla_protocol::messages::{LfgDungeonReward, LfgPacket, LfgUpdate};
use benilla_protocol::SessionEvent;

use super::characterization_tests::{pin, Rig, OBJECT_TYPE_PLAYER};
use crate::net::ClientCommand;

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app.insert_resource(crate::net::NetCommands(tx));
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
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run("ReloadUI()")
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
