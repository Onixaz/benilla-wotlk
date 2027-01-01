//! Passengers: a unit whose movement transport is a vehicle or a player sits in one of its seats
//! (`0x6ea1d0` -> `0x74cf30` -> `0x74b200`), the reference's passenger object. The state runs
//! 0 (none) to 3 (seated) and back; the animated enter and exit states 1, 2, 4 and 5 are the
//! transitions' timing, built with their motion. The passenger's frame update (`0x74b0b0` ->
//! `0x74af70`) posts each state change (`0x74ad70`): the transition events of our player or a
//! group member or their pet (`0x749fb0`), then `VEHICLE_PASSENGERS_CHANGED` for one that touches
//! our own vehicle chain.
//!
//! Each transport change begins in its packet's turn ([`set_ride`]): its state, the seat row it is
//! timed by, the place its motion starts from and the slider update for the mover (`0x748eae`).
//! Changes of one poll post once, at the state the last left ([`walk_passengers`]).

use bevy::prelude::*;

use crate::game_world::transport::TransportRider;
use crate::units::entities::mount::MountChild;
use benilla_session::net::{Guid, GuidIndex, ObjectStore, SelfGuid};

use benilla_formats::VehicleSeatRec;
use benilla_protocol::SessionEvent;

use super::ride::anim_model;
use super::transit::skips_motion;
use super::{Vehicle, VehicleTables};

/// Seated (passenger state 3).
pub(crate) const SEATED: u8 = 3;

/// A unit seated in a vehicle: the vehicle's guid and the seat slot.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Passenger {
    pub(crate) vehicle: u64,
    pub(crate) seat: u8,
    pub(crate) state: u8,
}

/// The last change of seat the server made to a unit (`0x74cf30`), which its vehicle camera takes
/// (`0x74d034` -> `0x75aac0`). The passenger's own steps, from one state to the next, call the state
/// setter alone (`0x74afc4`, `0x74b002`, `0x74b038`, `0x74b07a`, `0x74ae29`) and don't reach that
/// camera, so they leave this as it is. It outlives the [`Passenger`].
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SeatChange {
    /// Its number among the changes of all units ([`SeatChanges`]).
    pub(crate) turn: u64,
    /// The passenger state it began, 0 for the ground at once.
    pub(crate) state: u8,
    /// The vehicle boarded, else the one left (`0x747ff0`), 0 for none.
    pub(crate) vehicle: u64,
    /// The `Vehicle.dbc` id and slot of the seat row (`[record+0x54]`).
    pub(crate) row: Option<(u32, u8)>,
    /// Whether it may run its motion: `0x74b840`'s answer.
    pub(crate) allowed: bool,
    /// The unit's transport before it, which is stored after the change (`0x6ec50c`); 0 for none.
    pub(crate) from: u64,
    /// The transport it leads to, 0 for the ground.
    pub(crate) to: u64,
}

/// How many changes of seat the server has made.
#[derive(Resource, Default)]
pub(crate) struct SeatChanges(pub(crate) u64);

impl SeatChange {
    /// Numbers the change and leaves it on `unit`.
    pub(crate) fn put(mut self, world: &mut World, unit: Entity) {
        let mut count = world.get_resource_or_init::<SeatChanges>();
        count.0 += 1;
        self.turn = count.0;
        world.entity_mut(unit).insert(self);
    }
}

/// A vehicle or a player guid, the transports a passenger rides (`0x74b8b0`): `HighGuid` `0xF150`,
/// or a player's (top nibble clear and a non-zero counter).
pub(crate) fn is_vehicle_transport(guid: u64) -> bool {
    let hi = (guid >> 32) as u32;
    (hi & 0xF0F0_0000) == 0xF050_0000
        || (hi & 0xF000_0000 == 0 && guid & 0x007F_FFFF_FFFF_FFFF != 0)
}

/// One passenger transition, with the seat's facts its events carry (`0x748810`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Transition {
    pub(crate) unit: u64,
    pub(crate) from: u8,
    pub(crate) to: u8,
    /// Seat flag `0x20000000`, the has-vehicle-UI bit.
    pub(crate) vehicle_ui: bool,
    /// `"Natural"`, `"Mechanical"` or `""`, from the seat's skin (`0xad8660`).
    pub(crate) skin: &'static str,
    /// The enter (`0x748810`) or exit (`0x74970f`) sound's `SoundEntries` name, or `""`.
    pub(crate) sound: String,
    /// Seat flag `0x800`, the control seat.
    pub(crate) control_seat: bool,
    /// The vehicle's `VehicleUIIndicator` id.
    pub(crate) indicator: u32,
}

/// `0x749fb0`'s event bits for a transition: 1 entering, 2 entered, 4 exiting, 8 exited.
pub(crate) fn event_bits(from: u8, to: u8) -> u8 {
    match to {
        0 if from == SEATED => 12,
        0 => 8,
        1 => 1,
        2 if from == 1 => 0,
        2 => 1,
        SEATED if from == 0 || from == SEATED => 3,
        SEATED => 2,
        4 => 4,
        5 if from == 4 => 0,
        5 => 4,
        _ => 0,
    }
}

/// A seat's skin word (`0x6137d0`'s table): 0 natural, 1 mechanical, else nothing.
pub(crate) fn skin_name(skin: i32) -> &'static str {
    match skin {
        0 => "Natural",
        1 => "Mechanical",
        _ => "",
    }
}

/// An animated enter or exit under way: when its state began and ends, and what the arc runs
/// with. The end and the arc are `0x74a200`'s, filled once the start pose is known.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Transit {
    pub(crate) start_s: f64,
    pub(crate) end_s: Option<f64>,
    /// Where the model stood when the state began.
    pub(crate) from: Option<TransitStart>,
    /// The enter waits for the vehicle's model to be up.
    pub(crate) loading: bool,
    /// The facing drawn now (`[record+0xbc]`), which a motion turns each frame (`0x747a30`).
    pub(crate) facing: f32,
    /// The facing on its transport the unit was left with, which a pre-delay's seat keeps
    /// (`[record+0xb8]`, `0x748b8f`).
    pub(crate) seat_facing: f32,
    pub(crate) gravity: f32,
    pub(crate) arc_scale: f32,
}

impl Transit {
    pub(crate) fn at(now: f64) -> Self {
        Self {
            start_s: now,
            end_s: None,
            from: None,
            loading: false,
            facing: 0.0,
            seat_facing: 0.0,
            gravity: 0.0,
            arc_scale: 1.0,
        }
    }
}

/// The place a motion starts from (`0x7489c0`): the model's position, the unit's own and its yaw in
/// the world, and what carries the positions from their post on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TransitStart {
    pub(super) at: Vec3,
    /// The unit's own position (`0x748b4a`), which its place is read from (`0x7482a0`).
    stood: Vec3,
    pub(super) yaw: f32,
    /// The object the start goes along with (`[record+0x40]`).
    guid: Option<u64>,
    along: Option<Along>,
}

/// A start's offset from the object it goes along with (`0x74a260`-`0x74a2a5`): from a unit's
/// position alone, or in any other object's own frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Along {
    offset: Vec3,
    /// [`TransitStart::stood`]'s (`0x74a2ab`-`0x74a2df`, `0x74a343`).
    stood: Vec3,
    unit: bool,
}

impl TransitStart {
    /// Where `unit`'s model stands (`0x748b24`), on the anchor its rig rides, else on its own
    /// frame; to go along with `guid`.
    fn take(world: &World, unit: Entity, guid: Option<u64>) -> Option<Self> {
        let anchor = world
            .get::<super::transit::TransitAnchor>(unit)
            .map(|a| a.0)
            .or_else(|| world.get::<super::ride::SeatRide>(unit).map(|r| r.anchor));
        let at = anchor
            .and_then(|a| world.get::<GlobalTransform>(a))
            .map(GlobalTransform::translation)
            .or_else(|| Some(world.get::<Transform>(unit)?.translation))?;
        // From none or a seat the unit's facing, up its rides (`0x748b7b`); from a change under way
        // the facing it had turned to (`0x748ba3`).
        let yaw = match world.get::<Transit>(unit) {
            Some(t) => t.facing,
            None => {
                let (_, yaw) = super::ride::world_frame(world, unit)?;
                // Only a vehicle's passenger is read through its ride (`0x717e6e`).
                shown_there(world, unit)
                    .zip(world.get::<TransportRider>(unit))
                    .filter(|(_, r)| is_vehicle_transport(r.transport_guid))
                    .map_or(yaw, |(shown, r)| yaw - r.local_orientation + shown)
            }
        };
        Some(Self {
            at,
            stood: super::ride::world_frame(world, unit)?.0,
            yaw,
            guid,
            along: None,
        })
    }

    /// The offset its object carries it by from here on, taken at the state's post
    /// (`0x74a200`); none for an object not held.
    fn fasten(&mut self, world: &World) {
        self.along = self.guid.and_then(|guid| {
            let e = held_unit(world, guid)?;
            let unit = world.get::<ObjectStore>(e).is_some_and(|s| s.is_unit());
            let (offset, stood) = if unit {
                let on = super::ride::world_frame(world, e)?.0;
                (self.at - on, self.stood - on)
            } else {
                let off = world.get::<Transform>(e)?.compute_affine().inverse();
                (
                    off.transform_point3(self.at),
                    off.transform_point3(self.stood),
                )
            };
            Some(Along {
                offset,
                stood,
                unit,
            })
        });
    }

    /// The start's place now (`0x747e90`): along with its object, or where it was once that is
    /// gone (`0x747f1d`). `unit` answers a held unit's place, `frame` any other object's frame.
    pub(super) fn now(
        &self,
        unit: impl Fn(u64) -> Option<Vec3>,
        frame: impl Fn(u64) -> Option<Transform>,
    ) -> Vec3 {
        self.carried(self.at, |a| a.offset, unit, frame)
    }

    /// The unit's own start now, carried the same (`0x7482da`, `0x74835a`).
    pub(super) fn stood_now(
        &self,
        unit: impl Fn(u64) -> Option<Vec3>,
        frame: impl Fn(u64) -> Option<Transform>,
    ) -> Vec3 {
        self.carried(self.stood, |a| a.stood, unit, frame)
    }

    fn carried(
        &self,
        still: Vec3,
        offset: impl Fn(&Along) -> Vec3,
        unit: impl Fn(u64) -> Option<Vec3>,
        frame: impl Fn(u64) -> Option<Transform>,
    ) -> Vec3 {
        self.guid
            .zip(self.along)
            .and_then(|(guid, a)| {
                Some(if a.unit {
                    unit(guid)? + offset(&a)
                } else {
                    frame(guid)?.transform_point(offset(&a))
                })
            })
            .unwrap_or(still)
    }
}

/// A monster move held whole for the vehicle's own seat anim (`0x74be10`, `0x748070`) until the
/// vehicle's grab event (`0x747930`, an enter) or throw event (`0x7481e0`, an exit), the vehicle's
/// anim ends (`0x749d50`), or the seat's fixed wait elapses, and never past 3 s. The move then runs
/// as it came ([`hold_move`]).
#[derive(Component, Clone, Debug)]
pub(crate) struct TransitWait {
    start_s: f64,
    /// The fixed wait's end, or `None` to wait for the grab event / vehicle's anim.
    until_s: Option<f64>,
    vehicle: Entity,
    /// The model told to play it ([`anim_model`]).
    model: Entity,
    /// The seat its grab or throw event names (`0x747930`, `0x7481e0`).
    seat: u8,
    /// An enter listens for the grab event, an exit for the throw (the passenger's flag `0x100`).
    entering: bool,
    /// Key-bone slot (`0..35`, excluding 26) for per-bone anims, or `None` for the whole model.
    key_bone: Option<u8>,
    /// The move, copied whole (`0x748170`) and run at the wait's end (`0x747990`).
    held: Option<Box<SessionEvent>>,
}

#[cfg(test)]
impl TransitWait {
    /// A wait on `vehicle`'s transition anim that never ends on its own, for tests of the
    /// passenger's flag `0x200` (`0x748073`).
    pub(crate) fn for_test(vehicle: Entity) -> Self {
        Self {
            start_s: f64::INFINITY,
            until_s: None,
            vehicle,
            model: vehicle,
            seat: 0,
            entering: false,
            key_bone: None,
            held: None,
        }
    }
}

/// `VehicleSeat.dbc` `FlagsB`: the vehicle turns to the passenger whose enter anim it plays
/// (`0x74bf41`).
const SEAT_FLAG_B_FACES_ENTERING: u32 = 0x80_0000;

/// A vehicle's forced facing target (`0x756db0`): the entering passenger, and the enter anim with
/// the bone it plays on, whose end clears it (`0x75734e`).
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct ForcedFacing {
    pub(crate) passenger: u64,
    anim: u16,
    /// As [`TransitWait`]'s.
    model: Entity,
    /// As [`TransitWait`]'s: a key-bone slot, or `None` for the whole model.
    key_bone: Option<u8>,
    start_s: f64,
}

#[cfg(test)]
impl ForcedFacing {
    /// One toward `passenger`, for a test of the facing.
    pub(crate) fn for_test(passenger: u64) -> Self {
        Self {
            passenger,
            anim: 0,
            model: Entity::PLACEHOLDER,
            key_bone: None,
            start_s: 0.0,
        }
    }
}

/// The longest a transport change waits for the vehicle (`0x748070`).
const VEHICLE_WAIT_MAX_S: f64 = 3.0;

/// `0x756f80`: a seat's vehicle-anim bone column maps `0..35` (excluding 26) to that M2
/// `KeyBoneID`, and anything `< 0`, `>= 35`, or `26` to the whole model (`None`).
pub(crate) fn vehicle_anim_bone(bone: i32) -> Option<u8> {
    u8::try_from(bone).ok().filter(|&b| b < 35 && b != 26)
}

/// Whether `ident` ends the wait of `seat`'s passenger: a grab event (`$VG0`..`$VG8`, `0x747930`
/// from `0x757060`) for one `entering`, a throw (`$VT0`..`$VT8`, `0x7481e0` from `0x7570f0`) for
/// one leaving. `'0'` matches any seat, `'1' + seat` that seat.
pub(crate) fn is_wait_event(ident: [u8; 4], entering: bool, seat: u8) -> bool {
    ident[..3] == *(if entering { b"$VG" } else { b"$VT" })
        && (ident[3] == b'0' || (ident[3] >= b'1' && ident[3] <= b'8' && seat == ident[3] - b'1'))
}

/// `0x74be10`'s seat test: the vehicle anim an enter (seat flag `0x400000`, column 33) or an exit
/// (`0x40000` for a unit whose extra flags carry `0x40`, else `0x80000`; column 34) plays on the
/// vehicle, its bone (`0x756f80`, columns 36-37), and the fixed wait under `0x8000000` (enter) or
/// `0x10000000` (exit), the seat's delay (columns 39-40) at most 3 s (`0x748070`).
pub(crate) fn vehicle_wait(
    seat: &VehicleSeatRec,
    entering: bool,
    flags2: u16,
) -> Option<(u16, Option<u8>, Option<f32>)> {
    let (flag, anim, bone) = if entering {
        (0x40_0000, seat.vehicle_anims[0], seat.vehicle_anim_bones[0])
    } else if flags2 & 0x40 != 0 {
        (0x4_0000, seat.vehicle_anims[1], seat.vehicle_anim_bones[1])
    } else {
        (0x8_0000, seat.vehicle_anims[1], seat.vehicle_anim_bones[1])
    };
    let anim = u16::try_from(anim).ok().filter(|&a| a <= 505)?;
    if seat.flags & flag == 0 {
        return None;
    }
    let fixed_flag = if entering { 0x800_0000 } else { 0x1000_0000 };
    let delay = if entering {
        seat.vehicle_enter_anim_delay
    } else {
        seat.vehicle_exit_anim_delay
    };
    Some((
        anim,
        vehicle_anim_bone(bone),
        (seat.flags & fixed_flag != 0).then(|| delay.min(3.0)),
    ))
}

