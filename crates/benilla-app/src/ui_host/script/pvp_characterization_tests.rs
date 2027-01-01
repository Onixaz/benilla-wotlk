//! Characterization of the PvP verbs (#1392 batch 4): the duel, battlefield and arena team
//! verbs' packets and app-side steps, and when they reach the engine relative to their call,
//! through whole frames with the stock UI. The packets are read off the command tap.

use benilla_protocol::field::FIELD_PLAYER_FIELD_ARENA_TEAM_INFO_1_1;
use benilla_protocol::messages::{BattlefieldList, BattlefieldStatus};
use benilla_protocol::SessionEvent;

use super::characterization_tests::{Rig, ME, OBJECT_TYPE_PLAYER};
use benilla_session::net::ClientCommand;

const ARBITER: u64 = 0xF110_0000_0000_0001;
const BATTLEMASTER: u64 = 0xF130_0000_0000_0050;

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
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

/// Pin: `AcceptDuel` and `CancelDuel` send the held arbiter inside their call (`0x5cfbd0`,
/// `0x5cfc50`).
#[test]
fn the_duel_answers_go_out_in_the_call() {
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
    assert_eq!(
        sent(&rx),
        [
            format!("DuelAccepted {{ arbiter: {ARBITER} }}"),
            format!("DuelCancelled {{ arbiter: {ARBITER} }}"),
        ]
    );
}

/// Pin: the battlefield verbs send inside their call, in call order: the score ask (`0x54ce30`),
/// the battle-manager queue request (`0x54d590`), the hearth (`0x54c7d7`), the leave (`0x54c2af`) and
/// the port answer (`0x54dc27`).
#[test]
fn the_battlefield_sends_go_out_in_the_call() {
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
    assert_eq!(
        sent(&rx),
        [
            "RequestBattlefieldScoreData".to_string(),
            "BattlefieldMgr(QueueRequest { queue_id: 5 })".to_string(),
            "HearthAndResurrect".to_string(),
            "LeaveBattlefield { queue: 0 }".to_string(),
            format!(
                "BattlefieldPort {{ queue: {}, accept: true }}",
                (2u64 << 16) | 0x80
            ),
        ]
    );
}

/// Pin: `RequestBattlegroundInstanceInfo` (`0x54e6a0`) and `JoinBattlefield` (`0x54cc70`) send
/// inside their call, in call order.
#[test]
fn the_list_and_join_go_out_in_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let rx = tap(&mut rig);
    call(
        &mut rig,
        "RequestBattlegroundInstanceInfo(1) JoinBattlefield(1) return ''",
    );
    let out = sent(&rx);
    assert_eq!(out.len(), 2, "{out:?}");
    assert!(out[0].starts_with("BattlefieldList {"), "{out:?}");
    assert!(out[1].starts_with("BattlemasterJoin {"), "{out:?}");
}

/// Pin: `CloseBattlefield` drops the app's battlemaster inside its call (`0x549b40`).
#[test]
fn close_battlefield_drops_the_battlemaster_in_the_call() {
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
            .resource::<crate::windows::battlefield::Battlefield>()
            .battlemaster()
    };
    assert_eq!(held(&rig), Some(BATTLEMASTER));
    call(&mut rig, "CloseBattlefield() return ''");
    assert_eq!(held(&rig), None);
}

/// Pin: the arena team verbs send inside their call (`0x515d9d`, `0x6d4840`, `0x515e7a`); the
/// roster ask goes through its 10 s throttle (`0x5a3600`), which the login's team update armed
/// (`0x5a3700`), so it sends nothing.
#[test]
fn the_arena_team_sends_go_out_in_the_call() {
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
    assert_eq!(
        sent(&rx),
        [
            "ArenaTeam(Invite { team_id: 7, name: \"Bob\" })",
            "ArenaTeam(Accept)",
            "ArenaTeam(Leave { team_id: 7 })",
        ]
    );
}

