//! A posed item's idle variations. The reference arms every model at load with variation −1, which
//! rolls one of the idle id's variations by frequency (`0x826e60` at `0x832cdf`) and marks the
//! state (`[state+0x4b] = 1` at `0x832d9a`, set only for variation −1, `0x832bc5`). At each end of
//! a looping sequence the time advance queues its completion (`0x82e790` at `0x8323dc`), and the
//! callback (`0x831fc0`, called at `0x832233`) rolls again (`0x8320f6`) when the state is so marked
//! and the id has more than one variation (`0x8320a2`-`0x8320b9`); the new variation starts at the
//! loop's end. A sequence that does not loop (flag bit 0, `0x832098`) is not rolled again.
//!
//! The load arm passes blend off (`0x8342e1`), so its pick starts at once. The loop-end roll passes
//! blend on (`0x832154`), so the reference crossfades from the variation that ended into the new
//! one over the new sequence's blend time (`0x826cf8`-`0x826d45`).
//!
//! The ranged weapon's Stand is armed the same way, with variation −1 and blend on, at the
//! un-nock reset and the bow arm of `$BWR` (`0x72b051`, `0x732eb9`), and its BowPull with
//! variation 0 (`0x756165`), which clears the mark: [`ItemIdleRoll::rearm`] and
//! [`ItemIdleRoll::hold`].

use bevy::prelude::*;

use benilla_assets::{AnimRng, ModelAnimations};
use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};

/// The idle arm of a posed item whose idle id has more than one variation; on the item root, beside
/// its [`AnimPlayer`] and [`ModelAnimations`].
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct ItemIdleRoll {
    /// The id the arm rolls variations of ([`ModelAnimations::idle_clip`]'s).
    pub(crate) anim_id: u16,
    /// `Time::elapsed_secs` of the arm: the spawn, when the reference's load arm rolls the first
    /// one, or a ranged weapon's Stand re-arm.
    pub(crate) armed_at: f32,
    /// Whether the pending arm blends (a re-arm) or starts at once (the load arm).
    blend_in: bool,
    /// Whether another clip holds the player, armed with a fixed variation: no rolls until the
    /// next [`Self::rearm`].
    held: bool,
    /// The variation playing, `None` until the next roll.
    pub(crate) armed: Option<ArmedVariation>,
}

impl ItemIdleRoll {
    pub(crate) fn new(anim_id: u16, spawned_at: f32) -> Self {
        Self {
            anim_id,
            armed_at: spawned_at,
            blend_in: false,
            held: false,
            armed: None,
        }
    }

    /// Arm the id again at `now` with variation −1 and blend on, as a ranged weapon's Stand re-arms:
    /// the next [`roll_item_idle`], later this frame, rolls a variation and fades into it.
    pub(crate) fn rearm(&mut self, now: f32) {
        self.armed_at = now;
        self.blend_in = true;
        self.held = false;
        self.armed = None;
    }

    /// Another clip took the player with a fixed variation (the ranged weapon's BowPull or
    /// BowRelease, which stop what plays): no rolls and no fade until the next [`Self::rearm`].
    pub(crate) fn hold(&mut self) {
        self.held = true;
        self.armed = None;
    }
}

/// One rolled variation: its clip index into [`ModelAnimations::clips`], where it started on the
/// shared clock, its length and whether it loops.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ArmedVariation {
    pub(crate) clip: u16,
    pub(crate) start: f32,
    pub(crate) duration: f32,
    pub(crate) looping: bool,
}

impl ArmedVariation {
    /// Whether the variation has looped once by `now`, so its completion rolls again.
    fn ended(&self, now: f32) -> bool {
        self.looping && self.duration > 0.0 && now - self.start >= self.duration
    }
}

