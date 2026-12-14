//! Riding a transport (boat, zeppelin, tram). [`carry`] recomposes the rider from the deck's pose
//! before any input integrates; the block's transport ([`super::driven`]) says whether we are
//! aboard.

use bevy::prelude::*;

use super::{wrap_pi, FlyCam, Player, TransportQuery};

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
