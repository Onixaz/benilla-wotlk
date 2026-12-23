//! Where a unit stands through a ride's changes: on the seat it leaves, in the world it boards from,
//! and along with what its state goes with, through the seat tracking and the passengers' walk.

use std::sync::Arc;
use std::time::Duration;

use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::ObjectFields;
use bevy::ecs::system::RunSystemOnce;

use super::super::passenger::{advance_transits, track_passengers, TransitionCue};
use super::*;
use crate::net::{Guid, ObjectStore, SelfGuid};

const CART: u64 = 0xF150_0000_0000_0001;
const TURRET: u64 = 0xF150_0000_0000_0002;
const BOAT: u64 = 0x1FC0_0000_0000_0003;
const UNIT: u64 = 0xF130_0000_0000_0004;

/// The seat's place on its vehicle, 2 yd ahead of the vehicle's place and 1 up.
const SEAT: [f32; 3] = [2.0, 0.0, 1.0];

fn rider(on: u64, local_pos: [f32; 3], local_orientation: f32) -> TransportRider {
    TransportRider {
        transport_guid: on,
        local_pos,
        local_orientation,
        seat: 0,
    }
}

fn held(w: &mut World, guid: u64, at: Transform) -> Entity {
    let fields = ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9)]);
    let store = ObjectStore(fields.into_created(ObjectType::Unit));
    let unit = w.spawn((Guid(guid), store, at)).id();
    w.resource_mut::<GuidIndex>().0.insert(guid, unit);
    unit
}

fn vehicle(w: &mut World, guid: u64, at: Transform) -> Entity {
    let unit = held(w, guid, at);
    let vehicle = Vehicle {
        id: 36,
        raw_facing: 0.0,
    };
    w.entity_mut(unit).insert(vehicle);
    unit
}

/// A cart at (10, 1, 0) turned a quarter to the left, so with its seat at (8, 2, 0), and a unit in the
/// world at (5, 0, 0). A server's move onto or off the seat has half a second ahead of its motion.
fn world() -> (World, Entity, Entity) {
    let mut w = World::new();
    w.init_resource::<GuidIndex>();
    w.init_resource::<Time<Real>>();
    w.init_resource::<super::super::SeatStop>();
    w.insert_resource(SelfGuid(Some(0x10)));
    w.init_resource::<VehicleTables>();
    let mut cat = VehicleCatalog::default();
    let row = VehicleRec {
        id: 36,
        seat_ids: [7, 0, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    };
    cat.vehicles.insert(36, row);
    cat.seats.insert(7, VehicleSeatRec::default());
    w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
    delays(&mut w, 0.5);
    let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let at = Transform::from_xyz(10.0, 1.0, 0.0)
        .with_rotation(turn)
        .with_scale(Vec3::splat(3.0));
    let cart = vehicle(&mut w, CART, at);
    let unit = held(&mut w, UNIT, Transform::from_xyz(5.0, 0.0, 0.0));
    (w, cart, unit)
}

/// The seat animated both ways, `delay` ahead of each motion.
fn delays(w: &mut World, delay: f32) {
    let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
    let seat = VehicleSeatRec {
        id: 7,
        flags: 0x1 | 0x8000,
        enter_speed: 2.0,
        enter_pre_delay: delay,
        exit_speed: 2.0,
        exit_pre_delay: delay,
        vehicle_anims: [-1; 3],
        ..Default::default()
    };
    cat.seats.insert(7, seat);
    w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
}

/// Where the unit is shown, in thousandths.
fn shown(w: &mut World, unit: Entity) -> Vec3 {
    let read = move |places: UnitPlaces| places.shown(unit);
    let at = w.run_system_once(read).unwrap().expect("a place");
    (at * 1000.0).round() / 1000.0
}

fn state(w: &World, unit: Entity) -> u8 {
    w.get::<Passenger>(unit).map_or(0, |p| p.state)
}

/// A server's move of `unit` onto `on`, as its handler writes a first or a relayed ride.
fn board(w: &mut World, unit: Entity, on: TransportRider) {
    w.entity_mut(unit).insert(TransitionCue).insert(on);
}

/// A server's move of `unit` off what it rides.
fn leave(w: &mut World, unit: Entity) {
    let mut unit = w.entity_mut(unit);
    unit.remove::<TransportRider>().insert(TransitionCue);
}

/// The poll's end: the seats its packets changed.
fn track(w: &mut World) {
    w.run_system_once(track_passengers).unwrap();
}

/// The passengers' walk, `ms` later.
fn walk(w: &mut World, ms: u64) {
    w.resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(ms));
    w.run_system_once(advance_transits).unwrap();
}