/// Roll the first variation of each newly armed item, and a new one wherever the playing one has
/// reached its end, through [`AnimPlayer::arm_bone`] (`0x826c40`), which owns the outgoing blend
/// slot, smoothstep weight, and `> 0.5` refusal. Runs in the scene's time advance, after the
/// ranged weapon's arms and before the poses are evaluated.
pub(crate) fn roll_item_idle(
    time: Res<Time>,
    mut rng: ResMut<AnimRng>,
    mut items: Query<(&mut ItemIdleRoll, &ModelAnimations, &mut AnimPlayer)>,
) {
    let now = time.elapsed_secs();
    for (mut roll, anims, mut player) in &mut items {
        roll.roll(now, &mut rng, anims, &mut player);
    }
}

impl ItemIdleRoll {
    /// [`roll_item_idle`]'s step for one item at `now`; a booth bake also takes it at once, so its
    /// first image poses the variation the arm rolled.
    pub(crate) fn roll(
        &mut self,
        now: f32,
        rng: &mut AnimRng,
        anims: &ModelAnimations,
        player: &mut AnimPlayer,
    ) {
        if self.held {
            return;
        }
        let (mut start, blend_on) = match self.armed {
            None => (self.armed_at, self.blend_in),
            Some(a) if a.ended(now) => (a.start + a.duration, true),
            Some(_) => return,
        };
        let now_ms = (f64::from(now) * 1000.0).round() as i64;
        // Loop-end variation re-arms run inside the callback walk (`0x831fc0`), so no +1 ms shift.
        let clock = AnimClock::in_walk(now_ms, now_ms);
        let mut armed = None;
        // A frame longer than a variation passes several ends, each with its own roll and its own
        // pass through the blend. Bounded, so a long stall costs a few rolls, not one per loop.
        for _ in 0..64 {
            let Some(clip_idx) = anims.pick_variation_index(self.anim_id, rng.draw()) else {
                break;
            };
            let clip = &anims.clips[clip_idx as usize];
            let next = ArmedVariation {
                clip: clip_idx,
                start,
                duration: clip.duration,
                looping: clip.looping,
            };
            let overshoot_ms = if next.ended(now) {
                0
            } else {
                ((f64::from(now - start)) * 1000.0).round().max(0.0) as i32
            };
            player.arm_bone(
                0,
                clip_idx,
                clip,
                ArmParams {
                    requested_id: Some(self.anim_id),
                    time_ms: overshoot_ms,
                    blend: blend_on,
                    auto_vary: true,
                    ..ArmParams::default()
                },
                &clock,
            );
            armed = Some(next);
            if !next.ended(now) {
                break;
            }
            start += next.duration;
        }
        let Some(mut next) = armed else {
            // No clip for the id (never at spawn, which counts its variations): the player keeps
            // what it plays, and a still entry asks no more.
            self.armed = Some(ArmedVariation {
                clip: 0,
                start: now,
                duration: 0.0,
                looping: false,
            });
            return;
        };
        if next.ended(now) {
            // The bound ran out: carry on from the last end before `now`.
            next.start = now - (now - next.start).rem_euclid(next.duration);
            if let Some(clip) = anims.clip(next.clip) {
                let overshoot_ms = ((f64::from(now - next.start)) * 1000.0).round().max(0.0) as i32;
                player.arm_bone(
                    0,
                    next.clip,
                    clip,
                    ArmParams {
                        requested_id: Some(self.anim_id),
                        time_ms: overshoot_ms,
                        blend: blend_on,
                        auto_vary: true,
                        ..ArmParams::default()
                    },
                    &clock,
                );
            }
        }
        self.armed = Some(next);
        self.blend_in = false;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use benilla_assets::{AnimClip, AnimRng, ModelAnimations};
    use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};

    use super::{roll_item_idle, ItemIdleRoll};

    /// Two Stand variations of equal frequency, 1 s and 0.5 s long, at clips 0 and 1, looping or
    /// not.
    fn two_stands(looping: bool) -> ModelAnimations {
        two_stands_blending(looping, 0.0)
    }

