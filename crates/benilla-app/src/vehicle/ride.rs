//! A seated passenger drawn on its seat (`0x74a7f0` in state 3): its model hangs from the vehicle
//! model's seat attachment (the attachment table by the seat's attachment id, `0xa2d3f0`), the
//! model being a mounted unit's mount before its body (`0x6e6f80`), placed by
//! `0x7490f0`: turned by its facing less the seat's yaw, rolled and pitched by the seat, scaled
//! to its own size, its own `passengerAttachmentID` point (`0x748400`) on the seat's offset. A
//! vehicle model without that attachment carries the passenger at the vehicle's own frame. The
//! rig moves as a mount's rider does ([`crate::entities::mount`]), so nothing riding the
//! passenger is rebuilt; it holds the seat's ride anim (`0x747b20`).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::transform::helper::TransformHelper;

use benilla_assets::coords::wow_to_bevy;
use benilla_formats::VehicleSeatRec;
use benilla_protocol::messages::TransportPose;
use benilla_world::model_fade::DespawnFade;
use benilla_world::rig_anim::{KeyBoneAnims, RigFrame, RigPose};

use crate::entities::mount::{MountBody, MountChild};
use crate::entities::{BoneAttach, VisualAttached};
use crate::net::{Embodied, Guid, GuidIndex, NetEntity, ObjectStore, SelfGuid};
use crate::player::{Player, SeatHold};
use crate::transport::TransportRider;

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
}

/// On a passenger seated in a `0x20000` seat: the ride loop it asked of its vehicle, drawn on its seat
/// yet or not (`[record+0x70]`, `0x748fc2`).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(super) struct SeatLoop {
    vehicle: Entity,
    seat: u8,
    anim: u16,
    /// The key bone it plays on, `None` for the whole model.
    key_bone: Option<u8>,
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

/// On a vehicle: the whole-model ride loops seated passengers' `0x20000` seats play on it
/// (`0x7489c0`, through `0x756f80`), keyed by seat index so exiting one seat never clears
/// another seat's loop. Per-bone loops (`bone < 35`) live in [`benilla_world::rig_anim::KeyBoneAnims`].
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct VehicleSeatLoop(pub(crate) Vec<(u8, u16)>);

/// On an entry's seat: its passenger is no longer held, so the anim's next end drops it (`0x7572f2`).
const GONE: u8 = 0x80;

impl VehicleSeatLoop {
    /// `seat`'s passenger is no longer held: its loop stands to the end of the anim (`0x7572e5`).
    pub(crate) fn rider_gone(&mut self, seat: u8) {
        for entry in self.0.iter_mut().filter(|e| e.0 == seat) {
            entry.0 |= GONE;
        }
    }

    /// Whether this list, the one last seen, has `entry`, its passenger held then or not.
    pub(crate) fn has_seen(&self, entry: &(u8, u16)) -> bool {
        let held = (entry.0 & !GONE, entry.1);
        self.0.contains(entry) || entry.0 & GONE != 0 && self.0.contains(&held)
    }

    /// The loops left at an end of the base's anim, those of `seen` whose passengers are gone dropped
    /// (`0x757317`); `None` where it drops none.
    pub(crate) fn past_end(&self, seen: &Self) -> Option<Self> {
        let drops = |e: &(u8, u16)| e.0 & GONE != 0 && seen.has_seen(e);
        self.0
            .iter()
            .any(drops)
            .then(|| Self(self.0.iter().copied().filter(|e| !drops(e)).collect()))
    }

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

/// An anim asked of a vehicle's key bone (`0x756f80`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BoneAnim {
    pub(super) key_bone: u8,
    pub(super) anim: u16,
    /// A ride loop, not an enter's or exit's one play.
    pub(super) loops: bool,
    /// The passenger that claims that loop (`0x748fb5`), `None` once it has left it to another.
    pub(super) rider: Option<Entity>,
}

/// On a vehicle whose model still loads: the key-bone anims asked of it, which the model queues at the
/// tail (`0x832ae4`, `0x832b45`) and plays from the head as it loads (`0x834330`).
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(super) struct LoadBones(pub(super) Vec<BoneAnim>);

