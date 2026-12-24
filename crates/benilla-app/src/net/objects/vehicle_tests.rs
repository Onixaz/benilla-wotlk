//! Monster moves and objects leaving view against a vehicle's seats, through the packet handlers:
//! the voluntary-exit byte, our own unit taken off, a whole move held for the vehicle's anim, and a
//! vehicle gone from under its passenger.

use crate::creature_anim::move_flags::MoveFlags;
use benilla_formats::{VehicleRec, VehicleSeatRec};
use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_HEALTH};
use benilla_protocol::wire::Vector3d;
use benilla_protocol::{
    EntityKind, MonsterMoveFacing, MoveSpeeds, MoverState, ObjectFields, RelayVerb, SessionEvent,
    TransportPose,
};
use bevy::prelude::*;
use std::sync::Arc;

use crate::net::{GuidIndex, SelfGuid, Spline};
use crate::transport::TransportRider;
use crate::vehicle::{Passenger, TransitWait, VehicleTables, SEATED};

const ME: u64 = 0x0000_0000_0000_0007;
const MOB: u64 = 0xF130_0000_1234_0001;
const CART: u64 = 0xF150_0000_0000_0010;

fn create(guid: u64, kind: EntityKind, position: [f32; 3], vehicle: Option<u32>) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: None,
        position,
        orientation: 0.0,
        scale: 1.0,
        speeds: Some(MoveSpeeds {
            walk: 2.5,
            run: 7.0,
            ..Default::default()
        }),
        mover: Some(MoverState {
            flags: MoveFlags::empty(),
            pitch: 0.0,
            flags2: 0,
        }),
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: vehicle.map(|id| (id, 0.0)),
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(&[
            (
                FIELD_OBJECT_TYPE,
                if kind == EntityKind::Player {
                    0x19
                } else {
                    0x9
                },
            ),
            (FIELD_UNIT_HEALTH, 100),
        ])
        .into_created(match kind {
            EntityKind::Player => benilla_protocol::messages::ObjectType::Player,
            _ => benilla_protocol::messages::ObjectType::Unit,
        }),
    }
}

/// A 10 yd path of `guid` from `x`, aboard the cart's seat 0 or on the ground.
fn path(guid: u64, aboard: bool, x: f32, exit_voluntary: bool) -> SessionEvent {
    let (start, end) = ([x, 0.0, 0.0], [x + 10.0, 0.0, 0.0]);
    SessionEvent::MonsterMove {
        guid,
        transport: aboard.then_some(CART),
        seat: if aboard { 0 } else { -1 },
        exit_voluntary,
        start,
        spline_id: 9,
        path: vec![start, end],
        facing: MonsterMoveFacing::None,
        stop: false,
        duration_ms: 60_000,
        flying: false,
        run_mode: true,
        arc: None,
        facing_fixed: false,
        falling: false,
        animation: None,
        cycle: None,
        spline_flags: 0,
        waypoints: vec![end],
    }
}

