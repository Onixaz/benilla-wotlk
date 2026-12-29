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
//! one over the new sequence's blend time ([`SequenceFade`], `0x826cf8`-`0x826d45`).
//!
//! The ranged weapon's Stand is armed the same way, with variation −1 and blend on, at the
//! un-nock reset and the bow arm of `$BWR` (`0x72b051`, `0x732eb9`), and its BowPull with
//! variation 0 (`0x756165`), which clears the mark: [`ItemIdleRoll::rearm`] and
//! [`ItemIdleRoll::hold`].

use bevy::animation::graph::AnimationNodeIndex;
use bevy::prelude::*;

use benilla_assets::{AnimRng, ModelAnimations};
use benilla_world::doodad_anim::SequenceFade;

/// The idle arm of a posed item whose idle id has more than one variation; on the item root, beside
/// its `AnimationPlayer` and `ModelAnimations`. A model pane's unit takes it for its Stand too, which
/// the pane arms with variation −1 (`0x59768f`; [`crate::entities::frame_scene::arm_frame_units`]).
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
    /// The clip a blended roll is fading out of.
    fade: Option<SequenceFade>,
}

impl ItemIdleRoll {
    pub(crate) fn new(anim_id: u16, spawned_at: f32) -> Self {
        Self {
            anim_id,
            armed_at: spawned_at,
            blend_in: false,
            held: false,
            armed: None,
            fade: None,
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

    /// A model frame's turn arms its copy (`SetRotation`, `0x832ab0` with blend on): the variation
    /// this roll plays is the pose the turn fades out of and its fade in flight the turn's
    /// secondary slot, and the roll holds until the turn arms Stand again ([`Self::resume`]).
    /// `None` while held, or before the first roll.
    pub(crate) fn yield_to_arm(&mut self) -> Option<(AnimationNodeIndex, Option<SequenceFade>)> {
        if self.held {
            return None;
        }
        let armed = self.armed?;
        let fade = self.fade;
        self.hold();
        Some((armed.node, fade))
    }

    /// Another arm rolled this id's variation `node` at `start` with variation −1 (the turn's
    /// return to Stand) and fades into it itself: the roll takes the player back, so the
    /// variation's loop end rolls again (`0x8320a2`-`0x8320f6`).
    pub(crate) fn resume(
        &mut self,
        node: AnimationNodeIndex,
        start: f32,
        duration: f32,
        looping: bool,
    ) {
        self.held = false;
        self.blend_in = false;
        self.fade = None;
        self.armed = Some(ArmedVariation {
            node,
            start,
            duration,
            looping,
        });
    }

    /// Another clip took the player with a fixed variation (the ranged weapon's BowPull or
    /// BowRelease, which stop what plays): no rolls and no fade until the next [`Self::rearm`].
    pub(crate) fn hold(&mut self) {
        self.held = true;
        self.armed = None;
        self.fade = None;
    }
}

/// One rolled variation: its graph node, where it started on the shared clock, its length and
/// whether it loops.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ArmedVariation {
    pub(crate) node: AnimationNodeIndex,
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

/// One arm of a variation at `now` through `0x826c40`: with blend off the old clip is dropped
/// (`0x826c7a`); with blend on a fade still over half weight is kept with its end (`0x826ceb`),
/// else the clip playing becomes the outgoing one, fading over the new sequence's blend time
/// (`0x826cf8`-`0x826d45`). A zero blend time ends that fade at once. The player cannot play one
/// node twice, so a variation armed over itself, or over the clip fading out, plays alone.
fn arm_fade(
    fade: Option<SequenceFade>,
    playing: Option<AnimationNodeIndex>,
    next: AnimationNodeIndex,
    blend_on: bool,
    blend_time: f32,
    now: f32,
) -> Option<SequenceFade> {
    if !blend_on {
        return None;
    }
    let fade = match fade.filter(|f| f.weight(now) > 0.5) {
        Some(kept) => Some(kept),
        None => playing
            .filter(|_| blend_time > 0.0)
            .map(|out| SequenceFade::new(out, now, blend_time)),
    };
    fade.filter(|f| f.node() != next)
}

/// Weigh the fading clip against the playing variation, and drop it once its weight reaches 0.
fn weigh_fade(roll: &mut ItemIdleRoll, player: &mut AnimationPlayer, now: f32) {
    let Some(fade) = roll.fade else { return };
    let w = fade.weight(now);
    if w <= 0.0 {
        player.stop(fade.node());
        roll.fade = None;
    } else if let Some(out) = player.animation_mut(fade.node()) {
        out.set_weight(w);
    }
    let incoming = 1.0 - w.max(0.0);
    if let Some(a) = roll.armed.and_then(|a| player.animation_mut(a.node)) {
        a.set_weight(incoming);
    }
}

/// Roll the first variation of each newly armed item, and a new one wherever the playing one has
/// reached its end, then seek the player to the time since the variation started and weigh the
/// fade out of the one before. Runs in the scene's time advance, after the players advance, the
/// ranged weapon's arms and before the poses are evaluated.
pub(crate) fn roll_item_idle(
    time: Res<Time>,
    mut rng: ResMut<AnimRng>,
    mut items: Query<(&mut ItemIdleRoll, &ModelAnimations, &mut AnimationPlayer)>,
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
        player: &mut AnimationPlayer,
    ) {
        if self.held {
            return;
        }
        let (mut start, blend_on) = match self.armed {
            None => (self.armed_at, self.blend_in),
            Some(a) if a.ended(now) => (a.start + a.duration, true),
            Some(_) => {
                weigh_fade(self, player, now);
                return;
            }
        };
        // The clip that plays before this arm: the rolled variation, or for a re-arm what another
        // arm left on the player, the heaviest that is not fading out.
        let mut playing = self.armed.map(|a| a.node).or_else(|| {
            let fading = self.fade.map(|f| f.node());
            player
                .playing_animations()
                .filter(|(n, _)| Some(**n) != fading)
                .max_by(|a, b| a.1.weight().total_cmp(&b.1.weight()))
                .map(|(n, _)| *n)
        });
        let mut fade = self.fade;
        let mut armed = None;
        // A frame longer than a variation passes several ends, each with its own roll and its own
        // pass through the blend. Bounded, so a long stall costs a few rolls, not one per loop.
        for _ in 0..64 {
            let Some(clip) = anims.pick_variation(self.anim_id, rng.draw()) else {
                break;
            };
            let next = ArmedVariation {
                node: clip.node,
                start,
                duration: clip.duration,
                looping: clip.looping,
            };
            fade = arm_fade(fade, playing, next.node, blend_on, clip.blend_time, now);
            playing = Some(next.node);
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
                node: AnimationNodeIndex::new(0),
                start: now,
                duration: 0.0,
                looping: false,
            });
            return;
        };
        if next.ended(now) {
            // The bound ran out: carry on from the last end before `now`.
            next.start = now - (now - next.start).rem_euclid(next.duration);
        }
        self.armed = Some(next);
        self.blend_in = false;
        // Everything but the fading clip stops; the fading one keeps its own clock, as the
        // reference's secondary sequence goes on advancing (`0x82f60c`-`0x82f62b`).
        let keep = fade.map(|f| f.node());
        let stop: Vec<_> = player
            .playing_animations()
            .map(|(&n, _)| n)
            .filter(|&n| Some(n) != keep)
            .collect();
        for n in stop {
            player.stop(n);
        }
        let active = player.play(next.node);
        if next.looping {
            active.repeat();
        }
        active.seek_to(now - next.start);
        self.fade = fade;
        if self.fade.is_none() {
            if let Some(a) = player.animation_mut(next.node) {
                a.set_weight(1.0);
            }
        }
        weigh_fade(self, player, now);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::animation::graph::AnimationNodeIndex;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use benilla_assets::{AnimClip, AnimRng, ModelAnimations};