/// Asks `vehicle` for `ask` (`0x756f80`): behind what its model still queues, else at once.
pub(super) fn ask_bone(world: &mut World, vehicle: Entity, ask: BoneAnim) {
    let Ok(mut e) = world.get_entity_mut(vehicle) else {
        return;
    };
    if e.contains::<LoadBones>() || !e.contains::<benilla_assets::ModelAnimations>() {
        let mut queued = e.entry::<LoadBones>().or_default();
        queued.get_mut().0.push(ask);
    } else {
        play_bone(world, vehicle, ask);
    }
}

/// Plays `ask` on `vehicle`'s loaded model; one without the bone plays nothing (`0x832baa`).
fn play_bone(world: &mut World, vehicle: Entity, ask: BoneAnim) {
    let catalog = world.get_resource::<crate::creature_anim::AnimData>();
    let clip = world
        .get::<benilla_assets::ModelAnimations>(vehicle)
        .filter(|anims| anims.pose.key_bone(ask.key_bone).is_some())
        .and_then(|anims| {
            let catalog = catalog.map(|d| &d.0);
            let clip = crate::creature_anim::resolved_clip_index(anims, ask.anim, catalog)?;
            Some((clip, anims.clips[clip].duration))
        });
    let Some((clip, duration)) = clip else {
        return;
    };
    let held = ask.rider.is_some_and(|r| world.get::<Guid>(r).is_some());
    let mut e = world.entity_mut(vehicle);
    let mut bones = e.entry::<KeyBoneAnims>().or_default();
    match ask.rider {
        Some(rider) => {
            let mut bones = bones.get_mut();
            bones.ride(rider, ask.key_bone, clip, duration);
            if !held {
                bones.rider_gone(rider);
            }
        }
        None => bones
            .get_mut()
            .play(ask.key_bone, clip, duration, ask.loops),
    }
}

/// `vehicle`'s model has loaded: it plays what it queued, in the order asked (`0x834330`).
fn play_queued(world: &mut World, vehicle: Entity) {
    let queued = world
        .get_entity_mut(vehicle)
        .ok()
        .and_then(|mut e| e.take::<LoadBones>());
    for ask in queued.into_iter().flat_map(|q| q.0) {
        play_bone(world, vehicle, ask);
    }
}

/// Ends `seat`'s whole-model ride loop on `vehicle` (`0x7577e0`).
fn end_ride_loop(world: &mut World, vehicle: Entity, seat: u8) {
    let Ok(mut e) = world.get_entity_mut(vehicle) else {
        return;
    };
    if e.get_mut::<VehicleSeatLoop>()
        .is_some_and(|mut l| l.clear(seat))
    {
        e.remove::<VehicleSeatLoop>();
    }
}

/// Whether `vehicle` has a model to play a seat's anim on (`0x756f93`), one still loading being one that
/// queues it (`0x832ae4`).
pub(super) fn plays_anims(world: &World, vehicle: Entity) -> bool {
    world
        .get::<NetEntity>(vehicle)
        .is_some_and(|n| n.display_id.is_some())
        || world
            .get::<benilla_assets::ModelAnimations>(vehicle)
            .is_some()
}

/// `passenger` sits down in seat `slot` of `vehicle`: a seat flagged `0x20000` loops its ride anim on the
/// vehicle at once, its model loaded or not (`0x748f48`-`0x748fc5`), on the seat's key bone or the whole
/// model.
pub(super) fn begin_loop(
    world: &mut World,
    passenger: Entity,
    vehicle: Entity,
    slot: u8,
    seat: &VehicleSeatRec,
) {
    let anim = seat_anim(seat.vehicle_anims[2]).filter(|&a| a <= 0x1f9);
    let Some(anim) = anim.filter(|_| seat.flags & 0x2_0000 != 0 && plays_anims(world, vehicle))
    else {
        return;
    };
    let key_bone = super::passenger::vehicle_anim_bone(seat.vehicle_anim_bones[2]);
    match key_bone {
        Some(key_bone) => {
            let ask = BoneAnim {
                key_bone,
                anim,
                loops: true,
                rider: Some(passenger),
            };
            ask_bone(world, vehicle, ask);
        }
        None => {
            let mut e = world.entity_mut(vehicle);
            let mut loops = e.entry::<VehicleSeatLoop>().or_default();
            loops.get_mut().set(slot, anim);
        }
    }
    world.entity_mut(passenger).insert(SeatLoop {
        vehicle,
        seat: slot,
        anim,
        key_bone,
    });
}

