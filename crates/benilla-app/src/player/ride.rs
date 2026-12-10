//! Riding a transport (boat, zeppelin, tram). [`carry`] recomposes the rider from the deck's pose
//! before any input integrates; [`update_attachment`] decides after the mover whether we are still
//! aboard, re-snapshots the deck-local pose and writes the `ride` trace tag.

use bevy::prelude::*;

use super::{wrap_pi, FlyCam, Player, PlayerRide, TransportQuery};

/// Recomposes the rider from the deck's this-frame pose.
pub(super) fn carry(player: &mut Player, cam: &mut FlyCam, transports: &TransportQuery) {
    // The transport tick runs on the Net→Input edge, so the deck pose is this frame's; a
    // streamed-out boat detaches into a fall. The yaw delta goes to aim, body and camera alike, on
    // top of this frame's mouse-look, as the reference's camera rides the transport-local rig: a
    // deck turn must reach neither the body chase, whose steps latch the turn-in-place shuffle,
    // nor `seat_camera`'s look-session gate.
    if let Some(ride) = player.ride.as_ref() {
        match transports.get(ride.entity) {
            Ok((boat, ..)) => {
                let world = boat.translation + boat.rotation * ride.local_pos;
                let yaw_now = boat.rotation.to_euler(EulerRot::YXZ).0;
                let mut dyaw = yaw_now - ride.boat_yaw;
                // `to_euler` wraps to (−π, π]; a boat crossing that seam reads as a ±2π hop.
                dyaw = (dyaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                    - std::f32::consts::PI;
                player.pos = world;
                player.face_yaw += dyaw;
                player.model_yaw = wrap_pi(player.model_yaw + dyaw);
                cam.yaw += dyaw;
                if let Some(r) = player.ride.as_mut() {
                    r.boat_yaw = yaw_now;
                }
            }
            Err(_) => player.ride = None,
        }
    }
}

/// Attaches or detaches against this frame's support, then re-snapshots the deck-local pose.
/// `ground` is the mover's resolved support ([`super::mover::Outcome::ground`]); `afloat` is a
/// swimming or flying step.
///
/// 12340 attaches only from ground support on a transport (the walk, land and hover paths). Every
/// clear goes through `0x6ec7b0`, which refuses it while the deck-local position is inside the
/// transport's hull volume ([`crate::transport::TransportHull`]): standing on world geometry, a
/// fall (`0x7618b0`) and a swim or flight step (`0x760b40`, which never attaches) each ask to
/// clear. So a passenger who takes off on the deck stays aboard, the hull static in their frame,
/// until they leave its volume.
pub(super) fn update_attachment(
    player: &mut Player,
    transports: &TransportQuery,
    child_of: &Query<&ChildOf>,
    ground: Option<Entity>,
    grounded: bool,
    afloat: bool,
) {
    let owning_transport = |mut e: Entity| {
        for _ in 0..4 {
            if let Ok((t, g, ..)) = transports.get(e) {
                return Some((e, t, g));
            }
            e = child_of.get(e).ok()?.parent();
        }
        None
    };
    // The feet against the ridden transport's hull; `None` for a hull not read (an M2 car), where
    // a fall keeps the ride and a swim, a flight or world ground drops it.
    let inside_hull = player
        .ride
        .as_ref()
        .and_then(|r| transports.get(r.entity).ok())
        .and_then(|(boat, _, _, hull)| {
            let local = boat.compute_affine().inverse().transform_point3(player.pos);
            hull?.contains(local)
        });
    let clear = |player: &mut Player, why: &str| {
        if player.ride.take().is_some() {
            info!("transport: deboard ({why})");
        }
    };
    if afloat {
        if inside_hull != Some(true) {
            clear(player, "swimming or flying outside its hull");
        }
    } else if grounded {
        match ground.and_then(owning_transport) {
            Some((entity, _, guid)) => {
                if player.ride.as_ref().map(|r| r.entity) != Some(entity) {
                    info!("transport: board {:#x} (support is its deck)", guid.0);
                }
                player.ride = Some(PlayerRide {
                    entity,
                    guid: guid.0,
                    local_pos: Vec3::ZERO, // filled by the snapshot just below
                    boat_yaw: 0.0,
                });
            }
            None if inside_hull != Some(true) => {
                clear(player, "support is world geometry outside its hull")
            }
            None => {}
        }
    } else if inside_hull == Some(false) {
        clear(player, "fell outside its hull");
    }
    let feet = player.pos;
    // The `ride` trace (`WOW_MOVE_TRACE_TAGS=ride`): the deck-relative path, which no other
    // instrument records, a line a frame while attached.
    if benilla_assets::trace::enabled_for("ride") {
        let boat_pose = player
            .ride
            .as_ref()
            .and_then(|r| transports.get(r.entity).ok())
            .map(|(t, _, aabb, _)| {
                (
                    t.translation,
                    t.rotation.to_euler(EulerRot::YXZ).0,
                    aabb.copied(),
                )
            });
        if let (Some(ride), Some((bpos, byaw, baabb))) = (player.ride.as_ref(), boat_pose) {
            let local = Quat::from_euler(EulerRot::YXZ, byaw, 0.0, 0.0)
                .inverse()
                .mul_vec3(feet - bpos);
            // The deck's broad-phase box, which the mover probes' candidate query tests, trails the
            // deck by a frame: avian refreshes it in `FixedPostUpdate`, before `tick_transports`
            // moves the deck in `Update`. A positive `gap` hides the deck from the down-probe.
            let aabb_col = match baabb {
                Some(a) => format!(
                    " | aabbY[{:8.2},{:8.2}] gap{:+7.2}",
                    a.min.y,
                    a.max.y,
                    a.min.y - feet.y,
                ),
                None => " | aabbY[  absent]".to_string(),
            };
            benilla_assets::trace::line(
                "ride",
                &format!(
                    "on {:#x} deck({:8.2},{:7.2},{:8.2}) yaw{:+.3} | feet({:8.2},{:7.2},{:8.2}) \
                     local({:7.2},{:6.2},{:7.2}) | grounded={} support={} vy={:+6.2}{}",
                    ride.guid,
                    bpos.x,
                    bpos.y,
                    bpos.z,
                    byaw,
                    feet.x,
                    feet.y,
                    feet.z,
                    local.x,
                    local.y,
                    local.z,
                    grounded as u8,
                    match ground.and_then(owning_transport) {
                        Some(_) => "deck",
                        None if ground.is_some() => "world",
                        None => "NONE",
                    },
                    player.vel_y,
                    aabb_col,
                ),
            );
        } else if !afloat {
            // Not riding: a line only when standing on a transport, a missed attach.
            if let Some((_, _, guid)) = ground.and_then(owning_transport) {
                benilla_assets::trace::line(
                    "ride",
                    &format!(
                        "OFF but standing on {:#x} at ({:8.2},{:7.2},{:8.2}) grounded={}",
                        guid.0, feet.x, feet.y, feet.z, grounded as u8
                    ),
                );
            }
        }
    }
    if let Some(ride) = player.ride.as_mut() {
        if let Ok((boat, ..)) = transports.get(ride.entity) {
            // The deck-local pose through the deck's inverse matrix, as boarding does (`0x4f47b0`).
            ride.local_pos = boat.compute_affine().inverse().transform_point3(feet);
            ride.boat_yaw = boat.rotation.to_euler(EulerRot::YXZ).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::transport::{Transport, TransportHull};

    /// A 10-yard cube hull about the deck origin, WoW axes: `|x|, |y|, |z| <= 5`.
    fn cube() -> Vec<[f32; 4]> {
        vec![
            [1.0, 0.0, 0.0, -5.0],
            [-1.0, 0.0, 0.0, -5.0],
            [0.0, 1.0, 0.0, -5.0],
            [0.0, -1.0, 0.0, -5.0],
            [0.0, 0.0, 1.0, -5.0],
            [0.0, 0.0, -1.0, -5.0],
        ]
    }

    /// Whether a rider at `feet` (Bevy, the deck at the origin) is still aboard after one step.
    fn kept(hull: Option<Vec<[f32; 4]>>, feet: Vec3, grounded: bool, afloat: bool) -> bool {
        let mut world = World::new();
        let boat = world
            .spawn((
                Transform::default(),
                crate::net::Guid(0xB0A7),
                Transport::parked(),
                TransportHull::of(hull),
            ))
            .id();
        let mut player = Player {
            pos: feet,
            ride: Some(PlayerRide {
                entity: boat,
                guid: 0xB0A7,
                local_pos: Vec3::ZERO,
                boat_yaw: 0.0,
            }),
            ..Default::default()
        };
        world
            .run_system_once(
                move |transports: TransportQuery, child_of: Query<&ChildOf>| {
                    update_attachment(&mut player, &transports, &child_of, None, grounded, afloat);
                    player.ride.is_some()
                },
            )
            .unwrap()
    }

    const INSIDE: Vec3 = Vec3::new(1.0, 2.0, -3.0);
    const OUTSIDE: Vec3 = Vec3::new(0.0, 9.0, 0.0);

    /// A take-off or a swim keeps the ride inside the hull and drops it outside.
    #[test]
    fn afloat_keeps_the_ride_only_inside_the_hull() {
        assert!(kept(Some(cube()), INSIDE, false, true));
        assert!(!kept(Some(cube()), OUTSIDE, false, true));
    }

    /// A fall keeps the ride inside the hull and drops it outside.
    #[test]
    fn a_fall_drops_the_ride_only_outside_the_hull() {
        assert!(kept(Some(cube()), INSIDE, false, false));
        assert!(!kept(Some(cube()), OUTSIDE, false, false));
    }

    /// World ground inside the hull is refused as a clear, as `0x6ec7b0` refuses it.
    #[test]
    fn world_ground_inside_the_hull_keeps_the_ride() {
        assert!(kept(Some(cube()), INSIDE, true, false));
        assert!(!kept(Some(cube()), OUTSIDE, true, false));
    }

    /// A WMO with no planes holds every point (`0x7aea10`); an unread hull keeps the old rule:
    /// a fall rides on, a swim or flight drops it.
    #[test]
    fn empty_and_unread_hulls() {
        assert!(kept(Some(Vec::new()), OUTSIDE, false, true));
        assert!(kept(None, OUTSIDE, false, false));
        assert!(!kept(None, INSIDE, false, true));
        assert!(!kept(None, INSIDE, true, false));
    }
}