/// Us, a creature and a vehicle whose seat 0 is `seat`.
fn world(seat: VehicleSeatRec) -> App {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let w = app.world_mut();
    let mut tables = w.resource_mut::<VehicleTables>();
    let mut catalog = (*tables.catalog).clone();
    catalog.seats.insert(7, VehicleSeatRec { id: 7, ..seat });
    catalog.vehicles.insert(
        36,
        VehicleRec {
            id: 36,
            seat_ids: [7, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        },
    );
    tables.catalog = Arc::new(catalog);
    w.resource_mut::<SelfGuid>().0 = Some(ME);
    send(
        w,
        vec![
            create(ME, EntityKind::Player, [0.0; 3], None),
            create(MOB, EntityKind::Unit, [3.0, 0.0, 0.0], None),
            create(CART, EntityKind::Unit, [5.0, 0.0, 0.0], Some(36)),
        ],
    );
    app
}

fn send(world: &mut World, events: Vec<SessionEvent>) {
    crate::net::handlers::dispatch(world, events);
}

fn entity(world: &World, guid: u64) -> Entity {
    world.resource::<GuidIndex>().0[&guid]
}

fn state(world: &World, guid: u64) -> u8 {
    world
        .get::<Passenger>(entity(world, guid))
        .map_or(0, |p| p.state)
}

fn aboard(world: &World, guid: u64) -> bool {
    world.get::<TransportRider>(entity(world, guid)).is_some()
}

fn spline_start(world: &World, guid: u64) -> Option<f32> {
    Some(world.get::<Spline>(entity(world, guid))?.points.first()?[0])
}

/// A seat whose exit animates under `flag`.
fn exit_seat(flag: u32) -> VehicleSeatRec {
    VehicleSeatRec {
        flags: flag,
        exit_speed: 2.0,
        ..Default::default()
    }
}

/// The move's byte picks the exit's flag: `0x8` for the unit's own exit, else `0x8000`
/// (`0x74bb60`).
#[test]
fn the_moves_byte_picks_which_exit_the_seat_animates() {
    for (flag, voluntary, left_in) in [
        (0x8, true, 5),
        (0x8, false, 0),
        (0x8000, true, 0),
        (0x8000, false, 5),
    ] {
        let mut app = world(exit_seat(flag));
        let w = app.world_mut();
        send(w, vec![path(MOB, true, 0.0, false)]);
        assert_eq!(state(w, MOB), SEATED);
        send(w, vec![path(MOB, false, 8.0, voluntary)]);
        assert_eq!(state(w, MOB), left_in, "flag {flag:#x}, byte {voluntary}");
    }
}

/// The byte picks the vehicle's own exit anim the same way: `0x40000` for the unit's own exit, else
/// `0x80000` (`0x74bcb0`); each move writes the flag afresh.
#[test]
fn the_moves_byte_picks_which_exit_the_vehicle_animates() {
    for (flag, voluntary, waits) in [
        (0x4_0000, true, true),
        (0x4_0000, false, false),
        (0x8_0000, true, false),
        (0x8_0000, false, true),
    ] {
        let mut app = world(VehicleSeatRec {
            flags: flag,
            vehicle_anims: [-1, 107, -1],
            ..Default::default()
        });
        let w = app.world_mut();
        model(w);
        send(w, vec![path(MOB, true, 0.0, !voluntary)]);
        send(w, vec![path(MOB, false, 8.0, voluntary)]);
        assert_eq!(
            w.get::<TransitWait>(entity(w, MOB)).is_some(),
            waits,
            "flag {flag:#x}, byte {voluntary}"
        );
    }
}

/// A path to the ground on our own seated unit takes it off the vehicle, the exit's motion begun in
/// the packet's turn (`0x73c926`).
#[test]
fn a_server_path_takes_our_own_unit_off_its_seat() {
    let mut app = world(exit_seat(0x8));
    let w = app.world_mut();
    let me = entity(w, ME);
    w.entity_mut(me).insert(TransportRider {
        transport_guid: CART,
        local_pos: [0.0; 3],
        local_orientation: 0.0,
        seat: 0,
    });
    send(w, vec![path(ME, false, 8.0, true)]);
    assert!(!aboard(w, ME));
    assert_eq!(state(w, ME), 5);
    assert_eq!(spline_start(w, ME), Some(8.0), "the path itself runs");
}

/// A vehicle leaving view with a passenger that stays: off the transport, its exit from the seat
/// row it kept; a destroyed one's alike.
#[test]
fn a_vehicle_gone_takes_its_passenger_off_on_the_row_it_kept() {
    for (flag, left_in) in [(0x8000, 5), (0, 0)] {
        for gone in [
            SessionEvent::ObjectsRemoved(vec![CART]),
            SessionEvent::ObjectDestroyed(CART),
        ] {
            let mut app = world(exit_seat(flag));
            let w = app.world_mut();
            send(w, vec![path(MOB, true, 0.0, false)]);
            send(w, vec![gone.clone()]);
            assert!(!aboard(w, MOB), "{gone:?}");
            assert_eq!(state(w, MOB), left_in, "{gone:?}, flag {flag:#x}");
        }
    }
}

/// Gives the vehicle a model, which a wait needs to play on.
fn model(w: &mut World) {
    let cart = entity(w, CART);
    w.entity_mut(cart).insert(benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: Vec::new(),
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    });
}

