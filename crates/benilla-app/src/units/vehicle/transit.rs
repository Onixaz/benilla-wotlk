//! A passenger's animated enter and exit (`0x74a7f0` outside state 3): held at its start pose
//! through a pre-delay (states 1 and 4, the exit's on its seat), then carried along an arc to
//! the seat or off it (states 2 and 5). `0x74a200` fixes the motion's length from the distance
//! at the seat's speed and its arc from the seat's gravity scaled into its height limits;
//! `0x747d70` eases the blend by the seat's ease bits; the facing turns with it (`0x747a30`).

use bevy::prelude::*;

use benilla_formats::VehicleSeatRec;
use benilla_world::rig_anim::{RigFrame, RigPose};

use benilla_session::net::NetEntity;

use super::passenger::{SeatRecord, Transit};
use super::ride::{held_seat, plays_exit_anims, seat_pose, RideFrames, SeatModels, SeatPose};
use super::{Passenger, Vehicle, VehicleTables};

/// On a passenger in an enter or exit: the free anchor its rig rides.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TransitAnchor(pub(super) Entity);

/// On a free anchor: the passenger it carries, so it goes when the passenger does.
#[derive(Component)]
pub(super) struct TransitAnchorOf(Entity);

/// `0x74a200`'s motion: its length in seconds, its gravity and the scale that keeps the arc's
/// height within the seat's limits. `distance` is from the start to the end; `entering` picks the
/// enter columns, whose speed is less what the vehicle moves along the way, `away` (`0x74a562`).
pub(super) fn motion(
    seat: &VehicleSeatRec,
    entering: bool,
    distance: f32,
    away: f32,
) -> (f32, f32, f32) {
    let (mut gravity, min_d, max_d, min_h, max_h, speed) = if entering {
        (
            seat.enter_gravity,
            seat.enter_min_duration,
            seat.enter_max_duration,
            seat.enter_min_arc_height,
            seat.enter_max_arc_height,
            seat.enter_speed - away,
        )
    } else {
        (
            seat.exit_gravity,
            seat.exit_min_duration,
            seat.exit_max_duration,
            seat.exit_min_arc_height,
            seat.exit_max_arc_height,
            seat.exit_speed,
        )
    };
    let max_d = if max_d < 0.0001 { 1.5 } else { max_d.min(10.0) };
    let duration = if entering && distance <= 0.0001 {
        0.0
    } else if speed <= 0.0001 {
        max_d
    } else {
        (distance / speed).clamp(min_d.min(max_d), max_d)
    };
    if gravity.abs() < 0.0001 && (min_h > 0.0 || max_h < 0.0) {
        gravity = 0.1;
    }
    let scale = if duration <= 0.0001 {
        1.0
    } else {
        let height = gravity * duration * duration * 0.125;
        if height < min_h {
            min_h / height
        } else if max_h < height {
            max_h / height
        } else {
            1.0
        }
    };
    (duration, gravity, scale)
}

/// `0x74ad70`'s distance test: an enter or exit whose end lies more than 150 yd from where it
/// started (the square against `22500.0`, `0x74addc`) goes straight to seated or to none, before
/// its post's events; the passenger's place and its vehicle's stand in for the two ends.
pub(super) fn skips_motion(from: Vec3, to: Vec3) -> bool {
    from.distance_squared(to) > 22500.0
}

/// `0x747d70`: the blend through the motion, eased in, out or both by the seat's bits (`0x20` and
/// `0x40` entering, `0x80` and `0x100` exiting).
pub(super) fn blend(seat: &VehicleSeatRec, entering: bool, linear: f32) -> f32 {
    let b = linear.clamp(0.0, 1.0);
    let (ease_in, ease_out) = if entering {
        (0x20, 0x40)
    } else {
        (0x80, 0x100)
    };
    match (seat.flags & ease_in != 0, seat.flags & ease_out != 0) {
        (true, true) => 0.5 - (b * std::f32::consts::PI).cos() * 0.5,
        (true, false) => b * b,
        (false, true) => 1.0 - (1.0 - b) * (1.0 - b),
        (false, false) => b,
    }
}