/// The pre-delay states' end (`0x74a200`): the seat's delay, at most 10 s.
fn pre_delay_end(now: f64, delay: f32) -> f64 {
    now + f64::from(delay.min(10.0))
}

/// `0x749aa0`'s first state for an animated enter: the pre-delay with one, else the motion;
/// none for a seat that does not animate it (`flags & 0x1`, a speed).
pub(crate) fn enter_state(seat: &VehicleSeatRec) -> Option<u8> {
    (seat.flags & 0x1 != 0 && seat.enter_speed > 0.0001)
        .then_some(if seat.enter_pre_delay <= 0.0001 { 2 } else { 1 })
}

/// The same for an exit: the seat's exit bit, `0x8` for a voluntary exit and `0x8000` for any
/// other (`0x74bb60`), and a speed.
pub(crate) fn exit_state(seat: &VehicleSeatRec, voluntary: bool) -> Option<u8> {
    let bit = if voluntary { 0x8 } else { 0x8000 };
    (seat.flags & bit != 0 && seat.exit_speed > 0.0001)
        .then_some(if seat.exit_pre_delay <= 0.0001 { 5 } else { 4 })
}

/// The rest of a unit's passenger record: the seat row its last boarding named, and what its
/// frame update has told of its state.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SeatRecord {
    /// The vehicle the change tells of: the one boarded, else the one left (`0x74b0b7`-`0x74b0eb`),
    /// 0 for none.
    vehicle: u64,
    /// The vehicle and slot the change under way leaves (`[record+0x20]`, `[record+0x30]`), none
    /// from the ground; seated, the seat's own (`0x748b06`).
    old: Option<(u64, u8)>,
    /// The `Vehicle.dbc` id and slot of the seat row (`[record+0x50]`, `[record+0x54]`): the one
    /// boarded, kept off to the ground and dropped off to a boat (`0x74b213`-`0x74b269`).
    row: Option<(u32, u8)>,
    /// The state at the last post (`0x74ad70`).
    posted: u8,
    /// A change since, which the frame update posts (the record's flag `0x1`, cleared by
    /// `0x7489c0`).
    due: bool,
}

impl SeatRecord {
    /// One seated in `seat` of `vehicle`, for a test.
    #[cfg(test)]
    pub(super) fn seated(vehicle: u64, seat: u8) -> Self {
        Self {
            vehicle,
            old: Some((vehicle, seat)),
            row: None,
            posted: SEATED,
            due: false,
        }
    }

    /// A record of a change that leaves the vehicle and slot `old`, on the seat row `row`.
    #[cfg(test)]
    pub(super) fn for_test(old: (u64, u8), row: (u32, u8)) -> Self {
        Self {
            vehicle: old.0,
            old: Some(old),
            row: Some(row),
            posted: 0,
            due: false,
        }
    }

    /// The kept seat row.
    pub(super) fn seat<'t>(&self, tables: &'t VehicleTables) -> Option<&'t VehicleSeatRec> {
        let (vehicle, slot) = self.row?;
        tables.seat(vehicle, usize::from(slot))
    }

    /// The seat a pre-delay's passenger is still drawn on (`0x74ab82`).
    pub(super) fn left(&self) -> Option<(u64, u8)> {
        self.old
    }
}

/// The exits that wait while an update takes objects out of range (`0x749c20`), run once the last
/// is gone (`0x4d7391` -> `0x749cb0`).
#[derive(Resource, Default)]
pub(super) struct Rescues {
    removing: bool,
    queued: Vec<(Entity, bool)>,
}

/// An update begins taking objects out of range (`0x4d7230`): the exits it causes wait.
pub(crate) fn begin_removals(world: &mut World) {
    world.get_resource_or_init::<Rescues>().removing = true;
}

/// The last object is out of range (`0x749cb0`): each passenger still held begins its exit, from
/// the seat row it kept.
pub(crate) fn end_removals(world: &mut World) {
    let queued = std::mem::take(&mut *world.get_resource_or_init::<Rescues>()).queued;
    for (unit, allowed) in queued {
        let held = world.get::<Guid>(unit).is_some_and(|g| {
            world
                .get_resource::<GuidIndex>()
                .is_some_and(|i| i.0.get(&g.0) == Some(&unit))
        });
        if held && world.get::<Passenger>(unit).is_some() {
            begin(world, unit, None, None, allowed);
        }
    }
}

/// A vehicle's disable (`0x7576e0` at `0x734fd0`) or the loss of its vehicle data (`0x757bbc`):
/// each rider's transport clears under the server move's cue, which begins its exit. The unit we
/// drive queues a fall first (`0x75778d`); any other's try fails on its transport (`0x757796`).
pub(crate) fn vehicle_disabled(world: &mut World, vehicle: u64, held: Entity) {
    // No vehicle record, no forced facing target (`0x736184`).
    if let Ok(mut e) = world.get_entity_mut(held) {
        e.remove::<ForcedFacing>();
    }
    let mut riders = world.query_filtered::<(Entity, &TransportRider), With<Guid>>();
    let aboard: Vec<Entity> = riders
        .iter(world)
        .filter(|(_, r)| r.transport_guid == vehicle)
        .map(|(e, _)| e)
        .collect();
    for unit in aboard {
        if world.get::<benilla_session::net::Embodied>(unit).is_some() {
            crate::player::queue_fall(world);
        }
        crate::net::leave_transport(world, unit, Some(held), true);
    }
}

/// A unit's movement transport set in its packet's turn (`0x6ec400`, `0x6ea1d0`): the passenger is
/// told of a change to or from a vehicle ahead of the store (`0x6ec50c`, `0x6ea269`). `cue` is the
/// server move that carries it (`0x74b840`'s `0x20000000`).
pub(crate) fn set_ride(world: &mut World, unit: Entity, ride: Option<TransportRider>, cue: bool) {
    if world.get_entity(unit).is_err() {
        return;
    }
    let place = |r: &TransportRider| (r.transport_guid, r.seat);
    let held = world.get::<TransportRider>(unit).map(place);
    let to = ride.as_ref().map(place);
    let drawn = |world: &World| {
        let t = world.get::<Transform>(unit)?;
        Some(super::camera::yaw_of(t))
    };
    // Its movement facing in the world, off the transport it rides.
    let faces = |world: &World| {
        let r = world.get::<TransportRider>(unit)?;
        let t = world.get::<Transform>(held_unit(world, r.transport_guid)?)?;
        Some(super::camera::yaw_of(t) + r.local_orientation)
    };
    let (mut stood, mut shown) = (super::ride::world_frame(world, unit), drawn(world));
    change(world, unit, to, cue);
    // The held move the change ran first may have moved it since (`0x6ec514`).
    let now = world.get::<TransportRider>(unit).map(place);
    if now != held {
        (stood, shown) = (super::ride::world_frame(world, unit), drawn(world));
    }
    let faced = faces(world);
    let mut e = world.entity_mut(unit);
    match ride {
        Some(r) => e.insert(r),
        None => e.remove::<TransportRider>(),
    };
    let from = held.map(|(guid, _)| guid);
    if now == to && held != to {
        // That move made the change: told again, but placed no more (`0x6ec524`, `0x6ec796`).
        tell_seat(world, unit, stood, cue, from);
    } else if held != to {
        // What it shows turns with it (`0x6ec5b4`, `0x6ec6bf`).
        let frame = to.and_then(|(guid, _)| {
            let t = world.get::<Transform>(held_unit(world, guid)?)?;
            Some(super::camera::yaw_of(t))
        });
        let seat = to.is_some_and(|(guid, _)| is_vehicle_transport(guid));
        let shows = shown
            .filter(|_| to.is_none() || frame.is_some())
            .and_then(|drawn| crate::net::turn_into_frame(world, unit, drawn, faced, frame, seat));
        // Off its vehicle it stands where that carried it, faced as it was (`0x6ec56c`).
        if let (Some((at, yaw)), None) = (stood, to) {
            if let Some(mut own) = world.get_mut::<Transform>(unit) {
                own.translation = at;
                own.rotation = Quat::from_rotation_y(shows.unwrap_or(yaw));
            }
        }
        carry_seat(world, unit, stood, cue, from);
    }
}

/// The mover tells of a server's change of its transport as it is made, from where it `stood`
/// (`0x6f0c9c`-`0x6f0cd7`): the seat it then holds, and nothing for any other unit. `from` is the
/// transport it held before.
fn tell_seat(
    world: &mut World,
    unit: Entity,
    stood: Option<(Vec3, f32)>,
    told: bool,
    from: Option<u64>,
) -> Option<(Option<crate::player::SeatHold>, f32)> {
    let me = world.get_resource::<SelfGuid>().and_then(|g| g.0);
    let moves = world
        .get_resource::<crate::player::Player>()
        .and_then(|p| p.mover(me));
    let guid = world.get::<Guid>(unit).map(|g| g.0);
    let (Some(stood), Some(guid)) = (stood, guid.filter(|_| guid == moves)) else {
        return None;
    };
    let hold = super::ride::seat_of(world, guid);
    let vehicle =
        hold.and_then(|h| super::ride::world_frame(world, held_unit(world, h.pose.guid)?));
    let on = hold.zip(vehicle).map(|(hold, (at, yaw))| {
        let [x, y, z] =
            benilla_assets::coords::bevy_to_wow(Quat::from_rotation_y(-yaw) * (stood.0 - at));
        benilla_protocol::messages::TransportPose {
            pos: benilla_protocol::wire::Vector3d { x, y, z },
            orientation: (stood.1 - yaw).rem_euclid(std::f32::consts::TAU),
            ..hold.pose
        }
    });
    let sender = world
        .get_resource::<benilla_session::net::NetCommands>()
        .map(|n| n.0.clone());
    let mut player = world.get_resource_mut::<crate::player::Player>()?;
    // Onto another transport's seat, the change stops a swim first (`0x6ec717`), so its message
    // swims no more; a seat on the same one changes nothing more than the seat (`0x6ec517`-
    // `0x6ec524`). Off a seat nothing swims: the boarding stopped it, and no swim starts with a
    // transport (`0x730d75`).
    if let Some(onto) = on.map(|p| p.guid).filter(|&g| Some(g) != from) {
        player.board_stops_swim(onto);
    }
    // Refused under a path without `0x400` (`0x71ef4b`), as no `0x38d` is let through (`0x9904e0`).
    let tells = told && !player.control_lost && (player.reseat || !player.path_holds());
    if let Some(sender) = sender.filter(|_| tells) {
        crate::player::transport_changed(&sender, &mut player, stood, on);
    }
    Some((hold, stood.1))
}

/// The mover carries its seat on its packets from its change on, which it tells of ([`tell_seat`]).
/// Its camera, relative to its facing, turns with it as the seat's place faces it.
fn carry_seat(
    world: &mut World,
    unit: Entity,
    stood: Option<(Vec3, f32)>,
    told: bool,
    from: Option<u64>,
) {
    let Some((hold, facing)) = tell_seat(world, unit, stood, told, from) else {
        return;
    };
    let Some(mut player) = world.get_resource_mut::<crate::player::Player>() else {
        return;
    };
    if player.reseat {
        player.seat = hold;
        return;
    }
    let turn = player.hold_seat(hold, hold.map_or(facing, |h| h.facing()));
    if turn != 0.0 {
        let mut cams = world.query::<&mut crate::player::FlyCam>();
        for mut cam in cams.iter_mut(world) {
            cam.turn(turn);
        }
    }
}

/// A server move takes the unit we drive off its seat, onto the ground or `deck`, whose frame the
/// mover then keeps itself (`0x73c926`).
pub(crate) fn leave_seat(world: &mut World, unit: Entity, deck: Option<u64>) {
    let seat = world
        .get::<TransportRider>(unit)
        .map(|r| r.transport_guid)
        .filter(|&g| is_vehicle_transport(g));
    if seat.is_some() {
        let stood = super::ride::world_frame(world, unit);
        change(world, unit, deck.map(|d| (d, -1)), true);
        world.entity_mut(unit).remove::<TransportRider>();
        carry_seat(world, unit, stood, deck.is_none(), seat);
    }
}

/// The transport change's passenger leg: nothing for the transport and seat already held, or with
/// no vehicle on either side.
fn change(world: &mut World, unit: Entity, to: Option<(u64, i8)>, cue: bool) {
    let held = world
        .get::<TransportRider>(unit)
        .map(|r| (r.transport_guid, r.seat));
    let vehicle = |t: Option<(u64, i8)>| t.is_some_and(|(g, _)| is_vehicle_transport(g));
    if held != to && (vehicle(held) || vehicle(to)) {
        update_transport(world, unit, to, cue);
    }
}

/// `0x74cf30`, `0x74b200`: the passenger's change to the seat `to` names on a held vehicle, or to
/// none.
fn update_transport(world: &mut World, unit: Entity, to: Option<(u64, i8)>, cue: bool) {
    let ride = world.get::<TransportRider>(unit).copied();
    // A ride its create block brought is seated already (`0x7498e0`).
    if world.get::<Passenger>(unit).is_none() {
        if let Some(seat) = ride.and_then(|r| boarded(world, (r.transport_guid, r.seat))) {
            begin(world, unit, Some(seat), None, false);
        }
    }
    let target = to.and_then(|t| boarded(world, t));
    let held = world.get::<Passenger>(unit).copied();
    let settled = match (target, held) {
        (None, None) => true,
        // An exit under way has left its transport.
        (None, Some(h)) => matches!(h.state, 4 | 5),
        (Some(t), Some(h)) => {
            matches!(h.state, 1..=3) && (t.vehicle, t.seat) == (h.vehicle, h.seat)
        }
        (Some(_), None) => false,
    };
    if settled {
        return;
    }
    let kept = world.get_resource::<VehicleTables>().and_then(|tables| {
        let flags_b = record_of(world, unit)?.seat(tables)?.flags_b;
        Some(flags_b & 0x100_0000 != 0)
    });
    let allowed = cue || (target.is_none() && kept.unwrap_or(false));
    // Only one that sat on a vehicle waits (`0x74b2bc`).
    let sat = record_of(world, unit).is_some_and(|r| r.old.is_some());
    if target.is_none() && sat {
        if let Some(mut rescues) = world
            .get_resource_mut::<Rescues>()
            .filter(|rescues| rescues.removing)
        {
            rescues.queued.push((unit, allowed));
            return;
        }
    }
    // A vehicle not held is a change to none, which keeps the row (`0x74cfd9`).
    let to = to
        .map(|(guid, _)| guid)
        .filter(|&g| !is_vehicle_transport(g) || held_unit(world, g).is_some());
    begin(world, unit, target, to, allowed);
}

/// A seat to begin on: its vehicle, with its `Vehicle.dbc` id, and slot.
#[derive(Clone, Copy)]
struct Boarded {
    vehicle: u64,
    id: u32,
    seat: u8,
}

