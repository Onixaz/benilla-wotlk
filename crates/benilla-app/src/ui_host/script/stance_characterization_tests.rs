//! Characterization of the sheath (`0x736d30`) and stand (`0x6dcb40`) setters' callers: each sends
//! in its own turn, read off the `login_full` tap as the call or the packet returns.

use benilla_protocol::field::{FIELD_UNIT_BYTES_1, FIELD_UNIT_FACTIONTEMPLATE};
use benilla_protocol::SessionEvent;
use bevy::prelude::Entity;
use crossbeam_channel::Receiver;

use super::characterization_tests::{self_values, Rig, ME, OBJECT_TYPE_PLAYER};
use super::frame_order_characterization_tests::prey_ahead;
use super::input_characterization_tests::armed;
use crate::units::creature_anim::AnimDriver;
use benilla_session::net::ClientCommand;

/// The tapped client, our body with a sword in the main hand and the sheath at `sheath`.
fn login(sheath: u8) -> Option<(Rig, Receiver<ClientCommand>, Entity)> {
    let (mut rig, rx) = Rig::login_tapped(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_FACTIONTEMPLATE, 1)],
    )?;
    rig.run(1);
    let body = armed(&mut rig);
    rig.app
        .world_mut()
        .entity_mut(body)
        .insert(AnimDriver::sheathed_as(sheath));
    sent(&rx);
    Some((rig, rx, body))
}

/// The server seats us, as its field update does.
fn seat(rig: &mut Rig, rx: &Receiver<ClientCommand>) {
    rig.packets(vec![self_values(&[(FIELD_UNIT_BYTES_1, 1)])], 1);
    sent(rx);
}

fn lua(rig: &mut Rig, chunk: &str) {
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// A chunk whose listener of `event` sends a roll, to order the event against the sends.
fn roll_on(event: &str) -> String {
    format!(
        "local f = CreateFrame('Frame') f:RegisterEvent('{event}') \
         f:SetScript('OnEvent', function() RandomRoll(1, 100) end)"
    )
}

/// The stance sends the tap saw and the packets they stand beside, in send order.
fn sent(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSheathed { state } => Some(format!("sheath {state}")),
            ClientCommand::StandStateChange { state } => Some(format!("stand {state}")),
            ClientCommand::AttackSwing { .. } => Some("swing".into()),
            ClientCommand::TextEmote { .. } => Some("emote".into()),
            ClientCommand::RandomRoll { .. } => Some("roll".into()),
            _ => None,
        })
        .collect()
}

/// The melee enter stands a seated player (`0x6e2771`), swings (`0x6e2806`), then draws
/// (`0x6e2833`), all before `StartAttack()` returns.
#[test]
fn an_attack_stands_swings_and_draws_inside_its_call() {
    let Some((mut rig, rx, body)) = login(0) else {
        return;
    };
    prey_ahead(&mut rig, 1.0);
    seat(&mut rig, &rx);
    lua(&mut rig, "StartAttack()");
    assert_eq!(sent(&rx), ["stand 0", "swing", "sheath 1"]);
    let drawn = rig.app.world().get::<AnimDriver>(body).unwrap();
    assert_eq!(drawn.sheath_state(), Some(1));
}

