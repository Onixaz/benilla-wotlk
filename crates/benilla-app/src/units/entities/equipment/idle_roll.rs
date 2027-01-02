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
/// its [`AnimPlayer`] and [`ModelAnimations`]. A model pane's unit takes it for its Stand too, which
/// the pane arms with variation −1 (`0x59768f`;
/// [`crate::units::entities::frame_scene::arm_frame_units`]).
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct ItemIdleRoll {
    /// The id the arm rolls variations of ([`ModelAnimations::idle_clip`]'s).
    pub(crate) anim_id: u16,
    /// The arm the next roll makes; `None` once a variation plays, whose loop ends roll again, or
    /// while another clip holds the player.
    pending: Option<PendingArm>,
}

/// A variation −1 arm due at the next roll.
#[derive(Debug, Clone, Copy)]
struct PendingArm {
    /// The scene clock of the call that asked for it, which its sequence runs from.
    clock: AnimClock,
    /// Whether it fades out of what plays (a re-arm) or starts at once (the load arm).
    blend: bool,
}

impl ItemIdleRoll {
    /// The load arm at `clock`, blend off (`0x8342e1`).
    pub(crate) fn new(anim_id: u16, clock: AnimClock) -> Self {
        Self {
            anim_id,
            pending: Some(PendingArm {
                clock,
                blend: false,
            }),
        }
    }

    /// An id whose variation −1 arm its caller has made: only the loop ends are left to roll.
    pub(crate) fn armed(anim_id: u16) -> Self {
        Self {
            anim_id,
            pending: None,
        }
    }

    /// Arm the id again at `clock` with variation −1 and blend on, as a ranged weapon's Stand
    /// re-arms: the next [`roll_item_idle`], later this frame, rolls a variation and fades into it.
    pub(crate) fn rearm(&mut self, clock: AnimClock) {
        self.pending = Some(PendingArm { clock, blend: true });
    }

    /// Another clip took the player with a fixed variation (the ranged weapon's BowPull or
    /// BowRelease, which stop what plays): no arm is due, and that clip's own arm cleared the mark
    /// the loop-end roll reads, until the next [`Self::rearm`].
    pub(crate) fn hold(&mut self) {
        self.pending = None;
    }

    /// Goes on at `now_ms` from where a model frame's scene stood at `since_ms`
    /// ([`crate::ui_host::portrait::resume_frame_scene`]): a due arm asked for before the stop moves on by
    /// the span, one asked for while it stood opens now.
    pub(crate) fn resume_clock(&mut self, since_ms: i64, now_ms: i64) {
        if let Some(due) = &mut self.pending {
            let shift = now_ms - due.clock.now_ms.max(since_ms);
            due.clock.now_ms += shift;
            due.clock.prev_ms += shift;
        }
    }

    /// Make the arm that is due, if any: roll a variation by frequency (`0x826e60` at `0x832cdf`),
    /// then its replay count (`0x826b21`), and mark the slot for the loop-end rolls (`0x832d9a`),
    /// which draw the same two. A booth bake also takes it at once,
    /// so its first image poses the variation the arm rolled.
    pub(crate) fn arm_due(
        &mut self,
        rng: &mut AnimRng,
        anims: &ModelAnimations,
        player: &mut AnimPlayer,
    ) -> bool {
        let Some(due) = self.pending.take() else {
            return false;
        };
        let Some(clip_idx) = anims.pick_variation_index(self.anim_id, rng.draw()) else {
            return true;
        };
        let clip = &anims.clips[usize::from(clip_idx)];
        let replay = rng.replay_count(clip.replay);
        player.arm_bone(
            0,
            clip_idx,
            clip,
            ArmParams {
                requested_id: Some(self.anim_id),
                blend: due.blend,
                auto_vary: true,
                replay,
                ..ArmParams::default()
            },
            &due.clock,
        );
        true
    }
}

