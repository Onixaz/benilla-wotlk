//! The effect-model animation lifecycle, `Stand` → `Hold` → `Decay`, of a spell-visual effect.
//!
//! The model-load bootstrap arms `AnimationData.dbc` id 0 `Stand`, not the file-order-first
//! sequence, starting 1 ms after scene now because the spawn arm runs outside the callback walk
//! (`0x826b00`: `[scene+0x1c] & 4 == 0`). At each span's end the callback walk (`0x832260`) runs
//! the model's completion callback (`0x832415`) with the completed id, picked per [`FxStage`] by
//! the kit player: stages 0/1 play `Decay` out if the model authors it, then destroy, which the
//! span clock in [`super::attach_spell_fx`] models; stage 2 hands over to `Hold` if the model
//! authors it, else stays on the birth; stages 3/4 re-arm the completed id forever. Completion
//! re-arms pick a frequency-weighted variation (`0x826e60`) and start at scene now with no +1 ms
//! shift (`0x81c9df`). The reap plays `Decay` out; the destructor plays nothing.

use benilla_assets::{AnimClip, AnimRng, ModelAnimations};
use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams, WalkedCompletion};
use bevy::prelude::*;

use crate::units::creature_anim::FxStage;

/// `AnimationData.dbc` 158 `Hold`, the sustained pulse leg (`0x9e`).
pub(crate) const ANIM_HOLD: u16 = 158;
/// `AnimationData.dbc` 159 `Decay`, the fade-out leg (`0x9f`).
pub(crate) const ANIM_DECAY: u16 = 159;

/// The completion callback an effect instance carries, registered at `model+0x70`. On every
/// kit-effect root that armed a rig, since the reap needs its player; a missile, an item glow or
/// the `fxview` fixture is not a kit effect and carries none.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FxAnimLife {
    /// Stage 2's birth, waiting for the handover to `Hold`.
    Birth(u16),
    /// Nothing left to advance; the clip index is kept.
    Settled(u16),
}

impl FxAnimLife {
    /// Arm `clip_idx` for `stage` on `player` at `clock` (outside callback walk -> +1 ms start,
    /// `0x826bc2`-`0x826bde`).
    pub(super) fn arm(
        player: &mut AnimPlayer,
        clip_idx: u16,
        clip: &AnimClip,
        stage: FxStage,
        replay: u32,
        clock: &AnimClock,
    ) -> Self {
        player.arm_bone(
            0,
            clip_idx,
            clip,
            ArmParams {
                requested_id: Some(clip.anim_id),
                blend: false,
                auto_vary: true,
                replay,
                ..ArmParams::default()
            },
            clock,
        );
        match stage {
            FxStage::State => Self::Birth(clip_idx),
            FxStage::OneShot | FxStage::Relive => Self::Settled(clip_idx),
        }
    }
}

/// A Relive-stage effect (stages 3/4 or kit flag `0x20`) or a `Hold` leg: its completion re-arms
/// the completed id with a weighted variation (`0x826e60`) at scene now (`0x7435a0`, `0x744920`);
/// `0x7449c0` installs `0x744920` as Hold's completion callback (`0x744a24`-`0x744a2c`).
#[derive(Component)]
pub(crate) struct FxRelive;

/// Marks an instance that plays its `Decay` out, reaped or past its one pass; its expiry is already
/// set to the decay span.
#[derive(Component)]
pub(crate) struct FxDecay;

/// The scene clock in whole ms an `Update` arm sees: the elapsed ms before this frame's advance
/// (`[scene+0xc]` ahead of `0x81c9c0`).
pub(in crate::units::entities) fn update_clock(
    time: &Time,
    clock: Option<&AnimClock>,
) -> AnimClock {
    let now_ms = match clock {
        Some(c) => c.now_ms,
        None => time.elapsed().saturating_sub(time.delta()).as_millis() as i64,
    };
    AnimClock::at(now_ms)
}

