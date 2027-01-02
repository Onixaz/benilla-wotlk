//! A seated passenger drawn on its seat (`0x74a7f0` in state 3): its model hangs from the vehicle
//! model's seat attachment (the attachment table by the seat's attachment id, `0xa2d3f0`), the
//! model being a mounted unit's mount before its body (`0x6e6f80`), placed by
//! `0x7490f0`: turned by its facing less the seat's yaw, rolled and pitched by the seat, scaled
//! to its own size, its own `passengerAttachmentID` point (`0x748400`) on the seat's offset. A
//! vehicle model without that attachment carries the passenger at the vehicle's own frame. The
//! rig moves as a mount's rider does ([`crate::units::entities::mount`]), so nothing riding the
//! passenger is rebuilt; it holds the seat's ride anim (`0x747b20`).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::transform::helper::TransformHelper;

use benilla_assets::coords::wow_to_bevy;
use benilla_formats::VehicleSeatRec;
use benilla_protocol::messages::TransportPose;
use benilla_world::model_fade::DespawnFade;
use benilla_world::model_render::RanksUnder;
use benilla_world::rig_anim::{AnimClock, AnimPlayer, RigFrame, RigPose};

use crate::game_world::transport::TransportRider;
use crate::player::{Player, SeatHold};
use crate::units::entities::mount::{MountBody, MountChild};
use crate::units::entities::{BoneAttach, VisualAttached};
use benilla_session::net::{Embodied, Guid, GuidIndex, NetEntity, ObjectStore, SelfGuid};

use super::camera::unit_facing;
use super::passenger::{SeatRecord, Transit};
use super::targeting::SEAT_ALLOWS_TURNING;
use super::transit::TransitAnchor;
use super::{Passenger, Vehicle, VehicleTables, SEATED};

/// The seat attachment table, by `VehicleSeat.attachmentID` (`0xa2d3f0`).
const SEAT_ATTACHMENTS: [u16; 22] = [
    20, 34, 19, 21, 22, 17, 23, 24, 25, 15, 16, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 0,
];

/// `ANIM_COUNT`, the "no anim" answer of the seat's anim getters.
const NO_ANIM: i32 = 506;

/// On a passenger drawn on a seat: the vehicle and slot, and the seat anchor its rig roots under.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct SeatRide {
    vehicle: Entity,
    seat: u8,
    /// The passenger state whose [`SeatPose`] was last written (`3` seated or `4` exit pre-delay).
    state: u8,
    pub(super) anchor: Entity,
    /// The anchor's local transform as last written.
    local: Transform,
    /// Whether its model is attached to the one the seat hangs from ([`is_attached`]).
    attached: bool,
    /// Whether this seat's `0x20000` ride loop plays on a key bone of the vehicle (`0x756f80`).
    key_loop: bool,
}

impl SeatRide {
    /// Only this seat's own loop on the vehicle ends as its passenger leaves the seated state, on
    /// either bone (`0x748a24`-`0x748aa6`).
    fn end_loop(&self, commands: &mut Commands, passenger: Entity) {
        if self.key_loop {
            key_bones(commands, self.vehicle, move |p, clock| {
                p.end_vehicle_ride(passenger, clock);
            });
        } else {
            end_ride_loop(commands, self.vehicle, self.seat);
        }
    }
}

impl SeatRide {
    /// The vehicle whose model the passenger's is attached to, if it is.
    pub(crate) fn hung_on(&self) -> Option<Entity> {
        self.attached.then_some(self.vehicle)
    }

    /// Seated on `vehicle`, attached to its model or not.
    #[cfg(test)]
    pub(crate) fn seated_for_tests(vehicle: Entity, attached: bool) -> Self {
        Self {
            vehicle,
            seat: 0,
            state: SEATED,
            anchor: Entity::PLACEHOLDER,
            local: Transform::IDENTITY,
            attached,
            key_loop: false,
        }
    }
}

/// On a seat anchor: the passenger whose rig it carries, so it goes when the passenger does.
#[derive(Component)]
pub(crate) struct SeatAnchor(Entity);

/// The anims a passenger holds in its current seat state (`0x747b20`, `0x747bd0`), each a
/// one-shot start before its loop. The lower pair replaces the body's base pick; the upper pair
/// rides the torso while the seat animates it (`flags & 0x4`), under any one-shot. The start flags
/// clear on each state change (`0x7489c0`), which a fresh component is; an enter's two states and
/// an exit's two states are each one.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SeatPose {
    /// The base's start and loop.
    pub(crate) lower: [Option<u16>; 2],
    /// The torso's start and loop.
    pub(crate) upper: [Option<u16>; 2],
    /// An exit's end, played once as the passenger stands back on its own (`0x74b9c0`).
    pub(crate) end: Option<u16>,
    /// An exit (states 4 and 5), whose end runs `0x74b9c0` with or without an anim of its own.
    pub(crate) exits: bool,
    /// The seat plays the end even falling, swimming or flying (`flags & 0x200000`).
    pub(crate) end_forced: bool,
    /// Seated (state 3) with a ride lower anim: every one-shot then plays on the torso, so the
    /// legs keep the seat's pose (`0x723e30`'s first test).
    pub(crate) seated_lower: bool,
}

impl SeatPose {
    /// Whether the seat's lower anim takes the base (`0x738e47`-`0x738e86`), so its passenger's own
    /// picks go on the torso; a pose with an upper pair is a seated one.
    pub(crate) fn holds_base(&self) -> bool {
        let any = |pair: [Option<u16>; 2]| pair[0].or(pair[1]).is_some();
        self.seated_lower || any(self.lower) && any(self.upper)
    }

    /// The upper anim (`0x747bd0`): the start until it is `spent`, then the loop.
    pub(crate) fn upper_anim(&self, spent: bool) -> Option<u16> {
        self.upper[0].filter(|_| !spent).or(self.upper[1])
    }
}

/// On the model playing a vehicle's seat anims ([`anim_model`]): the whole-model ride loops seated
/// passengers' `0x20000` seats play on it (`0x7489c0`, through `0x756f80`), each played again at its
/// end (`0x747980` for `0x757280`) until its last seat lets go (`0x7577e0`), keyed by seat index so
/// exiting one seat never clears another seat's loop. Per-bone loops (`bone < 35`) live on [`benilla_world::rig_anim::AnimPlayer`].
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct VehicleSeatLoop(pub(crate) Vec<(u8, u16)>);

impl VehicleSeatLoop {
    /// The active whole-model seat ride loop anim, if any seat holds one.
    pub(crate) fn active_anim(&self) -> Option<u16> {
        self.0.last().map(|&(_, anim)| anim)
    }

    /// Arm `anim` for `seat`, replacing any prior entry for that seat.
    pub(crate) fn set(&mut self, seat: u8, anim: u16) {
        self.0.retain(|&(s, _)| s != seat);
        self.0.push((seat, anim));
    }

    /// Clear `seat`'s entry; returns `true` when no seat loops remain.
    pub(crate) fn clear(&mut self, seat: u8) -> bool {
        self.0.retain(|&(s, _)| s != seat);
        self.0.is_empty()
    }
}

/// A seated passenger whose ride loop a loading `model` has queued, until it is placed there.
#[derive(Component, Clone, Copy, Debug)]
pub(super) struct RideQueued {
    pub(super) model: Entity,
    seat: u8,
    /// Whether it claims a key bone ([`SeatRide`]'s `key_loop`).
    key_loop: bool,
}

/// `rider`'s queued ride loops on `model` hold their key bone no longer, on `key_bone` alone where
/// one is named.
pub(super) fn unclaim_queued(
    commands: &mut Commands,
    model: Entity,
    rider: Entity,
    key_bone: Option<u8>,
) {
    commands.queue(move |world: &mut World| {
        let Some(mut queue) = world.get_mut::<crate::units::creature_anim::LoadSeat>(model) else {
            return;
        };
        for ask in &mut queue.0 {
            if key_bone.is_some() && ask.key_bone != key_bone {
                continue;
            }
            if let Some(ride) = ask.ride.as_mut().filter(|r| r.rider == rider) {
                ride.claims = false;
            }
        }
    });
}

/// A seat's ride loop asked of a loading `model` (`0x748f91`): queued there, and the whole model's
/// held as a seated loop for its passes.
fn queue_ride(
    commands: &mut Commands,
    model: Entity,
    ask: crate::units::creature_anim::QueuedSeat,
    seat: u8,
) {
    commands.queue(move |world: &mut World| {
        if ask.key_bone.is_none() {
            if let Ok(mut e) = world.get_entity_mut(model) {
                e.entry::<VehicleSeatLoop>()
                    .or_insert_with(|| VehicleSeatLoop(Vec::new()))
                    .get_mut()
                    .set(seat, ask.anim);
            }
        }
        crate::units::creature_anim::LoadSeat::push(world, model, ask);
    });
}