/// With the throttle clear, `ArenaTeamRoster` sends its slot's team inside the call (`0x5a3d45`
/// -> `0x5a3600`, sent at `0x5a36b0`), off our player's team words (`0x5a361a`), and a second ask
/// inside 10 s is held (`0x5a3673`).
#[test]
fn the_arena_roster_ask_goes_out_in_the_call_and_arms_its_throttle() {
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_PLAYER_FIELD_ARENA_TEAM_INFO_1_1, 7),
    ]) else {
        return;
    };
    *rig.app
        .world_mut()
        .resource_mut::<crate::windows::arena_team::RosterThrottle>() = Default::default();
    let rx = tap(&mut rig);
    call(&mut rig, "ArenaTeamRoster(1) return ''");
    assert_eq!(sent(&rx), ["ArenaTeam(Roster { team_id: 7 })"]);
    call(&mut rig, "ArenaTeamRoster(1) ArenaTeamRoster(2) return ''");
    assert_eq!(sent(&rx), [] as [&str; 0], "held, and slot 2 has no team");
}

/// A party we lead with one member.
fn party_we_lead() -> SessionEvent {
    SessionEvent::GroupList {
        group_type: 0,
        own_flags: 0,
        own_assignments: 0,
        own_roles: 0,
        members: vec![benilla_protocol::messages::GroupMemberEntry {
            name: "Mate".into(),
            guid: 0x42,
            status: 1,
            flags: 0,
            roles: 0,
        }],
        leader: ME,
        loot: None,
        difficulties: None,
        lfg_restricted: false,
        lfg_status: 0,
        lfg_slot: 0,
        battleground: false,
        group_guid: 0,
        counter: 0,
    }
}

/// The system lines added since the last take.
fn system_lines(rig: &mut Rig) -> Vec<String> {
    rig.take()
        .into_iter()
        .filter(|s| s.event == "CHAT_MSG_SYSTEM")
        .map(|s| s.args)
        .collect()
}

/// Two client timers due in one frame run earliest due first, whichever was armed first: the
/// event timers read the clock once (`0x48113c`) and run their queue's head while it is due
/// (`0x481163`, `0x4811a4`). The ready check's close (`0x573670`, due 30 s after its arm) and the
/// duel countdown's next line (`0x5cf870`, due 1 s after its last) are the two.
#[test]
fn the_client_timers_due_in_one_frame_run_earliest_first() {
    for countdown_first in [true, false] {
        let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        let set_clock = |rig: &mut Rig, at: f64| {
            rig.app
                .world_mut()
                .non_send_resource_mut::<benilla_ui::script::UiScript>()
                .set_now(at);
        };
        let check_due = |rig: &Rig| {
            rig.app
                .world()
                .non_send_resource::<benilla_ui::script::UiScript>()
                .ready_check_timer_due()
        };
        let mut armed = vec![
            party_we_lead(),
            SessionEvent::ReadyCheckStarted { initiator: ME },
        ];
        let due = if countdown_first {
            // The countdown's timer comes due a second on, the check's thirty.
            armed.push(SessionEvent::DuelCountdown { seconds: 3 });
            rig.packets(armed, 1);
            check_due(&rig).expect("the initiator's timer (`0x57486b`)")
        } else {
            // The countdown starts half a second before the check's timer is due, so its own
            // comes due half a second after it.
            rig.packets(armed, 1);
            let due = check_due(&rig).expect("the initiator's timer (`0x57486b`)");
            set_clock(&mut rig, due - 0.5);
            rig.packets(vec![SessionEvent::DuelCountdown { seconds: 3 }], 1);
            assert_eq!(check_due(&rig), Some(due), "not yet run");
            due
        };
        set_clock(&mut rig, due + 10.0);
        rig.take();
        rig.run(1);
        let lines = system_lines(&mut rig);
        let at = |needle: &str| lines.iter().position(|l| l.contains(needle));
        let (countdown, close) = (at("Duel starting: 2"), at("Away"));
        assert!(countdown.is_some() && close.is_some(), "{lines:?}");
        assert_eq!(
            countdown < close,
            countdown_first,
            "countdown first: {countdown_first}, {lines:?}"
        );
    }
}

/// The countdown's timer, as the event timers hold it.
fn countdown_due(rig: &Rig) -> Option<f64> {
    crate::windows::duel::countdown_due(rig.app.world())
}