/// `unit` seated on `on` with no motion, as a create or a move with none seats it.
fn seated(w: &mut World, unit: Entity, on: TransportRider) {
    w.entity_mut(unit).insert(on);
    track(w);
    assert_eq!(state(w, unit), 3);
}

fn shift(w: &mut World, unit: Entity, by: Vec3) {
    w.get_mut::<Transform>(unit).unwrap().translation += by;
}

/// A seated unit stands at its own place on the vehicle where that is now, turned with it and
/// not scaled (`0x717fc0`), whatever its own frame holds; a unit on nothing at its own.
#[test]
fn a_seated_unit_stands_where_its_vehicle_is_now() {
    let (mut w, cart, unit) = world();
    assert_eq!(shown(&mut w, unit), Vec3::new(5.0, 0.0, 0.0));
    // 2 yd ahead of the cart and 1 up, in WoW's axes; ahead of it is the world's left.
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    assert_eq!(shown(&mut w, unit), Vec3::new(8.0, 2.0, 0.0));
    shift(&mut w, cart, Vec3::X * 10.0);
    assert_eq!(shown(&mut w, unit), Vec3::new(18.0, 2.0, 0.0));
    w.resource_mut::<GuidIndex>().0.clear();
    assert_eq!(shown(&mut w, unit), Vec3::new(5.0, 0.0, 0.0), "no vehicle");
}

/// A vehicle that rides another carries its passengers through both (`0x717f7a`).
#[test]
fn a_seat_on_a_seated_vehicle_goes_through_both() {
    let (mut w, _, unit) = world();
    let turret = vehicle(&mut w, TURRET, Transform::from_xyz(-50.0, 0.0, 0.0));
    let back = -std::f32::consts::FRAC_PI_2;
    seated(&mut w, turret, rider(CART, SEAT, back));
    seated(&mut w, unit, rider(TURRET, [0.5, 0.0, 0.0], 0.0));
    // The turret faces the world's own forward again.
    assert_eq!(shown(&mut w, unit), Vec3::new(8.0, 2.0, -0.5));
}