/// `passenger` leaves its seat: its own ride loop on the vehicle ends, no other's (`0x748a24`-`0x748aa6`).
pub(super) fn end_loop(world: &mut World, passenger: Entity) {
    let Some(held) = world.entity_mut(passenger).take::<SeatLoop>() else {
        return;
    };
    // An enter's or exit's anim there plays on while its passenger waits on it (`0x757870`).
    let heard = super::passenger::hears(world, held.vehicle, held.key_bone, passenger);
    let Some(key_bone) = held.key_bone else {
        end_ride_loop(world, held.vehicle, held.seat);
        let Ok(mut e) = world.get_entity_mut(held.vehicle) else {
            return;
        };
        if !heard && !e.contains::<VehicleSeatLoop>() {
            if let Some(mut driver) = e.get_mut::<crate::creature_anim::AnimDriver>() {
                driver.let_seat_anim_go();
            }
        }
        return;
    };
    let Ok(mut e) = world.get_entity_mut(held.vehicle) else {
        return;
    };
    if let Some(mut queued) = e.get_mut::<LoadBones>() {
        let own = |a: &BoneAnim| a.rider == Some(passenger);
        let another = |a: &BoneAnim| a.key_bone == key_bone && a.rider.is_some() && !own(a);
        // Another's claim on the bone keeps the loop (`0x757870`).
        if queued.0.iter().any(another) {
            for ask in queued.0.iter_mut().filter(|a| own(a)) {
                ask.rider = None;
            }
        } else {
            queued.0.retain(|a| !own(a));
        }
    }
    if let Some(mut bones) = e.get_mut::<KeyBoneAnims>() {
        bones.end_ride(passenger, key_bone, heard);
    }
}

/// `passenger` is no longer held (`0x7572e5`): its ride loop on its vehicle stands to the end of the anim on
/// the bone (`0x7572f2`), one a loading model queues to its first (`0x832ae4`).
/// 12340 bug, not kept: its claim is by GUID and outlives it (`0x749a30`), so one held again by that end,
/// in the seat or out of it, keeps the loop.
pub(crate) fn passenger_disabled(world: &mut World, passenger: Entity) {
    let Some(held) = world.entity_mut(passenger).take::<SeatLoop>() else {
        return;
    };
    let Ok(mut e) = world.get_entity_mut(held.vehicle) else {
        return;
    };
    if held.key_bone.is_none() {
        if let Some(mut loops) = e.get_mut::<VehicleSeatLoop>() {
            loops.rider_gone(held.seat);
        }
    } else if let Some(mut bones) = e.get_mut::<KeyBoneAnims>() {
        bones.rider_gone(passenger);
    }
}

/// The model `vehicle`'s seats' anims play on, its mount's before its body's, gives way to another, `mount`
/// for a change of the mount's (`0x71792e`): what plays there, what a loading one queued and every claim and
/// wait on it go with it (`0x7578d0`), and what is asked from here is the new model's. The body's under a
/// mount changes none of it (`0x7179e2`).
pub(crate) fn model_swapped(world: &mut World, vehicle: Entity, mount: bool) {
    if !mount && world.get::<MountChild>(vehicle).is_some() {
        return;
    }
    let Ok(e) = world.get_entity(vehicle) else {
        return;
    };
    let loaded = e.contains::<benilla_assets::ModelAnimations>();
    let rides = e.contains::<Vehicle>();
    // Each bone that plays is let go (`0x757900`-`0x757926`), its waits over ahead of the claims.
    super::passenger::vehicle_model_left(world, vehicle, loaded);
    let Ok(mut e) = world.get_entity_mut(vehicle) else {
        return;
    };
    e.remove::<(
        VehicleSeatLoop,
        KeyBoneAnims,
        LoadBones,
        crate::creature_anim::LoadSeat,
    )>();
    if rides {
        e.insert(LoadBones::default());
    }
}