/// A seat the vehicle animates its boarding for.
fn waiting_seat() -> VehicleSeatRec {
    VehicleSeatRec {
        flags: 0x40_0000 | 0x800_0000,
        vehicle_anims: [112, -1, -1],
        vehicle_enter_anim_delay: 2.0,
        ..Default::default()
    }
}

/// A monster move is held whole for the vehicle's anim, its path with its transport; a second drops
/// the first, and the wait's end runs the one held (`0x74c040`, `0x747990`).
#[test]
fn a_monster_move_is_held_whole_and_the_next_replaces_it() {
    let mut app = world(waiting_seat());
    let w = app.world_mut();
    model(w);
    send(w, vec![path(MOB, true, 1.0, false)]);
    let mob = entity(w, MOB);
    assert!(w.get::<TransitWait>(mob).is_some());
    assert!(!aboard(w, MOB), "the transport waits");
    assert!(w.get::<Spline>(mob).is_none(), "so does the path");
    send(w, vec![path(MOB, true, 2.0, false)]);
    assert!(w.get::<TransitWait>(mob).is_some(), "held afresh");
    crate::vehicle::flush_transit_wait(w, mob);
    assert!(w.get::<TransitWait>(mob).is_none());
    assert_eq!(state(w, MOB), SEATED);
    assert_eq!(spline_start(w, MOB), Some(2.0), "the second move ran");
    // A move that waits for nothing drops the one held too.
    send(w, vec![path(MOB, false, 3.0, false)]);
    send(w, vec![path(MOB, true, 4.0, false)]);
    assert!(w.get::<TransitWait>(mob).is_some());
    send(w, vec![path(MOB, false, 5.0, false)]);
    assert!(w.get::<TransitWait>(mob).is_none());
    assert!(!aboard(w, MOB));
    assert_eq!(spline_start(w, MOB), Some(5.0));
}

/// A vehicle with no model to play the anim holds nothing (`0x756ca0`).
#[test]
fn a_vehicle_that_cannot_play_the_anim_holds_nothing() {
    let mut app = world(waiting_seat());
    let w = app.world_mut();
    send(w, vec![path(MOB, true, 1.0, false)]);
    assert!(w.get::<TransitWait>(entity(w, MOB)).is_none());
    assert_eq!(state(w, MOB), SEATED);
}