/// The system lines one packet adds in its frame.
fn packet_lines(rig: &mut Rig, ev: SessionEvent) -> Vec<String> {
    rig.take();
    rig.send(ev);
    rig.run(1);
    system_lines(rig)
}

/// The VM, for its clock.
fn vm(rig: &mut Rig) -> bevy::prelude::Mut<'_, benilla_ui::script::UiScript> {
    rig.app
        .world_mut()
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
}

/// The countdown's callback (`0x5cf870`) adds its line (`0x5cf8c5`) before it arms the next one
/// (`0x5cf8e2`), and the arm reads the clock itself (`0x481455`), so the next line is due a second
/// after this line's handlers return, from the packet handler (`0x5cfa75`) and from the timer.
#[test]
fn the_duel_countdown_arms_its_next_line_after_showing_this_one() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    vm(&mut rig).set_live_clock(true);
    // A listener that holds each countdown line for 30 ms of the clock and notes when it let go.
    call(
        &mut rig,
        "local f = CreateFrame('Frame') f:RegisterEvent('CHAT_MSG_SYSTEM')          f:SetScript('OnEvent', function(_, _, text)            if not strfind(text, 'Duel starting') then return end            local t = GetTime() while GetTime() - t < 0.03 do end            DUEL_LINE_DONE = GetTime() end) return ''",
    );
    let done = |rig: &mut Rig| -> f64 {
        call(rig, "return tostring(DUEL_LINE_DONE)")
            .parse()
            .expect("the listener ran")
    };
    let lines = packet_lines(&mut rig, SessionEvent::DuelCountdown { seconds: 3 });
    assert!(
        lines.iter().any(|l| l.contains("Duel starting: 3")),
        "{lines:?}"
    );
    let (first_done, first_due) = (done(&mut rig), countdown_due(&rig).expect("armed"));
    assert!(
        first_due >= first_done + 1.0,
        "the handler's arm: due {first_due}, line done {first_done}"
    );

    vm(&mut rig).set_now(first_due + 0.01);
    rig.take();
    rig.run(1);
    let lines = system_lines(&mut rig);
    assert!(
        lines.iter().any(|l| l.contains("Duel starting: 2")),
        "{lines:?}"
    );
    let (second_done, second_due) = (done(&mut rig), countdown_due(&rig).expect("re-armed"));
    assert!(second_done > first_done, "the second line's listener ran");
    assert!(
        second_due >= second_done + 1.0,
        "the callback's arm: due {second_due}, line done {second_done}"
    );
}

/// The two fixes to 12340's countdown (`docs/DEVIATIONS.md`): a zero shows and arms nothing, where
/// 12340 shows 0, wraps the count (`0x5cf8cd`) and re-arms every second; a second packet drops the
/// running timer, where 12340 only overwrites its handle (`0x5cf8e7`) and both run on one count.
/// Each line's timer is due exactly one period, `0x3e8` ms (`0x5cf8dd`), from its arm.
#[test]
fn a_zero_countdown_shows_nothing_and_a_second_one_replaces_the_first() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let lines = packet_lines(&mut rig, SessionEvent::DuelCountdown { seconds: 0 });
    assert!(
        !lines.iter().any(|l| l.contains("Duel starting")),
        "{lines:?}"
    );
    assert_eq!(countdown_due(&rig), None);

    // On a held clock each arm is due one period, `0x3e8` ms (`0x5cf8dd`), from a clock read
    // inside its frame: the packet handler's arm and the callback's own (`0x5cf8e2`).
    let mut armed = 0;
    let mut framed = |rig: &mut Rig, ev: Option<SessionEvent>| -> Vec<String> {
        let before = vm(rig).get_time();
        rig.take();
        if let Some(ev) = ev {
            rig.send(ev);
        }
        rig.run(1);
        let after = vm(rig).get_time();
        assert!(after - before < 0.5, "one frame: {before} to {after}");
        if let Some(due) = countdown_due(rig) {
            assert!(
                (before + 1.0..=after + 1.0).contains(&due),
                "due {due}, the frame ran {before} to {after}"
            );
            armed += 1;
        }
        system_lines(rig)
    };
    framed(&mut rig, Some(SessionEvent::DuelCountdown { seconds: 3 }));
    let first = countdown_due(&rig).expect("armed by the handler");
    vm(&mut rig).set_now(first + 0.01);
    let second = framed(&mut rig, None);
    assert!(
        second.iter().any(|l| l.contains("Duel starting: 2")),
        "{second:?}"
    );
    let mut shown = framed(&mut rig, Some(SessionEvent::DuelCountdown { seconds: 2 }));
    while let Some(due) = countdown_due(&rig) {
        vm(&mut rig).set_now(due + 0.01);
        shown.extend(framed(&mut rig, None));
    }
    assert_eq!(armed, 3, "two arms by the handler and one by the callback");
    // Past the last line nothing is left to run.
    let now = vm(&mut rig).get_time();
    vm(&mut rig).set_now(now + 5.0);
    rig.run(2);
    shown.extend(system_lines(&mut rig));
    let shown: Vec<&String> = shown
        .iter()
        .filter(|l| l.contains("Duel starting"))
        .collect();
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(
        shown[0].contains(": 2") && shown[1].contains(": 1"),
        "{shown:?}"
    );
}

