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
    // This frame's mouse turn: what the facing has over the one the block last wrote.
    let looked = player
        .driven
        .wrote
        .map_or(0.0, |(_, f)| player.face_yaw - f);
    player.pos = world;
    player.face_yaw = wrap_pi(player.face_yaw + dyaw);
    player.model_yaw = wrap_pi(player.model_yaw + dyaw);
    cam.yaw = wrap_pi(cam.yaw + dyaw);
    // The carry is the block's own frame moving, not a write from elsewhere; the mouse's turn on
    // top of it still is one, and goes into the block as its facing set. 12340 keeps the freelook
    // yaw in the rider's transport-relative frame (`0x601a70` re-bases it on vtable +0x38,
    // `0x6e6f60`, the block's own facing) and hands it on each frame as that facing
    // (`0x6023d0` -> `0x5fb260` -> `0x72ea50` -> `0x6ee3a0`, move event 0x13): a deck turn alone
    // sets nothing, a mouse turn sets the block's facing by the turn.
    let carried = (player.pos, player.face_yaw - looked);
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

    /// A mouse turn made on a deck stays a facing change for the block: the carry moves the
    /// written facing by the deck's turn alone.
    #[test]
    fn a_mouse_turn_on_a_turning_deck_still_reaches_the_block() {
        let (mut player, mut cam) = rider(0.5 + 0.3, 0.5);
        let boat = Transform::from_xyz(10.0, 0.0, 0.0).with_rotation(Quat::from_rotation_y(0.1));
        carry_by(&mut player, &mut cam, Some(&boat));
        let (pos, wrote) = player.driven.wrote.unwrap();
        assert!((player.face_yaw - 0.9).abs() < 1e-5, "{}", player.face_yaw);
        assert!((wrote - 0.6).abs() < 1e-5, "written {wrote}");
        assert_eq!(pos, player.pos);
        assert!(player.pos.distance(boat * Vec3::new(1.0, 2.0, 3.0)) < 1e-5);
    }

    /// With no mouse turn the carried facing is the written one: nothing reaches the block.
    #[test]
    fn a_still_rider_owes_no_facing_set() {
        let (mut player, mut cam) = rider(0.5, 0.5);
        let boat = Transform::from_rotation(Quat::from_rotation_y(-0.2));
        carry_by(&mut player, &mut cam, Some(&boat));
        assert_eq!(player.driven.wrote.unwrap().1, player.face_yaw);
    }

    /// A deck streamed out drops the ride.
    #[test]
    fn a_deck_gone_drops_the_ride() {
        let (mut player, mut cam) = rider(0.5, 0.5);
        carry_by(&mut player, &mut cam, None);
        assert!(player.ride.is_none());
    }
}