    use super::{roll_item_idle, ItemIdleRoll};

    /// Two Stand variations of equal frequency, 1 s and 0.5 s long, on nodes 1 and 2, looping or
    /// not.
    fn two_stands(looping: bool) -> ModelAnimations {
        two_stands_blending(looping, 0.0)
    }

    /// [`two_stands`] with `blend` seconds of blend time on each.
    fn two_stands_blending(looping: bool, blend: f32) -> ModelAnimations {
        let clip = |i: usize, duration: f32| AnimClip {
            anim_id: 0,
            seq_index: i,
            node: AnimationNodeIndex::new(1 + i),
            looping,
            duration,
            move_speed: 0.0,
            blend_time: blend,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0x4000,
            replay: (0, 0),
            poses_bones: true,
        };
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![clip(0, 1.0), clip(1, 0.5)],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: vec![0],
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// The node the player plays and its seek time.
    fn playing(world: &mut World, item: Entity) -> (AnimationNodeIndex, f32) {
        let player = world.get::<AnimationPlayer>(item).unwrap();
        let mut it = player.playing_animations();
        let (node, active) = it.next().expect("the item plays a clip");
        assert!(it.next().is_none(), "one clip at a time: a roll snaps");
        (*node, active.seek_time())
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
                AnimationPlayer::default(),
            ))
            .id();