/// Runs `f` on the [`AnimPlayer`] of the model playing `vehicle`'s seat anims, the claims of
/// passengers no longer held dropped first (`0x7572f2`).
pub(super) fn key_bones(
    commands: &mut Commands,
    vehicle: Entity,
    f: impl FnOnce(&mut AnimPlayer, &AnimClock) + Send + 'static,
) {
    commands.queue(move |world: &mut World| {
        let clock = world
            .get_resource::<AnimClock>()
            .copied()
            .or_else(|| world.get_resource::<Time>().map(AnimClock::from_time))
            .unwrap_or_default();
        let held = |rider: Entity| world.get::<Guid>(rider).is_some();
        let model = anim_model(vehicle, world.get::<MountChild>(vehicle));
        let gone: Vec<Entity> = world
            .get::<AnimPlayer>(model)
            .map(|p| p.vehicle_riders().filter(|&r| !held(r)).collect())
            .unwrap_or_default();
        if let Ok(mut e) = world.get_entity_mut(model) {
            let mut e = e.entry::<AnimPlayer>().or_default();
            let mut player = e.get_mut();
            player.drop_vehicle_riders(&gone);
            f(&mut player, &clock);
        }
    });
}

/// Ends `seat`'s whole-model ride loop on `vehicle` (`0x7577e0`).
pub(super) fn end_ride_loop(commands: &mut Commands, vehicle: Entity, seat: u8) {
    commands.queue(move |world: &mut World| {
        let model = anim_model(vehicle, world.get::<MountChild>(vehicle));
        let Ok(mut e) = world.get_entity_mut(model) else {
            return;
        };
        if e.get_mut::<VehicleSeatLoop>()
            .is_some_and(|mut l| l.clear(seat))
        {
            e.remove::<VehicleSeatLoop>();
        }
    });
}

/// A seat anim column: `-1` and 506, the getters' "no anim", are none.
fn seat_anim(id: i32) -> Option<u16> {
    u16::try_from(id).ok().filter(|&a| i32::from(a) != NO_ANIM)
}

/// The passenger's anims in seat state `state` (the lower pair `0x747b20`, picked at `0x748560`; the
/// upper `0x747bd0`, picked at `0x7485b0`): the enter's (states 1 and 2) where the seat animates the
/// enter (`flags & 0x1`); the ride's (3) where it animates the ride (`0x2`), with the upper pair
/// under `0x4`; the exit's (4 and 5) where the seat's exit flag holds (`exit_anims`, `0x74bb60`),
/// always with its end, and told even with none of them. `None` when the state has none.
pub(crate) fn seat_pose(seat: &VehicleSeatRec, state: u8, exit_anims: bool) -> Option<SeatPose> {
    let pair = |start: i32, loop_: i32| [seat_anim(start), seat_anim(loop_)];
    let a = &seat.passenger_anims;
    let pose = match state {
        1 | 2 if seat.flags & 0x1 != 0 => SeatPose {
            lower: pair(a[0], a[1]),
            ..SeatPose::default()
        },
        3 => SeatPose {
            lower: if seat.flags & 0x2 != 0 {
                pair(a[2], a[3])
            } else {
                [None; 2]
            },
            seated_lower: seat.flags & 0x2 != 0
                && (seat_anim(a[2]).is_some() || seat_anim(a[3]).is_some()),
            upper: if seat.flags & 0x4 != 0 {
                pair(a[4], a[5])
            } else {
                [None; 2]
            },
            ..SeatPose::default()
        },
        4 | 5 => {
            let end = seat_anim(seat.exit_anims[2]);
            SeatPose {
                lower: if exit_anims {
                    pair(seat.exit_anims[0], seat.exit_anims[1])
                } else {
                    [None; 2]
                },
                end,
                exits: true,
                end_forced: end.is_some() && seat.flags & 0x20_0000 != 0,
                ..SeatPose::default()
            }
        }
        _ => return None,
    };
    (pose != SeatPose::default()).then_some(pose)
}

/// `0x74bb60`: the seat's exit anims play for a unit whose extra flags carry `0x40` under seat flag
/// `0x8`, for any other under `0x8000`.
pub(crate) fn plays_exit_anims(seat: &VehicleSeatRec, flags2: u16) -> bool {
    let flag = if flags2 & 0x40 != 0 { 0x8 } else { 0x8000 };
    seat.flags & flag != 0
}

/// `0x7490f0`'s local transform: the seat's turn, roll and pitch on the passenger's facing,
/// `scale` the passenger's size over the frame it hangs from, and its own point `pivot` (model
/// space, `None` without one) carried onto the seat's offset.
pub(super) fn seat_transform(
    seat: &VehicleSeatRec,
    facing: f32,
    scale: f32,
    pivot: Option<Vec3>,
) -> Transform {
    // The WoW axes in Bevy's: Z up is +Y, X forward is -Z, Y left is -X.
    let rotation = Quat::from_rotation_y(facing - seat.passenger_yaw)
        * Quat::from_rotation_z(-seat.passenger_roll)
        * Quat::from_rotation_x(-seat.passenger_pitch);
    let offset = wow_to_bevy(seat.attachment_offset);
    let carried = pivot.map_or(Vec3::ZERO, |p| rotation * (-p * scale));
    Transform {
        translation: offset + carried,
        rotation,
        scale: Vec3::splat(scale),
    }
}

/// The vehicle model's seat attachment: its bone and its offset from that bone.
pub(super) fn seat_point(
    seat: &VehicleSeatRec,
    points: Option<&BoneAttach>,
) -> Option<(u16, Vec3)> {
    let id = SEAT_ATTACHMENTS.get(usize::try_from(seat.attachment_id).ok()?)?;
    points?.points.get(id).copied()
}

/// The seat whose hold a passenger is drawn in (`0x74a7f0`): its own once seated, and through a
/// pre-delay the one it is leaving, if any (`0x74ab82`).
pub(super) fn held_seat(p: &Passenger, record: Option<&SeatRecord>) -> Option<(u64, u8)> {
    match p.state {
        SEATED => Some((p.vehicle, p.seat)),
        1 | 4 => record.and_then(SeatRecord::left),
        _ => None,
    }
}

/// Whether a passenger's model is attached to the one its seat hangs from (`0x74ad02`): only at an
/// attachment that model has. Without one it is placed by that model's frame and stays a model of
/// its own (`0x749392`, skipped at `0x74acf8`). Through a pre-delay the row of the change under way
/// must name an attachment as well (`0x74abef`).
fn is_attached(place: &SeatPlace, state: u8, row: &VehicleSeatRec) -> bool {
    let named = usize::try_from(row.attachment_id).is_ok_and(|id| id < SEAT_ATTACHMENTS.len());
    place.bone.is_some() && (state == SEATED || named)
}

/// Ranks an attached passenger's model at its vehicle's sort depth (`0x82e36a`); one that is not
/// attached keeps its own.
fn rank(commands: &mut Commands, passenger: Entity, vehicle: Entity, attached: bool) {
    let mut passenger = commands.entity(passenger);
    if attached {
        passenger.insert(RanksUnder(vehicle));
    } else {
        passenger.remove::<RanksUnder>();
    }
}

/// Where a passenger stands on a seat (`0x7490f0`): the model the seat hangs from, its bone there
/// with the seat's attachment, and the passenger's transform under that bone, else under the
/// model's own frame.
pub(super) struct SeatPlace {
    model: Entity,
    bone: Option<u16>,
    local: Transform,
}

/// The model that plays `vehicle`'s seat anims, and that its seats hang from: its mount's while it
/// has one, else its own (`0x6e6f80`, asked at `0x756f8b`).
pub(crate) fn anim_model(vehicle: Entity, mount: Option<&MountChild>) -> Entity {
    mount.map_or(vehicle, |m| m.0)
}