/// The seat a transport and seat byte name, on a held unit with a vehicle record; a unit without
/// one takes nobody (`0x74b810`).
fn boarded(world: &World, (guid, seat): (u64, i8)) -> Option<Boarded> {
    let id = vehicle_id(world, guid).filter(|_| is_vehicle_transport(guid))?;
    let seat = u8::try_from(seat).ok()?;
    Some(Boarded {
        vehicle: guid,
        id,
        seat,
    })
}

/// The held unit `guid` names.
fn held_unit(world: &World, guid: u64) -> Option<Entity> {
    world.get_resource::<GuidIndex>()?.0.get(&guid).copied()
}

/// The `Vehicle.dbc` id of the held unit `guid`.
fn vehicle_id(world: &World, guid: u64) -> Option<u32> {
    Some(world.get::<Vehicle>(held_unit(world, guid)?)?.id)
}

/// The unit's record, or for a passenger without one its vehicle's row as it stands.
fn record_of(world: &World, unit: Entity) -> Option<SeatRecord> {
    world.get::<SeatRecord>(unit).copied().or_else(|| {
        let p = world.get::<Passenger>(unit)?;
        Some(SeatRecord {
            vehicle: p.vehicle,
            old: Some((p.vehicle, p.seat)),
            row: vehicle_id(world, p.vehicle).map(|id| (id, p.seat)),
            posted: p.state,
            due: false,
        })
    })
}

/// `0x749aa0`: the change begins, animated where `allowed` and the seat row's flag and speed say
/// so. A monster move held for the vehicle's anim runs first (`0x749aa8`), and the change then
/// begins from the state that left. `to` is the transport changed to, a boat's included, whose
/// change has no seat row and so no motion and no event facts (`0x74b266`).
fn begin(world: &mut World, unit: Entity, seat: Option<Boarded>, to: Option<u64>, allowed: bool) {
    end_wait(world, unit);
    let held = world.get::<Passenger>(unit).copied();
    let mut record = record_of(world, unit).unwrap_or(SeatRecord {
        vehicle: 0,
        old: None,
        row: None,
        posted: 0,
        due: false,
    });
    // The seat left, by the state it is left in (`0x749ab5`): the one boarded from a motion or a
    // seat, none from the ground or an exit's motion, the last one's from a pre-delay.
    record.old = match held {
        Some(h) if matches!(h.state, 2 | SEATED) => Some((h.vehicle, h.seat)),
        Some(h) if matches!(h.state, 1 | 4) => record.old,
        _ => None,
    };
    record.vehicle = seat.map_or(record.old.map_or(0, |(v, _)| v), |s| s.vehicle);
    match (seat, to) {
        (Some(s), _) => record.row = Some((s.id, s.seat)),
        (None, Some(_)) => record.row = None,
        (None, None) => {}
    }
    let voluntary = exit_voluntary(world, unit);
    let animated = world
        .get_resource::<VehicleTables>()
        .and_then(|tables| record.seat(tables))
        .filter(|_| allowed)
        .and_then(|row| match seat {
            Some(_) => enter_state(row),
            None => exit_state(row, voluntary),
        });
    let next = match seat {
        Some(s) => Some(Passenger {
            vehicle: s.vehicle,
            seat: s.seat,
            state: animated.unwrap_or(SEATED),
        }),
        None => animated.map(|state| {
            let (vehicle, seat) = record.old.unwrap_or((0, u8::MAX));
            Passenger {
                vehicle,
                seat,
                state,
            }
        }),
    };
    set_state(world, unit, next, record, to);
    if world.get::<Guid>(unit).is_none() {
        return;
    }
    // The ride is still the one before the change, whose store follows (`0x6ec50c`).
    let from = world.get::<TransportRider>(unit);
    let change = SeatChange {
        turn: 0,
        state: next.map_or(0, |p| p.state),
        vehicle: record.vehicle,
        row: record.row,
        allowed,
        from: from.map_or(0, |r| r.transport_guid),
        // A seat leads to its vehicle, a create's too, which names no transport here.
        to: to.or(seat.map(|s| s.vehicle)).unwrap_or(0),
    };
    change.put(world, unit);
}

/// The facing `unit` shows on its seat, where it turns there (`+0xaa0`).
fn shown_there(world: &World, unit: Entity) -> Option<f32> {
    world
        .get::<crate::net::DisplayFacing>(unit)
        .and_then(crate::net::DisplayFacing::deck)
}

fn now_s(world: &World) -> f64 {
    world
        .get_resource::<Time<Real>>()
        .map_or(0.0, Time::elapsed_secs_f64)
}

/// The state setter (`0x7489c0`): the state `next` as of now, with the place its motion starts
/// from. That goes along with the unit's own transport in a pre-delay (`0x748ad3`), with the
/// transport changed to, `to`, in a motion (`0x748ac0`). The frame update owes its post.
fn set_state(
    world: &mut World,
    unit: Entity,
    next: Option<Passenger>,
    mut record: SeatRecord,
    to: Option<u64>,
) {
    let Some(&Guid(guid)) = world.get::<Guid>(unit) else {
        return;
    };
    let now = now_s(world);
    let state = next.map_or(0, |p| p.state);
    debug!(
        "vehicle: passenger {guid:#x} state {} -> {state} on {:#x} row {:?} at {now:.3} s",
        world.get::<Passenger>(unit).map_or(0, |p| p.state),
        record.vehicle,
        record.row
    );
    let left = world.get::<Passenger>(unit).map_or(0, |p| p.state);
    let ride = world.get::<TransportRider>(unit).copied();
    let turned = world.get::<Transit>(unit).map(|t| t.facing);
    let transit = matches!(state, 1 | 2 | 4 | 5).then(|| {
        let along = match state {
            1 | 4 => ride.map(|r| r.transport_guid),
            _ => to,
        };
        let delay = world
            .get_resource::<VehicleTables>()
            .and_then(|tables| record.seat(tables))
            .and_then(|row| match state {
                1 => Some(row.enter_pre_delay),
                4 => Some(row.exit_pre_delay),
                _ => None,
            });
        let from = TransitStart::take(world, unit, along);
        Transit {
            end_s: delay.map(|d| pre_delay_end(now, d)),
            from,
            facing: from.map_or(0.0, |f| f.yaw),
            // `0x748b8f`, or from a change under way the facing it had turned to (`0x748ba3`).
            seat_facing: turned
                .or_else(|| shown_there(world, unit))
                .or(ride.map(|r| r.local_orientation))
                .unwrap_or(0.0),
            ..Transit::at(now)
        }
    });
    if let Some(p) = next.filter(|p| p.state == SEATED) {
        record.old = Some((p.vehicle, p.seat));
    }
    record.due = true;
    let mut e = world.entity_mut(unit);
    e.insert(record);
    match next {
        Some(p) => e.insert(p),
        None => e.remove::<Passenger>(),
    };
    match transit {
        Some(t) => e.insert(t),
        None => e.remove::<Transit>(),
    };
    let me = world
        .get_resource::<SelfGuid>()
        .is_some_and(|g| g.0 == Some(guid));
    // Every state change clears our seat's stop.
    if me {
        if let Some(mut stop) = world.get_resource_mut::<super::SeatStop>() {
            stop.at = None;
        }
    }
    // A dead passenger's seat, ended or on its exit's motion, held its death anim back
    // (`0x748cd6`-`0x748cf2`).
    if left != 5 && matches!(state, 0 | 5) {
        crate::player::death::seat_left_dead(world, guid);
    }
    // The slider update when the passenger or its vehicle is the mover (`0x748eae`), then the
    // mover sync of our own seated or cleared state (`0x748fd1`, `0x748ff4`).
    let mover = world
        .get_resource::<super::control::MoverGlobal>()
        .map_or(0, |m| m.0);
    if mover != 0 && (mover == guid || mover == record.vehicle) {
        super::control::update_sliders(world, Some(mover));
    }
    if me && matches!(state, 0 | SEATED) {
        crate::player::mover_sync::sync_at_site(world, true);
    }
}

/// A unit whose extra movement flags carry the voluntary exit (`0x40`).
fn exit_voluntary(world: &World, unit: Entity) -> bool {
    world
        .get::<super::aim::MoveFlags2>(unit)
        .is_some_and(|f| f.0 & EXIT_VOLUNTARY != 0)
}

/// The extra movement flag of a voluntary vehicle exit (`0x98b5b0`).
const EXIT_VOLUNTARY: u16 = 0x40;

/// A monster move's voluntary-exit byte onto its unit (`0x73f590` -> `0x74b9b0`), whatever else the
/// move does.
pub(crate) fn set_exit_voluntary(world: &mut World, unit: Entity, voluntary: bool) {
    match world.get_mut::<super::aim::MoveFlags2>(unit) {
        Some(mut flags) => {
            flags.0 = if voluntary {
                flags.0 | EXIT_VOLUNTARY
            } else {
                flags.0 & !EXIT_VOLUNTARY
            };
        }
        None if voluntary => {
            world
                .entity_mut(unit)
                .insert(super::aim::MoveFlags2(EXIT_VOLUNTARY));
        }
        None => {}
    }
}

/// Whether the monster move `ev`, onto `transport`'s `seat` or none, is taken here, to be held whole
/// for the vehicle's own seat anim (`0x74c040`), which then starts. A move held already is dropped
/// with its wait (`0x74c052`, `0x74c05d` -> `0x747910`).
pub(crate) fn hold_move(
    world: &mut World,
    unit: Entity,
    transport: Option<u64>,
    seat: i8,
    ev: &SessionEvent,
) -> bool {
    world.entity_mut(unit).remove::<TransitWait>();
    // None for the ride already held (`0x74bcc2`-`0x74bcd6`).
    let held = world
        .get::<TransportRider>(unit)
        .map(|r| (r.transport_guid, r.seat));
    if held == transport.map(|t| (t, seat))
        || seat_anim_ahead(world, unit, transport, seat).is_none()
    {
        return false;
    }
    requeue_on_mount(world);
    // The unit's queued moves run ahead of the wait (`0x74c08a`), with no cue of their own.
    if let Some(guid) = world.get::<Guid>(unit).map(|g| g.0) {
        crate::player::flush_for_move(world, guid);
    }
    crate::net::flush_relay(world, unit, false);
    // Asked again of the seat that leaves it on (`0x74c0be`): with no anim it runs now (`0x74c0cd`).
    let Some((vehicle, slot, entering, (anim, key_bone, fixed), faces)) =
        seat_anim_ahead(world, unit, transport, seat)
    else {
        crate::net::run_monster_move(world, ev.clone(), true);
        return true;
    };
    let now = now_s(world);
    let model = anim_model(vehicle, world.get::<MountChild>(vehicle));
    debug!(
        "vehicle: a move of {unit} waits for its vehicle's anim {anim} on {model} (bone \
         {key_bone:?}, fixed {fixed:?}) at {now:.3} s"
    );
    let _ = world.run_system_cached_with(play_vehicle_anim, (vehicle, anim, key_bone));
    if let Some(passenger) = world.get::<Guid>(unit).map(|g| g.0).filter(|_| faces) {
        world.entity_mut(vehicle).insert(ForcedFacing {
            passenger,
            anim,
            model,
            key_bone,
            start_s: now,
        });
    }
    // An exit's anim on the ride loop's own bone takes it over (`0x7479e0`).
    if !entering {
        let mut commands = world.commands();
        if let Some(kb) = key_bone {
            super::ride::unclaim_queued(&mut commands, model, unit, Some(kb));
        }
        match key_bone {
            None => super::ride::end_ride_loop(&mut commands, vehicle, slot),
            Some(kb) => super::ride::key_bones(&mut commands, vehicle, move |p, _| {
                p.forget_vehicle_ride(unit, kb);
            }),
        }
        world.flush();
    }
    world.entity_mut(unit).insert(TransitWait {
        start_s: now,
        until_s: fixed.map(|f| now + f64::from(f)),
        vehicle,
        model,
        seat: slot,
        entering,
        key_bone,
        held: Some(Box::new(ev.clone())),
    });
    true
}

/// A unit's model not yet built, which queues the seat anims asked of it.
pub(super) type Unbuilt = (
    With<benilla_session::net::NetEntity>,
    Without<crate::units::creature_anim::AnimDriver>,
    Without<crate::units::entities::VisualAttached>,
);

/// [`Unbuilt`], for one read off the world.
fn is_loading(world: &World, model: Entity) -> bool {
    world
        .get::<benilla_session::net::NetEntity>(model)
        .is_some()
        && world
            .get::<crate::units::creature_anim::AnimDriver>(model)
            .is_none()
        && world
            .get::<crate::units::entities::VisualAttached>(model)
            .is_none()
}

/// A vehicle first built with a mount gets its mount model only once its body's has loaded, where
/// 12340 has both to queue on at once: what was asked moves to the mount.
fn requeue_on_mount(world: &mut World) {
    for (body, mount) in world.run_system_cached(queued_bodies).unwrap_or_default() {
        use crate::units::creature_anim::LoadSeat;
        // A mount already gone takes nothing over.
        if world.get_entity(mount).is_err() {
            continue;
        }
        let mut queue = world
            .entity_mut(body)
            .take::<LoadSeat>()
            .unwrap_or_default();
        if let Some(mut later) = world.entity_mut(mount).take::<LoadSeat>() {
            queue.0.append(&mut later.0);
        }
        world.entity_mut(mount).insert(queue);
        if let Some(rides) = world.entity_mut(body).take::<super::VehicleSeatLoop>() {
            world.entity_mut(mount).insert(rides);
        }
        if let Some(mut facing) = world.get_mut::<ForcedFacing>(body) {
            if facing.model == body {
                facing.model = mount;
            }
        }
        for mut wait in world.query::<&mut TransitWait>().iter_mut(world) {
            if wait.model == body {
                wait.model = mount;
            }
        }
        for mut ride in world
            .query::<&mut super::ride::RideQueued>()
            .iter_mut(world)
        {
            if ride.model == body {
                ride.model = mount;
            }
        }
    }
}

/// `0x74bcb0`: the seat anim a monster move waits on, on the vehicle boarded, by the seat taken, or
/// on the one left, by the seat left: the vehicle, the slot, whether it enters, [`vehicle_wait`]'s
/// answer, and whether the vehicle turns to the entering unit (`0x74bf41`). None on a vehicle with no
/// model to play it (`0x756ca0`); a vehicle that mirrors the one
/// it rides plays on that one (`0x757000`), which is #1476.
#[allow(clippy::type_complexity)] // one answer, named above
fn seat_anim_ahead(
    world: &World,
    unit: Entity,
    transport: Option<u64>,
    seat: i8,
) -> Option<(Entity, u8, bool, (u16, Option<u8>, Option<f32>), bool)> {
    let ride = world
        .get::<TransportRider>(unit)
        .map(|r| (r.transport_guid, r.seat));
    let to = transport.map(|t| (t, seat));
    let entering = transport.is_some_and(is_vehicle_transport);
    let side = boarded(world, if entering { to? } else { ride? })?;
    let row = world
        .get_resource::<VehicleTables>()?
        .seat(side.id, usize::from(side.seat))?;
    let flags2 = world.get::<super::aim::MoveFlags2>(unit).map_or(0, |f| f.0);
    let wait = vehicle_wait(row, entering, flags2)?;
    let vehicle = held_unit(world, side.vehicle)?;
    let model = anim_model(vehicle, world.get::<MountChild>(vehicle));
    // `0x756ca0` asks for a model, loaded or not.
    (world
        .get::<benilla_assets::ModelAnimations>(model)
        .is_some()
        || is_loading(world, model))
    .then_some(())?;
    let faces = entering && row.flags_b & SEAT_FLAG_B_FACES_ENTERING != 0;
    Some((vehicle, side.seat, entering, wait, faces))
}