/// A unit boards from the ground: the pre-delay's start goes with its own transport, which is none
/// (`0x748ad3`, `0x747eb6`), so it is held in the world however the cart moves; the motion's is its
/// place on the cart by then, and goes with the cart (`0x74afb1`), unturned (`0x747ec9`), to the seat
/// by the blend the last walk left (`0x74830e`).
#[test]
fn a_boarder_from_the_ground_is_held_in_the_world_then_carried() {
    let (mut w, cart, unit) = world();
    let ground = Vec3::new(5.0, 0.0, 0.0);
    // The packet's path begins elsewhere on the cart, which is no start of ours.
    board(&mut w, unit, rider(CART, [9.0, 9.0, 9.0], 0.0));
    assert_eq!(shown(&mut w, unit), ground, "not taken yet");
    track(&mut w);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (1, ground));
    for _ in 0..2 {
        shift(&mut w, cart, Vec3::X * 2.0);
        walk(&mut w, 100);
        assert_eq!((state(&w, unit), shown(&mut w, unit)), (1, ground));
    }
    let path = |w: &mut World, at| w.get_mut::<TransportRider>(unit).unwrap().local_pos = at;
    path(&mut w, [5.0, 0.0, -1.0]);
    walk(&mut w, 400);
    let start = Vec3::new(9.0, 0.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (2, start));
    path(&mut w, SEAT);
    shift(&mut w, cart, Vec3::X * 2.0);
    w.get_mut::<Transform>(cart).unwrap().rotation = Quat::IDENTITY;
    let carried = Vec3::new(11.0, 0.0, 0.0);
    assert_eq!(shown(&mut w, unit), carried, "not timed");
    let mut motion = w.get_mut::<Transit>(unit).unwrap();
    let start = motion.start_s;
    motion.end_s = Some(start + 1.0);
    // The motion began at 0.5 s and the clock is at 0.6.
    walk(&mut w, 150);
    walk(&mut w, 500);
    // 0.75 s in, the last walk at 0.25: a quarter of the way to the seat at (16, 2, -2).
    let quarter = Vec3::new(12.25, 0.5, -0.5);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (2, quarter));
    walk(&mut w, 500);
    let seat = Vec3::new(16.0, 2.0, -2.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (3, seat));
}

/// A unit leaves a seat off the vehicle's place: the pre-delay's start is the seat, though its
/// transport is gone by then, and goes with the vehicle left (`0x748abe`, `0x748ad3`, `0x747ec9`); the
/// motion's is the unit's own place by then, going with its own transport, none (`0x74b025`).
#[test]
fn a_leaver_starts_on_its_seat_and_goes_with_the_vehicle_left() {
    let (mut w, cart, unit) = world();
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    // The world update has the unit's own frame at the cart's place, not on the seat.
    w.get_mut::<Transform>(unit).unwrap().translation = Vec3::new(10.0, 1.0, 0.0);
    let seat = Vec3::new(8.0, 2.0, 0.0);
    assert_eq!(shown(&mut w, unit), seat);
    leave(&mut w, unit);
    assert_eq!(shown(&mut w, unit), seat, "not taken yet");
    track(&mut w);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (4, seat));
    // Until the walk has its place off the cart it is the world's (`0x7482e9`).
    shift(&mut w, cart, Vec3::X);
    assert_eq!(shown(&mut w, unit), seat, "ahead of the walk");
    walk(&mut w, 100);
    assert_eq!(shown(&mut w, unit), seat, "taken off the cart where it is");
    shift(&mut w, cart, Vec3::X * 3.0);
    let carried = seat + Vec3::X * 3.0;
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (4, carried));

    // Where the move's path has it by now.
    let own = Vec3::new(1.0, 0.0, 0.0);
    w.get_mut::<Transform>(unit).unwrap().translation = own;
    walk(&mut w, 400);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (5, own));
    shift(&mut w, cart, Vec3::X * 3.0);
    assert_eq!(shown(&mut w, unit), own);
}

/// With no pre-delay the motion starts on the seat, going with the transport the move names, none
/// (`0x748ac0`-`0x748ac9`), to the unit's own place.
#[test]
fn a_seat_without_a_pre_delay_is_left_from_the_seat_itself() {
    let (mut w, cart, unit) = world();
    delays(&mut w, 0.0);
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    w.get_mut::<Transform>(unit).unwrap().translation = Vec3::new(10.0, 1.0, 0.0);
    leave(&mut w, unit);
    track(&mut w);
    let seat = Vec3::new(8.0, 2.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (5, seat));
    walk(&mut w, 100);
    shift(&mut w, cart, Vec3::X * 3.0);
    assert_eq!(shown(&mut w, unit), seat);
    w.get_mut::<Transform>(unit).unwrap().translation = Vec3::new(4.0, 0.0, 0.0);
    w.get_mut::<Transit>(unit).unwrap().end_s = Some(0.4);
    walk(&mut w, 100);
    // The last walk was at 0.1 s of 0.4: a quarter of the way.
    assert_eq!(shown(&mut w, unit), Vec3::new(7.0, 1.5, 0.0));
}

