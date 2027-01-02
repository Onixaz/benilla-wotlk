//! The camera of our player's seat. While our passenger is entering or seated (states 1 to 3,
//! `0x74c0e0`):
//! - a seat that turns on the vehicle zoom (`flags & 0x1000000`) glides the camera out to
//!   `cameraSavedVehicleDistance` (50 yd when unset) under a 50 yd max (`0x600590`, `0x6000e0`);
//!   leaving it saves that distance and glides back to `cameraSavedDistance`. It takes precedence
//!   over the seat's own zoom below.
//! - a seat that drives the zoom (`flagsB & 0x400`) sets its range, its own minimum
//!   (`0x4000`) and maximum (`0x8000`) or the defaults, and its preferred distance (`0x800`),
//!   raised to unless `0x1000` and lowered to unless `0x2000`, which widens a default bound it
//!   passes; leaving restores the distance before.
//! - the camera orbits the seat's camera offset (`0x759200`) around our body, or around the
//!   vehicle for a seat that follows it (`flagsB & 0x200`) or that we control (`flags & 0x800`):
//!   `(off.y, -off.x, off.z)` turned by the focus's facing. The orbit centre slides there from
//!   where it stood by the transition's progress and back on the exit, chased under the seat's
//!   chase rates and springs, and builds on the camera of a vehicle that is itself seated
//!   ([`chase`], `0x759d80`). What stands between it and the head of the vehicle the rides end at
//!   pulls it in ([`centre`], `0x759580`).
//!
//! - the vehicle's camera pitch and yaw offsets ease in on the enter and out on the exit
//!   (`0x74c0e0`, `0x6007b0`, `0x6006a0`), over the seat's own camera timing (`flagsB & 0x40`
//!   entering, `0x80` exiting: its delay, then its duration), else over the passenger's motion
//!   (`0x75af00`), else at once (`0x75aac0`).
//!
//! - seated in a vehicle whose record fades it (`flags & 0x80000`), the camera fades it, and us,
//!   by its distance to the vehicle's model over the record's scalars of the model's radius
//!   (columns 15-16, `0x606f90`).
//!
//! Not built: the tracking style.

use bevy::prelude::*;

use benilla_assets::coords::wow_to_bevy;
use benilla_formats::VehicleSeatRec;

use crate::player::camera::{max_camera_height, FlyCam};
use crate::player::camera_zoom::{
    set_vehicle_zoom, VehicleSeatZoom, VehicleZoom, ZoomLimit, CAM_DIST_MIN,
};
use crate::player::{CameraControl, VehicleChase};
use crate::player::{RemoteView, VehicleFocus};
use benilla_session::net::{GuidIndex, NetEntity, SelfPlayer};

use super::{Passenger, Vehicle, VehicleTables};

mod centre;
mod chase;
pub(crate) use centre::{ClearCentre, VehicleHead};
use chase::{Frame, Step, VehicleCam};

/// A seat's zoom range, `(min, max)`, each bound `None` for the default.
type ZoomRange = (Option<f32>, Option<f32>);

/// The seat's zoom range and its zoom ask (`0x74c0e0`); `None` for a seat that leaves the zoom
/// alone.
pub(super) fn seat_zoom(
    seat: &VehicleSeatRec,
    default_max: f32,
) -> Option<(ZoomRange, VehicleZoom)> {
    let b = seat.flags_b;
    if b & 0x400 == 0 {
        return None;
    }
    let mut min = (b & 0x4000 != 0).then_some(seat.camera_seat_zoom_min);
    let mut max = (b & 0x8000 != 0).then_some(seat.camera_seat_zoom_max);
    let preferred = (b & 0x800 != 0).then_some(seat.camera_entering_zoom);
    // A preferred distance outside a default bound moves that bound to it.
    if let Some(p) = preferred {
        if min.is_none() && CAM_DIST_MIN > p {
            min = Some(p);
        }
        if max.is_none() && default_max < p {
            max = Some(p);
        }
    }
    Some((
        (min, max),
        VehicleZoom::Enter {
            preferred,
            raise: b & 0x1000 == 0,
            lower: b & 0x2000 == 0,
        },
    ))
}

/// The seat's camera offset in the focus's frame, `(off.y, -off.x, off.z)` (`0x759200`).
fn camera_offset(seat: &VehicleSeatRec) -> Option<Vec3> {
    let o = seat.camera_offset;
    (o != [0.0; 3]).then(|| wow_to_bevy([o[1], -o[0], o[2]]))
}

/// What the zoom feed holds between frames: the seat it last answered and the ask count, the
/// offsets' eases, the seat change waiting for its window, the seat's camera timing for the exit,
/// and the chase facing's course.
#[derive(Default)]
pub(super) struct CameraMemory {
    seat: Option<(u32, u8)>,
    count: u32,
    pitch: Ease,
    yaw: Ease,
    /// The seat change not yet applied, and when it is due.
    pending: Option<SeatCamera>,
    /// The seat left's own exit timing (`flagsB & 0x80`): delay and duration.
    exit_timing: Option<(f32, f32)>,
    /// The chase facing's course: our passenger's state last frame, the facing a transition starts
    /// from and when it began, the facing the camera was relative to last frame, and since when the
    /// mover has been a vehicle we have not yet boarded.
    chase_state: u8,
    chase_start: f32,
    chase_began: f64,
    chase_last: Option<f32>,
    boarding_since: Option<f64>,
    /// Our vehicle camera and the cameras of the seated vehicles it chains, ours first, and when
    /// they last stepped. One the chain no longer reaches goes (`0x74c4e0`, `0x74cd60`).
    cams: Vec<Link>,
    cams_s: f64,
    /// Where the camera orbited last frame, where a new camera of ours starts (`0x75b1a0` reads
    /// the model, which still stands there).
    centre_last: Option<Vec3>,
}

/// One camera of the chain: the unit it belongs to, the seat change it last began on, and when.
#[derive(Clone, Copy, Debug)]
struct Link {
    unit: Entity,
    course: Course,
    began: f64,
    cam: VehicleCam,
}

/// A seat change a camera begins on (`0x75aac0`): the vehicle, the seat and whether it is an exit.
type Course = (u64, u8, bool);

/// How deep the chain of vehicle cameras runs, where 12340 refuses one that would close a loop
/// (`0x759ae0`).
const CHAIN_DEPTH: usize = 4;

/// What the camera chain reads of a unit.
type ChainUnit = (
    &'static Transform,
    Option<&'static Passenger>,
    Option<&'static super::passenger::Transit>,
    Option<&'static crate::game_world::transport::TransportRider>,
    Option<&'static NetEntity>,
    Has<benilla_session::net::Embodied>,
);

