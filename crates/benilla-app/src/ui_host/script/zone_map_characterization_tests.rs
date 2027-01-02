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

/// Put our player in `area`: seed the resident terrain tile under the player's feet, where the
/// zone update's live area query reads it, and the resource its other readers keep.
fn stand_in(rig: &mut Rig, area: u32) {
    let world = rig.app.world_mut();
    let wow = benilla_assets::coords::bevy_to_wow(world.resource::<crate::player::Player>().pos);
    let mut streamer = world
        .remove_resource::<benilla_world::terrain_stream::TerrainStreamer>()
        .expect("streamer");
    let mut tiles = world
        .remove_resource::<bevy::prelude::Assets<benilla_assets::AdtTile>>()
        .expect("tiles");
    benilla_world::terrain_stream::seed_test_area(&mut streamer, &mut tiles, wow, area);
    world.insert_resource(streamer);
    world.insert_resource(tiles);
    world.insert_resource(benilla_world::terrain_stream::CurrentArea(Some(area)));
    // Tests that move the player settle the new area on the next frame's client idle call.
    world
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    settle_world(rig);
}

/// Stand the body in a settled world: through entry, a teleport and a world swap the zone step
/// holds the last zone state (`ViewFocus::body_settled`).
fn settle_world(rig: &mut Rig) {
    set_world_settled(rig, true);
}

/// Put the body back in an arriving world, as world entry leaves it before the scene is up.
fn unsettle_world(rig: &mut Rig) {
    set_world_settled(rig, false);
}

fn set_world_settled(rig: &mut Rig, settled: bool) {
    let world = rig.app.world_mut();
    {
        let mut player = world.resource_mut::<crate::player::Player>();
        player.settling = !settled;
        player.world_stale = !settled;
    }
    let wow = benilla_assets::coords::bevy_to_wow(world.resource::<crate::player::Player>().pos);
    world.insert_resource(benilla_world::terrain_stream::ViewFocus::body(wow, settled));
}

/// Bring the client idle's ten-call zone-update counter to its last call before the next one runs
/// the update (`0x6d7bb5`-`0x6d7bb8`).
fn due_next_zone_update(rig: &mut Rig) {
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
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
    due_next_zone_update(&mut rig);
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
    due_next_zone_update(&mut rig);
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, EVENTS, &["zone"]),
        vec![
            "WORLD_MAP_UPDATE | zone=Stormwind City",
            "ZONE_CHANGED_NEW_AREA | zone=Stormwind City",
        ]
    );
    // With the cached zone zeroed the next feedback selects again, the old texts still standing.
    *rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneIds>() = Default::default();
    stand_in(&mut rig, 12);
    due_next_zone_update(&mut rig);
    rig.run(1);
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

/// The zone update reads the live area at the player's feet at its step (`0x78f020` at
/// `0x6d7c1a` -> `0x77fa00`): the stale `CurrentArea` resource is ignored, and the first
/// selection keys on the zone the feedback wrote in the same pass (`0x5204e4`, then `0x5204f9`
/// whose lookup reads it at `0x547850`).
#[test]
fn the_zone_update_reads_the_live_area_and_selects_its_map() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    stand_in(&mut rig, 12);
    *rig.app
        .world_mut()
        .resource_mut::<benilla_world::terrain_stream::CurrentArea>() =
        benilla_world::terrain_stream::CurrentArea(Some(1519));
    due_next_zone_update(&mut rig);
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

/// A world entry holds the zone step until the body's world settles: while the covering WMO
/// placement is still pending the live area query (`0x78f020` at `0x6d7c1a` -> `0x77fa00`)
/// answers from terrain alone, so the step would commit a terrain-only `ZONE_CHANGED_NEW_AREA`
/// with an empty subzone and a delayed `ZONE_CHANGED_INDOORS` would correct it. Held until the
/// placement lands and the body settles, the first step announces the WMO naming once.
#[test]
fn the_zone_step_holds_until_the_body_world_settles() {
    let events = &[
        "ZONE_CHANGED",
        "ZONE_CHANGED_NEW_AREA",
        "ZONE_CHANGED_INDOORS",
    ];
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    // The entry frame: terrain is resident, the inn's placement has not spawned yet.
    unsettle_world(&mut rig);
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &["zone"]),
        Vec::<String>::new(),
        "no terrain-only zone event while the covering placement is pending"
    );
    // The placement lands and the body's world settles; the first step reads the WMO naming.
    spawn_inn_at(&mut rig, benilla_assets::coords::wow_to_bevy(here));
    settle_world(&mut rig);
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &["zone"]),
        vec!["ZONE_CHANGED_NEW_AREA | zone=Lion's Pride Inn"],
        "one event with the WMO naming at the first settled step"
    );
    rig.run(10);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        Vec::<String>::new(),
        "no delayed indoor correction on a later step"
    );
}

/// The zone event's place in its frame, against an `OnUpdate`: the update runs in the client
/// idle (`0x403340` at `0x403352`), ahead of the paint's layer update (`0x47f163` -> `0x495320`),
/// so the event fires before the frame's `OnUpdate`.
#[test]
fn a_zone_event_against_the_frames_on_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    due_next_zone_update(&mut rig);
    rig.run(1);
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
    due_next_zone_update(&mut rig);
    rig.run(1);
    let seen = rig.take();
    // The stock map's own selection runs inside the zone event, ahead of the observer.
    assert_eq!(
        pin(&seen, EVENTS, &[]),
        vec!["WORLD_MAP_UPDATE", "ZONE_CHANGED_NEW_AREA", "TICK"]
    );
}

/// The Goldshire inn's building (WMO 53, name set 2) floored under the player: its whole-WMO
/// `WMOAreaTable` row is "Lion's Pride Inn".
fn spawn_inn_under_us(rig: &mut Rig) {
    let pos = rig.app.world().resource::<crate::player::Player>().pos;
    spawn_inn_at(rig, pos);
}

/// The Goldshire inn's building floored at `pos` (Bevy space).
fn spawn_inn_at(rig: &mut Rig, pos: bevy::prelude::Vec3) {
    spawn_building(rig, pos, 53, 2, 0);
}

/// All three zone events fire ahead of the frame's `OnUpdate`: the zone update runs from the
/// client idle (`0x403340` at `0x403352`), ahead of the paint's layer update (`0x47f163` ->
/// `0x495320`).
#[test]
fn the_zone_events_fire_ahead_of_the_frames_on_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &[
        "TICK",
        "WORLD_MAP_UPDATE",
        "ZONE_CHANGED_NEW_AREA",
        "ZONE_CHANGED",
        "ZONE_CHANGED_INDOORS",
    ];
    stand_in(&mut rig, 12);
    due_next_zone_update(&mut rig);
    rig.run(1);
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

    // A zone hop: ZONE_CHANGED_NEW_AREA.
    stand_in(&mut rig, 1519);
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        vec!["WORLD_MAP_UPDATE", "ZONE_CHANGED_NEW_AREA", "TICK"]
    );
    // Back to Elwynn, then a subzone in it: ZONE_CHANGED.
    stand_in(&mut rig, 12);
    due_next_zone_update(&mut rig);
    rig.run(1);
    rig.take();
    stand_in(&mut rig, 9);
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(pin(&rig.take(), events, &[]), vec!["ZONE_CHANGED", "TICK"]);
    // Entering the Goldshire inn's WMO row indoors: the zone update resolves the interior claim at
    // the player's position at its step (`0x78f020` at `0x78f03f`, `0x77f090` at `0x78f1c6`), so
    // the first frame that stands us under it fires one ZONE_CHANGED_INDOORS, ahead of `OnUpdate`.
    spawn_inn_under_us(&mut rig);
    stand_in(&mut rig, 12);
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        vec!["ZONE_CHANGED_INDOORS", "TICK"]
    );
}

/// Where the movement idle leaves the player, for the zone-update tests.
#[derive(bevy::prelude::Resource, Default)]
struct MoveInIdle(Option<bevy::prelude::Vec3>);

/// A movement-idle stand-in that moves our active mover to `MoveInIdle`'s pose, as the
/// controller's body write leaves the driven body on the frame it moves.
fn move_in_idle_plugin(rig: &mut Rig) {
    use crate::game_loop::{IdleHandler, IdleWork};
    use bevy::prelude::*;
    rig.app.init_resource::<MoveInIdle>().add_systems(
        IdleWork(IdleHandler::Movement),
        |mut to: ResMut<MoveInIdle>,
         mut player: ResMut<crate::player::Player>,
         mut bodies: Query<&mut Transform, With<benilla_session::net::ActiveMover>>| {
            if let Some(pos) = to.0.take() {
                player.pos = pos;
                for mut t in &mut bodies {
                    t.translation = pos;
                }
            }
        },
    );
}

/// An `OnUpdate` that stamps every frame as `TICK`.
fn stamp_on_update(rig: &mut Rig) {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            r#"local f = CreateFrame("Frame")
               f:SetScript("OnUpdate", function() CHARZ_LOG[#CHARZ_LOG + 1] = "TICK\t\t" .. CHARZ_ANSWERS() end)"#,
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
}

/// The movement idle carries the player into the Goldshire inn's WMO row on the tenth client idle
/// call: the zone update resolves the leaf, the interior rows and the inside verdict at that one
/// position (`0x78f03f`, `0x78f0ec`, `0x78f1c6`), so the frame fires one `ZONE_CHANGED_INDOORS`
/// with the indoor naming, never an outdoor `ZONE_CHANGED` first and a delayed
/// `ZONE_CHANGED_INDOORS` ten calls later.
#[test]
fn a_move_into_the_inn_on_the_zone_updates_call_fires_one_indoor_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    move_in_idle_plugin(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 9);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    rig.take();
    stamp_on_update(&mut rig);
    rig.run(1);
    rig.take();
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .zone,
        12
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        9
    );
    // Stormwind's chunk 200 yards north, with the inn's building spawned there.
    let there = [here[0] + 200.0, here[1], here[2]];
    ground_at(&mut rig, there, 12);
    let there_bevy = benilla_assets::coords::wow_to_bevy(there);
    spawn_inn_at(&mut rig, there_bevy);
    rig.app.world_mut().resource_mut::<MoveInIdle>().0 = Some(there_bevy);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "ZONE_CHANGED",
                "ZONE_CHANGED_INDOORS",
                "ZONE_CHANGED_NEW_AREA",
                "TICK"
            ],
            &["zone"]
        ),
        vec![
            "ZONE_CHANGED_INDOORS | zone=Lion's Pride Inn",
            "TICK | zone=Lion's Pride Inn",
        ],
        "one indoor event with the indoor naming, ahead of OnUpdate"
    );
    rig.run(10);
    assert!(
        pin(
            &rig.take(),
            &[
                "ZONE_CHANGED",
                "ZONE_CHANGED_INDOORS",
                "ZONE_CHANGED_NEW_AREA"
            ],
            &[]
        )
        .is_empty(),
        "no delayed second event on a later zone update"
    );
}

/// The zone update runs on 12340's ten-call client idle cadence (`0x6d7bb0`-`0x6d7bb8`): the
/// counter runs from 0 to 9 without resolving and resolves on the tenth call, subtracting ten
/// (`0x6d7bcd`) so the very next call counts up again and the next change waits ten calls.
#[test]
fn the_zone_update_runs_on_every_tenth_client_idle_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &["ZONE_CHANGED_NEW_AREA"];
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    rig.take();
    // The tenth call resolved 12 and subtracted ten, leaving the counter at 0.
    ground_at(&mut rig, here, 1519);
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        Vec::<String>::new(),
        "the call after the tenth resolves nothing: the counter subtracted ten"
    );
    rig.run(8);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        Vec::<String>::new(),
        "eight more calls resolve nothing"
    );
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        ["ZONE_CHANGED_NEW_AREA"],
        "the tenth call announces the change"
    );
    ground_at(&mut rig, here, 12);
    rig.run(9);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        Vec::<String>::new(),
        "nine calls resolve nothing"
    );
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        ["ZONE_CHANGED_NEW_AREA"],
        "and the next change waits for the next tenth call"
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

/// An `OnUpdate` that logs the probe verbs' answers each frame as `TICK`.
fn tick_reader(rig: &mut Rig) {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            r#"local f = CreateFrame("Frame")
               f:SetScript("OnUpdate", function()
                   CHARZ_LOG[#CHARZ_LOG + 1] = "TICK\t\t" .. CHARZ_ANSWERS()
               end)"#,
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
}

/// A same-map teleport of ours to `position`.
fn teleport(position: [f32; 3]) -> SessionEvent {
    SessionEvent::Teleport {
        guid: super::characterization_tests::ME,
        counter: 1,
        position,
        orientation: 0.0,
        transport: None,
    }
}

/// Goldshire, in Elwynn Forest away from the login's Northshire spot.
const GOLDSHIRE: [f32; 3] = [-9464.0, 62.0, 56.0];

/// A party list with `member` in our subgroup.
fn party_with(member: u64) -> SessionEvent {
    SessionEvent::GroupList {
        group_type: 0,
        own_flags: 0,
        own_assignments: 0,
        own_roles: 0,
        members: vec![benilla_protocol::messages::GroupMemberEntry {
            name: "Mate".into(),
            guid: member,
            status: 1,
            flags: 0,
            roles: 0,
        }],
        leader: super::characterization_tests::ME,
        loot: Some(benilla_protocol::messages::GroupLootInfo {
            method: 3,
            master: 0,
            threshold: 2,
        }),
        difficulties: None,
        lfg_restricted: false,
        lfg_status: 0,
        lfg_slot: 0,
        battleground: false,
        group_guid: 0,
        counter: 0,
    }
}

/// A raid list with `members` in subgroup `subgroup` (wire 0-based), wire order.
fn raid_with_members(subgroup: u8, members: &[u64]) -> SessionEvent {
    SessionEvent::GroupList {
        group_type: 1,
        own_flags: 0,
        own_assignments: 0,
        own_roles: 0,
        members: members
            .iter()
            .map(|&guid| benilla_protocol::messages::GroupMemberEntry {
                name: "Raider".into(),
                guid,
                status: 1,
                flags: subgroup,
                roles: 0,
            })
            .collect(),
        leader: super::characterization_tests::ME,
        loot: Some(benilla_protocol::messages::GroupLootInfo {
            method: 3,
            master: 0,
            threshold: 2,
        }),
        difficulties: None,
        lfg_restricted: false,
        lfg_status: 0,
        lfg_slot: 0,
        battleground: false,
        group_guid: 0,
        counter: 0,
    }
}

/// A raid list with `member` in our subgroup, wire order.
fn raid_with(member: u64) -> SessionEvent {
    raid_with_members(0, &[member])
}

/// The remote stats of member `guid`: its zone and world x/y.
fn member_stats(guid: u64, x: i16, y: i16, zone: u16) -> SessionEvent {
    SessionEvent::PartyMemberStats {
        guid,
        full: true,
        info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
            status: Some(1),
            zone: Some(zone),
            position: Some((x, y)),
            ..Default::default()
        }),
    }
}