/// The arc's height at `blend` through a motion of `total` seconds (`0x74a7f0`).
pub(super) fn arc(gravity: f32, scale: f32, total: f32, blend: f32) -> f32 {
    if gravity.abs() <= 0.0001 {
        return 0.0;
    }
    let elapsed = blend * total;
    let g = gravity * elapsed * 0.5;
    (total * g - elapsed * g) * scale
}

/// The yaw `to` brought within half a turn of `from` (`0x747a30`).
fn unwrap_yaw(from: f32, mut to: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    while to + PI < from {
        to += TAU;
    }
    while to - PI > from {
        to -= TAU;
    }
    to
}

/// The passenger's anims in `state` on `seat`, its extra flags choosing the exit's flag.
fn pose_of(
    seat: &VehicleSeatRec,
    state: u8,
    flags2: Option<&super::aim::MoveFlags2>,
) -> Option<SeatPose> {
    let exit = plays_exit_anims(seat, flags2.map_or(0, |f| f.0));
    seat_pose(seat, state, exit)
}

/// The longest an enter waits for its vehicle's model.
const MODEL_WAIT_S: f64 = 1.0;

/// How fast a unit moves (`0x6fed70`): its body's direction at its speed now, our own mover's
/// block when we drive it.
fn velocity(
    body: Option<&crate::net::UnitBody>,
    driven: bool,
    player: Option<&crate::player::Player>,
) -> Vec3 {
    let block = match player.filter(|_| driven) {
        Some(p) => &p.driven.block,
        None => match body {
            Some(b) => &b.block,
            None => return Vec3::ZERO,
        },
    };
    let d = block.move_dir;
    benilla_assets::coords::wow_to_bevy([d.x, d.y, d.z]) * block.current_speed
}

/// What a moving vehicle is asked for its [`velocity`].
type Movers<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static crate::net::UnitBody>,
        Has<benilla_session::net::Embodied>,
    ),
>;

/// Whether the change under way holds its passenger on a seat, which the seat's own ride draws.
fn on_seat(
    p: &Passenger,
    record: Option<&SeatRecord>,
    frames: &RideFrames,
    vehicles: &Query<&Vehicle>,
    tables: &VehicleTables,
) -> bool {
    held_seat(p, record)
        .and_then(|(guid, slot)| {
            let v = vehicles.get(frames.held(guid)?).ok()?;
            tables.seat(v.id, usize::from(slot))
        })
        .is_some()
}