/// One camera's step and what it reports: its centre, facing and target.
struct Stepped {
    pos: Vec3,
    facing: f32,
    target: Entity,
}

/// The frame of the transport `guid` names: a unit's position alone, else its whole pose, or a
/// chained camera's position when it is that camera's unit (`0x759b50`).
fn frame_of(
    guid: u64,
    next: Option<(Entity, &Stepped)>,
    index: &GuidIndex,
    chain: &Query<ChainUnit>,
) -> Option<Frame> {
    let e = *index.0.get(&guid)?;
    if let Some((_, stepped)) = next.filter(|(n, _)| *n == e) {
        return Some(Frame {
            at: stepped.pos,
            rot: Quat::IDENTITY,
        });
    }
    let (tf, .., net, _) = chain.get(e).ok()?;
    let unit = net.is_none_or(|n| {
        matches!(
            n.kind,
            benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player
        )
    });
    Some(Frame {
        at: tf.translation,
        rot: if unit { Quat::IDENTITY } else { tf.rotation },
    })
}

/// Step the camera of `unit`, seated or moving on `vehicle`'s `seat` in `state`, on the camera of
/// the next link when the vehicle is itself seated (`0x75af40`, `0x759200`).
#[allow(clippy::too_many_arguments)] // one camera's inputs
fn step_link(
    link: &mut Link,
    (state, vehicle, seat): (u8, Entity, Option<&VehicleSeatRec>),
    next: Option<&Stepped>,
    index: &GuidIndex,
    chain: &Query<ChainUnit>,
    player: Option<&crate::player::Player>,
    now: f64,
    dt: f32,
) -> Option<Stepped> {
    let (own_tf, held, transit, rider, _, own_embodied) = chain.get(link.unit).ok()?;
    let (vehicle_tf, .., vehicle_embodied) = chain.get(vehicle).ok()?;
    let entering = matches!(state, 1..=3);
    let control = entering && seat.is_some_and(|s| s.flags & 0x800 != 0);
    let next = next.map(|n| (vehicle, n));
    // The target: the vehicle we control, else ourselves (`0x75a930`); a seat that follows the
    // vehicle centres on it (`0x759244`).
    let target = if control { vehicle } else { link.unit };
    let follow = !control && entering && seat.is_some_and(|s| s.flags_b & 0x200 != 0);
    let centre = if follow { vehicle } else { target };
    let (centre_tf, .., centre_embodied) = chain.get(centre).ok()?;
    let own_yaw = unit_facing(own_tf, own_embodied, player);
    let vehicle_yaw = unit_facing(vehicle_tf, vehicle_embodied, player);
    let centre_yaw = unit_facing(centre_tf, centre_embodied, player);
    let (mut pos, offset_facing) = match next {
        // The vehicle's own camera.
        Some((_, n)) if centre == vehicle => (n.pos, n.facing),
        // Our place on the vehicle, carried by its camera.
        Some((_, n)) => {
            let raw =
                Quat::from_rotation_y(-vehicle_yaw) * (own_tf.translation - vehicle_tf.translation);
            (
                n.pos + Quat::from_rotation_y(n.facing) * raw,
                n.facing + (own_yaw - vehicle_yaw),
            )
        }
        None => (centre_tf.translation, centre_yaw),
    };
    if entering {
        if let Some(offset) = seat.and_then(camera_offset) {
            pos += Quat::from_rotation_y(offset_facing) * offset;
        }
    }
    // The facing (`0x75a1c0`) reads the target, not `flagsB & 0x200`'s vehicle centre.
    let facing = if follow {
        match next {
            Some((_, n)) => n.facing + (own_yaw - vehicle_yaw),
            None => own_yaw,
        }
    } else {
        offset_facing
    };
    // The chase frame: the target's transport, a held passenger's vehicle even while a re-seat waits.
    let transport = if control {
        chain
            .get(vehicle)
            .ok()
            .and_then(|(.., r, _, _)| r.map(|r| r.transport_guid))
    } else if entering {
        held.map(|p| p.vehicle)
    } else {
        rider.map(|r| r.transport_guid)
    };
    let origin = transport.and_then(|g| frame_of(g, next, index, chain));
    let progress = match state {
        3 => 1.0,
        2 | 5 => seat.map_or(1.0, |s| progress(s, state == 2, link.began, transit, now)),
        _ => 0.0,
    };
    link.cam.step(&Step {
        state,
        progress,
        duration: duration(seat, entering, transit),
        seat,
        end: pos,
        facing,
        origin,
        dt,
    });
    Some(Stepped {
        pos: link.cam.cur,
        facing: link.cam.facing,
        target: centre,
    })
}

/// Walk and step our camera's chain: our seat, then each vehicle seated in another (`0x75a720`
/// links one on, `0x759a60` takes one off), deepest first; `None` once we hold no camera.
#[allow(clippy::too_many_arguments)] // the chain's inputs
fn step_chain<'t>(
    memory: &mut CameraMemory,
    own: Entity,
    index: &GuidIndex,
    chain: &Query<ChainUnit>,
    vehicles: &Query<&Vehicle>,
    tables: &'t VehicleTables,
    player: Option<&crate::player::Player>,
    now: f64,
) -> Option<(Stepped, Option<&'t VehicleSeatRec>, u8)> {
    let dt = (now - memory.cams_s).max(0.0) as f32;
    memory.cams_s = now;
    // The links: a unit with a passenger state, its vehicle and seat; only an entering camera
    // chains the vehicle's (`0x75a7d0`).
    let mut links = Vec::new();
    let mut unit = own;
    while links.len() < CHAIN_DEPTH {
        let Some((_, Some(p), ..)) = chain.get(unit).ok() else {
            break;
        };
        if p.state == 0 {
            break;
        }
        let Some(&vehicle) = index.0.get(&p.vehicle) else {
            break;
        };
        let seat = vehicles
            .get(vehicle)
            .ok()
            .and_then(|v| tables.seat(v.id, usize::from(p.seat)));
        links.push((unit, *p, vehicle, seat));
        if !matches!(p.state, 1..=3) {
            break;
        }
        unit = vehicle;
    }
    if links.is_empty() {
        memory.cams.clear();
        return None;
    }
    let old = std::mem::take(&mut memory.cams);
    let mut kept = Vec::with_capacity(links.len());
    let mut next: Option<Stepped> = None;
    let mut ours = None;
    for (i, &(unit, p, vehicle, seat)) in links.iter().enumerate().rev() {
        let course = (p.vehicle, p.seat, !matches!(p.state, 1..=3));
        let Ok((tf, .., unit_embodied)) = chain.get(unit) else {
            break;
        };
        let held = old.get(i).filter(|l| l.unit == unit).copied();
        let start = match i {
            0 => memory.centre_last.unwrap_or(tf.translation),
            _ => tf.translation,
        };
        let mut link = held.unwrap_or(Link {
            unit,
            course,
            began: now,
            cam: VehicleCam::new(start, unit_facing(tf, unit_embodied, player)),
        });
        if held.is_none_or(|l| l.course != course) {
            link.course = course;
            link.began = now;
            // The start is taken on the vehicle entering, our own transport leaving (`0x75a930`,
            // `0x75aac0`).
            let control = !course.2 && seat.is_some_and(|s| s.flags & 0x800 != 0);
            let carried = next.as_ref().map(|n| (vehicle, n));
            let relative = if course.2 {
                chain
                    .get(unit)
                    .ok()
                    .and_then(|(.., r, _, _)| r.map(|r| r.transport_guid))
                    .and_then(|g| frame_of(g, carried, index, chain))
            } else if control {
                chain
                    .get(vehicle)
                    .ok()
                    .and_then(|(.., r, _, _)| r.map(|r| r.transport_guid))
                    .and_then(|g| frame_of(g, carried, index, chain))
            } else {
                frame_of(p.vehicle, carried, index, chain)
            };
            link.cam.begin(relative);
        }
        let Some(stepped) = step_link(
            &mut link,
            (p.state, vehicle, seat),
            next.as_ref(),
            index,
            chain,
            player,
            now,
            dt,
        ) else {
            break;
        };
        kept.push(link);
        if i == 0 {
            ours = Some((stepped, seat, p.state));
        } else {
            next = Some(stepped);
        }
    }
    kept.reverse();
    memory.cams = kept;
    ours
}