/// Arm the first variation of each newly armed item, and roll a new one at each loop end inside
/// the frame's step, on the player's own callback walk (`0x832260`), which starts it at that end
/// and fades into it. Runs in the scene's time advance, after the ranged weapon's arms and before
/// the poses are evaluated.
pub(crate) fn roll_item_idle(
    time: Res<Time>,
    clock: Option<Res<AnimClock>>,
    mut rng: ResMut<AnimRng>,
    // A model frame's scene that stands has no time advance, so no loop ends to roll at
    // (`0x81c9c0` only at its shown frame's update, `0x960313`).
    mut items: Query<
        (&mut ItemIdleRoll, &ModelAnimations, &mut AnimPlayer),
        Without<benilla_world::rig_anim::SceneStopped>,
    >,
) {
    let clock = clock.map_or_else(|| AnimClock::from_time(&time), |c| *c);
    for (mut roll, anims, mut player) in &mut items {
        let armed = roll.pending.is_some() && roll.arm_due(&mut rng, anims, &mut player);
        if !armed {
            player.walk_callbacks(
                anims,
                clock.now_ms,
                clock.dt_ms,
                false,
                |_| {},
                |p, comp, walk| p.default_variation_rearm(comp, anims, &mut rng, walk),
            );
        }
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
            outgoing_clamps: false,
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
        let now_ms = world.resource::<Time>().elapsed().as_millis() as i64;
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

    fn run_at(world: &mut World, ms: u64) {
        world
            .resource_mut::<Time>()
            .advance_to(Duration::from_millis(ms));
        world.run_system_once(roll_item_idle).unwrap();
    }

    /// The arm rolls a variation by frequency, as 12340's load arm does with variation −1
    /// (`0x826e60` at `0x832cdf`), from the spawn; each end of the loop rolls again, the new one
    /// starting at that end (`0x831fc0`, `0x8320f6`). The rolls are the same draws that
    /// `pick_variation` walks, in order, each arm's replay count drawn between (`0x826b21`).
    #[test]
    fn a_posed_items_idle_rolls_a_variation_at_the_arm_and_at_each_loops_end() {
        let anims = two_stands(true);
        let mut expect = AnimRng::default();
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let item = world
            .spawn((
                ItemIdleRoll::new(0, AnimClock::at(250)),
                anims.clone(),
                AnimPlayer::default(),
            ))
            .id();

        run_at(&mut world, 400);
        let first_idx = anims.pick_variation_index(0, expect.draw()).unwrap();
        let first = &anims.clips[first_idx as usize];
        expect.replay_count(first.replay);
        let (clip_idx, seek) = playing(&mut world, item);
        assert_eq!(clip_idx, first_idx, "the arm plays the rolled variation");
        assert!(
            (seek - 0.149).abs() < 1e-6,
            "…from the millisecond past its arm (`0x826bde`): {seek}"
        );

        // Before its end, nothing is rolled.
        let end = 250 + u64::from(first.duration_ms());
        run_at(&mut world, end - 10);
        assert_eq!(playing(&mut world, item).0, first_idx);

        // Past its end: one roll, starting at the end.
        run_at(&mut world, end + 100);
        let second_idx = anims.pick_variation_index(0, expect.draw()).unwrap();
        let (clip_idx, seek) = playing(&mut world, item);
        assert_eq!(clip_idx, second_idx, "the loop's end rolls again");
        assert!((seek - 0.1).abs() < 1e-6, "…from that end: {seek}");
        let root = world.get::<AnimPlayer>(item).unwrap().root().unwrap();
        assert_eq!(root.current.start_ms, end as i64);
    }

    /// A hidden pane's Stand rolls nothing while its scene stands, and, shown again, rolls at the
    /// end of the loop it went on with: the pane's scene has no time advance while hidden
    /// (`0x81c9c0` only at its shown frame's update, `0x960313`; hidden, `0x491871`), so no loop
    /// end passes (`0x82e790` at `0x8323dc`) and no roll draws.
    #[test]
    fn a_hidden_panes_stand_rolls_nothing_while_its_scene_stands() {
        use benilla_world::rig_anim::{resume_scene, stop_scene};
        let anims = two_stands(true);
        let mut expect = AnimRng::default();
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let item = world
            .spawn((
                ItemIdleRoll::new(0, AnimClock::at(250)),
                anims.clone(),
                AnimPlayer::default(),
            ))
            .id();
        run_at(&mut world, 400);
        let first_idx = anims.pick_variation_index(0, expect.draw()).unwrap();
        let first = &anims.clips[first_idx as usize];
        expect.replay_count(first.replay);
        let end = 250 + u64::from(first.duration_ms());
        // Hidden 50 ms before the loop's end, for ten loops' worth.
        run_at(&mut world, end - 50);
        let stood = playing(&mut world, item).1;
        let stood_end = world
            .get::<AnimPlayer>(item)
            .and_then(|p| p.root())
            .map(|r| r.current.end_ms)
            .unwrap();
        stop_scene(&mut world, &[item]);
        for k in 1..=10 {
            run_at(&mut world, end - 50 + k * 1000);
        }
        assert_eq!(
            *world.resource::<AnimRng>(),
            expect,
            "no loop end passed while it stood: no draw"
        );
        assert_eq!(playing(&mut world, item).0, first_idx);
        // Shown again at 20 s: 50 ms to the end it stood before.
        world
            .resource_mut::<Time>()
            .advance_to(Duration::from_millis(20_000));
        resume_scene(&mut world, &[item]);
        run_at(&mut world, 20_000);
        let (clip_idx, seek) = playing(&mut world, item);
        assert_eq!(clip_idx, first_idx);
        assert_eq!(seek, stood, "it goes on from where it stood");
        run_at(&mut world, 20_100);
        let second_idx = anims.pick_variation_index(0, expect.draw()).unwrap();
        assert_eq!(playing(&mut world, item).0, second_idx, "the end rolls");
        let root = world.get::<AnimPlayer>(item).unwrap().root().unwrap();
        assert_eq!(
            root.current.start_ms,
            stood_end - 1 + 20_000 - (end as i64 - 50),
            "at the loop's last millisecond it stood before (`0x832384`), moved on by the span it stood"
        );
    }

    /// A Stand arm due when the scene stood opens when it goes on, moved on by the span it stood;
    /// one asked for while it stood was asked for at the standing time, so it opens now.
    #[test]
    fn a_due_stand_arm_goes_on_with_its_scene() {
        let anims = two_stands(true);
        let start = |ask: i64| {
            let mut roll = ItemIdleRoll::new(0, AnimClock::at(ask));
            roll.resume_clock(2_000, 7_000);
            let mut player = AnimPlayer::default();
            let mut rng = AnimRng::default();
            assert!(roll.arm_due(&mut rng, &anims, &mut player));
            player.root().unwrap().current.start_ms
        };
        let opens = |ask: i64| {
            let mut player = AnimPlayer::default();
            ItemIdleRoll::new(0, AnimClock::at(ask)).arm_due(
                &mut AnimRng::default(),
                &anims,
                &mut player,
            );
            player.root().unwrap().current.start_ms
        };
        assert_eq!(
            start(1_000),
            opens(6_000),
            "asked before: on by the 5 s it stood"
        );
        assert_eq!(
            start(3_000),
            opens(7_000),
            "asked while it stood: it opens now"
        );
    }

    /// The weights the player gives each playing clip on bone 0.
    fn weights(world: &mut World, item: Entity) -> Vec<(u16, f32)> {
        let now_ms = world.resource::<Time>().elapsed().as_millis() as i64;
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

    /// The stream past one arm's two draws, from where [`two_stands`]' next two arms roll the first
    /// variation, then the second.
    fn first_then_second() -> AnimRng {
        let mut rng = AnimRng::default();
        rng.draw();
        rng.replay_count((0, 0));
        rng
    }

    /// The two arms of [`first_then_second`] roll the first and then the second of two equal
    /// variations. The load arm starts the first at once (blend off, `0x8342e1`); the
    /// loop-end roll arms the second with blend on (`0x832154`), so the first fades out over the
    /// second's blend time on `smoothstep` (`0x826cf8`-`0x826d45`, `0x82f71e`-`0x82f76b`): weight 1
    /// at the roll, ½ halfway, then gone.
    #[test]
    fn a_loop_end_roll_fades_into_the_new_variation_over_its_blend_time() {
        let anims = two_stands_blending(true, 0.15);
        let (first, second) = (0u16, 1u16);
        let mut world = World::new();
        world.init_resource::<Time>();
        world.insert_resource(first_then_second());
        let item = world
            .spawn((
                ItemIdleRoll::new(0, AnimClock::at(0)),
                anims,
                AnimPlayer::default(),
            ))
            .id();

        run_at(&mut world, 100);
        assert_eq!(weights(&mut world, item), [(first, 1.0)], "the arm snaps");

        run_at(&mut world, 1050);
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

        run_at(&mut world, 1125);
        let w = weights(&mut world, item);
        assert!(
            w.len() == 2 && (w[0].1 - 0.5).abs() < 1e-4 && (w[1].1 - 0.5).abs() < 1e-4,
            "halfway the two weigh the same: {w:?}"
        );

        run_at(&mut world, 1210);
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
        world.insert_resource(first_then_second());
        let item = world
            .spawn((
                ItemIdleRoll::new(0, AnimClock::at(0)),
                anims,
                AnimPlayer::default(),
            ))
            .id();
        run_at(&mut world, 100);
        run_at(&mut world, 1050);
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
            outgoing_clamps: false,
        };
        anims.clips.push(pull_clip.clone());
        let first = 0u16;
        let pull = 2u16;
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let mut roll = ItemIdleRoll::new(0, AnimClock::at(0));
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

        run_at(&mut world, 3000);
        assert_eq!(weights(&mut world, item), [(pull, 1.0)], "held: no roll");

        world
            .get_mut::<ItemIdleRoll>(item)
            .unwrap()
            .rearm(AnimClock::in_walk(3000, 3000));
        run_at(&mut world, 3000);
        assert_eq!(
            weights(&mut world, item),
            [(first, 0.0), (pull, 1.0)],
            "the re-arm rolls and starts to fade"
        );
        run_at(&mut world, 3200);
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
            .spawn((
                ItemIdleRoll::new(0, AnimClock::at(0)),
                anims,
                AnimPlayer::default(),
            ))
            .id();
        run_at(&mut world, 100);
        let slot = |world: &World| {
            let current = world.get::<AnimPlayer>(item).unwrap().root()?.current;
            Some((current.clip, current.start_ms))
        };
        let armed = slot(&world);
        run_at(&mut world, 5000);
        assert_eq!(
            slot(&world),
            armed,
            "no roll past the end of a clamped sequence"
        );
    }
}