/// Elwynn's eight words all set, the bits the map's gates read.
fn all_explored() -> SessionEvent {
    let words: Vec<(u16, u32)> = (0..8)
        .map(|i| (FIELD_PLAYER_EXPLORED_ZONES_1 + i, u32::MAX))
        .collect();
    self_values(&words)
}

/// The map's verbs' answers on every `OnUpdate`, the map hidden and then shown: the positions,
/// the corpse and release points, the party's and the raid's, the overlays and the landmarks.
#[test]
fn the_map_positions_against_the_frames_on_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    tick_reader(&mut rig);
    rig.run(2);
    rig.take();
    let pos = |seen: &[super::characterization_tests::Seen]| {
        pin(seen, &["TICK"], &["mappos", "corpsepos", "releasepos"])
    };
    let group = |seen: &[super::characterization_tests::Seen]| {
        pin(seen, &["TICK"], &["mappos", "mapparty", "mapraid"])
    };
    let rows = |seen: &[super::characterization_tests::Seen]| {
        pin(
            seen,
            &["TICK"],
            &["mapovl", "mapovlinfo", "mapland", "maplandinfo"],
        )
    };
    let hidden_release = rig.packets(
        vec![
            teleport(GOLDSHIRE),
            SessionEvent::DeathReleaseLoc {
                map: 0,
                position: [-9300.0, 100.0, 58.0],
            },
        ],
        2,
    );
    assert_eq!(
        pos(&hidden_release),
        [
            "TICK | mappos=0.4245,0.6586 corpsepos=0.0000,0.0000 releasepos=0.4136,0.5878",
            "TICK | mappos=0.4245,0.6586 corpsepos=0.0000,0.0000 releasepos=0.4136,0.5878",
        ],
        "hidden: release"
    );
    let hidden_corpse = rig.packets(
        vec![
            self_values(&[(benilla_protocol::field::FIELD_PLAYER_FLAGS, 0x10)]),
            SessionEvent::CorpseQuery {
                found: true,
                display_map: 0,
                position: [-9400.0, 0.0, 57.0],
                corpse_map: 0,
                transport: 0,
            },
        ],
        2,
    );
    assert_eq!(
        pos(&hidden_corpse),
        [
            "TICK | mappos=0.4245,0.6586 corpsepos=0.4424,0.6310 releasepos=0.4136,0.5878",
            "TICK | mappos=0.4245,0.6586 corpsepos=0.4424,0.6310 releasepos=0.4136,0.5878",
        ],
        "hidden: corpse"
    );
    let hidden_party = rig.packets(vec![party_with(0x20), member_stats(0x20, -9464, 62, 12)], 2);
    assert_eq!(
        group(&hidden_party),
        [
            "TICK | mappos=0.4245,0.6586 mapparty=0.4245,0.6586 mapraid=0.0000,0.0000",
            "TICK | mappos=0.4245,0.6586 mapparty=0.4245,0.6586 mapraid=0.0000,0.0000",
        ],
        "hidden: party"
    );
    // Two raiders outside our subgroup: `raid2` is the second of them, neither ourselves nor a
    // party slot, so the raid gate (`0x5458f2`) is what keeps its position.
    let hidden_raid = rig.packets(
        vec![
            raid_with_members(1, &[0x30, 0x31]),
            member_stats(0x31, -8949, -132, 12),
        ],
        2,
    );
    assert_eq!(
        group(&hidden_raid),
        [
            "TICK | mappos=0.4245,0.6586 mapparty=0.0000,0.0000 mapraid=0.4804,0.4361",
            "TICK | mappos=0.4245,0.6586 mapparty=0.0000,0.0000 mapraid=0.4804,0.4361",
        ],
        "hidden: raid"
    );
    let hidden_rows = rig.packets(
        vec![
            all_explored(),
            SessionEvent::GossipPoi(benilla_protocol::messages::GossipPoi {
                flags: 99,
                pos: [-8949.0, -132.0],
                icon: 6,
                data: 0,
                name: "Directions".into(),
            }),
        ],
        2,
    );
    let explorer_rows = r"TICK | mapovl=7 mapovlinfo=Interface\WorldMap\Elwynn\FARGODEEPMINE|256|240|238|428|0|0 || Interface\WorldMap\Elwynn\NORTHSHIREVALLEY|256|256|381|147|0|0 || Interface\WorldMap\Elwynn\TOWEROFAZORA|255|250|551|292|0|0 || Interface\WorldMap\Elwynn\BRACKWELLPUMPKINPATCH|256|249|577|419|0|0 || Interface\WorldMap\Elwynn\EASTVALELOGGINGCAMP|256|210|704|330|0|0 || Interface\WorldMap\Elwynn\CRYSTALLAKE|225|220|422|332|0|0 || Interface\WorldMap\Elwynn\STONECAIRNLAKE|310|256|587|190|0|0 mapland=8 maplandinfo=Echo Ridge Mine|nil|0|0.4768,0.3184|nil|true || Jasperlode Mine|nil|0|0.6169,0.5379|nil|true || Maclure Vineyards|nil|0|0.4225,0.8679|nil|true || Northshire Abbey|nil|0|0.4940,0.4133|nil|true || Northshire Vineyards|nil|0|0.5386,0.4872|nil|true || Stonefield Farm|nil|0|0.3334,0.8475|nil|true || Stormwind City|nil|0|0.3375,0.5246|nil|true || Directions|nil|6|0.4804,0.4361|nil|false";
    assert_eq!(
        rows(&hidden_rows),
        [explorer_rows, explorer_rows],
        "hidden: rows"
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ToggleFrame(WorldMapFrame)"))
        .expect("a VM")
        .expect("the map opens");
    rig.run(2);
    rig.take();
    let shown_release = rig.packets(
        vec![
            self_values(&[(benilla_protocol::field::FIELD_PLAYER_FLAGS, 0)]),
            teleport([-8949.95, -132.493, 83.5312]),
            SessionEvent::DeathReleaseLoc {
                map: 0,
                position: [-8940.0, 90.0, 59.0],
            },
        ],
        2,
    );
    assert_eq!(
        pos(&shown_release),
        [
            "TICK | mappos=0.4806,0.4365 corpsepos=0.0000,0.0000 releasepos=0.4164,0.4322",
            "TICK | mappos=0.4806,0.4365 corpsepos=0.0000,0.0000 releasepos=0.4164,0.4322",
        ],
        "shown: release"
    );
    let shown_corpse = rig.packets(
        vec![SessionEvent::CorpseQuery {
            found: true,
            display_map: 0,
            position: [-8930.0, -100.0, 60.0],
            corpse_map: 0,
            transport: 0,
        }],
        2,
    );
    assert_eq!(
        pos(&shown_corpse),
        [
            "TICK | mappos=0.4806,0.4365 corpsepos=0.0000,0.0000 releasepos=0.4164,0.4322",
            "TICK | mappos=0.4806,0.4365 corpsepos=0.0000,0.0000 releasepos=0.4164,0.4322",
        ],
        "shown: corpse"
    );
    let shown_party = rig.packets(
        vec![party_with(0x20), member_stats(0x20, -8949, -132, 12)],
        2,
    );
    assert_eq!(
        group(&shown_party),
        [
            "TICK | mappos=0.4806,0.4365 mapparty=0.4804,0.4361 mapraid=0.0000,0.0000",
            "TICK | mappos=0.4806,0.4365 mapparty=0.4804,0.4361 mapraid=0.0000,0.0000",
        ],
        "shown: party"
    );
    let shown_raid = rig.packets(
        vec![
            raid_with_members(1, &[0x30, 0x31]),
            member_stats(0x31, -9464, 62, 12),
        ],
        2,
    );
    assert_eq!(
        group(&shown_raid),
        [
            "TICK | mappos=0.4806,0.4365 mapparty=0.0000,0.0000 mapraid=0.4245,0.6586",
            "TICK | mappos=0.4806,0.4365 mapparty=0.0000,0.0000 mapraid=0.4245,0.6586",
        ],
        "shown: raid"
    );
    let shown_rows = rig.packets(vec![self_values(&[(FIELD_PLAYER_EXPLORED_ZONES_1, 0)])], 2);
    assert_eq!(
        rows(&shown_rows),
        [explorer_rows, explorer_rows],
        "shown: rows"
    );
}

/// `GetPlayerMapPosition("player")` called right after our position is written, in the same
/// turn, and the overlays and landmarks the map's verbs count there.
#[test]
fn a_position_written_in_the_turn_reads_at_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    let before = rig.live_now().line(&["mappos", "mapovl", "mapland"]);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .pos = benilla_assets::coords::wow_to_bevy(GOLDSHIRE);
    let after = rig.live_now().line(&["mappos", "mapovl", "mapland"]);
    assert_eq!(
        [before, after],
        [
            "NOW | mappos=0.4806,0.4365 mapovl=0 mapland=0",
            "NOW | mappos=0.4245,0.6586 mapovl=0 mapland=0"
        ]
    );
    let before_rows = rig.live_now().line(&["mapovlinfo", "maplandinfo"]);
    rig.packets(vec![all_explored()], 1);
    let after_rows = rig.live_now().line(&["mapovlinfo", "maplandinfo"]);
    let explored_rows = r"NOW | mapovlinfo=Interface\WorldMap\Elwynn\FARGODEEPMINE|256|240|238|428|0|0 || Interface\WorldMap\Elwynn\NORTHSHIREVALLEY|256|256|381|147|0|0 || Interface\WorldMap\Elwynn\TOWEROFAZORA|255|250|551|292|0|0 || Interface\WorldMap\Elwynn\BRACKWELLPUMPKINPATCH|256|249|577|419|0|0 || Interface\WorldMap\Elwynn\EASTVALELOGGINGCAMP|256|210|704|330|0|0 || Interface\WorldMap\Elwynn\CRYSTALLAKE|225|220|422|332|0|0 || Interface\WorldMap\Elwynn\STONECAIRNLAKE|310|256|587|190|0|0 maplandinfo=Echo Ridge Mine|nil|0|0.4768,0.3184|nil|true || Jasperlode Mine|nil|0|0.6169,0.5379|nil|true || Maclure Vineyards|nil|0|0.4225,0.8679|nil|true || Northshire Abbey|nil|0|0.4940,0.4133|nil|true || Northshire Vineyards|nil|0|0.5386,0.4872|nil|true || Stonefield Farm|nil|0|0.3334,0.8475|nil|true || Stormwind City|nil|0|0.3375,0.5246|nil|true";
    assert_eq!(
        [before_rows, after_rows],
        [
            "NOW | mapovlinfo= maplandinfo=".to_string(),
            explored_rows.to_string()
        ]
    );
}

/// A reload with Elwynn's words explored and a gossip point standing: what the fresh VM's map
/// answers at its world entry and in the frames after.
#[test]
fn a_reload_reads_the_map_at_its_world_entry() {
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
    let words: Vec<(u16, u32)> = (0..8)
        .map(|i| (FIELD_PLAYER_EXPLORED_ZONES_1 + i, u32::MAX))
        .collect();
    rig.packets(vec![self_values(&words), poi], 2);
    tick_reader(&mut rig);
    rig.run(1);
    let standing = pin(
        &rig.take(),
        &["TICK"],
        &["mapcont", "mapzone", "mappos", "mapovl", "mapland"],
    );
    let standing_info = rig.live_now().line(&["mapovlinfo", "maplandinfo"]);
    rig.reload();
    let first = pin(
        &rig.take(),
        &["PLAYER_ENTERING_WORLD", "WORLD_MAP_UPDATE"],
        &["mapcont", "mapzone", "mappos", "mapovl", "mapland"],
    );
    let first_info = rig.live_now().line(&["mapovlinfo", "maplandinfo"]);
    assert_eq!(
        [standing, first],
        [
            vec!["TICK | mapcont=2 mapzone=10 mappos=0.4806,0.4365 mapovl=7 mapland=8".to_string()],
            vec![
                "WORLD_MAP_UPDATE | mapcont=2 mapzone=10 mappos=0.4806,0.4365 mapovl=7 mapland=8".to_string(),
                "PLAYER_ENTERING_WORLD | mapcont=2 mapzone=10 mappos=0.4806,0.4365 mapovl=7 mapland=8".to_string(),
                "WORLD_MAP_UPDATE | mapcont=2 mapzone=10 mappos=0.4806,0.4365 mapovl=7 mapland=7".to_string(),
            ]
        ]
    );
    let overlays = r"Interface\WorldMap\Elwynn\FARGODEEPMINE|256|240|238|428|0|0 || Interface\WorldMap\Elwynn\NORTHSHIREVALLEY|256|256|381|147|0|0 || Interface\WorldMap\Elwynn\TOWEROFAZORA|255|250|551|292|0|0 || Interface\WorldMap\Elwynn\BRACKWELLPUMPKINPATCH|256|249|577|419|0|0 || Interface\WorldMap\Elwynn\EASTVALELOGGINGCAMP|256|210|704|330|0|0 || Interface\WorldMap\Elwynn\CRYSTALLAKE|225|220|422|332|0|0 || Interface\WorldMap\Elwynn\STONECAIRNLAKE|310|256|587|190|0|0";
    let landmarks = r"Echo Ridge Mine|nil|0|0.4768,0.3184|nil|true || Jasperlode Mine|nil|0|0.6169,0.5379|nil|true || Maclure Vineyards|nil|0|0.4225,0.8679|nil|true || Northshire Abbey|nil|0|0.4940,0.4133|nil|true || Northshire Vineyards|nil|0|0.5386,0.4872|nil|true || Stonefield Farm|nil|0|0.3334,0.8475|nil|true || Stormwind City|nil|0|0.3375,0.5246|nil|true";
    assert_eq!(
        [standing_info, first_info],
        [
            format!("NOW | mapovlinfo={overlays} maplandinfo={landmarks} || Directions|nil|6|0.4804,0.4361|nil|false"),
            format!("NOW | mapovlinfo={overlays} maplandinfo={landmarks}"),
        ]
    );
}

