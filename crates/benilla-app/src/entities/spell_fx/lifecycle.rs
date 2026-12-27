//! The effect-model animation lifecycle, `Stand` → `Hold` → `Decay`, of a spell-visual effect.
//!
//! The model-load bootstrap arms `AnimationData.dbc` id 0 `Stand`, not the file-order-first
//! sequence. At each span's end the scene tick runs the model's completion callback with the
//! completed id, picked per [`FxStage`] by the kit player: stages 0/1 play `Decay` out if the model
//! authors it, then destroy, which the span clock in [`super::attach_spell_fx`] models; stage 2
//! hands over to `Hold` if the model authors it, else stays on the birth; stages 3/4 re-arm the
//! completed id forever. The reap plays `Decay` out; the destructor plays nothing.
//!
//! A re-arm plays the id's first clip; the reference passes variation -1 and picks one by weight
//! (`0x826e60`): #1986.

use benilla_assets::{AnimRng, ModelAnimations};
use bevy::animation::{graph::AnimationNodeIndex, RepeatAnimation};
use bevy::prelude::*;

use crate::creature_anim::FxStage;

/// `AnimationData.dbc` 158 `Hold`, the sustained pulse leg (`0x9e`).
pub(crate) const ANIM_HOLD: u16 = 158;
/// `AnimationData.dbc` 159 `Decay`, the fade-out leg (`0x9f`).
pub(crate) const ANIM_DECAY: u16 = 159;

/// The completion callback an effect instance carries, registered at `model+0x70`. On every
/// kit-effect root that armed a rig, since the reap needs its player; a missile, an item glow or
/// the `fxview` fixture is not a kit effect and carries none.
#[derive(Component)]
pub(crate) enum FxAnimLife {
    /// Stage 2's birth, waiting for the handover to `Hold`.
    Birth(AnimationNodeIndex),
    /// Nothing left to advance; the node is kept so a reap can stop it before arming `Decay`.
    Settled(AnimationNodeIndex),
}

impl FxAnimLife {
    /// Arm `clip` for `stage`. [`FxStage::Relive`] repeats whatever the sequence flag says; the
    /// other stages wrap a bit-0-clear sequence and clamp a bit-0-set one, as the M2 sampler does.
    pub(super) fn arm(
        player: &mut AnimationPlayer,
        clip: &benilla_assets::AnimClip,
        stage: FxStage,
    ) -> Self {
        let play = player.play(clip.node);
        if clip.looping || stage == FxStage::Relive {
            play.repeat();
        }
        match stage {
            FxStage::State => Self::Birth(clip.node),
            FxStage::OneShot | FxStage::Relive => Self::Settled(clip.node),
        }
    }

    pub(super) fn armed(&self) -> AnimationNodeIndex {
        match self {
            Self::Birth(n) | Self::Settled(n) => *n,
        }
    }
}

/// A Relive-stage effect (stages 3/4 or kit flag `0x20`) or a `Hold` leg: its completion re-arms
/// the completed id with a new start at scene now (`0x7435a0`, `0x744920`); `0x7449c0` installs
/// `0x744920` as Hold's completion callback (`0x744a24`-`0x744a2c`).
#[derive(Component)]
pub(crate) struct FxRelive;

/// Marks an instance that plays its `Decay` out, reaped or past its one pass; its expiry is already
/// set to the decay span.
#[derive(Component)]
pub(crate) struct FxDecay;

/// The last frame's played wall clock in scene ms for a looping birth, so its completion fires
/// only when a loop end falls in the frame's window (`0x83238a`-`0x832397`); updated while the
/// root is parked too, since the reference's window is the last frame (`0x832299`).
#[derive(Component, Default)]
pub(crate) struct FxBirthSeen(i64);

