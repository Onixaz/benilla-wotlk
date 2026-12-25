//! Writes the frame onto the driven body after the mover and [`super::gait`]: the transform and
//! `MovementState` any streamed unit carries, the landing report and the camera-pivot target.

use crate::creature_anim::move_flags::MoveFlags;
use bevy::prelude::*;

use super::{model_pivot_height, wrap_pi, BodyQuery, CameraPivot, Player};

/// Writes this frame onto the driven body and returns its camera-pivot target height;
/// `anim_flags` is [`super::gait::drive_body_heading`]'s result.
pub(super) fn drive(
    player: &mut Player,
    body: &mut BodyQuery,
    hard_landing: &mut MessageWriter<crate::creature_anim::HardLanding>,
    swimming: bool,
    move_flags_now: MoveFlags,
    anim_flags: MoveFlags,
    hard_landing_at: Option<(f32, bool)>,
) -> Option<f32> {
    // Scale is left alone: the renderer bakes the display scale in.
    let mut cam_pivot_target = None;
    if let Ok((entity, mut t, motion, pivot, _, store, _, _, twist, _, net_entity, height, cue)) =
        body.single_mut()
    {
        if let Some(found) = player.driven.repick.take() {
            if let Some(mut cue) = cue {
                cue.tell(found);
            }
        }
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
        // The reference picks the swim pivot preset off the camera target's own SWIMMING bit, read
        // from the pitch's word so the two agree on the frame the water starts.
        cam_pivot_target = pivot_target(
            pivot,
            net_entity,
            height,
            move_flags_now.intersects(crate::creature_anim::move_flags::SWIMMING),
        );
        if let Some(mut motion) = motion {
            // A swimmer's speed is the flag-scalar one whatever its pitch, a body's on the ground its
            // achieved horizontal one, already directional (run-back while backpedaling).
            motion.speed = if swimming {
                player.swim_stroke_speed
            } else {
                player.horiz_vel.length()
            };
            motion.base_speed = Some(player.driven.block.move_speed(false) as f32);
            motion.vertical_speed = player.vel_y;
            motion.air = Some(crate::creature_anim::AirState::of(&player.driven.block));
            motion.fall = player.fall;
            motion.flags = anim_flags;
            // The client copy as it stands now, which a call of this pass may have set (`0x6e2b5a`).
            motion.stand_state =
                player.committed_stand_state(store.map_or(0, |s| s.0.unit_stand_state()));
        }
        // The counter-twist gap: the aim's offset from the rendered body.
        if let Some(mut twist) = twist {
            twist.yaw_gap =
                twist_gap_override().unwrap_or_else(|| wrap_pi(player.face_yaw - player.model_yaw));
        }
    }
    cam_pivot_target
}

/// The camera pivot's target height: the model-local [`CameraPivot`] times the body's raw
/// `OBJECT_FIELD_SCALE_X`, not the eased render scale, clamped. `swimming` picks the preset as the
/// reference does (`cam+0x124`), lower by [`CameraPivot::swim_drop_local`];
/// [`super::camera::PivotGlide`] glides between presets. `None` until the model attaches: the
/// reference skips the camera update while the model is unresolved, so a display swap holds, then
/// glides once.
pub(super) fn pivot_target(
    pivot: Option<&CameraPivot>,
    net: Option<&crate::net::NetEntity>,
    height: Option<&crate::entities::CollisionHeight>,
    swimming: bool,
) -> Option<f32> {
    let player = net.is_some_and(|n| n.kind == benilla_protocol::EntityKind::Player);
    let ceiling = super::camera::pivot_ceiling(height.map(|h| h.0), player);
    pivot.map(|p| {
        super::camera::clamp_pivot(
            model_pivot_height(p, net.map_or(1.0, |n| n.scale), swimming),
            ceiling,
        )
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::creature_anim::{move_flags, MovementState};
    use crate::net::MoveEventCue;
    use bevy::ecs::system::RunSystemOnce;

    /// A runner a slope stops keeps its base speed (`0x987570`), and the frame's move event reaches
    /// its body once; the body takes the client copy of the stand state as it stands (`0x6e2b5a`).
    #[test]
    fn a_blocked_runner_keeps_its_base_speed_and_its_event_is_stamped_once() {
        let mut app = App::new();
        app.add_message::<crate::creature_anim::HardLanding>();
        let world = app.world_mut();
        let mut player = Player::default();
        player.driven.block.flags = move_flags::FORWARD.bits();
        player.driven.block.run_speed = 7.0;
        player.driven.repick.event(true);
        player.stand_pending = Some(1);
        world.insert_resource(player);
        let me = world
            .spawn((
                crate::net::Embodied,
                Transform::default(),
                MovementState::default(),
            ))
            .id();
        let frame = |world: &mut World| {
            world
                .run_system_once(
                    |mut player: ResMut<Player>,
                     mut body: BodyQuery,
                     mut landing: MessageWriter<crate::creature_anim::HardLanding>| {
                        let f = move_flags::FORWARD;
                        drive(&mut player, &mut body, &mut landing, false, f, f, None);
                    },
                )
                .unwrap();
            world.get::<MoveEventCue>(me).unwrap().0
        };
        let first = frame(world);
        assert_ne!(first, 0, "the event");
        assert_eq!(frame(world), first, "and no other");
        let motion = world.get::<MovementState>(me).unwrap();
        assert_eq!((motion.speed, motion.base_speed), (0.0, Some(7.0)));
        assert_eq!(motion.stand_state, 1);
    }
}