/// A `/reload` keeps the zone ids and the zone-text cache (`0x52928a` is inside the game shutdown
/// `0x529160`, never the reload): it fires no `ZONE_CHANGED_NEW_AREA`, and the zone update does
/// not re-select the world map (`0x5204cd`, `0x5204f9`).
#[test]
fn a_reload_keeps_zone_state_and_fires_no_reselection() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(1);
    rig.take();
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .zone,
        12,
        "Elwynn resolved"
    );
    rig.reload();
    let reload = rig.take();
    assert!(
        pin(&reload, &["ZONE_CHANGED_NEW_AREA"], &[]).is_empty(),
        "the reload fires no ZONE_CHANGED_NEW_AREA"
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .zone,
        12,
        "the reload keeps the zone id"
    );
    // Make the next client idle call run the zone update: a zeroed cache would select the map
    // and announce a new area here.
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        pin(
            &rig.take(),
            &["WORLD_MAP_UPDATE", "ZONE_CHANGED_NEW_AREA"],
            &[]
        ),
        Vec::<String>::new(),
        "the reloaded client selects no map and announces no new area"
    );
    rig.run(10);
    assert_eq!(
        pin(
            &rig.take(),
            &["WORLD_MAP_UPDATE", "ZONE_CHANGED_NEW_AREA"],
            &[]
        ),
        Vec::<String>::new(),
        "later client idle calls stay quiet too"
    );
}

/// The four zone-text getters' answers, joined by `|`: zone, real zone, subzone, minimap zone.
fn zone_text_answers(rig: &mut Rig) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>(
            "return table.concat({GetZoneText(), GetRealZoneText(), GetSubZoneText(), GetMinimapZoneText()}, '|')",
        )
    })
    .expect("a VM")
    .expect("the getters run")
}

/// The zone texts live in the client's caches (`0x515570` reads `[0xbd0788]`, `0x5155a0` reads
/// `[0xbd0780]`), which a `/reload` keeps: the getters still answer the pre-reload values with no
/// zone event, before and after the next due zone update.
#[test]
fn a_reload_keeps_the_zone_texts() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 9);
    rig.run(1);
    let events = &[
        "ZONE_CHANGED",
        "ZONE_CHANGED_NEW_AREA",
        "ZONE_CHANGED_INDOORS",
    ];
    assert_eq!(
        pin(&rig.take(), events, &[]),
        ["ZONE_CHANGED_NEW_AREA"],
        "the first resolve in Northshire Valley"
    );
    let before = zone_text_answers(&mut rig);
    assert_eq!(
        before,
        "Elwynn Forest|Elwynn Forest|Northshire Valley|Northshire Valley"
    );
    rig.reload();
    assert_eq!(
        pin(&rig.take(), events, &[]),
        Vec::<String>::new(),
        "the reload fires no zone event"
    );
    assert_eq!(
        zone_text_answers(&mut rig),
        before,
        "the reloaded VM answers the pre-reload zone texts"
    );
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        Vec::<String>::new(),
        "the due zone update fires no zone event"
    );
    assert_eq!(
        zone_text_answers(&mut rig),
        before,
        "the due zone update keeps the zone texts"
    );
}

/// After a `/reload` the UI idle re-registers ahead of the client idle (`0x52b03e`, `0x52b043`,
/// `0x4804f0`), so the UI idle's unique signals fire ahead of the client idle's zone event; a
/// fresh login runs the client idle first, so the zone event leads the UI idle's signals.
#[test]
fn a_zone_event_fires_behind_the_ui_idles_signals_after_a_reload() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &["QUEST_LOG_UPDATE", "ZONE_CHANGED_NEW_AREA"];
    stand_in(&mut rig, 12);
    rig.run(1);
    rig.take();
    rig.app
        .world_mut()
        .non_send_resource_mut::<crate::ui_host::script::live::UniqueSignals>()
        .unique_signal("QUEST_LOG_UPDATE");
    stand_in(&mut rig, 1519);
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        ["ZONE_CHANGED_NEW_AREA", "QUEST_LOG_UPDATE"],
        "a fresh login runs the client idle ahead of the UI idle"
    );
    rig.reload();
    rig.take();
    rig.app
        .world_mut()
        .non_send_resource_mut::<crate::ui_host::script::live::UniqueSignals>()
        .unique_signal("QUEST_LOG_UPDATE");
    stand_in(&mut rig, 12);
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), events, &[]),
        ["QUEST_LOG_UPDATE", "ZONE_CHANGED_NEW_AREA"],
        "a /reload re-registers the UI idle ahead of the client idle"
    );
}

/// The unit-position projection skips a group record whose status bit `0x20` is set
/// (`0x544575`), and reads its position once the bit clears.
#[test]
fn a_party_member_status_bit_20_reads_no_position() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    tick_reader(&mut rig);
    rig.run(2);
    rig.take();
    let status = |bit: Option<bool>| SessionEvent::PartyMemberStats {
        guid: 0x20,
        full: true,
        info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
            status: Some(1),
            status_bit_20: bit,
            zone: Some(12),
            position: Some((-9464, 62)),
            ..Default::default()
        }),
    };
    let skipped = rig.packets(vec![party_with(0x20), status(Some(true))], 2);
    assert_eq!(
        pin(&skipped, &["TICK"], &["mapparty"]),
        [
            "TICK | mapparty=0.0000,0.0000",
            "TICK | mapparty=0.0000,0.0000",
        ],
        "status bit 0x20 skips the record"
    );
    let read = rig.packets(vec![status(Some(false))], 2);
    assert_eq!(
        pin(&read, &["TICK"], &["mapparty"]),
        [
            "TICK | mapparty=0.4245,0.6586",
            "TICK | mapparty=0.4245,0.6586",
        ],
        "the bit cleared"
    );
}

// ── The map verbs' live reads at the call (#1748) ────────────────────────────────────────────────

/// A chunk's answers with the `World` lent, between frames, as a script call reads them.
fn eval_now<T: mlua::FromLuaMulti>(rig: &mut Rig, src: &str) -> T {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<T>(src))
        .expect("a VM")
        .expect("the chunk runs")
}

/// `GetPlayerMapPosition(unit)` as the probe formats it.
fn map_pos(rig: &mut Rig, unit: &str) -> String {
    eval_now(
        rig,
        &format!("return string.format('%.4f,%.4f', GetPlayerMapPosition('{unit}'))"),
    )
}

/// A party member held as a player object projects its object's position, not its stats record's
/// (`0x544525`, the object test ahead of the record lookup at `0x544569`).
#[test]
fn a_held_party_member_projects_its_object_not_its_stats_record() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    rig.packets(
        vec![
            party_with(0x21),
            super::characterization_tests::player_create(0x21),
            member_stats(0x21, -9464, 62, 12),
        ],
        3,
    );
    assert_eq!(
        map_pos(&mut rig, "party1"),
        "0.4804,0.4361",
        "the object at Stormwind's gate, not the record at Goldshire"
    );
}

/// A held party member's own position is read at the call (`0x544525` -> `0x54453c`): a pose
/// written in the turn shows on the next call, not a frame later.
#[test]
fn a_held_party_members_object_position_reads_at_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    rig.packets(
        vec![
            party_with(0x21),
            super::characterization_tests::player_create(0x21),
        ],
        2,
    );
    assert_eq!(map_pos(&mut rig, "party1"), "0.4804,0.4361");
    let entity = {
        let world = rig.app.world();
        *world
            .resource::<benilla_session::net::GuidIndex>()
            .0
            .get(&0x21)
            .expect("the held player")
    };
    rig.app
        .world_mut()
        .entity_mut(entity)
        .get_mut::<bevy::prelude::Transform>()
        .expect("the object's pose")
        .translation = benilla_assets::coords::wow_to_bevy(GOLDSHIRE);
    assert_eq!(
        map_pos(&mut rig, "party1"),
        "0.4245,0.6586",
        "the pose written in the turn"
    );
    // With the body's mirrored pose present, that pose is the object's position at the call.
    let mut body = crate::net::RemoteMotion::for_test(0.0, 0.0);
    body.wow_pos = GOLDSHIRE;
    rig.app.world_mut().entity_mut(entity).insert(body);
    rig.app
        .world_mut()
        .entity_mut(entity)
        .get_mut::<bevy::prelude::Transform>()
        .expect("the object's pose")
        .translation = benilla_assets::coords::wow_to_bevy([-8949.0, -132.0, 83.5]);
    assert_eq!(map_pos(&mut rig, "party1"), "0.4245,0.6586");
}

/// A held player outside the group projects nothing: the token passes only the active player, a
/// party member or a raid member (`0x5458d4`, `0x5458e2`, `0x5458f2`, else `0x5458fc`).
#[test]
fn a_held_player_outside_the_group_projects_nothing() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    rig.packets(vec![super::characterization_tests::player_create(0x41)], 2);
    rig.app
        .world_mut()
        .resource_mut::<crate::target::Selection>()
        .guid = Some(0x41);
    rig.run(2);
    assert!(
        eval_now::<Option<String>>(&mut rig, "return UnitGUID('target')").is_some(),
        "the token resolves to the held player"
    );
    assert_eq!(map_pos(&mut rig, "target"), "0.0000,0.0000");
    assert_eq!(map_pos(&mut rig, "player"), "0.4806,0.4365");
}

/// A raid member outside our subgroup passes the raid test (`0x5458f2`) and projects its record.
#[test]
fn a_raid_member_outside_our_subgroup_projects_its_record() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    let mut raid = raid_with(0x31);
    if let SessionEvent::GroupList { members, .. } = &mut raid {
        // Subgroup 2, ours being 1.
        members[0].flags = 1;
    }
    rig.packets(vec![raid, member_stats(0x31, -9464, 62, 12)], 2);
    let (party1, rows): (bool, String) = eval_now(
        &mut rig,
        r"local t = {}
          for i = 1, 40 do
              local unit = 'raid' .. i
              if UnitExists(unit) and not UnitIsUnit(unit, 'player') then
                  t[#t + 1] = string.format('%s=%.4f,%.4f', unit, GetPlayerMapPosition(unit))
              end
          end
          return UnitExists('party1') and true or false, table.concat(t, ' ')",
    );
    assert!(!party1, "the member is in no party slot of ours");
    assert!(
        rows.ends_with("=0.4245,0.6586") && rows.split(' ').count() == 1,
        "the raid member at Goldshire: {rows}"
    );
}

/// A party record projects on its zone's `AreaTable` map (`0x5445c9`), and a zone with no row
/// projects nothing (`0x54459e`).
#[test]
fn a_party_record_projects_on_its_zones_map() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    rig.packets(vec![party_with(0x22), member_stats(0x22, -9464, 62, 12)], 2);
    assert_eq!(map_pos(&mut rig, "party1"), "0.4245,0.6586", "Elwynn's map");
    // Durotar is on Kalimdor: Goldshire's numbers there are off Elwynn's map.
    rig.packets(vec![member_stats(0x22, -9464, 62, 14)], 2);
    assert_eq!(
        map_pos(&mut rig, "party1"),
        "0.0000,0.0000",
        "Kalimdor's map"
    );
    let no_zone = SessionEvent::PartyMemberStats {
        guid: 0x22,
        full: true,
        info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
            status: Some(1),
            position: Some((-9464, 62)),
            ..Default::default()
        }),
    };
    rig.packets(vec![no_zone], 2);
    assert_eq!(map_pos(&mut rig, "party1"), "0.0000,0.0000", "no zone row");
}

/// A teleport and a later packet in one frame: the later packet's event reads the new position
/// at its call (`0x54590e` -> `0x5444f0` over the active player as it stands).
#[test]
fn a_packets_event_reads_the_position_its_frame_wrote_before_it() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    let seen = rig.packets(
        vec![
            teleport(GOLDSHIRE),
            self_values(&[(FIELD_PLAYER_FIELD_COINAGE, 77)]),
        ],
        1,
    );
    assert_eq!(
        pin(&seen, &["PLAYER_MONEY"], &["mappos"]),
        ["PLAYER_MONEY | mappos=0.4245,0.6586"]
    );
}

/// A handler reads a walking unit where the last frame's move left it: the units move in the
/// movement idle (`0x6f13e0` at `0x6f14cc`), after the poll has run every handler.
#[test]
fn a_packets_event_reads_a_walking_unit_before_this_frames_move() {
    use super::characterization_tests::player_create;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    rig.packets(vec![party_with(0x21), player_create(0x21)], 2);
    let start = [-8949.0, -132.0, 83.5];
    let end = [start[0] - 200.0, start[1], start[2]];
    rig.packets(
        vec![SessionEvent::MonsterMove {
            guid: 0x21,
            transport: None,
            seat: -1,
            exit_voluntary: false,
            start,
            spline_id: 9,
            path: vec![start, end],
            facing: benilla_protocol::MonsterMoveFacing::None,
            stop: false,
            duration_ms: 10_000,
            flying: false,
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            animation: None,
            cycle: None,
            spline_flags: 0,
            waypoints: vec![end],
        }],
        3,
    );
    let at = "string.format('%.7f,%.7f', GetPlayerMapPosition('party1'))";
    let _: bool = eval_now(
        &mut rig,
        &format!(
            "MATE_AT = ''
             local f = CreateFrame('Frame')
             f:RegisterEvent('PLAYER_MONEY')
             f:SetScript('OnEvent', function() MATE_AT = {at} end)
             return true"
        ),
    );
    let now = |rig: &mut Rig| -> String { eval_now(rig, &format!("return {at}")) };
    let before = now(&mut rig);
    std::thread::sleep(std::time::Duration::from_millis(100));
    rig.packets(vec![self_values(&[(FIELD_PLAYER_FIELD_COINAGE, 78)])], 1);
    let handler: String = eval_now(&mut rig, "return MATE_AT");
    assert_eq!(handler, before, "the handler reads it ahead of the move");
    assert_ne!(now(&mut rig), before, "which the frame then makes");
}

/// The corpse and the release point are read at the call (`0x54596e`, `0x5459da`): the corpse at
/// its display map, the one routed toward, projected without the Outland hide (`0x545989`).
#[test]
fn the_corpse_and_release_points_read_at_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    let points = |rig: &mut Rig| -> String {
        eval_now(
            rig,
            "return string.format('%.4f,%.4f', GetCorpseMapPosition()) .. ' ' \
             .. string.format('%.4f,%.4f', GetDeathReleasePosition())",
        )
    };
    let before = points(&mut rig);
    {
        let mut death = rig
            .app
            .world_mut()
            .resource_mut::<crate::player::death::DeathNet>();
        death.release = Some(crate::player::death::ReleasePoint {
            map: 0,
            position: [-9300.0, 100.0, 58.0],
        });
        death.corpse = Some(crate::player::death::CorpsePoint {
            display_map: 0,
            position: [-9400.0, 0.0, 57.0],
            local: [-9400.0, 0.0, 57.0],
            corpse_map: 36,
            transport: 0,
        });
    }
    let after = points(&mut rig);
    assert_eq!(
        [before.as_str(), after.as_str()],
        ["0.0000,0.0000 0.0000,0.0000", "0.4424,0.6310 0.4136,0.5878"]
    );
}