/// `passenger`'s own exit anim, asked of `vehicle` on `key_bone`, takes over its ride loop on that bone,
/// which its leaving then ends no more (`0x7479e0`).
pub(super) fn forget_loop(
    world: &mut World,
    passenger: Entity,
    vehicle: Entity,
    slot: u8,
    key_bone: Option<u8>,
) {
    let same = |l: &SeatLoop| l.vehicle == vehicle && l.key_bone == key_bone;
    if world.get::<SeatLoop>(passenger).is_some_and(same) {
        world.entity_mut(passenger).remove::<SeatLoop>();
    }
    let Some(key_bone) = key_bone else {
        end_ride_loop(world, vehicle, slot);
        return;
    };
    let Ok(mut e) = world.get_entity_mut(vehicle) else {
        return;
    };
    if let Some(mut queued) = e.get_mut::<LoadBones>() {
        queued
            .0
            .retain(|a| a.rider != Some(passenger) || a.key_bone != key_bone);
    }
    if let Some(mut bones) = e.get_mut::<KeyBoneAnims>() {
        bones.forget_ride(passenger, key_bone);
    }
}

/// A seat anim column: `-1` and 506, the getters' "no anim", are none.
fn seat_anim(id: i32) -> Option<u16> {
    u16::try_from(id).ok().filter(|&a| i32::from(a) != NO_ANIM)
}

/// The passenger's anims in seat state `state` (`0x747b20`, `0x747bd0`): the enter's (states 1
/// and 2) where the seat animates the enter (`flags & 0x1`); the ride's (3) where it animates the
/// ride (`0x2`), with the upper pair under `0x4`; the exit's (4 and 5) where the seat's exit flag
/// holds (`exit_anims`, `0x74bb60`), always with its end, and told even with none of them. `None` when the state has none.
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