/// The scene clock inside the frame's key walk (`0x81c9cd`), where a sequence starts on this frame's
/// time (`0x826bc2`).
pub(in crate::units::entities) fn key_clock(time: &Time, clock: Option<&AnimClock>) -> AnimClock {
    let (prev_ms, now_ms) = walk_window_ms(time, clock);
    AnimClock::in_walk(now_ms, prev_ms)
}

/// The frame's `(prev_ms, now_ms)` walk window for spell-effect callbacks.
pub(super) fn walk_window_ms(time: &Time, clock: Option<&AnimClock>) -> (i64, i64) {
    let elapsed_ms = time.elapsed().as_millis() as i64;
    if let Some(c) = clock.filter(|c| c.now_ms == elapsed_ms) {
        return (c.prev_ms, c.now_ms);
    }
    let dt_ms = time.delta().as_millis() as i64;
    (elapsed_ms - dt_ms, elapsed_ms)
}

/// Handle one spell-effect bone-0 completion inside `AnimPlayer::walk_callbacks` (`0x832415`).
/// Arms inside `cb_clock` (`in_callback_walk = true`, no +1 ms shift) using a weighted variation
/// draw (`0x826e60`), so the walk immediately re-walks `(pass_end, end_ms]` on the new sequence.
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_fx_completion(
    root: Entity,
    life: Option<&mut FxAnimLife>,
    relive: bool,
    anims: &ModelAnimations,
    rng: &mut AnimRng,
    commands: &mut Commands,
    player: &mut AnimPlayer,
    comp: WalkedCompletion,
    cb_clock: &AnimClock,
) {
    if comp.bone_state != 0 {
        return;
    }
    if relive {
        // `0x7435a0` and `0x744920`: re-arm the completed id with variation -1 (`0x826e60`) at
        // time 0, speed 1, scene now (`0x832ab0` -> `0x826b00` inside callback walk).
        let next_idx = anims
            .pick_variation_index(comp.anim_id, rng.draw())
            .unwrap_or(comp.clip_idx);
        if let Some(clip) = anims.clip(next_idx) {
            let replay = rng.replay_count(clip.replay);
            player.arm_bone(
                0,
                next_idx,
                clip,
                ArmParams {
                    requested_id: Some(comp.anim_id),
                    time_ms: 0,
                    rate: 1.0,
                    blend: false,
                    auto_vary: true,
                    replay,
                    ..ArmParams::default()
                },
                cb_clock,
            );
            if let Some(life) = life {
                *life = FxAnimLife::Settled(next_idx);
            }
        }
        return;
    }
    let Some(life) = life else {
        return;
    };
    if !matches!(*life, FxAnimLife::Birth(_)) {
        return;
    }
    // Arm `Hold` (with variation -1 weighted draw) if the model authors it; otherwise stay parked
    // on the birth. `0x7449c0` sets Hold at time 0, speed 1, scene now and installs `0x744920` as
    // its completion, which re-arms the completed id.
    match anims.pick_variation_index(ANIM_HOLD, rng.draw()) {
        Some(hold_idx) => {
            let hold = &anims.clips[hold_idx as usize];
            let replay = rng.replay_count(hold.replay);
            player.arm_bone(
                0,
                hold_idx,
                hold,
                ArmParams {
                    requested_id: Some(ANIM_HOLD),
                    time_ms: 0,
                    rate: 1.0,
                    blend: false,
                    auto_vary: true,
                    replay,
                    ..ArmParams::default()
                },
                cb_clock,
            );
            *life = FxAnimLife::Settled(hold_idx);
            commands.entity(root).try_insert(FxRelive);
            trace_leg("hold", root, ANIM_HOLD);
        }
        None => {
            *life = FxAnimLife::Settled(comp.clip_idx);
            trace_leg("park", root, 0);
        }
    }
}

