//! The per-hand weapon-grip finger overlay (`0x4e7700`, `0x4e7750`).

use benilla_assets::ModelAnimations;
use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};
use bevy::prelude::*;

use super::super::HandGrip;

/// `AnimationData.dbc` id for `HandsClosed` (`0x4e7700`).
const HANDS_CLOSED: u16 = 15;

/// Curls a hand's fingers (`HandsClosed` on each finger key-bone) while a weapon occupies its
/// attach point (`0x4e7700` right, `0x4e7750` left). Runs after [`super::drive_animations`].
pub(in super::super) fn drive_hand_grip(
    time: Res<Time>,
    anim_clock: Option<Res<AnimClock>>,
    mut units: Query<(&HandGrip, &ModelAnimations, &mut AnimPlayer)>,
) {
    let clock = anim_clock.map_or_else(|| AnimClock::from_time(&time), |c| *c);
    for (grip, anims, mut player) in &mut units {
        let Some(clip_idx) = anims.find_index(HANDS_CLOSED) else {
            continue;
        };
        let clip = &anims.clips[clip_idx as usize];
        for (hand, want) in [(0usize, grip.right), (1, grip.left)] {
            for &bone in &anims.pose.finger_bones[hand] {
                let armed = player.bone_clip(bone) == Some(clip_idx);
                match (want, armed) {
                    (true, false) => {
                        player.arm_bone(
                            bone,
                            clip_idx,
                            clip,
                            ArmParams {
                                requested_id: Some(HANDS_CLOSED),
                                blend: false,
                                looping: Some(true),
                                ..ArmParams::default()
                            },
                            &clock,
                        );
                    }
                    (false, true) => {
                        player.clear_bone(bone, false, true, &clock);
                    }
                    _ => {}
                }
            }
        }
    }
}