/// A change of vehicle: the pre-delay's start is the old seat and goes with the old vehicle
/// (`0x748ad3`), the motion's with the new (`0x74afb1`).
#[test]
fn a_change_of_vehicle_goes_with_the_old_then_the_new() {
    let (mut w, cart, unit) = world();
    let turret = vehicle(&mut w, TURRET, Transform::from_xyz(-5.0, 0.0, 0.0));
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    w.get_mut::<Transform>(unit).unwrap().translation = Vec3::new(10.0, 1.0, 0.0);
    board(&mut w, unit, rider(TURRET, [0.0; 3], 0.0));
    let seat = Vec3::new(8.0, 2.0, 0.0);
    assert_eq!(shown(&mut w, unit), seat, "not taken yet");
    track(&mut w);
    walk(&mut w, 100);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (1, seat));
    shift(&mut w, turret, Vec3::Z * 4.0);
    assert_eq!(shown(&mut w, unit), seat, "not with the new");
    shift(&mut w, cart, Vec3::X * 3.0);
    let carried = seat + Vec3::X * 3.0;
    assert_eq!(shown(&mut w, unit), carried, "with the old");

    walk(&mut w, 400);
    // The motion's start is the unit's place again, on its new transport by now (`0x748b4a`).
    let on = Vec3::new(-5.0, 0.0, 4.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (2, on));
    shift(&mut w, cart, Vec3::X * 3.0);
    assert_eq!(shown(&mut w, unit), on, "not with the old");
    shift(&mut w, turret, Vec3::Z);
    assert_eq!(shown(&mut w, unit), on + Vec3::Z, "with the new");
}

/// Two changes in one poll, off one vehicle and onto the next: the start is the place on the first
/// seat, going with nothing, as the unit's transport ahead of the second was none (`0x748ad3`).
#[test]
fn two_changes_in_a_poll_start_on_the_first_seat() {
    let (mut w, cart, unit) = world();
    vehicle(&mut w, TURRET, Transform::from_xyz(-5.0, 0.0, 0.0));
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    leave(&mut w, unit);
    board(&mut w, unit, rider(TURRET, [0.0; 3], 0.0));
    track(&mut w);
    walk(&mut w, 100);
    let seat = Vec3::new(8.0, 2.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (1, seat));
    shift(&mut w, cart, Vec3::X * 3.0);
    assert_eq!(shown(&mut w, unit), seat);
}

/// A boarder from a boat's deck goes with the boat through the pre-delay, turned with it
/// (`0x74a343`, `0x747f0c`). A ride that no vehicle is on either side of is no change here
/// (`0x6ec4a1`-`0x6ec4f9`), nor is the same seat again (`0x6ec414`-`0x6ec424`).
#[test]
fn a_boarder_from_a_deck_goes_with_the_boat() {
    let (mut w, _, unit) = world();
    let boat = held(&mut w, BOAT, Transform::from_xyz(3.0, 0.0, 0.0));
    let kept = |w: &World| w.get::<RodeBefore>(unit).is_some();
    w.entity_mut(unit)
        .insert(rider(BOAT, [0.0, -2.0, 0.0], 0.0));
    assert!(!kept(&w), "ground to deck");
    board(&mut w, unit, rider(CART, [0.0; 3], 0.0));
    assert!(kept(&w));
    track(&mut w);
    assert!(!kept(&w), "taken");
    walk(&mut w, 100);
    let deck = Vec3::new(5.0, 0.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (1, deck));
    let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    *w.get_mut::<Transform>(boat).unwrap() = Transform::from_xyz(4.0, 0.0, 0.0).with_rotation(turn);
    assert_eq!(shown(&mut w, unit), Vec3::new(4.0, 0.0, -2.0));

    board(&mut w, unit, rider(CART, SEAT, 0.0));
    assert!(!kept(&w), "the same seat");
}

