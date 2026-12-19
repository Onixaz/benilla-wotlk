//! Riding a transport (boat, zeppelin, tram). [`carry`] recomposes the rider from the deck's pose
//! before any input integrates; the block's transport ([`super::driven`]) says whether we are
//! aboard.

use bevy::prelude::*;

use super::{wrap_pi, FlyCam, Player, TransportQuery};

/// Recomposes the rider from the deck's this-frame pose.
pub(super) fn carry(player: &mut Player, cam: &mut FlyCam, transports: &TransportQuery) {
    let Some(ride) = player.ride.as_ref() else {
        return;
    };
    let boat = transports.get(ride.entity).ok().map(|(t, ..)| *t);
    carry_by(player, cam, boat.as_ref());
}

/// Carries the rider by `boat`, the deck's pose this frame; a deck streamed out (`None`) detaches
/// into a fall.
fn carry_by(player: &mut Player, cam: &mut FlyCam, boat: Option<&Transform>) {
    // The transport tick runs on the Net→Input edge, so the deck pose is this frame's. The yaw
    // delta goes to aim, body and camera alike, on top of this frame's mouse-look, as the
    // reference's camera rides the transport-local rig: a deck turn must reach neither the body
    // chase, whose steps latch the turn-in-place shuffle, nor `seat_camera`'s look-session gate.
    let Some(ride) = player.ride.as_mut() else {
        return;
    };
    let Some(boat) = boat else {
        player.ride = None;
        return;
    };
    let world = boat.translation + boat.rotation * ride.local_pos;
    let yaw_now = boat.rotation.to_euler(EulerRot::YXZ).0;
    // `to_euler` wraps to (−π, π]; a boat crossing that seam reads as a ±2π hop.
    let dyaw = (yaw_now - ride.boat_yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI;
    ride.boat_yaw = yaw_now;
    player.pos = world;
    player.face_yaw = wrap_pi(player.face_yaw + dyaw);
    player.model_yaw = wrap_pi(player.model_yaw + dyaw);
    cam.yaw = wrap_pi(cam.yaw + dyaw);
    // The carry is the block's own frame moving, not a write from elsewhere: a facing set is on
    // that frame already (`0x6ee3a0`), and a deck turn alone sets nothing.
    let carried = (player.pos, player.face_yaw);
    if let Some(w) = player.driven.wrote.as_mut() {
        *w = carried;
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::PlayerRide;
    use super::*;

    fn rider(face_yaw: f32, wrote_facing: f32) -> (Player, FlyCam) {
        let mut player = Player {
            face_yaw,
            ride: Some(PlayerRide {
                entity: Entity::PLACEHOLDER,
                guid: 0x1fc0_0000_0000_0012,
                local_pos: Vec3::new(1.0, 2.0, 3.0),
                boat_yaw: 0.0,
            }),
            ..default()
        };
        player.driven.wrote = Some((Vec3::ZERO, wrote_facing));
        let cam = FlyCam {
            yaw: face_yaw,
            pitch: 0.0,
            speed: 0.0,
        };
        (player, cam)
    }

    /// A mouse turn's facing set on a deck is queued on the deck's frame (`0x6ee3a0`), so the deck
    /// turning before the set runs carries it: the carry moves the facing and the written facing by
    /// the deck's turn alone, and queues nothing.
    #[test]
    fn a_set_on_a_turning_deck_is_on_the_decks_frame() {
        let (mut player, mut cam) = rider(0.5, 0.5);
        player.ride.as_mut().unwrap().boat_yaw = 0.2;
        player.queue_facing(0.8, 7);
        let boat = Transform::from_xyz(10.0, 0.0, 0.0).with_rotation(Quat::from_rotation_y(0.3));
        carry_by(&mut player, &mut cam, Some(&boat));
        let (pos, wrote) = player.driven.wrote.unwrap();
        assert!((player.face_yaw - 0.9).abs() < 1e-5, "{}", player.face_yaw);
        assert_eq!(wrote, player.face_yaw);
        assert_eq!(pos, player.pos);
        assert!(player.pos.distance(boat * Vec3::new(1.0, 2.0, 3.0)) < 1e-5);
        let queued = player.driven.queue.timed();
        assert!(
            matches!(queued[..], [(7, super::super::move_queue::MoveEvent::Facing(f))] if (f - 0.6).abs() < 1e-5),
            "{queued:?}"
        );
    }

    /// With no set the carried facing is the written one: nothing reaches the block.
    #[test]
    fn a_still_rider_owes_no_facing_set() {
        let (mut player, mut cam) = rider(0.5, 0.5);
        let boat = Transform::from_rotation(Quat::from_rotation_y(-0.2));
        carry_by(&mut player, &mut cam, Some(&boat));
        assert_eq!(player.driven.wrote.unwrap().1, player.face_yaw);
        assert!(player.driven.queue.is_empty());
    }

    /// A transport boarded before its arm keeps its rider: the carry finds it by its create's
    /// anchor, as 12340 rides the flagged object whatever its template (`0x74b3f0` at `0x6ec43d`).
    #[test]
    fn an_unarmed_transport_keeps_its_rider() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let boat = world
            .spawn((
                crate::net::Guid(0x1fc0_0000_0000_0012),
                Transform::from_xyz(10.0, 0.0, 0.0),
                crate::transport::TransportAnchor {
                    progress_ms: 0,
                    at: std::time::Instant::now(),
                },
            ))
            .id();
        let (mut player, mut cam) = rider(0.5, 0.5);
        player.ride.as_mut().unwrap().entity = boat;
        world.insert_resource(player);
        world
            .run_system_once(move |mut p: ResMut<Player>, t: TransportQuery| {
                carry(&mut p, &mut cam, &t);
            })
            .unwrap();
        let player = world.resource::<Player>();
        assert!(player.ride.is_some(), "kept aboard");
        assert_eq!(player.pos, Vec3::new(11.0, 2.0, 3.0));
    }

    /// A deck streamed out drops the ride.
    #[test]
    fn a_deck_gone_drops_the_ride() {
        let (mut player, mut cam) = rider(0.5, 0.5);
        carry_by(&mut player, &mut cam, None);
        assert!(player.ride.is_none());
    }
}
