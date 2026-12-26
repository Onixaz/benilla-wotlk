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

use crate::net::{Guid, GuidIndex, ObjectStore, SelfGuid};
use crate::transport::TransportRider;

use benilla_formats::VehicleSeatRec;
use benilla_protocol::SessionEvent;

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

/// The place a motion starts from (`0x7489c0`): the model's position and the unit's yaw in the
/// world, and what carries the position from its post on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TransitStart {
    pub(super) at: Vec3,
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
            let offset = if unit {
                self.at - super::ride::world_frame(world, e)?.0
            } else {
                let frame = world.get::<Transform>(e)?;
                frame.compute_affine().inverse().transform_point3(self.at)
            };
            Some(Along { offset, unit })
        });
    }

    /// The start's place now (`0x747e90`): along with its object, or where it was once that is
    /// gone (`0x747f1d`). `unit` answers a held unit's place, `frame` any other object's frame.
    pub(super) fn now(
        &self,
        unit: impl Fn(u64) -> Option<Vec3>,
        frame: impl Fn(u64) -> Option<Transform>,
    ) -> Vec3 {
        self.guid
            .zip(self.along)
            .and_then(|(guid, a)| {
                Some(if a.unit {
                    unit(guid)? + a.offset
                } else {
                    frame(guid)?.transform_point(a.offset)
                })
            })
            .unwrap_or(self.at)
    }
}