/// The scene ms a kit effect's played time was zero (`0x82f467` stores the sequence start in
/// scene ms), the clip node it anchors, and the replay count drawn at the arm (`0x826b1e`-
/// `0x826b56`), so `scene ms - start` is the played wall clock.
#[derive(Component, Clone, Copy)]
pub(crate) struct FxClipStart {
    pub(super) scene_ms: i64,
    pub(super) node: AnimationNodeIndex,
    pub(super) repeats: u32,
}

/// `1 / rate`, the reference's inverse playback speed, zero when the player is stopped
/// (`0x82710f`-`0x827115`).
pub(super) fn inv_speed(rate: f32) -> f32 {
    if rate.abs() <= 1e-5 {
        0.0
    } else {
        1.0 / rate
    }
}

/// A sequence's speed-scaled wall-clock length in whole ms (`0x8322f0`-`0x83233e`): the authored
/// ms, or `|inv|·ms` rounded to nearest even at `0x83233b` past the 1.0 compare.
pub(super) fn scaled_ms(authored_secs: f32, rate: f32) -> u32 {
    let speed = inv_speed(rate).abs();
    let authored_ms = (authored_secs * 1000.0).round() as u32;
    if (speed - 1.0).abs() >= 2.3841858e-7 {
        (speed * authored_ms as f32).round_ties_even() as u32
    } else {
        authored_ms
    }
}

/// Whether a sequence's wall-clock length in ms rounds to zero at `rate`
/// (`0x832341`-`0x832343`).
pub(super) fn zero_span(authored_secs: f32, rate: f32) -> bool {
    scaled_ms(authored_secs, rate) == 0
}

/// A clamped sequence's wall-clock end offset in ms: `0x826b00` keeps `1/speed` in x87
/// (`0x826ba2`-`0x826ba4`), multiplies it by the authored ms times the drawn repeat count
/// (`0x826b1e`-`0x826b56`, `0x826bed`-`0x826c1a`) and truncates past the sequence start, tested
/// at `0x83234f`-`0x83235c`.
pub(super) fn clamped_ms(authored_secs: f32, rate: f32, repeats: u32) -> u32 {
    let authored_ms = (authored_secs * 1000.0).round() as u32;
    let inv = if rate.abs() > 1e-5 {
        1.0 / f64::from(rate)
    } else {
        0.0
    };
    let duration = authored_ms.wrapping_mul(repeats);
    (inv.abs() * f64::from(duration)).trunc() as u32
}

/// The scene clock in whole ms an `Update` reader sees: the `Time` elapsed before this frame's
/// `PostUpdate` animation step, which is the work the players have played.
pub(super) fn scene_ms(time: &Time) -> i64 {
    time.elapsed().saturating_sub(time.delta()).as_millis() as i64
}

/// The wall time in ms `player` has played for `clip` (`completions·duration + seek`, over the
/// playback rate), anchored as [`FxClipStart`] on first sight.
fn played_ms(
    player: &AnimationPlayer,
    clip: &benilla_assets::AnimClip,
    node: AnimationNodeIndex,
    rate: f32,
) -> i64 {
    let Some(active) = player.animation(node) else {
        return 0;
    };
    let total = if clip.looping {
        active.completions() as f32 * clip.duration + active.seek_time()
    } else {
        active.seek_time()
    };
    let wall = total * inv_speed(rate);
    if wall.is_finite() && wall > 0.0 {
        (f64::from(wall) * 1000.0).round_ties_even() as i64
    } else {
        0
    }
}

/// The clip's [`FxClipStart`], inserting it on first sight or when the playing clip changes,
/// anchored on the player's played time, with the replay count drawn at the arm.
#[allow(clippy::too_many_arguments)]
pub(super) fn clip_start(
    commands: &mut Commands,
    root: Entity,
    stored: Option<&FxClipStart>,
    player: &AnimationPlayer,
    clip: &benilla_assets::AnimClip,
    rate: f32,
    now_ms: i64,
    rng: &mut AnimRng,
) -> (i64, u32) {
    if let Some(start) = stored.filter(|s| s.node == clip.node) {
        return (start.scene_ms, start.repeats);
    }
    let repeats = rng.replay_count(clip.replay);
    let start = now_ms - played_ms(player, clip, clip.node, rate);
    commands.entity(root).try_insert(FxClipStart {
        scene_ms: start,
        node: clip.node,
        repeats,
    });
    (start, repeats)
}

