//! The zone update's and the world map's events (#1392, batch 8): the first zone's map selection
//! inside the zone feedback, the explored bits' and the gossip point's map refresh in their own
//! packets' turns, and the zone event's place in the frame.

use benilla_protocol::field::{FIELD_PLAYER_EXPLORED_ZONES_1, FIELD_PLAYER_FIELD_COINAGE};
use benilla_protocol::SessionEvent;

use super::characterization_tests::{pin, self_values, Rig, OBJECT_TYPE_PLAYER};

const EVENTS: &[&str] = &[
    "WORLD_MAP_UPDATE",
    "ZONE_CHANGED_NEW_AREA",
    "PLAYER_MONEY",
    "TICK",
];

/// Put our player in `area` (the terrain lookup's answer, where the lookup writes it).
fn stand_in(rig: &mut Rig, area: u32) {
    rig.app
        .world_mut()
        .insert_resource(benilla_world::terrain_stream::CurrentArea(Some(area)));
}

/// The zone feedback selects the player's map while no zone is cached (`0x5204cd`, `0x5204f9`),
/// ahead of the texts and its zone event.
#[test]
fn the_first_zone_selects_the_players_map() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    stand_in(&mut rig, 12);
    rig.run(1);
    let seen = rig.take();
    // The selection's update, then the stock map's own selection inside the zone event.
    assert_eq!(
        pin(&seen, EVENTS, &["zone", "mapcont", "mapzone"]),
        vec![
            "WORLD_MAP_UPDATE | zone= mapcont=2 mapzone=10",
            "WORLD_MAP_UPDATE | zone=Elwynn Forest mapcont=2 mapzone=10",
            "ZONE_CHANGED_NEW_AREA | zone=Elwynn Forest mapcont=2 mapzone=10",
        ]
    );
    // A later zone selects nothing itself: the cached zone is set (`0x5204cd`).
    stand_in(&mut rig, 1519);
    rig.run(3);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, EVENTS, &["zone"]),
        vec![
            "WORLD_MAP_UPDATE | zone=Stormwind City",
            "ZONE_CHANGED_NEW_AREA | zone=Stormwind City",
        ]
    );
    // With the cached zone zeroed the next feedback selects again, the old texts still standing.
    *rig.app.world_mut().resource_mut::<crate::area::ZoneIds>() = Default::default();
    stand_in(&mut rig, 12);
    rig.run(3);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, EVENTS, &["zone"]),
        vec![
            "WORLD_MAP_UPDATE | zone=Stormwind City",
            "WORLD_MAP_UPDATE | zone=Elwynn Forest",
            "ZONE_CHANGED_NEW_AREA | zone=Elwynn Forest",
        ]
    );
}

/// The area's late write, for [`the_first_selection_reads_the_zone_its_feedback_wrote`].
#[derive(bevy::prelude::Resource, Default)]
struct LateArea(Option<u32>);

/// The first selection keys on the zone the feedback wrote in the same pass (`0x5204e4`, then
/// `0x5204f9` whose lookup reads it at `0x547850`): an area the world update resolves after the
/// layer update still selects its zone's map, not the bare continent.
#[test]
fn the_first_selection_reads_the_zone_its_feedback_wrote() {
    use bevy::prelude::*;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    // The area lands where the world update writes it: after the layer update's Lua, ahead of the
    // render's zone events in `PostUpdate`.
    rig.app.init_resource::<LateArea>().add_systems(
        Update,
        (|mut late: ResMut<LateArea>,
          mut area: ResMut<benilla_world::terrain_stream::CurrentArea>| {
            if let Some(id) = late.0.take() {
                area.0 = Some(id);
            }
        })
        .after(crate::ui_script::UiDrain),
    );
    rig.app
        .world_mut()
        .insert_resource(benilla_world::terrain_stream::CurrentArea(None));
    rig.run(2);
    rig.take();
    rig.app.world_mut().resource_mut::<LateArea>().0 = Some(12);
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, EVENTS, &["zone", "mapcont", "mapzone"]),
        vec![
            "WORLD_MAP_UPDATE | zone= mapcont=2 mapzone=10",
            "WORLD_MAP_UPDATE | zone=Elwynn Forest mapcont=2 mapzone=10",
            "ZONE_CHANGED_NEW_AREA | zone=Elwynn Forest mapcont=2 mapzone=10",
        ]
    );
}

/// The zone event's place in its frame, against an `OnUpdate`.
#[test]
fn a_zone_event_against_the_frames_on_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            r#"local f = CreateFrame("Frame")
               f:SetScript("OnUpdate", function() CHARZ_LOG[#CHARZ_LOG + 1] = "TICK\t\t" end)"#,
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    rig.run(1);
    rig.take();
    stand_in(&mut rig, 1519);
    rig.run(1);
    let seen = rig.take();
    // The stock map's own selection runs inside the zone event, ahead of the observer.
    assert_eq!(
        pin(&seen, EVENTS, &[]),
        vec!["TICK", "WORLD_MAP_UPDATE", "ZONE_CHANGED_NEW_AREA"]
    );
}

/// A moved explored word refreshes the map in its packet's turn, the words' watch (`0x5470d0` ->
/// `0x546310`), ahead of the next packet's event.
#[test]
fn an_explored_zone_refreshes_the_map() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    let seen = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_EXPLORED_ZONES_1 + 1, 0x10)]),
            self_values(&[(FIELD_PLAYER_FIELD_COINAGE, 77)]),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, EVENTS, &["money"]),
        vec!["WORLD_MAP_UPDATE | money=0", "PLAYER_MONEY | money=77"]
    );
}

/// A gossip point refreshes the map in its handler (`0x58a870` -> `0x58a8e0` -> `0x7f4870`, set at `0x7f490f` -> `0x546310`), ahead
/// of the next packet's event.
#[test]
fn a_gossip_point_refreshes_the_map() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    let poi = SessionEvent::GossipPoi(benilla_protocol::messages::GossipPoi {
        flags: 99,
        pos: [-8949.0, -132.0],
        icon: 6,
        data: 0,
        name: "Directions".into(),
    });
    let seen = rig.packets(
        vec![poi, self_values(&[(FIELD_PLAYER_FIELD_COINAGE, 77)])],
        2,
    );
    assert_eq!(
        pin(&seen, EVENTS, &["money"]),
        vec!["WORLD_MAP_UPDATE | money=0", "PLAYER_MONEY | money=77"]
    );
}