/// A move that waits on the vehicle's anim has changed nothing yet (`0x74c040`): the unit is on its
/// seat through the wait, where the vehicle goes, and its exit starts there. A second move in the wait
/// drops the first (`0x74c052`), and the ride left is still the seat's.
#[test]
fn a_leaver_waiting_on_its_vehicle_stays_on_the_seat() {
    let (mut w, cart, unit) = world();
    let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
    let row = cat.seats.get_mut(&7).unwrap();
    // The exit waits a fixed 0.3 s on the vehicle's anim (`0x748070`).
    row.flags |= 0x8_0000 | 0x1000_0000;
    row.vehicle_anims = [-1, 107, -1];
    row.vehicle_exit_anim_delay = 0.3;
    w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    w.get_mut::<Transform>(unit).unwrap().translation = Vec3::new(10.0, 1.0, 0.0);
    leave(&mut w, unit);
    track(&mut w);
    assert!(w.get::<TransitWait>(unit).is_some());
    let mut seat = Vec3::new(8.0, 2.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (3, seat));
    shift(&mut w, cart, Vec3::X * 3.0);
    seat += Vec3::X * 3.0;
    assert_eq!(shown(&mut w, unit), seat);
    board(&mut w, unit, rider(TURRET, [0.0; 3], 0.0));
    leave(&mut w, unit);
    walk(&mut w, 400);
    track(&mut w);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (4, seat));
    walk(&mut w, 0);
    shift(&mut w, cart, Vec3::X);
    assert_eq!(shown(&mut w, unit), seat + Vec3::X);
    assert!(w.get::<RodeBefore>(unit).is_none(), "taken");
}

/// The seat's enter and exit each wait `delay` s, a fixed time, on the vehicle's anim (`0x748070`).
fn waits(w: &mut World, delay: f32) {
    let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
    let row = cat.seats.get_mut(&7).unwrap();
    row.flags |= 0x40_0000 | 0x800_0000 | 0x8_0000 | 0x1000_0000;
    row.vehicle_anims = [112, 107, -1];
    row.vehicle_enter_anim_delay = delay;
    row.vehicle_exit_anim_delay = delay;
    w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
}

/// A boarder's pre-delay ends while its exit waits on the vehicle's anim: the walk has no test of the
/// wait (`0x74afa0`), and the motion's start goes with the unit's own transport (`0x74afb1`), still
/// the cart, as the move held has changed nothing (`0x74c040`).
#[test]
fn a_boarders_pre_delay_ends_in_an_exits_wait_and_goes_with_the_cart() {
    let (mut w, cart, unit) = world();
    board(&mut w, unit, rider(CART, SEAT, 0.0));
    track(&mut w);
    walk(&mut w, 100);
    waits(&mut w, 2.0);
    leave(&mut w, unit);
    track(&mut w);
    assert!(w.get::<TransitWait>(unit).is_some());
    let ground = Vec3::new(5.0, 0.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (1, ground));

    walk(&mut w, 500);
    let mut start = Vec3::new(8.0, 2.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (2, start));
    assert_eq!(w.get::<Transit>(unit).unwrap().stood.unwrap().on, CART);
    shift(&mut w, cart, Vec3::X * 3.0);
    start += Vec3::X * 3.0;
    assert_eq!(shown(&mut w, unit), start, "with the cart");

    // The wait over, the exit starts there and goes with the cart it leaves.
    walk(&mut w, 2000);
    track(&mut w);
    walk(&mut w, 0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (4, start));
    shift(&mut w, cart, Vec3::X);
    assert_eq!(shown(&mut w, unit), start + Vec3::X);
}