/// Run each instance's completion callback, the `Hold` handover or the reap's `Decay`. The
/// reference drains them at the end of the scene tick; a clamped sequence fires once its end time
/// is at or past now (`0x83234f`-`0x83235c`), and a looping one only when a loop end falls in the
/// last frame window, dividing elapsed scene ms by the rounded period (`0x832364`-`0x832384`,
/// `0x83238a`-`0x832397`).
#[allow(clippy::type_complexity)] // one Bevy system's full query
pub(crate) fn advance_fx_anim(
    mut commands: Commands,
    time: Res<Time>,
    mut rng: ResMut<AnimRng>,
    mut instances: Query<(
        Entity,
        &mut FxAnimLife,
        &mut AnimationPlayer,
        &ModelAnimations,
        Has<FxDecay>,
        Has<benilla_world::rig_anim::AnimParked>,
        Has<FxRelive>,
        Option<&mut FxBirthSeen>,
        Option<&FxClipStart>,
    )>,
) {
    for (root, mut life, mut player, anims, decaying, parked, relive, mut seen, start) in
        &mut instances
    {
        if decaying {
            arm_decay(&mut player, life.armed(), anims);
            // The expiry clock owns the despawn now, and nothing may re-arm over the decay.
            commands.entity(root).try_remove::<FxAnimLife>();
            continue;
        }
        if time.delta().is_zero() {
            // A zero scene delta returns before the callback walk (`0x83229c`), keeping the
            // loop-window latch for the first tick that advances the clock.
            continue;
        }
        // Only a State birth and a Relive stage run a completion callback here.
        if !matches!(*life, FxAnimLife::Birth(_)) && !relive {
            continue;
        }
        let armed = life.armed();
        let rate = player.animation(armed).map_or(1.0, |a| a.speed());
        let Some(clip) = anims.clips.iter().find(|c| c.node == armed) else {
            continue;
        };
        let looping = clip.looping;
        let now_ms = scene_ms(&time);
        let (start_ms, repeats) = clip_start(
            &mut commands,
            root,
            start,
            &player,
            clip,
            rate,
            now_ms,
            &mut rng,
        );
        let elapsed = now_ms - start_ms;
        let finished = if looping {
            let period = scaled_ms(clip.duration, rate);
            if period == 0 {
                // A sequence whose speed-scaled duration rounds to zero runs no completion (`0x832341`-`0x832343`).
                continue;
            }
            let d = i64::from(period);
            let previous = match seen.as_mut() {
                Some(s) => {
                    let prev = s.0;
                    s.0 = elapsed;
                    prev
                }
                None => {
                    let prev = elapsed - time.delta().as_millis() as i64;
                    commands.entity(root).try_insert(FxBirthSeen(elapsed));
                    prev
                }
            };
            let loops = if previous >= 0 { previous / d } else { 0 };
            // The loop end is one ms before the next loop start (`0x832384` subtracts 1).
            let end = (loops + 1) * d - 1;
            end > previous && end <= elapsed
        } else {
            if zero_span(clip.duration, rate) {
                // A sequence whose speed-scaled duration rounds to zero runs no completion (`0x832341`-`0x832343`).
                continue;
            }
            // A clamped sequence fires once its end is at or past now (`0x83234f`-`0x83235c`).
            i64::from(clamped_ms(clip.duration, rate, repeats)) <= elapsed
        };
        if parked {
            // The callback walk skips a child its parent's attachment pass skips (`0x8324b0` at
            // `0x8324c2`); the scene time advance (`0x81c9f1`-`0x81c9fd`, call `0x81c9f4`) is the
            // only caller, so a hidden birth only moves the latch.
            continue;
        }
        if !finished {
            continue;
        }
        if relive {
            // `0x7435a0` and `0x744920` re-arm the completed id at time 0, speed 1, scene now, so
            // the sequence start moves to this frame (`0x832ab0` -> `0x826b00`).
            let active = player.start(armed);
            active.set_speed(1.0);
            commands.entity(root).try_insert(FxClipStart {
                scene_ms: now_ms,
                node: armed,
                repeats: rng.replay_count(clip.replay),
            });
            match seen.as_mut() {
                Some(s) => s.0 = 0,
                None => {
                    commands.entity(root).try_insert(FxBirthSeen(0));
                }
            }
            continue;
        }
        // Arm `Hold` if the model authors it (the reference's deadline `node+0x58` is set only at
        // stage 3); otherwise stay parked on the birth. `0x7449c0` sets Hold at time 0, speed 1,
        // scene now and installs `0x744920` as its completion, which re-arms the completed id.
        match anims.find(ANIM_HOLD) {
            Some(hold) => {
                player.stop(armed);
                let active = player.start(hold.node);
                active.set_repeat(RepeatAnimation::Forever);
                active.set_speed(1.0);
                *life = FxAnimLife::Settled(hold.node);
                commands.entity(root).try_insert((
                    FxRelive,
                    FxClipStart {
                        scene_ms: now_ms,
                        node: hold.node,
                        repeats: rng.replay_count(hold.replay),
                    },
                ));
                match seen.as_mut() {
                    Some(s) => s.0 = 0,
                    None => {
                        commands.entity(root).try_insert(FxBirthSeen(0));
                    }
                }
                trace_leg("hold", root, ANIM_HOLD);
            }
            None => {
                *life = FxAnimLife::Settled(armed);
                trace_leg("park", root, 0);
            }
        }
    }
}

