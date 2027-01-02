//! Monster moves and objects leaving view against a vehicle's seats, through the packet handlers:
//! the voluntary-exit byte, our own unit taken off, a whole move held for the vehicle's anim, and a
//! vehicle gone from under its passenger.

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_formats::{VehicleRec, VehicleSeatRec};
use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_HEALTH};
use benilla_protocol::wire::Vector3d;
use benilla_protocol::{
    EntityKind, MonsterMoveFacing, MoveSpeeds, MoverState, ObjectFields, RelayVerb, SessionEvent,
    TransportPose,
};
use bevy::prelude::*;
use std::sync::Arc;

use crate::game_world::transport::TransportRider;
use crate::net::Spline;
use crate::units::vehicle::{Passenger, TransitWait, VehicleTables, SEATED};
use benilla_session::net::{GuidIndex, SelfGuid};

const ME: u64 = 0x0000_0000_0000_0007;
pub(super) const MOB: u64 = 0xF130_0000_1234_0001;
pub(super) const CART: u64 = 0xF150_0000_0000_0010;
pub(super) const BOAT: u64 = 0x1FC0_0000_0000_0020;

pub(super) fn create(
    guid: u64,
    kind: EntityKind,
    position: [f32; 3],
    vehicle: Option<u32>,
) -> SessionEvent {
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

/// `ev`, its end forced as a seat's enter or exit is (`0x6eb688`).
fn forced(mut ev: SessionEvent) -> SessionEvent {
    if let SessionEvent::MonsterMove { spline_flags, .. } = &mut ev {
        *spline_flags = 0x80_0000;
    }
    ev
}

/// A relayed move of `guid` at `x`, off any transport, on its way forward.
fn relayed(guid: u64, x: f32, time: u32) -> SessionEvent {
    SessionEvent::UnitMove {
        guid,
        position: [x, 0.0, 0.0],
        orientation: 0.0,
        flags: crate::units::creature_anim::move_flags::FORWARD,
        pitch: 0.0,
        time,
        verb: RelayVerb::Pose,
        fall_time: 0,
        jump: None,
        transport: None,
        flags2: 0,
        spline_elevation: 0.0,
    }
}

/// Us, a creature and a vehicle whose seat 0 is `seat`.
pub(super) fn world(seat: VehicleSeatRec) -> App {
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

pub(super) fn send(world: &mut World, events: Vec<SessionEvent>) {
    crate::net::handlers::dispatch(world, events);
}

pub(super) fn entity(world: &World, guid: u64) -> Entity {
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
pub(super) fn exit_seat(flag: u32) -> VehicleSeatRec {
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

/// Gives the vehicle a built model, which a wait plays on at once.
fn model(w: &mut World) {
    let cart = entity(w, CART);
    let anims = benilla_assets::ModelAnimations {
        clips: Vec::new(),
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    w.entity_mut(cart)
        .insert((anims, crate::units::entities::VisualAttached));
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
    crate::units::vehicle::flush_transit_wait(w, mob);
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

/// A built vehicle with no model to play the anim holds nothing (`0x756ca0`).
#[test]
fn a_vehicle_that_cannot_play_the_anim_holds_nothing() {
    let mut app = world(waiting_seat());
    let w = app.world_mut();
    let cart = entity(w, CART);
    w.entity_mut(cart)
        .insert(crate::units::entities::VisualAttached);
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
                time: Default::default(),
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
    use benilla_session::net::{ClientCommand, MoveKind, NetCommands};
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let (tx, rx) = crossbeam_channel::unbounded();
    w.insert_resource(NetCommands(tx));
    w.init_resource::<crate::player::Player>();
    let me = entity(w, ME);
    w.entity_mut(me).insert(benilla_session::net::Embodied);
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
    // The seat's path still runs, which lets no such change through (`0x71ef4b`, `0x9904e0`).
    send(w, vec![path(ME, false, 8.0, false)]);
    assert!(told(&rx).is_empty(), "refused under a path");
    // Seated with no path, the change off is told.
    send(w, vec![forced(path(ME, true, 0.0, false))]);
    rx.try_iter().count();
    send(w, vec![path(ME, false, 8.0, false)]);
    let off = told(&rx);
    assert!(matches!(off.as_slice(), [None]), "one change off: {off:?}");
}

/// A seat's enter takes no path, its end forced (`0x6eb688`, `0x6f11e9`): the unit we drive is on
/// the seat as the move is read and owes it back there, with the seat's tail (`0x6eae70`).
#[test]
fn a_seat_s_enter_is_over_as_it_is_read() {
    use benilla_session::net::{ClientCommand, NetCommands};
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let (tx, rx) = crossbeam_channel::unbounded();
    w.insert_resource(NetCommands(tx));
    w.init_resource::<crate::player::Player>();
    let me = entity(w, ME);
    w.entity_mut(me).insert(benilla_session::net::Embodied);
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
    let enter = |guid| forced(path(guid, true, 0.0, false));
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
    assert!(w
        .get::<crate::units::vehicle::Vehicle>(entity(w, CART))
        .is_none());
}

/// A monster move flushes its unit's queue ahead of itself (`0x73c90b`): a move relayed before it,
/// still waiting for its time, neither takes the unit off the seat it boards nor puts it back on
/// the one it leaves.
#[test]
fn a_boarding_runs_the_moves_relayed_before_it_first() {
    use crate::net::RemoteMotion;
    for rooted in [false, true] {
        let mut app = world(exit_seat(0));
        let w = app.world_mut();
        let e = entity(w, MOB);
        send(w, vec![relayed(MOB, 3.0, 1_000), relayed(MOB, 4.0, 9_000)]);
        w.flush();
        let queued = |w: &World| w.get::<RemoteMotion>(e).map(|rm| rm.pending.len());
        assert_eq!(queued(w), Some(1), "one waits for its time");
        if rooted {
            let mut word = crate::net::UnitMoveModes::default();
            word.set(benilla_protocol::SplineMode::Root, true);
            w.entity_mut(e).insert(word);
        }
        send(w, vec![forced(path(MOB, true, 0.0, false))]);
        assert_eq!((aboard(w, MOB), queued(w)), (true, None), "{rooted}");
        send(w, vec![relayed(MOB, 5.0, 9_100), relayed(MOB, 6.0, 19_000)]);
        send(w, vec![forced(path(MOB, false, 8.0, false))]);
        assert_eq!((aboard(w, MOB), queued(w)), (false, None), "{rooted}");
    }
}

/// Where `e` is drawn along x.
fn drawn_x(w: &World, e: Entity) -> f32 {
    let t = w.get::<Transform>(e).expect("held");
    benilla_assets::coords::bevy_to_wow(t.translation)[0]
}

/// One held for the vehicle's anim flushes the queue as it begins to wait (`0x74c08a`): the unit
/// stands where the last queued status says (`0x6ed718`), halted, and none relayed while it waits
/// moves it (`0x6ef8b5`). One onto a transport not held is not written (`0x6ea9d0`).
#[test]
fn a_held_move_runs_the_moves_relayed_before_it() {
    use crate::net::{RemoteBody, RemoteMotion};
    let mut app = world(waiting_seat());
    let w = app.world_mut();
    model(w);
    let e = entity(w, MOB);
    let gone = Some(0xF150_0000_0000_0099);
    send(
        w,
        vec![
            relayed(MOB, 3.0, 1_000),
            relayed(MOB, 3.5, 8_000),
            relayed(MOB, 4.0, 9_000),
            posed(relayed(MOB, 50.0, 9_500), 0.0, MoveFlags::empty(), gone),
        ],
    );
    w.flush();
    send(w, vec![path(MOB, true, 0.0, false)]);
    let stands = |w: &World| {
        assert!(w.get::<TransitWait>(e).is_some());
        assert!(w.get::<RemoteMotion>(e).expect("kept").pending.is_empty());
        let block = w.get::<RemoteBody>(e).expect("kept").block;
        assert_eq!(block.flags & benilla_movement::flags::MOVING, 0);
        assert_eq!((block.position.x, drawn_x(w, e)), (4.0, 4.0));
        let shown = w.get::<RemoteMotion>(e).expect("kept").flags;
        assert!(!shown.intersects(crate::units::creature_anim::move_flags::ANY_MOVE));
        assert!(!aboard(w, MOB));
    };
    stands(w);
    send(w, vec![relayed(MOB, 5.0, 9_100), relayed(MOB, 6.0, 19_000)]);
    stands(w);
}

/// `ev`, a relayed move, facing `yaw` with `more` flags, at its place aboard `on`: a boat's deck, or
/// a vehicle's seat 0.
fn posed(mut ev: SessionEvent, yaw: f32, more: MoveFlags, on: Option<u64>) -> SessionEvent {
    if let SessionEvent::UnitMove {
        position,
        orientation,
        flags,
        transport,
        ..
    } = &mut ev
    {
        *orientation = yaw;
        *flags |= more;
        *transport = on.map(|guid| TransportPose {
            guid,
            pos: Vector3d {
                x: position[0],
                y: 0.0,
                z: 0.0,
            },
            orientation: yaw,
            seat: if guid == BOAT { -1 } else { 0 },
            time: Default::default(),
        });
    }
    ev
}

/// A stop of `guid` at `x`, with no facing.
fn stop(guid: u64, x: f32) -> SessionEvent {
    let mut ev = path(guid, false, x, false);
    if let SessionEvent::MonsterMove {
        stop,
        path,
        waypoints,
        duration_ms,
        ..
    } = &mut ev
    {
        (*stop, *duration_ms) = (true, 0);
        path.clear();
        waypoints.clear();
    }
    ev
}

/// Where `e` is drawn, and faced as it is.
fn drawn(w: &World, e: Entity) -> (f32, f32) {
    let t = w.get::<Transform>(e).expect("held");
    (drawn_x(w, e), t.rotation.to_euler(EulerRot::YXZ).0)
}

/// A move that runs at once reads its unit where, faced as and with what the last status queued
/// ahead of it leaves (`0x6ea9f0`, `0x6ed871`): a stop within a yard of there (`0x73ca13`) moves it
/// no more.
#[test]
fn a_move_that_runs_at_once_starts_from_the_moves_relayed_before_it() {
    use crate::units::creature_anim::move_flags as f;
    for aboard_first in [false, true] {
        let mut app = world(exit_seat(0));
        let w = app.world_mut();
        let e = entity(w, MOB);
        let on = aboard_first.then_some(CART);
        let none = MoveFlags::empty();
        send(
            w,
            vec![
                posed(relayed(MOB, 3.0, 1_000), 0.0, none, on),
                posed(
                    relayed(MOB, 30.0, 9_000),
                    1.2,
                    f::STRAFE_LEFT | f::LEFT,
                    None,
                ),
            ],
        );
        w.flush();
        assert_eq!(aboard(w, MOB), aboard_first);
        send(w, vec![stop(MOB, 30.5)]);
        let (x, yaw) = drawn(w, e);
        assert!(!aboard(w, MOB));
        assert_eq!(x, 30.0, "{aboard_first}");
        assert!((yaw - 1.2).abs() < 1.0e-5, "{yaw}, {aboard_first}");
        let body = w.get::<crate::net::UnitBody>(e).expect("given one");
        assert_eq!(body.block.position.x, 30.0);
        let moves = benilla_movement::flags::MOVING | f::LEFT.bits();
        assert_eq!(body.block.flags & moves, 0, "halted");
        step(w);
        assert_eq!(drawn_x(w, e), 30.0, "and stays");
    }
}

/// A status that keeps its unit's path is taken as it arrives, no seat change of it animated, and
/// none is queued (`0x6eb775`); the path's next step has the unit back on it (`0x6e9470`). A move
/// reads it where either left it.
#[test]
fn a_status_on_a_path_is_taken_as_it_arrives() {
    use crate::units::creature_anim::move_flags as f;
    for (stepped, at) in [(false, 40.0), (true, 3.0)] {
        let mut app = world(exit_seat(0));
        let w = app.world_mut();
        let e = entity(w, MOB);
        send(w, vec![path(MOB, false, 3.0, false)]);
        let kept = |x, time| posed(relayed(MOB, x, time), 0.0, f::SPLINE_ENABLED, None);
        send(w, vec![kept(30.0, 1_000), kept(40.0, 9_000)]);
        w.flush();
        let queue = &w.get::<crate::net::RemoteMotion>(e).expect("one").pending;
        assert!(queue.is_empty());
        assert_eq!(drawn_x(w, e), 40.0);
        if stepped {
            w.run_system_cached(crate::net::motion::sample_splines)
                .expect("runs");
            assert!((drawn_x(w, e) - 3.0).abs() < 0.4, "its path goes on");
        }
        send(w, vec![stop(MOB, at + 0.5)]);
        step(w);
        assert!((drawn_x(w, e) - at).abs() < 0.4, "{}", drawn_x(w, e));
    }
}

/// A seat a monster move gave its unit has a path, over as it was read, so the first status after it
/// is taken as it arrives, with no cue (`0x6eb775`, `0x6eb939`); a unit with none since its create
/// has its first queued, and cued (`0x6eb8e0`, `0x6f07c1`).
#[test]
fn a_first_status_animates_its_seat_change_only_with_no_path_before_it() {
    for seated in [false, true] {
        let mut app = world(VehicleSeatRec {
            flags: 0x1 | 0x8000,
            enter_speed: 2.0,
            exit_speed: 2.0,
            ..Default::default()
        });
        let w = app.world_mut();
        if seated {
            send(w, vec![forced(path(MOB, true, 0.0, false))]);
            send(w, vec![relayed(MOB, 30.0, 1_000)]);
            assert_eq!((aboard(w, MOB), state(w, MOB)), (false, 0));
        } else {
            let on = posed(
                relayed(MOB, 1.0, 1_000),
                0.0,
                MoveFlags::empty(),
                Some(CART),
            );
            send(w, vec![on]);
            assert_eq!((aboard(w, MOB), state(w, MOB)), (true, 2));
        }
    }
}

/// A move off a boat's deck starts from where, and faced as, the last status queued on it leaves its
/// unit there (`0x6ea9f0`, `0x98c730`).
#[test]
fn a_move_off_a_deck_starts_from_the_moves_relayed_on_it() {
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    let at = benilla_assets::coords::wow_to_bevy([100.0, 0.0, 0.0]);
    let boat = w
        .spawn((
            Transform::from_translation(at),
            crate::game_world::transport::Transport::parked(),
        ))
        .id();
    w.resource_mut::<GuidIndex>().0.insert(BOAT, boat);
    let none = MoveFlags::empty();
    send(
        w,
        vec![
            posed(relayed(MOB, 2.0, 1_000), 0.0, none, Some(BOAT)),
            posed(relayed(MOB, 6.0, 9_000), 1.2, none, Some(BOAT)),
        ],
    );
    w.flush();
    assert!(aboard(w, MOB));
    send(w, vec![stop(MOB, 106.5)]);
    assert!(!aboard(w, MOB));
    let (x, yaw) = drawn(w, e);
    assert!((x - 106.0).abs() < 1.0e-3, "{x}");
    assert!((yaw - 1.2).abs() < 1.0e-5, "{yaw}");
}

/// A unit boarding with no facing of its own turns the one the last queued status gave it into the
/// vehicle's frame (`0x6ec661`).
#[test]
fn a_boarding_takes_the_facing_of_the_moves_relayed_before_it() {
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    let cart = entity(w, CART);
    w.get_mut::<Transform>(cart).expect("held").rotation = Quat::from_rotation_y(0.5);
    let none = MoveFlags::empty();
    send(
        w,
        vec![
            posed(relayed(MOB, 3.0, 1_000), 0.0, none, None),
            posed(relayed(MOB, 4.0, 9_000), 1.2, none, None),
        ],
    );
    w.flush();
    send(w, vec![forced(path(MOB, true, 0.0, false))]);
    let turned = w
        .get::<TransportRider>(e)
        .expect("aboard")
        .local_orientation;
    assert!((turned - 0.7).abs() < 1.0e-5, "{turned}");
}

/// A queued status that changes the seat animates it ahead of a move that runs at once
/// (`0x73c8ee`), and not ahead of one that is held (`0x74c08a`). That one asks again of the seat it
/// leaves its unit on, and off any it runs now (`0x74c0be`, `0x74c0cd`).
#[test]
fn a_flushed_seat_change_animates_only_ahead_of_a_move_that_runs_at_once() {
    for held in [false, true] {
        let mut app = world(VehicleSeatRec {
            flags: 0x8000 | if held { 0x8_0000 } else { 0 },
            vehicle_anims: [-1, 107, -1],
            ..exit_seat(0)
        });
        let w = app.world_mut();
        if held {
            model(w);
        }
        let e = entity(w, MOB);
        let none = MoveFlags::empty();
        send(
            w,
            vec![
                posed(relayed(MOB, 1.0, 1_000), 0.0, none, Some(CART)),
                relayed(MOB, 30.0, 9_000),
            ],
        );
        w.flush();
        assert_eq!(state(w, MOB), SEATED);
        send(w, vec![path(MOB, false, 40.0, false)]);
        assert!(w.get::<TransitWait>(e).is_none() && !aboard(w, MOB));
        assert_eq!(state(w, MOB), if held { 0 } else { 5 });
        assert_eq!(spline_start(w, MOB), Some(40.0), "on its path");
    }
}

/// A held move whose flush seats its unit where it boards itself waits all the same: only the first
/// asking looks at the ride held (`0x74bcc2`, `0x74be10`).
#[test]
fn a_held_boarding_waits_with_its_unit_flushed_onto_the_seat() {
    let mut app = world(waiting_seat());
    let w = app.world_mut();
    model(w);
    let none = MoveFlags::empty();
    send(
        w,
        vec![
            relayed(MOB, 3.0, 1_000),
            posed(relayed(MOB, 1.0, 9_000), 0.0, none, Some(CART)),
        ],
    );
    w.flush();
    assert!(!aboard(w, MOB));
    send(w, vec![path(MOB, true, 0.0, false)]);
    assert!(aboard(w, MOB));
    assert!(w.get::<TransitWait>(entity(w, MOB)).is_some());
    // Another there finds it aboard, and drops the wait.
    send(w, vec![path(MOB, true, 0.0, false)]);
    assert!(w.get::<TransitWait>(entity(w, MOB)).is_none());
}

/// A queued teleport animates its change of seat by its own second word, `0x2000` (`0x6ecf95`), and
/// takes the cue from the move that flushed it (`0x6ecfc5`).
#[test]
fn a_teleport_animates_its_seat_change_by_its_own_word() {
    let mut none = MoveFlags::empty();
    let mut teleport = |x, on, word| {
        let mut ev = posed(relayed(MOB, x, 9_000), 0.0, std::mem::take(&mut none), on);
        if let SessionEvent::UnitMove { verb, flags2, .. } = &mut ev {
            (*verb, *flags2) = (RelayVerb::Teleport, word);
        }
        ev
    };
    // Taken off by the teleport, or by the move behind it.
    for (queued, left_in) in [
        (teleport(30.0, None, 0), 0),
        (teleport(30.0, None, 0x2000), 5),
        (teleport(1.0, Some(CART), 0x2000), 0),
    ] {
        let mut app = world(exit_seat(0x8000));
        let w = app.world_mut();
        let on = posed(
            relayed(MOB, 1.0, 1_000),
            0.0,
            MoveFlags::empty(),
            Some(CART),
        );
        send(w, vec![on, queued]);
        w.flush();
        assert_eq!(state(w, MOB), SEATED);
        send(w, vec![path(MOB, false, 40.0, false)]);
        assert_eq!((aboard(w, MOB), state(w, MOB)), (false, left_in));
    }
    // One naming a transport not held is refused (`0x6ec447`), but the status the flush writes
    // behind it takes the unit off its own (`0x6ed718`, `0x6ea378`).
    let mut app = world(exit_seat(0x8000));
    let w = app.world_mut();
    let on = posed(
        relayed(MOB, 1.0, 1_000),
        0.0,
        MoveFlags::empty(),
        Some(CART),
    );
    send(w, vec![on, teleport(30.0, Some(0xF150_0000_0000_0099), 0)]);
    w.flush();
    crate::net::flush_relay(w, entity(w, MOB), false);
    assert!(!aboard(w, MOB));
    assert_eq!(drawn_x(w, entity(w, MOB)), 6.0, "where the cart carried it");
}

/// A flush that seats its unit leaves it where the seat is, which a move off it starts from
/// (`0x98c730`).
#[test]
fn a_move_off_a_seat_its_flush_took_starts_from_that_seat() {
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    let none = MoveFlags::empty();
    send(
        w,
        vec![
            relayed(MOB, 30.0, 1_000),
            posed(relayed(MOB, 1.0, 9_000), 0.0, none, Some(CART)),
        ],
    );
    w.flush();
    send(w, vec![stop(MOB, 6.5)]);
    step(w);
    assert!(!aboard(w, MOB));
    assert_eq!(drawn_x(w, e), 6.0, "the cart's place and its own there");
}

/// A relayed passenger whose transport is taken from it, by a flushed status naming one not held
/// (`0x6ea378`) or by its vehicle going (`0x7576e0`), stands where that carried it, in its body too.
#[test]
fn a_relayed_passenger_left_with_no_vehicle_stands_where_it_was_carried() {
    use crate::net::RemoteBody;
    let none = MoveFlags::empty();
    for gone in [false, true] {
        let mut app = world(exit_seat(0));
        let w = app.world_mut();
        let e = entity(w, MOB);
        w.get_mut::<Transform>(entity(w, CART))
            .expect("held")
            .rotation = Quat::from_rotation_y(0.5);
        send(
            w,
            vec![posed(relayed(MOB, 0.0, 1_000), 0.7, none, Some(CART))],
        );
        w.flush();
        assert!(aboard(w, MOB));
        if gone {
            send(w, vec![SessionEvent::ObjectsRemoved(vec![CART])]);
        } else {
            let unheld = Some(0xF150_0000_0000_0099);
            send(w, vec![posed(relayed(MOB, 50.0, 9_000), 0.0, none, unheld)]);
            crate::net::flush_relay(w, e, false);
        }
        assert!(!aboard(w, MOB));
        for _ in 0..2 {
            w.run_system_cached(crate::net::motion::move_remote_units)
                .expect("runs");
        }
        assert_eq!(drawn_x(w, e), 5.0, "{gone}");
        let block = w.get::<RemoteBody>(e).expect("kept").block;
        assert_eq!((block.transport, block.position.x), (0, 5.0));
        assert!((block.facing - 1.2).abs() < 1.0e-5, "{}", block.facing);
    }
}

/// The body left on a unit its relays no longer move, as one we drive, does not place it when its
/// vehicle goes.
#[test]
fn a_stale_body_does_not_place_a_unit_its_vehicle_leaves() {
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    let none = MoveFlags::empty();
    send(
        w,
        vec![posed(relayed(MOB, 0.0, 1_000), 0.0, none, Some(CART))],
    );
    w.flush();
    w.entity_mut(e).remove::<crate::net::RemoteMotion>();
    let at = benilla_assets::coords::wow_to_bevy([9.0, 0.0, 0.0]);
    w.get_mut::<Transform>(e).expect("held").translation = at;
    send(w, vec![SessionEvent::ObjectsRemoved(vec![CART])]);
    assert!(!aboard(w, MOB));
    assert_eq!(drawn_x(w, e), 9.0);
}

/// A status writes the movement facing alone (`0x6eaa02`): the strafing body it finds eased out
/// stays so, and no frame shows it at its aim, nor does a flush.
#[test]
fn a_status_leaves_a_strafing_body_turned() {
    use crate::units::creature_anim::move_flags as f;
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    let strafes = |x, time| posed(relayed(MOB, x, time), 1.0, f::STRAFE_LEFT, None);
    send(w, vec![strafes(3.0, 1_000)]);
    w.flush();
    let frame = |w: &mut World| {
        let d = std::time::Duration::from_millis(50);
        w.resource_mut::<Time>().advance_by(d);
        w.resource_mut::<Time<Real>>().advance_by(d);
        w.run_system_cached(crate::net::motion::move_remote_units)
            .expect("runs");
        drawn(w, e).1
    };
    let mut eased = 1.0;
    for _ in 0..8 {
        eased = frame(w);
    }
    assert!((eased - 1.0).abs() > 0.5, "{eased}");
    send(w, vec![strafes(4.0, 1_400)]);
    for _ in 0..4 {
        let yaw = frame(w);
        assert!((yaw - eased).abs() < 0.1, "{yaw} after {eased}");
    }
    let queue = &w.get::<crate::net::RemoteMotion>(e).expect("one").pending;
    assert!(queue.is_empty(), "taken");
    send(w, vec![strafes(5.0, 9_000)]);
    let before = drawn(w, e).1;
    crate::net::flush_relay(w, e, false);
    assert_eq!(drawn(w, e), (5.0, before));
}

/// A finished walk faces its unit as it ends (`0x6eb0b0`), so a move behind it faces it last.
#[test]
fn a_move_behind_a_finished_walk_faces_its_unit_last() {
    use crate::net::{DisplayFacing, WalkEndFacing};
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    w.entity_mut(e).insert((
        DisplayFacing::standing(0.0),
        WalkEndFacing(MonsterMoveFacing::Angle(2.5)),
    ));
    let mut turn = forced(path(MOB, false, 3.0, false));
    if let SessionEvent::MonsterMove { facing, .. } = &mut turn {
        *facing = MonsterMoveFacing::Angle(1.0);
    }
    send(w, vec![turn]);
    w.run_system_cached(crate::net::apply_walk_end_facing)
        .expect("runs");
    let raw = w.get::<DisplayFacing>(e).and_then(DisplayFacing::raw);
    assert_eq!(raw, Some(1.0));
}

/// A unit turned on a boat's deck boards from the facing it shows, counted once (`0x748b7b`): its
/// drawn one has the deck's in it already, and only a vehicle's passenger is read through its ride.
#[test]
fn a_boarding_from_a_deck_starts_from_the_facing_drawn() {
    use crate::net::DisplayFacing;
    let mut app = world(VehicleSeatRec {
        flags: 0x1,
        enter_speed: 2.0,
        ..Default::default()
    });
    let w = app.world_mut();
    let e = entity(w, MOB);
    let boat = w
        .spawn(Transform::from_rotation(Quat::from_rotation_y(0.5)))
        .id();
    w.resource_mut::<GuidIndex>().0.insert(BOAT, boat);
    w.get_mut::<Transform>(e).expect("held").rotation = Quat::from_rotation_y(2.0);
    w.entity_mut(e).insert(DisplayFacing::standing(2.0));
    let ride = |transport_guid, seat| TransportRider {
        transport_guid,
        local_pos: [0.0; 3],
        local_orientation: 0.3,
        seat,
    };
    crate::units::vehicle::set_ride(w, e, Some(ride(BOAT, -1)), false);
    let deck = w.get::<DisplayFacing>(e).and_then(DisplayFacing::deck);
    assert!((deck.expect("on it") - 1.5).abs() < 1.0e-5, "{deck:?}");
    crate::units::vehicle::set_ride(w, e, Some(ride(CART, 0)), true);
    assert_eq!(state(w, MOB), 2);
    let from = w
        .get::<crate::units::vehicle::Transit>(e)
        .expect("animated")
        .facing;
    assert!((from - 2.0).abs() < 1.0e-5, "{from}");
}

/// A relayed status off a seat stands its unit where it says, written after the transport's change
/// (`0x6ea9f0`), not where its vehicle carried it: one flushed, one its queue runs, and one taken as
/// it arrives on a path.
#[test]
fn a_status_off_a_seat_stands_its_unit_where_it_says() {
    use crate::units::creature_anim::move_flags as f;
    for (flushed, on_path) in [(true, false), (false, false), (false, true)] {
        let mut app = world(exit_seat(0));
        let w = app.world_mut();
        let e = entity(w, MOB);
        let still = |x, time, keeps, on| {
            let mut ev = posed(relayed(MOB, x, time), 0.0, MoveFlags::empty(), on);
            if let SessionEvent::UnitMove { flags, .. } = &mut ev {
                *flags = keeps;
            }
            ev
        };
        let keeps = if on_path {
            send(w, vec![forced(path(MOB, true, 0.0, false))]);
            f::SPLINE_ENABLED
        } else {
            MoveFlags::empty()
        };
        send(w, vec![still(1.0, 1_000, keeps, Some(CART))]);
        w.flush();
        assert!(aboard(w, MOB));
        send(w, vec![still(30.0, 1_500, MoveFlags::empty(), None)]);
        if flushed {
            crate::net::flush_relay(w, e, false);
        }
        for _ in 0..4 {
            let d = std::time::Duration::from_millis(400);
            w.resource_mut::<Time<Real>>().advance_by(d);
            w.run_system_cached(crate::net::motion::move_remote_units)
                .expect("runs");
        }
        assert!(!aboard(w, MOB));
        assert_eq!(drawn_x(w, e), 30.0, "{flushed}, {on_path}");
    }
}

/// A relayed flyer left with no path keeps the word its relays gave it, which a path's install
/// leaves standing (`0x6eb680`).
#[test]
fn a_relayed_flyer_left_with_no_path_still_flies() {
    use crate::units::creature_anim::move_flags as f;
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    let mut flying = relayed(MOB, 3.0, 1_000);
    if let SessionEvent::UnitMove { flags, .. } = &mut flying {
        *flags = f::FORWARD | f::CAN_FLY | f::FLYING;
    }
    send(w, vec![flying]);
    w.flush();
    send(w, vec![forced(path(MOB, false, 3.0, false))]);
    assert!(w.get::<crate::net::RemoteMotion>(e).is_none());
    let word = w.get::<crate::net::UnitMoveModes>(e).expect("a word").0;
    assert_eq!(word, f::CAN_FLY | f::FLYING);
}

/// The bodies' step, twice: its first run only takes the clock.
fn step(w: &mut World) {
    for _ in 0..2 {
        w.run_system_cached(crate::net::motion::move_spline_units)
            .expect("runs");
    }
}

/// A move off a vehicle takes the unit off its transport first, then faces it as the move says
/// (`0x73c926`, `0x73d218`) and puts it at its end (`0x6f11e9`), wherever it moved before it boarded.
#[test]
fn a_unit_put_off_a_seat_ends_where_and_as_its_move_says() {
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    let place = |w: &World| {
        let t = w.get::<Transform>(e).expect("held");
        let [x, y, _] = benilla_assets::coords::bevy_to_wow(t.translation);
        ([x, y], t.rotation.to_euler(EulerRot::YXZ).0)
    };
    // It moved in view before it boarded, so its body has drawn it elsewhere.
    send(w, vec![forced(path(MOB, false, 20.0, false))]);
    step(w);
    assert_eq!(place(w).0, [30.0, 0.0]);
    send(w, vec![forced(path(MOB, true, 0.0, false))]);
    // Its place on the cart, which the seat carries it to.
    w.get_mut::<Transform>(e).expect("held").translation =
        benilla_assets::coords::wow_to_bevy([15.0, 0.0, 0.0]);
    step(w);
    assert_eq!(place(w).0, [15.0, 0.0], "its seat's, not its body's");
    let mut off = forced(path(MOB, false, 40.0, false));
    if let SessionEvent::MonsterMove { facing, .. } = &mut off {
        *facing = MonsterMoveFacing::Angle(1.5);
    }
    send(w, vec![off]);
    step(w);
    let (at, yaw) = place(w);
    assert_eq!(at, [50.0, 0.0]);
    assert!((yaw - 1.5).abs() < 1.0e-5, "{yaw}");
}

/// A vehicle destroyed while an exit waits for its anim runs that exit first, and then finds the
/// unit off it: placed no more, though the mover tells of the change twice (`0x6ec514`-`0x6ec524`).
/// One out of range takes the unit off first and runs the exit with the rest of the removals
/// (`0x74b2e7`, `0x749aa8`), a change it finds made.
#[test]
fn a_held_exit_run_as_its_vehicle_goes_keeps_its_end() {
    // From the seat, then from the exit's end (`0x6f11ff`, ahead of `0x6f0cd7`).
    let (seat, end) = ((false, 0.0, 0.0), (false, 50.0, 1.5));
    held_exit_as(SessionEvent::ObjectDestroyed(CART), &[seat, end]);
    held_exit_as(SessionEvent::ObjectsRemoved(vec![CART]), &[seat]);
}

fn held_exit_as(gone: SessionEvent, tells: &[(bool, f32, f32)]) {
    use benilla_session::net::{ClientCommand, MoveKind, NetCommands};
    let mut app = world(VehicleSeatRec {
        flags: 0x8_0000,
        vehicle_anims: [-1, 107, -1],
        ..Default::default()
    });
    let w = app.world_mut();
    model(w);
    let (tx, rx) = crossbeam_channel::unbounded();
    w.insert_resource(NetCommands(tx));
    let mut player = crate::player::Player::default();
    player.active = true;
    w.insert_resource(player);
    let me = entity(w, ME);
    w.entity_mut(me).insert(benilla_session::net::Embodied);
    let off = |guid| {
        let mut ev = forced(path(guid, false, 40.0, false));
        if let SessionEvent::MonsterMove { facing, .. } = &mut ev {
            *facing = MonsterMoveFacing::Angle(1.5);
        }
        ev
    };
    for guid in [MOB, ME] {
        send(w, vec![forced(path(guid, true, 0.0, false))]);
        send(w, vec![off(guid)]);
        assert!(w.get::<TransitWait>(entity(w, guid)).is_some());
    }
    rx.try_iter().count();
    send(w, vec![gone]);
    step(w);
    let mob = w.get::<Transform>(entity(w, MOB)).expect("held");
    let [x, y, _] = benilla_assets::coords::bevy_to_wow(mob.translation);
    let yaw = mob.rotation.to_euler(EulerRot::YXZ).0;
    assert_eq!([x, y], [50.0, 0.0], "the exit's end, not the seat");
    assert!((yaw - 1.5).abs() < 1.0e-5, "{yaw}");
    let told: Vec<_> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::Move {
                kind: MoveKind::ChangeTransport,
                transport,
                pos,
                orientation,
                ..
            } => Some((transport.is_some(), pos[0], orientation)),
            _ => None,
        })
        .collect();
    assert_eq!(told, tells);
}

/// The facing a unit shows turns into its transport's frame and out of it (`0x6ec5b4`,
/// `0x6ec6bf`), and a move's own facing sets the movement facing alone (`0x6ee510`): the unit turns
/// to it from there. An animated exit starts from the facing shown (`0x748b7b`), and keeps the one on
/// the seat (`0x748b8f`).
#[test]
fn a_unit_boarding_and_leaving_turns_to_its_moves_facing() {
    use crate::net::DisplayFacing;
    let mut app = world(exit_seat(0x8000));
    let w = app.world_mut();
    let e = entity(w, MOB);
    let cart = entity(w, CART);
    w.get_mut::<Transform>(cart).expect("held").rotation = Quat::from_rotation_y(0.5);
    w.get_mut::<Transform>(e).expect("held").rotation = Quat::from_rotation_y(2.0);
    w.entity_mut(e).insert(DisplayFacing::standing(2.0));
    let faced = |mut ev: SessionEvent, yaw: f32| {
        if let SessionEvent::MonsterMove { facing, .. } = &mut ev {
            *facing = MonsterMoveFacing::Angle(yaw);
        }
        ev
    };
    let near = |a: f32, b: f32| assert!((a - b).abs() < 1.0e-5, "{a}, not {b}");
    send(w, vec![faced(forced(path(MOB, true, 0.0, false)), 0.0)]);
    let shown = |w: &World| w.get::<DisplayFacing>(e).expect("kept").deck();
    near(shown(w).expect("in the cart's frame"), 1.5);
    let local = w
        .get::<TransportRider>(e)
        .expect("aboard")
        .local_orientation;
    near(local, 0.0);
    send(w, vec![faced(forced(path(MOB, false, 40.0, false)), 1.0)]);
    assert_eq!(shown(w), None);
    near(
        w.get::<DisplayFacing>(e)
            .and_then(DisplayFacing::raw)
            .expect("off it"),
        1.0,
    );
    let own = w.get::<Transform>(e).expect("held").rotation;
    near(own.to_euler(EulerRot::YXZ).0, 2.0);
    let exit = w
        .get::<crate::units::vehicle::Transit>(e)
        .expect("animated");
    near(exit.facing, 2.0);
    near(exit.seat_facing, 1.5);
    // Left with no facing of its own, it turns to the one it had on its seat (`0x98c730`), walking
    // there or not.
    for walked in [false, true] {
        send(w, vec![faced(forced(path(MOB, true, 0.0, false)), 0.25)]);
        if walked {
            w.get_mut::<DisplayFacing>(e).expect("kept").walk(2.2);
        }
        send(w, vec![forced(path(MOB, false, 40.0, false))]);
        let raw = w.get::<DisplayFacing>(e).and_then(DisplayFacing::raw);
        near(raw.expect("off it"), 0.75);
    }
}

/// A move on the ride its unit already has is taken with that ride out of view: the setter changes
/// nothing and asks for no transport (`0x6ec414`-`0x6ec424`).
#[test]
fn a_move_on_the_ride_held_needs_no_transport_in_view() {
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    let e = entity(w, MOB);
    w.entity_mut(e).insert(TransportRider {
        transport_guid: CART + 1,
        local_pos: [0.0; 3],
        local_orientation: 0.0,
        seat: -1,
    });
    let mut ev = path(MOB, true, 1.0, false);
    if let SessionEvent::MonsterMove {
        transport, seat, ..
    } = &mut ev
    {
        (*transport, *seat) = (Some(CART + 1), -1);
    }
    send(w, vec![ev.clone()]);
    assert_eq!(spline_start(w, MOB), Some(1.0));
    w.entity_mut(e).remove::<(Spline, TransportRider)>();
    send(w, vec![ev]);
    assert_eq!(spline_start(w, MOB), None, "a change to it is dropped");
}

const UNHELD: u64 = 0xF150_0000_0000_0099;

/// A relayed status with `flags` alone, in the world at `x` and, `on` a transport, at `local` there.
fn status_on(flags: MoveFlags, x: f32, local: f32, on: Option<u64>, time: u32) -> SessionEvent {
    let mut ev = posed(relayed(MOB, x, time), 0.7, MoveFlags::empty(), on);
    if let SessionEvent::UnitMove {
        flags: f,
        transport,
        ..
    } = &mut ev
    {
        *f = flags;
        if let Some(t) = transport {
            t.pos.x = local;
        }
    }
    ev
}

/// Real time run on by 50 ms frames of the relayed bodies.
fn frames(w: &mut World, n: u32) {
    for _ in 0..n {
        let d = std::time::Duration::from_millis(50);
        w.resource_mut::<Time>().advance_by(d);
        w.resource_mut::<Time<Real>>().advance_by(d);
        w.run_system_cached(crate::net::motion::move_remote_units)
            .expect("runs");
    }
}

/// The unit's relayed body: its transport, place and flags.
fn body(w: &World) -> (u64, f32, u32) {
    let b = w
        .get::<crate::net::RemoteBody>(entity(w, MOB))
        .expect("seeded")
        .block;
    (b.transport, b.position.x, b.flags)
}

/// The unit's first status, which 12340 queues, naming a transport not held writes no flags, place
/// or facing (`0x6ea9d0`), and takes the unit off the one it has (`0x6ea378`).
#[test]
fn a_first_status_naming_a_transport_not_held_is_not_written() {
    use benilla_movement::flags as mf;
    for on_cart in [false, true] {
        let mut app = world(exit_seat(0));
        let w = app.world_mut();
        if on_cart {
            send(w, vec![path(MOB, true, 0.0, false)]);
            w.flush();
            w.entity_mut(entity(w, MOB)).remove::<Spline>();
            assert!(aboard(w, MOB));
        }
        send(
            w,
            vec![status_on(
                crate::units::creature_anim::move_flags::FORWARD,
                if on_cart { 50.0 } else { 3.0 },
                1.0,
                Some(UNHELD),
                1_000,
            )],
        );
        w.flush();
        assert!(!aboard(w, MOB));
        frames(w, 2);
        let (transport, x, flags) = body(w);
        assert_eq!((transport, flags & mf::FORWARD), (0, 0), "{on_cart}");
        let drawn = drawn_x(w, entity(w, MOB));
        assert_eq!(drawn, x);
        // Off the cart it stands where that carried it, not at the packet's place.
        assert_ne!(drawn, 50.0, "{on_cart}");
    }
}

/// A status the queue runs, and one due as it arrives, naming a transport not held: neither writes
/// a place or facing, and the unit stands where its old transport carried it. The queued one writes
/// no flags either (`0x6ea9d0`) but its verb's (`0x6efa73`); the one due has written them ahead of
/// the change of transport (`0x6eb8fa`, `0x6eb939`).
#[test]
fn a_status_naming_a_transport_not_held_takes_its_unit_off_and_stays_put() {
    use crate::units::creature_anim::move_flags as f;
    use benilla_movement::flags as mf;
    for (due, verb) in [
        (false, RelayVerb::Pose),
        (false, RelayVerb::WaterWalk),
        (false, RelayVerb::RunMode),
        (true, RelayVerb::Pose),
    ] {
        let mut app = world(exit_seat(0));
        let w = app.world_mut();
        let e = entity(w, MOB);
        w.get_mut::<Transform>(entity(w, CART))
            .expect("held")
            .rotation = Quat::from_rotation_y(0.5);
        send(w, vec![status_on(f::FORWARD, 50.0, 0.0, Some(CART), 1_000)]);
        w.flush();
        frames(w, 6);
        assert!(aboard(w, MOB));
        // 1 ms on the wire is behind the last update; 1 s on it is well ahead.
        let time = if due { 1_001 } else { 2_000 };
        let mut ev = status_on(
            MoveFlags::from_bits(mf::WALKING | mf::WATER_WALKING),
            80.0,
            40.0,
            Some(UNHELD),
            time,
        );
        if let SessionEvent::UnitMove { verb: v, .. } = &mut ev {
            *v = verb;
        }
        send(w, vec![ev]);
        w.flush();
        frames(w, 1);
        assert_eq!(aboard(w, MOB), !due, "{due}");
        frames(w, 30);
        assert!(!aboard(w, MOB));
        let (transport, x, flags) = body(w);
        assert_eq!((transport, x), (0, 5.0), "{due} {verb:?}");
        assert_eq!(drawn_x(w, e), 5.0);
        let block = w.get::<crate::net::RemoteBody>(e).expect("kept").block;
        assert!((block.facing - 1.2).abs() < 1.0e-5, "{}", block.facing);
        assert_eq!(flags & mf::WALKING != 0, due || verb == RelayVerb::RunMode);
        assert_eq!(
            flags & mf::WATER_WALKING != 0,
            due || verb == RelayVerb::WaterWalk
        );
    }
}

/// A teleport onto a transport not held waits in the queue (`0x6ef8cc`), changing nothing; one due
/// as it arrives takes the unit off its own, as its status does (`0x6f1137`), and places it nowhere
/// (`0x6ec447`).
#[test]
fn a_teleport_naming_a_transport_not_held_waits_or_takes_its_unit_off() {
    use crate::units::creature_anim::move_flags as f;
    for due in [false, true] {
        let mut app = world(exit_seat(0));
        let w = app.world_mut();
        send(w, vec![status_on(f::FORWARD, 50.0, 0.0, Some(CART), 1_000)]);
        w.flush();
        frames(w, 6);
        let time = if due { 1_001 } else { 2_000 };
        let mut ev = status_on(MoveFlags::empty(), 80.0, 40.0, Some(UNHELD), time);
        if let SessionEvent::UnitMove { verb, .. } = &mut ev {
            *verb = RelayVerb::Teleport;
        }
        send(w, vec![ev]);
        w.flush();
        frames(w, 20);
        assert_eq!(aboard(w, MOB), !due);
        let (transport, x, _) = body(w);
        assert_eq!((transport, x), if due { (0, 5.0) } else { (CART, 0.0) });
        let queued = w
            .get::<crate::net::RemoteMotion>(entity(w, MOB))
            .expect("relayed")
            .pending
            .len();
        assert_eq!(queued, usize::from(!due));
    }
}

/// Puts the creature on a deck turned a quarter to the left, at its (0, 0, 0) and facing 0.25 there.
fn on_a_deck(w: &mut World) -> Entity {
    let turned = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let boat = w.spawn(Transform::from_rotation(turned)).id();
    w.resource_mut::<GuidIndex>().0.insert(BOAT, boat);
    let e = entity(w, MOB);
    w.entity_mut(e).insert((
        TransportRider {
            transport_guid: BOAT,
            local_pos: [0.0; 3],
            local_orientation: 0.25,
            seat: -1,
        },
        Transform::default(),
    ));
    e
}

/// A path of the creature on the deck from its (0, 0, 0) to `end` yd along x, facing as `facing`.
fn deck_path(end: f32, facing: MonsterMoveFacing) -> SessionEvent {
    let mut ev = path(MOB, true, 0.0, false);
    if let SessionEvent::MonsterMove {
        transport,
        seat,
        facing: f,
        path,
        waypoints,
        ..
    } = &mut ev
    {
        (*transport, *seat, *f) = (Some(BOAT), -1, facing);
        path[1] = [end, 0.0, 0.0];
        *waypoints = vec![[end, 0.0, 0.0]];
    }
    ev
}

/// A rooted unit takes no deck path (`0x6eb6a1`): it faces as the move says (`0x73d218`), an angle
/// and a spot read in the deck's frame (`0x4f42a0`, `0x4f4460`), and is put at the path's end from
/// 3 yd or more off (`0x73d233`, `0x6e9470`). An unrooted one walks the path.
#[test]
fn a_rooted_unit_s_deck_path_puts_it_at_the_end_facing_as_the_move_says() {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
    for (facing, faces) in [
        (MonsterMoveFacing::None, 0.25),
        (MonsterMoveFacing::Angle(1.5), 1.5),
        (MonsterMoveFacing::Spot([4.0, 4.0, 0.0]), FRAC_PI_4),
        // The cart, 5 yd along the world's x, seen from the deck's frame.
        (MonsterMoveFacing::Target(CART), -FRAC_PI_2),
    ] {
        for (rooted, end, at) in [(true, 10.0, 10.0), (true, 2.0, 0.0), (false, 10.0, 0.0)] {
            let mut app = world(exit_seat(0));
            let w = app.world_mut();
            let e = on_a_deck(w);
            send(
                w,
                vec![
                    SessionEvent::SplineMoveMode {
                        guid: MOB,
                        mode: benilla_protocol::SplineMode::Root,
                        apply: rooted,
                    },
                    deck_path(end, facing),
                ],
            );
            let r = w.get::<TransportRider>(e).expect("aboard");
            assert_eq!(r.local_pos, [at, 0.0, 0.0], "{facing:?} rooted={rooted}");
            // A path faces its unit as it ends (`0x6eb0b0`).
            let want = if rooted { faces } else { 0.25 };
            let turned = Vec2::from_angle(r.local_orientation) - Vec2::from_angle(want);
            assert!(
                turned.length() < 1.0e-5,
                "{facing:?} rooted={rooted}: {}",
                r.local_orientation
            );
            assert_eq!(w.get::<Spline>(e).is_some(), !rooted, "{facing:?}");
        }
    }
}