/// `SetMapToCurrentZone` reads the active player's position and zone at its call (`0x547c10` ->
/// `0x547170`, the zone id at `0x547850`).
#[test]
fn set_map_to_current_zone_reads_the_player_at_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    assert_eq!(
        eval_now::<String>(&mut rig, "SetMapToCurrentZone() return GetMapInfo()"),
        "Elwynn"
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .pos = benilla_assets::coords::wow_to_bevy([-10500.0, 1000.0, 40.0]);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneIds>()
        .zone = 40;
    assert_eq!(
        eval_now::<String>(&mut rig, "SetMapToCurrentZone() return GetMapInfo()"),
        "Westfall"
    );
}

/// A gossip point at world `(0, 0)` is skipped before its projection (`0x5465fb`), though the
/// continent map holds the origin; one elsewhere shows.
#[test]
fn a_gossip_point_at_the_world_origin_is_no_landmark() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    stand_in(&mut rig, 12);
    rig.run(3);
    let count = |rig: &mut Rig| -> (String, i64) {
        eval_now(
            rig,
            "local name = GetMapLandmarkInfo(GetNumMapLandmarks()) return tostring(name), GetNumMapLandmarks()",
        )
    };
    eval_now::<()>(&mut rig, "SetMapZoom(2)");
    let before = count(&mut rig);
    let poi = |pos: [f32; 2], name: &str| {
        SessionEvent::GossipPoi(benilla_protocol::messages::GossipPoi {
            flags: 99,
            pos,
            icon: 6,
            data: 0,
            name: name.into(),
        })
    };
    rig.packets(vec![poi([0.0, 0.0], "Origin")], 1);
    assert_eq!(count(&mut rig), before, "the origin is skipped");
    rig.packets(vec![poi([-8949.0, -132.0], "Directions")], 1);
    assert_eq!(count(&mut rig), ("Directions".to_string(), before.1 + 1));
}

/// Seed the terrain chunk under raw WoW `wow` with `area`, leaving the per-frame area resource and
/// the zone update's counter alone.
fn ground_at(rig: &mut Rig, wow: [f32; 3], area: u32) {
    let world = rig.app.world_mut();
    let mut streamer = world
        .remove_resource::<benilla_world::terrain_stream::TerrainStreamer>()
        .expect("streamer");
    let mut tiles = world
        .remove_resource::<bevy::prelude::Assets<benilla_assets::AdtTile>>()
        .expect("tiles");
    benilla_world::terrain_stream::seed_test_area(&mut streamer, &mut tiles, wow, area);
    world.insert_resource(streamer);
    world.insert_resource(tiles);
    settle_world(rig);
}

/// Our player's feet in raw WoW coordinates.
fn feet(rig: &Rig) -> [f32; 3] {
    benilla_assets::coords::bevy_to_wow(rig.app.world().resource::<crate::player::Player>().pos)
}

/// Run single frames until one raises an event in `events`; the number of frames run.
fn frames_until(rig: &mut Rig, events: &[&str], limit: usize) -> Option<usize> {
    (1..=limit).find(|_| {
        rig.run(1);
        !pin(&rig.take(), events, &[]).is_empty()
    })
}

/// The zone update counts every client idle call and runs on the tenth, counting down by ten
/// (`0x6d7bb5`-`0x6d7bcd`): a change after one update waits exactly ten calls.
#[test]
fn a_zone_change_waits_ten_client_idle_calls_after_the_last_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let new_area = &["ZONE_CHANGED_NEW_AREA"];
    rig.take();
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    assert!(
        frames_until(&mut rig, new_area, 10).is_some(),
        "a zone update within ten calls"
    );
    ground_at(&mut rig, here, 1519);
    assert_eq!(frames_until(&mut rig, new_area, 30), Some(10), "Stormwind");
    ground_at(&mut rig, here, 12);
    assert_eq!(
        frames_until(&mut rig, new_area, 30),
        Some(10),
        "Elwynn again"
    );
}

/// The zone update reads the area at the active unit's position when it runs (`0x6d7c0d`-
/// `0x6d7c1a` -> `0x78f020` -> `0x77fa00`): a move the movement idle (2.0) made earlier in the same
/// frame is what it reads, not the area the last frame's world update kept.
#[test]
fn the_zone_update_reads_the_area_where_the_movement_idle_left_the_player() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    move_in_idle_plugin(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    rig.app
        .world_mut()
        .insert_resource(benilla_world::terrain_stream::CurrentArea(Some(12)));
    rig.run(10);
    rig.take();
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .zone,
        12
    );
    // Stormwind's ground 200 yards north, where the movement idle puts us in the update's frame.
    let there = [here[0] + 200.0, here[1], here[2]];
    ground_at(&mut rig, there, 1519);
    rig.app.world_mut().resource_mut::<MoveInIdle>().0 =
        Some(benilla_assets::coords::wow_to_bevy(there));
    rig.app
        .world_mut()
        .insert_resource(benilla_world::terrain_stream::CurrentArea(Some(12)));
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), &["ZONE_CHANGED_NEW_AREA"], &[]).len(),
        1,
        "the moved player's new zone is announced in the move's frame"
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .zone,
        1519
    );
}

/// The zone update reads the position of the object it found (`0x6d7be2` the active mover,
/// `0x6d7bee`/`0x6d7c01` the active player; `0x6d7c0d` reads its world position at `[eax+0xb8]`
/// `+0x6c`). With a control update having removed `ActiveMover` from a still-driven possessed unit,
/// 12340 falls back to our own player object's position, not the driven body's.
#[test]
fn the_zone_update_reads_the_active_movers_position_then_the_players() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    let here = feet(&rig);
    let there = [here[0] + 600.0, here[1], here[2]];
    ground_at(&mut rig, here, 12);
    ground_at(&mut rig, there, 1519);
    let here_bevy = benilla_assets::coords::wow_to_bevy(here);
    let there_bevy = benilla_assets::coords::wow_to_bevy(there);
    let me = {
        let world = rig.app.world_mut();
        world
            .query_filtered::<bevy::prelude::Entity, bevy::prelude::With<benilla_session::net::SelfPlayer>>()
            .iter(world)
            .next()
            .expect("our player entity")
    };
    rig.app
        .world_mut()
        .entity_mut(me)
        .get_mut::<bevy::prelude::Transform>()
        .expect("our player's pose")
        .translation = here_bevy;
    // A possessed creature entity at `there` takes the reins: the active mover.
    let boar = rig
        .app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(0xBB),
            bevy::prelude::Transform::from_translation(there_bevy),
            crate::net::RemoteMotion::for_test(0.0, 0.0),
        ))
        .id();
    rig.app
        .world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(0xBB, boar);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .foreign_mover = Some(0xBB);
    rig.run(2);
    rig.take();
    assert!(
        rig.app
            .world()
            .entity(boar)
            .contains::<benilla_session::net::ActiveMover>(),
        "the possessed unit is the active mover"
    );
    assert!(
        !rig.app
            .world()
            .entity(me)
            .contains::<benilla_session::net::ActiveMover>(),
        "our own body is not"
    );
    // The mover's own pose is what the update reads.
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .zone,
        1519,
        "the active mover's position"
    );
    // The control update removes `ActiveMover`; the possessed unit stays embodied and driven
    // (`Player.pos` and its pose remain `there`), and the update falls back to our own player
    // entity's pose at `here`.
    rig.take();
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .control_lost = true;
    rig.run(1);
    rig.take();
    assert!(
        !rig.app
            .world()
            .entity(boar)
            .contains::<benilla_session::net::ActiveMover>(),
        "the control update dropped the active mover"
    );
    assert!(
        rig.app
            .world()
            .entity(boar)
            .contains::<benilla_session::net::Embodied>(),
        "the possessed unit stays driven"
    );
    assert_eq!(
        rig.app.world().resource::<crate::player::Player>().pos,
        there_bevy,
        "the driven body's pose is still the possessed unit's"
    );
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .zone,
        12,
        "our own player object's position"
    );
}

/// A one-group flat building at `pos` (Bevy space): `wmo_id`, `name_set` and its group's MOGP
/// uniqueID `group_id`, a streamed spawn whose residency generation and placement epoch move with
/// it.
fn spawn_building(
    rig: &mut Rig,
    pos: bevy::prelude::Vec3,
    wmo_id: u32,
    name_set: u16,
    group_id: u32,
) {
    let (handle, _) = spawn_building_raw(rig, pos, wmo_id, name_set, group_id);
    note_resident(rig, handle);
}

/// [`spawn_building`] with no residency or placement change, so a test can drive them itself.
fn spawn_building_raw(
    rig: &mut Rig,
    pos: bevy::prelude::Vec3,
    wmo_id: u32,
    name_set: u16,
    group_id: u32,
) -> (
    bevy::prelude::Handle<benilla_assets::WmoModel>,
    bevy::prelude::Entity,
) {
    use benilla_assets::{WmoGroupNav, WmoLinkFaces, WmoModel};
    let floor = vec![
        [[-10.0, -10.0, 0.0], [10.0, -10.0, 0.0], [10.0, 10.0, 0.0]],
        [[-10.0, -10.0, 0.0], [10.0, 10.0, 0.0], [-10.0, 10.0, 0.0]],
    ];
    let mut model = WmoModel {
        wmo_id,
        group_collision_tris: vec![floor.clone()],
        link_faces: WmoLinkFaces::new(vec![floor], vec![Vec::new()]),
        group_nav: vec![WmoGroupNav {
            flags: 0,
            bbox_min: [-10.0, -10.0, 0.0],
            bbox_max: [10.0, 10.0, 10.0],
            ref_start: 0,
            ref_count: 0,
            area_table_id: group_id,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        }],
        ..Default::default()
    };
    let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
    model.group_collision_bounds = bounds;
    model.collision_bounds = all;
    let handle = rig
        .app
        .world_mut()
        .resource_mut::<bevy::prelude::Assets<WmoModel>>()
        .add(model);
    let entity = spawn_instance(rig, pos, handle.clone(), name_set, 1);
    (handle, entity)
}

/// Spawn a `groups`-group WMO placement entity at `pos` for a model already loaded as `handle`.
fn spawn_instance(
    rig: &mut Rig,
    pos: bevy::prelude::Vec3,
    handle: bevy::prelude::Handle<benilla_assets::WmoModel>,
    name_set: u16,
    groups: usize,
) -> bevy::prelude::Entity {
    rig.app
        .world_mut()
        .spawn(benilla_world::wmo_portal::WmoPortalInstance {
            handle,
            world_from_local: bevy::math::Affine3A::from_translation(pos),
            name_set,
            visible: vec![true; groups],
            interior_fog: vec![false; groups],
            liquid_visited: vec![false; groups],
            views: Vec::new(),
            flooded: vec![None; groups],
        })
        .id()
}

/// Note `handle` in the residency registry and bump the placement epoch, as the stream's spawn
/// does for a spawned building.
fn note_resident(rig: &mut Rig, handle: bevy::prelude::Handle<benilla_assets::WmoModel>) {
    rig.app
        .world_mut()
        .resource_mut::<benilla_world::interior::WmoResidency>()
        .update([(1, handle.id())]);
    note_placement(rig);
}

/// Bump the placement spawn epoch, as a placement spawn, handoff or release does.
fn note_placement(rig: &mut Rig) {
    benilla_world::terrain_stream::seed_test_placement_change(
        &mut rig
            .app
            .world_mut()
            .resource_mut::<benilla_world::terrain_stream::Placements>(),
    );
}

/// A building at `pos` (Bevy space) whose WMO groups are `groups`, one entry per raw group index
/// (`MOGP` flags, `MOGP` uniqueID, whether it floors the player's column at z 0); an entry
/// without a floor carries no faces, so the down-ray claims only a flooring group's index.
fn spawn_building_groups(
    rig: &mut Rig,
    pos: bevy::prelude::Vec3,
    wmo_id: u32,
    name_set: u16,
    groups: &[(u32, u32, bool)],
) {
    let (handle, _) = spawn_building_groups_raw(rig, pos, wmo_id, name_set, groups);
    note_resident(rig, handle);
}

/// [`spawn_building_groups`] with no residency or placement change.
fn spawn_building_groups_raw(
    rig: &mut Rig,
    pos: bevy::prelude::Vec3,
    wmo_id: u32,
    name_set: u16,
    groups: &[(u32, u32, bool)],
) -> (
    bevy::prelude::Handle<benilla_assets::WmoModel>,
    bevy::prelude::Entity,
) {
    use benilla_assets::{WmoGroupNav, WmoLinkFaces, WmoModel};
    let floor = vec![
        [[-10.0, -10.0, 0.0], [10.0, -10.0, 0.0], [10.0, 10.0, 0.0]],
        [[-10.0, -10.0, 0.0], [10.0, 10.0, 0.0], [-10.0, 10.0, 0.0]],
    ];
    let collision: Vec<_> = groups
        .iter()
        .map(|&(_, _, floors)| if floors { floor.clone() } else { Vec::new() })
        .collect();
    let mut model = WmoModel {
        wmo_id,
        group_collision_tris: collision.clone(),
        link_faces: WmoLinkFaces::new(collision, vec![Vec::new(); groups.len()]),
        group_nav: groups
            .iter()
            .map(|&(flags, group_id, _)| WmoGroupNav {
                flags,
                bbox_min: [-10.0, -10.0, 0.0],
                bbox_max: [10.0, 10.0, 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: group_id,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            })
            .collect(),
        ..Default::default()
    };
    let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
    model.group_collision_bounds = bounds;
    model.collision_bounds = all;
    let handle = rig
        .app
        .world_mut()
        .resource_mut::<bevy::prelude::Assets<WmoModel>>()
        .add(model);
    let entity = spawn_instance(rig, pos, handle.clone(), name_set, groups.len());
    (handle, entity)
}

/// The zone feedback writes the WMO group id beside the zone and area ids (`0x5204e4`,
/// `0x5204ea`, `0x5204ef`), from the group the step captured (`0x78f1d2`); the world map reads it
/// (`0x5442a6`, `0x5474b2`, `0x54754a`), a `/reload` keeps it and the game shutdown zeroes it
/// (`0x529296`).
#[test]
fn the_zone_update_writes_the_steps_wmo_group_for_the_world_map() {
    use benilla_ui::script::LiveState;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    let here_bevy = benilla_assets::coords::wow_to_bevy(here);
    spawn_building(&mut rig, here_bevy, 53, 2, 777);
    due_next_zone_update(&mut rig);
    rig.run(1);
    rig.take();
    let ids = *rig
        .app
        .world()
        .resource::<crate::game_world::area::ZoneIds>();
    assert_eq!(
        ids,
        crate::game_world::area::ZoneIds {
            zone: 12,
            area: 12,
            wmo_group: 777
        },
        "the step's zone, area and WMO group id"
    );
    let map_group = crate::frames::lua_api::live::with_world_view(rig.app.world_mut(), |v| {
        v.world_map_wmo_group()
    });
    assert_eq!(
        map_group, 777,
        "the world map reads the feedback's group id"
    );
    let map_player = crate::frames::lua_api::live::with_world_view(rig.app.world_mut(), |v| {
        v.world_map_player()
    })
    .expect("the active player");
    assert_eq!(map_player.wmo_group, 777);
    assert_eq!(map_player.zone, 12);
    rig.reload();
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .wmo_group,
        777,
        "the /reload keeps the group id"
    );
    rig.packets(vec![SessionEvent::LoggedOut], 3);
    assert_eq!(
        *rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>(),
        crate::game_world::area::ZoneIds::default(),
        "the game shutdown zeroes the group id with the zone and area ids"
    );
}