/// The models a seat and its passenger are placed by.
#[derive(SystemParam)]
pub(super) struct SeatModels<'w, 's> {
    #[allow(clippy::type_complexity)] // the body, its bones, its mount and its display, one read
    vehicles: Query<
        'w,
        's,
        (
            Has<VisualAttached>,
            Option<&'static BoneAttach>,
            Option<&'static MountChild>,
            Option<&'static ObjectStore>,
        ),
        With<Vehicle>,
    >,
    mounts: Query<'w, 's, (Has<VisualAttached>, Option<&'static BoneAttach>), With<MountBody>>,
    own: Query<'w, 's, Option<&'static BoneAttach>>,
    frames: TransformHelper<'w, 's>,
}

impl SeatModels<'_, '_> {
    /// The model `vehicle`'s seats hang from, its mount's before its body's (`0x6e6f80`); none while
    /// that is still building.
    fn model(&self, vehicle: Entity) -> Option<(Entity, Option<&BoneAttach>)> {
        let (built, points, mount, store) = self.vehicles.get(vehicle).ok()?;
        let model = anim_model(vehicle, mount);
        let (built, points) = match mount {
            Some(_) => self.mounts.get(model).ok()?,
            None => {
                let mounts = store.is_some_and(|s| s.0.unit_mount_display_id() != 0);
                (built && !mounts, points)
            }
        };
        built.then_some((model, points))
    }

    /// [`anim_model`] of a held vehicle.
    fn playing(&self, vehicle: Entity) -> Option<Entity> {
        let (_, _, mount, _) = self.vehicles.get(vehicle).ok()?;
        Some(anim_model(vehicle, mount))
    }

    /// Whether the model `vehicle`'s seats hang from is up.
    pub(super) fn built(&self, vehicle: Entity) -> bool {
        self.model(vehicle).is_some()
    }

    /// `passenger`'s place on `seat` of `vehicle`, turned to `facing`; none before its model is up.
    pub(super) fn place(
        &self,
        seat: &VehicleSeatRec,
        vehicle: Entity,
        passenger: Entity,
        facing: f32,
        poses: &Query<&mut RigPose>,
    ) -> Option<SeatPlace> {
        let (model, points) = self.model(vehicle)?;
        // `0x748400`: the passenger's own point, made model-space from its bone's bind pivot.
        let pivot = u16::try_from(seat.passenger_attachment_id)
            .ok()
            .and_then(|id| self.own.get(passenger).ok()??.points.get(&id).copied())
            .and_then(|(bone, offset)| Some(poses.get(passenger).ok()?.bind_pivot(bone)? + offset));
        let scale = |e: Entity| {
            let frame = self.frames.compute_global_transform(e).ok()?;
            Some(frame.scale().x)
        };
        let local = seat_transform(
            seat,
            facing,
            scale(passenger)? / scale(model)?.max(0.001),
            pivot,
        );
        let point = seat_point(seat, points);
        Some(SeatPlace {
            model,
            bone: point.map(|(bone, _)| bone),
            local: Transform {
                translation: local.translation + point.map_or(Vec3::ZERO, |(_, offset)| offset),
                ..local
            },
        })
    }

    /// A place's point in the world (`0x7493b0`), on the vehicle as it stands this frame.
    pub(super) fn world(&self, place: &SeatPlace, poses: &Query<&mut RigPose>) -> Option<Vec3> {
        let frame = |e| self.frames.compute_global_transform(e).ok();
        let point = match place.bone {
            Some(bone) => {
                let rig = poses.get(place.model).ok()?;
                let joint = frame(rig.joints_root)?.affine() * *rig.model.get(usize::from(bone))?;
                joint.transform_point3(place.local.translation)
            }
            None => frame(place.model)?.transform_point(place.local.translation),
        };
        Some(point)
    }
}

/// How deep a chain of rides a place is carried through.
const RIDE_DEPTH: usize = 8;

/// What a place on a ride is carried through: each unit's frame, its seat and its ride.
type RideUnits<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        Option<&'static Passenger>,
        Option<&'static mut TransportRider>,
        Has<Embodied>,
    ),
>;

/// Whether the passenger `p` is aboard the vehicle of its ride `r`: from the change that boards it
/// to the one that leaves (`0x6ea1d0`), its motion there included.
fn aboard(p: &Passenger, r: &TransportRider) -> bool {
    matches!(p.state, 1..=SEATED) && p.vehicle == r.transport_guid
}

/// The transport block of a passenger's own packets, while it is aboard.
pub(crate) fn seat_tail(
    rider: Option<&TransportRider>,
    seat: Option<&Passenger>,
) -> Option<TransportPose> {
    let r = rider.filter(|r| seat.is_some_and(|p| aboard(p, r)))?;
    Some(TransportPose {
        guid: r.transport_guid,
        pos: benilla_protocol::wire::Vector3d {
            x: r.local_pos[0],
            y: r.local_pos[1],
            z: r.local_pos[2],
        },
        orientation: r.local_orientation,
        seat: r.seat,
        time: Default::default(),
    })
}

/// A unit's own position and facing, and aboard a vehicle that vehicle with its place there.
struct Footing {
    own: (Vec3, f32),
    ride: Option<(u64, Vec3, f32)>,
}

impl Footing {
    /// The unit we drive (`driven`) stands and faces as its mover does ([`unit_facing`]), which a
    /// packet moves ahead of its transform.
    fn of(
        own: &Transform,
        seat: Option<&Passenger>,
        rider: Option<&TransportRider>,
        driven: bool,
        player: Option<&Player>,
    ) -> Self {
        let player = player.filter(|p| !p.reseat);
        let at = player.filter(|p| driven && p.active).map(|p| p.pos);
        Self {
            own: (
                at.unwrap_or(own.translation),
                unit_facing(own, driven, player),
            ),
            ride: seat
                .zip(rider)
                .filter(|(p, r)| aboard(p, r))
                .map(|(p, r)| (p.vehicle, wow_to_bevy(r.local_pos), r.local_orientation)),
        }
    }
}

/// The world position and facing of `unit` (`0x717fc0`, `0x717ec0`): aboard a vehicle its local
/// place and facing through the vehicle's, up the chain of rides (`0x717f7a`); any other's own.
/// 12340 keeps each vehicle's frame, built at its moves and down to the vehicles riding it
/// (`0x758130`, `0x757be0`); here it is read when asked for.
fn carried(
    unit: Entity,
    read: &dyn Fn(Entity) -> Option<Footing>,
    index: &GuidIndex,
    depth: usize,
) -> Option<(Vec3, f32)> {
    let Footing { own, ride } = read(unit)?;
    let through = ride
        .filter(|_| depth < RIDE_DEPTH)
        .and_then(|(vehicle, local, turn)| {
            let (at, yaw) = carried(*index.0.get(&vehicle)?, read, index, depth + 1)?;
            Some((at + Quat::from_rotation_y(yaw) * local, yaw + turn))
        });
    Some(through.unwrap_or(own))
}

/// [`carried`] with the `World` lent.
pub(crate) fn world_frame(world: &World, unit: Entity) -> Option<(Vec3, f32)> {
    let read = |e: Entity| {
        Some(Footing::of(
            world.get::<Transform>(e)?,
            world.get::<Passenger>(e),
            world.get::<TransportRider>(e),
            world.get::<Embodied>(e).is_some(),
            world.get_resource::<Player>(),
        ))
    };
    carried(unit, &read, world.get_resource::<GuidIndex>()?, 0)
}

/// [`carried`] for a system.
#[derive(SystemParam)]
pub(super) struct RideFrames<'w, 's> {
    #[allow(clippy::type_complexity)] // a unit's frame and what it rides, one read
    units: Query<
        'w,
        's,
        (
            &'static Transform,
            Option<&'static Passenger>,
            Option<&'static TransportRider>,
            Has<Embodied>,
        ),
    >,
    index: Res<'w, GuidIndex>,
    player: Option<Res<'w, Player>>,
}

impl RideFrames<'_, '_> {
    pub(super) fn of(&self, unit: Entity) -> Option<(Vec3, f32)> {
        let read = |e: Entity| {
            let (own, seat, rider, driven) = self.units.get(e).ok()?;
            Some(Footing::of(
                own,
                seat,
                rider,
                driven,
                self.player.as_deref(),
            ))
        };
        carried(unit, &read, &self.index, 0)
    }

    pub(super) fn held(&self, guid: u64) -> Option<Entity> {
        self.index.0.get(&guid).copied()
    }

    /// An object's own frame, none for one not held.
    pub(super) fn frame(&self, guid: u64) -> Option<Transform> {
        Some(*self.units.get(self.held(guid)?).ok()?.0)
    }
}

/// The seat a unit aboard a vehicle, faced `facing`, holds that on; none off one. Of a vehicle or a
/// seat row not held nothing stops it turning (`0x74b95f`, `0x74b981`).
fn seat_hold(
    rider: &TransportRider,
    seat: &Passenger,
    vehicle: Option<(f32, u32)>,
    facing: f32,
    tables: &VehicleTables,
) -> Option<SeatHold> {
    let row = vehicle.and_then(|(_, id)| tables.seat(id, usize::from(seat.seat)));
    let pose = seat_tail(Some(rider), Some(seat))?;
    Some(SeatHold {
        pose,
        yaw: vehicle.map_or(facing - pose.orientation, |(yaw, _)| yaw),
        fixed: row.is_some_and(|r| r.flags & SEAT_ALLOWS_TURNING == 0),
    })
}