/// The lifecycle's trace line (`WOW_MOVE_TRACE=<path>`, tag `fx`), one per leg change, beside the
/// instance lane's `kit spawn` and `kit expire`.
pub(super) fn trace_leg(leg: &str, root: Entity, anim_id: u16) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    benilla_assets::trace::line("fx", &format!("leg {leg} e={root} anim={anim_id}"));
}

/// The reap's decay-out: arm `Decay` if the model authors it; otherwise the caller's immediate
/// expiry stands (straight to the destructor).
fn arm_decay(player: &mut AnimationPlayer, armed: AnimationNodeIndex, anims: &ModelAnimations) {
    let Some(decay) = anims.find(ANIM_DECAY) else {
        return;
    };
    player.stop(armed);
    // Never repeated: the instance is destroyed at this sequence's completion.
    player
        .play(decay.node)
        .set_repeat(RepeatAnimation::Never)
        .replay();
}

/// The completion of a one-pass effect at a point (`0x744870`): start the model's `Decay` over
/// whatever plays and answer its span, or `None` where the model has none.
pub(crate) fn burst_decay(anims: &ModelAnimations, player: &mut AnimationPlayer) -> Option<f32> {
    let decay = anims.find(ANIM_DECAY)?;
    player.stop_all();
    player
        .play(decay.node)
        .set_repeat(RepeatAnimation::Never)
        .replay();
    Some(decay.duration)
}

/// How long a reaped instance keeps rendering: its model's `Decay` span, or `None` when it authors
/// none and is destroyed at once.
pub(crate) fn decay_span(anims: Option<&ModelAnimations>) -> Option<f32> {
    anims?.find(ANIM_DECAY).map(|c| c.duration)
}