/// The zone sounds key on the area the zone update resolved at its step (`0x78f020` feeds the
/// sound state at `0x78f15b`), not on the per-frame `CurrentArea` the world update writes.
#[test]
fn the_zone_sounds_read_the_area_the_zone_update_resolved_at_its_step() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        12
    );
    assert_eq!(
        crate::sound::zone::zone_sound_area(rig.app.world()),
        Some(Some(12)),
        "the sounds key on the first step's area"
    );
    rig.take();
    // The per-frame `CurrentArea` moves to another area while no zone update runs: the sounds
    // stay on the last step's area.
    rig.app
        .world_mut()
        .insert_resource(benilla_world::terrain_stream::CurrentArea(Some(999)));
    rig.run(1);
    assert_eq!(
        crate::sound::zone::zone_sound_area(rig.app.world()),
        Some(Some(12)),
        "the sounds wait for the zone update's next call, never the per-frame area"
    );
    rig.take();
    ground_at(&mut rig, here, 1519);
    due_next_zone_update(&mut rig);
    rig.run(1);
    assert_eq!(
        crate::sound::zone::zone_sound_area(rig.app.world()),
        Some(Some(1519)),
        "the sounds follow the area the zone update resolved at its step"
    );
}

/// Under the loading screen the departure zone's music, ambience and Lua track play on (`0x40ab70`
/// stops none) and nothing new is selected, not on an area change and not when the track ends; the
/// drop (`0x409550`) stops them and the next update starts the destination's.
#[test]
fn the_departure_zones_sounds_play_until_the_loading_screen_drops() {
    use crate::sound::zone::{test_end_music, test_play_slots, test_slots, zone_sound_mix};
    use crate::ui_host::loading_screen::LoadingScreen;
    use bevy::prelude::{First, Res, ResMut, Resource};
    use kira::sound::PlaybackState::{Playing, Stopped};
    #[derive(Resource)]
    struct Covered(bool);

    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let sounds = benilla_formats::load_area_sound_catalog(&mut chain).expect("AreaTable audio");
    // The day and night kits of the area's `ZoneMusic` row, which slot 0 holds (`0x4c8d80`).
    let row = |area| {
        let id = sounds.area(area).expect("audio row").zone_music;
        sounds.zone_music(id).expect("music row").sounds
    };
    let (elwynn, stormwind) = (row(12), row(1519));
    // Stormwind's intro, whose slot 5 the selector `0x4c88b0` ranks above slot 0.
    let intro = sounds.area(1519).expect("audio row").intro_sound;
    let intro = sounds.intro(intro).expect("intro row").sound_id;
    let phase = |app: &bevy::prelude::App| {
        app.world()
            .resource::<crate::sound::zone_slots::ZoneSoundSlots>()
            .time_of_day
    };
    assert_ne!(elwynn, stormwind);
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.app.insert_resource(Covered(false)).add_systems(
        First,
        |covered: Res<Covered>, mut screen: ResMut<LoadingScreen>| {
            *screen = if covered.0 {
                LoadingScreen::test_covering()
            } else {
                LoadingScreen::default()
            };
        },
    );
    rig.run(2);
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    due_next_zone_update(&mut rig);
    rig.run(1);
    let departure = zone_sound_mix(rig.app.world()).expect("scheduler");
    assert_eq!(departure.0, elwynn[phase(&rig.app)]);
    assert_ne!(departure.1, 0, "Elwynn has an ambience");
    let mut device = test_play_slots(rig.app.world_mut());

    rig.app.insert_resource(Covered(true));
    rig.run(3);
    let slots = test_slots(rig.app.world());
    assert_eq!(
        (slots.music, slots.ambience, slots.lua_music),
        (Some(Playing), Some(Playing), Some(Playing)),
        "all three play on under the screen"
    );

    // The destination's area resolves under the screen, and the track runs out.
    ground_at(&mut rig, here, 1519);
    due_next_zone_update(&mut rig);
    test_end_music(rig.app.world_mut(), &mut device);
    rig.run(3);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        1519,
        "the zone update moved to the destination"
    );
    assert_eq!(
        zone_sound_mix(rig.app.world()),
        Some(departure),
        "no area change is acted on"
    );
    let slots = test_slots(rig.app.world());
    assert_eq!(slots.music, Some(Stopped), "nothing replaced the track");
    assert_eq!(slots.next_track_at, None, "nor is a next one due");
    assert_eq!(slots.ambience, Some(Playing));

    rig.app.insert_resource(Covered(false));
    rig.run(1);
    let slots = test_slots(rig.app.world());
    assert_eq!(
        (slots.music, slots.ambience, slots.lua_music),
        (None, None, None),
        "the drop stops all three"
    );
    let arrival = zone_sound_mix(rig.app.world()).expect("scheduler");
    let area = rig
        .app
        .world()
        .resource::<crate::sound::zone_slots::ZoneSoundSlots>()
        .slots[crate::sound::zone_slots::SLOT_AREA];
    assert_eq!(
        area.music,
        stormwind.map(|k| k as i32),
        "slot 0 is the destination's"
    );
    assert_eq!(arrival.0, intro, "the destination's music is selected");
    assert_ne!(arrival.1, departure.1, "and its ambience");
    assert!(slots.next_track_at.is_some(), "its first start is due");
}

/// A new world's load clears slots 8 and 10 (`0x403be9`, `0x403bb7`), its batch's weather included: it runs at the next pass's timers (`0x481100`).
#[test]
fn a_new_world_load_clears_the_weather_and_screen_effect_sounds() {
    use crate::sound::zone_slots::{ZoneSoundSlots, SLOT_AREA, SLOT_SCREEN_EFFECT, SLOT_WEATHER};
    use benilla_world::weather::{WeatherKind, WeatherState};
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let table = benilla_formats::load_weather_catalog(&mut chain).expect("Weather.dbc");
    let (id, kit) = (0..1000)
        .find_map(|id| {
            let row = table.get(id)?;
            (row.ambience_kit > 0 && row.effect_type > 0).then_some((id, row.ambience_kit as i32))
        })
        .expect("a falling weather with a kit");
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    let weather = || SessionEvent::Weather {
        weather_id: id,
        grade: 0.9,
        instant: true,
    };
    let port = || SessionEvent::Worldport {
        map_id: 1,
        position: [0.0; 3],
        orientation: 0.0,
        needs_ack: true,
    };
    let bed =
        |rig: &Rig, slot: usize| rig.app.world().resource::<ZoneSoundSlots>().slots[slot].ambience;
    rig.packets(vec![weather()], 1);
    assert_eq!(bed(&rig, SLOT_WEATHER), [kit, kit]);
    let falling = |rig: &Rig| {
        let state = rig.app.world().get_resource::<WeatherState>();
        state.expect("the weather").effect_kind != WeatherKind::Fine
    };
    assert!(falling(&rig));
    {
        let mut slots = rig.app.world_mut().resource_mut::<ZoneSoundSlots>();
        slots.slots[SLOT_SCREEN_EFFECT].ambience = [5, 5];
        slots.slots[SLOT_AREA].ambience = [6, 6];
    }
    rig.packets(vec![port(), weather()], 2);
    assert_eq!(
        bed(&rig, SLOT_WEATHER),
        [-1, -1],
        "the weather stays behind"
    );
    assert!(!falling(&rig), "drawn or heard (`0x403be2`)");
    assert_eq!(bed(&rig, SLOT_SCREEN_EFFECT), [-1, -1], "and the effect");
    assert_eq!(
        bed(&rig, SLOT_AREA),
        [6, 6],
        "the area's own waits for a step"
    );
    rig.packets(vec![weather()], 1);
    assert_eq!(bed(&rig, SLOT_WEATHER), [kit, kit], "the new map's own");
}

/// On a single-WMO map the resolved area and so the music and ambience use the `Map.dbc` row's
/// area id (`0x77fa06`, `0x77fa35`), the same id `ZoneIds` keys on, not the group area.
#[test]
fn the_zone_sounds_key_on_the_map_table_area_on_a_single_wmo_map() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let maps = benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc");
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    {
        let world = rig.app.world_mut();
        world.insert_resource(benilla_assets::MapCatalogRes(maps));
        world.insert_resource(benilla_world::world_map::CurrentMap(13));
    }
    // Let the map change's world drop settle, then arm the single-WMO flag and the zone update.
    rig.run(2);
    rig.take();
    {
        let world = rig.app.world_mut();
        let mut streamer = world
            .remove_resource::<benilla_world::terrain_stream::TerrainStreamer>()
            .expect("streamer");
        benilla_world::terrain_stream::seed_test_wmo_only_map(&mut streamer, true);
        world.insert_resource(streamer);
        world
            .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
            .0 = 0;
    }
    rig.run(10);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        3817,
        "Dire Maul's Map.dbc area table id"
    );
    assert_eq!(
        crate::sound::zone::zone_sound_area(rig.app.world()),
        Some(Some(3817)),
        "the sounds key on the Map.dbc area, not the terrain chunk's group area"
    );
}

/// The zone sounds and reverb key on the sound state `0x78e9a0` computes at the zone step
/// (`0x78ec70` at `0x78f15b`) from the step sample's inside verdict (`0x77f090` at `0x78ed43`)
/// and its exact group and whole-WMO `WMOAreaTable` rows (`0x7a1640` at `0x78ed58`), never a
/// per-frame lookup and never a name-set-0 fallback. Inside, zero in both WMO rows is silence,
/// not the terrain area's sound.
#[test]
fn the_zone_sounds_key_on_the_steps_interior_rows_and_inside_verdict() {
    use crate::sound::zone_slots::{
        ZoneSoundSlots, SLOT_AREA, SLOT_AREA_INTRO, SLOT_UNDERWATER, SLOT_WORLD_STATE,
        SLOT_WORLD_STATE_INTRO,
    };
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let wmo = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
    let sounds = benilla_formats::load_area_sound_catalog(&mut chain).expect("AreaTable audio");
    let music_kits = |row: u32| {
        sounds
            .zone_music(row)
            .map_or([-1, -1], |r| [r.sounds[0] as i32, r.sounds[1] as i32])
    };
    let ambience_kits = |row: u32| {
        sounds
            .ambience_row(row)
            .map_or([-1, -1], |r| [r.kits[0] as i32, r.kits[1] as i32])
    };
    let intro_kit = |row: u32| sounds.intro(row).map_or(-1, |r| r.sound_id as i32);
    // The chapel (WMO 656, name set 0, group 478): cave reverb and ambience over the whole-WMO
    // underwater preset, no zone music in either row (`0x78e9b7`-`0x78ea4b`). The catalog's
    // overlay of the group row over the `-1` row is the inside rule.
    let chapel = wmo.resolve(656, 0, 478).expect("chapel rows");
    assert_eq!(chapel.sound_provider, [75, 11]);
    assert_eq!(chapel.ambience, 50);
    assert_eq!(chapel.zone_music, 0);
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        12
    );
    let elwynn = sounds.area(12).expect("Elwynn audio row");
    assert_ne!(elwynn.zone_music, 0, "Elwynn has zone music");
    let outdoor_slots = rig.app.world().resource::<ZoneSoundSlots>().clone();
    assert!(!outdoor_slots.indoors);
    assert_eq!(
        outdoor_slots.slots[SLOT_AREA].reverb, elwynn.sound_provider as i32,
        "outdoors the step keys on the leaf AreaTable row"
    );
    assert_eq!(
        outdoor_slots.slots[SLOT_UNDERWATER].reverb,
        elwynn.sound_provider_underwater as i32
    );
    assert_eq!(
        outdoor_slots.slots[SLOT_AREA].ambience,
        ambience_kits(elwynn.ambience)
    );
    assert_eq!(
        outdoor_slots.slots[SLOT_AREA].music,
        music_kits(elwynn.zone_music)
    );
    assert_eq!(
        outdoor_slots.slots[SLOT_AREA_INTRO].music,
        [intro_kit(elwynn.intro_sound); 2]
    );
    assert_eq!(
        outdoor_slots.slots[SLOT_WORLD_STATE].music,
        [-1, -1],
        "no world state override matches outdoors"
    );
    assert_eq!(outdoor_slots.slots[SLOT_WORLD_STATE].ambience, [-1, -1]);
    assert_eq!(outdoor_slots.slots[SLOT_WORLD_STATE_INTRO].music, [-1, -1]);
    let mix_outdoor = crate::sound::zone::zone_sound_mix(rig.app.world()).expect("scheduler");
    let phase = outdoor_slots.time_of_day;
    let expected_music = if intro_kit(elwynn.intro_sound) >= 0 {
        intro_kit(elwynn.intro_sound) as u32
    } else {
        music_kits(elwynn.zone_music)[phase] as u32
    };
    assert_eq!(
        mix_outdoor.0, expected_music,
        "the scheduler plays the step's pick (its intro, else its zone music)"
    );
    let amb = sounds
        .ambience_row(elwynn.ambience)
        .expect("Elwynn ambience row");
    assert!(amb.kits.contains(&mix_outdoor.1));
    // Under the chapel the slots and the scheduler stay outdoors until the tenth client idle call.
    let here_bevy = benilla_assets::coords::wow_to_bevy(here);
    spawn_building(&mut rig, here_bevy, 656, 0, 478);
    rig.run(9);
    assert_eq!(
        *rig.app.world().resource::<ZoneSoundSlots>(),
        outdoor_slots,
        "no per-frame interior read before the zone update's call"
    );
    assert_eq!(
        crate::sound::zone::zone_sound_mix(rig.app.world()),
        Some(mix_outdoor),
        "the scheduler stays on the step's state until the tenth call"
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let chapel_slots = rig.app.world().resource::<ZoneSoundSlots>().clone();
    assert!(chapel_slots.indoors);
    assert_eq!(
        chapel_slots.slots[SLOT_AREA].reverb, chapel.sound_provider[0] as i32,
        "inside: the step's inside verdict and exact group and -1 rows"
    );
    assert_eq!(
        chapel_slots.slots[SLOT_UNDERWATER].reverb,
        chapel.sound_provider[1] as i32
    );
    assert_eq!(
        chapel_slots.slots[SLOT_AREA].ambience,
        ambience_kits(chapel.ambience)
    );
    assert_eq!(
        chapel_slots.slots[SLOT_AREA].music,
        [-1, -1],
        "a zero WMO music field inside is no music row"
    );
    assert_eq!(
        chapel_slots.slots[SLOT_AREA_INTRO].music,
        [intro_kit(chapel.intro_sound); 2]
    );
    let mix_chapel = crate::sound::zone::zone_sound_mix(rig.app.world()).expect("scheduler");
    let chapel_phase = chapel_slots.time_of_day;
    let expected_chapel_music = if intro_kit(chapel.intro_sound) >= 0 {
        intro_kit(chapel.intro_sound) as u32
    } else {
        0
    };
    assert_eq!(
        mix_chapel.0, expected_chapel_music,
        "a zero WMO music field inside is not the terrain track"
    );
    assert_ne!(
        mix_chapel.0,
        music_kits(elwynn.zone_music)[chapel_phase] as u32
    );
    assert_eq!(
        mix_chapel.1,
        ambience_kits(chapel.ambience)[chapel_phase] as u32,
        "the chapel's own ambience kit"
    );
    // A name set with no exact rows: 12340 looks up only that name set's group and -1 rows
    // (`0x7a1640`), while the per-frame name-set-0 fallback would have found the set-0 rows.
    // The name set is not part of the step's key (`0x78eca3`-`0x78ecca`), so the unchanged step
    // returns zero and skips its sound write; a changed key forces the updated step.
    let no_rows = u32::from(u16::MAX);
    assert!(
        wmo.resolve(656, no_rows, 478).is_some(),
        "name set 0 holds rows the fallback found"
    );
    let chapel_state = rig.app.world().resource::<ZoneSoundSlots>().clone();
    {
        let world = rig.app.world_mut();
        let mut placements = world.query::<&mut benilla_world::wmo_portal::WmoPortalInstance>();
        for mut placement in placements.iter_mut(world) {
            placement.name_set = u16::MAX;
        }
    }
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    assert_eq!(
        *rig.app.world().resource::<ZoneSoundSlots>(),
        chapel_state,
        "an unchanged key returns zero and skips the sound write"
    );
    let handles: Vec<_> = {
        let world = rig.app.world_mut();
        let mut placements = world.query::<&benilla_world::wmo_portal::WmoPortalInstance>();
        placements.iter(world).map(|p| p.handle.clone()).collect()
    };
    {
        let world = rig.app.world_mut();
        let mut models = world.resource_mut::<bevy::prelude::Assets<benilla_assets::WmoModel>>();
        for h in handles {
            if let Some(model) = models.get_mut(&h) {
                model.hash = 1;
            }
        }
    }
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let bare = rig.app.world().resource::<ZoneSoundSlots>();
    assert!(bare.indoors);
    assert_eq!(
        bare.slots[SLOT_AREA].reverb, 0,
        "no name-set-0 fallback and no area fallback inside"
    );
    assert_eq!(bare.slots[SLOT_UNDERWATER].reverb, 0);
    assert_eq!(bare.slots[SLOT_AREA].music, music_kits(0));
    assert_eq!(bare.slots[SLOT_AREA_INTRO].music, [intro_kit(0); 2]);
    assert_eq!(bare.slots[SLOT_AREA].ambience, ambience_kits(0));
    assert_eq!(
        crate::sound::zone::zone_sound_mix(rig.app.world()),
        Some((0, 0)),
        "silence: neither the music nor an ambience kit"
    );
}