/// What the display facing asks of a seat (`0x73616c`).
#[derive(SystemParam)]
pub(crate) struct SeatTurns<'w, 's> {
    tables: Option<Res<'w, VehicleTables>>,
    vehicles: Query<'w, 's, &'static Vehicle>,
}

impl SeatTurns<'_, '_> {
    /// Whether a unit in `seat` of `vehicle` turns toward what it faces: in a seat with `0x400`
    /// (`0x736175`), or with no seat row (`0x736173`).
    pub(crate) fn lets(&self, vehicle: Entity, seat: i8) -> bool {
        let row = self.tables.as_ref().and_then(|tables| {
            let id = self.vehicles.get(vehicle).ok()?.id;
            tables.seat(id, usize::try_from(seat).ok()?)
        });
        row.is_none_or(|r| r.flags & SEAT_ALLOWS_TURNING != 0)
    }
}

/// [`seat_hold`] of the held unit `guid`.
pub(crate) fn seat_of(world: &World, guid: u64) -> Option<SeatHold> {
    let index = &world.get_resource::<GuidIndex>()?.0;
    let unit = *index.get(&guid)?;
    let (rider, seat) = (world.get(unit)?, world.get::<Passenger>(unit)?);
    let vehicle = index.get(&seat.vehicle).and_then(|&v| {
        let id = world.get::<Vehicle>(v)?.id;
        Some((world_frame(world, v)?.1, id))
    });
    let facing = world_frame(world, unit)?.1;
    seat_hold(rider, seat, vehicle, facing, world.get_resource()?)
}

/// A unit aboard a vehicle stands at its local place through it, faced as it turns ([`carried`]),
/// from the change that boards it, ahead of its model's motion: what reads the unit's own frame,
/// ours or a remote's, follows the vehicle with it. What our mover turned on its seat since is its
/// local facing's, and its camera, relative to that facing (`0x604490`), turns with the vehicle but
/// under a look, whose yaw is its own (`0x6019b0`).
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // a Bevy system's full input set
pub(super) fn follow_vehicles(
    (index, self_guid): (Res<GuidIndex>, Option<Res<SelfGuid>>),
    tables: Res<VehicleTables>,
    vehicles: Query<&Vehicle>,
    mut units: RideUnits,
    mut passengers: Query<(
        Entity,
        &Passenger,
        Option<&Guid>,
        Option<&mut crate::net::RemoteMotion>,
        Option<&crate::net::DisplayFacing>,
    )>,
    mut player: Option<ResMut<Player>>,
    rig: Option<Res<crate::player::CameraControl>>,
    mut cams: Query<&mut crate::player::FlyCam>,
) {
    let mover = player
        .as_deref()
        .and_then(|p| p.mover(self_guid.and_then(|g| g.0)));
    let mut seated = false;
    for (entity, passenger, guid, motion, facing) in &mut passengers {
        let rider = units
            .get(entity)
            .ok()
            .and_then(|(_, _, rider, _)| rider.copied())
            .filter(|r| aboard(passenger, r));
        let Some(mut rider) = rider else {
            continue;
        };
        let moves = mover.is_some() && guid.map(|g| g.0) == mover;
        // A mover not yet re-seated onto keeps the last one's pose in [`Player`].
        let turned = player
            .as_deref()
            .filter(|p| moves && !p.reseat)
            .and_then(|p| {
                p.seat
                    .filter(|s| (s.pose.guid, s.pose.seat) == (rider.transport_guid, rider.seat))?
                    .turned(p.facing())
            });
        if let Some(turned) = turned {
            rider.local_orientation =
                (rider.local_orientation + turned).rem_euclid(std::f32::consts::TAU);
            if let Ok((_, _, Some(mut held), _)) = units.get_mut(entity) {
                held.local_orientation = rider.local_orientation;
            }
        }
        let driver = player.as_deref();
        let read = |e: Entity| {
            let (own, seat, rider, driven) = units.get(e).ok()?;
            Some(Footing::of(own, seat, rider, driven, driver))
        };
        let Some((at, yaw)) = carried(entity, &read, &index, 0) else {
            continue;
        };
        let vehicle = index.0.get(&passenger.vehicle).and_then(|&v| {
            let id = vehicles.get(v).ok()?.id;
            Some((carried(v, &read, &index, 0)?.1, id))
        });
        // Shown turned on its seat as far as its display facing is (`+0xaa0` at `0x717ecd`).
        let mut shown = facing
            .and_then(crate::net::DisplayFacing::deck)
            .map_or(yaw, |turned| yaw - rider.local_orientation + turned);
        if let Some(player) = player.as_deref_mut().filter(|_| moves) {
            seated = true;
            let hold = seat_hold(&rider, passenger, vehicle, yaw, &tables);
            if player.reseat {
                if player.seat != hold {
                    player.seat = hold;
                }
            } else {
                let turn = player.hold_seat(hold, yaw);
                player.pos = at;
                shown = player.model_yaw();
                // Boarding, the camera's own transition eases the turn out of its view.
                let looks =
                    rig.as_ref().is_some_and(|r| r.look_held()) && passenger.state == SEATED;
                if turn != 0.0 && !looks {
                    for mut cam in &mut cams {
                        cam.turn(turn);
                    }
                }
            }
        }
        if let Ok((mut transform, ..)) = units.get_mut(entity) {
            let rotation = Quat::from_rotation_y(shown);
            if transform.translation != at || transform.rotation != rotation {
                transform.translation = at;
                transform.rotation = rotation;
            }
        }
        if let Some(mut motion) = motion {
            motion.wow_pos = benilla_assets::coords::bevy_to_wow(at);
            motion.orientation = yaw;
        }
    }
    if let Some(player) = player
        .as_deref_mut()
        .filter(|p| !seated && p.seat.is_some())
    {
        player.seat = None;
    }
}