/// A monster move held whole for the vehicle's own seat anim (`0x74be10`, `0x748070`) until the
/// vehicle's grab event (`0x747930`, an enter) or throw event (`0x7481e0`, an exit), the vehicle's
/// anim ends, or the seat's fixed wait elapses, and never past 3 s. The move then runs as it came
/// ([`hold_move`]).
#[derive(Component, Clone, Debug)]
pub(crate) struct TransitWait {
    start_s: f64,
    /// The fixed wait's end, or `None` to wait for the grab event / vehicle's anim.
    until_s: Option<f64>,
    vehicle: Entity,
    /// The seat its grab or throw event names (`0x747930`, `0x7481e0`).
    seat: u8,
    /// An enter listens for the grab event, an exit for the throw (the passenger's flag `0x100`).
    entering: bool,
    /// Key-bone slot (`0..35`, excluding 26) for per-bone anims, or `None` for the whole model.
    key_bone: Option<u8>,
    /// The move (`0x747990`).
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
            seat: 0,
            entering: false,
            key_bone: None,
            held: None,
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
    let mut riders = world.query_filtered::<(Entity, &TransportRider), With<Guid>>();
    let aboard: Vec<Entity> = riders
        .iter(world)
        .filter(|(_, r)| r.transport_guid == vehicle)
        .map(|(e, _)| e)
        .collect();
    for unit in aboard {
        if world.get::<crate::net::Embodied>(unit).is_some() {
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
    if now == to && held != to {
        // That move made the change: told again, but placed no more (`0x6ec524`, `0x6ec796`).
        tell_seat(world, unit, stood, cue);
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
        carry_seat(world, unit, stood, cue);
    }
}

/// The mover tells of a server's change of its transport as it is made, from where it `stood`
/// (`0x6f0c9c`-`0x6f0cd7`): the seat it then holds, and nothing for any other unit.
fn tell_seat(
    world: &mut World,
    unit: Entity,
    stood: Option<(Vec3, f32)>,
    told: bool,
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
        .get_resource::<crate::net::NetCommands>()
        .map(|n| n.0.clone());
    let mut player = world.get_resource_mut::<crate::player::Player>()?;
    // Refused under a path without `0x400` (`0x71ef4b`), as no `0x38d` is let through (`0x9904e0`).
    let tells = told && !player.control_lost && (player.reseat || !player.path_holds());
    if let Some(sender) = sender.filter(|_| tells) {
        crate::player::transport_changed(&sender, &mut player, stood, on);
    }
    Some((hold, stood.1))
}

/// The mover carries its seat on its packets from its change on, which it tells of ([`tell_seat`]).
/// Its camera, relative to its facing, turns with it as the seat's place faces it.
fn carry_seat(world: &mut World, unit: Entity, stood: Option<(Vec3, f32)>, told: bool) {
    let Some((hold, facing)) = tell_seat(world, unit, stood, told) else {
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
    let seated = world
        .get::<TransportRider>(unit)
        .is_some_and(|r| is_vehicle_transport(r.transport_guid));
    if seated {
        let stood = super::ride::world_frame(world, unit);
        change(world, unit, deck.map(|d| (d, -1)), true);
        world.entity_mut(unit).remove::<TransportRider>();
        carry_seat(world, unit, stood, deck.is_none());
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
    begin(world, unit, target, to.map(|(guid, _)| guid), allowed);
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
    if left == SEATED {
        super::ride::end_loop(world, unit);
    }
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
        crate::death::seat_left_dead(world, guid);
    }
    // The slider update when the passenger or its vehicle is the mover (`0x748eae`), then the
    // mover sync of our own seated or cleared state (`0x748fd1`, `0x748ff4`).
    let mover = world
        .get_resource::<super::control::MoverGlobal>()
        .map_or(0, |m| m.0);
    if mover != 0 && (mover == guid || mover == record.vehicle) {
        super::control::update_sliders(world, Some(mover));
    }
    if let Some(p) = next.filter(|p| p.state == SEATED) {
        let row = world
            .get_resource::<VehicleTables>()
            .and_then(|tables| record.seat(tables).cloned());
        if let Some((vehicle, row)) = held_unit(world, p.vehicle).zip(row) {
            super::ride::begin_loop(world, unit, vehicle, p.seat, &row);
        }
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
/// with its wait (`0x74c052`, `0x74c05d`).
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
    // The unit's queued moves run ahead of the wait (`0x74c08a`), with no cue of their own.
    if let Some(guid) = world.get::<Guid>(unit).map(|g| g.0) {
        crate::player::flush_for_move(world, guid);
    }
    crate::net::flush_relay(world, unit, false);
    // Asked again of the seat that leaves it on (`0x74c0be`): with no anim it runs now (`0x74c0cd`).
    let Some((vehicle, slot, entering, (anim, key_bone, fixed))) =
        seat_anim_ahead(world, unit, transport, seat)
    else {
        crate::net::run_monster_move(world, ev.clone(), true);
        return true;
    };
    let now = now_s(world);
    debug!(
        "vehicle: a move of {unit} waits for its vehicle's anim {anim} (bone {key_bone:?}, fixed \
         {fixed:?}) at {now:.3} s"
    );
    match key_bone {
        Some(key_bone) => {
            let ask = super::ride::BoneAnim {
                key_bone,
                anim,
                loops: false,
                rider: None,
            };
            super::ride::ask_bone(world, vehicle, ask);
        }
        None => {
            let _ = world.run_system_cached_with(play_vehicle_anim, (vehicle, anim));
        }
    }
    // An exit's anim on the ride loop's own bone takes it over (`0x7479e0`).
    if !entering {
        super::ride::forget_loop(world, unit, vehicle, slot, key_bone);
    }
    world.entity_mut(unit).insert(TransitWait {
        start_s: now,
        until_s: fixed.map(|f| now + f64::from(f)),
        vehicle,
        seat: slot,
        entering,
        key_bone,
        held: Some(Box::new(ev.clone())),
    });
    true
}

/// `0x74bcb0`: the seat anim a monster move waits on, on the vehicle boarded, by the seat taken, or
/// on the one left, by the seat left: the vehicle, the slot, whether it enters, and [`vehicle_wait`]'s
/// answer. None on a vehicle with no model to play it (`0x756ca0`), one still loading being a model
/// that queues it, on a key bone too (`0x832ae4`, `0x832b27`); a vehicle that mirrors the one it rides
/// plays on that one (`0x757000`), which is #1476.
#[allow(clippy::type_complexity)] // one answer, named above
fn seat_anim_ahead(
    world: &World,
    unit: Entity,
    transport: Option<u64>,
    seat: i8,
) -> Option<(Entity, u8, bool, (u16, Option<u8>, Option<f32>))> {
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
    super::ride::plays_anims(world, vehicle).then_some((vehicle, side.seat, entering, wait))
}

/// Plays a seat's enter or exit anim on the whole of `vehicle` (`0x756f80`).
fn play_vehicle_anim(
    In((vehicle, anim)): In<(Entity, u16)>,
    seq: Option<ResMut<crate::creature_anim::PlaySeq>>,
    out: Option<MessageWriter<crate::creature_anim::EmoteAnim>>,
) {
    use crate::creature_anim::{AnimPlayFlags, EmoteAnim};
    let seq = seq.map_or(0, |mut s| s.next());
    if let Some(mut out) = out {
        out.write(EmoteAnim {
            entity: vehicle,
            anim_id: anim,
            seq,
            via_player: false,
            play: AnimPlayFlags(AnimPlayFlags::SEAT),
        });
    }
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

/// Whether a passenger other than `but` listens to its enter or exit anim on `key_bone` of `vehicle`
/// (`0x74bf3c`, `0x74bfe3`), which its wait's end stops (`0x74827e`).
pub(super) fn hears(world: &mut World, vehicle: Entity, key_bone: Option<u8>, but: Entity) -> bool {
    let mut waits = world.query_filtered::<(Entity, &TransitWait), With<Guid>>();
    waits
        .iter(world)
        .any(|(e, w)| e != but && w.vehicle == vehicle && w.key_bone == key_bone)
}

/// The model of `vehicle` that the waits' anims play on goes: a wait on their end is over with a `loaded`
/// one's (`0x75791b`, `0x7573e6`), and with one still loading, which plays none, lasts its 3 s
/// (`0x7578fb`, `0x7490d1`); a fixed one stands (`0x749d6c`).
pub(super) fn vehicle_model_left(world: &mut World, vehicle: Entity, loaded: bool) {
    let mut waits = world.query_filtered::<(Entity, &mut TransitWait), With<Guid>>();
    let mut over = Vec::new();
    for (unit, mut wait) in waits.iter_mut(world) {
        if wait.vehicle != vehicle || wait.until_s.is_some() {
            continue;
        }
        if loaded {
            over.push(unit);
        } else {
            wait.until_s = Some(wait.start_s + VEHICLE_WAIT_MAX_S);
        }
    }
    for unit in over {
        end_wait(world, unit);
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

/// The units whose wait is over.
fn waits_over(
    held: Query<(Entity, &TransitWait), With<Guid>>,
    mut waits: VehicleWaits,
    time: Option<Res<Time<Real>>>,
) -> Vec<Entity> {
    let now = time.map_or(0.0, |t| t.elapsed_secs_f64());
    let events: Vec<(Entity, [u8; 4])> = waits
        .anim_events
        .as_mut()
        .map(|ev| {
            ev.read()
                .filter(|ev| ev.ident[..2] == *b"$V")
                .map(|ev| (ev.entity, ev.ident))
                .collect()
        })
        .unwrap_or_default();
    held.iter()
        .filter(|(_, w)| waits.done(w, now, &events))
        .map(|(e, _)| e)
        .collect()
}

/// The vehicle-anim wait's reads: the vehicle's animation state, per-bone slots and grab events.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct VehicleWaits<'w, 's> {
    anims: Query<
        'w,
        's,
        (
            &'static crate::creature_anim::AnimDriver,
            &'static AnimationPlayer,
            &'static AnimationTransitions,
            &'static benilla_assets::ModelAnimations,
            Option<&'static benilla_world::rig_anim::KeyBoneAnims>,
        ),
    >,
    /// The vehicles whose model queues the anim until it loads.
    loading: Query<'w, 's, (), With<crate::creature_anim::LoadSeat>>,
    /// The ones whose model queues a key bone's.
    loading_bones: Query<'w, 's, &'static super::ride::LoadBones>,
    anim_data: Option<Res<'w, crate::creature_anim::AnimData>>,
    anim_events: Option<MessageReader<'w, 's, crate::creature_anim::AnimSoundEvent>>,
}

impl VehicleWaits<'_, '_> {
    /// The wait is over: its fixed time has passed (`0x748070`), the vehicle's anim fired its grab
    /// or throw event ([`is_wait_event`]) or ended, or 3 s have passed (`0x7490c0`).
    fn done(&self, w: &TransitWait, now: f64, events: &[(Entity, [u8; 4])]) -> bool {
        let waited = now - w.start_s;
        if waited >= VEHICLE_WAIT_MAX_S {
            return true;
        }
        if let Some(until) = w.until_s {
            return now >= until;
        }
        if let Some(kb) = w.key_bone {
            // Queued, it has yet to start.
            let queued = self.loading_bones.get(w.vehicle);
            if queued.is_ok_and(|q| q.0.iter().any(|a| a.key_bone == kb)) {
                return false;
            }
            let Ok((_, _, _, anims, kba)) = self.anims.get(w.vehicle) else {
                return waited > 0.1;
            };
            let Some(slot) = kba.and_then(|k| k.get(kb)) else {
                // A bone the model lacks plays nothing (`0x832baa`), so no end comes for it either.
                return waited > 0.1 && anims.pose.key_bone(kb).is_some();
            };
            let fired = anims.clips.get(slot.clip).is_some_and(|clip| {
                clip.events.iter().any(|ev| {
                    is_wait_event(ev.ident, w.entering, w.seat)
                        && ev.time > slot.prev_elapsed
                        && ev.time <= slot.elapsed
                })
            });
            // A ride loop on the bone cut the anim or followed its end (`0x748f91`, `0x757396`).
            return fired || slot.finished || slot.looping;
        }
        if events
            .iter()
            .any(|&(e, ident)| e == w.vehicle && is_wait_event(ident, w.entering, w.seat))
        {
            return true;
        }
        let catalog = self.anim_data.as_deref().map(|d| &d.0);
        let live = self
            .anims
            .get(w.vehicle)
            .is_ok_and(|(drv, player, tr, anims, _)| {
                crate::creature_anim::oneshot_is_live(drv, player, tr, anims, catalog)
            });
        // The play lands a frame after it is sent, or as the model loads.
        !live && !self.loading.contains(w.vehicle) && waited > 0.1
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

/// The party stats' seat arm (`0x6cf740`, update flag `0x80000`): a seat id with a row enters it,
/// with no vehicle record (`0x6cf988`); any other leaves the seat (`0x6cf9a3`). Raised in the
/// handler's turn, for any member, held or not.
pub(crate) fn party_seat_events(
    ui: &mut crate::ui_script::live::UiEvents,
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
            .get_resource::<crate::ui_party::GroupState>()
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
        crate::ui_script::safe_world::lend(world, |s| fire_transition(s, &t));
    }
    if ours {
        crate::ui_script::safe_world::raise(world, "VEHICLE_PASSENGERS_CHANGED", Vec::new());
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
            w.init_resource::<crate::ui_script::live::UiEvents>();
            let died = |w: &mut World| {
                let mut ui = w.resource_mut::<crate::ui_script::live::UiEvents>();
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
        let mut ui = crate::ui_script::live::UiEvents::default();
        party_seat_events(&mut ui, &tables, ME, 7);
        party_seat_events(&mut ui, &tables, ME, 0);
        w.insert_resource(ui);
        crate::ui_script::live::fire_handler_events(&mut w);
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
        use crate::creature_anim::LoadSeat;
        use crate::vehicle::VehicleSeatLoop;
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
                crate::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: Some(55),
                    scale: 1.0,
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

    /// A seat anim on a key bone of a vehicle whose model still loads is queued with its bone (`0x832ae4`,
    /// `0x832b27`): the held move waits it out, at most 3 s (`0x748070`), and it plays as the model loads,
    /// whose own end or event lets the move go. A bone the model lacks plays nothing (`0x832baa`).
    #[test]
    fn a_loading_vehicle_queues_its_key_bones_anim() {
        use benilla_world::rig_anim::KeyBoneAnims;
        const BONE: u8 = 4;
        let advance = |w: &mut World, ms| {
            w.resource_mut::<Time<Real>>()
                .advance_by(std::time::Duration::from_millis(ms));
            frame(w);
        };
        let waits = |w: &World, e: Entity| w.entity(e).contains::<TransitWait>();
        for entering in [false, true] {
            for bones in [None, Some(vec![(BONE, 0)]), Some(vec![])] {
                let (mut w, me, cart) = world();
                w.init_resource::<crate::creature_anim::PlaySeq>();
                seat_row(&mut w, |seat| {
                    seat.flags |= 0x8_0000 | 0x40_0000;
                    seat.vehicle_anims = [107, 107, -1];
                    seat.vehicle_anim_bones = [BONE.into(), BONE.into(), -1];
                });
                if !entering {
                    w.entity_mut(me).insert(rider(CART, 0));
                    frame(&mut w);
                }
                w.entity_mut(cart).insert(crate::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: Some(55),
                    scale: 1.0,
                });
                let (to, seat) = if entering {
                    (Some(CART), 0)
                } else {
                    (None, -1)
                };
                assert!(hold_move(
                    &mut w,
                    me,
                    to,
                    seat,
                    &SessionEvent::ObjectUpdateEnd
                ));
                advance(&mut w, 1000);
                w.run_system_once(super::super::ride::ride_seats).unwrap();
                assert!(waits(&w, me), "it loads");
                let Some(bones) = bones else {
                    advance(&mut w, 1900);
                    assert!(waits(&w, me), "it still loads");
                    advance(&mut w, 200);
                    assert!(!waits(&w, me), "3 s");
                    continue;
                };
                let lacks = bones.is_empty();
                w.entity_mut(cart)
                    .insert(super::super::ride::tests::cart_model(&[107], bones));
                w.run_system_once(super::super::ride::ride_seats).unwrap();
                w.flush();
                let slot = w
                    .entity(cart)
                    .get::<KeyBoneAnims>()
                    .and_then(|k| k.get(BONE).copied());
                assert_eq!(
                    slot.map(|s| (s.clip, s.looping)),
                    (!lacks).then_some((0, false))
                );
                advance(&mut w, 200);
                assert!(waits(&w, me), "it plays, or the model has no such bone");
                if lacks {
                    advance(&mut w, 1700);
                    assert!(waits(&w, me));
                    advance(&mut w, 200);
                } else {
                    w.entity_mut(cart).get_mut::<KeyBoneAnims>().unwrap().slots[0].finished = true;
                    advance(&mut w, 10);
                }
                assert!(!waits(&w, me), "over");
            }
        }
    }

    /// The key bone the seats' anims play on, their ride loops and their exit's.
    const BONE: u8 = 4;
    const RIDE: u16 = 111;
    const RIDE_2: u16 = 112;
    const EXIT: u16 = 107;

    /// Two seats of one vehicle that loop a ride anim each on it and the anim `EXIT` as they are left, on
    /// `bone`, and the cart with a display.
    fn looping_seats(w: &mut World, cart: Entity, bone: i32) {
        let row = |id, ride: u16| VehicleSeatRec {
            id,
            flags: 0x2_0000 | 0x8_0000 | 0x8000,
            vehicle_anims: [-1, EXIT.into(), ride.into()],
            vehicle_anim_bones: [bone; 3],
            exit_speed: 2.0,
            exit_pre_delay: 0.5,
            ..Default::default()
        };
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        cat.vehicles.get_mut(&36).unwrap().seat_ids = [7, 8, 0, 0, 0, 0, 0, 0];
        cat.seats.insert(7, row(7, RIDE));
        cat.seats.insert(8, row(8, RIDE_2));
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        w.init_resource::<crate::creature_anim::PlaySeq>();
        w.entity_mut(cart).insert(crate::net::NetEntity {
            kind: benilla_protocol::EntityKind::Unit,
            display_id: Some(55),
            scale: 1.0,
        });
    }

    /// The cart's model comes up, and the frame's seats with it.
    fn load_cart(w: &mut World, cart: Entity) {
        let model = super::super::ride::tests::cart_model(&[EXIT, RIDE, RIDE_2], vec![(BONE, 0)]);
        w.entity_mut(cart).insert(model);
        seat_frame(w);
    }

    fn seat_frame(w: &mut World) {
        w.run_system_cached(super::super::ride::ride_seats).unwrap();
        w.flush();
    }

    /// The anim on the cart's key bone and whether it loops.
    fn on_bone(w: &World, cart: Entity) -> Option<(u16, bool)> {
        let slot = *w
            .get::<benilla_world::rig_anim::KeyBoneAnims>(cart)?
            .get(BONE)?;
        Some(([EXIT, RIDE, RIDE_2][slot.clip], slot.looping))
    }

    /// The server takes `unit` off its seat; whether the move waits.
    fn exits(w: &mut World, unit: Entity) -> bool {
        hold_move(w, unit, None, -1, &SessionEvent::ObjectUpdateEnd)
    }

    fn passes(w: &mut World, ms: u64) {
        w.resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(ms));
        frame(w);
    }

    /// A passenger's ride loop is asked of its vehicle as it sits down, drawn yet or not, its vehicle's
    /// model loaded or not (`0x748f4c`-`0x748f91`), so its exit's anim on the bone, asked behind it
    /// (`0x74bfa5`), is the one that plays (`0x834330`) and waits to its own end (`0x748070`).
    #[test]
    fn an_exits_anim_plays_over_the_ride_loop_of_a_loading_vehicle() {
        for loaded in [None, Some(false), Some(true)] {
            let (mut w, me, cart) = world();
            looping_seats(&mut w, cart, BONE.into());
            if loaded == Some(true) {
                load_cart(&mut w, cart);
            }
            set_ride(&mut w, me, Some(rider(CART, 0)), true);
            assert_eq!(state(&w, me), SEATED);
            if loaded == Some(true) {
                assert_eq!(on_bone(&w, cart), Some((RIDE, true)), "at once");
            }
            if loaded == Some(false) {
                load_cart(&mut w, cart);
                assert_eq!(on_bone(&w, cart), Some((RIDE, true)), "as it loads");
            }
            assert!(exits(&mut w, me));
            passes(&mut w, 500);
            if loaded.is_none() {
                load_cart(&mut w, cart);
            }
            for _ in 0..3 {
                assert_eq!(on_bone(&w, cart), Some((EXIT, false)), "{loaded:?}");
                seat_frame(&mut w);
                passes(&mut w, 500);
                assert!(w.entity(me).contains::<TransitWait>(), "{loaded:?}");
                assert_eq!(state(&w, me), SEATED);
            }
            let mut bones = w
                .get_mut::<benilla_world::rig_anim::KeyBoneAnims>(cart)
                .unwrap();
            bones.slots[0].finished = true;
            passes(&mut w, 10);
            assert!(!w.entity(me).contains::<TransitWait>(), "its end");
        }
    }

    /// The whole-model twin: the loop is on the vehicle from the seat's own turn, and the exit's anim takes
    /// it off, so none is left for the model's load to play over that anim (`0x7479e0`).
    #[test]
    fn an_exits_whole_model_anim_leaves_no_ride_loop_to_a_loading_vehicle() {
        use crate::vehicle::VehicleSeatLoop;
        let (mut w, me, cart) = world();
        looping_seats(&mut w, cart, -1);
        let other = w.resource::<GuidIndex>().0[&STRANGER];
        set_ride(&mut w, other, Some(rider(CART, 1)), true);
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        let loops = |w: &World| w.get::<VehicleSeatLoop>(cart).unwrap().0.clone();
        assert_eq!(loops(&w), [(1, RIDE_2), (0, RIDE)]);
        assert!(exits(&mut w, me));
        assert_eq!(loops(&w), [(1, RIDE_2)]);
        load_cart(&mut w, cart);
        seat_frame(&mut w);
        assert_eq!(loops(&w), [(1, RIDE_2)]);
    }

    /// A loading vehicle's queue keeps the seats' order and claims: another's loop comes back at the exit
    /// anim's end, a passenger that leaves with no such anim takes its own loop out of the queue, but not
    /// from under another's claim (`0x757870`).
    #[test]
    fn a_loading_vehicles_queue_keeps_the_passengers_order() {
        let seats = |first: i8| {
            let (mut w, me, cart) = world();
            looping_seats(&mut w, cart, BONE.into());
            let other = w.resource::<GuidIndex>().0[&STRANGER];
            let mut two = [(me, 0), (other, 1)];
            if first == 1 {
                two.reverse();
            }
            for (unit, seat) in two {
                set_ride(&mut w, unit, Some(rider(CART, seat)), true);
            }
            (w, me, cart)
        };
        for first in [0, 1] {
            // Its exit's anim is behind both.
            let (mut w, me, cart) = seats(first);
            assert!(exits(&mut w, me));
            load_cart(&mut w, cart);
            assert_eq!(on_bone(&w, cart), Some((EXIT, false)));
            // It leaves with none.
            let (mut w, me, cart) = seats(first);
            set_ride(&mut w, me, None, false);
            load_cart(&mut w, cart);
            let last = if first == 0 { RIDE_2 } else { RIDE };
            assert_eq!(on_bone(&w, cart), Some((last, true)), "first {first}");
        }
        let (mut w, me, cart) = world();
        looping_seats(&mut w, cart, BONE.into());
        set_ride(&mut w, me, Some(rider(CART, 0)), true);
        set_ride(&mut w, me, None, false);
        load_cart(&mut w, cart);
        assert_eq!(on_bone(&w, cart), None, "nobody rides");
    }

    /// `unit` leaves view.
    fn out_of_view(w: &mut World, unit: Entity) {
        let guid = w.get::<Guid>(unit).unwrap().0;
        w.resource_mut::<GuidIndex>().0.remove(&guid);
        crate::net::tear_down(w.entity_mut(unit));
    }

    /// The cart's old model is replaced by one that loads.
    fn swap_cart(w: &mut World, cart: Entity) {
        super::super::model_swapped(w, cart, false);
        crate::entities::rebuild_visual(&mut w.commands(), cart);
        w.flush();
        seat_frame(w);
    }

    type Rides = (Option<(u16, bool)>, Vec<(u8, u16)>);

    /// The cart's key bone and whole-model ride loops.
    fn rides(w: &World, cart: Entity) -> Rides {
        let whole = w.get::<crate::vehicle::VehicleSeatLoop>(cart);
        (
            on_bone(w, cart),
            whole.map(|l| l.0.clone()).unwrap_or_default(),
        )
    }

    /// A vehicle's new model plays none of the ride loops its passengers held on the old one, loaded
    /// (`0x757900`-`0x757926`) or still loading, whose queue goes with it, until somebody sits down again
    /// (`0x7578d0` at `0x7179f3`): on a key bone or the whole model. The body's swap under a mount drops
    /// none (`0x7179e2`), the mount's own does (`0x71792e`).
    #[test]
    fn a_vehicles_new_model_has_no_ride_loop_until_one_sits_down() {
        for bone in [BONE.into(), -1] {
            for loaded in [true, false] {
                let (mut w, me, cart) = world();
                looping_seats(&mut w, cart, bone);
                let other = w.resource::<GuidIndex>().0[&STRANGER];
                if loaded {
                    load_cart(&mut w, cart);
                }
                set_ride(&mut w, me, Some(rider(CART, 0)), true);
                let on = |anim, seat| match bone {
                    -1 => (None, vec![(seat, anim)]),
                    _ => (Some((anim, true)), vec![]),
                };
                if loaded {
                    assert_eq!(rides(&w, cart), on(RIDE, 0));
                }
                swap_cart(&mut w, cart);
                // One that sits down while the new model loads is the only one to play.
                let sits = |w: &mut World| set_ride(w, other, Some(rider(CART, 1)), true);
                if loaded {
                    sits(&mut w);
                }
                load_cart(&mut w, cart);
                if !loaded {
                    assert_eq!(rides(&w, cart), (None, vec![]), "{bone}");
                    sits(&mut w);
                }
                assert_eq!(rides(&w, cart), on(RIDE_2, 1), "{bone} {loaded}");
                assert_eq!(state(&w, me), SEATED);
                // The first one's leaving is not the other's (`0x757870`).
                set_ride(&mut w, me, None, false);
                assert_eq!(rides(&w, cart), on(RIDE_2, 1), "{bone} {loaded}");
                let mount = w.spawn_empty().id();
                w.entity_mut(cart)
                    .insert(crate::entities::mount::MountChild(mount));
                super::super::model_swapped(&mut w, cart, false);
                assert_eq!(rides(&w, cart), on(RIDE_2, 1), "the body under a mount");
                super::super::model_swapped(&mut w, cart, true);
                assert_eq!(rides(&w, cart), (None, vec![]), "the mount");
            }
        }
    }

    /// A move held for its vehicle's anim runs as the loaded model that plays it is replaced (`0x75791b`,
    /// `0x7573e6`); replaced while it loads, the anim is lost and the wait lasts its 3 s (`0x7578fb`,
    /// `0x7490d1`).
    #[test]
    fn a_vehicles_new_model_ends_a_wait_on_the_old_ones_anim() {
        for bone in [BONE.into(), -1] {
            for loaded in [true, false] {
                let (mut w, me, cart) = world();
                looping_seats(&mut w, cart, bone);
                if loaded {
                    load_cart(&mut w, cart);
                }
                set_ride(&mut w, me, Some(rider(CART, 0)), true);
                assert!(exits(&mut w, me));
                swap_cart(&mut w, cart);
                assert_eq!(w.entity(me).contains::<TransitWait>(), !loaded, "{bone}");
                load_cart(&mut w, cart);
                assert_eq!(rides(&w, cart), (None, vec![]), "{bone} {loaded}");
                passes(&mut w, 2900);
                assert_eq!(w.entity(me).contains::<TransitWait>(), !loaded, "{bone}");
                passes(&mut w, 200);
                assert!(!w.entity(me).contains::<TransitWait>(), "{bone}");
            }
        }
    }

    /// A seated passenger that leaves view has its loop to the anim's next end (`0x7572f2`, `0x757382`),
    /// against a later rider's leaving too (`0x757870`), whose own claim keeps the bone past it; one that a
    /// loading vehicle queues plays one pass.
    #[test]
    fn a_passenger_out_of_view_leaves_its_ride_loop_to_the_next_end() {
        let pass = |w: &mut World, cart, dt| {
            w.get_mut::<benilla_world::rig_anim::KeyBoneAnims>(cart)
                .unwrap()
                .advance(dt);
        };
        for (loaded, later) in [
            (true, None),
            (false, None),
            (true, Some(false)),
            (true, Some(true)),
            (false, Some(false)),
            (false, Some(true)),
        ] {
            let (mut w, me, cart) = world();
            looping_seats(&mut w, cart, BONE.into());
            let other = w.resource::<GuidIndex>().0[&STRANGER];
            if loaded {
                load_cart(&mut w, cart);
            }
            set_ride(&mut w, other, Some(rider(CART, 1)), true);
            out_of_view(&mut w, other);
            if let Some(stays) = later {
                set_ride(&mut w, me, Some(rider(CART, 0)), true);
                if !stays {
                    set_ride(&mut w, me, None, false);
                }
            }
            if !loaded {
                load_cart(&mut w, cart);
            }
            let on = if later.is_some() { RIDE } else { RIDE_2 };
            pass(&mut w, cart, 0.5);
            assert_eq!(on_bone(&w, cart), Some((on, true)), "{loaded} {later:?}");
            pass(&mut w, cart, 0.5);
            let after = (later == Some(true)).then_some((RIDE, true));
            assert_eq!(on_bone(&w, cart), after, "{loaded} {later:?}");
            // It sat down past the end, and leaves an empty bone.
            set_ride(&mut w, me, Some(rider(CART, 0)), true);
            assert_eq!(on_bone(&w, cart), Some((RIDE, true)));
            set_ride(&mut w, me, None, false);
            assert_eq!(on_bone(&w, cart), None, "{loaded} {later:?}");
        }
    }

    /// The last ride loop's leaving lets go an enter's or exit's anim on its bone that no passenger waits on
    /// any more (`0x74827e`, `0x75789c`), not one still waited on (`0x757870`).
    #[test]
    fn the_last_ride_loop_takes_an_unheard_exit_anim_with_it() {
        for heard in [true, false] {
            let (mut w, me, cart) = world();
            looping_seats(&mut w, cart, BONE.into());
            let other = w.resource::<GuidIndex>().0[&STRANGER];
            load_cart(&mut w, cart);
            set_ride(&mut w, me, Some(rider(CART, 0)), true);
            set_ride(&mut w, other, Some(rider(CART, 1)), true);
            assert!(exits(&mut w, other));
            if !heard {
                w.entity_mut(other).remove::<TransitWait>();
            }
            assert_eq!(on_bone(&w, cart), Some((EXIT, false)));
            set_ride(&mut w, me, None, false);
            assert_eq!(on_bone(&w, cart), heard.then_some((EXIT, false)));
        }
        // On the whole model its driver is told, another's ride loop holding it back too.
        for (heard, rides) in [(true, false), (false, false), (false, true)] {
            let (mut w, me, cart) = world();
            looping_seats(&mut w, cart, -1);
            let other = w.resource::<GuidIndex>().0[&STRANGER];
            load_cart(&mut w, cart);
            set_ride(&mut w, me, Some(rider(CART, 0)), true);
            set_ride(&mut w, other, Some(rider(CART, 1)), true);
            if !rides {
                assert!(exits(&mut w, other));
            }
            if !heard {
                w.entity_mut(other).remove::<TransitWait>();
            }
            let driver = |w: &mut World, f: fn(&mut crate::creature_anim::AnimDriver) -> bool| {
                f(&mut w.get_mut(cart).unwrap())
            };
            driver(&mut w, |d| {
                d.arm_mut().hold_transit();
                true
            });
            set_ride(&mut w, me, None, false);
            let goes = driver(&mut w, |d| d.arm_mut().lets_seat_go());
            assert_eq!(goes, !heard && !rides, "{heard} {rides}");
        }
    }

    /// A passenger whose exit begins ends its ride loop (`0x748a24`-`0x748aa6`), not another's, on a
    /// key bone too (`0x757872`-`0x75789c`).
    #[test]
    fn an_exits_pre_delay_ends_the_ride_loop() {
        use crate::vehicle::VehicleSeatLoop;
        for bone in [-1, BONE.into()] {
            let (mut w, me, cart) = world();
            looping_seats(&mut w, cart, bone);
            load_cart(&mut w, cart);
            w.entity_mut(cart)
                .insert(VehicleSeatLoop(vec![(1, RIDE_2)]));
            set_ride(&mut w, me, Some(rider(CART, 0)), true);
            assert_eq!(state(&w, me), SEATED);
            let loops = |w: &World| w.get::<VehicleSeatLoop>(cart).unwrap().0.clone();
            if bone < 0 {
                assert_eq!(loops(&w), [(1, RIDE_2), (0, RIDE)]);
            } else {
                assert_eq!(loops(&w), [(1, RIDE_2)]);
                assert_eq!(on_bone(&w, cart), Some((RIDE, true)));
            }
            set_ride(&mut w, me, None, true);
            assert_eq!(state(&w, me), 4);
            assert_eq!(loops(&w), [(1, RIDE_2)]);
            assert_eq!(on_bone(&w, cart), None);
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
}