fn play_vehicle_anim(
    In((vehicle, anim, key_bone)): In<(Entity, u16, Option<u8>)>,
    mut commands: Commands,
    mut waits: VehicleWaits,
) {
    waits.play(&mut commands, vehicle, anim, key_bone);
}

/// The unit's wait ends (`0x748230`): the monster move it held runs whole, in this call
/// (`0x747990`).
fn end_wait(world: &mut World, unit: Entity) {
    let Some(wait) = world
        .get_entity_mut(unit)
        .ok()
        .and_then(|mut e| e.take::<TransitWait>())
    else {
        return;
    };
    debug!(
        "vehicle: {unit} done waiting for its vehicle after {:.3} s",
        now_s(world) - wait.start_s
    );
    if let Some(ev) = wait.held {
        crate::net::run_monster_move(world, *ev, true);
    }
}

/// The move queue's flush on `unit` (`0x6ed7e0`), its passenger leg (`0x6ed7f9`-`0x6ed829`): a
/// record waiting on its vehicle's anim stops waiting and runs its held move inside the call
/// (`0x748230` at `0x6ed822`).
pub(crate) fn flush_transit_wait(world: &mut World, unit: Entity) {
    end_wait(world, unit);
}

/// A unit the tracking has something to do for: it rides or is seated.
type OnTransport = Or<(With<TransportRider>, With<Passenger>)>;

/// What the tracking reads of a unit; one leaving view, its [`Guid`] gone, is no passenger.
type Tracked = (
    Entity,
    Option<&'static TransportRider>,
    Option<&'static Passenger>,
);

/// After the poll: the waits that are over run their held moves, then each rider whose seat no
/// packet's own change brought is seated or unseated without a motion: a create's ride
/// (`0x7498e0`), and one whose vehicle or vehicle record came or went since.
pub(super) fn track_passengers(
    world: &mut World,
    units: &mut QueryState<Tracked, (With<ObjectStore>, With<Guid>, OnTransport)>,
) {
    let now = now_s(world);
    requeue_on_mount(world);
    // A seat's stop lasts 2 s at most (`0x74af70`).
    if let Some(mut stop) = world
        .get_resource_mut::<super::SeatStop>()
        .filter(|s| s.at.is_some_and(|at| now - at >= super::SEAT_STOP_SECS))
    {
        stop.at = None;
    }
    for unit in world.run_system_cached(waits_over).unwrap_or_default() {
        end_wait(world, unit);
    }
    for vehicle in world.run_system_cached(facings_over).unwrap_or_default() {
        world.entity_mut(vehicle).remove::<ForcedFacing>();
    }
    let astray: Vec<(Entity, Option<(u64, i8)>)> = units
        .iter(world)
        .filter_map(|(e, rider, held)| {
            let ride = rider.map(|r| (r.transport_guid, r.seat));
            let wanted = ride.and_then(|r| boarded(world, r));
            let agrees = match (wanted, held) {
                (None, None) => true,
                (None, Some(h)) => matches!(h.state, 4 | 5),
                (Some(w), Some(h)) => {
                    matches!(h.state, 1..=3) && (w.vehicle, w.seat) == (h.vehicle, h.seat)
                }
                (Some(_), None) => false,
            };
            (!agrees).then_some((e, ride.filter(|_| wanted.is_some())))
        })
        .collect();
    for (unit, ride) in astray {
        update_transport(world, unit, ride, false);
    }
}

/// The bodies still holding what was asked of them while loading, each with its mount.
#[allow(clippy::type_complexity)] // one filter, named above
fn queued_bodies(
    bodies: Query<
        (Entity, &MountChild),
        (
            With<crate::units::creature_anim::LoadSeat>,
            Without<crate::units::creature_anim::AnimDriver>,
            Without<crate::units::entities::VisualAttached>,
        ),
    >,
) -> Vec<(Entity, Entity)> {
    bodies.iter().map(|(body, mount)| (body, mount.0)).collect()
}

/// The units whose wait is over.
fn waits_over(
    held: Query<(Entity, &TransitWait), With<Guid>>,
    waits: VehicleWaits,
    time: Option<Res<Time<Real>>>,
) -> Vec<Entity> {
    let now = time.map_or(0.0, |t| t.elapsed_secs_f64());
    held.iter()
        .filter(|(_, w)| waits.done(w, now))
        .map(|(e, _)| e)
        .collect()
}

/// The vehicles' grab and throw keys (`0x757060` at `0x732875`, `0x7570f0` at `0x73293c`), in their
/// handler: each passenger whose wait such a key ends ([`is_wait_event`]) runs its held move there
/// (`0x748230` -> `0x747990`), which re-picks its base for the animate that follows.
pub(crate) fn answer_vehicle_keys(
    world: &mut World,
    keys: &mut bevy::ecs::system::SystemState<
        MessageReader<'static, 'static, crate::units::creature_anim::AnimSoundEvent>,
    >,
    waiting: &mut QueryState<(Entity, &TransitWait), With<Guid>>,
) {
    let fired: Vec<(Entity, [u8; 4])> = keys
        .get_mut(world)
        .read()
        .filter(|key| key.ident[..2] == *b"$V")
        .map(|key| (key.entity, key.ident))
        .collect();
    for (model, ident) in fired {
        let over: Vec<Entity> = waiting
            .iter(world)
            .filter(|(_, w)| w.until_s.is_none() && w.model == model)
            .filter(|(_, w)| is_wait_event(ident, w.entering, w.seat))
            .map(|(unit, _)| unit)
            .collect();
        for unit in over {
            end_wait(world, unit);
            world.write_message(crate::units::creature_anim::KeyPlay::Moved(unit));
        }
    }
}

/// Whether a passenger waits on its vehicle's anim, the one thing a key can end.
pub(super) fn a_passenger_waits(waiting: Query<(), With<TransitWait>>) -> bool {
    !waiting.is_empty()
}

/// The vehicles whose forced facing target's enter anim has ended or been cut short (`0x757356`).
fn facings_over(
    held: Query<(Entity, &ForcedFacing)>,
    waits: VehicleWaits,
    time: Option<Res<Time<Real>>>,
) -> Vec<Entity> {
    let now = time.map_or(0.0, |t| t.elapsed_secs_f64());
    held.iter()
        .filter(|&(e, f)| {
            let waited = now - f.start_s;
            waits.anim_over(e, f.model, f.key_bone, waited, now)
                || waits.anim_replaced(f.model, f.anim, f.key_bone, waited, now)
        })
        .map(|(e, _)| e)
        .collect()
}

/// The vehicle-anim wait's reads and its play: who waits, the vehicle's animation state, and the
/// one-shot that plays the seat anim on the vehicle's model ([`anim_model`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct VehicleWaits<'w, 's> {
    anims: Query<
        'w,
        's,
        (
            &'static crate::units::creature_anim::AnimDriver,
            &'static benilla_world::rig_anim::AnimPlayer,
            &'static benilla_assets::ModelAnimations,
        ),
    >,
    /// The mounted vehicles' mounts.
    mounts: Query<'w, 's, &'static MountChild>,
    /// The models whose queue has yet to play.
    queued: Query<'w, 's, (), With<crate::units::creature_anim::LoadSeat>>,
    /// The models that queue what is asked of them.
    unbuilt: Query<'w, 's, (), Unbuilt>,
    anim_data: Option<Res<'w, crate::units::creature_anim::AnimData>>,
    clock: Option<Res<'w, benilla_world::rig_anim::AnimClock>>,
    time: Option<Res<'w, Time>>,
    seq: Option<ResMut<'w, crate::units::creature_anim::PlaySeq>>,
    out: Option<MessageWriter<'w, crate::units::creature_anim::EmoteAnim>>,
}

impl VehicleWaits<'_, '_> {
    fn model(&self, vehicle: Entity) -> Entity {
        anim_model(vehicle, self.mounts.get(vehicle).ok())
    }

    /// Play the seat's anim on the vehicle (`0x756f80`): on `key_bone`'s subtree when in `0..35`
    /// (excluding 26), else on the whole model.
    fn play(&mut self, commands: &mut Commands, vehicle: Entity, anim: u16, key_bone: Option<u8>) {
        let model = self.model(vehicle);
        if self.unbuilt.contains(model) {
            let ask = crate::units::creature_anim::QueuedSeat {
                anim,
                key_bone,
                ride: None,
                at_ms: self.now_ms(0.0),
            };
            commands.queue(move |world: &mut World| {
                crate::units::creature_anim::LoadSeat::push(world, model, ask);
            });
            return;
        }
        if let Some(kb) = key_bone {
            let catalog = self.anim_data.as_deref().map(|d| &d.0);
            if let Ok((_, _, anims)) = self.anims.get(model) {
                if let Some(bone) = anims.pose.key_bone(kb) {
                    if let Some(clip) =
                        crate::units::creature_anim::resolved_clip_index(anims, anim, catalog)
                    {
                        let clip_data = anims.clips[clip].clone();
                        super::ride::key_bones(commands, vehicle, move |p, clock| {
                            p.play_vehicle_key_bone(bone, clip as u16, &clip_data, clock);
                        });
                    }
                }
            }
            return;
        }
        let seq = self.seq.as_mut().map_or(0, |s| s.next());
        if let Some(out) = self.out.as_mut() {
            out.write(crate::units::creature_anim::EmoteAnim {
                entity: model,
                anim_id: anim,
                seq,
                via_player: false,
                play: crate::units::creature_anim::AnimPlayFlags(
                    crate::units::creature_anim::AnimPlayFlags::SEAT,
                ),
            });
        }
    }

    /// The wait is over: its fixed time has passed (`0x748070`), the vehicle's anim has ended, or 3 s
    /// have passed (`0x7490c0`). The anim's grab or throw key ends it in its own handler
    /// ([`answer_vehicle_keys`]).
    fn done(&self, w: &TransitWait, now: f64) -> bool {
        let waited = now - w.start_s;
        if waited >= VEHICLE_WAIT_MAX_S {
            return true;
        }
        if let Some(until) = w.until_s {
            return now >= until;
        }
        self.anim_over(w.vehicle, w.model, w.key_bone, waited, now)
    }

    /// The seat anim `model` was told to play for `vehicle` `waited` seconds ago, on `key_bone`'s
    /// subtree or the whole model, has ended.
    fn anim_over(
        &self,
        vehicle: Entity,
        model: Entity,
        key_bone: Option<u8>,
        waited: f64,
        now: f64,
    ) -> bool {
        // A change of mount model ends every seat anim (`0x717910` -> `0x7578d0`).
        if self.model(vehicle) != model {
            return true;
        }
        // Queued on a loading model, it has not played.
        if self.queued.contains(model) {
            return false;
        }
        let now_ms = self.now_ms(now);
        if let Some(kb) = key_bone {
            let Ok((_, player, anims)) = self.anims.get(model) else {
                return waited > 0.1;
            };
            let Some(bone) = anims.pose.key_bone(kb) else {
                return waited > 0.1;
            };
            let Some(state) = player.bone(bone) else {
                // Inserted via commands on the first frame; if still absent after a frame, done.
                return waited > 0.1;
            };
            let slot = state.current;
            let period = slot.period_ms();
            let window_ended = slot.clip.is_none()
                || slot.is_finished(now_ms)
                || (slot.looping && period > 0 && now_ms >= slot.start_ms + period - 1);
            return window_ended;
        }
        let catalog = self.anim_data.as_deref().map(|d| &d.0);
        let live = self.anims.get(model).is_ok_and(|(drv, player, anims)| {
            crate::units::creature_anim::oneshot_is_live(drv, player, anims, catalog, now_ms)
        });
        // The play lands a frame after it is sent.
        !live && waited > 0.1
    }

    /// Another anim has taken the place of the seat anim `anim`, whose cut is an end to the vehicle
    /// too (`0x73c090`).
    fn anim_replaced(
        &self,
        model: Entity,
        anim: u16,
        key_bone: Option<u8>,
        waited: f64,
        now: f64,
    ) -> bool {
        let Ok((drv, player, anims)) = self.anims.get(model) else {
            return false;
        };
        let catalog = self.anim_data.as_deref().map(|d| &d.0);
        if let Some(kb) = key_bone {
            let playing = anims.pose.key_bone(kb).and_then(|b| player.bone(b));
            return playing.and_then(|s| s.requested_id).is_some_and(|id| {
                id != crate::units::creature_anim::resolved_id(anims, anim, catalog)
            });
        }
        let live = crate::units::creature_anim::live_oneshot_id(
            drv,
            player,
            anims,
            catalog,
            self.now_ms(now),
        );
        // As in `anim_over`, what ran before the play may still be there.
        live.is_some_and(|id| id != anim) && !self.queued.contains(model) && waited > 0.1
    }

    fn now_ms(&self, now: f64) -> i64 {
        self.clock
            .as_deref()
            .map(|c| c.now_ms)
            .or_else(|| self.time.as_deref().map(|t| t.elapsed().as_millis() as i64))
            .unwrap_or((now * 1000.0) as i64)
    }
}

/// `0x749650`: a transition's events bit by bit, each once per token naming the unit (`0x748810`
/// for the two enters, the unit signal for the exiting, the exit sound for the exited).
pub(crate) fn fire_transition(script: &mut benilla_ui::script::UiScript, t: &Transition) {
    use benilla_ui::script::ScriptValue;
    let bits = event_bits(t.from, t.to);
    let enter = |name: &str, script: &mut benilla_ui::script::UiScript| {
        script.fire_unit_event(
            t.unit,
            name,
            vec![
                ScriptValue::Bool(t.vehicle_ui),
                ScriptValue::Str(t.skin.to_string()),
                ScriptValue::Str(t.sound.clone()),
                ScriptValue::Bool(t.control_seat),
                ScriptValue::Int(i64::from(t.indicator)),
            ],
        )
    };
    if bits & 1 != 0 {
        enter("UNIT_ENTERING_VEHICLE", script);
    }
    if bits & 2 != 0 {
        enter("UNIT_ENTERED_VEHICLE", script);
    }
    if bits & 4 != 0 {
        script.fire_unit_event(t.unit, "UNIT_EXITING_VEHICLE", vec![]);
    }
    if bits & 8 != 0 {
        script.fire_unit_event(
            t.unit,
            "UNIT_EXITED_VEHICLE",
            vec![ScriptValue::Str(t.sound.clone())],
        );
    }
}

/// A transition's event facts off `seat` and the vehicle's record `rec` (`0x748810`); the sound
/// is the seat's enter sound for an enter, its exit sound otherwise (`0x74970f`).
fn transition(
    tables: &VehicleTables,
    unit: u64,
    from: u8,
    to: u8,
    seat: Option<&VehicleSeatRec>,
    indicator: u32,
) -> Transition {
    let entering = matches!(to, 1..=3);
    Transition {
        unit,
        from,
        to,
        vehicle_ui: seat.is_some_and(|s| s.flags & 0x2000_0000 != 0),
        skin: seat.map_or("", |s| skin_name(s.ui_skin)),
        sound: seat
            .map(|s| {
                let id = if entering {
                    s.enter_ui_sound_id
                } else {
                    s.exit_ui_sound_id
                };
                tables.sound_name(id).to_string()
            })
            .unwrap_or_default(),
        control_seat: seat.is_some_and(|s| s.flags & 0x800 != 0),
        indicator,
    }
}