/// Carry each enter and exit's rig on its free anchor, and give it back when the motion ends.
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // a Bevy system's full input set
pub(super) fn ride_transits(
    mut commands: Commands,
    mut units: Query<
        (
            Entity,
            &NetEntity,
            Option<&Passenger>,
            Option<&mut Transit>,
            Option<&TransitAnchor>,
            Option<&super::aim::MoveFlags2>,
            Option<&SeatRecord>,
            &GlobalTransform,
        ),
        Or<(With<Transit>, With<TransitAnchor>)>,
    >,
    vehicles: Query<&Vehicle>,
    movers: Movers,
    player: Option<Res<crate::player::Player>>,
    models: SeatModels,
    frames: RideFrames,
    mut poses: Query<&mut RigPose>,
    tables: Res<VehicleTables>,
    time: Res<Time<Real>>,
    creatures: Option<Res<crate::units::entities::Creatures>>,
) {
    let now = time.elapsed_secs_f64();
    for (entity, net, passenger, transit, anchor, flags2, record, own_global) in &mut units {
        let under_way = passenger
            .zip(transit)
            .filter(|(p, _)| !on_seat(p, record, &frames, &vehicles, &tables));
        let Some((p, mut t)) = under_way else {
            // A finished motion's rig stands back on its own frame; a seated one moves on to its
            // seat.
            if let Some(&TransitAnchor(a)) = anchor {
                debug!(
                    "vehicle: passenger {entity} motion done at {now:.3} s, rig back on its own \
                     frame"
                );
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
                if let Ok(mut ec) = commands.get_entity(a) {
                    ec.despawn();
                }
                commands
                    .entity(entity)
                    .remove::<(TransitAnchor, SeatPose)>();
            }
            continue;
        };
        let (Some(seat), Some((own_at, own_yaw)), Some(start)) = (
            record.and_then(|r| r.seat(&tables)),
            frames.of(entity),
            t.from,
        ) else {
            continue;
        };
        let from = start.now(
            |unit| Some(frames.of(frames.held(unit)?)?.0),
            |object| frames.frame(object),
        );
        let entering = matches!(p.state, 1 | 2);
        let (pos, yaw) = if matches!(p.state, 1 | 4) {
            // A pre-delay holds the start pose.
            (from, start.yaw)
        } else {
            // The end (`0x749e40`): the seat entering, once its model is up, else the unit's place.
            let vehicle = frames.held(p.vehicle).filter(|_| entering);
            let to = vehicle
                .and_then(|v| {
                    let facing = own_yaw - frames.of(v)?.1;
                    let place = models.place(seat, v, entity, facing, &poses)?;
                    models.world(&place, &poses)
                })
                .unwrap_or(own_at);
            // The reference reads the vehicle's model in the call that seats its passenger, and one
            // not up ends the enter where it is (`0x749e40`). Ours builds over the next frames, so
            // the enter waits for it.
            if let Some(v) = vehicle.filter(|_| t.end_s.is_none()) {
                let loading = !models.built(v) && now - t.start_s < MODEL_WAIT_S;
                if loading {
                    t.loading = true;
                } else if std::mem::take(&mut t.loading) {
                    t.start_s = now;
                }
            }
            if t.end_s.is_none() && !t.loading {
                let way = to - start.at;
                let away =
                    vehicle
                        .and_then(|v| movers.get(v).ok())
                        .map_or(0.0, |(body, driven)| {
                            velocity(body, driven, player.as_deref()).dot(way.normalize_or_zero())
                        });
                let distance = way.length();
                let (duration, gravity, scale) = motion(seat, entering, distance, away);
                debug!(
                    "vehicle: passenger {entity} {} motion {duration:.3} s over {distance:.2} yd \
                     (vehicle {away:.2} yd/s away, gravity {gravity:.2}, arc scale {scale:.3}, \
                     pose {:?}) at {now:.3} s",
                    if entering { "enter" } else { "exit" },
                    pose_of(seat, p.state, flags2),
                );
                t.end_s = Some(t.start_s + f64::from(duration));
                t.gravity = gravity;
                t.arc_scale = scale;
            }
            let total = t.end_s.map_or(0.0, |e| (e - t.start_s) as f32);
            let linear = if t.loading {
                0.0
            } else if total < 0.0001 {
                1.0
            } else {
                ((now - t.start_s) as f32 / total).clamp(0.0, 1.0)
            };
            let b = blend(seat, entering, linear);
            let lift = arc(t.gravity, t.arc_scale, total, b);
            // Turned towards the unit's facing, on the vehicle entering, the short way from the
            // facing it has now (`0x747a30`).
            let target = unwrap_yaw(t.facing, own_yaw);
            t.facing = start.yaw + (target - start.yaw) * b;
            (from.lerp(to, b) + Vec3::Y * lift, t.facing)
        };
        let pose = Transform {
            translation: pos,
            rotation: Quat::from_rotation_y(yaw),
            scale: own_global.scale(),
        };
        if benilla_assets::trace::enabled_for("vride") {
            let [x, y, z] = benilla_assets::coords::bevy_to_wow(pos);
            benilla_assets::trace::line(
                "vride",
                &format!(
                    "{entity} state={} pos={x:.3},{y:.3},{z:.3} yaw={yaw:.4}",
                    p.state
                ),
            );
        }
        match anchor {
            Some(&TransitAnchor(a)) => {
                commands.entity(a).insert(pose);
            }
            None => {
                let Ok(mut rig) = poses.get_mut(entity) else {
                    continue;
                };
                let a = commands
                    .spawn((
                        pose,
                        Visibility::default(),
                        RigFrame(entity),
                        TransitAnchorOf(entity),
                    ))
                    .id();
                crate::units::entities::mount::reseat_rig(&mut commands, &mut rig, a, false);
                commands.entity(entity).insert(TransitAnchor(a));
                // The enter's anims, or the exit's with its end.
                match pose_of(seat, p.state, flags2) {
                    Some(pose) => commands.entity(entity).insert(pose),
                    None => commands.entity(entity).remove::<SeatPose>(),
                };
            }
        }
    }
}