/// What `0x74c0e0` sets on a change of seat, applied together once its window opens: the vehicle
/// zoom, the seat's zoom range and ask, and the vehicle's camera pitch and yaw offsets.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SeatCamera {
    vehicle_zoom: bool,
    range: Option<ZoomRange>,
    ask: Option<VehicleZoom>,
    offsets: (f32, f32),
    due: Due,
}

/// When a seat change's camera runs (`0x75aac0`, `0x75af40`, `0x75af00`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Due {
    /// The seat's own camera timing: from `start`, over `duration` seconds.
    At { start: f64, duration: f32 },
    /// Over the passenger's motion once it begins, or at once should the passenger settle
    /// without one.
    Motion,
}

/// A seat change's window, `(start, end)` in seconds, once it is open: the seat's own timing from
/// its start, else the passenger's motion once its length is known (states 2 and 5), else now for
/// a passenger that settled (0 or 3) or is gone.
fn window(
    due: Due,
    now: f64,
    state: Option<u8>,
    transit: Option<(f64, Option<f64>)>,
) -> Option<(f64, f64)> {
    match due {
        Due::At { start, duration } => {
            (now >= start).then_some((start, start + f64::from(duration.max(0.0))))
        }
        Due::Motion => {
            let moving = matches!(state, Some(2 | 5));
            let motion = transit
                .filter(|_| moving)
                .and_then(|(start, end)| Some((start, end?)));
            let settled = state.is_none_or(|s| matches!(s, 0 | 3));
            motion.or(settled.then_some((now, now)))
        }
    }
}

/// How long the mover may be a vehicle we have not boarded before the camera stops holding to our
/// body: the server sends the control change just before the boarding move.
const BOARDING_HOLD_SECS: f64 = 1.0;

/// One camera offset easing between two values over a window (`0x5fe8d0`, `0x6007b0`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Ease {
    from: f32,
    to: f32,
    start_s: f64,
    end_s: f64,
}

impl Ease {
    /// The value at `now`: `from` before the window, `to` after, the cosine ease between
    /// (`0x5fffd0`).
    pub(super) fn at(&self, now: f64) -> f32 {
        if self.end_s <= self.start_s || now >= self.end_s {
            return self.to;
        }
        let t = ((now - self.start_s) / (self.end_s - self.start_s)).max(0.0) as f32;
        let eased = 0.5 - (t * std::f32::consts::PI).cos() * 0.5;
        self.from + eased * (self.to - self.from)
    }

    /// Head for `to` over `[start, end]` from wherever the value stands at `now`; an empty window
    /// sets it.
    pub(super) fn set(&mut self, to: f32, now: f64, start_s: f64, end_s: f64) {
        self.from = self.at(now);
        self.to = to;
        self.start_s = start_s;
        self.end_s = end_s;
    }
}

/// A seat's own camera timing, `(delay, duration)`: the enter's under `flagsB & 0x40` (columns
/// 46-47), the exit's under `0x80` (48-49) (`0x75aac0`).
fn seat_timing(seat: &VehicleSeatRec, entering: bool) -> Option<(f32, f32)> {
    if entering {
        (seat.flags_b & 0x40 != 0)
            .then_some((seat.camera_entering_delay, seat.camera_entering_duration))
    } else {
        (seat.flags_b & 0x80 != 0)
            .then_some((seat.camera_exiting_delay, seat.camera_exiting_duration))
    }
}

/// The seat's zoom on a change of seat (`0x74c0e0`): whether it turns on the vehicle zoom, its
/// range, and its zoom ask; a vehicle zoom seat asks none, leaving the distance a seat before kept.
fn seat_change(
    seat: Option<&VehicleSeatRec>,
    default_max: f32,
) -> (bool, Option<ZoomRange>, Option<VehicleZoom>) {
    match seat {
        Some(s) if s.flags & 0x1000000 != 0 => (true, None, None),
        Some(s) => match seat_zoom(s, default_max) {
            Some((range, enter)) => (false, Some(range), Some(enter)),
            None => (false, None, Some(VehicleZoom::Leave)),
        },
        None => (false, None, Some(VehicleZoom::Leave)),
    }
}

/// A transform's yaw.
pub(super) fn yaw_of(t: &Transform) -> f32 {
    t.rotation.to_euler(EulerRot::YXZ).0
}

/// A unit's facing for the vehicle camera (`0x75a1c0` at `0x75a204`, `0x759200` at `0x75935b`,
/// reading `[unit+0xaa0]`; and `0x6e6f40` for the camera subject's facing): the active mover's
/// movement facing rather than its `Transform` yaw, which holds the lagged render facing
/// (`[unit+0xa94]`) while turning in place on a model whose keybone 4 twists.
pub(super) fn unit_facing(
    t: &Transform,
    embodied: bool,
    player: Option<&crate::player::Player>,
) -> f32 {
    if embodied {
        if let Some(p) = player.filter(|p| p.active) {
            return p.facing();
        }
    }
    yaw_of(t)
}