/// Only a monster move waits: a relayed move onto the same seat boards at once.
#[test]
fn a_relayed_move_boards_without_waiting() {
    let mut app = world(waiting_seat());
    let w = app.world_mut();
    model(w);
    send(
        w,
        vec![SessionEvent::UnitMove {
            guid: MOB,
            position: [5.0, 0.0, 0.0],
            orientation: 0.0,
            flags: MoveFlags::empty(),
            pitch: 0.0,
            time: 1_000,
            verb: RelayVerb::Pose,
            fall_time: 0,
            jump: None,
            transport: Some(TransportPose {
                guid: CART,
                pos: Vector3d {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                orientation: 0.0,
                seat: 0,
            }),
            flags2: 0,
            spline_elevation: 0.0,
        }],
    );
    assert!(w.get::<TransitWait>(entity(w, MOB)).is_none());
    assert_eq!(state(w, MOB), SEATED);
}

/// A monster move naming a transport not held is dropped whole, its path with its seat
/// (`0x6ec43d`, `0x73c93b`).
#[test]
fn a_move_onto_a_transport_not_held_is_dropped() {
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    send(w, vec![SessionEvent::ObjectsRemoved(vec![CART])]);
    send(w, vec![path(MOB, true, 1.0, false)]);
    assert!(!aboard(w, MOB));
    assert!(w.get::<Spline>(entity(w, MOB)).is_none(), "nor its path");
}

/// A server move onto a seat or off one tells the server of the unit we drive's change at once,
/// where it stands on the new transport in its tail (`0x6f0cd7`); another unit's tells nothing.
#[test]
fn a_seat_change_of_our_own_unit_is_told_as_it_is_made() {
    use crate::net::{ClientCommand, MoveKind, NetCommands};
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let (tx, rx) = crossbeam_channel::unbounded();
    w.insert_resource(NetCommands(tx));
    w.init_resource::<crate::player::Player>();
    let me = entity(w, ME);
    w.entity_mut(me).insert(crate::net::Embodied);
    let told = |rx: &crossbeam_channel::Receiver<ClientCommand>| -> Vec<Option<TransportPose>> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::Move {
                    kind: MoveKind::ChangeTransport,
                    transport,
                    ..
                } => Some(transport),
                _ => None,
            })
            .collect()
    };
    send(w, vec![path(MOB, true, 0.0, false)]);
    assert!(told(&rx).is_empty(), "not ours");
    send(w, vec![path(ME, true, 0.0, false)]);
    let on = told(&rx);
    let [Some(tail)] = on.as_slice() else {
        panic!("one change onto the seat: {on:?}");
    };
    assert_eq!((tail.guid, tail.seat), (CART, 0));
    // We stood at the origin, the cart at 5 yd.
    assert!((tail.pos.x + 5.0).abs() < 1.0e-4, "{tail:?}");
    send(w, vec![path(ME, false, 8.0, false)]);
    let off = told(&rx);
    assert!(matches!(off.as_slice(), [None]), "one change off: {off:?}");
}

/// A seat's enter takes no path, its end forced (`0x6eb688`, `0x6f11e9`): the unit we drive is on
/// the seat as the move is read and owes it back there, with the seat's tail (`0x6eae70`).
#[test]
fn a_seat_s_enter_is_over_as_it_is_read() {
    use crate::net::{ClientCommand, NetCommands};
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let (tx, rx) = crossbeam_channel::unbounded();
    w.insert_resource(NetCommands(tx));
    w.init_resource::<crate::player::Player>();
    let me = entity(w, ME);
    w.entity_mut(me).insert(crate::net::Embodied);
    let done = |rx: &crossbeam_channel::Receiver<ClientCommand>| -> Vec<_> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::MoveSplineDone {
                    spline_id,
                    transport,
                    ..
                } => Some((spline_id, transport.map(|t| (t.guid, t.seat)))),
                _ => None,
            })
            .collect()
    };
    let enter = |guid| {
        let mut ev = path(guid, true, 0.0, false);
        if let SessionEvent::MonsterMove { spline_flags, .. } = &mut ev {
            *spline_flags = 0x80_0000;
        }
        ev
    };
    send(w, vec![enter(MOB)]);
    assert!(done(&rx).is_empty(), "not the mover's");
    send(w, vec![enter(ME)]);
    assert_eq!(done(&rx), [(9, Some((CART, 0)))]);
    for guid in [MOB, ME] {
        let e = entity(w, guid);
        assert!(w.get::<Spline>(e).is_none());
        let rider = w.get::<TransportRider>(e).expect("aboard");
        assert_eq!(rider.local_pos, [10.0, 0.0, 0.0], "at the path's end");
    }
}

/// A vehicle losing its vehicle data puts its passengers off first (`0x757bbc`).
#[test]
fn a_vehicle_losing_its_data_puts_its_passengers_off() {
    let mut app = world(exit_seat(0x8000));
    let w = app.world_mut();
    send(w, vec![path(MOB, true, 0.0, false)]);
    assert_eq!(state(w, MOB), SEATED);
    send(
        w,
        vec![SessionEvent::PlayerVehicleData {
            guid: CART,
            vehicle_id: 0,
        }],
    );
    assert!(!aboard(w, MOB));
    assert_eq!(state(w, MOB), 5, "its exit from the row it kept");
    assert!(w.get::<crate::vehicle::Vehicle>(entity(w, CART)).is_none());
}