/// An update re-picks Wintergrasp's zone sounds (`0x526a1f` -> `0x4c6710`) and an init does not.
#[test]
fn a_world_state_update_repicks_the_zone_sounds_and_an_init_does_not() {
    use crate::game_world::world_state::WorldStates;
    use crate::sound::zone_slots::{ZoneSoundSlots, SLOT_WORLD_STATE};
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let sounds = benilla_formats::load_area_sound_catalog(&mut chain).expect("AreaTable audio");
    let overrides =
        benilla_formats::load_world_state_zone_sounds(&mut chain).expect("WorldStateZoneSounds");
    let row = overrides
        .rows()
        .iter()
        .find(|r| r.area_id == 4197 && r.world_state_id == 3710 && r.world_state_value == 1)
        .copied()
        .expect("the Wintergrasp 3710 = 1 row");
    assert_eq!(row.zone_intro_music_id, 0, "the row sets no intro");
    let wg_music = sounds
        .zone_music(row.zone_music_id as u32)
        .expect("ZoneMusic 445");
    let wg_amb = sounds
        .ambience_row(row.sound_ambience_id as u32)
        .expect("SoundAmbience 463");

    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 4197);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        4197
    );
    let slots0 = rig.app.world().resource::<ZoneSoundSlots>().clone();
    let phase = slots0.time_of_day;
    assert_eq!(
        slots0.slots[0].music,
        wg_music.sounds.map(|k| k as i32),
        "the area row carries ZoneMusic 445"
    );
    assert_eq!(
        slots0.slots[0].ambience,
        wg_amb.kits.map(|k| k as i32),
        "the area row carries SoundAmbience 463"
    );
    assert_eq!(slots0.slots[SLOT_WORLD_STATE].music, [-1, -1]);
    let area_mix = crate::sound::zone::zone_sound_mix(rig.app.world()).expect("scheduler");
    assert_eq!(area_mix.0, wg_music.sounds[phase]);
    assert_eq!(area_mix.1, wg_amb.kits[phase]);

    // An init writes 3710 = 1 but does not re-pick: no sound update runs.
    rig.send(SessionEvent::WorldStates {
        scope: Some((571, 4197, 4197)),
        states: vec![(3710, 1)],
    });
    rig.run(2);
    assert_eq!(rig.app.world().resource::<WorldStates>().get(3710), 1);
    assert_eq!(
        rig.app.world().resource::<ZoneSoundSlots>().slots[SLOT_WORLD_STATE].music,
        [-1, -1],
        "SMSG_INIT_WORLD_STATES does not re-pick"
    );
    assert_eq!(
        crate::sound::zone::zone_sound_mix(rig.app.world()),
        Some(area_mix),
        "the scheduler stays on the area's own sound"
    );

    // The update arm re-runs the refresh (`0x4c6710`): slot 1 carries the override row's sounds.
    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(3710, 1)],
    });
    rig.run(2);
    let slots = rig.app.world().resource::<ZoneSoundSlots>().clone();
    assert_eq!(
        slots.slots[SLOT_WORLD_STATE].music,
        wg_music.sounds.map(|k| k as i32)
    );
    assert_eq!(
        slots.slots[SLOT_WORLD_STATE].ambience,
        wg_amb.kits.map(|k| k as i32)
    );
    assert_eq!(
        slots.slots[SLOT_WORLD_STATE].reverb,
        row.sound_provider_preferences_id
    );
    let mix_on = crate::sound::zone::zone_sound_mix(rig.app.world()).expect("scheduler");
    assert_eq!(mix_on.0, wg_music.sounds[phase]);
    assert_eq!(mix_on.1, wg_amb.kits[phase]);

    // 3710 = 0 clears slot 1, and the reverb selector falls to the area's 0.
    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(3710, 0)],
    });
    rig.run(2);
    let slots = rig.app.world().resource::<ZoneSoundSlots>().clone();
    assert_eq!(slots.slots[SLOT_WORLD_STATE].music, [-1, -1]);
    assert_eq!(slots.slots[SLOT_WORLD_STATE].ambience, [-1, -1]);
    assert_eq!(slots.slots[SLOT_WORLD_STATE].reverb, -1);
    assert_eq!(slots.pick_reverb(false), 0);
    assert_eq!(
        crate::sound::zone::zone_sound_mix(rig.app.world()),
        Some(area_mix)
    );

    // Ulduar (area 4273) plays ZoneMusic 522, and 527 while world state 4096 = 1 overrides it.
    let uld_area = sounds.area(4273).expect("Ulduar row");
    assert_eq!(uld_area.intro_sound, 0, "no intro slot");
    let uld_row = overrides
        .rows()
        .iter()
        .find(|r| r.area_id == 4273 && r.world_state_id == 4096 && r.world_state_value == 1)
        .copied()
        .expect("the Ulduar 4096 = 1 row");
    let uld_music = sounds
        .zone_music(uld_area.zone_music)
        .expect("ZoneMusic 522")
        .sounds
        .map(|k| k as i32);
    let uld_override = sounds
        .zone_music(uld_row.zone_music_id as u32)
        .expect("ZoneMusic 527")
        .sounds
        .map(|k| k as i32);
    let uld_amb = sounds
        .ambience_row(uld_area.ambience)
        .expect("Ulduar ambience")
        .kits
        .map(|k| k as i32);
    ground_at(&mut rig, here, 4273);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        4273
    );
    let uld_mix = crate::sound::zone::zone_sound_mix(rig.app.world()).expect("scheduler");
    assert_eq!(uld_mix.0, uld_music[phase] as u32);
    assert_eq!(uld_mix.1, uld_amb[phase] as u32);
    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(4096, 1)],
    });
    rig.run(2);
    let slots = rig.app.world().resource::<ZoneSoundSlots>().clone();
    assert_eq!(
        slots.slots[SLOT_WORLD_STATE].music, uld_override,
        "row 4096 writes ZoneMusic 527 into slot 1"
    );
    let mix_override = crate::sound::zone::zone_sound_mix(rig.app.world()).expect("scheduler");
    assert_eq!(
        mix_override.0, uld_override[phase] as u32,
        "the scheduler switched to ZoneMusic 527's kit without an area change"
    );
    assert_eq!(
        mix_override.1, uld_amb[phase] as u32,
        "the row's zero ambience falls through to the area's"
    );
    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(4096, 0)],
    });
    rig.run(2);
    assert_eq!(
        crate::sound::zone::zone_sound_mix(rig.app.world()),
        Some(uld_mix),
        "4096 = 0 restores the area's ZoneMusic 522 kit"
    );
}

/// Two updates in one frame refresh twice (`0x526a1f`): the first resets the delay (`0x4c8f87`).
#[test]
fn two_world_state_updates_in_one_frame_refresh_twice() {
    use crate::sound::zone_slots::{ZoneSoundSlots, SLOT_WORLD_STATE};
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let sounds = benilla_formats::load_area_sound_catalog(&mut chain).expect("AreaTable audio");
    let uld = sounds.area(4273).expect("Ulduar row");
    let uld_music = sounds
        .zone_music(uld.zone_music)
        .expect("ZoneMusic 522")
        .sounds
        .map(|k| k as i32);
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 4273);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        4273,
        "standing in Ulduar"
    );
    let now = rig
        .app
        .world()
        .resource::<bevy::time::Time>()
        .elapsed_secs_f64();
    let past = if now > 0.1 { now - 0.1 } else { -0.1 };
    {
        let mut slots = rig.app.world_mut().resource_mut::<ZoneSoundSlots>();
        assert_eq!(
            slots.slots[0].music, uld_music,
            "the area row carries ZoneMusic 522"
        );
        let phase = slots.time_of_day;
        // The area's own kit is playing, so the second pass's slot-0 write matches it.
        slots.music_playing = Some(uld_music[phase] as u32);
        slots.next_music_time = past;
    }
    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(4096, 1)],
    });
    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(4096, 0)],
    });
    rig.run(1);
    let slots = rig.app.world().resource::<ZoneSoundSlots>().clone();
    assert_eq!(
        slots.slots[SLOT_WORLD_STATE].music,
        [-1, -1],
        "the second update clears slot 1"
    );
    assert_eq!(
        slots.next_music_time, 0.0,
        "the first update's slot-1 write of ZoneMusic 527 reset the elapsed music delay"
    );
}

/// The zone update runs in the client idle (`0x403352`), ahead of the paint's `OnUpdate`. After a
/// fresh login the client idle (registered at `0x40566e`) runs ahead of the UI idle (registered at
/// the UI init, `0x4055f6`), so the zone event leads the UI idle's unique signals (`0x52b247`); a
/// `/reload` re-registers the UI idle in front (`0x52b043`, `0x4804f0`), and the zone event follows
/// them.
#[test]
fn a_zone_event_leads_on_update_and_trails_the_ui_idle_only_after_a_reload() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &[
        "ZONE_CHANGED_NEW_AREA",
        "ZONE_CHANGED",
        "QUEST_LOG_UPDATE",
        "TICK",
    ];
    let stamp = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.run(
                r#"local f = CreateFrame("Frame")
                   f:SetScript("OnUpdate", function() CHARZ_LOG[#CHARZ_LOG + 1] = "TICK\t\t" end)"#,
            )
        })
        .expect("a VM")
        .expect("the chunk runs");
    };
    let update_into = |rig: &mut Rig, area: u32| {
        let here = feet(rig);
        ground_at(rig, here, area);
        rig.app
            .world_mut()
            .non_send_resource_mut::<crate::ui_host::script::live::UniqueSignals>()
            .unique_signal("QUEST_LOG_UPDATE");
        rig.app
            .world_mut()
            .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
            .0 = 9;
        rig.run(1);
        pin(&rig.take(), events, &[])
    };
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    rig.run(10);
    stamp(&mut rig);
    rig.run(1);
    rig.take();
    assert_eq!(
        update_into(&mut rig, 1519),
        ["ZONE_CHANGED_NEW_AREA", "QUEST_LOG_UPDATE", "TICK"],
        "a fresh login"
    );
    rig.reload();
    rig.run(1);
    stamp(&mut rig);
    rig.run(1);
    rig.take();
    assert_eq!(
        update_into(&mut rig, 12),
        ["QUEST_LOG_UPDATE", "ZONE_CHANGED_NEW_AREA", "TICK"],
        "after a /reload"
    );
    assert_eq!(
        update_into(&mut rig, 9),
        ["QUEST_LOG_UPDATE", "ZONE_CHANGED", "TICK"],
        "a subzone after the /reload"
    );
}