/// A leaver's pre-delay ends while its move onto a second vehicle waits on that one's anim: the
/// motion's start goes with the unit's own transport (`0x74b025`), still none.
#[test]
fn a_leavers_pre_delay_ends_in_an_enters_wait_and_goes_with_nothing() {
    let (mut w, _, unit) = world();
    let turret = vehicle(&mut w, TURRET, Transform::from_xyz(-5.0, 0.0, 0.0));
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    leave(&mut w, unit);
    track(&mut w);
    walk(&mut w, 100);
    waits(&mut w, 2.0);
    board(&mut w, unit, rider(TURRET, [0.0; 3], 0.0));
    track(&mut w);
    assert!(w.get::<TransitWait>(unit).is_some());
    assert_eq!(state(&w, unit), 4);

    let own = Vec3::new(1.0, 0.0, 0.0);
    w.get_mut::<Transform>(unit).unwrap().translation = own;
    walk(&mut w, 500);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (5, own));
    shift(&mut w, turret, Vec3::X * 3.0);
    assert_eq!(shown(&mut w, unit), own, "not with the second");
}

/// Off a vehicle and onto a deck in one poll: the passenger is told of the first change alone
/// (`0x6ec4a1`-`0x6ec4f9`), so its start goes with the vehicle left (`0x748ad3`); behind the
/// pre-delay the unit's own transport is the boat (`0x74b025`).
#[test]
fn a_change_the_passenger_is_not_told_of_leaves_its_start() {
    let (mut w, cart, unit) = world();
    let boat = held(&mut w, BOAT, Transform::from_xyz(3.0, 0.0, 0.0));
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    leave(&mut w, unit);
    w.entity_mut(unit).insert(rider(BOAT, [0.0; 3], 0.0));
    track(&mut w);
    walk(&mut w, 100);
    let seat = Vec3::new(8.0, 2.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (4, seat));
    shift(&mut w, boat, Vec3::Z);
    assert_eq!(shown(&mut w, unit), seat, "not with the boat");
    shift(&mut w, cart, Vec3::X * 3.0);
    let carried = seat + Vec3::X * 3.0;
    assert_eq!(shown(&mut w, unit), carried, "with the cart");
    walk(&mut w, 400);
    let own = Vec3::new(5.0, 0.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (5, own));
    shift(&mut w, boat, Vec3::Z);
    assert_eq!(shown(&mut w, unit), own + Vec3::Z);
}

/// The same with no pre-delay: the motion goes with what the told change went to, nothing
/// (`0x748ac0`-`0x748ac9`), not with the boat the unit is on by then.
#[test]
fn a_motion_goes_with_what_the_told_change_went_to() {
    let (mut w, cart, unit) = world();
    delays(&mut w, 0.0);
    let boat = held(&mut w, BOAT, Transform::from_xyz(3.0, 0.0, 0.0));
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    leave(&mut w, unit);
    w.entity_mut(unit).insert(rider(BOAT, [0.0; 3], 0.0));
    track(&mut w);
    walk(&mut w, 100);
    shift(&mut w, boat, Vec3::Z);
    shift(&mut w, cart, Vec3::X);
    let seat = Vec3::new(8.0, 2.0, 0.0);
    assert_eq!((state(&w, unit), shown(&mut w, unit)), (5, seat));
}

/// Off a vehicle and onto one not held: a passenger on no vehicle by then is not told of the second
/// (`0x74cfeb`); one still on its vehicle leaves it, as for nothing (`0x74cfd9`).
#[test]
fn a_vehicle_not_held_is_no_change_but_to_one_seated() {
    let seat = Vec3::new(8.0, 2.0, 0.0);
    for leaves_first in [true, false] {
        let (mut w, cart, unit) = world();
        seated(&mut w, unit, rider(CART, SEAT, 0.0));
        if leaves_first {
            leave(&mut w, unit);
        }
        board(&mut w, unit, rider(TURRET, [0.0; 3], 0.0));
        track(&mut w);
        walk(&mut w, 100);
        assert_eq!((state(&w, unit), shown(&mut w, unit)), (4, seat));
        shift(&mut w, cart, Vec3::X);
        assert_eq!(shown(&mut w, unit), seat + Vec3::X);
    }
}