/// A motion's progress (`0x7598f0`): over the seat's own camera timing from `began`, else the
/// passenger's eased blend through its motion, 0 until its length is known.
fn progress(
    seat: &VehicleSeatRec,
    entering: bool,
    began: f64,
    transit: Option<&super::passenger::Transit>,
    now: f64,
) -> f32 {
    match seat_timing(seat, entering) {
        Some((delay, duration)) => {
            let t = now - began - f64::from(delay.max(0.0));
            if duration <= 0.0 {
                1.0
            } else {
                (t / f64::from(duration)).clamp(0.0, 1.0) as f32
            }
        }
        None => transit
            .and_then(|t| Some((t.start_s, t.end_s?)))
            .map_or(0.0, |(start, end)| {
                let total = end - start;
                let linear = if total < 0.0001 {
                    1.0
                } else {
                    ((now - start) / total) as f32
                };
                super::transit::blend(seat, entering, linear)
            }),
    }
}

/// A transition's length in seconds, the spring's stiffness term: the seat's own camera timing,
/// else the passenger's motion (`0x75aac0`, `0x75af00`).
fn duration(
    seat: Option<&VehicleSeatRec>,
    entering: bool,
    transit: Option<&super::passenger::Transit>,
) -> f32 {
    seat.and_then(|s| seat_timing(s, entering))
        .map(|(_, d)| d)
        .or_else(|| transit.and_then(|t| Some((t.end_s? - t.start_s) as f32)))
        .unwrap_or(0.0)
}

/// The facing our passenger's camera is relative to while its seat's transition runs (`0x75a1c0`):
/// held at the facing it started from through a pre-delay (states 1 and 4), turned towards its
/// target through the motion (2 and 5) by the passenger's own blend (`0x7598f0` reads `0x747d70`'s),
/// or by the seat's camera timing under `flagsB & 0x40` entering, `0x80` exiting, and on the
/// vehicle's facing while seated in a control seat (`flags & 0x800`, `0x75a930` targets the
/// vehicle). The target is the vehicle's entering a control seat, else the mover's. A transition
/// starts from the facing the camera was relative to (`0x75aac0`). `me` is our passenger's state,
/// its transit and our body's yaw; `mover` the mover's yaw and whether it is a vehicle; `ride` the
/// vehicle's yaw and our seat.
fn chase_facing(
    memory: &mut CameraMemory,
    now: f64,
    (state, transit, body): (Option<u8>, Option<&super::passenger::Transit>, f32),
    mover: Option<(f32, bool)>,
    ride: Option<(f32, &VehicleSeatRec)>,
) -> Option<VehicleChase> {
    let st = state.unwrap_or(0);
    let begins = match st {
        1 | 2 => !matches!(memory.chase_state, 1 | 2),
        4 | 5 => !matches!(memory.chase_state, 4 | 5),
        _ => false,
    };
    let mover_yaw = mover.map(|(yaw, _)| yaw);
    if begins {
        memory.chase_start = memory.chase_last.or(mover_yaw).unwrap_or(body);
        memory.chase_began = now;
    }
    memory.chase_state = st;
    // Deviation: the control change comes just before the boarding move, so until the passenger's
    // transition begins the camera keeps to our body, for a second at most; the reference makes
    // its vehicle camera on the boarding move alone.
    let boarding = st == 0 && mover.is_some_and(|(_, vehicle)| vehicle);
    memory.boarding_since = boarding.then(|| memory.boarding_since.unwrap_or(now));
    let held = |facing: f32| VehicleChase {
        start: facing,
        target: Some(facing),
        progress: 0.0,
    };
    let chase = match (st, ride) {
        (0, _) => memory
            .boarding_since
            .filter(|&since| now - since < BOARDING_HOLD_SECS)
            .map(|_| held(body)),
        (1 | 4, _) => Some(held(memory.chase_start)),
        (2 | 5, Some((vehicle, seat))) => {
            let entering = st == 2;
            Some(VehicleChase {
                start: memory.chase_start,
                target: (entering && seat.flags & 0x800 != 0).then_some(vehicle),
                progress: progress(seat, entering, memory.chase_began, transit, now),
            })
        }
        (super::SEATED, Some((vehicle, seat))) if seat.flags & 0x800 != 0 => Some(VehicleChase {
            start: vehicle,
            target: Some(vehicle),
            progress: 1.0,
        }),
        _ => None,
    };
    memory.chase_last = chase
        .map(|c| c.facing(mover_yaw.unwrap_or(body)))
        .or(mover_yaw);
    chase
}

/// The head of the vehicle the rides of a passenger of `vehicle` end at (`0x7595c9`-`0x759605`).
fn root_head(
    mut vehicle: Entity,
    index: &GuidIndex,
    chain: &Query<ChainUnit>,
    heights: &Query<&crate::units::entities::CollisionHeight>,
) -> Option<Vec3> {
    for _ in 0..CHAIN_DEPTH {
        let (_, Some(p), ..) = chain.get(vehicle).ok()? else {
            break;
        };
        vehicle = *index.0.get(&p.vehicle)?;
    }
    let (tf, .., net, _) = chain.get(vehicle).ok()?;
    let player = net.is_some_and(|n| n.kind == benilla_protocol::EntityKind::Player);
    let height = heights.get(vehicle).ok().map(|h| h.0);
    Some(tf.translation + Vec3::Y * max_camera_height(height, player))
}