#[cfg(test)]
pub(super) use tests::decaying_anims;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use benilla_assets::AnimClip;
    use bevy::animation::RepeatAnimation;

    /// One clip of `anim_id` with the M2 loop flag `looping`, on graph node `node`.
    pub(crate) fn clip(anim_id: u16, node: usize, looping: bool) -> AnimClip {
        AnimClip {
            anim_id,
            seq_index: node,
            node: AnimationNodeIndex::new(node),
            looping,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
        }
    }

    fn repeat(player: &AnimationPlayer, node: usize) -> RepeatAnimation {
        player
            .animation(AnimationNodeIndex::new(node))
            .expect("armed")
            .repeat_mode()
    }

    /// `IceShield_State`'s birth clamps: armed unrepeated, watching for the handover to `Hold`.
    #[test]
    fn state_arms_the_birth_and_watches_for_the_handover() {
        let mut player = AnimationPlayer::default();
        let life = FxAnimLife::arm(&mut player, &clip(0, 0, false), FxStage::State);
        assert!(matches!(life, FxAnimLife::Birth(n) if n == AnimationNodeIndex::new(0)));
        assert_eq!(repeat(&player, 0), RepeatAnimation::Never);
    }

    /// The reference re-arms without reading the clamp bit, so a clamping precast repeats.
    #[test]
    fn relive_repeats_even_a_clamping_sequence() {
        let mut player = AnimationPlayer::default();
        let life = FxAnimLife::arm(&mut player, &clip(0, 0, false), FxStage::Relive);
        assert!(matches!(life, FxAnimLife::Settled(_)));
        assert_eq!(repeat(&player, 0), RepeatAnimation::Forever);
    }

    /// The clamp bit decides; a one-shot ends on the instance's span clock, not here.
    #[test]
    fn oneshot_follows_the_sequence_flag_only() {
        let mut clamped = AnimationPlayer::default();
        let life = FxAnimLife::arm(&mut clamped, &clip(0, 0, false), FxStage::OneShot);
        assert!(matches!(life, FxAnimLife::Settled(_)));
        assert_eq!(repeat(&clamped, 0), RepeatAnimation::Never);

        let mut wrapping = AnimationPlayer::default();
        FxAnimLife::arm(&mut wrapping, &clip(0, 0, true), FxStage::OneShot);
        assert_eq!(repeat(&wrapping, 0), RepeatAnimation::Forever);
    }

    /// The reap's gate: no `Decay` is `None`, the straight-to-destructor branch.
    #[test]
    fn decay_span_is_the_gate_and_the_lifetime() {
        let with = test_anims(&[clip(0, 0, false), clip(ANIM_HOLD, 1, true), {
            let mut c = clip(ANIM_DECAY, 2, false);
            c.duration = 1.1;
            c
        }]);
        assert_eq!(decay_span(Some(&with)), Some(1.1));

        let without = test_anims(&[clip(0, 0, false), clip(ANIM_HOLD, 1, true)]);
        assert_eq!(decay_span(Some(&without)), None);
        assert_eq!(decay_span(None), None);
    }

    /// A model's anims with a `Decay`, which a reap plays out.
    pub(in super::super) fn decaying_anims() -> ModelAnimations {
        test_anims(&[clip(ANIM_DECAY, 0, false)])
    }

    /// A one-pass effect's end plays `Decay` once over the pass, and is the end without one.
    #[test]
    fn a_burst_plays_its_decay_once_after_the_pass() {
        let mut player = AnimationPlayer::default();
        player.play(AnimationNodeIndex::new(0)).repeat();
        let without = test_anims(&[clip(0, 0, true)]);
        assert_eq!(burst_decay(&without, &mut player), None);
        assert_eq!(repeat(&player, 0), RepeatAnimation::Forever, "left alone");

        let with = test_anims(&[clip(0, 0, true), clip(ANIM_DECAY, 1, true)]);
        assert_eq!(burst_decay(&with, &mut player), Some(1.0));
        assert!(player.animation(AnimationNodeIndex::new(0)).is_none());
        assert_eq!(repeat(&player, 1), RepeatAnimation::Never);
    }

    pub(crate) fn test_anims(clips: &[AnimClip]) -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: clips.to_vec(),
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }
}