/// Where a passenger stands on a seat (`0x7490f0`): the model the seat hangs from, its bone there
/// with the seat's attachment, and the passenger's transform under that bone, else under the
/// model's own frame.
pub(super) struct SeatPlace {
    model: Entity,
    bone: Option<u16>,
    local: Transform,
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
        let (model, built, points) = match mount {
            Some(&MountChild(m)) => {
                let (built, points) = self.mounts.get(m).ok()?;
                (m, built, points)
            }
            None => {
                let mounts = store.is_some_and(|s| s.0.unit_mount_display_id() != 0);
                (vehicle, built && !mounts, points)
            }
        };
        built.then_some((model, points))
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

/// The vehicles whose model is up with anims it queued as it loaded.
type LoadedVehicles<'w, 's> = Query<
    'w,
    's,
    Entity,
    (
        With<Vehicle>,
        With<LoadBones>,
        With<benilla_assets::ModelAnimations>,
    ),
>;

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
        ),
        Or<(With<Passenger>, With<SeatRide>)>,
    >,
    vehicles: Query<&Vehicle, Without<DespawnFade>>,
    loaded: LoadedVehicles,
    models: SeatModels,
    mut poses: Query<&mut RigPose>,
    seat_anchors: Query<(), With<SeatAnchor>>,
    index: Res<GuidIndex>,
    tables: Res<VehicleTables>,
    creatures: Option<Res<crate::entities::Creatures>>,
) {
    for vehicle in &loaded {
        commands.queue(move |world: &mut World| play_queued(world, vehicle));
    }
    for (entity, net, passenger, rider, ride, in_transit, flags2, record, transit, turned) in
        &passengers
    {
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
            commands.entity(entity).remove::<(SeatRide, SeatPose)>();
            crate::entities::rebuild_same_model(&mut commands, entity);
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
                    let ground = crate::entities::mount::ground_frame(
                        &mut commands,
                        entity,
                        net,
                        creatures.as_deref(),
                    );
                    if let Ok(mut rig) = poses.get_mut(entity) {
                        crate::entities::mount::reseat_rig(&mut commands, &mut rig, ground, false);
                    }
                }
                if let Ok(mut ec) = commands.get_entity(r.anchor) {
                    ec.despawn();
                }
                // An exit's motion owns the anims from here: its transit gives the exit's, in
                // this frame's commands or an earlier one's, and drops them as it lands. Only a
                // seat left without one drops the ride's here.
                if in_transit || passenger.is_some_and(|p| matches!(p.state, 2 | 5)) {
                    commands.entity(entity).remove::<SeatRide>();
                } else {
                    commands.entity(entity).remove::<(SeatRide, SeatPose)>();
                }
                continue;
            }
        }
        let Some((p, vehicle, slot, seat, place)) = wanted else {
            continue;
        };
        let SeatPlace { model, bone, local } = place;
        // The anims are the record's row's, a change under way's own (`0x747b20`).
        let row = record.and_then(|r| r.seat(&tables)).unwrap_or(seat);
        let exit_anims = plays_exit_anims(row, flags2.map_or(0, |f| f.0));
        let pose = seat_pose(row, p.state, exit_anims);
        if let Some(r) = ride {
            let state_changed = r.state != p.state;
            if r.local != local {
                commands.entity(r.anchor).insert(local);
            }
            if r.local != local || state_changed {
                commands.entity(entity).insert(SeatRide {
                    state: p.state,
                    local,
                    ..*r
                });
            }
            if state_changed {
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
            crate::entities::mount::reseat_rig(&mut commands, &mut rig, anchor, false);
        }
        debug!(
            "vehicle: passenger {entity} seated on its anchor, state {} anim {:?}",
            p.state, pose
        );
        commands.entity(entity).insert(SeatRide {
            vehicle,
            seat: slot,
            state: p.state,
            anchor,
            local,
        });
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
pub(super) mod tests {
    use super::*;

    /// A loaded vehicle model of the clips `ids`, with these key bones.
    pub(in crate::vehicle) fn cart_model(
        ids: &[u16],
        bones: Vec<(u8, u16)>,
    ) -> impl Bundle + use<> {
        let anims = benilla_assets::ModelAnimations {
            graph: Handle::default(),
            clips: ids
                .iter()
                .map(|&anim_id| benilla_assets::AnimClip {
                    anim_id,
                    seq_index: 0,
                    node: bevy::animation::graph::AnimationNodeIndex::new(1),
                    looping: false,
                    duration: 1.0,
                    move_speed: 0.0,
                    blend_time: 0.0,
                    bounds_center: Vec3::ZERO,
                    bounds_radius: 0.0,
                    bounds_min: Vec3::ZERO,
                    bounds_max: Vec3::ZERO,
                    events: Vec::new().into(),
                    arm_nodes: None,
                    upper_node: None,
                    frequency: 0,
                    replay: (0, 0),
                    poses_bones: true,
                })
                .collect(),
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: std::sync::Arc::new(benilla_assets::PoseSource {
                key_bones: bones,
                ..Default::default()
            }),
        };
        (
            anims,
            crate::creature_anim::AnimDriver::default(),
            AnimationPlayer::default(),
            bevy::animation::transition::AnimationTransitions::new(),
        )
    }

    fn seat() -> VehicleSeatRec {
        VehicleSeatRec {
            flags: 0x2,
            attachment_offset: [1.0, 0.0, 2.0],
            passenger_anims: [-1, -1, 120, 121, -1, -1],
            ..Default::default()
        }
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
                },
                GlobalTransform::default(),
                crate::entities::VisualAttached,
                KeyBoneAnims::default(),
            ))
            .id();
        // A seat merely left reseats the rig and keeps the visual; only a dead anchor rebuilds.
        w.despawn(anchor);
        w.run_system_once(ride_seats).unwrap();
        assert!(w.entity(rider).get::<SeatRide>().is_none());
        assert!(
            w.entity(rider)
                .get::<crate::entities::VisualAttached>()
                .is_none(),
            "the rider's visual is built again"
        );
        assert!(
            w.entity(rider).contains::<KeyBoneAnims>(),
            "of the same model, whose key bones play on"
        );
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