/// The zone and area ids and the zone-text cache are zeroed only by the game shutdown (`0x529160`
/// at `0x52928a`): a `/reload` keeps them, so a subzone step after it is a `ZONE_CHANGED`, and the
/// logout's game destroy clears them, unregistering the sound idles (`0x4c9bf6`, `0x4d276f`) that
/// the world entry registered zone then water (`0x4c9bd7`, `0x4d2747`), water running first.
#[test]
fn a_reload_keeps_the_zone_state_and_a_logout_clears_it_with_the_sound_idles() {
    use crate::game_loop::{IdleHandler, IdleList};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let order = |rig: &Rig| rig.app.world().resource::<IdleList>().order();
    let at = |rig: &Rig, h: IdleHandler| order(rig).iter().position(|&o| o == h);
    let (water, zone) = (
        at(&rig, IdleHandler::WaterSounds).expect("the water sounds' idle"),
        at(&rig, IdleHandler::ZoneSounds).expect("the zone sounds' idle"),
    );
    assert_eq!(
        water + 1,
        zone,
        "water sounds then zone sounds: {:?}",
        order(&rig)
    );
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    rig.run(10);
    rig.take();
    assert_eq!(
        *rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>(),
        crate::game_world::area::ZoneIds {
            zone: 12,
            area: 12,
            wmo_group: 0
        }
    );
    rig.reload();
    rig.run(1);
    rig.take();
    assert_eq!(
        *rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>(),
        crate::game_world::area::ZoneIds {
            zone: 12,
            area: 12,
            wmo_group: 0
        },
        "the reload keeps the ids"
    );
    // Northshire Valley, in Elwynn: the kept cache makes it a subzone step, and the kept zone id
    // selects no map (`0x5204cd`).
    ground_at(&mut rig, here, 9);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    assert_eq!(
        pin(
            &rig.take(),
            &["ZONE_CHANGED_NEW_AREA", "ZONE_CHANGED", "WORLD_MAP_UPDATE"],
            &[]
        ),
        ["ZONE_CHANGED"],
        "a subzone step after the reload, never a new area or a map selection"
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        9
    );
    rig.packets(vec![SessionEvent::LoggedOut], 3);
    assert_eq!(
        *rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>(),
        crate::game_world::area::ZoneIds::default(),
        "the game shutdown zeroes the ids"
    );
    assert_eq!(
        (
            at(&rig, IdleHandler::WaterSounds),
            at(&rig, IdleHandler::ZoneSounds)
        ),
        (None, None),
        "the game destroy unregisters both sound idles"
    );
}

/// The water sounds' idle (`0x4d2390`) tests a `LiquidType` flagged `0x80` with `0x77f090` at the
/// active player's position at its own step (`0x4d24a2`), only for such a liquid (`0x4d2494`): a
/// move made earlier in the frame is read there, never the per-frame claim tracker.
#[test]
fn the_water_sounds_read_inside_at_their_own_step() {
    use benilla_assets::coords::bevy_to_wow;
    use benilla_assets::LiquidTables;
    use benilla_formats::{LiquidTypeRow, LiquidTypes, TerrainLiquid};
    use std::sync::Arc;
    use std::time::Duration;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    // One muted liquid type: flag 0x80 and a sound kit.
    let (liquid_type, kit) = (1, 20);
    let row = LiquidTypeRow {
        flags: 0x80,
        class: 0,
        sound_id: kit,
        light_id: 0,
        vertex_format: None,
        depth_ramp: None,
        sheet: None,
        depth_texture: None,
        sheet_scale: 1.0,
        sheet_rotation: 0.0,
        depth_v_scale: 1.0,
        slide_rates: [0.0; 2],
    };
    rig.app
        .world_mut()
        .insert_resource(LiquidTables(Arc::new(TerrainLiquid::from_types(
            LiquidTypes::from_rows([(liquid_type, row)]),
        ))));
    // Away from the login spot, so the query runs: a building whose floor column spans Bevy +x
    // 5..25 yd from the new spot, the player starting 5 yd short of it.
    let from = rig.app.world().resource::<crate::player::Player>().pos;
    let a = from + bevy::prelude::Vec3::X * 30.0;
    let a_wow = bevy_to_wow(a);
    ground_at(&mut rig, a_wow, 12);
    spawn_building(&mut rig, a + bevy::prelude::Vec3::X * 15.0, 656, 0, 478);
    benilla_world::liquid::spawn_test_liquid_sound(
        rig.app.world_mut(),
        [a_wow[0], a_wow[1], a_wow[2] - 2.0],
        liquid_type,
    );
    // A frame of 1 s: the 500 ms query cadence runs every other frame.
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::from_secs(1),
        ));
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .pos = a;
    let mut frames = 0;
    while crate::sound::liquid_loop_kit(rig.app.world()) != Some(Some(kit)) && frames < 8 {
        rig.run(1);
        frames += 1;
    }
    assert_eq!(
        crate::sound::liquid_loop_kit(rig.app.world()),
        Some(Some(kit)),
        "outdoors the flagged type's loop plays"
    );
    // One frame later the next query is due. The player stood outside the building through that
    // frame's paint, so the per-frame tracker is still None.
    rig.run(1);
    assert!(
        rig.app
            .world()
            .resource::<benilla_world::wmo_portal::CurrentAreaInterior>()
            .0
            .is_none(),
        "the tracker holds the previous frame's outdoor verdict"
    );
    // Move into the building's floor column before the next frame: the idle reads the moved
    // position at its own step, before this frame's paint moves the tracker.
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .pos
        .x += 10.0;
    rig.run(1);
    assert_eq!(
        crate::sound::liquid_loop_kit(rig.app.world()),
        Some(None),
        "inside: the flagged liquid is skipped at the idle's step"
    );
    assert!(
        rig.app
            .world()
            .resource::<benilla_world::wmo_portal::CurrentAreaInterior>()
            .0
            .is_some(),
        "the frame's paint then sees the building under the moved player"
    );
}

/// The water sounds' idle (`0x4d2390`) finds the active player object (`0x4d23cc` ->
/// `0x4d23df`) and reads it for both the liquid query (`0x4d2429` -> `0x77f390` at `0x4d244f`)
/// and the `0x77f090` inside test at `0x4d24a2`: under possession the driven body is the
/// possessed unit (`Embodied`), while the active player stays our own character (`SelfPlayer`).
#[test]
fn the_water_sounds_read_the_active_player_not_the_possessed_unit() {
    use benilla_assets::coords::bevy_to_wow;
    use benilla_assets::LiquidTables;
    use benilla_formats::{LiquidTypeRow, LiquidTypes, TerrainLiquid};
    use std::sync::Arc;
    use std::time::Duration;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let from = rig.app.world().resource::<crate::player::Player>().pos;
    let a = from + bevy::prelude::Vec3::X * 30.0;
    let a_wow = bevy_to_wow(a);
    ground_at(&mut rig, a_wow, 12);
    // Inside the building at `a`: a muted liquid under our own character.
    spawn_building(&mut rig, a, 53, 2, 778);
    let row = |flags: u32, kit: u32| LiquidTypeRow {
        flags,
        class: 0,
        sound_id: kit,
        light_id: 0,
        vertex_format: None,
        depth_ramp: None,
        sheet: None,
        depth_texture: None,
        sheet_scale: 1.0,
        sheet_rotation: 0.0,
        depth_v_scale: 1.0,
        slide_rates: [0.0; 2],
    };
    benilla_world::liquid::spawn_test_liquid_sound(
        rig.app.world_mut(),
        [a_wow[0], a_wow[1], a_wow[2] - 2.0],
        1,
    );
    // 200 yd away: an unmuted liquid next to the possessed unit, outside the building.
    let b = a + bevy::prelude::Vec3::X * 200.0;
    let b_wow = bevy_to_wow(b);
    benilla_world::liquid::spawn_test_liquid_sound(
        rig.app.world_mut(),
        [b_wow[0], b_wow[1], b_wow[2] - 2.0],
        2,
    );
    let me = {
        let world = rig.app.world_mut();
        let me = world
            .query_filtered::<bevy::prelude::Entity, bevy::prelude::With<benilla_session::net::SelfPlayer>>()
            .iter(world)
            .next()
            .expect("our player entity");
        world
            .entity_mut(me)
            .get_mut::<bevy::prelude::Transform>()
            .expect("our player's pose")
            .translation = a;
        world.resource_mut::<crate::player::Player>().pos = a;
        me
    };
    // A possessed unit takes the reins (`Embodied`) at `b`.
    let boar = rig
        .app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(0xBB),
            bevy::prelude::Transform::from_translation(b),
            crate::net::RemoteMotion::for_test(0.0, 0.0),
        ))
        .id();
    rig.app
        .world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(0xBB, boar);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .foreign_mover = Some(0xBB);
    rig.run(2);
    assert!(
        rig.app
            .world()
            .entity(boar)
            .contains::<benilla_session::net::Embodied>(),
        "the possessed unit is the driven body"
    );
    assert!(
        !rig.app
            .world()
            .entity(me)
            .contains::<benilla_session::net::Embodied>(),
        "our own body is not"
    );
    rig.app
        .world_mut()
        .insert_resource(LiquidTables(Arc::new(TerrainLiquid::from_types(
            LiquidTypes::from_rows([(1, row(0x80, 20)), (2, row(0, 30))]),
        ))));
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::from_secs(1),
        ));
    rig.run(4);
    assert_eq!(
        crate::sound::liquid_loop_kit(rig.app.world()),
        Some(None),
        "our own character is inside over the muted liquid; the possessed unit's liquid is out of reach"
    );
}

/// The no-WMO zone step `0x78eeb0` sends `CMSG_ZONEUPDATE` (`0x78ee30`) with the zone id when
/// its (zone, leaf area, map) keys changed (`0x78eec3`-`0x78eedb`, sent at `0x78f00f`), skips a
/// zero zone id (`0x78ee3b`), and the WMO step `0x78ec70` never sends it.
#[test]
fn the_no_wmo_zone_step_reports_the_zone_to_the_server() {
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let updates = |rx: &crossbeam_channel::Receiver<ClientCommand>| -> Vec<u32> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::ZoneReport { zone_id } => Some(zone_id),
                _ => None,
            })
            .collect()
    };
    rig.run(2);
    rig.take();
    let _ = updates(&rx);
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    assert_eq!(
        updates(&rx),
        [12],
        "the first outdoor zone reports its zone id"
    );
    rig.run(10);
    assert_eq!(
        updates(&rx),
        Vec::<u32>::new(),
        "unchanged keys send nothing"
    );
    ground_at(&mut rig, here, 1519);
    rig.run(10);
    assert_eq!(
        updates(&rx),
        [1519],
        "a moved outdoor area reports the new zone"
    );
    // Inside the inn's WMO (group 777 has no WMOAreaTable row, so the leaf falls to the terrain
    // area) the WMO step `0x78ec70` never sends.
    spawn_building(
        &mut rig,
        benilla_assets::coords::wow_to_bevy(here),
        53,
        2,
        777,
    );
    rig.run(10);
    assert_eq!(updates(&rx), Vec::<u32>::new(), "the WMO step never sends");
    rig.take();
    ground_at(&mut rig, here, 9);
    rig.run(10);
    assert_eq!(
        updates(&rx),
        Vec::<u32>::new(),
        "an indoor area change never sends"
    );
}

/// `0x78ec70`'s key check (`0x78eca3`-`0x78ecca`, `[ebp+0x1c]` against `0xadf318`): the area-id
/// slot is the leaf area id only for raw group index 0; a nonzero group index overwrites it at
/// `0x7a161f`-`0x7a1629`, so a leaf change under that group returns zero at `0x78eccd` and skips
/// the feedback.
#[test]
fn an_indoor_area_change_in_the_same_wmo_group_runs_the_zone_step() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let cat = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
    // WMO 53 name set 2: the whole-WMO row is Lion's Pride Inn.
    assert!(cat.default_row(53, 2).is_some());
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    let here_bevy = benilla_assets::coords::wow_to_bevy(here);
    ground_at(&mut rig, here, 12);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    rig.take();
    // The inn's building at our spot: a group id with no WMOAreaTable row (777), so the leaf
    // area id stays the terrain chunk's.
    spawn_building(&mut rig, here_bevy, 53, 2, 777);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let inside = rig.take();
    assert_eq!(
        pin(
            &inside,
            &[
                "ZONE_CHANGED_NEW_AREA",
                "ZONE_CHANGED",
                "ZONE_CHANGED_INDOORS"
            ],
            &[]
        ),
        ["ZONE_CHANGED_INDOORS"],
        "the inn's row names the indoor zone"
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        12
    );
    // Same WMO group, same terrain height, a new leaf area: Stormwind City (1519) instead of
    // Elwynn Forest (12).
    ground_at(&mut rig, here, 1519);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let changed = rig.take();
    assert_eq!(
        pin(
            &changed,
            &[
                "ZONE_CHANGED_NEW_AREA",
                "ZONE_CHANGED",
                "ZONE_CHANGED_INDOORS"
            ],
            &[]
        ),
        ["ZONE_CHANGED_NEW_AREA"],
        "the leaf area id keys the WMO step for group 0"
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .zone,
        1519
    );

    // A group past index 0 overwrites the area-id slot with its raw index: group 0 carries no
    // faces and group 1 floors the column, so the hit group's raw index is 1.
    let old: Vec<_> = {
        let world = rig.app.world_mut();
        let mut q = world.query_filtered::<
            bevy::prelude::Entity,
            bevy::prelude::With<benilla_world::wmo_portal::WmoPortalInstance>,
        >();
        q.iter(world).collect()
    };
    for e in old {
        rig.app.world_mut().despawn(e);
    }
    ground_at(&mut rig, here, 12);
    spawn_building_groups(&mut rig, here_bevy, 53, 2, &[(0, 0, false), (0, 777, true)]);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let entered = rig.take();
    assert_eq!(
        pin(
            &entered,
            &[
                "ZONE_CHANGED_NEW_AREA",
                "ZONE_CHANGED",
                "ZONE_CHANGED_INDOORS"
            ],
            &[]
        ),
        ["ZONE_CHANGED_NEW_AREA"],
        "the group-1 inn enters from Stormwind City"
    );
    assert_eq!(
        *rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>(),
        crate::game_world::area::ZoneIds {
            zone: 12,
            area: 12,
            wmo_group: 777
        },
        "the group-1 step's ids"
    );
    // Same WMO and group 1, a new leaf area: the area-id slot holds the raw index 1, so the keys
    // do not change, the step returns zero and the feedback and ids stay put.
    ground_at(&mut rig, here, 1519);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let changed = rig.take();
    assert_eq!(
        pin(
            &changed,
            &[
                "ZONE_CHANGED_NEW_AREA",
                "ZONE_CHANGED",
                "ZONE_CHANGED_INDOORS"
            ],
            &[]
        ),
        Vec::<String>::new(),
        "the raw group index 1 hides the leaf change"
    );
    assert_eq!(
        *rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>(),
        crate::game_world::area::ZoneIds {
            zone: 12,
            area: 12,
            wmo_group: 777
        },
        "the skipped step writes no ids"
    );
}

