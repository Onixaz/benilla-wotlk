//! Writes the frame onto the driven body after the mover and [`super::gait`]: the transform and
//! `MovementState` any streamed unit carries, and the landing report.

use crate::creature_anim::move_flags::MoveFlags;
use bevy::prelude::*;

use super::{wrap_pi, BodyQuery, Player};

/// Writes this frame onto the driven body; `anim_flags` is [`super::gait::drive_body_heading`]'s result.
pub(super) fn drive(
    player: &Player,
    body: &mut BodyQuery,
    hard_landing: &mut MessageWriter<crate::creature_anim::HardLanding>,
    swimming: bool,
    anim_flags: MoveFlags,
    hard_landing_at: Option<(f32, bool)>,
    stand_now: u8,
) {
    // Scale is left alone: the renderer bakes the display scale in.
    if let Ok((entity, mut t, motion, .., twist, _, _)) = body.single_mut() {
        t.translation = player.pos;
        // The active mover's own eased pitch and fly bank (`0x719b80`); the wire tail streams
        // the raw aim.
        t.rotation = crate::creature_anim::smoothed_swim_rotation(
            player.model_yaw,
            player.swim_body_pitch,
            player.swim_body_roll,
        );
        // The landing predictor plays a hard landing's grunt and dust this frame; the server's
        // `SMSG_ENVIRONMENTALDAMAGELOG` dust follows a round trip later, as in the reference.
        if let Some((descent, voiced)) = hard_landing_at {
            hard_landing.write(crate::creature_anim::HardLanding {
                entity,
                descent,
                voiced,
            });
        }
        if let Some(mut motion) = motion {
            // A swimmer strokes at the flag-scalar speed whatever its pitch; ground gaits take the
            // achieved horizontal speed, already directional (run-back while backpedaling).
            motion.speed = if swimming {
                player.swim_stroke_speed
            } else {
                player.horiz_vel.length()
            };
            motion.vertical_speed = player.vel_y;
            motion.fall = player.fall;
            motion.flags = anim_flags;
            motion.stand_state = stand_now;
        }
        // The counter-twist gap: the aim's offset from the rendered body.
        if let Some(mut twist) = twist {
            twist.yaw_gap =
                twist_gap_override().unwrap_or_else(|| wrap_pi(player.face_yaw - player.model_yaw));
        }
    }
}

/// `WOW_TWIST_GAP=<radians>` pins the counter-twist's yaw gap; the env is read once.
fn twist_gap_override() -> Option<f32> {
    static G: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *G.get_or_init(|| {
        std::env::var("WOW_TWIST_GAP")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
    })
}