    /// [`two_stands`] with `blend` seconds of blend time on each.
    fn two_stands_blending(looping: bool, blend: f32) -> ModelAnimations {
        let clip = |i: usize, duration: f32| AnimClip {
            anim_id: 0,
            seq_index: i,
            looping,
            duration,
            move_speed: 0.0,
            blend_time: blend,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0x4000,
            replay: (0, 0),
            poses_bones: true,
        };
        ModelAnimations {
            clips: vec![clip(0, 1.0), clip(1, 0.5)],
            playable_animation_lookup: Vec::new(),
            animation_lookup: vec![0],
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// The clip index the player plays on bone 0 and its seek time.
    fn playing(world: &mut World, item: Entity) -> (u16, f32) {
        let now_ms = (world.resource::<Time>().elapsed_secs_f64() * 1000.0).round() as i64;
        let player = world.get::<AnimPlayer>(item).unwrap();
        let b = player.bone(0).expect("the item plays a clip");
        assert!(
            b.outgoing.clip.is_none() || b.raw_blend_weight(now_ms) == 0.0,
            "one clip at a time: a roll snaps"
        );
        (
            b.current.clip.expect("current clip"),
            b.current.sample_time_secs(now_ms),
        )
    }

    fn run_at(world: &mut World, secs: f32) {
        world
            .resource_mut::<Time>()
            .advance_to(Duration::from_secs_f32(secs));
        world.run_system_once(roll_item_idle).unwrap();
    }

    /// The arm rolls a variation by frequency, as 12340's load arm does with variation −1
    /// (`0x826e60` at `0x832cdf`), from the spawn; each end of the loop rolls again, the new one
    /// starting at that end (`0x831fc0`, `0x8320f6`). The rolls are the same draws that
    /// `pick_variation` walks, in order.
    #[test]
    fn a_posed_items_idle_rolls_a_variation_at_the_arm_and_at_each_loops_end() {
        let anims = two_stands(true);
        let mut expect = AnimRng::default();
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let item = world
            .spawn((
                ItemIdleRoll::new(0, 0.25),
                anims.clone(),
                AnimPlayer::default(),
            ))
            .id();

        run_at(&mut world, 0.4);
        let first_idx = anims.pick_variation_index(0, expect.draw()).unwrap();
        let first = &anims.clips[first_idx as usize];
        let (clip_idx, seek) = playing(&mut world, item);
        assert_eq!(clip_idx, first_idx, "the arm plays the rolled variation");
        assert!(
            (seek - 0.15).abs() < 1e-3,
            "…from the spawn, its arm: {seek}"
        );

        // Before its end, nothing is rolled.
        run_at(&mut world, 0.25 + first.duration - 0.01);
        assert_eq!(playing(&mut world, item).0, first_idx);

        // Past its end: one roll, starting at the end.
        let end = 0.25 + first.duration;
        run_at(&mut world, end + 0.1);
        let second_idx = anims.pick_variation_index(0, expect.draw()).unwrap();
        let (clip_idx, seek) = playing(&mut world, item);
        assert_eq!(clip_idx, second_idx, "the loop's end rolls again");
        assert!((seek - 0.1).abs() < 1e-3, "…from that end: {seek}");
        let armed = world.get::<ItemIdleRoll>(item).unwrap().armed.unwrap();
        assert!((armed.start - end).abs() < 1e-5);
    }

    /// The weights the player gives each playing clip on bone 0.
    fn weights(world: &mut World, item: Entity) -> Vec<(u16, f32)> {
        let now_ms = (world.resource::<Time>().elapsed_secs_f64() * 1000.0).round() as i64;
        let player = world.get::<AnimPlayer>(item).unwrap();
        let Some(b) = player.bone(0) else {
            return Vec::new();
        };
        let w_out = b.raw_blend_weight(now_ms);
        let mut w = Vec::new();
        if let Some(cur) = b.current.clip {
            w.push((cur, 1.0 - w_out));
        }
        if let Some(out) = b.outgoing.clip.filter(|_| w_out > 0.0) {
            w.push((out, w_out));
        }
        w.sort_by_key(|(c, _)| *c);
        w
    }

    /// The default stream's first two draws (41, 18467) pick the first and then the second of two
    /// equal variations. The load arm starts the first at once (blend off, `0x8342e1`); the
    /// loop-end roll arms the second with blend on (`0x832154`), so the first fades out over the
    /// second's blend time on `smoothstep` (`0x826cf8`-`0x826d45`, `0x82f71e`-`0x82f76b`): weight 1
    /// at the roll, ½ halfway, then gone.
    #[test]
    fn a_loop_end_roll_fades_into_the_new_variation_over_its_blend_time() {
        let anims = two_stands_blending(true, 0.15);
        let (first, second) = (0u16, 1u16);
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let item = world
            .spawn((ItemIdleRoll::new(0, 0.0), anims, AnimPlayer::default()))
            .id();

        run_at(&mut world, 0.1);
        assert_eq!(weights(&mut world, item), [(first, 1.0)], "the arm snaps");

        run_at(&mut world, 1.05);
        let w = weights(&mut world, item);
        assert_eq!(w, [(first, 1.0), (second, 0.0)], "the roll starts the fade");
        let seek = world
            .get::<AnimPlayer>(item)
            .unwrap()
            .bone(0)
            .unwrap()
            .current
            .sample_time_secs(1050);
        assert!(
            (seek - 0.05).abs() < 1e-3,
            "…the new one from the loop's end: {seek}"
        );

        run_at(&mut world, 1.125);
        let w = weights(&mut world, item);
        assert!(
            w.len() == 2 && (w[0].1 - 0.5).abs() < 1e-4 && (w[1].1 - 0.5).abs() < 1e-4,
            "halfway the two weigh the same: {w:?}"
        );

        run_at(&mut world, 1.21);
        assert_eq!(
            weights(&mut world, item),
            [(second, 1.0)],
            "the fade is over"
        );
    }

    /// With no blend time the loop-end roll snaps, as `0x826c40` does with a zero `blendTime`.
    #[test]
    fn a_roll_with_no_blend_time_snaps() {
        let anims = two_stands(true);
        let second = 1u16;
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let item = world
            .spawn((ItemIdleRoll::new(0, 0.0), anims, AnimPlayer::default()))
            .id();
        run_at(&mut world, 0.1);
        run_at(&mut world, 1.05);
        assert_eq!(weights(&mut world, item), [(second, 1.0)]);
    }

    /// A held roll (the ranged weapon's BowPull) rolls nothing; a re-arm (its Stand) rolls the same
    /// frame with blend on, fading out of what the other arm left playing.
    #[test]
    fn a_held_roll_waits_and_a_rearm_fades_out_of_the_other_clip() {
        let mut anims = two_stands_blending(true, 0.15);
        let pull_clip = AnimClip {
            anim_id: 160,
            seq_index: 2,
            looping: false,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
        };
        anims.clips.push(pull_clip.clone());
        let first = 0u16;
        let pull = 2u16;
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let mut roll = ItemIdleRoll::new(0, 0.0);
        roll.hold();
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            pull,
            &pull_clip,
            ArmParams::default(),
            &AnimClock::default(),
        );
        let item = world.spawn((roll, anims, player)).id();

        run_at(&mut world, 3.0);
        assert_eq!(weights(&mut world, item), [(pull, 1.0)], "held: no roll");

        world.get_mut::<ItemIdleRoll>(item).unwrap().rearm(3.0);
        run_at(&mut world, 3.0);
        assert_eq!(
            weights(&mut world, item),
            [(first, 0.0), (pull, 1.0)],
            "the re-arm rolls and starts to fade"
        );
        run_at(&mut world, 3.2);
        assert_eq!(weights(&mut world, item), [(first, 1.0)]);
    }

    /// A variation that doesn't loop is not rolled again at its end (`0x832098`).
    #[test]
    fn a_clamped_idle_is_rolled_only_at_the_arm() {
        let anims = two_stands(false);
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let item = world
            .spawn((ItemIdleRoll::new(0, 0.0), anims, AnimPlayer::default()))
            .id();
        run_at(&mut world, 0.1);
        let armed = world.get::<ItemIdleRoll>(item).unwrap().armed;
        run_at(&mut world, 5.0);
        assert_eq!(
            world.get::<ItemIdleRoll>(item).unwrap().armed,
            armed,
            "no roll past the end of a clamped sequence"
        );
    }
}