/// An emote past its gates stows (`0x6ddabc`), a posture one then sets its stand state
/// (`0x6ddadc`), and the packet goes last (`0x6ddb96`).
#[test]
fn an_emote_stows_ahead_of_its_packet_inside_its_call() {
    let Some((mut rig, rx, _)) = login(1) else {
        return;
    };
    lua(&mut rig, r#"DoEmote("WAVE")"#);
    assert_eq!(sent(&rx), ["sheath 0", "emote"]);
    lua(&mut rig, r#"DoEmote("WAVE")"#);
    assert_eq!(sent(&rx), ["emote"], "stowed already");
}

/// Two sits before the server's echo both send, as the setter compares nothing (`0x6dcb40`).
#[test]
fn two_sits_before_the_echo_both_send() {
    let Some((mut rig, rx, _)) = login(1) else {
        return;
    };
    lua(&mut rig, r#"DoEmote("SIT") DoEmote("SIT")"#);
    assert_eq!(
        sent(&rx),
        ["sheath 0", "stand 1", "emote", "stand 1", "emote"]
    );
}

/// An emote and an attack in one script send both their states, each in its call.
#[test]
fn an_emote_then_an_attack_send_both_sheath_states() {
    let Some((mut rig, rx, _)) = login(1) else {
        return;
    };
    prey_ahead(&mut rig, 1.0);
    sent(&rx);
    lua(&mut rig, r#"DoEmote("WAVE") StartAttack()"#);
    assert_eq!(sent(&rx), ["sheath 0", "emote", "swing", "sheath 1"]);
}

/// `CancelBarberShop()` runs the close's listeners (`0x52ea11`) ahead of its stand-up
/// (`0x52ea5f`), both inside the call.
#[test]
fn a_barber_cancel_stands_up_inside_its_call_behind_its_event() {
    let Some((mut rig, rx, _)) = login(0) else {
        return;
    };
    rig.packets(vec![SessionEvent::EnableBarberShop], 1);
    sent(&rx);
    lua(
        &mut rig,
        &format!("{} CancelBarberShop()", roll_on("BARBER_SHOP_CLOSE")),
    );
    assert_eq!(sent(&rx), ["roll", "stand 0"]);
    rig.run(2);
    assert!(sent(&rx).is_empty(), "sent once");
}

/// A flight map with more than one node stands us up in its handler (`0x5937dc`), behind
/// `TAXIMAP_OPENED`'s listeners (`0x59378b`).
#[test]
fn a_flight_map_stands_us_up_in_its_handler() {
    use super::npc_characterization_tests::{npc_at, stormwind_nodes, NEAR, NPC};
    let Some((mut rig, rx, _)) = login(0) else {
        return;
    };
    rig.packets(vec![npc_at(NPC, 0x2000, NEAR)], 2);
    seat(&mut rig, &rx);
    lua(&mut rig, &roll_on("TAXIMAP_OPENED"));
    rig.packets(
        vec![
            stormwind_nodes(NPC),
            SessionEvent::StandStateUpdate { state: 1 },
        ],
        1,
    );
    // The server's sit behind it is a change of the client copy, which the stand went ahead of.
    assert_eq!(sent(&rx), ["roll", "stand 0"]);
    let player = rig.app.world().resource::<crate::player::Player>();
    assert_eq!(player.committed_stand_state(1), 1);
}

/// `SMSG_STANDSTATE_UPDATE` stows a drawn weapon in its handler (`0x73f0ba`) for any state but 0
/// and 2, whether or not the client copy changes.
#[test]
fn a_server_stand_state_stows_in_its_handler() {
    for (state, want) in [(1, vec!["sheath 0"]), (2, vec![]), (0, vec![])] {
        let Some((mut rig, rx, _)) = login(1) else {
            return;
        };
        rig.packets(vec![SessionEvent::StandStateUpdate { state }], 1);
        assert_eq!(sent(&rx), want, "state {state}");
    }
}

/// An attack round draws in its handler (`0x7568f6`) and a stand state behind it stows again, so
/// two packets of one drain send both states.
#[test]
fn a_rounds_draw_goes_ahead_of_the_next_packets_stow() {
    let Some((mut rig, rx, _)) = login(0) else {
        return;
    };
    let round = SessionEvent::AttackerState(benilla_protocol::messages::AttackerState {
        attacker: ME,
        victim: ME,
        hit_info: benilla_protocol::messages::hit_info::AFFECTS_VICTIM,
        damage: 1,
        overkill: 0,
        victim_state: 1,
        absorb: 0,
        resist: 0,
        blocked: 0,
        melee_spell_id: 0,
        school_mask: 1,
    });
    rig.packets(vec![round, SessionEvent::StandStateUpdate { state: 1 }], 1);
    assert_eq!(sent(&rx), ["sheath 1", "sheath 0"]);
}

/// A ranged-slot spell's `SMSG_SPELL_START` draws the ranged weapon in its handler (`0x7fa30f`),
/// ahead of the next packet's stow.
#[test]
fn a_ranged_start_draws_in_its_handler() {
    const AUTO_SHOT: u32 = 75;
    let Some((mut rig, rx, _)) = login(1) else {
        return;
    };
    let start = SessionEvent::SpellStart {
        caster: ME,
        cast_count: 0,
        spell_id: AUTO_SHOT,
        cast_flags: 0,
        cast_time_ms: 500,
        target: None,
        target_mask: 0,
        power: None,
        ammo_display_id: None,
        immunities: None,
    };
    rig.packets(vec![start, SessionEvent::StandStateUpdate { state: 1 }], 1);
    assert_eq!(sent(&rx), ["sheath 2", "sheath 0"]);
}