/// Feed the seat's zoom range and focus to the camera.
#[allow(clippy::type_complexity)] // a Bevy system's full input set
pub(super) fn feed_vehicle_camera(
    me: Query<
        (
            Entity,
            &Transform,
            Option<&Passenger>,
            Option<&super::passenger::Transit>,
            Has<benilla_session::net::Embodied>,
        ),
        With<SelfPlayer>,
    >,
    units: Query<(&Transform, Has<benilla_session::net::Embodied>)>,
    vehicles: Query<&Vehicle>,
    chain: Query<ChainUnit>,
    movers: Query<(&Transform, Has<Vehicle>), With<benilla_session::net::Embodied>>,
    index: Res<GuidIndex>,
    tables: Res<VehicleTables>,
    limit: Option<Res<ZoomLimit>>,
    zoom: Option<ResMut<VehicleSeatZoom>>,
    focus: Option<ResMut<VehicleFocus>>,
    mut memory: Local<CameraMemory>,
    (rig, time, models, mut commands, cams, player, heights): (
        Option<ResMut<CameraControl>>,
        Res<Time<Real>>,
        Query<(&GlobalTransform, &benilla_assets::ModelAnimations)>,
        Commands,
        Query<&FlyCam, With<benilla_world::view::WorldCamera>>,
        Option<Res<crate::player::Player>>,
        Query<&crate::units::entities::CollisionHeight>,
    ),
) {
    let (Some(limit), Some(mut zoom), Some(mut focus)) = (limit, zoom, focus) else {
        return;
    };
    let Ok((own, own_tf, passenger, transit, own_embodied)) = me.single() else {
        return;
    };
    let now = time.elapsed_secs_f64();
    let state = passenger.map(|p| p.state);
    let seated = passenger.filter(|p| matches!(p.state, 1..=3));
    let vehicle = seated.and_then(|p| Some((p, *index.0.get(&p.vehicle)?)));
    let seat = vehicle.and_then(|(p, e)| {
        let v = vehicles.get(e).ok()?;
        Some((p, e, v.id, tables.seat(v.id, usize::from(p.seat))?))
    });
    // A change of seat (`0x74c0e0`'s early out on the same one) waits for its window: the seat's
    // own camera timing, else the passenger's motion, else now (`0x75aac0`, `0x75af00`).
    let key = seat.map(|(p, _, id, _)| (id, p.seat));
    if key != memory.seat {
        memory.seat = key;
        let (vehicle_zoom, range, ask) = seat_change(seat.map(|(.., s)| s), limit.max);
        let rec = seat.and_then(|(_, _, id, _)| tables.vehicle(id));
        let offsets = rec.map_or((0.0, 0.0), |r| (r.camera_pitch_offset, r.camera_yaw_offset));
        let timing = match seat {
            Some((.., s)) => seat_timing(s, true),
            None => memory.exit_timing,
        };
        let animated = passenger.is_some_and(|p| matches!(p.state, 1 | 2 | 4 | 5));
        let due = match timing {
            Some((delay, duration)) => Due::At {
                start: now + f64::from(delay.max(0.0)),
                duration,
            },
            None if animated => Due::Motion,
            None => Due::At {
                start: now,
                duration: 0.0,
            },
        };
        memory.pending = Some(SeatCamera {
            vehicle_zoom,
            range,
            ask,
            offsets,
            due,
        });
        memory.exit_timing = seat.and_then(|(.., s)| seat_timing(s, false));
    }
    let course = transit.map(|t| (t.start_s, t.end_s));
    let open = memory
        .pending
        .and_then(|c| Some((c, window(c.due, now, state, course)?)));
    if let Some((change, (start, end))) = open {
        memory.pending = None;
        // What is left of the window, so a motion seen a frame late still lands with it.
        let duration = (end - now).max(0.0) as f32;
        // The vehicle zoom first, animated on, and off unless a seat's own zoom follows or a kept
        // distance is about to be restored.
        if let Some(rig) = rig.as_deref() {
            let animate = change.vehicle_zoom
                || (!matches!(change.ask, Some(VehicleZoom::Enter { .. }))
                    && !rig.keeps_exit_zoom());
            let toggle = (change.vehicle_zoom, duration, animate);
            let pitch = cams.iter().next().map(|cam| cam.pitch());
            commands.queue(move |world: &mut World| set_vehicle_zoom(world, toggle, pitch));
        }
        zoom.vehicle = change.vehicle_zoom;
        zoom.range = change.range;
        if let Some(ask) = change.ask {
            memory.count = memory.count.wrapping_add(1);
            zoom.ask = Some((memory.count, ask, duration));
        }
        memory.pitch.set(change.offsets.0, now, start, end);
        memory.yaw.set(change.offsets.1, now, start, end);
    }
    let player = player.as_deref();
    let chase = chase_facing(
        &mut memory,
        now,
        (state, transit, unit_facing(own_tf, own_embodied, player)),
        movers
            .single()
            .ok()
            .map(|(t, v)| (unit_facing(t, true, player), v)),
        passenger.and_then(|p| {
            let e = *index.0.get(&p.vehicle)?;
            let v = vehicles.get(e).ok()?;
            let yaw = units
                .get(e)
                .ok()
                .map(|(t, .., embodied)| unit_facing(t, embodied, player))?;
            Some((yaw, tables.seat(v.id, usize::from(p.seat))?))
        }),
    );
    // Our vehicle camera, and the facing it turns the camera by under a seat's chase or spring.
    let stepped = step_chain(
        &mut memory,
        own,
        &index,
        &chain,
        &vehicles,
        &tables,
        player,
        now,
    );
    let chase = match &stepped {
        Some((s, seat, st)) if chase::chases_facing(*seat, *st) => {
            memory.chase_last = Some(s.facing);
            Some(VehicleChase {
                start: s.facing,
                target: Some(s.facing),
                progress: 1.0,
            })
        }
        _ => chase,
    };
    if let Some(mut rig) = rig {
        // Seated in a vehicle whose record fades it near the camera (`flags & 0x80000`): the
        // window is the record's scalars of its model's radius (`0x606f90`).
        let fade =
            seat.filter(|(p, ..)| p.state == super::SEATED)
                .and_then(|(_, vehicle, id, _)| {
                    let rec = tables.vehicle(id).filter(|r| r.flags & 0x8_0000 != 0)?;
                    let (tf, anims) = models.get(vehicle).ok()?;
                    let radius = anims
                        .clips
                        .iter()
                        .find(|c| c.seq_index == 0)
                        .map(|c| c.bounds_radius)?;
                    Some(crate::player::VehicleFade {
                        vehicle,
                        at: tf.translation(),
                        gone: rec.camera_fade_dist_scalar_min * radius,
                        whole: rec.camera_fade_dist_scalar_max * radius,
                    })
                });
        if rig.vehicle_fade != fade {
            rig.vehicle_fade = fade;
        }
        if rig.vehicle_chase != chase {
            rig.vehicle_chase = chase;
        }
        let head = stepped.as_ref().and_then(|(s, ..)| {
            let vehicle = *index.0.get(&passenger?.vehicle)?;
            Some(VehicleHead {
                centre: s.target,
                at: root_head(vehicle, &index, &chain, &heights)?,
            })
        });
        if rig.vehicle_head != head {
            rig.vehicle_head = head;
        }
        let (pitch, yaw) = (memory.pitch.at(now), memory.yaw.at(now));
        if rig.vehicle_pitch_offset != pitch || rig.vehicle_yaw_offset != yaw {
            rig.vehicle_pitch_offset = pitch;
            rig.vehicle_yaw_offset = yaw;
        }
    }
    // The orbit centre: our vehicle camera's, else our body through the boarding hold, published
    // where it leaves the mover's own.
    let centre = match &stepped {
        Some((s, ..)) => Some((s.target, s.pos)),
        None => (state.unwrap_or(0) == 0 && chase.is_some()).then_some((own, own_tf.translation)),
    };
    let mover_at = movers
        .single()
        .ok()
        .map_or(own_tf.translation, |(t, _)| t.translation);
    memory.centre_last = Some(centre.map_or(mover_at, |(_, at)| at));
    // The `vcam` trace (`WOW_MOVE_TRACE_TAGS=vcam`): the chain's centre and facing, each frame one is held.
    if centre.is_some() && benilla_assets::trace::enabled_for("vcam") {
        let at = centre.map_or(mover_at, |(_, at)| at);
        let w = benilla_assets::coords::bevy_to_wow(at);
        let m = benilla_assets::coords::bevy_to_wow(mover_at);
        let o = benilla_assets::coords::bevy_to_wow(own_tf.translation);
        let mover_yaw = movers.single().ok().map_or_else(
            || unit_facing(own_tf, own_embodied, player),
            |(t, _)| unit_facing(t, true, player),
        );
        benilla_assets::trace::line(
            "vcam",
            &format!(
                "st={} links={} centre=[{:.2},{:.2},{:.2}] facing={} chase={} mover=[{:.2},{:.2},{:.2}] \
                 own=[{:.2},{:.2},{:.2}] off={:.3} focus={}",
                state.unwrap_or(0),
                memory.cams.len(),
                w[0],
                w[1],
                w[2],
                stepped.as_ref().map_or("-".into(), |(s, ..)| format!("{:.3}", s.facing)),
                chase.map_or("-".into(), |c| format!("{:.3}", c.facing(mover_yaw))),
                m[0],
                m[1],
                m[2],
                o[0],
                o[1],
                o[2],
                at.distance(mover_at),
                at != mover_at,
            ),
        );
    }
    focus.0 = centre
        .filter(|&(_, at)| at != mover_at)
        .and_then(|(entity, feet)| {
            let (tf, embodied) = if entity == own {
                (own_tf, own_embodied)
            } else {
                units.get(entity).ok()?
            };
            Some(RemoteView {
                entity,
                feet,
                facing: unit_facing(tf, embodied, player),
            })
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(flags_b: u32) -> VehicleSeatRec {
        VehicleSeatRec {
            flags_b,
            camera_entering_zoom: 20.0,
            camera_seat_zoom_min: 5.0,
            camera_seat_zoom_max: 12.0,
            ..Default::default()
        }
    }

    #[test]
    fn a_seat_drives_the_zoom_only_under_its_bit() {
        assert!(seat_zoom(&seat(0), 15.0).is_none());
        let (range, ask) = seat_zoom(&seat(0x400 | 0x4000 | 0x8000), 15.0).unwrap();
        assert_eq!(range, (Some(5.0), Some(12.0)));
        assert_eq!(
            ask,
            VehicleZoom::Enter {
                preferred: None,
                raise: true,
                lower: true
            }
        );
        // A preferred distance past a default bound widens it.
        let (range, _) = seat_zoom(&seat(0x400 | 0x800), 15.0).unwrap();
        assert_eq!(range, (None, Some(20.0)));
    }

    /// The offsets ease on the cosine over their window from where they stand, and an empty
    /// window sets them (`0x5fffd0`, `0x6007b0`).
    #[test]
    fn an_offset_eases_in_over_its_window() {
        let mut e = Ease::default();
        e.set(0.25, 0.0, 1.0, 3.0);
        assert_eq!(e.at(0.5), 0.0, "before the window");
        assert!((e.at(2.0) - 0.125).abs() < 1e-6, "half way is half");
        assert_eq!(e.at(3.5), 0.25);
        e.set(0.0, 3.5, 3.5, 3.5);
        assert_eq!(e.at(3.5), 0.0, "an empty window sets it");
    }

    /// The seat's own camera timing under its flags.
    #[test]
    fn a_seat_times_its_camera_under_its_flags() {
        let s = VehicleSeatRec {
            flags_b: 0x40,
            camera_entering_delay: 0.5,
            camera_entering_duration: 1.0,
            camera_exiting_delay: 0.2,
            camera_exiting_duration: 0.4,
            ..Default::default()
        };
        assert_eq!(seat_timing(&s, true), Some((0.5, 1.0)));
        assert_eq!(seat_timing(&s, false), None);
        let exit = VehicleSeatRec { flags_b: 0x80, ..s };
        assert_eq!(seat_timing(&exit, false), Some((0.2, 0.4)));
    }

    #[test]
    fn a_vehicle_zoom_seat_wins_over_its_own_zoom_and_asks_none() {
        let mut s = seat(0x400 | 0x8000);
        s.flags = 0x1000000;
        assert_eq!(seat_change(Some(&s), 15.0), (true, None, None));
        let (on, range, ask) = seat_change(Some(&seat(0x400 | 0x8000)), 15.0);
        assert!(!on && range == Some((None, Some(12.0))));
        assert!(matches!(ask, Some(VehicleZoom::Enter { .. })));
        assert_eq!(
            seat_change(None, 15.0),
            (false, None, Some(VehicleZoom::Leave))
        );
        assert_eq!(
            seat_change(Some(&seat(0)), 15.0),
            (false, None, Some(VehicleZoom::Leave))
        );
    }

    #[test]
    fn a_seat_times_its_camera_only_under_its_bits() {
        let mut s = VehicleSeatRec {
            camera_entering_duration: 1.5,
            camera_exiting_duration: 0.75,
            ..Default::default()
        };
        assert_eq!(
            (seat_timing(&s, true), seat_timing(&s, false)),
            (None, None)
        );
        s.flags_b = 0x40 | 0x80;
        assert_eq!(
            (seat_timing(&s, true), seat_timing(&s, false)),
            (Some((0.0, 1.5)), Some((0.0, 0.75)))
        );
    }

    /// A seat change without its own timing waits for the passenger's motion and spans it; one
    /// that settles without a motion runs at once; the seat's own timing runs from its delay
    /// (`0x75a630`'s early out, `0x75af00`).
    #[test]
    fn a_seat_change_waits_for_the_passengers_motion() {
        let motion = Due::Motion;
        assert_eq!(
            window(motion, 1.0, Some(1), Some((1.0, Some(1.5)))),
            None,
            "pre-delay"
        );
        assert_eq!(
            window(motion, 1.6, Some(2), Some((1.5, None))),
            None,
            "length unknown"
        );
        assert_eq!(
            window(motion, 1.6, Some(2), Some((1.5, Some(2.7)))),
            Some((1.5, 2.7))
        );
        assert_eq!(
            window(motion, 3.0, Some(3), None),
            Some((3.0, 3.0)),
            "settled"
        );
        assert_eq!(window(motion, 3.0, None, None), Some((3.0, 3.0)), "gone");
        let own = Due::At {
            start: 2.0,
            duration: 0.5,
        };
        assert_eq!(window(own, 1.9, Some(2), None), None);
        assert_eq!(window(own, 2.0, Some(2), None), Some((2.0, 2.5)));
    }

    fn transit(start_s: f64, end_s: Option<f64>) -> super::super::passenger::Transit {
        super::super::passenger::Transit {
            end_s,
            ..super::super::passenger::Transit::at(start_s)
        }
    }

    /// Boarding a control seat from the side: the camera keeps to our body while the control
    /// change waits for the boarding move, then its facing turns to the vehicle's with the
    /// passenger's motion, landing on it as the passenger does (`0x75a1c0`).
    #[test]
    fn the_chase_facing_turns_to_the_vehicle_with_the_motion() {
        let seat = VehicleSeatRec {
            flags: 0x800,
            ..Default::default()
        };
        let (body, vehicle) = (0.0, 1.5);
        let mut m = CameraMemory::default();
        // On foot: nothing to chase.
        assert_eq!(
            chase_facing(&mut m, 0.0, (None, None, body), Some((body, false)), None),
            None
        );
        // The vehicle is the mover before we board it: the camera keeps to our body.
        let c = chase_facing(&mut m, 0.1, (None, None, body), Some((vehicle, true)), None).unwrap();
        assert!((c.lag(vehicle) - (body - vehicle)).abs() < 1e-6);
        // The motion begins: from our body's facing, by its blend.
        let t = transit(0.2, Some(1.2));
        let ride = Some((vehicle, &seat));
        let at = |m: &mut CameraMemory, now: f64| {
            chase_facing(
                m,
                now,
                (Some(2), Some(&t), body),
                Some((vehicle, true)),
                ride,
            )
            .unwrap()
        };
        let start = at(&mut m, 0.2);
        assert!(
            (start.facing(vehicle) - body).abs() < 1e-6,
            "starts on our body's facing"
        );
        let half = at(&mut m, 0.7);
        assert!(
            (half.facing(vehicle) - 0.75).abs() < 1e-5,
            "half way is half"
        );
        let end = at(&mut m, 1.2);
        assert!(end.lag(vehicle).abs() < 1e-6, "lands behind the vehicle");
        // Seated: on the vehicle's facing.
        let seated = chase_facing(
            &mut m,
            1.3,
            (Some(super::super::SEATED), None, body),
            Some((vehicle, true)),
            ride,
        )
        .unwrap();
        assert!(seated.lag(vehicle).abs() < 1e-6);
    }

    /// The exit turns back from the vehicle's facing to the mover's, our body once control returns.
    #[test]
    fn the_chase_facing_turns_back_to_our_body_on_the_exit() {
        let seat = VehicleSeatRec {
            flags: 0x800,
            ..Default::default()
        };
        let (body, vehicle) = (0.5, -1.0);
        let ride = Some((vehicle, &seat));
        let mut m = CameraMemory::default();
        let seated = (Some(super::super::SEATED), None, body);
        chase_facing(&mut m, 0.0, seated, Some((vehicle, true)), ride);
        // Control is back on our body before the exit motion: the camera holds the vehicle's.
        let c = chase_facing(&mut m, 0.1, seated, Some((body, false)), ride).unwrap();
        assert!((c.lag(body) - (vehicle - body)).abs() < 1e-6);
        let t = transit(0.2, Some(0.6));
        let exit = |m: &mut CameraMemory, now: f64| {
            chase_facing(m, now, (Some(5), Some(&t), body), Some((body, false)), ride).unwrap()
        };
        assert!((exit(&mut m, 0.2).facing(body) - vehicle).abs() < 1e-6);
        assert!(exit(&mut m, 0.6).lag(body).abs() < 1e-6, "back on our body");
        // Settled on foot: nothing to chase.
        assert_eq!(
            chase_facing(&mut m, 0.7, (None, None, body), Some((body, false)), None),
            None
        );
    }

    /// The boarding hold gives up after a second when no boarding move comes.
    #[test]
    fn the_boarding_hold_ends_without_a_boarding_move() {
        let mut m = CameraMemory::default();
        let (body, vehicle) = (0.0, 1.0);
        assert!(
            chase_facing(&mut m, 0.0, (None, None, body), Some((vehicle, true)), None).is_some()
        );
        assert!(
            chase_facing(&mut m, 0.9, (None, None, body), Some((vehicle, true)), None).is_some()
        );
        assert_eq!(
            chase_facing(&mut m, 1.0, (None, None, body), Some((vehicle, true)), None),
            None
        );
    }

    #[test]
    fn the_offset_swaps_its_axes() {
        let s = VehicleSeatRec {
            camera_offset: [1.0, 2.0, 3.0],
            ..Default::default()
        };
        assert_eq!(camera_offset(&s), Some(wow_to_bevy([2.0, -1.0, 3.0])));
        assert_eq!(camera_offset(&VehicleSeatRec::default()), None);
    }

    /// Exiting a vehicle while riding a transport takes the start in that transport's frame
    /// (`0x75a930`, `0x75aac0`), so the first exit step stays on the start instead of double-adding
    /// the transport's position.
    #[test]
    fn exiting_on_a_transport_keeps_the_start_in_its_frame() {
        use bevy::ecs::system::SystemState;
        let mut world = World::new();
        let ship_guid = 0x100;
        let veh_guid = 0x200;
        let ship_pos = Vec3::new(1000.0, 20.0, -500.0);
        let ship = world
            .spawn((
                Transform::from_translation(ship_pos).with_rotation(Quat::from_rotation_y(0.7)),
                NetEntity {
                    kind: benilla_protocol::EntityKind::GameObject,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        let veh = world
            .spawn((
                Transform::from_translation(ship_pos + Vec3::new(2.0, 0.0, 0.0)),
                Vehicle {
                    id: 1,
                    raw_facing: 0.0,
                },
            ))
            .id();
        let own = world
            .spawn((
                Transform::from_translation(ship_pos + Vec3::new(3.0, 0.0, 0.0)),
                Passenger {
                    vehicle: veh_guid,
                    seat: 0,
                    state: 4,
                },
                crate::game_world::transport::TransportRider {
                    transport_guid: ship_guid,
                    local_pos: [3.0, 0.0, 0.0],
                    local_orientation: 0.0,
                    seat: -1,
                },
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(ship_guid, ship);
        index.0.insert(veh_guid, veh);
        let tables = VehicleTables::default();
        let start = ship_pos + Vec3::new(2.0, 0.0, 0.0);
        let mut memory = CameraMemory {
            centre_last: Some(start),
            cams_s: 1.0,
            ..Default::default()
        };
        let mut st: SystemState<(Query<ChainUnit>, Query<&Vehicle>)> = SystemState::new(&mut world);
        let (chain, vehicles) = st.get(&world);
        let (stepped, ..) = step_chain(
            &mut memory,
            own,
            &index,
            &chain,
            &vehicles,
            &tables,
            None,
            1.02,
        )
        .unwrap();
        assert!(
            stepped.pos.distance(start) < 1e-4,
            "exit pre-delay must hold the start on the transport, got {:?} vs {:?}",
            stepped.pos,
            start
        );
    }

    /// Under `flagsB & 0x200` on a non-control seat, the end centres on the vehicle (`0x759244`),
    /// while the camera's facing (`0x75a1c0`) still reads the target unit.
    #[test]
    fn a_follow_seat_centres_on_the_vehicle_but_reads_the_targets_facing() {
        use bevy::ecs::system::SystemState;
        let mut world = World::new();
        let veh_guid = 0x200;
        let veh = world
            .spawn((
                Transform::from_translation(Vec3::new(10.0, 0.0, 0.0))
                    .with_rotation(Quat::from_rotation_y(1.2)),
                Vehicle {
                    id: 1,
                    raw_facing: 0.0,
                },
            ))
            .id();
        let own = world
            .spawn((
                Transform::from_translation(Vec3::new(12.0, 0.0, 0.0))
                    .with_rotation(Quat::from_rotation_y(0.3)),
                Passenger {
                    vehicle: veh_guid,
                    seat: 0,
                    state: super::super::SEATED,
                },
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(veh_guid, veh);
        let seat_rec = VehicleSeatRec {
            flags_b: 0x200,
            ..Default::default()
        };
        let mut link = Link {
            unit: own,
            course: (veh_guid, 0, false),
            began: 0.0,
            cam: VehicleCam::new(Vec3::ZERO, 0.3),
        };
        let mut st: SystemState<Query<ChainUnit>> = SystemState::new(&mut world);
        let chain = st.get(&world);
        let stepped = step_link(
            &mut link,
            (super::super::SEATED, veh, Some(&seat_rec)),
            None,
            &index,
            &chain,
            None,
            1.0,
            0.02,
        )
        .unwrap();
        assert_eq!(stepped.pos, Vec3::new(10.0, 0.0, 0.0));
        assert!(
            (stepped.facing - 0.3).abs() < 1e-5,
            "expected target facing 0.3, got {}",
            stepped.facing
        );
    }

    /// An embodied vehicle's camera tracks its movement facing (`[unit+0xaa0]`, `0x75a1c0` at
    /// `0x75a204` and `0x759200` at `0x75935b`), never its lagged render `Transform`
    /// (`[unit+0xa94]`): while turning in place on a model with keybone 4, `vehicle_chase` must
    /// report zero lag against `face_yaw`, the camera offset must rotate by `face_yaw`, and the
    /// camera subject's facing (`0x6e6f40`) must match `face_yaw`.
    #[test]
    fn an_embodied_vehicle_feeds_its_movement_facing_not_its_lagged_transform() {
        use benilla_formats::{VehicleCatalog, VehicleRec};
        use bevy::ecs::system::RunSystemOnce;
        use std::sync::Arc;

        let face = 1.2f32;
        let lagged = 0.0f32;

        // `unit_facing` picks `Player::facing()` only when the unit is embodied and active.
        let lagged_tf = Transform::from_rotation(Quat::from_rotation_y(lagged));
        let mut active_player = crate::player::Player::default();
        active_player.active = true;
        active_player.queue_facing(face, 0);
        let mut inactive_player = crate::player::Player::default();
        inactive_player.queue_facing(face, 0);
        assert!((unit_facing(&lagged_tf, true, Some(&active_player)) - face).abs() < 1e-6);
        assert!((unit_facing(&lagged_tf, true, Some(&inactive_player)) - lagged).abs() < 1e-6);
        assert!((unit_facing(&lagged_tf, false, Some(&active_player)) - lagged).abs() < 1e-6);

        let mut catalog = VehicleCatalog::default();
        let seat_rec = VehicleSeatRec {
            flags: 0x800,
            camera_offset: [0.0, 2.0, 0.0],
            ..Default::default()
        };
        catalog.seats.insert(3005, seat_rec.clone());
        catalog.vehicles.insert(
            335,
            VehicleRec {
                seat_ids: [3005, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
        );

        let mut world = World::new();
        let veh_guid = 0xF150_0081_2604_0277;
        let veh = world
            .spawn((
                Transform::from_translation(Vec3::new(10.0, 0.0, 0.0))
                    .with_rotation(Quat::from_rotation_y(lagged)),
                Vehicle {
                    id: 335,
                    raw_facing: face,
                },
                benilla_session::net::Embodied,
            ))
            .id();
        world.spawn((
            Transform::from_translation(Vec3::new(10.0, 0.0, 0.0))
                .with_rotation(Quat::from_rotation_y(lagged)),
            SelfPlayer,
            Passenger {
                vehicle: veh_guid,
                seat: 0,
                state: super::super::SEATED,
            },
        ));
        let mut index = GuidIndex::default();
        index.0.insert(veh_guid, veh);
        world.insert_resource(index);
        world.insert_resource(VehicleTables {
            catalog: Arc::new(catalog),
            ..Default::default()
        });
        world.init_resource::<ZoomLimit>();
        world.init_resource::<VehicleSeatZoom>();
        world.init_resource::<VehicleFocus>();
        world.init_resource::<CameraControl>();
        world.insert_resource(Time::<Real>::default());
        world.insert_resource(active_player);

        world.run_system_once(feed_vehicle_camera).unwrap();

        let chase = world
            .resource::<CameraControl>()
            .vehicle_chase
            .expect("seated control seat publishes vehicle_chase");
        assert!(
            chase.lag(face).abs() < 1e-5,
            "vehicle_chase must not lag behind face_yaw while Transform lags (lag={})",
            chase.lag(face)
        );

        let focus = world
            .resource::<VehicleFocus>()
            .0
            .expect("camera_offset publishes VehicleFocus");
        assert!(
            (focus.facing - face).abs() < 1e-5,
            "focus facing should match movement facing {face}, got {}",
            focus.facing
        );
        let expected_feet = Vec3::new(10.0, 0.0, 0.0)
            + Quat::from_rotation_y(face) * camera_offset(&seat_rec).unwrap();
        assert!(
            focus.feet.distance(expected_feet) < 1e-4,
            "camera offset must rotate by face_yaw: got {:?}, expected {:?}",
            focus.feet,
            expected_feet
        );
    }
}
