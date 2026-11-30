//! Characterization of follow (#1284): `FollowUnit` arms and fires inside its call, and every stop
//! of an armed follow fires `AUTOFOLLOW_END` at its own step.

use benilla_protocol::field::{
    FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};

use super::characterization_tests::{pin, Rig, OBJECT_TYPE_PLAYER};

const NEAR: u64 = 0x21;
const FAR: u64 = 0x22;

/// A player in view at `position`.
fn player(guid: u64, position: [f32; 3]) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position,
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(&[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_LEVEL, 80),
            (FIELD_UNIT_FACTIONTEMPLATE, 1),
        ])
        .into_created(ObjectType::Player),
    }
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

/// `NEAR` 5 yards off and `FAR` 50, both named.
fn followable() -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_FACTIONTEMPLATE, 1)])?;
    rig.packets(
        vec![
            name_answer(NEAR, "Galas"),
            name_answer(FAR, "Erdrin"),
            player(NEAR, [-8945.0, -132.5, 83.5]),
            player(FAR, [-8900.0, -132.5, 83.5]),
        ],
        2,
    );
    rig.take();
    Some(rig)
}

/// Run `chunk` with the `World` lent, as a click's script call, and answer `LOG` after it: what a
/// listener saw inside the call.
fn call(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "LOG = {} \
             if not WATCH then \
               WATCH = CreateFrame('Frame') \
               for _, e in ipairs({ 'AUTOFOLLOW_BEGIN', 'AUTOFOLLOW_END', 'UI_ERROR_MESSAGE' }) do \
                 WATCH:RegisterEvent(e) end \
               WATCH:SetScript('OnEvent', function(_, e, a1) LOG[#LOG + 1] = e .. ':' .. tostring(a1) end) \
             end",
        )?;
        s.run(chunk)?;
        s.eval::<String>("return table.concat(LOG, ',')")
    })
    .expect("a VM")
    .expect("the chunk runs")
}

/// `FollowUnit` (`0x5224c0`) arms inside its call: `AUTOFOLLOW_BEGIN` with the name before the
/// call returns (`0x72b62a`); following the same player again ends the armed follow first
/// (`0x727439`), then begins it again.
#[test]
fn follow_unit_begins_inside_its_call_and_a_refollow_ends_first() {
    let Some(mut rig) = followable() else {
        return;
    };
    assert_eq!(
        call(&mut rig, "FollowUnit('Galas')"),
        "AUTOFOLLOW_BEGIN:Galas"
    );
    assert_eq!(
        call(&mut rig, "FollowUnit('Galas')"),
        "AUTOFOLLOW_END:nil,AUTOFOLLOW_BEGIN:Galas"
    );
}

/// The leash past 30 yards (`0x715cd0`) runs after the arm's cancel: an armed follow's
/// `AUTOFOLLOW_END`, then the line, and no `BEGIN`.
#[test]
fn a_followee_too_far_ends_the_armed_follow_then_shows_its_line() {
    let Some(mut rig) = followable() else {
        return;
    };
    call(&mut rig, "FollowUnit('Galas')");
    let log = call(&mut rig, "FollowUnit('Erdrin')");
    assert!(
        log.starts_with("AUTOFOLLOW_END:nil,UI_ERROR_MESSAGE:"),
        "{log}"
    );
    assert!(!log.contains("BEGIN"), "{log}");
    assert_eq!(
        call(&mut rig, "FollowUnit('Erdrin')")
            .matches("END")
            .count(),
        0,
        "nothing armed: the line alone"
    );
}

/// A followee gone from view ends the follow at the tick (`0x731832`): one `AUTOFOLLOW_END`, and
/// none again.
#[test]
fn a_followee_gone_ends_the_follow_at_the_tick() {
    let Some(mut rig) = followable() else {
        return;
    };
    call(&mut rig, "FollowUnit('Galas')");
    rig.run(1);
    rig.take();
    let seen = rig.packets(vec![SessionEvent::ObjectDestroyed(NEAR)], 3);
    assert_eq!(
        pin(&seen, &["AUTOFOLLOW_END", "AUTOFOLLOW_BEGIN"], &[]),
        ["AUTOFOLLOW_END"]
    );
}