/// Seat each seated passenger's rig on its seat, keep its turn, and stand an unseated one back on
/// its own frame.
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // a Bevy system's full input set
pub(super) fn ride_seats(
    mut commands: Commands,
    passengers: Query<
        (
            Entity,
            &NetEntity,
            Option<&Passenger>,
            Option<&TransportRider>,
            Option<&SeatRide>,
            Has<TransitAnchor>,
            Option<&super::aim::MoveFlags2>,
            Option<&SeatRecord>,
            Option<&Transit>,
            Option<&crate::net::DisplayFacing>,
            Option<&RideQueued>,
        ),
        Or<(With<Passenger>, With<SeatRide>, With<RideQueued>)>,
    >,
    vehicles: Query<&Vehicle, Without<DespawnFade>>,
    // On the model playing a vehicle's seat anims ([`anim_model`]).
    mut anim_models: Query<
        (
            Option<&mut VehicleSeatLoop>,
            Option<&benilla_assets::ModelAnimations>,
        ),
        Without<DespawnFade>,
    >,
    models: SeatModels,
    mut poses: Query<&mut RigPose>,
    seat_anchors: Query<(), With<SeatAnchor>>,
    index: Res<GuidIndex>,
    tables: Res<VehicleTables>,
    creatures: Option<Res<crate::units::entities::Creatures>>,
    anim_data: Option<Res<crate::units::creature_anim::AnimData>>,
    unbuilt: Query<(), super::passenger::Unbuilt>,
    clock: Option<Res<AnimClock>>,
    time: Option<Res<Time>>,
) {
    let catalog = anim_data.as_deref().map(|d| &d.0);
    let now_ms = clock
        .map(|c| c.now_ms)
        .or_else(|| time.map(|t| AnimClock::from_time(&t).now_ms))
        .unwrap_or(0);
    for (
        entity,
        net,
        passenger,
        rider,
        ride,
        in_transit,
        flags2,
        record,
        transit,
        turned,
        queued,
    ) in &passengers
    {
        // A passenger is asked its seat's ride loop as it is seated (`0x748f91`): a loading model
        // queues it, ahead of the placing, which waits for the model's points.
        let seated = passenger.filter(|p| p.state == SEATED).and_then(|p| {
            let (guid, slot) = held_seat(p, record)?;
            let v = *index.0.get(&guid)?;
            let seat = tables.seat(vehicles.get(v).ok()?.id, usize::from(slot))?;
            Some((v, models.playing(v)?, slot, seat))
        });
        let mut queued = queued.copied();
        if let Some(q) = queued {
            // A body still loading hands its queue to a mount just spawned at the next tracking.
            let held = seated.is_some_and(|(v, model, slot, _)| {
                slot == q.seat && (model == q.model || (q.model == v && unbuilt.contains(v)))
            });
            if !held {
                unclaim_queued(&mut commands, q.model, entity, None);
                if let Ok((Some(mut rides), _)) = anim_models.get_mut(q.model) {
                    rides.clear(q.seat);
                }
                commands.entity(entity).remove::<RideQueued>();
                queued = None;
            }
        }
        if let Some((_, model, slot, seat)) = seated.filter(|_| queued.is_none() && ride.is_none())
        {
            let anim = seat_anim(seat.vehicle_anims[2]).filter(|_| seat.flags & 0x2_0000 != 0);
            if let Some(anim) = anim.filter(|_| unbuilt.contains(model)) {
                let key_bone = super::passenger::vehicle_anim_bone(seat.vehicle_anim_bones[2]);
                let ask = crate::units::creature_anim::QueuedSeat {
                    anim,
                    key_bone,
                    ride: Some(crate::units::creature_anim::QueuedRide {
                        rider: entity,
                        seat: slot,
                        claims: true,
                    }),
                    at_ms: now_ms,
                };
                queue_ride(&mut commands, model, ask, slot);
                commands.entity(entity).insert(RideQueued {
                    model,
                    seat: slot,
                    key_loop: key_bone.is_some(),
                });
                continue;
            }
        }
        let wanted = passenger.and_then(|p| {
            let (guid, slot) = held_seat(p, record)?;
            let v = *index.0.get(&guid)?;
            let seat = tables.seat(vehicles.get(v).ok()?.id, usize::from(slot))?;
            // Through a pre-delay the facing it sat at (`0x74ac04`).
            let facing = match transit {
                Some(t) if p.state != SEATED => t.seat_facing,
                // Seated, its display facing there (`+0xaa0` at `0x74aaf8`).
                _ => turned
                    .and_then(crate::net::DisplayFacing::deck)
                    .or(rider.map(|r| r.local_orientation))
                    .unwrap_or(0.0),
            };
            let place = models.place(seat, v, entity, facing, &poses)?;
            Some((p, v, slot, seat, place))
        });
        // A seat whose anchor went with the vehicle's model (a display swap tears the model's
        // children down, the anchor and the rig's joints on it with them): the passenger's own
        // visual is built again, and seats afresh once both models are up.
        if ride.is_some_and(|r| !seat_anchors.contains(r.anchor)) {
            debug!(
                "vehicle: passenger {entity} lost its seat anchor with its vehicle's model, \
                 rebuilding its visual"
            );
            commands
                .entity(entity)
                .remove::<(SeatRide, SeatPose, RanksUnder)>();
            crate::units::entities::rebuild_visual(&mut commands, entity);
            continue;
        }
        // Leave a seat the passenger left, or one whose vehicle went.
        if let Some(r) = ride {
            let kept = wanted
                .as_ref()
                .is_some_and(|&(_, v, slot, ..)| v == r.vehicle && slot == r.seat);
            if !kept {
                // A rig an exit's motion already carries stays on it.
                if !in_transit {
                    let ground = crate::units::entities::mount::ground_frame(
                        &mut commands,
                        entity,
                        net,
                        creatures.as_deref(),
                    );
                    if let Ok(mut rig) = poses.get_mut(entity) {
                        crate::units::entities::mount::reseat_rig(
                            &mut commands,
                            &mut rig,
                            ground,
                            false,
                        );
                    }
                }
                if let Ok(mut ec) = commands.get_entity(r.anchor) {
                    ec.despawn();
                }
                commands.entity(entity).remove::<RanksUnder>();
                // An exit's motion owns the anims from here: its transit gives the exit's, in
                // this frame's commands or an earlier one's, and drops them as it lands. Only a
                // seat left without one drops the ride's here.
                if in_transit || passenger.is_some_and(|p| matches!(p.state, 2 | 5)) {
                    commands.entity(entity).remove::<SeatRide>();
                } else {
                    commands.entity(entity).remove::<(SeatRide, SeatPose)>();
                }
                if r.state == SEATED {
                    r.end_loop(&mut commands, entity);
                }
                continue;
            }
        }
        let Some((p, vehicle, slot, seat, place)) = wanted else {
            continue;
        };
        // The anims are the record's row's, a change under way's own (`0x747b20`).
        let row = record.and_then(|r| r.seat(&tables)).unwrap_or(seat);
        let exit_anims = plays_exit_anims(row, flags2.map_or(0, |f| f.0));
        let pose = seat_pose(row, p.state, exit_anims);
        let attached = is_attached(&place, p.state, row);
        let SeatPlace { model, bone, local } = place;
        if let Some(r) = ride {
            let state_changed = r.state != p.state;
            let link_changed = r.attached != attached;
            if r.local != local {
                commands.entity(r.anchor).insert(local);
            }
            if r.local != local || state_changed || link_changed {
                commands.entity(entity).insert(SeatRide {
                    state: p.state,
                    local,
                    attached,
                    ..*r
                });
            }
            if link_changed {
                rank(&mut commands, entity, vehicle, attached);
            }
            if state_changed {
                // The ride's loop ends as the passenger leaves its seated state (`0x748a24`-`0x748aa6`).
                if r.state == SEATED {
                    r.end_loop(&mut commands, entity);
                }
                // Entering the exit's pre-delay (state 4) switches to the exit's anims (`0x747b20`).
                match pose {
                    Some(pose) => commands.entity(entity).insert(pose),
                    None => commands.entity(entity).remove::<SeatPose>(),
                };
            }
            continue;
        }
        // The rig is up on both sides before it seats; a model still loading waits a frame.
        if poses.get(entity).is_err() {
            continue;
        }
        let joint = bone.and_then(|bone| {
            let mut rig = poses.get_mut(model).ok()?;
            rig.anchor_for(&mut commands, model, bone)
        });
        // Under the attachment, or at the vehicle's own frame without one (`0x7490f0`'s tail).
        let parent = joint.unwrap_or(model);
        let anchor = commands
            .spawn((
                local,
                Visibility::default(),
                RigFrame(entity),
                SeatAnchor(entity),
            ))
            .id();
        commands.entity(parent).add_child(anchor);
        if let Ok(mut rig) = poses.get_mut(entity) {
            crate::units::entities::mount::reseat_rig(&mut commands, &mut rig, anchor, false);
        }
        debug!(
            "vehicle: passenger {entity} seated on its anchor, state {} anim {:?}",
            p.state, pose
        );
        // A seat flagged `0x20000` loops its ride anim (column 35) on the vehicle while seated
        // (`0x7489c0`, through `0x756f80`): on its key bone when `< 35` (excluding 26), else on
        // the whole model.
        // One the model queued while it loaded is not asked again.
        let mut key_loop = queued.is_some_and(|q| q.key_loop);
        if queued.is_some() {
            commands.entity(entity).remove::<RideQueued>();
        }
        if let Some(anim) = seat_anim(seat.vehicle_anims[2])
            .filter(|_| seat.flags & 0x2_0000 != 0 && p.state == SEATED && queued.is_none())
        {
            if let Ok((seat_loop, anims)) = anim_models.get_mut(model) {
                match super::passenger::vehicle_anim_bone(seat.vehicle_anim_bones[2]) {
                    Some(kb) => {
                        if let Some((anims, bone)) =
                            anims.and_then(|a| Some((a, a.pose.key_bone(kb)?)))
                        {
                            if let Some(clip) = crate::units::creature_anim::resolved_clip_index(
                                anims, anim, catalog,
                            ) {
                                let clip_data = anims.clips[clip].clone();
                                key_bones(&mut commands, vehicle, move |p, clock| {
                                    p.ride_vehicle_key_bone(
                                        entity,
                                        kb,
                                        bone,
                                        clip as u16,
                                        &clip_data,
                                        clock,
                                    );
                                });
                                key_loop = true;
                            }
                        }
                    }
                    None => {
                        if let Some(mut seat_loop) = seat_loop {
                            seat_loop.set(slot, anim);
                        } else {
                            commands
                                .entity(model)
                                .insert(VehicleSeatLoop(vec![(slot, anim)]));
                        }
                    }
                }
            }
        }
        commands.entity(entity).insert(SeatRide {
            vehicle,
            seat: slot,
            state: p.state,
            anchor,
            local,
            attached,
            key_loop,
        });
        rank(&mut commands, entity, vehicle, attached);
        match pose {
            Some(pose) => commands.entity(entity).insert(pose),
            None => commands.entity(entity).remove::<SeatPose>(),
        };
    }
}