/// `0x78f0ec` -> `0x77f160` -> `0x7a18d0`: a WMO group under the probe is the claim whether or
/// not it is exterior; the skip of an exterior group (`0x8`) on a def flagged `0x400` at
/// `0x7a1923`-`0x7a1942` does not apply to benilla's static placements. An exterior group
/// therefore takes the WMO step `0x78ec70` and never sends `CMSG_ZONEUPDATE`; the leaf-only
/// no-WMO step `0x78eeb0` would have reported the leaf change.
#[test]
fn an_exterior_group_takes_the_wmo_step_and_sends_no_zone_report() {
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let updates = |rx: &crossbeam_channel::Receiver<ClientCommand>| -> Vec<u32> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::ZoneReport { zone_id } => Some(zone_id),
                _ => None,
            })
            .collect()
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    let _ = updates(&rx);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    let _ = updates(&rx);
    // An exterior-group building over the player: the WMO step claims it.
    let here_bevy = benilla_assets::coords::wow_to_bevy(here);
    spawn_building_groups(&mut rig, here_bevy, 4242, 0, &[(0x8, 777, true)]);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let _ = rig.take();
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .wmo_group,
        777,
        "the exterior group took the WMO step"
    );
    // A leaf change under the same exterior group (raw index 0, so the leaf keys the step) still
    // runs the WMO step, which never sends CMSG_ZONEUPDATE.
    ground_at(&mut rig, here, 9);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "ZONE_CHANGED_NEW_AREA",
                "ZONE_CHANGED",
                "ZONE_CHANGED_INDOORS"
            ],
            &[]
        ),
        ["ZONE_CHANGED"],
        "the leaf change under the exterior group steps the zone"
    );
    assert_eq!(
        updates(&rx),
        Vec::<u32>::new(),
        "the WMO step never sends CMSG_ZONEUPDATE"
    );
}

/// `0x71b7f0` -> `0x77fbf0` on the active player's map entity reads the entity's link list:
/// `IsIndoors` and `IsOutdoors` follow the player's link claim as soon as a building arrives or
/// the body moves, not only at the zone step's ten-call cadence.
#[test]
fn the_player_place_reads_the_live_link_before_the_zone_step() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    let here = feet(&rig);
    let here_bevy = benilla_assets::coords::wow_to_bevy(here);
    ground_at(&mut rig, here, 12);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(1);
    assert!(
        !rig.app
            .world()
            .resource::<crate::game_world::area::PlayerPlace>()
            .indoors
    );
    assert_eq!(
        eval_now::<Option<f64>>(&mut rig, "return IsOutdoors()"),
        Some(1.0)
    );
    assert_eq!(
        eval_now::<Option<f64>>(&mut rig, "return IsIndoors()"),
        None
    );
    // An interior building appears over the player: the next frame's live link cast turns the
    // place indoors, with no zone update due (counter 1 of 10).
    spawn_building(&mut rig, here_bevy, 656, 0, 478);
    rig.run(1);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneUpdateCounter>()
            .0,
        2,
        "no zone step ran"
    );
    assert!(
        rig.app
            .world()
            .resource::<crate::game_world::area::PlayerPlace>()
            .indoors,
        "the interior group is live indoors before the zone step"
    );
    assert_eq!(
        eval_now::<Option<f64>>(&mut rig, "return IsIndoors()"),
        Some(1.0)
    );
    assert_eq!(
        eval_now::<Option<f64>>(&mut rig, "return IsOutdoors()"),
        None
    );
    // An exterior group: outdoors again while the link still claims it.
    let old: Vec<_> = {
        let world = rig.app.world_mut();
        let mut q = world.query_filtered::<
            bevy::prelude::Entity,
            bevy::prelude::With<benilla_world::wmo_portal::WmoPortalInstance>,
        >();
        q.iter(world).collect()
    };
    for e in old {
        rig.app.world_mut().despawn(e);
    }
    spawn_building_groups(&mut rig, here_bevy, 4242, 0, &[(0x8, 777, true)]);
    rig.run(1);
    assert!(
        !rig.app
            .world()
            .resource::<crate::game_world::area::PlayerPlace>()
            .indoors
    );
    assert_eq!(
        eval_now::<Option<f64>>(&mut rig, "return IsOutdoors()"),
        Some(1.0)
    );
}

/// `0x77fbf0` walks the link list the player's map entity holds, which `0x780240` rebuilds
/// (`0x7a1bc0` at `0x7804e9`) on a pose move and `0x7a1e90` rebuilds whenever the list is empty
/// (`0x7a204b`-`0x7a2054`, calling `0x7a1bc0` at `0x7a2057`), so a building that leaves re-casts
/// on the next tick, and an arriving building empties the lists its group's box overlaps
/// (`0x7b6110` calls `0x7c1f20` at `0x7b63ae`), so it re-casts too. Benilla keys the re-test on
/// the placement spawn epoch, which moves on every placement spawn, handoff and release. A standing player
/// with no placement change casts nothing; a move or a placement change re-casts.
#[test]
fn the_player_place_casts_on_a_move_or_a_placement_change() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    move_in_idle_plugin(&mut rig);
    rig.run(2);
    rig.take();
    let here = feet(&rig);
    let here_bevy = benilla_assets::coords::wow_to_bevy(here);
    ground_at(&mut rig, here, 12);
    rig.run(1);
    let indoors = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::game_world::area::PlayerPlace>()
            .indoors
    };
    assert!(!indoors(&rig));
    // A raw placement over the standing player with no placement change: the stored link list is
    // not rebuilt, so the place stays outdoors.
    let (handle, claimed) = spawn_building_raw(&mut rig, here_bevy, 656, 0, 478);
    rig.run(1);
    assert!(
        !indoors(&rig),
        "a standing player casts no link without a placement change"
    );
    // Moving the player re-casts (`0x780240` relinks the entity on a pose move).
    rig.app.world_mut().resource_mut::<MoveInIdle>().0 =
        Some(here_bevy + bevy::prelude::Vec3::X * 0.5);
    rig.run(1);
    assert!(
        indoors(&rig),
        "the moved player re-cast into the interior group"
    );
    // The claimed building leaves while its model stays resident: the placement change re-casts
    // on the next tick, as the empty-list relink does (`0x7a204b`-`0x7a2057`).
    rig.app.world_mut().despawn(claimed);
    note_placement(&mut rig);
    rig.run(1);
    assert!(
        !indoors(&rig),
        "the claimed building leaving re-casts with no residency change"
    );
    // A second copy of the resident model arrives over the standing player: the residency set is
    // unchanged. Its arrival empties the player's link list (`0x7c1f20` at `0x7b63ae`), so it
    // re-casts.
    let copy = spawn_instance(&mut rig, here_bevy, handle.clone(), 0, 1);
    note_placement(&mut rig);
    rig.run(1);
    assert!(
        indoors(&rig),
        "a second copy of a resident model re-casts on its arrival"
    );
    // The player's copy leaves while another copy of the same model stays: the placement change
    // re-casts again with the residency set still unchanged.
    let _far = spawn_instance(
        &mut rig,
        here_bevy + bevy::prelude::Vec3::X * 100.0,
        handle.clone(),
        0,
        1,
    );
    rig.app.world_mut().despawn(copy);
    note_placement(&mut rig);
    rig.run(1);
    assert!(
        !indoors(&rig),
        "the player's copy leaving re-casts while another copy of the model stays"
    );
}

/// `0x78f1dd`: once the step's key gate passes (`0x78f16d`/`0x78f16f`), 12340 always calls the
/// zone feedback `0x5204c0`, which ends in the full usable update (`0x5206d9` -> `0x53cf10`,
/// `SPELL_UPDATE_USABLE`), even when the step fires no zone event: a new WMO group whose naming
/// leaves the outdoor texts unchanged still refreshes the usable caches.
#[test]
fn a_passed_zone_step_refreshes_the_usable_caches_without_an_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 12);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    rig.take();
    // A frame with no zone update due: the baseline usable events this frame fires on its own.
    rig.run(1);
    let idle = pin(&rig.take(), &["SPELL_UPDATE_USABLE"], &[]).len();
    // A building whose WMO has no WMOAreaTable rows and whose interior leaves the texts as
    // they are: no zone event, no minimap change, only the WMO step's keys.
    spawn_building(
        &mut rig,
        benilla_assets::coords::wow_to_bevy(here),
        4242,
        0,
        777,
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "ZONE_CHANGED_NEW_AREA",
                "ZONE_CHANGED",
                "ZONE_CHANGED_INDOORS"
            ],
            &[]
        ),
        Vec::<String>::new(),
        "no zone event fires: the texts are unchanged"
    );
    assert!(
        pin(&seen, &["SPELL_UPDATE_USABLE"], &[]).len() > idle,
        "the passed step runs the full usable update"
    );
}

/// The `[day, night]` kits of the `WorldStateZoneSounds.dbc` row on `(state, value)` and its areas.
fn world_state_music(
    sounds: &benilla_formats::AreaSoundCatalog,
    rows: &benilla_formats::WorldStateZoneSoundsCatalog,
    state: i32,
    value: i32,
    area_id: i32,
    wmo_area_id: i32,
) -> [i32; 2] {
    let row = rows
        .rows()
        .iter()
        .find(|r| {
            r.world_state_id == state
                && r.world_state_value == value
                && r.area_id == area_id
                && r.wmo_area_id == wmo_area_id
        })
        .unwrap_or_else(|| panic!("row {state} = {value} on {area_id}/{wmo_area_id}"));
    let music = sounds
        .zone_music(row.zone_music_id as u32)
        .expect("the row's ZoneMusic");
    music.sounds.map(|k| k as i32)
}

/// An unset state reads 0 (`0x548d31`), an update re-picks (`0x526a1f`) and an init does not.
#[test]
fn quel_danas_music_follows_world_state_3426_on_updates_and_not_on_an_init() {
    use crate::sound::zone_slots::{ZoneSoundSlots, SLOT_WORLD_STATE};
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let sounds = benilla_formats::load_area_sound_catalog(&mut chain).expect("AreaTable audio");
    let rows =
        benilla_formats::load_world_state_zone_sounds(&mut chain).expect("WorldStateZoneSounds");
    let music = |value| world_state_music(&sounds, &rows, 3426, value, 4080, 0);
    let (m0, m1, m2) = (music(0), music(1), music(2));
    assert!(m0 != m1 && m1 != m2 && m0 != m2, "three distinct tracks");
    let isle = sounds.area(4080).expect("Isle of Quel'Danas");
    assert_eq!(isle.intro_sound, 0, "no area intro outranks slot 1");
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 4080);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .area,
        4080
    );
    let slot1 =
        |rig: &Rig| rig.app.world().resource::<ZoneSoundSlots>().slots[SLOT_WORLD_STATE].music;
    let phase = rig.app.world().resource::<ZoneSoundSlots>().time_of_day;
    let mix = |rig: &Rig| {
        crate::sound::zone::zone_sound_mix(rig.app.world())
            .expect("scheduler")
            .0 as i32
    };
    assert_eq!(
        slot1(&rig),
        m0,
        "the zone step picks the unset state's 0 row"
    );
    assert_eq!(mix(&rig), m0[phase]);

    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(3426, 2)],
    });
    rig.run(2);
    assert_eq!(slot1(&rig), m2, "an update re-picks");
    assert_eq!(mix(&rig), m2[phase]);

    rig.send(SessionEvent::WorldStates {
        scope: Some((530, 4080, 4080)),
        states: vec![(3426, 1)],
    });
    rig.run(2);
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::world_state::WorldStates>()
            .get(3426),
        1
    );
    assert_eq!(
        slot1(&rig),
        m2,
        "an init writes the table and picks nothing"
    );
    assert_eq!(mix(&rig), m2[phase]);

    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(9999, 7)],
    });
    rig.run(2);
    assert_eq!(
        slot1(&rig),
        m1,
        "any update picks from the table the init wrote"
    );
    assert_eq!(mix(&rig), m1[phase]);
}

/// An indoor group's row picks the override (`0x4cbeb2`) at the step and on an update (`0x4c67e9`).
#[test]
fn an_indoor_group_row_picks_the_music_at_the_wmo_step_and_on_an_update() {
    use crate::sound::zone_slots::{ZoneSoundSlots, SLOT_WORLD_STATE};
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("chain");
    let sounds = benilla_formats::load_area_sound_catalog(&mut chain).expect("AreaTable audio");
    let wmo = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
    let rows =
        benilla_formats::load_world_state_zone_sounds(&mut chain).expect("WorldStateZoneSounds");
    let group_row = wmo.group_row(4468, 0, 22066).expect("WMOAreaTable 40329");
    assert_eq!(group_row.id, 40329);
    assert_eq!(group_row.intro_sound, 0, "no WMO intro outranks slot 1");
    let music = |value| world_state_music(&sounds, &rows, 3426, value, 0, 40329);
    let (m0, m1, m2) = (music(0), music(1), music(2));
    assert!(m0 != m1 && m1 != m2 && m0 != m2, "three distinct tracks");
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    super::input_characterization_tests::uncovered(&mut rig);
    let here = feet(&rig);
    ground_at(&mut rig, here, 4080);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 0;
    rig.run(10);
    let slot1 =
        |rig: &Rig| rig.app.world().resource::<ZoneSoundSlots>().slots[SLOT_WORLD_STATE].music;
    assert_eq!(
        slot1(&rig),
        m0,
        "outdoors the zone's 0 row plays the same track"
    );
    // An init moves the state to 2 without a pick, so only the WMO step can pick its row.
    rig.send(SessionEvent::WorldStates {
        scope: Some((530, 4080, 4080)),
        states: vec![(3426, 2)],
    });
    rig.run(2);
    assert_eq!(slot1(&rig), m0, "the init picks nothing");
    let here_bevy = benilla_assets::coords::wow_to_bevy(here);
    spawn_building(&mut rig, here_bevy, 4468, 0, 22066);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let slots = rig.app.world().resource::<ZoneSoundSlots>().clone();
    assert!(slots.indoors, "the interior group claims the player");
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::game_world::area::ZoneIds>()
            .wmo_group,
        22066
    );
    assert_eq!(
        slots.slots[SLOT_WORLD_STATE].music, m2,
        "the WMO step picks the group's 2 row"
    );
    rig.send(SessionEvent::WorldStates {
        scope: None,
        states: vec![(3426, 1)],
    });
    rig.run(2);
    let slots = rig.app.world().resource::<ZoneSoundSlots>().clone();
    assert!(slots.indoors);
    assert_eq!(
        slots.slots[SLOT_WORLD_STATE].music, m1,
        "the update re-picks indoors"
    );
    assert_eq!(
        crate::sound::zone::zone_sound_mix(rig.app.world())
            .expect("scheduler")
            .0 as i32,
        m1[slots.time_of_day]
    );
}