/// From a seat straight onto a deck the seat's row is cleared (`0x74b219`, `0x74b266`), so nothing
/// animates (`0x749b35`): the unit is off the seat at once, also when the move waited (`0x74bd39`)
/// or was dropped for another off the seat (`0x74c052`).
#[test]
fn a_seat_left_for_a_deck_has_no_motion() {
    let deck = rider(BOAT, [0.0; 3], 0.0);
    let (mut w, _, unit) = world();
    held(&mut w, BOAT, Transform::from_xyz(3.0, 0.0, 0.0));
    seated(&mut w, unit, rider(CART, SEAT, 0.0));
    board(&mut w, unit, deck);
    track(&mut w);
    assert_eq!(state(&w, unit), 0);
    assert!(w.get::<Transit>(unit).is_none());

    // The first move, then the one that replaces it in the wait; the last one's row counts.
    for (first, second, ends) in [
        (true, None, 0),
        (false, Some(true), 0),
        (true, Some(false), 4),
    ] {
        let (mut w, _, unit) = world();
        held(&mut w, BOAT, Transform::from_xyz(3.0, 0.0, 0.0));
        seated(&mut w, unit, rider(CART, SEAT, 0.0));
        waits(&mut w, 0.3);
        for to_deck in [Some(first), second].into_iter().flatten() {
            if to_deck {
                board(&mut w, unit, deck);
            } else {
                leave(&mut w, unit);
            }
            track(&mut w);
            assert!(w.get::<TransitWait>(unit).is_some());
            assert_eq!(state(&w, unit), 3);
        }
        walk(&mut w, 400);
        track(&mut w);
        assert_eq!(state(&w, unit), ends, "{first} {second:?}");
    }
}

