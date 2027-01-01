//! A created unit's `UNIT_PET` to its charmer and summoner (`0x7400f8`-`0x740127`).

use benilla_protocol::field::{
    FIELD_OBJECT_TYPE, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_HEALTH, FIELD_UNIT_SUMMON,
    FIELD_UNIT_SUMMONEDBY,
};
use benilla_protocol::messages::{GroupMemberEntry, ObjectType, PetSpells};
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use benilla_ui::script::UiScript;
use bevy::prelude::*;

use crate::net::handlers::dispatch;
use benilla_session::net::SelfGuid;

const ME: u64 = 0x7;
const MEMBER: u64 = 0x8;
const PET: u64 = 0xF140_0000_0000_0001;

fn guid_pair(field: u16, guid: u64) -> [(u16, u32); 2] {
    [(field, guid as u32), (field + 1, (guid >> 32) as u32)]
}

fn create(guid: u64, kind: EntityKind, extra: &[(u16, u32)]) -> SessionEvent {
    let (mask, object) = match kind {
        EntityKind::Player => (0x19, ObjectType::Player),
        _ => (0x9, ObjectType::Unit),
    };
    let mut pairs = vec![(FIELD_OBJECT_TYPE, mask), (FIELD_UNIT_HEALTH, 100)];
    pairs.extend_from_slice(extra);
    SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: None,
        position: [0.0; 3],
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
        fields: ObjectFields::from_pairs(&pairs).into_created(object),
    }
}

/// The pet, naming `owners` as `(field, guid)`.
fn pet(owners: &[(u16, u64)]) -> SessionEvent {
    let pairs: Vec<_> = owners.iter().flat_map(|&(f, g)| guid_pair(f, g)).collect();
    create(PET, EntityKind::Unit, &pairs)
}

/// The client holding our own player, whose summon is the pet, and a frame logging each
/// `UNIT_PET` with what `"pet"` answers in its handler.
fn client() -> App {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let script = UiScript::new().unwrap();
    script
        .run(
            r#"
            SEEN = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("UNIT_PET")
            f:RegisterEvent("PLAYER_TOTEM_UPDATE")
            f:SetScript("OnEvent", function(_, e, unit)
                SEEN[#SEEN + 1] = e .. " " .. tostring(unit) .. " " .. tostring(UnitExists("pet"))
            end)
        "#,
        )
        .unwrap();
    app.insert_non_send_resource(script);
    app.world_mut().resource_mut::<SelfGuid>().0 = Some(ME);
    let me = create(ME, EntityKind::Player, &guid_pair(FIELD_UNIT_SUMMON, PET));
    seen(&mut app, vec![me]);
    app
}

/// What the frame logged over `events`.
fn seen(app: &mut App, events: Vec<SessionEvent>) -> Vec<String> {
    dispatch(app.world_mut(), events);
    app.world()
        .non_send_resource::<UiScript>()
        .eval("local t = SEEN; SEEN = {}; return t")
        .unwrap()
}

#[test]
fn a_pet_arriving_after_its_bar_message_signals_its_summoner() {
    let mut app = client();
    let bar = SessionEvent::PetSpells(Box::new(PetSpells {
        pet_guid: PET,
        ..Default::default()
    }));
    assert_eq!(seen(&mut app, vec![bar]), ["UNIT_PET player nil"]);
    assert_eq!(
        seen(&mut app, vec![pet(&[(FIELD_UNIT_SUMMONEDBY, ME)])]),
        ["UNIT_PET player 1"]
    );
    // A create of an object already held runs no post-init.
    assert!(seen(&mut app, vec![pet(&[(FIELD_UNIT_SUMMONEDBY, ME)])]).is_empty());
    // Nor does the revive of a parked one (`0x4d64a4`).
    let gone = SessionEvent::ObjectsRemoved(vec![PET]);
    seen(&mut app, vec![gone]);
    assert!(app
        .world()
        .resource::<crate::net::parked::ParkedObjects>()
        .contains(PET));
    assert!(seen(&mut app, vec![pet(&[(FIELD_UNIT_SUMMONEDBY, ME)])]).is_empty());
}

#[test]
fn a_created_unit_with_neither_owner_signals_nothing() {
    let mut app = client();
    assert!(seen(&mut app, vec![pet(&[])]).is_empty());
}

/// The charmer and the summoner are each signalled (`0x74010b`, `0x740127`), though one guid
/// names both.
#[test]
fn a_charmed_and_summoned_unit_signals_both() {
    let mut app = client();
    let both = pet(&[(FIELD_UNIT_CHARMEDBY, ME), (FIELD_UNIT_SUMMONEDBY, ME)]);
    assert_eq!(
        seen(&mut app, vec![both]),
        ["UNIT_PET player 1", "UNIT_PET player 1"]
    );
}

#[test]
fn a_party_members_pet_signals_the_members_token() {
    let mut app = client();
    app.world_mut()
        .resource_mut::<crate::windows::party::GroupState>()
        .apply_list(
            0,
            0,
            vec![GroupMemberEntry {
                name: "Mate".into(),
                guid: MEMBER,
                status: 1,
                flags: 0,
                roles: 0,
            }],
            ME,
            None,
            Some(ME),
        );
    let heard = seen(&mut app, vec![pet(&[(FIELD_UNIT_SUMMONEDBY, MEMBER)])]);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].starts_with("UNIT_PET party1 "), "{heard:?}");
}

/// The signal is ahead of the totem step (`0x740127` before `0x740140`).
#[test]
fn a_totems_signal_is_ahead_of_its_slot() {
    let mut app = client();
    app.world_mut()
        .resource_mut::<crate::windows::totem::Totems>()
        .set_slot_for_test(0, PET);
    let heard = seen(&mut app, vec![pet(&[(FIELD_UNIT_SUMMONEDBY, ME)])]);
    assert_eq!(heard, ["UNIT_PET player 1", "PLAYER_TOTEM_UPDATE 1 1"]);
}