/// A seat anchor whose passenger is gone goes with it, or the passenger's attachments would
/// stay drawn on the seat.
pub(super) fn sweep_seat_anchors(
    mut commands: Commands,
    anchors: Query<(Entity, &SeatAnchor)>,
    rides: Query<&SeatRide>,
) {
    for (anchor, &SeatAnchor(passenger)) in &anchors {
        if rides.get(passenger).is_ok_and(|r| r.anchor == anchor) {
            continue;
        }
        commands.entity(anchor).despawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat() -> VehicleSeatRec {
        VehicleSeatRec {
            flags: 0x2,
            attachment_offset: [1.0, 0.0, 2.0],
            passenger_anims: [-1, -1, 120, 121, -1, -1],
            ..Default::default()
        }
    }

    const CART: u64 = 0x40d;

    /// A cart, whose model has the first seat attachment alone, with two seats that name the rows
    /// of the seat attachment table given, and a unit seated in the first; both models are up.
    fn cart_and_rider(attachments: [i32; 2]) -> (World, Entity, Entity) {
        let mut w = World::new();
        let cart = w
            .spawn((
                Vehicle {
                    id: 1,
                    raw_facing: 0.0,
                },
                BoneAttach {
                    points: [(SEAT_ATTACHMENTS[0], (0, Vec3::Y))].into(),
                    markers: Default::default(),
                },
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(CART, cart);
        w.insert_resource(index);
        let mut catalog = benilla_formats::VehicleCatalog::default();
        catalog.vehicles.insert(
            1,
            benilla_formats::VehicleRec {
                id: 1,
                seat_ids: [7, 8, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
        );
        for (id, attachment_id) in [7, 8].into_iter().zip(attachments) {
            catalog.seats.insert(
                id,
                VehicleSeatRec {
                    id,
                    attachment_id,
                    ..seat()
                },
            );
        }
        w.insert_resource(VehicleTables {
            catalog: std::sync::Arc::new(catalog),
            ..Default::default()
        });
        let rider = w
            .spawn((
                NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: Some(55),
                    scale: 1.0,
                },
                Passenger {
                    vehicle: CART,
                    seat: 0,
                    state: SEATED,
                },
            ))
            .id();
        for e in [cart, rider] {
            let pose = benilla_world::testing::test_rig_pose(e, &[Vec3::ZERO]);
            w.entity_mut(e)
                .insert((pose, VisualAttached, Transform::default()));
        }
        (w, cart, rider)
    }

    /// Taking a seat ranks the passenger in its vehicle's transparent order, and leaving it takes
    /// it out. Without an attachment, named by the seat and there on the vehicle's model, the
    /// passenger rides along and keeps its own order (`0x749392`, `0x74acf8`).
    #[test]
    fn a_seat_ranks_the_passenger_under_the_vehicle() {
        use bevy::ecs::system::RunSystemOnce;
        for (attachment, attached) in [(0, true), (-1, false), (1, false), (22, false)] {
            let (mut w, cart, rider) = cart_and_rider([attachment, 0]);
            w.run_system_once(ride_seats).unwrap();
            assert!(w.get::<SeatRide>(rider).is_some(), "seated");
            assert_eq!(
                w.get::<RanksUnder>(rider).copied(),
                attached.then_some(RanksUnder(cart)),
                "attachment {attachment}"
            );
            w.entity_mut(rider).remove::<Passenger>();
            w.run_system_once(ride_seats).unwrap();
            assert!(w.get::<RanksUnder>(rider).is_none());
        }
    }

    /// The rank follows a change of seat: through a pre-delay it is that of the seat left while the
    /// row of the change names an attachment too (`0x74abef`), then the new seat's.
    #[test]
    fn a_change_of_seat_changes_the_rank() {
        use bevy::ecs::system::RunSystemOnce;
        for attachments in [[0, 0], [0, -1], [-1, 0]] {
            let (mut w, cart, rider) = cart_and_rider(attachments);
            let mut ranks = |seat: u8, state: u8| {
                w.entity_mut(rider).insert((
                    Passenger {
                        vehicle: CART,
                        seat,
                        state,
                    },
                    SeatRecord::for_test((CART, if state == SEATED { seat } else { 0 }), (1, seat)),
                ));
                w.run_system_once(ride_seats).unwrap();
                w.get::<RanksUnder>(rider) == Some(&RanksUnder(cart))
            };
            let [from, to] = attachments.map(|a| a == 0);
            assert_eq!(ranks(0, SEATED), from, "{attachments:?} in the first");
            assert_eq!(ranks(1, 1), from && to, "{attachments:?} about to change");
            assert!(!ranks(1, 2), "{attachments:?} on the way");
            // The frame that leaves the motion seats it.
            assert_eq!(ranks(1, SEATED), to, "{attachments:?} in the second");
        }
    }

    /// A vehicle's new model decides afresh: the passenger seats again once it is up, attached if
    /// that model has the attachment.
    #[test]
    fn a_vehicles_new_model_decides_the_rank_afresh() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut w, cart, rider) = cart_and_rider([1, 0]);
        w.run_system_once(ride_seats).unwrap();
        assert!(w.get::<RanksUnder>(rider).is_none());
        w.entity_mut(cart).remove::<VisualAttached>();
        w.run_system_once(ride_seats).unwrap();
        assert!(w.get::<SeatRide>(rider).is_none(), "off while it loads");
        w.get_mut::<BoneAttach>(cart)
            .unwrap()
            .points
            .insert(SEAT_ATTACHMENTS[1], (0, Vec3::Y));
        w.entity_mut(cart).insert(VisualAttached);
        w.run_system_once(ride_seats).unwrap();
        assert_eq!(w.get::<RanksUnder>(rider), Some(&RanksUnder(cart)));
    }

    /// A display swap on a carrying vehicle tears its model down with the seat's anchor and the
    /// passenger rig's joints on it: the passenger rebuilds its own visual and seats again later,
    /// rather than reseating a rig whose joints are gone (seen live on a Traveler's Tundra Mammoth
    /// with a passenger aboard).
    #[test]
    fn a_seat_anchor_gone_with_the_vehicle_s_model_rebuilds_the_passenger() {
        use bevy::ecs::system::RunSystemOnce;
        const MAMMOTH: u64 = 0x40d;
        let mut w = World::new();
        let mammoth = w
            .spawn((
                Vehicle {
                    id: 312,
                    raw_facing: 0.0,
                },
                GlobalTransform::default(),
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(MAMMOTH, mammoth);
        w.insert_resource(index);
        w.init_resource::<VehicleTables>();
        let anchor = w.spawn(SeatAnchor(Entity::PLACEHOLDER)).id();
        let rider = w
            .spawn((
                NetEntity {
                    kind: benilla_protocol::EntityKind::Player,
                    display_id: Some(55),
                    scale: 1.0,
                },
                Passenger {
                    vehicle: MAMMOTH,
                    seat: 1,
                    state: SEATED,
                },
                SeatRide {
                    vehicle: mammoth,
                    seat: 1,
                    state: SEATED,
                    anchor,
                    local: Transform::default(),
                    attached: false,
                    key_loop: false,
                },
                GlobalTransform::default(),
                crate::units::entities::VisualAttached,
            ))
            .id();
        // A seat merely left reseats the rig and keeps the visual; only a dead anchor rebuilds.
        w.despawn(anchor);
        w.run_system_once(ride_seats).unwrap();
        assert!(w.entity(rider).get::<SeatRide>().is_none());
        assert!(
            w.entity(rider)
                .get::<crate::units::entities::VisualAttached>()
                .is_none(),
            "the rider's visual is built again"
        );
    }

    /// A passenger whose exit begins ends its ride loop (`0x748a24`-`0x748aa6`), not another's, on a
    /// key bone too (`0x757872`-`0x75789c`).
    #[test]
    fn an_exits_pre_delay_ends_the_ride_loop() {
        use bevy::ecs::system::RunSystemOnce;
        const CART: u64 = 0x40d;
        let mut w = World::new();
        let cart = w
            .spawn((
                Vehicle {
                    id: 36,
                    raw_facing: 0.0,
                },
                Transform::default(),
                GlobalTransform::default(),
                crate::units::entities::VisualAttached,
                VehicleSeatLoop(vec![(0, 111), (1, 112)]),
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(CART, cart);
        w.insert_resource(index);
        let mut cat = benilla_formats::VehicleCatalog::default();
        let mut seat_ids = [0; 8];
        seat_ids[0] = 7;
        cat.vehicles.insert(
            36,
            benilla_formats::VehicleRec {
                id: 36,
                seat_ids,
                ..Default::default()
            },
        );
        cat.seats.insert(7, seat());
        w.insert_resource(VehicleTables {
            catalog: std::sync::Arc::new(cat),
            ..Default::default()
        });
        let anchor = w.spawn(SeatAnchor(Entity::PLACEHOLDER)).id();
        let rider = w
            .spawn((
                NetEntity {
                    kind: benilla_protocol::EntityKind::Player,
                    display_id: Some(55),
                    scale: 1.0,
                },
                Transform::default(),
                GlobalTransform::default(),
                crate::units::entities::VisualAttached,
                Guid(0x7),
                Passenger {
                    vehicle: CART,
                    seat: 0,
                    state: SEATED,
                },
                SeatRecord::seated(CART, 0),
                SeatRide {
                    vehicle: cart,
                    seat: 0,
                    state: SEATED,
                    anchor,
                    local: Transform::default(),
                    attached: false,
                    key_loop: false,
                },
            ))
            .id();
        for (state, left) in [(SEATED, vec![(0, 111), (1, 112)]), (4, vec![(1, 112)])] {
            w.entity_mut(rider).get_mut::<Passenger>().unwrap().state = state;
            w.run_system_once(ride_seats).unwrap();
            let rides = w.entity(cart).get::<VehicleSeatLoop>().unwrap();
            assert_eq!(rides.0, left, "state {state}");
        }
        let gone = w.spawn_empty().id();
        let mut player = AnimPlayer::default();
        let ride_clip = benilla_assets::AnimClip {
            anim_id: 0,
            seq_index: 0,
            looping: true,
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
        // A passenger no longer held keeps no claim (`0x7572f2`).
        player.ride_vehicle_key_bone(gone, 4, 1, 0, &ride_clip, &AnimClock::at(0));
        player.ride_vehicle_key_bone(rider, 4, 1, 0, &ride_clip, &AnimClock::at(0));
        w.entity_mut(cart).insert(player);
        let mut ride = w.entity_mut(rider).into_mut::<SeatRide>().unwrap();
        (ride.key_loop, ride.state) = (true, SEATED);
        for (state, loops) in [(SEATED, true), (4, false)] {
            w.entity_mut(rider).get_mut::<Passenger>().unwrap().state = state;
            w.run_system_once(ride_seats).unwrap();
            let player = w.entity(cart).get::<AnimPlayer>().unwrap();
            assert_eq!(player.bone(1).is_some(), loops, "key bone, state {state}");
            assert_eq!(w.entity(cart).get::<VehicleSeatLoop>().unwrap().0.len(), 1);
        }
    }

    /// A seat's ride loop starts and ends on the model playing its vehicle's seat anims: the
    /// mount's while there is one (`0x756f8b`, `0x7577ec`), on the whole model or a key bone.
    #[test]
    fn a_ride_loop_plays_and_ends_on_the_mounts_model() {
        use bevy::ecs::system::RunSystemOnce;
        for (mounted, key_bone) in [(true, -1), (true, 4), (false, -1), (false, 4)] {
            let told = format!("mounted {mounted}, bone {key_bone}");
            let (mut w, cart, rider) = cart_and_rider([0, 0]);
            let seats = &mut w.resource_mut::<VehicleTables>().into_inner().catalog;
            let row = std::sync::Arc::get_mut(seats)
                .unwrap()
                .seats
                .get_mut(&7)
                .unwrap();
            row.flags |= 0x2_0000;
            row.vehicle_anims = [-1, -1, 112];
            row.vehicle_anim_bones = [-1, -1, key_bone];
            w.entity_mut(rider).insert(Guid(0x7));
            let mount = mounted.then(|| {
                let pose = benilla_world::testing::test_rig_pose(cart, &[Vec3::ZERO]);
                let points = w.get::<BoneAttach>(cart).unwrap().points.clone();
                let mount = w
                    .spawn((
                        MountBody { host: cart },
                        pose,
                        VisualAttached,
                        Transform::default(),
                        BoneAttach {
                            points,
                            markers: Default::default(),
                        },
                    ))
                    .id();
                w.entity_mut(cart).insert(MountChild(mount));
                mount
            });
            let clip = benilla_assets::AnimClip {
                anim_id: 112,
                seq_index: 0,
                looping: true,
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
            let model = mount.unwrap_or(cart);
            w.entity_mut(model).insert(benilla_assets::ModelAnimations {
                clips: vec![clip],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: benilla_assets::PoseSource {
                    bone_parents: vec![-1, 0],
                    bone_key_ids: vec![-1, 4],
                    key_bones: vec![(4, 1)],
                    ..Default::default()
                }
                .into(),
            });
            let playing = |w: &World, e: Entity| {
                let whole = w.get::<VehicleSeatLoop>(e).is_some();
                let bone = w.get::<AnimPlayer>(e).is_some_and(|p| p.bone(1).is_some());
                (whole, bone)
            };
            w.run_system_once(ride_seats).unwrap();
            assert_eq!(playing(&w, model), (key_bone < 0, key_bone >= 0), "{told}");
            if mounted {
                assert_eq!(playing(&w, cart), (false, false), "{told}");
            }
            w.entity_mut(rider).remove::<Passenger>();
            w.run_system_once(ride_seats).unwrap();
            assert_eq!(playing(&w, model), (false, false), "{told}: ended");
        }
    }

    /// A seated unit's place is its local one through its vehicle's facing and position, and our own
    /// carries its seat's tail onto the wire until it leaves.
    #[test]
    fn a_seated_unit_follows_its_vehicle_and_owes_the_tail() {
        use crate::player::Player;
        use bevy::ecs::system::RunSystemOnce;
        const BIKE: u64 = 0x20;
        let mut w = World::new();
        let bike = w
            .spawn((
                Vehicle {
                    id: 7,
                    raw_facing: 0.0,
                },
                Transform::from_xyz(4.0, 0.0, 2.0)
                    .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)),
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(BIKE, bike);
        w.insert_resource(index);
        w.init_resource::<VehicleTables>();
        w.init_resource::<Player>();
        w.insert_resource(SelfGuid(Some(0x10)));
        let me = w
            .spawn((
                Passenger {
                    vehicle: BIKE,
                    seat: 1,
                    state: SEATED,
                },
                TransportRider {
                    transport_guid: BIKE,
                    local_pos: [1.0, 2.0, 3.0],
                    local_orientation: 0.5,
                    seat: 1,
                },
                Transform::default(),
                Guid(0x10),
                Embodied,
            ))
            .id();
        w.run_system_once(follow_vehicles).unwrap();
        // A quarter turn left puts the vehicle's front (WoW +X) on Bevy's -X and its left (WoW +Y)
        // on +Z.
        let want = Vec3::new(4.0 - 1.0, 3.0, 2.0 + 2.0);
        let at = w.entity(me).get::<Transform>().unwrap().translation;
        assert!(at.distance(want) < 1.0e-5, "{at}");
        let player = w.resource::<Player>();
        assert_eq!(player.pos, at);
        let tail = player.seat.expect("seated, the tail is owed").pose;
        assert_eq!((tail.guid, tail.seat), (BIKE, 1));
        assert_eq!(tail.orientation, 0.5);

        w.entity_mut(me).remove::<Passenger>();
        w.run_system_once(follow_vehicles).unwrap();
        assert!(w.resource::<Player>().seat.is_none(), "out of the seat");
    }

    /// Aboard, our facing is the vehicle's and our own on the seat (`0x717ec0`), so its turn turns us
    /// and the camera, held to our facing, with it; what we turn on the seat is our own there; a
    /// seat without `0x400` stops us turning (`0x74b900`).
    #[test]
    fn a_seated_unit_turns_with_its_vehicle_and_on_its_seat() {
        use bevy::ecs::system::RunSystemOnce;
        use std::sync::Arc;
        const BIKE: u64 = 0x20;
        let near = |a: f32, b: f32| (a - b).abs() < 1.0e-5;
        for (flags, fixed) in [(0x400, false), (0, true)] {
            let mut cat = benilla_formats::VehicleCatalog::default();
            cat.vehicles.insert(
                7,
                benilla_formats::VehicleRec {
                    id: 7,
                    seat_ids: [0, 9, 0, 0, 0, 0, 0, 0],
                    ..Default::default()
                },
            );
            cat.seats.insert(
                9,
                VehicleSeatRec {
                    id: 9,
                    flags,
                    ..Default::default()
                },
            );
            let mut w = World::new();
            w.insert_resource(VehicleTables {
                catalog: Arc::new(cat),
                ..Default::default()
            });
            let bike = w
                .spawn((
                    Vehicle {
                        id: 7,
                        raw_facing: 0.0,
                    },
                    Transform::from_rotation(Quat::from_rotation_y(1.0)),
                ))
                .id();
            let on_seat = (
                Passenger {
                    vehicle: BIKE,
                    seat: 1,
                    state: SEATED,
                },
                TransportRider {
                    transport_guid: BIKE,
                    local_pos: [0.0; 3],
                    local_orientation: 0.5,
                    seat: 1,
                },
            );
            let me = w
                .spawn((on_seat, Transform::default(), Guid(0x10), Embodied))
                .id();
            let beside = w.spawn((on_seat, Transform::default())).id();
            let cam = w.spawn(crate::player::FlyCam::test_default()).id();
            w.insert_resource(GuidIndex([(BIKE, bike)].into_iter().collect()));
            w.insert_resource(SelfGuid(Some(0x10)));
            w.init_resource::<Player>();
            w.resource_mut::<Player>().active = true;
            let yaw_of = |w: &World, e: Entity| {
                let t = w.get::<Transform>(e).unwrap();
                t.rotation.to_euler(EulerRot::YXZ).0
            };
            w.run_system_once(follow_vehicles).unwrap();
            assert!(near(w.resource::<Player>().facing(), 1.5));
            assert_eq!(w.resource::<Player>().seat_fixed(), fixed, "{flags:#x}");
            assert!(near(yaw_of(&w, me), 1.5) && near(yaw_of(&w, beside), 1.5));
            let from = w.get::<crate::player::FlyCam>(cam).unwrap().yaw();
            // The vehicle turns a quarter radian: we, the one beside us and the camera with it.
            w.get_mut::<Transform>(bike).unwrap().rotation = Quat::from_rotation_y(1.25);
            w.run_system_once(follow_vehicles).unwrap();
            assert!(near(w.resource::<Player>().facing(), 1.75));
            assert!(near(yaw_of(&w, beside), 1.75));
            let to = w.get::<crate::player::FlyCam>(cam).unwrap().yaw();
            assert!(near(to - from, 0.25), "{from} to {to}");
            let local = |w: &World| w.get::<TransportRider>(me).unwrap().local_orientation;
            assert_eq!(local(&w), 0.5, "no turn of ours");
            // Our own turn since stays on the seat.
            w.resource_mut::<Player>().face_for_test(2.0);
            w.run_system_once(follow_vehicles).unwrap();
            assert!(near(w.resource::<Player>().facing(), 2.0));
            assert!(near(local(&w), 0.75), "{}", local(&w));
        }
    }

    /// A rider's place goes through its vehicle's own ride, each turned by its facing on the one
    /// below (`0x717f7a`).
    #[test]
    fn a_place_goes_up_the_chain_of_rides() {
        use bevy::ecs::system::RunSystemOnce;
        const SHIP: u64 = 0xF150_0000_0000_0001;
        const GUN: u64 = 0xF150_0000_0000_0002;
        let quarter = std::f32::consts::FRAC_PI_2;
        let mut w = World::new();
        let vehicle = |id| Vehicle {
            id,
            raw_facing: 0.0,
        };
        let on = |guid, local_pos, local_orientation| {
            (
                Passenger {
                    vehicle: guid,
                    seat: 0,
                    state: SEATED,
                },
                TransportRider {
                    transport_guid: guid,
                    local_pos,
                    local_orientation,
                    seat: 0,
                },
                Transform::default(),
            )
        };
        let ship = w
            .spawn((
                vehicle(7),
                Transform::from_xyz(10.0, 5.0, 0.0).with_rotation(Quat::from_rotation_y(quarter)),
            ))
            .id();
        let gun = w
            .spawn((vehicle(8), on(SHIP, [2.0, 0.0, 1.0], quarter)))
            .id();
        let gunner = w.spawn(on(GUN, [3.0, 0.0, 0.5], 0.0)).id();
        let mut index = GuidIndex::default();
        index.0.insert(SHIP, ship);
        index.0.insert(GUN, gun);
        w.insert_resource(index);
        w.init_resource::<VehicleTables>();
        w.run_system_once(follow_vehicles).unwrap();
        let at = |e: Entity| w.entity(e).get::<Transform>().unwrap().translation;
        // The ship's front is -X; the gun, turned half round in all, fronts +Z.
        assert!(
            at(gun).distance(Vec3::new(8.0, 6.0, 0.0)) < 1.0e-5,
            "{}",
            at(gun)
        );
        assert!(
            at(gunner).distance(Vec3::new(8.0, 6.5, 3.0)) < 1.0e-5,
            "{}",
            at(gunner)
        );
    }

    /// The ride's start then loop, and the torso's under `0x4`; no ride flag, no base; 506 and
    /// -1 are none.
    #[test]
    fn the_ride_pose_is_the_seat_s_start_and_loop() {
        let pose = seat_pose(&seat(), SEATED, false).unwrap();
        assert_eq!(pose.lower, [Some(120), Some(121)]);
        assert_eq!(pose.upper, [None, None]);
        let mut s = seat();
        s.passenger_anims[2] = NO_ANIM;
        assert_eq!(
            seat_pose(&s, SEATED, false).unwrap().lower,
            [None, Some(121)]
        );
        s.flags |= 0x4;
        s.passenger_anims[4] = -1;
        s.passenger_anims[5] = 140;
        assert_eq!(
            seat_pose(&s, SEATED, false).unwrap().upper,
            [None, Some(140)]
        );
        let still = VehicleSeatRec { flags: 0, ..seat() };
        assert_eq!(seat_pose(&still, SEATED, false), None);
    }

    /// The enter's pair under `0x1`; the exit's pair under its flag, its end always.
    #[test]
    fn the_enter_and_exit_poses_follow_their_flags() {
        let s = VehicleSeatRec {
            flags: 0x1 | 0x8000,
            passenger_anims: [37, 38, -1, -1, -1, -1],
            exit_anims: [37, 38, 39],
            ..Default::default()
        };
        assert_eq!(seat_pose(&s, 1, false).unwrap().lower, [Some(37), Some(38)]);
        assert_eq!(seat_pose(&s, 2, false), seat_pose(&s, 1, false));
        assert!(plays_exit_anims(&s, 0));
        assert!(!plays_exit_anims(&s, 0x40), "0x40 asks for seat flag 0x8");
        let exit = seat_pose(&s, 5, true).unwrap();
        assert_eq!((exit.lower, exit.end), ([Some(37), Some(38)], Some(39)));
        assert_eq!(seat_pose(&s, 5, false).unwrap().lower, [None, None]);
        let no_enter = VehicleSeatRec { flags: 0, ..s };
        assert_eq!(seat_pose(&no_enter, 1, false), None);
        let forced_without_end = VehicleSeatRec {
            flags: 0x20_0000,
            exit_anims: [-1, -1, -1],
            ..Default::default()
        };
        let bare = SeatPose {
            exits: true,
            ..Default::default()
        };
        assert_eq!(seat_pose(&forced_without_end, 5, false), Some(bare));
    }

    /// The passenger's own point lands on the seat's offset, whatever the turn.
    #[test]
    fn the_pivot_lands_on_the_seat_offset() {
        let pivot = Vec3::new(0.0, 1.5, 0.2);
        for facing in [0.0, 1.0, -2.5] {
            let t = seat_transform(&seat(), facing, 2.0, Some(pivot));
            let landed = t.transform_point(pivot);
            assert!(
                (landed - wow_to_bevy([1.0, 0.0, 2.0])).length() < 1.0e-5,
                "{facing}: {landed}"
            );
        }
        // No point of its own: the model origin sits on the offset.
        let t = seat_transform(&seat(), 0.5, 1.0, None);
        assert_eq!(t.translation, wow_to_bevy([1.0, 0.0, 2.0]));
    }

    /// The seat's yaw turns the passenger against its facing.
    #[test]
    fn the_seat_yaw_turns_the_passenger() {
        let s = VehicleSeatRec {
            passenger_yaw: 0.5,
            ..seat()
        };
        let t = seat_transform(&s, 0.5, 1.0, None);
        assert!(t.rotation.angle_between(Quat::IDENTITY) < 1.0e-6);
    }

    /// Exiting one seat on a multi-seat vehicle leaves another seated passenger's ride loop intact.
    #[test]
    fn vehicle_seat_loop_tracks_each_seat_independently() {
        let mut loops = VehicleSeatLoop::default();
        loops.set(1, 111);
        assert_eq!(loops.active_anim(), Some(111));
        assert!(!loops.clear(0), "seat 0 had no loop; seat 1 remains");
        assert_eq!(loops.active_anim(), Some(111));
        assert!(loops.clear(1), "last loop cleared");
        assert_eq!(loops.active_anim(), None);
    }
}
