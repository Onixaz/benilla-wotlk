//! Characterization of the PvP verbs (#1392 batch 4): the duel, battlefield and arena team
//! verbs' packets and app-side steps, and when they reach the engine relative to their call,
//! through whole frames with the stock UI. The packets are read off the command tap.

use benilla_protocol::field::FIELD_PLAYER_FIELD_ARENA_TEAM_INFO_1_1;
use benilla_protocol::messages::{BattlefieldList, BattlefieldStatus};
use benilla_protocol::SessionEvent;

use super::characterization_tests::{Rig, OBJECT_TYPE_PLAYER};
use crate::net::ClientCommand;

const ARBITER: u64 = 0xF110_0000_0000_0001;
const BATTLEMASTER: u64 = 0xF130_0000_0000_0050;

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app.insert_resource(crate::net::NetCommands(tx));
    rx
}

/// Run `chunk` with the `World` lent, as a click's script call, and answer what it returns.
fn call(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

/// What went out since the last read, each as its debug line.
fn sent(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter().map(|c| format!("{c:?}")).collect()
}

/// A queued battleground in slot 0.
fn queued_status() -> SessionEvent {
    SessionEvent::BattlefieldStatus(BattlefieldStatus {
        slot: 0,
        queue: (2 << 16) | 0x80,
        status: 1,
        queued: Some((60_000, 0)),
        ..Default::default()
    })
}

/// Pin: `AcceptDuel` and `CancelDuel` send the held arbiter at the frame after their call.
#[test]
fn the_duel_answers_go_out_after_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![SessionEvent::DuelRequested {
            arbiter: ARBITER,
            challenger: 0x99,
        }],
        2,
    );
    let rx = tap(&mut rig);
    call(&mut rig, "AcceptDuel() CancelDuel() return ''");
    assert!(sent(&rx).is_empty(), "nothing inside the call");
    rig.run(1);
    assert_eq!(
        sent(&rx),
        [
            format!("DuelAccepted {{ arbiter: {ARBITER} }}"),
            format!("DuelCancelled {{ arbiter: {ARBITER} }}"),
        ]
    );
}

/// Pin: the battlefield verbs' sends go out at the frame after their call, in call order by kind:
/// the port, the leave, the hearth, the battle-manager request, then the score request.
#[test]
fn the_battlefield_sends_go_out_after_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![queued_status()], 2);
    let rx = tap(&mut rig);
    let answer = call(
        &mut rig,
        "RequestBattlefieldScoreData() BattlefieldMgrQueueRequest(5) HearthAndResurrectFromArea()
         LeaveBattlefield() return tostring(AcceptBattlefieldPort(1, 1))",
    );
    assert_eq!(answer, "1");
    assert!(sent(&rx).is_empty(), "nothing inside the call");
    rig.run(1);
    let mut out = sent(&rx);
    out.sort();
    assert_eq!(
        out,
        [
            "BattlefieldMgr(QueueRequest { queue_id: 5 })".to_string(),
            format!(
                "BattlefieldPort {{ queue: {}, accept: true }}",
                (2u64 << 16) | 0x80
            ),
            "HearthAndResurrect".to_string(),
            "LeaveBattlefield { queue: 0 }".to_string(),
            "RequestBattlefieldScoreData".to_string(),
        ]
    );
}

/// Pin: `RequestBattlegroundInstanceInfo` and `JoinBattlefield` send at the frame after their
/// call.
#[test]
fn the_list_and_join_go_out_after_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let rx = tap(&mut rig);
    call(
        &mut rig,
        "RequestBattlegroundInstanceInfo(1) JoinBattlefield(1) return ''",
    );
    assert!(sent(&rx).is_empty(), "nothing inside the call");
    rig.run(1);
    let out = sent(&rx);
    assert_eq!(out.len(), 2, "{out:?}");
    assert!(out[0].starts_with("BattlemasterJoin {"), "{out:?}");
    assert!(out[1].starts_with("BattlefieldList {"), "{out:?}");
}

/// Pin: `CloseBattlefield` drops the app's battlemaster at the frame after its call.
#[test]
fn close_battlefield_drops_the_battlemaster_after_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![SessionEvent::BattlefieldList(BattlefieldList {
            battlemaster: BATTLEMASTER,
            bg_type: 2,
            ..Default::default()
        })],
        2,
    );
    let held = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::ui_battlefield::Battlefield>()
            .battlemaster()
    };
    assert_eq!(held(&rig), Some(BATTLEMASTER));
    call(&mut rig, "CloseBattlefield() return ''");
    assert_eq!(held(&rig), Some(BATTLEMASTER), "kept inside the call");
    rig.run(1);
    assert_eq!(held(&rig), None);
}

/// Pin: the arena team verbs send at the frame after their call; the roster ask goes through its
/// 10 s throttle, which the login's team update armed (`0x5a3700`), so it sends nothing.
#[test]
fn the_arena_team_sends_go_out_after_the_call() {
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_PLAYER_FIELD_ARENA_TEAM_INFO_1_1, 7),
    ]) else {
        return;
    };
    let rx = tap(&mut rig);
    call(
        &mut rig,
        r#"ArenaTeamRoster(1) ArenaTeamRoster(1) ArenaTeamInviteByName(1, "Bob")
           AcceptArenaTeam() ArenaTeamLeave(1) return ''"#,
    );
    assert!(sent(&rx).is_empty(), "nothing inside the call");
    rig.run(1);
    assert_eq!(
        sent(&rx),
        [
            "ArenaTeam(Invite { team_id: 7, name: \"Bob\" })",
            "ArenaTeam(Accept)",
            "ArenaTeam(Leave { team_id: 7 })",
        ]
    );
}