/// The whole client's order, its packets through their handlers.
mod packets {
    use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH};
    use benilla_protocol::{EntityKind, MonsterMoveFacing};
    use bevy::time::TimeUpdateStrategy;

    use super::*;
    use crate::ui_script::characterization_tests::Rig;

    /// `OBJECT_FIELD_TYPE` as a server sends it for a player (object, unit, player).
    const OBJECT_TYPE_PLAYER: (u16, u32) = (2, 0x19);
    /// Where our character stands as the rig logs in.
    const HERE: [f32; 3] = [-8949.95, -132.493, 83.5312];

    fn at(ahead: f32) -> [f32; 3] {
        [HERE[0] + ahead, HERE[1], HERE[2]]
    }

    fn create(guid: u64, ahead: f32, vehicle: Option<u32>) -> SessionEvent {
        SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Unit,
            display_id: None,
            position: at(ahead),
            orientation: 0.0,
            scale: 1.0,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            vehicle: vehicle.map(|id| (id, 0.0)),
            attack_target: None,
            spawned: false,
            fields: ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_MAXHEALTH, 100),
                (FIELD_UNIT_LEVEL, 80),
            ])
            .into_created(ObjectType::Unit),
        }
    }

    /// A monster move with no path, which only changes the transport and puts the unit at `start`.
    fn put(on: Option<u64>, start: [f32; 3]) -> SessionEvent {
        SessionEvent::MonsterMove {
            guid: UNIT,
            transport: on,
            seat: if on.is_some() { 0 } else { -1 },
            start,
            spline_id: 9,
            path: Vec::new(),
            facing: MonsterMoveFacing::None,
            stop: true,
            duration_ms: 0,
            flying: false,
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            animation: None,
            cycle: None,
            spline_flags: 0,
            waypoints: Vec::new(),
        }
    }

    /// Two carts and a unit, on the ground or on the first cart's seat, 100 ms a frame.
    fn rig(on_seat: bool) -> Option<Rig> {
        let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
        let step = TimeUpdateStrategy::ManualDuration(Duration::from_millis(100));
        rig.app.insert_resource(step);
        rig.packets(
            vec![
                create(CART, 5.0, Some(36)),
                create(TURRET, -5.0, Some(36)),
                create(UNIT, 0.0, None),
            ],
            1,
        );
        // The seat, with no motion onto it yet.
        let mut cat = VehicleCatalog::default();
        let row = VehicleRec {
            id: 36,
            seat_ids: [7, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        cat.vehicles.insert(36, row);
        let world = rig.app.world_mut();
        world.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        if on_seat {
            rig.packets(vec![put(Some(CART), SEAT)], 2);
        }
        let world = rig.app.world_mut();
        let state = state(world, entity(world, UNIT));
        assert_eq!(state, if on_seat { 3 } else { 0 });
        delays(world, 0.25);
        Some(rig)
    }

    fn entity(w: &World, guid: u64) -> Entity {
        w.resource::<GuidIndex>().0[&guid]
    }

    fn cart(rig: &mut Rig, guid: u64, by: f32) -> Vec3 {
        let world = rig.app.world_mut();
        let cart = entity(world, guid);
        shift(world, cart, Vec3::X * by);
        world.get::<Transform>(cart).unwrap().translation
    }

    /// The unit's state, and where it is shown.
    fn unit(rig: &mut Rig) -> (u8, Vec3) {
        let world = rig.app.world_mut();
        let unit = entity(world, UNIT);
        let read = move |places: UnitPlaces| places.shown(unit);
        let at = world.run_system_once(read).unwrap().expect("a place");
        (state(world, unit), at)
    }

    fn near((state, at): (u8, Vec3), want: (u8, Vec3)) {
        let close = at.distance(want.1) < 0.01;
        assert!(state == want.0 && close, "{state} {at}, not {want:?}");
    }

    /// A monster move off a moving vehicle's seat: the unit is shown on the seat in the frame of the
    /// packet and goes with the vehicle until its motion.
    #[test]
    fn a_monster_move_off_a_seat_starts_on_it() {
        let Some(mut rig) = rig(true) else {
            return;
        };
        let seat = wow_to_bevy(SEAT);
        let on = cart(&mut rig, CART, 0.0);
        near(unit(&mut rig), (3, on + seat));
        rig.packets(vec![put(None, at(20.0))], 1);
        near(unit(&mut rig), (4, on + seat));
        let on = cart(&mut rig, CART, 2.0);
        near(unit(&mut rig), (4, on + seat));
        let on = cart(&mut rig, CART, 2.0);
        rig.run(1);
        near(unit(&mut rig), (4, on + seat));
    }

    /// A monster move from one vehicle's seat to another's writes the new ride over the old in place:
    /// the start is the old seat all the same, and goes with the old vehicle.
    #[test]
    fn a_monster_move_between_vehicles_starts_on_the_old_seat() {
        let Some(mut rig) = rig(true) else {
            return;
        };
        let seat = wow_to_bevy(SEAT);
        let on = cart(&mut rig, CART, 0.0);
        rig.packets(vec![put(Some(TURRET), [0.0, 1.0, 0.0])], 1);
        near(unit(&mut rig), (1, on + seat));
        cart(&mut rig, TURRET, 2.0);
        near(unit(&mut rig), (1, on + seat));
        let on = cart(&mut rig, CART, 2.0);
        near(unit(&mut rig), (1, on + seat));
    }

    /// A monster move from the ground onto a vehicle that drives on: held where it stood.
    #[test]
    fn a_monster_move_from_the_ground_is_held_there() {
        let Some(mut rig) = rig(false) else {
            return;
        };
        let world = rig.app.world_mut();
        let e = entity(world, UNIT);
        let ground = world.get::<Transform>(e).unwrap().translation;
        rig.packets(vec![put(Some(TURRET), SEAT)], 1);
        near(unit(&mut rig), (1, ground));
        for _ in 0..2 {
            cart(&mut rig, TURRET, 2.0);
            near(unit(&mut rig), (1, ground));
        }
    }
}