        run_at(&mut world, 0.4);
        let first = anims.pick_variation(0, expect.draw()).unwrap();
        let (node, seek) = playing(&mut world, item);
        assert_eq!(node, first.node, "the arm plays the rolled variation");
        assert!(
            (seek - 0.15).abs() < 1e-5,
            "…from the spawn, its arm: {seek}"
        );

        // Before its end, nothing is rolled.
        run_at(&mut world, 0.25 + first.duration - 0.01);
        assert_eq!(playing(&mut world, item).0, first.node);

        // Past its end: one roll, starting at the end.
        let end = 0.25 + first.duration;
        run_at(&mut world, end + 0.1);
        let second = anims.pick_variation(0, expect.draw()).unwrap();
        let (node, seek) = playing(&mut world, item);
        assert_eq!(node, second.node, "the loop's end rolls again");
        assert!((seek - 0.1).abs() < 1e-5, "…from that end: {seek}");
        let armed = world.get::<ItemIdleRoll>(item).unwrap().armed.unwrap();
        assert!((armed.start - end).abs() < 1e-5);
    }

    /// The weights the player gives each playing node.
    fn weights(world: &mut World, item: Entity) -> Vec<(AnimationNodeIndex, f32)> {
        let player = world.get::<AnimationPlayer>(item).unwrap();
        let mut w: Vec<_> = player
            .playing_animations()
            .map(|(n, a)| (*n, a.weight()))
            .collect();
        w.sort_by_key(|(n, _)| n.index());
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
        let (first, second) = (anims.clips[0].node, anims.clips[1].node);
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let item = world
            .spawn((ItemIdleRoll::new(0, 0.0), anims, AnimationPlayer::default()))
            .id();

        run_at(&mut world, 0.1);
        assert_eq!(weights(&mut world, item), [(first, 1.0)], "the arm snaps");

        run_at(&mut world, 1.05);
        let w = weights(&mut world, item);
        assert_eq!(w, [(first, 1.0), (second, 0.0)], "the roll starts the fade");
        let seek = world
            .get::<AnimationPlayer>(item)
            .unwrap()
            .animation(second)
            .unwrap()
            .seek_time();
        assert!(
            (seek - 0.05).abs() < 1e-5,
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
        let second = anims.clips[1].node;
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let item = world
            .spawn((ItemIdleRoll::new(0, 0.0), anims, AnimationPlayer::default()))
            .id();
        run_at(&mut world, 0.1);
        run_at(&mut world, 1.05);
        assert_eq!(weights(&mut world, item), [(second, 1.0)]);
    }

    /// A held roll (the ranged weapon's BowPull) rolls nothing; a re-arm (its Stand) rolls the same
    /// frame with blend on, fading out of what the other arm left playing.
    #[test]
    fn a_held_roll_waits_and_a_rearm_fades_out_of_the_other_clip() {
        let anims = two_stands_blending(true, 0.15);
        let first = anims.clips[0].node;
        let pull = AnimationNodeIndex::new(9);
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<AnimRng>();
        let mut roll = ItemIdleRoll::new(0, 0.0);
        roll.hold();
        let mut player = AnimationPlayer::default();
        player.play(pull);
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
            .spawn((ItemIdleRoll::new(0, 0.0), anims, AnimationPlayer::default()))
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