/// A free anchor whose passenger is gone, or moved off it, goes.
pub(super) fn sweep_transit_anchors(
    mut commands: Commands,
    anchors: Query<(Entity, &TransitAnchorOf)>,
    holders: Query<&TransitAnchor>,
) {
    for (anchor, &TransitAnchorOf(passenger)) in &anchors {
        if holders
            .get(passenger)
            .is_ok_and(|&TransitAnchor(a)| a == anchor)
        {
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
            enter_speed: 2.0,
            enter_min_duration: 0.5,
            enter_max_duration: 3.0,
            exit_speed: 4.0,
            ..Default::default()
        }
    }

    /// The length is the distance at the seat's speed within its limits; a missing maximum is
    /// 1.5 s.
    /// The vendors of a mammoth summoned far from where they spawned board at once, not over a
    /// 4586 yd arc; a seat within 150 yd keeps its motion.
    #[test]
    fn a_far_end_skips_the_motion() {
        assert!(skips_motion(Vec3::ZERO, Vec3::new(4586.0, 0.0, 0.0)));
        assert!(skips_motion(Vec3::ZERO, Vec3::new(150.1, 0.0, 0.0)));
        assert!(!skips_motion(Vec3::ZERO, Vec3::new(150.0, 0.0, 0.0)));
        assert!(!skips_motion(Vec3::ZERO, Vec3::new(5.66, 0.0, 0.0)));
    }

    #[test]
    fn the_motion_runs_at_the_seat_speed() {
        assert_eq!(motion(&seat(), true, 4.0, 0.0).0, 2.0);
        assert_eq!(motion(&seat(), true, 0.2, 0.0).0, 0.5, "the minimum");
        assert_eq!(motion(&seat(), true, 40.0, 0.0).0, 3.0, "the maximum");
        assert_eq!(
            motion(&seat(), false, 40.0, 0.0).0,
            1.5,
            "no exit maximum: 1.5 s"
        );
        assert_eq!(motion(&seat(), true, 0.0, 0.0).0, 0.0, "already there");
    }

    /// A zero gravity with a floor on the height takes 0.1, scaled up to the floor.
    #[test]
    fn the_arc_keeps_within_the_height_limits() {
        let s = VehicleSeatRec {
            enter_min_arc_height: 1.0,
            enter_max_arc_height: 2.0,
            ..seat()
        };
        let (duration, gravity, scale) = motion(&s, true, 4.0, 0.0);
        assert_eq!(gravity, 0.1);
        let peak = arc(gravity, scale, duration, 0.5);
        assert!((peak - 1.0).abs() < 1.0e-5, "the peak at the floor: {peak}");
        assert_eq!(arc(gravity, scale, duration, 0.0), 0.0);
        assert!(arc(gravity, scale, duration, 1.0).abs() < 1.0e-5);
    }

    #[test]
    fn the_blend_eases_by_the_seat_bits() {
        let mut s = seat();
        assert_eq!(blend(&s, true, 0.5), 0.5);
        s.flags = 0x20;
        assert_eq!(blend(&s, true, 0.5), 0.25);
        s.flags = 0x40;
        assert_eq!(blend(&s, true, 0.5), 0.75);
        s.flags = 0x60;
        assert!((blend(&s, true, 0.5) - 0.5).abs() < 1.0e-6);
        assert_eq!(blend(&s, false, 0.5), 0.5, "the exit's bits are others");
    }

    /// A vehicle driving off along the way takes its speed off the passenger's (`0x74a562`), and
    /// one as fast as it leaves the longest motion; an exit's speed is its own.
    #[test]
    fn the_enter_runs_after_a_moving_vehicle() {
        assert_eq!(motion(&seat(), true, 2.0, 1.0).0, 2.0);
        assert_eq!(motion(&seat(), true, 4.0, -2.0).0, 1.0, "driving up");
        assert_eq!(motion(&seat(), true, 2.0, 2.0).0, 3.0, "never caught up");
        assert_eq!(motion(&seat(), false, 4.0, 3.0).0, 1.0);
    }

    #[test]
    fn a_yaw_unwraps_within_half_a_turn() {
        assert!((unwrap_yaw(3.0, -3.0) - (-3.0 + std::f32::consts::TAU)).abs() < 1.0e-6);
        assert_eq!(unwrap_yaw(0.0, 1.0), 1.0);
    }
}