/// The reload's last step, behind its UI load (`0x52b048` -> `0x749ed0`): the new VM is told of our
/// own enter by the state it is in, entering through its two motions and entered once seated, on a
/// vehicle with a record and a seat row; of an exit under way, nothing.
pub(crate) fn reload_done(world: &mut World) {
    let told = (|| {
        let me = world.get_resource::<SelfGuid>()?.0?;
        let unit = held_unit(world, me)?;
        let state = world.get::<Passenger>(unit)?.state;
        let ride = world.get::<TransportRider>(unit)?;
        let side = boarded(world, (ride.transport_guid, ride.seat))?;
        let tables = world.get_resource::<VehicleTables>()?;
        let indicator = tables.vehicle(side.id)?.ui_indicator_id;
        let seat = tables.seat(side.id, usize::from(side.seat))?;
        matches!(state, 1..=SEATED).then(|| transition(tables, me, 0, state, Some(seat), indicator))
    })();
    if let Some(t) = told {
        crate::ui_host::script::safe_world::lend(world, |s| fire_transition(s, &t));
    }
}

/// The party stats' seat arm (`0x6cf740`, update flag `0x80000`): a seat id with a row enters it,
/// with no vehicle record (`0x6cf988`); any other leaves the seat (`0x6cf9a3`). Raised in the
/// handler's turn, for any member, held or not.
pub(crate) fn party_seat_events(
    ui: &mut crate::ui_host::script::live::UiEvents,
    tables: &VehicleTables,
    guid: u64,
    seat_id: u32,
) {
    let t = match tables.catalog.seats.get(&seat_id) {
        Some(seat) => transition(tables, guid, 0, SEATED, Some(seat), 0),
        None => transition(tables, guid, SEATED, 0, None, 0),
    };
    ui.write(move |s| fire_transition(s, &t));
}

/// The top of a unit's chain of rides (`0x4f6230`): for a passenger its vehicle's, none once it is
/// leaving (`0x74b26c`, read at `0x748046`), else the unit itself, a vehicle or none
/// (`0x74c6ae`).
fn root(world: &World, mut guid: u64) -> Option<u64> {
    for _ in 0..8 {
        let unit = held_unit(world, guid)?;
        match world.get::<Passenger>(unit) {
            Some(p) if matches!(p.state, 4 | 5) => return None,
            Some(p) => guid = p.vehicle,
            None => return world.get::<Vehicle>(unit).map(|_| guid),
        }
    }
    None
}

/// Whether the animated state `p` ends too far off to run (`0x74ad70`): its start against its end,
/// which is the vehicle boarded or the unit's own place.
fn too_far(world: &World, unit: Entity, p: &Passenger) -> bool {
    let place = |guid| Some(super::ride::world_frame(world, held_unit(world, guid)?)?.0);
    let end = if matches!(p.state, 1 | 2) {
        place(p.vehicle)
    } else {
        world.get::<Transform>(unit).map(|t| t.translation)
    };
    world
        .get::<Transit>(unit)
        .and_then(|t| t.from)
        .map(|from| from.at)
        .zip(end)
        .is_some_and(|(from, to)| skips_motion(from, to))
}

/// A state change's post (`0x74ad70`), against the state last posted, with the `World` lent: an
/// animated state whose end is too far goes to its last one first; the transition events of our
/// player or a group member or its pet (`0x749fb0`, the party and raid tests `0x52c8c0` and
/// `0x573200`); then `VEHICLE_PASSENGERS_CHANGED` for a step to or from 0 or 3 on a held vehicle
/// under our own chain's top (`0x74ae8f`-`0x74af25`), which a player leaving no longer has.
fn post(world: &mut World, unit: Entity) {
    let Some(&Guid(guid)) = world.get::<Guid>(unit) else {
        return;
    };
    let Some(mut record) = record_of(world, unit) else {
        return;
    };
    // The start's offset from what carries it, at the post (`0x74a200`).
    if let Some(mut transit) = world.get::<Transit>(unit).copied() {
        if let Some(from) = transit.from.as_mut() {
            from.fasten(world);
        }
        world.entity_mut(unit).insert(transit);
    }
    if let Some(p) = world.get::<Passenger>(unit).copied() {
        if p.state != SEATED && too_far(world, unit, &p) {
            let last = matches!(p.state, 1 | 2).then_some(Passenger { state: SEATED, ..p });
            set_state(world, unit, last, record, None);
            record = record_of(world, unit).unwrap_or(record);
        }
    }
    let to = world.get::<Passenger>(unit).map_or(0, |p| p.state);
    let from = std::mem::replace(&mut record.posted, to);
    record.due = false;
    if to == 0 {
        world.entity_mut(unit).remove::<SeatRecord>();
    } else {
        world.entity_mut(unit).insert(record);
    }
    let me = world
        .get_resource::<SelfGuid>()
        .and_then(|g| g.0)
        .unwrap_or(0);
    let grouped = guid == me
        || world
            .get_resource::<crate::windows::party::GroupState>()
            .is_some_and(|g| g.is_member_or_pet(guid));
    let told = world
        .get_resource::<VehicleTables>()
        .filter(|_| grouped)
        .map(|tables| {
            let indicator = record
                .row
                .and_then(|(id, _)| tables.vehicle(id))
                .map_or(0, |r| r.ui_indicator_id);
            transition(tables, guid, from, to, record.seat(tables), indicator)
        });
    let settles = |s: u8| s == 0 || s == SEATED;
    let ours = (settles(from) || settles(to))
        && root(world, record.vehicle).is_some_and(|top| root(world, me) == Some(top));
    if let Some(t) = told {
        crate::ui_host::script::safe_world::lend(world, |s| fire_transition(s, &t));
    }
    if ours {
        crate::ui_host::script::safe_world::raise(world, "VEHICLE_PASSENGERS_CHANGED", Vec::new());
    }
}

/// What the walk visits: each passenger, and a unit an exit's post still owes.
type Walked = (With<Guid>, Or<(With<Passenger>, With<SeatRecord>)>);