/// A ready check started in the `/partytest` sandbox runs both steps of the server's echo: the arm
/// (`0x574d50`) and the initiator-name step (`0x5747d0`), whose `READY_CHECK` (`0x574808`) is
/// followed by the initiator's 30 s timer (`0x57486b`); its run (`0x573670`) closes the check.
#[test]
fn a_sandbox_ready_check_arms_the_initiators_timer_and_closes() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![party_we_lead()], 1);
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::party::GroupState>()
        .test = true;
    rig.take();
    let rx = tap(&mut rig);
    call(&mut rig, "DoReadyCheck() return ''");
    rig.run(1);
    assert!(
        !sent(&rx).iter().any(|c| c.contains("ReadyCheck")),
        "the sandbox answers for the server"
    );
    let events: Vec<String> = rig.take().into_iter().map(|s| s.event).collect();
    assert!(events.iter().any(|e| e == "READY_CHECK"), "{events:?}");
    fn script(rig: &mut Rig) -> bevy::prelude::Mut<'_, benilla_ui::script::UiScript> {
        rig.app
            .world_mut()
            .non_send_resource_mut::<benilla_ui::script::UiScript>()
    }
    let due = script(&mut rig)
        .ready_check_timer_due()
        .expect("the initiator's timer (`0x57486b`)");
    script(&mut rig).set_now(due + 1.0);
    rig.run(1);
    let lines = system_lines(&mut rig);
    assert!(lines.iter().any(|l| l.contains("Away")), "{lines:?}");
    assert_eq!(script(&mut rig).ready_check_timer_due(), None);
}

/// `StartDuel` by name matches a held player (`0x520190`), casts the book's duel spell at it
/// through the cast entry inside the call (`0x5cf9a1`), then stores it as the challenger
/// (`0x5cf9a9`).
#[test]
fn start_duel_casts_at_its_match_in_the_call_and_stores_it() {
    const BOB: u64 = 0x0000_0000_0000_0042;
    const DUEL: u32 = 7266;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            super::characterization_tests::player_create(BOB),
            SessionEvent::PlayerName {
                guid: BOB,
                name: "Bob".into(),
                realm: String::new(),
                race: 1,
                gender: 0,
                class: 1,
                declensions: None,
            },
            SessionEvent::SpellLearned { spell_id: DUEL },
        ],
        2,
    );
    let rx = tap(&mut rig);
    call(&mut rig, "StartDuel('Bob') return ''");
    let casts: Vec<_> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::CastSpell {
                spell_id, target, ..
            } => Some((spell_id, format!("{target:?}"))),
            _ => None,
        })
        .collect();
    assert_eq!(casts.len(), 1, "{casts:?}");
    assert_eq!(casts[0].0, DUEL);
    assert!(casts[0].1.contains(&BOB.to_string()), "{casts:?}");
    let stored = rig
        .app
        .world_mut()
        .resource_mut::<crate::windows::duel::DuelState>()
        .take_challenger();
    assert_eq!(stored, Some(BOB));
}