/// Run each instance's completion callback (for models not already walked by `fire_fx_anim_events`,
/// such as `DynamicObject` area models or eventless effects) and the reap's `Decay`.
#[allow(clippy::type_complexity)] // one Bevy system's full query
pub(crate) fn advance_fx_anim(
    mut commands: Commands,
    time: Res<Time>,
    anim_clock: Option<Res<AnimClock>>,
    mut rng: ResMut<AnimRng>,
    mut instances: Query<(
        Entity,
        &mut FxAnimLife,
        &mut AnimPlayer,
        &ModelAnimations,
        Has<FxDecay>,
        Has<benilla_world::rig_anim::AnimParked>,
        Has<FxRelive>,
    )>,
) {
    let (prev_ms, now_ms) = walk_window_ms(&time, anim_clock.as_deref());
    let arm_clock = update_clock(&time, anim_clock.as_deref());
    for (root, mut life, mut player, anims, decaying, parked, relive) in &mut instances {
        if decaying {
            arm_decay(&mut player, anims, &mut rng, &arm_clock);
            // The expiry clock owns the despawn now, and nothing may re-arm over the decay.
            commands.entity(root).try_remove::<FxAnimLife>();
            continue;
        }
        if time.delta().is_zero() || parked {
            continue;
        }
        // Only a State birth and a Relive stage run a completion callback here.
        if !matches!(*life, FxAnimLife::Birth(_)) && !relive {
            continue;
        }
        // If `fire_fx_anim_events` already re-armed this instance on the current frame, skip.
        if player.root().is_some_and(|s| s.current.start_ms == now_ms) {
            continue;
        }
        let life_mut = &mut *life;
        let rng_mut = &mut *rng;
        let cmds = &mut commands;
        player.walk_callbacks(
            anims,
            now_ms,
            now_ms - prev_ms,
            false,
            |_| {},
            |p, comp, cb_clock| {
                handle_fx_completion(
                    root,
                    Some(life_mut),
                    relive,
                    anims,
                    rng_mut,
                    cmds,
                    p,
                    comp,
                    cb_clock,
                );
            },
        );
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
fn arm_decay(
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    rng: &mut AnimRng,
    clock: &AnimClock,
) {
    let Some(decay_idx) = anims.pick_variation_index(ANIM_DECAY, rng.draw()) else {
        return;
    };
    let decay = &anims.clips[decay_idx as usize];
    player.arm_bone(
        0,
        decay_idx,
        decay,
        ArmParams {
            requested_id: Some(ANIM_DECAY),
            blend: false,
            auto_vary: false,
            replay: 1,
            ..ArmParams::default()
        },
        clock,
    );
    // Never repeated: the instance is destroyed at this sequence's completion.
    if let Some(state) = player.bone_mut(0) {
        state.current.looping = false;
    }
}

/// The completion of a one-pass effect at a point (`0x744870`): start the model's `Decay` over
/// whatever plays and answer its span, or `None` where the model has none.
pub(crate) fn burst_decay(
    anims: &ModelAnimations,
    player: &mut AnimPlayer,
    clock: &AnimClock,
) -> Option<f32> {
    let decay_idx = anims.find_index(ANIM_DECAY)?;
    let decay = &anims.clips[decay_idx as usize];
    player.arm_bone(
        0,
        decay_idx,
        decay,
        ArmParams {
            requested_id: Some(ANIM_DECAY),
            blend: false,
            auto_vary: false,
            replay: 1,
            ..ArmParams::default()
        },
        clock,
    );
    if let Some(state) = player.bone_mut(0) {
        state.current.looping = false;
    }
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

    /// One clip of `anim_id` with the M2 loop flag `looping`, at `seq_index`.
    pub(crate) fn clip(anim_id: u16, seq_index: usize, looping: bool) -> AnimClip {
        AnimClip {
            anim_id,
            seq_index,
            looping,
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
        }
    }

    /// `IceShield_State`'s birth clamps: armed with +1 ms start outside callback walk, watching
    /// for the handover to `Hold`.
    #[test]
    fn state_arms_the_birth_and_watches_for_the_handover() {
        let mut player = AnimPlayer::default();
        let c = clip(0, 0, false);
        let life = FxAnimLife::arm(&mut player, 0, &c, FxStage::State, 1, &AnimClock::at(100));
        assert_eq!(life, FxAnimLife::Birth(0));
        let b = player.bone(0).expect("armed");
        assert!(!b.current.looping);
        assert_eq!(
            b.current.start_ms, 101,
            "0x826b00: spawn outside callback walk adds +1 ms"
        );
    }

    /// A Relive completion re-arms using a frequency-weighted variation draw (`0x826e60`) and
    /// starts at exact scene now with no +1 ms shift (`0x81c9df`).
    #[test]
    fn relive_rearm_picks_a_weighted_variation_with_no_plus_one_ms_shift() {
        let mut c0 = clip(0, 0, false);
        c0.frequency = 1;
        let mut c1 = clip(0, 1, false);
        c1.frequency = 32766;
        let anims = test_anims(&[c0.clone(), c1]);
        let mut app = App::new();
        app.init_resource::<Time>();
        app.init_resource::<AnimRng>();
        app.add_systems(Update, advance_fx_anim);
        let mut player = AnimPlayer::default();
        let life = FxAnimLife::arm(&mut player, 0, &c0, FxStage::Relive, 1, &AnimClock::at(0));
        let root = app.world_mut().spawn((life, FxRelive, player, anims)).id();
        // Spawn start_ms is 1, duration is 1000 -> end_ms is 1001.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(1000));
        app.update();
        assert_eq!(
            app.world()
                .get::<AnimPlayer>(root)
                .unwrap()
                .root()
                .and_then(|s| s.current.clip),
            Some(0),
            "at 1000 ms, the +1 ms spawn start has not reached end_ms (1001) yet"
        );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(1));
        app.update();
        let p = app.world().get::<AnimPlayer>(root).unwrap();
        let b = p.bone(0).unwrap();
        assert_eq!(
            b.current.clip,
            Some(1),
            "completion re-arm rolls the 32766/32767 weighted variation"
        );
        assert_eq!(
            b.current.start_ms, 1001,
            "callback-walk re-arm starts at exact scene now with no +1 ms shift"
        );
    }

    /// The clamp bit decides; a one-shot ends on the instance's span clock, not here.
    #[test]
    fn oneshot_follows_the_sequence_flag_only() {
        let mut clamped = AnimPlayer::default();
        let c0 = clip(0, 0, false);
        let life = FxAnimLife::arm(&mut clamped, 0, &c0, FxStage::OneShot, 1, &AnimClock::at(0));
        assert_eq!(life, FxAnimLife::Settled(0));
        assert!(!clamped.bone(0).unwrap().current.looping);

        let mut wrapping = AnimPlayer::default();
        let c1 = clip(0, 0, true);
        FxAnimLife::arm(
            &mut wrapping,
            0,
            &c1,
            FxStage::OneShot,
            1,
            &AnimClock::at(0),
        );
        assert!(wrapping.bone(0).unwrap().current.looping);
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
        let mut player = AnimPlayer::default();
        let c0 = clip(0, 0, true);
        let clock = AnimClock::at(0);
        player.arm_bone(0, 0, &c0, ArmParams::default(), &clock);
        let without = test_anims(std::slice::from_ref(&c0));
        assert_eq!(burst_decay(&without, &mut player, &clock), None);
        assert!(player.bone(0).unwrap().current.looping, "left alone");

        let with = test_anims(&[c0, clip(ANIM_DECAY, 1, true)]);
        assert_eq!(burst_decay(&with, &mut player, &clock), Some(1.0));
        let b = player.bone(0).unwrap();
        assert_eq!(b.current.clip, Some(1));
        assert!(!b.current.looping);
    }

    pub(crate) fn test_anims(clips: &[AnimClip]) -> ModelAnimations {
        ModelAnimations {
            clips: clips.to_vec(),
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }
}