/// The passengers' walk (`0x74b130`, each `0x74b0b0` -> `0x74af70`): each posts the changes since
/// its last, once at the state they left, then runs what of its transition is over: a pre-delay to
/// its motion, posted at once (`0x74afd1`, `0x74b045`), a motion to seated or to none, which the
/// next frame's walk posts (`0x74b002`, `0x74b07a`).
pub(super) fn walk_passengers(world: &mut World, units: &mut QueryState<Entity, Walked>) {
    let now = now_s(world);
    let walked: Vec<Entity> = units
        .iter(world)
        .filter(|&e| {
            world.get::<SeatRecord>(e).is_some_and(|r| r.due) || world.get::<Transit>(e).is_some()
        })
        .collect();
    for unit in walked {
        if world.get::<SeatRecord>(unit).is_some_and(|r| r.due) {
            post(world, unit);
        }
        for (from, to) in [(1, Some(2)), (2, Some(SEATED)), (4, Some(5)), (5, None)] {
            let Some(p) = world
                .get::<Passenger>(unit)
                .copied()
                .filter(|p| p.state == from)
            else {
                continue;
            };
            let over = world
                .get::<Transit>(unit)
                .and_then(|t| t.end_s)
                .is_some_and(|end| now >= end);
            let Some(record) = record_of(world, unit).filter(|_| over) else {
                continue;
            };
            let ride = world.get::<TransportRider>(unit).map(|r| r.transport_guid);
            let next = to.map(|state| Passenger { state, ..p });
            set_state(world, unit, next, record, ride);
            if matches!(from, 1 | 4) {
                post(world, unit);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The IoC catapult's second seat: its enter waits a fixed 0.6 s on vehicle anim 112, its
    /// exit 0.35 s on 107 for a unit without extra flag `0x40`; a seat without the flags waits
    /// on nothing.
    #[test]
    fn a_seat_s_vehicle_anim_holds_the_change() {
        let seat = VehicleSeatRec {
            flags: 0x7b5b_000b,
            vehicle_anims: [112, 107, 111],
            vehicle_anim_bones: [-1, -1, -1],
            vehicle_enter_anim_delay: 0.6,
            vehicle_exit_anim_delay: 0.35,
            ..Default::default()
        };
        assert_eq!(vehicle_wait(&seat, true, 0), Some((112, None, Some(0.6))));
        assert_eq!(vehicle_wait(&seat, false, 0), Some((107, None, Some(0.35))));
        assert_eq!(
            vehicle_wait(&seat, false, 0x40),
            None,
            "0x40 asks for 0x40000"
        );
        let driver = VehicleSeatRec {
            flags: 0x7310_8c0b,
            vehicle_anims: [-1, 107, 111],
            vehicle_anim_bones: [-1, -1, -1],
            ..Default::default()
        };
        assert_eq!(vehicle_wait(&driver, true, 0), None);
        assert_eq!(vehicle_wait(&driver, false, 0), None);
        let unfixed = VehicleSeatRec {
            flags: 0x40_0000,
            vehicle_anims: [112, -1, -1],
            vehicle_anim_bones: [4, -1, -1],
            vehicle_enter_anim_delay: 9.0,
            ..Default::default()
        };
        assert_eq!(vehicle_wait(&unfixed, true, 0), Some((112, Some(4), None)));
    }

    /// `0x756f80` maps bones `0..35` (excluding 26) to that key bone and everything else to whole
    /// model; `0x747930` matches `$VG0` for any seat and `$VG1`..`$VG8` for seats 0..7, an exit's
    /// `0x7481e0` the `$VT` events the same way.
    #[test]
    fn vehicle_bone_mapping_and_wait_events_match_reference() {
        assert_eq!(vehicle_anim_bone(-1), None);
        assert_eq!(vehicle_anim_bone(0), Some(0));
        assert_eq!(vehicle_anim_bone(25), Some(25));
        assert_eq!(vehicle_anim_bone(26), None);
        assert_eq!(vehicle_anim_bone(34), Some(34));
        assert_eq!(vehicle_anim_bone(35), None);

        for (entering, any, first, second, last, other) in [
            (true, b"$VG0", b"$VG1", b"$VG2", b"$VG8", b"$VT0"),
            (false, b"$VT0", b"$VT1", b"$VT2", b"$VT8", b"$VG0"),
        ] {
            assert!(is_wait_event(*any, entering, 0));
            assert!(is_wait_event(*any, entering, 3));
            assert!(is_wait_event(*first, entering, 0));
            assert!(!is_wait_event(*first, entering, 1));
            assert!(is_wait_event(*second, entering, 1));
            assert!(is_wait_event(*last, entering, 7));
            assert!(!is_wait_event(*other, entering, 0));
        }
    }

    use std::sync::Arc;

    use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::ObjectFields;
    use bevy::ecs::system::RunSystemOnce;

    const ME: u64 = 0x10;
    const CART: u64 = 0xF150_0000_0000_0001;
    const STRANGER: u64 = 0x20;
    const OTHER_CART: u64 = 0xF150_0000_0000_0002;

    fn rider(vehicle: u64, seat: i8) -> TransportRider {
        TransportRider {
            transport_guid: vehicle,
            local_pos: [0.0; 3],
            local_orientation: 0.0,
            seat,
        }
    }

    fn world() -> (World, Entity, Entity) {
        let mut w = World::new();
        let mut index = GuidIndex::default();
        let mut spawn = |w: &mut World, guid: u64| {
            let e = w
                .spawn((
                    Guid(guid),
                    ObjectStore(
                        ObjectFields::from_pairs(&[(
                            benilla_protocol::field::FIELD_OBJECT_TYPE,
                            0x9,
                        )])
                        .into_created(ObjectType::Unit),
                    ),
                    Transform::default(),
                ))
                .id();
            index.0.insert(guid, e);
            e
        };
        let me = spawn(&mut w, ME);
        let cart = spawn(&mut w, CART);
        let stranger = spawn(&mut w, STRANGER);
        let other = spawn(&mut w, OTHER_CART);
        for v in [cart, other] {
            w.entity_mut(v).insert(Vehicle {
                id: 36,
                raw_facing: 0.0,
            });
        }
        w.entity_mut(stranger).insert(rider(OTHER_CART, 0));
        w.insert_resource(index);
        w.insert_resource(SelfGuid(Some(ME)));
        let mut cat = VehicleCatalog::default();
        cat.vehicles.insert(
            36,
            VehicleRec {
                id: 36,
                seat_ids: [7, 0, 0, 0, 0, 0, 0, 0],
                ui_indicator_id: 5,
                ..Default::default()
            },
        );
        cat.seats.insert(
            7,
            VehicleSeatRec {
                id: 7,
                flags: 0x2000_0000 | 0x800,
                ui_skin: 1,
                ..Default::default()
            },
        );
        w.insert_resource(VehicleTables {
            catalog: Arc::new(cat),
            ..Default::default()
        });
        w.init_resource::<super::super::SeatStop>();
        w.init_resource::<Time<Real>>();
        // A VM whose listener logs every event with its arguments; `"player"` names us.
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_unit_guids(&benilla_ui::script::UnitGuids {
            player: ME,
            ..Default::default()
        });
        script
            .run(
                "LOG = {} local f = CreateFrame('Frame') f:RegisterAllEvents() \
                 f:SetScript('OnEvent', function(_, e, ...) \
                   local t = { e } for i = 1, select('#', ...) do t[#t + 1] = tostring((select(i, ...))) end \
                   LOG[#LOG + 1] = table.concat(t, ' ') end)",
            )
            .unwrap();
        w.insert_non_send_resource(script);
        (w, me, cart)
    }

    /// The poll's end, then the passengers' walk.
    fn frame(w: &mut World) {
        w.run_system_once(track_passengers).unwrap();
        w.run_system_once(walk_passengers).unwrap();
    }

    /// The seat row 7, changed by `f`.
    fn seat_row(w: &mut World, f: impl FnOnce(&mut VehicleSeatRec)) {
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        f(cat.seats.get_mut(&7).unwrap());
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
    }

    fn state(w: &World, e: Entity) -> u8 {
        w.get::<Passenger>(e).map_or(0, |p| p.state)
    }

    /// The events the VM heard since the last look.
    fn heard(w: &mut World) -> Vec<String> {
        w.non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<Vec<String>>("local t = LOG LOG = {} return t")
            .unwrap()
    }

    /// Our player boards a control seat with the vehicle UI, its events then
    /// `VEHICLE_PASSENGERS_CHANGED`, and leaves it again with its own two events alone, no longer
    /// under the vehicle (`0x74c6ae`); a stranger seated on another vehicle is a passenger with no
    /// events.
    #[test]
    fn our_player_boards_and_leaves_with_the_seat_facts() {
        let (mut w, me, _) = world();
        w.entity_mut(me).insert(rider(CART, 0));
        frame(&mut w);
        assert_eq!(
            w.entity(me).get::<Passenger>(),
            Some(&Passenger {
                vehicle: CART,
                seat: 0,
                state: SEATED,
            })
        );
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 5",
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
            ],
            "the stranger is silent"
        );
        w.entity_mut(me).remove::<TransportRider>();
        frame(&mut w);
        assert!(w.entity(me).get::<Passenger>().is_none());
        assert_eq!(
            heard(&mut w),
            ["UNIT_EXITING_VEHICLE player", "UNIT_EXITED_VEHICLE player "]
        );
    }

    /// A dead passenger's death runs as its seat state goes to 5 or 0 (`0x748ce3`-`0x748cf2`), ahead
    /// of the exit's signals: our own refresh is `PLAYER_DEAD` (`0x520fa2`), and nothing at any
    /// other step or health.
    #[test]
    fn a_dead_passenger_dies_as_its_seat_ends() {
        for (health, dies) in [(0, true), (5, false)] {
            let (mut w, me, _) = world();
            w.init_resource::<crate::ui_host::script::live::UiEvents>();
            let died = |w: &mut World| {
                let mut ui = w.resource_mut::<crate::ui_host::script::live::UiEvents>();
                !ui.take_fired("PLAYER_DEAD").is_empty()
            };
            w.entity_mut(me).insert((
                ObjectStore(
                    ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, health),
                    ])
                    .into_created(ObjectType::Player),
                ),
                rider(CART, 0),
            ));
            w.run_system_once(track_passengers).unwrap();
            assert!(!died(&mut w), "seated at {health}");
            w.entity_mut(me).remove::<TransportRider>();
            w.run_system_once(track_passengers).unwrap();
            assert_eq!(died(&mut w), dies, "at {health}");
        }
    }

    /// The party stats' seat arm: a seat id with a row enters it with no vehicle record, any other
    /// leaves.
    #[test]
    fn the_party_stats_seat_arm_enters_and_leaves() {
        let (mut w, ..) = world();
        let tables = w.resource::<VehicleTables>().clone();
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        party_seat_events(&mut ui, &tables, ME, 7);
        party_seat_events(&mut ui, &tables, ME, 0);
        w.insert_resource(ui);
        crate::ui_host::script::live::fire_handler_events(&mut w);
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 0",
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 0",
                "UNIT_EXITING_VEHICLE player",
                "UNIT_EXITED_VEHICLE player ",
            ]
        );
    }

    /// A server move onto an animated seat runs the pre-delay and the motion before the seat,
    /// firing entering first and entered last.
    #[test]
    fn a_cued_enter_animates_through_its_states() {
        let (mut w, me, _) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        let seat = cat.seats.get_mut(&7).unwrap();
        seat.flags |= 0x1;
        seat.enter_speed = 2.0;
        seat.enter_pre_delay = 0.5;
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        frame(&mut w);
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, 1);
        let t = *w.entity(me).get::<Transit>().unwrap();
        assert_eq!(t.end_s, Some(t.start_s + 0.5));
        // What the seat's camera takes, which the frame update's steps leave as it is.
        let told = *w.entity(me).get::<SeatChange>().unwrap();
        assert_eq!((told.state, told.allowed), (1, true));
        // Past the pre-delay: the motion, whose end the drawing fills; then seated.
        w.resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_secs(1));
        frame(&mut w);
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, 2);
        w.entity_mut(me).get_mut::<Transit>().unwrap().end_s = Some(0.0);
        frame(&mut w);
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, SEATED);
        assert!(w.entity(me).get::<Transit>().is_none());
        // Entering at the first step; the seat's own step, taken after the frame's post, is told by
        // the next frame's (`0x74b002`). Each step to or from 0 or 3 touches our chain.
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
            ]
        );
        frame(&mut w);
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
            ]
        );
        assert_eq!(w.entity(me).get::<SeatChange>(), Some(&told));
    }

    /// What the server's changes tell the seat's camera ([`SeatChange`]): a create's seat, and exits
    /// to the ground and onto a boat, each with the transport it leaves and leads to. The steps
    /// between don't change it.
    #[test]
    fn the_server_s_changes_are_told_to_the_seat_s_camera() {
        let (mut w, me, _) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        let seat = cat.seats.get_mut(&7).unwrap();
        seat.flags |= 0x8000;
        seat.exit_speed = 2.0;
        seat.exit_pre_delay = 0.5;
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        // The stranger's create counts too, so only the order of the numbers is looked at.
        let mut turn = 0;
        let mut told = |w: &World, later: bool| {
            let told = *w.entity(me).get::<SeatChange>().unwrap();
            assert_eq!(told.turn > turn, later, "{} after {turn}", told.turn);
            turn = told.turn;
            SeatChange { turn: 0, ..told }
        };
        w.entity_mut(me).insert(rider(CART, 0));
        frame(&mut w);
        let seated = SeatChange {
            turn: 0,
            state: SEATED,
            vehicle: CART,
            row: Some((36, 0)),
            allowed: false,
            from: CART,
            to: CART,
        };
        assert_eq!(told(&w, true), seated, "a create's");
        set_ride(&mut w, me, None, true);
        let left = SeatChange {
            state: 4,
            allowed: true,
            to: 0,
            ..seated
        };
        assert_eq!(told(&w, true), left, "its pre-delay");
        w.resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_secs(1));
        frame(&mut w);
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, 5);
        w.entity_mut(me).get_mut::<Transit>().unwrap().end_s = Some(0.0);
        frame(&mut w);
        assert!(w.entity(me).get::<Passenger>().is_none());
        assert_eq!(told(&w, false), left, "out");
        const BOAT: u64 = 0x1fc0_0000_0000_0001;
        set_ride(&mut w, me, Some(rider(CART, 0)), false);
        set_ride(&mut w, me, Some(rider(BOAT, -1)), true);
        let boat = SeatChange {
            state: 0,
            row: None,
            to: BOAT,
            ..left
        };
        assert_eq!(told(&w, true), boat, "onto a boat");
    }

    /// A server move onto an animated seat 200 yd off goes straight to the seat in one post, its
    /// two enter events and one `VEHICLE_PASSENGERS_CHANGED` (`0x74ad70`); its exit straight off.
    #[test]
    fn a_far_animated_change_posts_once_at_its_last_state() {
        let (mut w, me, cart) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        let seat = cat.seats.get_mut(&7).unwrap();
        seat.flags |= 0x1 | 0x8000;
        seat.enter_speed = 2.0;
        seat.enter_pre_delay = 0.5;
        seat.exit_speed = 2.0;
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        put(&mut w, me, Vec3::new(200.0, 0.0, 0.0), 0.0);
        put(&mut w, cart, Vec3::ZERO, 0.0);
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        frame(&mut w);
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, SEATED);
        assert!(w.entity(me).get::<Transit>().is_none());
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 5",
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
            ]
        );
        // Its own place is 200 yd from where its model stands.
        set_ride(&mut w, me, None, true);
        put(&mut w, me, Vec3::new(-200.0, 0.0, 0.0), 0.0);
        frame(&mut w);
        assert!(w.entity(me).get::<Passenger>().is_none());
        assert_eq!(
            heard(&mut w),
            ["UNIT_EXITING_VEHICLE player", "UNIT_EXITED_VEHICLE player "]
        );
    }

    /// A movement message's kind, word, pitch, fall time and whether it has a jump tail.
    type Sent = (
        benilla_session::net::MoveKind,
        crate::units::creature_anim::move_flags::MoveFlags,
        f32,
        u32,
        bool,
    );

    /// Our mover boarding a seat while it swims (`flags2`, `rooted` as given): the transport change
    /// as made, and the movement messages it sent, each with its word, pitch and fall tail.
    fn board_swimming(flags2: u16, rooted: bool) -> (crate::player::Player, Vec<Sent>) {
        use crate::units::creature_anim::move_flags as mf;
        let (mut w, me, _) = world();
        let (tx, rx) = crossbeam_channel::unbounded();
        w.insert_resource(benilla_session::net::NetCommands(tx));
        let mut player = crate::player::Player::with_move_flags(
            mf::SWIMMING | mf::FORWARD | mf::ASCENDING | mf::PITCH_UP,
        );
        player.swimming = true;
        player.set_mover_pitch(0.5);
        player.set_move_flags2(flags2);
        let b = &mut player.driven.block;
        b.flags2 = flags2;
        if rooted {
            b.flags |= benilla_movement::flags::ROOT;
        }
        b.start_swim();
        b.flags |= benilla_movement::flags::ASCENDING | benilla_movement::flags::PITCH_UP;
        b.pitch = 0.5;
        w.insert_resource(player);
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        let sent = rx
            .try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::Move {
                    kind,
                    flags,
                    pitch,
                    fall_time,
                    jump,
                    ..
                } => Some((kind, flags, pitch, fall_time, jump.is_some())),
                _ => None,
            })
            .collect();
        (w.remove_resource::<crate::player::Player>().unwrap(), sent)
    }

    /// Our mover boarding a seat while it swims: the transport change stops the swim on its block
    /// by the raw verb, with no message of its own (`0x6ec717`-`0x6ec722` -> `0x98bff0`), before
    /// it stores the transport (`0x6ec778`), so no STOP_SWIM goes out and the change's message
    /// (`0x38d`, from the block at `0x6f0cd7`) carries the word the stop left: no SWIMMING, no
    /// climb, no pitch bits and pitch 0, and a body neither rooted nor falling starts to fall from
    /// rest (`0x98c02a` -> `0x988370`: FALLING, fall time 0, a jump tail at speed 0).
    #[test]
    fn our_mover_boarding_a_seat_stops_its_swim_unsent() {
        use crate::units::creature_anim::move_flags as mf;
        let (p, sent) = board_swimming(0, false);
        assert!(p.seat.is_some(), "seated");
        assert!(!p.swimming, "the latch stopped");
        assert_eq!(
            p.driven.block.flags & benilla_movement::flags::SWIMMING,
            0,
            "the block stopped"
        );
        assert_eq!(p.mover_pitch(), 0.0, "the pitch zeroed");
        assert!(
            !p.move_flags().intersects(mf::SWIMMING),
            "the word swims no more"
        );
        let [(kind, flags, pitch, fall_time, jump)] = sent[..] else {
            panic!("only the change: {sent:?}");
        };
        assert_eq!(kind, benilla_session::net::MoveKind::ChangeTransport);
        assert!(
            !flags.intersects(mf::SWIMMING | mf::ASCENDING | mf::DESCENDING | mf::PITCH_UP),
            "no swim, climb or pitch bits: {flags:?}"
        );
        assert!(
            flags.intersects(mf::FALLING),
            "the fall it started: {flags:?}"
        );
        assert_eq!((pitch, fall_time, jump), (0.0, 0, true), "its tail");
    }

    /// The boarding's stop as `0x98bff0` makes it: a rooted body starts no fall (`0x988376`), and
    /// `ALWAYS_ALLOW_PITCHING` keeps the pitch and its bits (`0x98bffb`), which the change's
    /// message then carries.
    #[test]
    fn a_boarding_swimmer_rooted_or_always_pitching_keeps_what_the_stop_keeps() {
        use crate::units::creature_anim::move_flags as mf;
        let (p, sent) = board_swimming(0, true);
        assert!(!p.swimming, "stopped");
        let [(_, flags, _, fall_time, jump)] = sent[..] else {
            panic!("only the change: {sent:?}");
        };
        assert!(
            !flags.intersects(mf::SWIMMING | mf::FALLING),
            "rooted: no fall: {flags:?}"
        );
        assert_eq!((fall_time, jump), (0, false), "and no tail");
        let (p, sent) = board_swimming(0x20, false);
        assert_eq!(p.mover_pitch(), 0.5, "the pitch kept");
        let [(_, flags, pitch, ..)] = sent[..] else {
            panic!("only the change: {sent:?}");
        };
        assert!(
            flags.intersects(mf::PITCH_UP) && !flags.intersects(mf::SWIMMING | mf::ASCENDING),
            "the pitch bits kept, the swim and climb gone: {flags:?}"
        );
        assert_eq!(pitch, 0.5, "the kept pitch on the wire");
    }

    /// A move to another seat of the same vehicle changes only the seat (`0x6ec517`-`0x6ec524`):
    /// no swim stop, though the body still swims.
    #[test]
    fn a_seat_change_on_the_same_vehicle_stops_no_swim() {
        use crate::units::creature_anim::move_flags as mf;
        let (mut w, me, _) = world();
        let (tx, _rx) = crossbeam_channel::unbounded();
        w.insert_resource(benilla_session::net::NetCommands(tx));
        w.insert_resource(crate::player::Player::with_move_flags(mf::FORWARD));
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        {
            let mut p = w.resource_mut::<crate::player::Player>();
            assert_eq!(p.seat.map(|s| s.pose.seat), Some(0), "seated");
            p.swimming = true;
            p.driven.block.start_swim();
        }
        set_ride(&mut w, me, Some(rider(CART, 1)), true);
        let p = w.resource::<crate::player::Player>();
        assert_eq!(p.seat.map(|s| s.pose.seat), Some(1), "on the other seat");
        assert!(p.swimming, "the latch kept");
        assert_ne!(
            p.driven.block.flags & benilla_movement::flags::SWIMMING,
            0,
            "the block still swims"
        );
    }

    /// `0x749ed0`: a reload tells the new VM of our seat again, entering alone while the enter runs,
    /// and of no exit and no seat without a row.
    #[test]
    fn a_reload_tells_our_seat_again() {
        const ENTERING: &str = "UNIT_ENTERING_VEHICLE player true Mechanical  true 5";
        const ENTERED: &str = "UNIT_ENTERED_VEHICLE player true Mechanical  true 5";
        let (mut w, me, _) = world();
        reload_done(&mut w);
        assert!(heard(&mut w).is_empty(), "on foot");
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        frame(&mut w);
        heard(&mut w);
        for (state, told) in [
            (1, &[ENTERING][..]),
            (2, &[ENTERING]),
            (SEATED, &[ENTERING, ENTERED]),
            (4, &[]),
            (5, &[]),
        ] {
            w.get_mut::<Passenger>(me).unwrap().state = state;
            reload_done(&mut w);
            assert_eq!(heard(&mut w), told, "state {state}");
        }
        w.get_mut::<Passenger>(me).unwrap().state = SEATED;
        w.get_mut::<TransportRider>(me).unwrap().seat = 1;
        reload_done(&mut w);
        assert!(heard(&mut w).is_empty(), "a slot with no seat row");
    }

    /// Off a seat and back onto it in one poll: each change begins in its packet's turn, the exit's
    /// motion then the seat again, and the frame posts once, a seat taken from a seat.
    #[test]
    fn off_and_back_on_in_one_poll_is_two_changes_and_one_post() {
        let (mut w, me, _) = world();
        seat_row(&mut w, |s| {
            s.flags |= 0x8000;
            s.exit_speed = 2.0;
        });
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        frame(&mut w);
        heard(&mut w);
        set_ride(&mut w, me, None, true);
        assert_eq!(state(&w, me), 5, "the exit began in its own turn");
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        assert_eq!(state(&w, me), SEATED);
        assert!(w.get::<Transit>(me).is_none());
        assert!(heard(&mut w).is_empty(), "the walk owes the post");
        frame(&mut w);
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 5",
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
            ]
        );
        frame(&mut w);
        assert!(heard(&mut w).is_empty(), "posted once");
    }

    /// A second vehicle boarded and left within one poll is left by its own seat's row, which here
    /// animates the exit where the first's does not.
    #[test]
    fn a_vehicle_boarded_and_left_in_one_poll_is_left_by_its_own_row() {
        let (mut w, me, _) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        cat.vehicles.insert(
            37,
            VehicleRec {
                id: 37,
                seat_ids: [8, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
        );
        cat.seats.insert(
            8,
            VehicleSeatRec {
                id: 8,
                flags: 0x8000,
                exit_speed: 2.0,
                exit_pre_delay: 0.75,
                ..Default::default()
            },
        );
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        let other = held_unit(&w, OTHER_CART).unwrap();
        w.entity_mut(other).get_mut::<Vehicle>().unwrap().id = 37;
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        frame(&mut w);
        heard(&mut w);
        set_ride(&mut w, me, Some(rider(OTHER_CART, 0)), true);
        set_ride(&mut w, me, None, true);
        let p = *w.get::<Passenger>(me).expect("the exit's motion");
        assert_eq!((p.vehicle, p.state), (OTHER_CART, 4));
        assert_eq!(w.get::<Transit>(me).unwrap().end_s, Some(0.75));
        frame(&mut w);
        assert_eq!(heard(&mut w)[0], "UNIT_EXITING_VEHICLE player");
    }

    /// A passenger whose vehicle is taken from view keeps its seat row: its exit waits for the last
    /// object to go, then runs where the row's exit flag asks for it.
    #[test]
    fn a_vehicle_out_of_view_leaves_its_passenger_an_exit_on_its_row() {
        for (flags, left_in) in [(0x8000, 5), (0, 0)] {
            let (mut w, me, cart) = world();
            seat_row(&mut w, |s| {
                s.flags |= flags;
                s.exit_speed = 2.0;
            });
            set_ride(&mut w, me, Some(rider(CART, 0)), true);
            frame(&mut w);
            heard(&mut w);
            begin_removals(&mut w);
            w.resource_mut::<GuidIndex>().0.remove(&CART);
            vehicle_disabled(&mut w, CART, cart);
            w.despawn(cart);
            assert!(w.get::<TransportRider>(me).is_none(), "off its transport");
            assert_eq!(state(&w, me), SEATED, "the exit waits");
            end_removals(&mut w);
            assert_eq!(state(&w, me), left_in, "row flags {flags:#x}");
            frame(&mut w);
            assert_eq!(state(&w, me), left_in);
            let mut want = vec!["UNIT_EXITING_VEHICLE player"];
            if left_in == 0 {
                want.push("UNIT_EXITED_VEHICLE player ");
            }
            assert_eq!(heard(&mut w), want, "no vehicle, no passengers change");
        }
    }

    /// An exit no server move carries animates only from a row whose second flags hold
    /// `0x1000000` (`0x74b865`), read off the row kept.
    #[test]
    fn an_exit_with_no_cue_animates_by_the_rows_own_flag() {
        for (flags_b, left_in) in [(0x100_0000, 5), (0, 0)] {
            let (mut w, me, cart) = world();
            seat_row(&mut w, |s| {
                s.flags |= 0x8000;
                s.flags_b = flags_b;
                s.exit_speed = 2.0;
            });
            set_ride(&mut w, me, Some(rider(CART, 0)), false);
            frame(&mut w);
            w.entity_mut(cart).remove::<Vehicle>();
            frame(&mut w);
            assert_eq!(state(&w, me), left_in, "row flags {flags_b:#x}");
        }
    }

    /// Where the start of `me`'s motion stands now.
    fn start(w: &World, me: Entity) -> Vec3 {
        let t = w.get::<Transit>(me).expect("in motion");
        t.from.expect("a start").now(
            |g| Some(w.get::<Transform>(held_unit(w, g)?)?.translation),
            |g| w.get::<Transform>(held_unit(w, g)?).copied(),
        )
    }

    fn put(w: &mut World, e: Entity, at: Vec3, yaw: f32) {
        w.entity_mut(e)
            .insert(Transform::from_translation(at).with_rotation(Quat::from_rotation_y(yaw)));
    }

    /// From its post on, the start goes along with the transport changed to in a motion, by its
    /// position alone; an exit's to the ground stays where it was; a pre-delay's goes along with the
    /// transport the unit is still on (`0x748ac0`, `0x748ad3`).
    #[test]
    fn a_motions_start_goes_along_with_its_transport() {
        let (mut w, me, cart) = world();
        let other = held_unit(&w, OTHER_CART).unwrap();
        seat_row(&mut w, |s| {
            s.flags |= 0x1 | 0x8000;
            s.enter_speed = 2.0;
            s.exit_speed = 2.0;
        });
        put(&mut w, me, Vec3::new(1.0, 0.0, 0.0), 0.0);
        put(&mut w, cart, Vec3::new(5.0, 0.0, 0.0), 0.0);
        put(&mut w, other, Vec3::new(9.0, 0.0, 0.0), 0.0);
        // The enter: 4 yd behind the vehicle, wherever it goes and however it turns.
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        assert_eq!(state(&w, me), 2);
        frame(&mut w);
        put(&mut w, cart, Vec3::new(15.0, 1.0, 0.0), 1.0);
        assert_eq!(start(&w, me), Vec3::new(11.0, 1.0, 0.0));
        w.get_mut::<Transit>(me).unwrap().end_s = Some(0.0);
        frame(&mut w);
        assert_eq!(state(&w, me), SEATED);
        // The change of vehicle: along with the one boarded.
        put(&mut w, me, Vec3::new(15.0, 0.0, 0.0), 0.0);
        set_ride(&mut w, me, Some(rider(OTHER_CART, 0)), true);
        assert_eq!(state(&w, me), 2);
        frame(&mut w);
        put(&mut w, other, Vec3::new(19.0, 0.0, 0.0), 0.0);
        put(&mut w, cart, Vec3::new(500.0, 0.0, 0.0), 0.0);
        assert_eq!(start(&w, me), Vec3::new(25.0, 0.0, 0.0));
        // The exit to the ground: a world point.
        set_ride(&mut w, me, None, true);
        assert_eq!(state(&w, me), 5);
        frame(&mut w);
        put(&mut w, other, Vec3::new(40.0, 0.0, 0.0), 0.0);
        assert_eq!(start(&w, me), Vec3::new(15.0, 0.0, 0.0));
        // A change of vehicle with a pre-delay: along with the one still ridden, then from there
        // along with the one boarded.
        seat_row(&mut w, |s| s.enter_pre_delay = 0.5);
        set_ride(&mut w, me, Some(rider(OTHER_CART, 0)), false);
        put(&mut w, me, Vec3::new(41.0, 0.0, 0.0), 0.0);
        put(&mut w, cart, Vec3::new(50.0, 0.0, 0.0), 0.0);
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        assert_eq!(state(&w, me), 1);
        frame(&mut w);
        put(&mut w, other, Vec3::new(43.0, 0.0, 0.0), 0.0);
        assert_eq!(start(&w, me), Vec3::new(44.0, 0.0, 0.0));
        w.resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_secs(1));
        frame(&mut w);
        assert_eq!(state(&w, me), 2);
        put(&mut w, cart, Vec3::new(60.0, 0.0, 0.0), 0.0);
        assert_eq!(start(&w, me), Vec3::new(51.0, 0.0, 0.0));
    }

    /// A start on a boat's deck turns with the boat (`0x74a260`).
    #[test]
    fn a_start_on_a_boat_goes_through_its_whole_frame() {
        const BOAT: u64 = 0x1FC0_0000_0000_0003;
        let (mut w, me, _) = world();
        let boat = w.spawn_empty().id();
        w.resource_mut::<GuidIndex>().0.insert(BOAT, boat);
        put(&mut w, boat, Vec3::ZERO, 0.0);
        put(&mut w, me, Vec3::new(2.0, 0.0, 0.0), 0.0);
        w.entity_mut(me).insert(rider(BOAT, -1));
        seat_row(&mut w, |s| {
            s.flags |= 0x1;
            s.enter_speed = 2.0;
            s.enter_pre_delay = 0.5;
        });
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        assert_eq!(state(&w, me), 1);
        frame(&mut w);
        put(
            &mut w,
            boat,
            Vec3::new(10.0, 0.0, 0.0),
            std::f32::consts::FRAC_PI_2,
        );
        let at = start(&w, me);
        assert!(at.distance(Vec3::new(10.0, 0.0, -2.0)) < 1.0e-5, "{at}");
    }

    /// Off a seat onto a boat the seat row goes with it: no motion, though the row animates its
    /// exit, and no sound (`0x74b266`).
    #[test]
    fn a_change_to_a_boat_drops_the_row_and_its_motion() {
        const BOAT: u64 = 0x1FC0_0000_0000_0003;
        let (mut w, me, _) = world();
        let boat = w.spawn(Transform::default()).id();
        w.resource_mut::<GuidIndex>().0.insert(BOAT, boat);
        seat_row(&mut w, |s| {
            s.flags |= 0x8000;
            s.exit_speed = 2.0;
        });
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        frame(&mut w);
        heard(&mut w);
        set_ride(&mut w, me, Some(rider(BOAT, -1)), true);
        assert_eq!(state(&w, me), 0);
        assert_eq!(w.get::<SeatRecord>(me).unwrap().row, None);
        frame(&mut w);
        assert_eq!(
            heard(&mut w),
            ["UNIT_EXITING_VEHICLE player", "UNIT_EXITED_VEHICLE player "]
        );
    }

    /// While objects leave range only a passenger that sat on a vehicle waits with its exit
    /// (`0x74b2bc`): one still in the pre-delay from the ground leaves at once.
    #[test]
    fn a_pre_delay_from_the_ground_does_not_wait_out_a_removal() {
        let (mut w, me, cart) = world();
        seat_row(&mut w, |s| {
            s.flags |= 0x1;
            s.enter_speed = 2.0;
            s.enter_pre_delay = 0.5;
        });
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        assert_eq!(state(&w, me), 1);
        begin_removals(&mut w);
        vehicle_disabled(&mut w, CART, cart);
        assert_eq!(state(&w, me), 0);
    }

    /// Off its vehicle a unit stands where the vehicle carried it, faced as it was (`0x6ec56c`).
    #[test]
    fn off_its_vehicle_a_unit_stands_where_it_was_carried() {
        let (mut w, me, cart) = world();
        set_ride(
            &mut w,
            me,
            Some(TransportRider {
                local_pos: [2.0, 0.0, 1.0],
                local_orientation: 0.25,
                ..rider(CART, 0)
            }),
            true,
        );
        let quarter = std::f32::consts::FRAC_PI_2;
        put(&mut w, cart, Vec3::new(10.0, 0.0, 0.0), quarter);
        set_ride(&mut w, me, None, true);
        let own = w.get::<Transform>(me).unwrap();
        assert!(
            own.translation.distance(Vec3::new(8.0, 1.0, 0.0)) < 1.0e-5,
            "{own:?}"
        );
        let yaw = own.rotation.to_euler(EulerRot::YXZ).0;
        assert!((yaw - quarter - 0.25).abs() < 1.0e-5, "{yaw}");
    }

    /// A server's exit whose seat plays an anim on the whole vehicle: the play ends the seat's own
    /// ride loop there (`0x7479e0`), and the wait lasts while the vehicle's model loads
    /// (`0x832ae4`), at most 3 s (`0x748070`).
    #[test]
    fn an_exits_vehicle_anim_ends_its_ride_loop_and_waits_out_a_loading_model() {
        use crate::units::creature_anim::LoadSeat;
        use crate::units::vehicle::VehicleSeatLoop;
        let advance = |w: &mut World, ms| {
            w.resource_mut::<Time<Real>>()
                .advance_by(std::time::Duration::from_millis(ms));
            frame(w);
        };
        for loading in [false, true] {
            let (mut w, me, cart) = world();
            seat_row(&mut w, |seat| {
                seat.flags |= 0x8_0000;
                seat.vehicle_anims = [-1, 107, -1];
                seat.vehicle_anim_bones = [-1; 3];
            });
            w.entity_mut(me).insert(rider(CART, 0));
            frame(&mut w);
            w.entity_mut(cart).insert((
                VehicleSeatLoop(vec![(0, 111), (1, 112)]),
                benilla_assets::ModelAnimations {
                    clips: Vec::new(),
                    playable_animation_lookup: Vec::new(),
                    animation_lookup: Vec::new(),
                    global_bones: Vec::new(),
                    first_seq: None,
                    pose: Default::default(),
                },
            ));
            if loading {
                w.entity_mut(cart).insert(LoadSeat::default());
            }
            assert!(hold_move(
                &mut w,
                me,
                None,
                -1,
                &SessionEvent::ObjectUpdateEnd
            ));
            assert!(w.entity(me).contains::<TransitWait>());
            assert_eq!(
                w.entity(cart).get::<VehicleSeatLoop>().unwrap().0,
                [(1, 112)]
            );
            advance(&mut w, 1000);
            assert_eq!(w.entity(me).contains::<TransitWait>(), loading);
            advance(&mut w, 2100);
            assert!(!w.entity(me).contains::<TransitWait>());
        }
    }

    /// A cart whose second seat column plays anim 112 on key bone 4 as `me` enters, for a seat
    /// with `flags_b`; its model has key bones 4 and 5.
    fn boarding_world(flags_b: u32) -> (World, Entity, Entity) {
        let (mut w, me, cart) = world();
        seat_row(&mut w, |seat| {
            seat.flags |= 0x40_0000;
            seat.flags_b = flags_b;
            seat.vehicle_anims = [112, -1, -1];
            seat.vehicle_anim_bones = [4, -1, -1];
        });
        let clip = |anim_id| benilla_assets::AnimClip {
            anim_id,
            seq_index: 0,
            looping: false,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        };
        w.entity_mut(cart).insert((
            crate::units::creature_anim::AnimDriver::default(),
            benilla_world::rig_anim::AnimPlayer::default(),
            benilla_assets::ModelAnimations {
                clips: vec![clip(112), clip(113)],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: benilla_assets::PoseSource {
                    bone_parents: vec![-1, 0, 0],
                    bone_key_ids: vec![-1, 4, 5],
                    key_bones: vec![(4, 1), (5, 2)],
                    ..Default::default()
                }
                .into(),
            },
        ));
        w.insert_resource(benilla_world::rig_anim::AnimClock::default());
        (w, me, cart)
    }

    fn board(w: &mut World, me: Entity) -> bool {
        hold_move(w, me, Some(CART), 0, &SessionEvent::ObjectUpdateEnd)
    }

    /// The animation clock and the frame clock at `ms`.
    fn at(w: &mut World, ms: u64) {
        w.resource_mut::<benilla_world::rig_anim::AnimClock>()
            .now_ms = ms as i64;
        let now = std::time::Duration::from_millis(ms);
        let elapsed = w.resource::<Time<Real>>().elapsed();
        w.resource_mut::<Time<Real>>().advance_by(now - elapsed);
        frame(w);
    }

    fn forced(w: &World, cart: Entity) -> Option<u64> {
        w.get::<ForcedFacing>(cart).map(|f| f.passenger)
    }

    /// A vehicle turns to the passenger entering a `FlagsB & 0x800000` seat until that anim ends,
    /// then to its target again (`0x74bf41`, `0x757356`).
    #[test]
    fn a_vehicle_faces_its_entering_passenger_until_the_enter_anim_ends() {
        use benilla_assets::coords::wow_to_bevy;
        use std::f32::consts::FRAC_PI_2;
        let (mut w, me, cart) = boarding_world(0x80_0000);
        let target = w.resource::<GuidIndex>().0[&STRANGER];
        w.entity_mut(cart).insert((
            benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
            ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_TARGET,
                STRANGER as u32,
            )])),
        ));
        for (e, y) in [(me, 5.0), (target, -5.0)] {
            w.entity_mut(e).insert((
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_translation(wow_to_bevy([0.0, y, 0.0])),
            ));
        }
        // The passenger alone is left standing north of the cart.
        w.entity_mut(target).remove::<TransportRider>();
        let faces = |w: &mut World, yaw: f32| {
            for _ in 0..40 {
                w.run_system_once(crate::net::drive_display_facing).unwrap();
            }
            let shown = super::super::camera::yaw_of(w.get::<Transform>(cart).unwrap());
            assert!(
                crate::units::creature_anim::wrap_pi(shown - yaw).abs() < 0.02,
                "faces {shown}, wanted {yaw}"
            );
        };
        faces(&mut w, -FRAC_PI_2);
        assert!(board(&mut w, me));
        assert_eq!(forced(&w, cart), Some(ME));
        faces(&mut w, FRAC_PI_2);
        at(&mut w, 500);
        assert_eq!(forced(&w, cart), Some(ME));
        at(&mut w, 1100);
        assert_eq!(forced(&w, cart), None);
        faces(&mut w, -FRAC_PI_2);
    }

    /// Only the enter anim's own bone clears the forced facing (`0x75734e`).
    #[test]
    fn an_anim_end_on_another_bone_keeps_the_forced_facing() {
        use benilla_world::rig_anim::{AnimClock, AnimPlayer};
        let (mut w, me, cart) = boarding_world(0x80_0000);
        assert!(board(&mut w, me));
        let mut other = w
            .get::<benilla_assets::ModelAnimations>(cart)
            .unwrap()
            .clips[1]
            .clone();
        other.duration = 0.3;
        w.get_mut::<AnimPlayer>(cart)
            .unwrap()
            .play_vehicle_key_bone(2, 1, &other, &AnimClock::default());
        at(&mut w, 500);
        assert_eq!(forced(&w, cart), Some(ME));
        at(&mut w, 1100);
        assert_eq!(forced(&w, cart), None);
    }

    /// An anim that cuts the enter anim short on its bone clears the forced facing at once
    /// (`0x73c090`, `0x757356`).
    #[test]
    fn an_anim_over_the_enter_anim_clears_the_forced_facing() {
        use benilla_world::rig_anim::{AnimClock, AnimPlayer};
        let (mut w, me, cart) = boarding_world(0x80_0000);
        assert!(board(&mut w, me));
        at(&mut w, 200);
        assert_eq!(forced(&w, cart), Some(ME));
        let other = w
            .get::<benilla_assets::ModelAnimations>(cart)
            .unwrap()
            .clips[1]
            .clone();
        w.get_mut::<AnimPlayer>(cart)
            .unwrap()
            .play_vehicle_key_bone(1, 1, &other, &AnimClock::at(200));
        at(&mut w, 216);
        assert_eq!(forced(&w, cart), None);
    }

    /// The same of an enter anim on the whole model, as both seats with the flag have it.
    #[test]
    fn a_one_shot_over_a_whole_model_enter_anim_clears_the_forced_facing() {
        use benilla_world::rig_anim::{AnimClock, AnimPlayer};
        let (mut w, me, cart) = boarding_world(0x80_0000);
        seat_row(&mut w, |seat| seat.vehicle_anim_bones = [-1; 3]);
        assert!(board(&mut w, me));
        let plays = |w: &mut World, clip: u16, now: i64| {
            let data = w
                .get::<benilla_assets::ModelAnimations>(cart)
                .unwrap()
                .clips[usize::from(clip)]
            .clone();
            w.get_mut::<AnimPlayer>(cart)
                .unwrap()
                .play_vehicle_key_bone(0, clip, &data, &AnimClock::at(now));
            w.entity_mut(cart)
                .insert(crate::units::creature_anim::AnimDriver::in_one_shot(
                    data.anim_id,
                ));
        };
        plays(&mut w, 0, 0);
        at(&mut w, 200);
        assert_eq!(forced(&w, cart), Some(ME));
        plays(&mut w, 1, 200);
        at(&mut w, 216);
        assert_eq!(forced(&w, cart), None);
    }

    /// No forced facing without the seat's `FlagsB` bit, without a model to play the anim
    /// (`0x74bf1e`), or once the vehicle record is gone (`0x736184`). A model without the anim
    /// holds it only until the next frames find nothing playing.
    #[test]
    fn the_forced_facing_needs_the_flag_a_model_and_the_vehicle_record() {
        let (mut w, me, cart) = boarding_world(0);
        assert!(board(&mut w, me));
        assert_eq!(forced(&w, cart), None);

        let (mut w, me, cart) = boarding_world(0x80_0000);
        w.entity_mut(cart)
            .remove::<benilla_assets::ModelAnimations>();
        assert!(!board(&mut w, me));
        assert_eq!(forced(&w, cart), None);

        let (mut w, me, cart) = boarding_world(0x80_0000);
        assert!(board(&mut w, me));
        vehicle_disabled(&mut w, CART, cart);
        assert_eq!(forced(&w, cart), None);

        let (mut w, me, cart) = boarding_world(0x80_0000);
        w.get_mut::<benilla_assets::ModelAnimations>(cart)
            .unwrap()
            .clips
            .clear();
        assert!(board(&mut w, me));
        assert_eq!(forced(&w, cart), Some(ME));
        at(&mut w, 200);
        assert_eq!(forced(&w, cart), None);
    }

    /// Gives `vehicle` a mount with a model of its own, as its body has.
    fn mount(w: &mut World, vehicle: Entity) -> Entity {
        let anims = w.get::<benilla_assets::ModelAnimations>(vehicle).unwrap();
        let anims = benilla_assets::ModelAnimations {
            clips: anims.clips.clone(),
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: anims.pose.clone(),
        };
        let mount = w
            .spawn((
                crate::units::creature_anim::AnimDriver::default(),
                benilla_world::rig_anim::AnimPlayer::default(),
                anims,
            ))
            .id();
        w.entity_mut(vehicle).insert(MountChild(mount));
        mount
    }

    /// A vehicle's enter and exit anims play on its mount's model while it has one, else on its
    /// body's (`0x756f8b` -> `0x6e6f80`).
    #[test]
    fn a_seat_anim_plays_on_the_mounts_model_before_the_bodys() {
        use crate::units::creature_anim::EmoteAnim;
        use benilla_world::rig_anim::AnimPlayer;
        for (mounted, whole, entering) in [
            (true, false, true),
            (true, false, false),
            (true, true, true),
            (true, true, false),
            (false, false, true),
            (false, false, false),
            (false, true, true),
            (false, true, false),
        ] {
            let told = format!("mounted {mounted}, whole {whole}, entering {entering}");
            let (mut w, me, cart) = boarding_world(0);
            w.init_resource::<Messages<EmoteAnim>>();
            let bone = if whole { -1 } else { 4 };
            seat_row(&mut w, |seat| {
                seat.flags |= 0x8_0000;
                seat.vehicle_anims = [112, 113, -1];
                seat.vehicle_anim_bones = [bone, bone, -1];
            });
            let (model, other) = if mounted {
                (mount(&mut w, cart), Some(cart))
            } else {
                (cart, None)
            };
            let (transport, seat) = if entering {
                (Some(CART), 0)
            } else {
                w.entity_mut(me).insert(rider(CART, 0));
                frame(&mut w);
                (None, -1)
            };
            assert!(
                hold_move(&mut w, me, transport, seat, &SessionEvent::ObjectUpdateEnd),
                "{told}"
            );
            let played: Vec<Entity> = w
                .resource_mut::<Messages<EmoteAnim>>()
                .drain()
                .map(|e| e.entity)
                .collect();
            let on_bone =
                |w: &World, e: Entity| w.get::<AnimPlayer>(e).is_some_and(|p| p.bone(1).is_some());
            assert_eq!(
                played,
                if whole { vec![model] } else { Vec::new() },
                "{told}"
            );
            assert_eq!(on_bone(&w, model), !whole, "{told}");
            assert!(!other.is_some_and(|e| on_bone(&w, e)), "{told}");
        }
    }

    /// The held move waits for the mount's anim and its events, not the body's (`0x73c140`,
    /// `0x73d69a`).
    #[test]
    fn a_mounted_vehicles_wait_follows_its_mounts_model() {
        use crate::units::creature_anim::{AnimDriver, AnimSoundEvent, KeyPlay};
        use benilla_world::rig_anim::{AnimClock, AnimPlayer};
        let (mut w, me, cart) = boarding_world(0x80_0000);
        seat_row(&mut w, |seat| seat.vehicle_anim_bones = [-1; 3]);
        w.init_resource::<Messages<AnimSoundEvent>>();
        w.init_resource::<Messages<KeyPlay>>();
        let model = mount(&mut w, cart);
        assert!(board(&mut w, me));
        let data = w
            .get::<benilla_assets::ModelAnimations>(model)
            .unwrap()
            .clips[0]
            .clone();
        w.get_mut::<AnimPlayer>(model)
            .unwrap()
            .play_vehicle_key_bone(0, 0, &data, &AnimClock::default());
        w.entity_mut(model)
            .insert(AnimDriver::in_one_shot(data.anim_id));
        let grab = |w: &mut World, entity| {
            w.write_message(AnimSoundEvent {
                entity,
                ident: *b"$VG0",
                data: 0,
                anim_id: 0,
                pos: None,
                effect: None,
            });
        };
        let mut keys = IntoSystem::into_system(answer_vehicle_keys);
        keys.initialize(&mut w);
        grab(&mut w, cart);
        keys.run((), &mut w).unwrap();
        at(&mut w, 500);
        assert!(w.entity(me).contains::<TransitWait>());
        assert_eq!(forced(&w, cart), Some(ME));
        grab(&mut w, model);
        keys.run((), &mut w).unwrap();
        assert!(!w.entity(me).contains::<TransitWait>(), "its grab");
        let moved: Vec<Entity> = w
            .resource_mut::<Messages<KeyPlay>>()
            .drain()
            .map(|play| match play {
                KeyPlay::Moved(unit) => unit,
                _ => panic!("a grab runs a move"),
            })
            .collect();
        assert_eq!(moved, [me], "the move's re-pick, in the key's step");
        at(&mut w, 516);
        at(&mut w, 1100);
        assert_eq!(forced(&w, cart), None, "its end");
    }

    /// A change of the mount's model ends the seat anims on it (`0x717910` -> `0x7578d0`): the held
    /// move runs and the forced facing goes, whatever the body plays.
    #[test]
    fn a_mount_gone_mid_anim_frees_the_passenger() {
        use crate::units::creature_anim::AnimDriver;
        use benilla_world::rig_anim::{AnimClock, AnimPlayer};
        for whole in [false, true] {
            let (mut w, me, cart) = boarding_world(0x80_0000);
            if whole {
                seat_row(&mut w, |seat| seat.vehicle_anim_bones = [-1; 3]);
            }
            let model = mount(&mut w, cart);
            assert!(board(&mut w, me));
            // Both models play, so only the change of model can end the wait.
            let data = w
                .get::<benilla_assets::ModelAnimations>(cart)
                .unwrap()
                .clips[0]
                .clone();
            for e in [cart, model] {
                w.get_mut::<AnimPlayer>(e).unwrap().play_vehicle_key_bone(
                    0,
                    0,
                    &data,
                    &AnimClock::default(),
                );
                w.entity_mut(e)
                    .insert(AnimDriver::in_one_shot(data.anim_id));
            }
            at(&mut w, 200);
            assert!(w.entity(me).contains::<TransitWait>(), "whole {whole}");
            w.despawn(model);
            w.entity_mut(cart).remove::<MountChild>();
            at(&mut w, 216);
            assert!(!w.entity(me).contains::<TransitWait>(), "whole {whole}");
            assert_eq!(forced(&w, cart), None, "whole {whole}");
        }
    }

    /// A transport without a vehicle record seats nobody (`0x74b810`).
    #[test]
    fn no_vehicle_record_no_seat() {
        let (mut w, me, cart) = world();
        w.entity_mut(cart).remove::<Vehicle>();
        w.entity_mut(me).insert(rider(CART, 0));
        frame(&mut w);
        assert!(w.entity(me).get::<Passenger>().is_none());
    }

    #[test]
    fn vehicle_transports_are_vehicles_and_players() {
        assert!(is_vehicle_transport(0xF150_0000_0000_0001), "a vehicle");
        assert!(is_vehicle_transport(0x0000_0000_0000_0010), "a player");
        assert!(!is_vehicle_transport(0x1FC0_0000_0000_2B10), "a boat");
        assert!(!is_vehicle_transport(0xF130_0000_0000_0001), "a creature");
        assert!(!is_vehicle_transport(0), "nobody");
    }

    /// `0x749fb0`: on, off, and a seat change.
    #[test]
    fn transitions_map_to_their_event_bits() {
        assert_eq!(event_bits(0, SEATED), 3, "entering, entered");
        assert_eq!(event_bits(SEATED, 0), 12, "exiting, exited");
        assert_eq!(event_bits(SEATED, SEATED), 3, "a seat change enters again");
        assert_eq!(event_bits(1, 2), 0);
        assert_eq!(event_bits(4, 5), 0);
        assert_eq!(event_bits(0, 1), 1);
    }

    /// A unit that died seated runs its death anim's log, cry and our refresh once, as it leaves (`0x748cd6`-`0x748cf2`).
    #[test]
    fn a_dead_passenger_runs_its_death_as_it_leaves() {
        use crate::sound::DeathSound;
        use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH};
        for (health, animated, states) in [
            (0, false, vec![0]),
            (0, true, vec![5, 0]),
            (9, true, vec![5, 0]),
        ] {
            let (mut w, me, _) = world();
            w.init_resource::<Messages<DeathSound>>();
            w.init_resource::<crate::ui_host::script::live::UiEvents>();
            if animated {
                seat_row(&mut w, |s| {
                    s.flags |= 0x8000;
                    s.exit_speed = 2.0;
                });
            }
            set_ride(&mut w, me, Some(rider(CART, 0)), true);
            frame(&mut w);
            assert_eq!(state(&w, me), SEATED);
            let pairs = [
                (FIELD_OBJECT_TYPE, 0x9),
                (FIELD_UNIT_MAXHEALTH, 100),
                (FIELD_UNIT_HEALTH, health),
            ];
            let fields = ObjectFields::from_pairs(&pairs).into_created(ObjectType::Unit);
            w.entity_mut(me).insert(ObjectStore(fields));
            set_ride(&mut w, me, None, true);
            let mut seen = vec![state(&w, me)];
            let mut cries = vec![w.resource_mut::<Messages<DeathSound>>().drain().count()];
            let deaths = |w: &mut World| {
                let mut ui = w.resource_mut::<crate::ui_host::script::live::UiEvents>();
                ui.take_fired("PLAYER_DEAD").len()
            };
            let mut told = deaths(&mut w);
            for _ in 0..2 {
                // No motion runs here to end the exit.
                if let Some(mut exit) = w.get_mut::<Transit>(me) {
                    exit.end_s = Some(1.0);
                }
                w.resource_mut::<Time<Real>>()
                    .advance_by(std::time::Duration::from_secs(2));
                frame(&mut w);
                seen.push(state(&w, me));
                cries.push(w.resource_mut::<Messages<DeathSound>>().drain().count());
                told += deaths(&mut w);
            }
            seen.dedup();
            assert_eq!(seen, states, "{health} {animated}");
            let once = usize::from(health == 0);
            assert_eq!(cries, [once, 0, 0], "{health} {animated}");
            assert_eq!(told, once, "{health} {animated}");
        }
    }
}
