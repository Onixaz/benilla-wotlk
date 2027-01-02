//! 12340's two-slot per-bone animation player (`0x826b00`, `0x826c40`, `0x826dd0`, `0x832840`,
//! `0x82f0f0`, `0x832260`, `0x82e790`, `0x830fb0`).
//!
//! Each armed bone carries a current sequence slot (`+0x40`) and an outgoing blend slot (`+0x64`)
//! with a smoothstep blend weight `(3 - 2t) * t * t * amplitude` (`+0x9c..+0xa8`). Unarmed bones
//! inherit current, outgoing and (when both are empty) blend weight from their parent chain,
//! falling back to bone 0 (`0x82f51e`-`0x82f6ee`).

use benilla_assets::{AnimClip, ClipEvent, ModelAnimations};
use bevy::prelude::*;

/// The scene's integer-millisecond animation clock (`[scene+0xc]`, `[scene+0x10]`, `[scene+0x1c]`
/// bit 2).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnimClock {
    /// Current scene time in whole milliseconds (`[scene+0xc]`).
    pub now_ms: i64,
    /// Scene time at the previous frame (`now_ms - dt_ms`).
    pub prev_ms: i64,
    /// Frame step in whole milliseconds (`[scene+0x10]`).
    pub dt_ms: i64,
    /// `[scene+0x1c] & 4`: set only while the callback walk (`0x832260`) is running (`0x81c9df`,
    /// `0x81c9ff`). An arm outside the walk starts 1 ms later (`0x826bc2`-`0x826bde`).
    pub in_callback_walk: bool,
}

impl AnimClock {
    /// Snapshot of `Time` at its current elapsed ms, outside the callback walk.
    #[inline]
    pub fn from_time(time: &Time) -> Self {
        let now_ms = time.elapsed().as_millis() as i64;
        let dt_ms = time.delta().as_millis() as i64;
        Self {
            now_ms,
            prev_ms: now_ms - dt_ms,
            dt_ms,
            in_callback_walk: false,
        }
    }

    /// Scene clock at `now_ms`, outside the callback walk.
    #[inline]
    pub const fn at(now_ms: i64) -> Self {
        Self {
            now_ms,
            prev_ms: now_ms,
            dt_ms: 0,
            in_callback_walk: false,
        }
    }

    /// Scene clock at `now_ms`, inside the callback walk (`0x81c9df`).
    #[inline]
    pub const fn in_walk(now_ms: i64, prev_ms: i64) -> Self {
        Self {
            now_ms,
            prev_ms,
            dt_ms: now_ms - prev_ms,
            in_callback_walk: true,
        }
    }

    /// Advance the clock to `new_now_ms`.
    #[inline]
    pub fn advance_to(&mut self, new_now_ms: i64) {
        self.prev_ms = self.now_ms;
        self.now_ms = new_now_ms;
        self.dt_ms = (new_now_ms - self.prev_ms).max(0);
        self.in_callback_walk = false;
    }
}

/// Advances [`AnimClock`] from `Time::elapsed()` once per frame, ahead of the pose evaluator and
/// key walk (`0x81c9cd`).
pub fn advance_anim_clock(time: Res<Time>, mut clock: ResMut<AnimClock>) {
    let next = time.elapsed().as_millis() as i64;
    if time.delta().is_zero() {
        clock.prev_ms = next;
        clock.now_ms = next;
        clock.dt_ms = 0;
        clock.in_callback_walk = false;
    } else if next != clock.now_ms {
        clock.advance_to(next);
    }
}

/// Smoothstep blend weight `(3 - 2t) * t * t * amplitude` (`0x826cb7`-`0x826ce5`,
/// `0x82f727`-`0x82f771`, `0x8329da`-`0x832a06`), where `t = remaining_ms * inv_blend_ms`.
#[inline]
pub fn smoothstep_weight(remaining_ms: i64, inv_blend_ms: f32, amplitude: f32) -> f32 {
    let t = remaining_ms as f32 * inv_blend_ms;
    let s = if t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        (3.0 - (t + t)) * t * t
    };
    s * amplitude
}

/// One sequence slot (`0x24` bytes at `+0x40` or `+0x64` of a bone state).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnimSlot {
    /// Armed clip index into `ModelAnimations::clips` (`+0x08`; `None` == `0xffff`).
    pub clip: Option<u16>,
    /// Clamped sequence has ended (`+0x0a`).
    pub ended: bool,
    /// Armed with variation `-1`, so a looping completion rolls a new variation (`+0x0b`,
    /// `0x832d9a`).
    pub auto_vary: bool,
    /// Start time in scene ms (`+0x0c`).
    pub start_ms: i64,
    /// End time in scene ms (`+0x10`).
    pub end_ms: i64,
    /// Playback speed (`+0x14`, signed; 0 when held).
    pub rate: f32,
    /// Inverse playback speed (`+0x18`, `1 / rate` when `|rate| > 1e-5`, else `0`).
    pub inv_rate: f32,
    /// Starting offset in ms (`+0x1c`, 0 forward, `duration_ms * replay` reversed/held-end).
    pub offset_ms: i32,
    /// Rolled replay count `R >= 1` (`+0x20`).
    pub replay: u32,
    /// Cached clip length in whole ms.
    pub duration_ms: u32,
    /// Cached clip loop flag (`flags & 1 == 0`).
    pub looping: bool,
    /// Cached clip flag `0x80`, which clamps the slot as the outgoing one (`0x82f592`).
    pub outgoing_clamps: bool,
    /// Cached M2 file sequence index (`AnimClip::seq_index`).
    pub seq_index: u16,
    /// Cached `AnimationData.dbc` id (`AnimClip::anim_id`).
    pub anim_id: u16,
}

impl AnimSlot {
    /// Set up a slot's clock (`0x826b00`): applies `dir_flags` (0 forward, 1 reversed, 2 held at
    /// start, 3 held at end), computes `start_ms` (`+1` outside the callback walk), `end_ms`,
    /// `rate`, `inv_rate` and `offset_ms`.
    pub fn setup(
        clip_idx: u16,
        clip: &AnimClip,
        dir_flags: u16,
        time_ms: i32,
        mut rate: f32,
        replay: u32,
        auto_vary: bool,
        looping: Option<bool>,
        clock: &AnimClock,
    ) -> Self {
        let looping = looping.unwrap_or(clip.looping);
        let duration_ms = clip.duration_ms();
        let replay = replay.max(1);
        let total_len = duration_ms.saturating_mul(replay);
        // `0x826b59`-`0x826b68`: modes 1 and 3 negate rate before the offset sign test.
        if matches!(dir_flags, 1 | 3) {
            rate = -rate;
        }
        // `0x826b6f`-`0x826b7a`: negative rate starts at the full replay span's end.
        let offset_ms = if rate < 0.0 { total_len as i32 } else { 0 };
        // `0x826b7d`-`0x826b8d`: modes 2 and 3 hold still.
        if matches!(dir_flags, 2 | 3) {
            rate = 0.0;
        }
        // `0x826b8f`-`0x826ba4`: inverse speed is 0 when |rate| <= 1e-5 (`0x9ea558`).
        let (inv_rate, inv_abs_f64) = if rate.abs() > 1e-5 {
            (1.0 / rate, 1.0 / f64::from(rate).abs())
        } else {
            (0.0, 0.0)
        };
        // `0x826ba6`-`0x826bde`: scene now minus trunc(time * |inv|), plus 1 outside callback walk.
        let start_shift = (f64::from(time_ms) * inv_abs_f64).trunc() as i64;
        let mut start_ms = clock.now_ms - start_shift;
        if !clock.in_callback_walk {
            start_ms += 1;
        }
        // `0x826bed`-`0x826c26`: end = start + trunc(total_len * |inv|).
        let span_ms = (f64::from(total_len) * inv_abs_f64).trunc() as i64;
        let end_ms = start_ms + span_ms;
        Self {
            clip: Some(clip_idx),
            ended: false,
            auto_vary,
            start_ms,
            end_ms,
            rate,
            inv_rate,
            offset_ms,
            replay,
            duration_ms,
            looping,
            outgoing_clamps: clip.outgoing_clamps,
            seq_index: clip.seq_index as u16,
            anim_id: clip.anim_id,
        }
    }

    /// The slot's clip time in milliseconds at `now_ms` as its bone's current sequence
    /// (`0x82f464`-`0x82f506`): a clamped sequence (flag `0x1`, `0x82f476`) holds its last time.
    #[inline]
    pub fn sample_time_ms(&self, now_ms: i64) -> u32 {
        self.sample(now_ms, !self.looping)
    }

    /// The slot's clip time in milliseconds at `now_ms` as its bone's outgoing sequence
    /// (`0x82f580`-`0x82f628`), which only flag `0x80` clamps (`0x82f592`).
    #[inline]
    pub fn sample_outgoing_ms(&self, now_ms: i64) -> u32 {
        self.sample(now_ms, self.outgoing_clamps)
    }

    /// A clamped slot's time holds past its end; ahead of it, every pass of the replay count wraps
    /// at the sequence's length (`0x82f4c2`-`0x82f504`).
    fn sample(&self, now_ms: i64, clamps: bool) -> u32 {
        let duration = self.duration_ms;
        if duration == 0 {
            return 0;
        }
        // Held at a fixed offset (`rate == 0`, e.g. dir_flags 2/3 or a paused UI model): clamp
        // into `[0, duration]` so mode 3 holds the last frame even on the arm frame (`start = now+1`).
        if self.rate == 0.0 {
            return (self.offset_ms.max(0) as u32).min(duration);
        }
        let ended = clamps && self.end_ms <= now_ms;
        let at = if ended {
            self.end_ms
        } else {
            now_ms.max(self.start_ms)
        };
        let raw =
            ((at - self.start_ms) as f32 * self.rate).trunc() as i64 + i64::from(self.offset_ms);
        let duration = i64::from(duration);
        if ended {
            return raw.clamp(0, duration) as u32;
        }
        match raw.rem_euclid(duration) {
            // A reversed pass opens on the sequence's end, where 12340's remainder shows the first
            // pose for that millisecond.
            0 if self.rate < 0.0 && raw > 0 => duration as u32,
            time => time as u32,
        }
    }

    /// Evaluate the slot's clip time in seconds at `now_ms`.
    #[inline]
    pub fn sample_time_secs(&self, now_ms: i64) -> f32 {
        self.sample_time_ms(now_ms) as f32 / 1000.0
    }

    /// Speed-scaled single-pass period in whole milliseconds (`0x8322f0`-`0x83233e`).
    #[inline]
    pub fn period_ms(&self) -> i64 {
        let inv_abs = self.inv_rate.abs();
        if (inv_abs - 1.0).abs() >= 2.384_185_8e-7 {
            (inv_abs * self.duration_ms as f32).round_ties_even() as i64
        } else {
            i64::from(self.duration_ms)
        }
    }

    /// Number of full passes completed by `now_ms`.
    #[inline]
    pub fn completions(&self, now_ms: i64) -> u32 {
        if self.rate == 0.0 {
            return 0;
        }
        let period = self.period_ms();
        if period <= 0 {
            return 0;
        }
        let elapsed = now_ms - self.start_ms;
        if elapsed < 0 {
            0
        } else if !self.looping {
            if now_ms >= self.end_ms {
                self.replay
            } else {
                (elapsed / period) as u32
            }
        } else {
            ((elapsed + 1) / period) as u32
        }
    }

    /// Whether a clamped sequence has reached or passed its end at `now_ms`.
    #[inline]
    pub fn is_finished(&self, now_ms: i64) -> bool {
        self.clip.is_none() || self.ended || (!self.looping && self.end_ms <= now_ms)
    }

    /// The scene time of `ev` in this slot's first pass (`0x8310a6`-`0x8310d6`): the raw key ms
    /// less the start offset, scaled by the inverse speed at x87 (f64) precision and truncated.
    #[inline]
    fn key_scene_ms(&self, ev: &ClipEvent) -> i64 {
        let key_ms = ev.time_ms() - i64::from(self.offset_ms);
        self.start_ms + (key_ms as f64 * f64::from(self.inv_rate)).trunc() as i64
    }

    /// The clip time the slot has run to at `now_ms`, never wrapped (`0x826754`-`0x82677e`), so a
    /// loop on its second pass reads past its length.
    #[inline]
    pub fn run_ms(&self, now_ms: i64) -> i64 {
        let elapsed = (now_ms - self.start_ms).max(0);
        (elapsed as f32 * self.rate).trunc() as i64 + i64::from(self.offset_ms)
    }

    /// Starts the slot `ms` of clip time in, as the time argument of its arm does
    /// (`0x826ba6`-`0x826bde`).
    pub fn start_in(&mut self, ms: i32) {
        let shift = (f64::from(ms) * f64::from(self.inv_rate).abs()).trunc() as i64;
        self.start_ms -= shift;
        self.end_ms -= shift;
    }
}

/// One armed bone's two-slot animation state (`0xac` bytes at `[model+0x94]`).
#[derive(Clone, Copy, Debug, Default)]
pub struct BoneAnimState {
    /// Its place in the walk's list: a bone goes to the head as its first sequence is armed
    /// (`0x826d86`-`0x826dc4`) and stays there over later ones, so a higher link is walked first.
    link: u32,
    /// Current sequence slot (`+0x40`).
    pub current: AnimSlot,
    /// Outgoing blend sequence slot (`+0x64`).
    pub outgoing: AnimSlot,
    /// Scene time in ms when the blend finishes (`+0x9c`).
    pub blend_end_ms: i64,
    /// `1.0 / blend_duration_ms`, or `1.0` for a 0 ms blend (`+0xa0`).
    pub inv_blend_ms: f32,
    /// Maximum blend weight (`+0xa4`: `1.0` for primary/clear, `0.75` for outgoing-only).
    pub amplitude: f32,
    /// Last evaluated blend weight (`+0xa8`).
    pub blend_weight: f32,
    /// Raw requested `AnimationData.dbc` id before fallback (`+0x90`).
    pub requested_id: Option<u16>,
    /// Fallback direction mode applied at the arm (`0x826b00`), kept for rate updates.
    pub dir_flags: u16,
}

impl BoneAnimState {
    /// Blend weight of this bone's outgoing slot at `now_ms`, before the same-clip/same-time zero
    /// check (`0x826c9f`-`0x826ce5`).
    #[inline]
    pub fn raw_blend_weight(&self, now_ms: i64) -> f32 {
        if self.current.clip.is_none() && self.outgoing.clip.is_none() {
            return 0.0;
        }
        let remaining = self.blend_end_ms - now_ms;
        if remaining <= 0 {
            return 0.0;
        }
        smoothstep_weight(remaining, self.inv_blend_ms, self.amplitude)
    }
}

/// Per-bone evaluated slots after inheritance (`0x82f0f0`), fed to the pose evaluator and
/// attachment/emitter/ribbon track samplers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EvaluatedBone {
    pub current_clip: Option<u16>,
    pub current_time_ms: u32,
    pub source_bone: u16,
    pub outgoing_clip: Option<u16>,
    pub outgoing_time_ms: u32,
    pub blend_weight: f32,
}

/// One fired event key produced by [`AnimPlayer::walk_callbacks`] (`0x830fb0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkedKey {
    pub bone_state: u16,
    pub clip_idx: u16,
    pub event_idx: usize,
    pub anim_id: u16,
    pub scene_ms: i64,
}

/// One sequence completion produced by [`AnimPlayer::walk_callbacks`] (`0x82e790`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkedCompletion {
    pub bone_state: u16,
    pub clip_idx: u16,
    pub anim_id: u16,
    pub requested_id: Option<u16>,
    pub start_ms: i64,
    /// `end_ms - pass_end`, ms past the pass end (`0x8323d2`).
    pub overshoot_ms: i64,
}

/// A passenger's claim on a vehicle key bone (`0x756d10`) and the ride loop it plays there.
#[derive(Clone, Copy, Debug)]
struct VehicleKeyRide {
    rider: Entity,
    key_bone: u8,
    bone: u16,
    clip_idx: u16,
}

/// 12340's two-slot per-bone animation player for every M2 instance: doodads, GameObjects, spell
/// effects, units, mounts, posed items, and portrait/UI booths.
#[derive(Component, Clone, Debug, Default)]
pub struct AnimPlayer {
    /// Armed bones, kept sorted ascending by bone index; unarmed bones inherit their parent chain.
    armed: Vec<(u16, BoneAnimState)>,
    /// Bones linked so far, the next one's [`BoneAnimState::link`].
    links: u32,
    /// Frozen timestamp in scene ms (`[model+0x64]`, `0x735dd0`): `None` when running; when `Some`,
    /// both slots' `start_ms`/`end_ms` shift with scene time while `blend_end_ms` does not
    /// (`0x82f455`, `0x82f571`), and the callback walk is skipped (`0x832269`).
    frozen_at_ms: Option<i64>,
    /// Vehicle passenger claims on key bones (`0x756f80`, `0x747980`), empty on non-vehicles.
    vehicle_rides: Vec<VehicleKeyRide>,
}

/// Options for [`AnimPlayer::arm_bone`].
#[derive(Clone, Copy, Debug)]
pub struct ArmParams {
    pub requested_id: Option<u16>,
    pub dir_flags: u16,
    pub time_ms: i32,
    pub rate: f32,
    pub blend: bool,
    pub auto_vary: bool,
    pub replay: u32,
    /// Overrides `clip.looping` when `Some` (e.g. a clamped one-shot fallback onto a looping clip).
    pub looping: Option<bool>,
}

impl Default for ArmParams {
    fn default() -> Self {
        Self {
            requested_id: None,
            dir_flags: 0,
            time_ms: 0,
            rate: 1.0,
            blend: false,
            auto_vary: false,
            replay: 1,
            looping: None,
        }
    }
}

impl AnimPlayer {
    /// All currently armed `(bone, state)` entries in ascending bone order.
    #[inline]
    pub fn armed_bones(&self) -> &[(u16, BoneAnimState)] {
        &self.armed
    }

    /// Whether no bone has an armed slot.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.armed.is_empty()
    }

    /// Look up the armed state for `bone`, if any.
    #[inline]
    pub fn bone(&self, bone: u16) -> Option<&BoneAnimState> {
        self.armed
            .binary_search_by_key(&bone, |&(b, _)| b)
            .ok()
            .map(|i| &self.armed[i].1)
    }

    /// Mutable reference to `bone`'s armed state, if present.
    #[inline]
    pub fn bone_mut(&mut self, bone: u16) -> Option<&mut BoneAnimState> {
        self.armed
            .binary_search_by_key(&bone, |&(b, _)| b)
            .ok()
            .map(|i| &mut self.armed[i].1)
    }

    fn bone_or_insert(&mut self, bone: u16) -> &mut BoneAnimState {
        match self.armed.binary_search_by_key(&bone, |&(b, _)| b) {
            Ok(i) => &mut self.armed[i].1,
            Err(i) => {
                let state = BoneAnimState {
                    link: self.links,
                    ..Default::default()
                };
                self.links = self.links.wrapping_add(1);
                self.armed.insert(i, (bone, state));
                &mut self.armed[i].1
            }
        }
    }

    /// Root bone (bone 0) state, if armed.
    #[inline]
    pub fn root(&self) -> Option<&BoneAnimState> {
        self.armed.first().filter(|&&(b, _)| b == 0).map(|(_, s)| s)
    }

    /// Currently armed clip index on bone 0.
    #[inline]
    pub fn root_clip(&self) -> Option<u16> {
        self.root().and_then(|s| s.current.clip)
    }

    /// Currently armed clip index on `bone`.
    #[inline]
    pub fn bone_clip(&self, bone: u16) -> Option<u16> {
        self.bone(bone).and_then(|s| s.current.clip)
    }

    /// Whether the model's clock is frozen (`[model+0x64] != 0`).
    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.frozen_at_ms.is_some()
    }

    /// Freeze or thaw this model's sequence clocks (`0x735dd0`).
    pub fn set_frozen(&mut self, frozen: bool, now_ms: i64) {
        if frozen {
            if self.frozen_at_ms.is_none() {
                self.frozen_at_ms = Some(now_ms);
            }
        } else {
            self.frozen_at_ms = None;
        }
    }

    /// Goes on at `now_ms` from where this player stood at `since_ms`, as a model frame's scene
    /// that stood from `since_ms` to `now_ms` goes on from its time when it stopped
    /// ([`super::resume_scene`]). A slot armed before the stop moves on by the whole span; one
    /// armed while it stood was armed at the scene's standing time, so it opens now. Each slot's
    /// start and end move together, the blend's end with the current slot, a freeze's stamp as a
    /// slot does, so every sample, blend weight and loop end reads as it did when the scene
    /// stopped.
    pub fn resume_clock(&mut self, since_ms: i64, now_ms: i64) {
        let shift = |t: i64| now_ms - t.max(since_ms);
        for (_, state) in &mut self.armed {
            let current = shift(state.current.start_ms);
            state.current.start_ms += current;
            state.current.end_ms += current;
            let outgoing = shift(state.outgoing.start_ms);
            state.outgoing.start_ms += outgoing;
            state.outgoing.end_ms += outgoing;
            state.blend_end_ms += current;
        }
        if let Some(at) = &mut self.frozen_at_ms {
            *at += shift(*at);
        }
    }

    /// Stop all sequences on all bones.
    pub fn stop_all(&mut self) {
        self.armed.clear();
    }

    /// Arm the current slot on `bone` (`0x826c40` + `0x826b00`).
    pub fn arm_bone(
        &mut self,
        bone: u16,
        clip_idx: u16,
        clip: &AnimClip,
        params: ArmParams,
        clock: &AnimClock,
    ) {
        let state = self.bone_or_insert(bone);
        if !params.blend {
            // `0x826c7a`: blend off empties the outgoing slot.
            state.outgoing.clip = None;
        } else if !(state.current.ended && state.current.clip == Some(clip_idx)) {
            // `0x826c85`-`0x826c8f`: ended same-sequence arm copies nothing.
            // `0x826c95`-`0x826cf6`: keep existing outgoing blend strictly above 0.5 (`== 0.5` replaces).
            let keep_outgoing =
                state.outgoing.clip.is_some() && state.raw_blend_weight(clock.now_ms) > 0.5;
            if !keep_outgoing {
                // `0x826cf8`-`0x826d45`: copy current to outgoing, end = now + blendTime, amp = 1.
                // On bone 0's initial arm (`current` empty), there is no parent bone or prior
                // sequence to blend out of (`0x82f690` mirrors current onto outgoing -> weight 0).
                if bone == 0 && state.current.clip.is_none() {
                    state.outgoing.clip = None;
                    state.blend_end_ms = 0;
                } else {
                    state.outgoing = state.current;
                    let blend_ms = clip.blend_time_ms();
                    state.blend_end_ms = clock.now_ms + i64::from(blend_ms);
                    state.inv_blend_ms = if blend_ms != 0 {
                        1.0 / blend_ms as f32
                    } else {
                        1.0
                    };
                    state.amplitude = 1.0;
                }
            }
        }
        state.current = AnimSlot::setup(
            clip_idx,
            clip,
            params.dir_flags,
            params.time_ms,
            params.rate,
            params.replay,
            params.auto_vary,
            params.looping,
            clock,
        );
        state.requested_id = params.requested_id.or(Some(clip.anim_id));
        state.dir_flags = params.dir_flags;
        // `0x826d6a`-`0x826d83`: mark ended immediately if start == end or clamped end <= now.
        if state.current.start_ms == state.current.end_ms
            || (!state.current.looping && state.current.end_ms <= clock.now_ms)
        {
            state.current.ended = true;
        }
    }

    /// Arm `anim_id` on bone 0 with variation -1 (`0x832ab0`): a variation by frequency (`0x826e60`)
    /// and its replay count. Returns the clip armed, `None` when the model has no such sequence.
    pub fn arm_sequence(
        &mut self,
        anims: &ModelAnimations,
        anim_id: u16,
        blend: bool,
        rng: &mut benilla_assets::AnimRng,
        clock: &AnimClock,
    ) -> Option<u16> {
        let clip_idx = anims.pick_variation_index(anim_id, rng.draw())?;
        let clip = &anims.clips[usize::from(clip_idx)];
        let params = ArmParams {
            requested_id: Some(anim_id),
            blend,
            auto_vary: true,
            replay: rng.replay_count(clip.replay),
            ..ArmParams::default()
        };
        self.arm_bone(0, clip_idx, clip, params, clock);
        Some(clip_idx)
    }

    /// Arm the outgoing slot alone on `bone` (`0x826dd0`): amplitude `0.75` over the sequence's
    /// own length (`duration_ms`). Used by the wound flinch.
    pub fn arm_outgoing(
        &mut self,
        bone: u16,
        clip_idx: u16,
        clip: &AnimClip,
        dir_flags: u16,
        time_ms: i32,
        rate: f32,
        replay: u32,
        clock: &AnimClock,
    ) {
        let state = self.bone_or_insert(bone);
        let dur_ms = clip.duration_ms();
        // `0x826dfe`-`0x826e35`: end = now + duration, inv = 1/duration (1 if 0), amplitude = 0.75.
        state.blend_end_ms = clock.now_ms + i64::from(dur_ms);
        state.inv_blend_ms = if dur_ms != 0 {
            1.0 / dur_ms as f32
        } else {
            1.0
        };
        state.amplitude = 0.75;
        state.outgoing = AnimSlot::setup(
            clip_idx, clip, dir_flags, time_ms, rate, replay, false, None, clock,
        );
    }

    /// Clear `bone` (`0x832840`). Root bone 0 cannot be cleared (`0x8328f2`);
    /// 12340 refuses any bone without a parent (`0x832907`), which no caller here asks for. With `primary = true`
    /// and `blend = true`, copies current to outgoing over 150 ms (`0x96`) under the same `> 0.5`
    /// rule (`0x8329ba`-`0x832a50`).
    pub fn clear_bone(&mut self, bone: u16, blend: bool, primary: bool, clock: &AnimClock) {
        if bone == 0 {
            return;
        }
        let Ok(idx) = self.armed.binary_search_by_key(&bone, |&(b, _)| b) else {
            return;
        };
        let state = &mut self.armed[idx].1;
        if !primary {
            // `0x832a87`-`0x832aa1`: clear outgoing slot only.
            state.outgoing = AnimSlot::default();
            if state.current.clip.is_none() {
                self.armed.remove(idx);
            }
            return;
        }
        if blend {
            let keep_outgoing =
                state.outgoing.clip.is_some() && state.raw_blend_weight(clock.now_ms) > 0.5;
            if !keep_outgoing {
                state.outgoing = state.current;
                state.blend_end_ms = clock.now_ms + 150;
                state.inv_blend_ms = 1.0 / 150.0;
                state.amplitude = 1.0;
            }
        } else {
            state.outgoing.clip = None;
        }
        state.current = AnimSlot::default();
        state.requested_id = None;
        state.dir_flags = 0;
        if state.outgoing.clip.is_none() {
            self.armed.remove(idx);
        }
    }

    /// Arm a static/paused pose at `time_ms` on `bone` with no blend (for frozen portraits,
    /// `<Model>` panes, and settled corpses).
    pub fn arm_held(
        &mut self,
        bone: u16,
        clip_idx: u16,
        clip: &AnimClip,
        time_ms: i32,
        clock: &AnimClock,
    ) {
        self.arm_bone(
            bone,
            clip_idx,
            clip,
            ArmParams {
                requested_id: Some(clip.anim_id),
                dir_flags: 0,
                time_ms: 0,
                rate: 0.0,
                blend: false,
                auto_vary: false,
                replay: 1,
                looping: None,
            },
            clock,
        );
        if let Some(state) = self.bone_mut(bone) {
            state.current.offset_ms = time_ms.clamp(0, clip.duration_ms() as i32);
            state.current.ended = true;
        }
    }

    /// Update the playback speed on `bone`'s current slot continuously without jumping phase
    /// (`0x827000`).
    ///
    /// Deviation, the maintainer's call: at speed zero the slot holds its frame until a speed is set
    /// again. 12340 puts both the slot's start and its end at now (`0x82713f`, `0x82716c`), which
    /// drops the pose back to the slot's opening frame.
    pub fn set_bone_speed(&mut self, bone: u16, new_rate: f32, now_ms: i64) {
        let Some(state) = self.bone_mut(bone) else {
            return;
        };
        let slot = &mut state.current;
        if slot.clip.is_none() || slot.rate.to_bits() == new_rate.to_bits() {
            return;
        }
        let total_len = slot.duration_ms.saturating_mul(slot.replay.max(1));
        if new_rate.abs() <= 1e-5 {
            // Stilling the clip holds the current animation frame at `now_ms` without completing it.
            slot.offset_ms = slot.sample_time_ms(now_ms) as i32;
            slot.start_ms = now_ms;
            slot.end_ms = i64::MAX;
            slot.rate = 0.0;
            slot.inv_rate = 0.0;
            return;
        }
        let inv_rate = 1.0 / new_rate;
        let inv_abs_f64 = 1.0 / f64::from(new_rate).abs();
        let travelled = if slot.rate.abs() <= 1e-5 {
            let cur = i64::from(slot.offset_ms.max(0));
            if new_rate < 0.0 {
                slot.offset_ms = total_len as i32;
                (i64::from(total_len) - cur).max(0)
            } else {
                slot.offset_ms = 0;
                cur
            }
        } else {
            let elapsed_wall = (now_ms - slot.start_ms).max(0);
            if slot.rate.signum() == new_rate.signum() {
                (elapsed_wall as f32 * slot.rate.abs()).trunc() as i64
            } else {
                let cur = i64::from(slot.sample_time_ms(now_ms));
                if new_rate < 0.0 {
                    slot.offset_ms = total_len as i32;
                    (i64::from(total_len) - cur).max(0)
                } else {
                    slot.offset_ms = 0;
                    cur
                }
            }
        };
        let shift = (travelled as f64 * inv_abs_f64).trunc() as i64;
        let new_start = now_ms - shift;
        let span_ms = (f64::from(total_len) * inv_abs_f64).trunc() as i64;
        slot.start_ms = new_start;
        slot.end_ms = new_start + span_ms;
        slot.rate = new_rate;
        slot.inv_rate = inv_rate;
    }

    /// Shift `bone`'s current slot to `seek_ms` at `now_ms`.
    pub fn seek_bone_ms(&mut self, bone: u16, seek_ms: i32, now_ms: i64) {
        let Some(state) = self.bone_mut(bone) else {
            return;
        };
        let slot = &mut state.current;
        if slot.clip.is_none() {
            return;
        }
        if slot.rate == 0.0 {
            slot.offset_ms = seek_ms.clamp(0, slot.duration_ms as i32);
            return;
        }
        let inv_abs = 1.0 / f64::from(slot.rate).abs();
        let total_len = slot.duration_ms.saturating_mul(slot.replay.max(1));
        let distance = if slot.rate < 0.0 {
            (i64::from(slot.offset_ms) - i64::from(seek_ms)).max(0)
        } else {
            i64::from(seek_ms).max(0)
        };
        let start_ms = now_ms - (distance as f64 * inv_abs).trunc() as i64;
        let span_ms = (f64::from(total_len) * inv_abs).trunc() as i64;
        slot.start_ms = start_ms;
        slot.end_ms = start_ms + span_ms;
        slot.ended = !slot.looping && slot.end_ms <= now_ms;
    }

    /// Advance the freeze shift (`0x82f401`-`0x82f461`, `0x82f571`-`0x82f57d`) and expire finished
    /// outgoing slots (`0x82f636`-`0x82f644`) at `now_ms`.
    pub fn step_clocks(&mut self, now_ms: i64) {
        // `0x82f401`-`0x82f415`: on a frozen model, both slots' start and end move by scene delta;
        // `blend_end_ms` does not.
        if let Some(last) = self.frozen_at_ms {
            if now_ms != 0 {
                let delta = now_ms - last;
                self.frozen_at_ms = Some(now_ms);
                if delta != 0 {
                    for (_, state) in &mut self.armed {
                        if state.current.clip.is_some() {
                            state.current.start_ms += delta;
                            state.current.end_ms += delta;
                        }
                        if state.outgoing.clip.is_some() {
                            state.outgoing.start_ms += delta;
                            state.outgoing.end_ms += delta;
                        }
                    }
                }
            }
        }
        // Expire outgoing slots whose blend end has been reached (`0x82f636`-`0x82f644`) and update
        // cached blend weights on armed bones.
        self.armed.retain_mut(|(bone, state)| {
            if state.outgoing.clip.is_some() && now_ms >= state.blend_end_ms {
                state.outgoing.clip = None;
            }
            if state.current.clip.is_some() || state.outgoing.clip.is_some() {
                let remaining = state.blend_end_ms - now_ms;
                state.blend_weight = if remaining <= 0 || state.outgoing.clip.is_none() {
                    0.0
                } else {
                    let cur_t = state.current.sample_time_ms(now_ms);
                    let out_t = state.outgoing.sample_outgoing_ms(now_ms);
                    if state.current.clip == state.outgoing.clip && cur_t == out_t {
                        0.0
                    } else {
                        smoothstep_weight(remaining, state.inv_blend_ms, state.amplitude)
                    }
                };
                true
            } else {
                *bone == 0
            }
        });
    }

    /// Evaluate every bone in `0..parents.len()` into `out`, applying 12340's exact inheritance
    /// rules (`0x82f51e`-`0x82f771`).
    pub fn evaluate_bones(&self, parents: &[i16], now_ms: i64, out: &mut Vec<EvaluatedBone>) {
        let nbones = parents.len();
        out.clear();
        out.resize(nbones, EvaluatedBone::default());
        if nbones == 0 {
            return;
        }
        let mut cursor = 0usize;
        for (i, &parent_raw) in parents.iter().enumerate() {
            let bone_u16 = i as u16;
            let armed = if cursor < self.armed.len() && self.armed[cursor].0 == bone_u16 {
                let s = &self.armed[cursor].1;
                cursor += 1;
                Some(s)
            } else {
                None
            };
            let parent_idx = usize::try_from(parent_raw).ok().filter(|&p| p < i);

            // 1. Current slot (`0x82f440`-`0x82f55f`).
            let (current_clip, current_time_ms, source_bone) =
                if let Some(s) = armed.filter(|s| s.current.clip.is_some()) {
                    (s.current.clip, s.current.sample_time_ms(now_ms), bone_u16)
                } else if let Some(p) = parent_idx {
                    let pb = out[p];
                    (pb.current_clip, pb.current_time_ms, pb.source_bone)
                } else if i > 0 {
                    let rb = out[0];
                    (rb.current_clip, rb.current_time_ms, rb.source_bone)
                } else {
                    (None, 0, 0)
                };

            // 2. Outgoing slot (`0x82f563`-`0x82f69a`).
            let (outgoing_clip, outgoing_time_ms) =
                if let Some(s) = armed.filter(|s| s.outgoing.clip.is_some()) {
                    (s.outgoing.clip, s.outgoing.sample_outgoing_ms(now_ms))
                } else if let Some(p) = parent_idx {
                    let pb = out[p];
                    (pb.outgoing_clip, pb.outgoing_time_ms)
                } else if i > 0 {
                    let rb = out[0];
                    (rb.outgoing_clip, rb.outgoing_time_ms)
                } else {
                    // `0x82f690`-`0x82f69a`: bone 0 with empty outgoing mirrors its current slot.
                    (current_clip, current_time_ms)
                };

            // 3. Blend weight (`0x82f69e`-`0x82f771`).
            let own_slot = armed.filter(|s| s.current.clip.is_some() || s.outgoing.clip.is_some());
            let blend_weight = if let Some(s) = own_slot {
                let remaining = s.blend_end_ms - now_ms;
                if remaining <= 0
                    || (current_clip == outgoing_clip && current_time_ms == outgoing_time_ms)
                {
                    0.0
                } else {
                    smoothstep_weight(remaining, s.inv_blend_ms, s.amplitude)
                }
            } else if let Some(p) = parent_idx {
                out[p].blend_weight
            } else if i > 0 {
                out[0].blend_weight
            } else {
                0.0
            };

            out[i] = EvaluatedBone {
                current_clip,
                current_time_ms,
                source_bone,
                outgoing_clip,
                outgoing_time_ms,
                blend_weight,
            };
        }
    }

    /// Evaluate a single bone's inherited `(current, outgoing, blend_weight)` as a
    /// [`benilla_formats::TrackClock`] for attachment visibility, particle emitters and ribbons
    /// (`0x82b280`, `0x82b3ca`).
    pub fn bone_clock(
        &self,
        bone: u16,
        anims: &ModelAnimations,
        now_ms: i64,
    ) -> benilla_formats::TrackClock {
        let parents = &anims.pose.bone_parents;
        if parents.is_empty() || self.armed.len() <= 1 && self.root().is_some() {
            // Fast path: only bone 0 is armed (or boneless model).
            let Some(s) = self.root() else {
                return benilla_formats::TrackClock::primary(anims.idle_seq(), 0.0);
            };
            let cur_seq = s
                .current
                .clip
                .and_then(|c| anims.clip(c))
                .map(|c| c.seq_index)
                .or_else(|| anims.idle_seq());
            let cur_t = s.current.sample_time_secs(now_ms);
            if s.outgoing.clip.is_some() && s.blend_end_ms > now_ms {
                let out_seq = s
                    .outgoing
                    .clip
                    .and_then(|c| anims.clip(c))
                    .map(|c| c.seq_index);
                let out_t = s.outgoing.sample_outgoing_ms(now_ms) as f32 / 1000.0;
                let w = if cur_seq == out_seq
                    && s.current.sample_time_ms(now_ms) == s.outgoing.sample_outgoing_ms(now_ms)
                {
                    0.0
                } else {
                    smoothstep_weight(s.blend_end_ms - now_ms, s.inv_blend_ms, s.amplitude)
                };
                return benilla_formats::TrackClock {
                    seq: cur_seq,
                    time: cur_t,
                    secondary_seq: out_seq,
                    secondary_time: out_t,
                    blend: w,
                };
            }
            return benilla_formats::TrackClock::primary(cur_seq, cur_t);
        }
        // General path: walk parent chain from `bone` up to the nearest armed ancestor (or bone 0).
        let mut chain = [0u16; 64];
        let mut len = 0usize;
        let mut at = usize::from(bone).min(parents.len() - 1);
        for _ in 0..chain.len() {
            chain[len] = at as u16;
            len += 1;
            match parents
                .get(at)
                .copied()
                .and_then(|p| usize::try_from(p).ok())
                .filter(|&p| p < at)
            {
                Some(p) => at = p,
                None => break,
            }
        }
        // Evaluate root bone 0 first if it wasn't at the top of `chain`.
        let mut eval = if chain[len - 1] != 0 {
            self.eval_single_root(now_ms)
        } else {
            EvaluatedBone::default()
        };
        for &b in chain[..len].iter().rev() {
            let armed = self.bone(b);
            let (cur_c, cur_t, src) = if let Some(s) = armed.filter(|s| s.current.clip.is_some()) {
                (s.current.clip, s.current.sample_time_ms(now_ms), b)
            } else {
                (eval.current_clip, eval.current_time_ms, eval.source_bone)
            };
            let (out_c, out_t) = if let Some(s) = armed.filter(|s| s.outgoing.clip.is_some()) {
                (s.outgoing.clip, s.outgoing.sample_outgoing_ms(now_ms))
            } else if b == 0 {
                (cur_c, cur_t)
            } else {
                (eval.outgoing_clip, eval.outgoing_time_ms)
            };
            let w = if let Some(s) =
                armed.filter(|s| s.current.clip.is_some() || s.outgoing.clip.is_some())
            {
                let remaining = s.blend_end_ms - now_ms;
                if remaining <= 0 || (cur_c == out_c && cur_t == out_t) {
                    0.0
                } else {
                    smoothstep_weight(remaining, s.inv_blend_ms, s.amplitude)
                }
            } else {
                eval.blend_weight
            };
            eval = EvaluatedBone {
                current_clip: cur_c,
                current_time_ms: cur_t,
                source_bone: src,
                outgoing_clip: out_c,
                outgoing_time_ms: out_t,
                blend_weight: w,
            };
        }
        let seq = eval
            .current_clip
            .and_then(|c| anims.clip(c))
            .map(|c| c.seq_index)
            .or_else(|| anims.idle_seq());
        let secondary_seq = (eval.blend_weight > 0.0)
            .then(|| {
                eval.outgoing_clip
                    .and_then(|c| anims.clip(c))
                    .map(|c| c.seq_index)
            })
            .flatten();
        benilla_formats::TrackClock {
            seq,
            time: eval.current_time_ms as f32 / 1000.0,
            secondary_seq,
            secondary_time: eval.outgoing_time_ms as f32 / 1000.0,
            blend: if secondary_seq.is_some() {
                eval.blend_weight
            } else {
                0.0
            },
        }
    }

    fn eval_single_root(&self, now_ms: i64) -> EvaluatedBone {
        let Some(s) = self.root() else {
            return EvaluatedBone::default();
        };
        let cur_c = s.current.clip;
        let cur_t = if cur_c.is_some() {
            s.current.sample_time_ms(now_ms)
        } else {
            0
        };
        let (out_c, out_t) = if s.outgoing.clip.is_some() {
            (s.outgoing.clip, s.outgoing.sample_outgoing_ms(now_ms))
        } else {
            (cur_c, cur_t)
        };
        let remaining = s.blend_end_ms - now_ms;
        let w = if remaining <= 0 || (cur_c == out_c && cur_t == out_t) {
            0.0
        } else {
            smoothstep_weight(remaining, s.inv_blend_ms, s.amplitude)
        };
        EvaluatedBone {
            current_clip: cur_c,
            current_time_ms: cur_t,
            source_bone: 0,
            outgoing_clip: out_c,
            outgoing_time_ms: out_t,
            blend_weight: w,
        }
    }

    /// Bone 0's playing `(seq_index, time_secs)` for material/UV/tint/light samplers (`0x82f0f0`).
    pub fn playing_seq(&self, anims: &ModelAnimations, now_ms: i64) -> Option<(usize, f32)> {
        if let Some(s) = self.root() {
            if let Some(clip_idx) = s.current.clip {
                if let Some(clip) = anims.clip(clip_idx) {
                    return Some((clip.seq_index, s.current.sample_time_secs(now_ms)));
                }
            }
        }
        anims.idle_seq().map(|seq| (seq, 0.0))
    }

    /// 12340's callback walk (`0x832260`, `0x82e790`, `0x830fb0`, `0x8321e0`) over `(now_ms - dt_ms, now_ms]`.
    ///
    /// Runs event callbacks (`0x830fb0`) and sequence completion callbacks (`0x82e790`) in
    /// ascending millisecond order. A pass end drops earlier queued keys in the same window when
    /// `pass_end != top` (`0x82e7ce`-`0x82e7e8`). After draining the queued callbacks (`0x832415`),
    /// the walk resumes from `top` (`0x83241f`-`0x832424`), so a sequence re-armed inside
    /// `on_completion` (which receives an `in_callback_walk = true` clock, starting at `now_ms`
    /// without `+1`) fires its 0 ms key in the same frame!
    pub fn walk_callbacks(
        &mut self,
        anims: &ModelAnimations,
        now_ms: i64,
        dt_ms: i64,
        has_event_callback: bool,
        mut on_event: impl FnMut(WalkedKey),
        mut on_completion: impl FnMut(&mut Self, WalkedCompletion, &AnimClock),
    ) {
        if self.frozen_at_ms.is_some() || dt_ms <= 0 {
            return; // `0x832269`, `0x83229c`
        }
        let end_ms = now_ms;
        let mut start_ms = now_ms - dt_ms;
        let cb_clock = AnimClock::in_walk(now_ms, start_ms);

        #[derive(Clone, Copy)]
        enum Queued {
            Event(WalkedKey),
            Sequence(WalkedCompletion),
        }
        let mut queued: Vec<Queued> = Vec::new();

        // Guard against pathological 0-step loops; normal frames iterate 1-4 times.
        for _ in 0..64 {
            if start_ms >= end_ms {
                break;
            }
            let mut top = end_ms;
            queued.clear();

            let mut below = u32::MAX;
            while let Some(&(bone, ref state)) = self
                .armed
                .iter()
                .filter(|(_, s)| s.link < below)
                .max_by_key(|(_, s)| s.link)
            {
                below = state.link;
                let slot = &state.current;
                let Some(clip_idx) = slot.clip else {
                    continue;
                };
                if slot.ended {
                    continue; // `0x8322e3`-`0x8322ea`
                }
                let Some(clip) = anims.clip(clip_idx) else {
                    continue;
                };
                let period_ms = slot.period_ms();
                if period_ms <= 0 {
                    continue; // `0x832341`-`0x832343`
                }
                let (loop_offset, pass_end, has_end) = if !slot.looping {
                    let pe = slot.end_ms;
                    (0i64, pe, pe <= top) // `0x83234f`-`0x83235f`
                } else {
                    // `0x832364`-`0x8323a0`
                    let base = start_ms.max(slot.start_ms);
                    let k = (base - slot.start_ms) / period_ms;
                    let lo = k * period_ms;
                    let pe = slot.start_ms + (k + 1) * period_ms - 1;
                    (lo, pe, pe > start_ms && pe <= top)
                };

                // Event walk (`0x830fb0` at `0x8323bf`).
                if has_event_callback && !clip.events.is_empty() {
                    let event_period = if !slot.looping { 0 } else { period_ms };
                    for (ev_idx, ev) in clip.events.iter().enumerate() {
                        if !anims.pose.event_matches_bone(bone, ev.bone) {
                            continue; // `0x83104d`-`0x83108c`
                        }
                        let mut offset = loop_offset;
                        loop {
                            let time = offset + slot.key_scene_ms(ev);
                            if time > start_ms && time <= top {
                                if time != top {
                                    queued.clear();
                                    top = time;
                                }
                                queued.push(Queued::Event(WalkedKey {
                                    bone_state: bone,
                                    clip_idx,
                                    event_idx: ev_idx,
                                    anim_id: clip.anim_id,
                                    scene_ms: time,
                                }));
                            }
                            offset += event_period;
                            if event_period == 0 || (slot.start_ms + offset) > top {
                                break;
                            }
                        }
                    }
                }

                // Sequence completion (`0x82e790` at `0x8323dc`).
                if has_end && anims.pose.bone_has_completion(bone) {
                    if pass_end != top {
                        // `0x82e7ce`-`0x82e7e8`: drop earlier queued keys when pass_end differs from top.
                        queued.clear();
                        top = pass_end;
                    }
                    queued.push(Queued::Sequence(WalkedCompletion {
                        bone_state: bone,
                        clip_idx,
                        anim_id: clip.anim_id,
                        requested_id: state.requested_id,
                        start_ms: slot.start_ms,
                        overshoot_ms: end_ms - pass_end,
                    }));
                }
            }

            if queued.is_empty() {
                break; // `0x83240a`-`0x832411`
            }

            // Drain queued callbacks (`0x832415` -> `0x8321e0`).
            for item in queued.drain(..) {
                match item {
                    Queued::Event(key) => on_event(key),
                    Queued::Sequence(comp) => {
                        let valid = self.bone(comp.bone_state).is_some_and(|s| {
                            s.current.clip == Some(comp.clip_idx)
                                && s.current.start_ms == comp.start_ms
                        });
                        if !valid {
                            continue;
                        }
                        if let Some(s) = self.bone_mut(comp.bone_state) {
                            if !s.current.looping {
                                s.current.ended = true; // `0x832049`
                            }
                        }
                        on_completion(self, comp, &cb_clock);
                    }
                }
            }

            // `0x83241f`-`0x832424`: re-walk `(top, end_ms]`.
            if top <= start_ms {
                // Safety: prevent stall if a clamped completion ended at or before `start_ms`.
                start_ms += 1;
            } else {
                start_ms = top;
            }
        }
    }

    /// The keys of `bone`'s sequence over `(from_ms, now_ms]`: what the walk fires as it resumes
    /// past a pass end (`0x83241f`-`0x832424`), for a bone whose completion was answered after
    /// [`Self::walk_callbacks`] returned.
    pub fn resume_keys(
        &self,
        bone: u16,
        anims: &ModelAnimations,
        from_ms: i64,
        now_ms: i64,
        mut on_event: impl FnMut(&AnimClip, &ClipEvent),
    ) {
        let Some(slot) = self.bone(bone).map(|s| &s.current) else {
            return;
        };
        let period_ms = slot.period_ms();
        let Some(clip) = slot.clip.and_then(|c| anims.clip(c)) else {
            return;
        };
        if self.frozen_at_ms.is_some() || slot.ended || period_ms <= 0 {
            return;
        }
        let passes = if slot.looping {
            let first = (from_ms.max(slot.start_ms) - slot.start_ms) / period_ms;
            first..=((now_ms - slot.start_ms) / period_ms).max(first)
        } else {
            0..=0
        };
        for pass in passes {
            for ev in clip.events.iter() {
                let time = pass * period_ms + slot.key_scene_ms(ev);
                if time > from_ms && time <= now_ms && anims.pose.event_matches_bone(bone, ev.bone)
                {
                    on_event(clip, ev);
                }
            }
        }
    }

    /// 12340's built-in looping variation re-arm (`0x831fc0` at `0x832098`-`0x832182`): if the
    /// completion callback left the bone on the same looping clip armed with `auto_vary` and the
    /// id has more than one variation, rolls a weighted variation (`0x826e60`) and arms it at
    /// `overshoot_ms` with blend on (so `start_ms = pass_end`).
    pub fn default_variation_rearm(
        &mut self,
        comp: WalkedCompletion,
        anims: &ModelAnimations,
        rng: &mut benilla_assets::AnimRng,
        cb_clock: &AnimClock,
    ) {
        let Some(state) = self.bone(comp.bone_state) else {
            return;
        };
        let slot = state.current;
        if slot.clip != Some(comp.clip_idx) || slot.start_ms != comp.start_ms {
            return;
        }
        if !slot.looping || !slot.auto_vary || anims.variation_count(comp.anim_id) <= 1 {
            return;
        }
        let Some(next_idx) = anims.pick_variation_index(comp.anim_id, rng.draw()) else {
            return;
        };
        let Some(next_clip) = anims.clip(next_idx) else {
            return;
        };
        let replay = rng.replay_count(next_clip.replay);
        // `0x832100`-`0x832136`: time = overshoot * inv_speed (or overshoot when speed == 1).
        let time_ms = if (slot.rate - 1.0).abs() < 1e-6 {
            comp.overshoot_ms as i32
        } else {
            (comp.overshoot_ms as f32 * slot.inv_rate).round_ties_even() as i32
        };
        let dir_flags = state.dir_flags;
        let requested_id = state.requested_id;
        let rate = slot.rate;
        self.arm_bone(
            comp.bone_state,
            next_idx,
            next_clip,
            ArmParams {
                requested_id,
                dir_flags,
                time_ms,
                rate,
                blend: true, // `0x832154`
                auto_vary: true,
                replay,
                looping: None,
            },
            cb_clock,
        );
    }

    // ── Vehicle key-bone ride claims (`0x756f80`, `0x747980`) ──────────────────────────────────

    /// Play `clip_idx` on the skeleton bone `bone` of a vehicle's key bone.
    pub fn play_vehicle_key_bone(
        &mut self,
        bone: u16,
        clip_idx: u16,
        clip: &AnimClip,
        clock: &AnimClock,
    ) {
        self.arm_bone(
            bone,
            clip_idx,
            clip,
            ArmParams {
                requested_id: Some(clip.anim_id),
                blend: false,
                ..Default::default()
            },
            clock,
        );
    }

    /// Claim `key_bone` for `rider`'s ride loop and play it at once (`0x748f91`, `0x748fb5`).
    pub fn ride_vehicle_key_bone(
        &mut self,
        rider: Entity,
        key_bone: u8,
        bone: u16,
        clip_idx: u16,
        clip: &AnimClip,
        clock: &AnimClock,
    ) {
        self.play_vehicle_key_bone(bone, clip_idx, clip, clock);
        self.vehicle_rides.retain(|r| r.rider != rider);
        self.vehicle_rides.push(VehicleKeyRide {
            rider,
            key_bone,
            bone,
            clip_idx,
        });
    }

    /// `rider`'s own exit anim plays on `key_bone`: drop its ride claim (`0x7479e0`).
    pub fn forget_vehicle_ride(&mut self, rider: Entity, key_bone: u8) {
        self.vehicle_rides
            .retain(|r| r.rider != rider || r.key_bone != key_bone);
    }

    /// `rider` leaves its vehicle ride (`0x7577e0`): clear the bone unless another claims it or a
    /// non-looping enter/exit anim is still playing.
    pub fn end_vehicle_ride(&mut self, rider: Entity, clock: &AnimClock) {
        let Some(at) = self.vehicle_rides.iter().position(|r| r.rider == rider) else {
            return;
        };
        let ride = self.vehicle_rides.remove(at);
        if !self
            .vehicle_rides
            .iter()
            .any(|r| r.key_bone == ride.key_bone)
        {
            let clear = self
                .bone(ride.bone)
                .is_some_and(|s| s.current.looping || s.current.is_finished(clock.now_ms));
            if clear {
                self.clear_bone(ride.bone, false, true, clock);
            }
        }
    }

    /// Resume any claimed ride loop whose key bone just finished an overriding one-shot
    /// (`0x757396`).
    pub fn resume_vehicle_rides(&mut self, anims: &ModelAnimations, clock: &AnimClock) {
        let rides: Vec<(u16, u16)> = self
            .vehicle_rides
            .iter()
            .map(|r| (r.bone, r.clip_idx))
            .collect();
        for (bone, clip_idx) in rides {
            let finished = self
                .bone(bone)
                .is_some_and(|s| !s.current.looping && s.current.is_finished(clock.now_ms));
            if finished {
                if let Some(clip) = anims.clip(clip_idx) {
                    self.arm_bone(
                        bone,
                        clip_idx,
                        clip,
                        ArmParams {
                            requested_id: Some(clip.anim_id),
                            blend: false,
                            ..Default::default()
                        },
                        clock,
                    );
                }
            }
        }
    }

    /// Passengers currently claiming a vehicle key bone.
    pub fn vehicle_riders(&self) -> impl Iterator<Item = Entity> + '_ {
        self.vehicle_rides.iter().map(|r| r.rider)
    }

    /// Drop claims of despawned passengers.
    pub fn drop_vehicle_riders(&mut self, gone: &[Entity]) {
        self.vehicle_rides.retain(|r| !gone.contains(&r.rider));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::{ClipEvent, PoseSource};

    fn clip(
        anim_id: u16,
        seq_index: usize,
        duration: f32,
        blend_time: f32,
        looping: bool,
    ) -> AnimClip {
        AnimClip {
            anim_id,
            seq_index,
            looping,
            duration,
            move_speed: 0.0,
            blend_time,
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

    fn anims_with(clips: Vec<AnimClip>, parents: Vec<i16>, key_ids: Vec<i16>) -> ModelAnimations {
        ModelAnimations {
            clips,
            pose: std::sync::Arc::new(PoseSource {
                bone_parents: parents,
                bone_key_ids: key_ids,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// A clamped sequence plays every pass of its replay count and holds only the last one's end
    /// (`0x82f4c2`-`0x82f504`), forward and reversed.
    #[test]
    fn a_clamped_sequence_wraps_each_pass_and_holds_the_last_end() {
        let c = clip(77, 0, 0.4, 0.15, false);
        for (dir_flags, times) in [
            (0, [(0, 0), (399, 399), (400, 0), (500, 100), (1199, 399)]),
            (1, [(0, 400), (399, 1), (400, 400), (500, 300), (1199, 1)]),
        ] {
            let params = ArmParams {
                replay: 3,
                dir_flags,
                ..Default::default()
            };
            let mut p = AnimPlayer::default();
            p.arm_bone(0, 0, &c, params, &AnimClock::in_walk(1000, 990));
            let slot = p.root().unwrap().current;
            for (at, time) in times {
                assert_eq!(slot.sample_time_ms(1000 + at), time, "{dir_flags} at {at}");
                assert!(!slot.is_finished(1000 + at));
            }
            let end = if dir_flags == 0 { 400 } else { 0 };
            for at in [1200, 5000] {
                assert_eq!(slot.sample_time_ms(1000 + at), end, "{dir_flags} at {at}");
                assert!(slot.is_finished(1000 + at));
            }
        }
    }

    /// The outgoing slot clamps on flag `0x80` (`0x82f592`), the current one on `0x1` (`0x82f476`):
    /// an ended sequence without `0x80` plays on from its head as the bone blends out of it.
    #[test]
    fn the_outgoing_slot_clamps_on_its_own_flag() {
        let next = clip(38, 1, 1.0, 0.2, true);
        for (outgoing_clamps, during) in [(true, 500), (false, 50)] {
            let start = AnimClip {
                outgoing_clamps,
                ..clip(37, 0, 0.5, 0.15, false)
            };
            let mut p = AnimPlayer::default();
            p.arm_bone(
                0,
                0,
                &start,
                ArmParams::default(),
                &AnimClock::in_walk(0, -10),
            );
            assert_eq!(p.root().unwrap().current.sample_time_ms(550), 500);
            let blend = ArmParams {
                blend: true,
                ..Default::default()
            };
            p.arm_bone(0, 1, &next, blend, &AnimClock::in_walk(500, 490));
            let mut out = Vec::new();
            p.evaluate_bones(&[-1], 550, &mut out);
            assert_eq!(out[0].outgoing_clip, Some(0));
            assert_eq!(out[0].outgoing_time_ms, during, "0x80 {outgoing_clamps}");
        }
    }

    /// Of two keys on one millisecond the bone linked last fires first (`0x826d86`).
    #[test]
    fn the_bone_armed_last_is_walked_first() {
        let key = |bone| benilla_assets::ClipEvent {
            time: 0.1,
            ident: *b"$CSS",
            data: 0,
            bone,
            offset: Vec3::ZERO,
            point: Vec3::ZERO,
        };
        let mut both = clip(0, 0, 1.0, 0.0, true);
        both.events = vec![key(0), key(1)].into();
        let anims = anims_with(vec![both], vec![-1, 0], vec![-1, -1]);
        for order in [[0u16, 1], [1, 0]] {
            let mut p = AnimPlayer::default();
            let clock = AnimClock::in_walk(0, 0);
            for bone in order {
                p.arm_bone(bone, 0, &anims.clips[0], ArmParams::default(), &clock);
            }
            // A later sequence on the first bone keeps its place.
            p.arm_bone(order[0], 0, &anims.clips[0], ArmParams::default(), &clock);
            let mut bones = Vec::new();
            p.walk_callbacks(
                &anims,
                110,
                20,
                true,
                |k| bones.push(k.bone_state),
                |_, _, _| {},
            );
            bones.dedup();
            assert_eq!(bones, [order[1], order[0]]);
        }
    }

    /// Past a pass end the walk takes up the next pass's keys (`0x83241f`-`0x832424`), each once,
    /// and a sequence armed on the frame's time gives its key at 0 alone.
    #[test]
    fn a_walk_resumed_past_a_pass_end_fires_the_keys_left_to_now() {
        let mut stand = clip(0, 0, 1.0, 0.0, true);
        let key = |time| benilla_assets::ClipEvent {
            time,
            ident: *b"$CSS",
            data: 0,
            bone: 0,
            offset: Vec3::ZERO,
            point: Vec3::ZERO,
        };
        stand.events = vec![key(0.0), key(0.01), key(0.5)].into();
        let anims = anims_with(vec![stand], vec![-1], vec![-1]);
        let mut p = AnimPlayer::default();
        p.arm_bone(
            0,
            0,
            &anims.clips[0],
            ArmParams::default(),
            &AnimClock::in_walk(0, 0),
        );
        let fired = |p: &AnimPlayer, from, now| {
            let mut out = Vec::new();
            p.resume_keys(0, &anims, from, now, |_, ev| out.push(ev.time_ms()));
            out
        };
        assert_eq!(fired(&p, 999, 1016), [0, 10]);
        assert_eq!(fired(&p, 999, 1005), [0]);
        assert_eq!(fired(&p, 999, 999), [] as [i64; 0]);
        p.arm_bone(
            0,
            0,
            &anims.clips[0],
            ArmParams::default(),
            &AnimClock::in_walk(2000, 1984),
        );
        assert_eq!(fired(&p, 1990, 2000), [0]);
        assert_eq!(fired(&p, 2000, 2000), [] as [i64; 0]);
    }

    /// A looping pass's end rolls a variation and blends into it (`0x832154`) from the pass's end.
    #[test]
    fn a_variation_re_roll_blends_out_of_the_one_that_ended() {
        let mut b = clip(0, 1, 1.0, 0.2, true);
        b.frequency = 0x7fff;
        let anims = anims_with(vec![clip(0, 0, 1.0, 0.2, true), b], vec![-1], vec![-1]);
        let mut p = AnimPlayer::default();
        let vary = ArmParams {
            auto_vary: true,
            ..Default::default()
        };
        p.arm_bone(0, 0, &anims.clips[0], vary, &AnimClock::in_walk(0, -10));
        let mut rng = benilla_assets::AnimRng::default();
        p.walk_callbacks(
            &anims,
            1010,
            20,
            true,
            |_| {},
            |p, comp, clock| p.default_variation_rearm(comp, &anims, &mut rng, clock),
        );
        let root = p.root().unwrap();
        assert_eq!(root.current.clip, Some(1), "the weighted variation");
        assert_eq!(root.outgoing.clip, Some(0));
        assert!(root.raw_blend_weight(1010) > 0.99);
    }

    /// Blended arm copies current -> outgoing, blend ends at `now + blendTime`, amp = 1.0,
    /// smoothstep `(3 - 2t) * t * t` (`0x826cf8`-`0x826d45`, `0x82f71e`-`0x82f771`).
    #[test]
    fn blended_arm_copies_current_to_outgoing_with_smoothstep_weight() {
        let a = clip(0, 0, 1.0, 0.2, true);
        let b = clip(5, 1, 1.0, 0.2, true);
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &a, ArmParams::default(), &AnimClock::at(100));
        p.arm_bone(
            0,
            1,
            &b,
            ArmParams {
                blend: true,
                ..Default::default()
            },
            &AnimClock::at(200),
        );
        let s = p.root().unwrap();
        assert_eq!(s.current.clip, Some(1));
        assert_eq!(s.outgoing.clip, Some(0));
        assert_eq!(s.blend_end_ms, 400);
        assert_eq!(s.amplitude, 1.0);

        let mut out = Vec::new();
        // t = 0.75 (50 ms into 200 ms blend): (3 - 1.5) * 0.75^2 = 0.84375.
        p.evaluate_bones(&[-1], 250, &mut out);
        assert!((out[0].blend_weight - 0.84375).abs() < 1e-6);
        // t = 0.5 (100 ms in): (3 - 1) * 0.25 = 0.5.
        p.evaluate_bones(&[-1], 300, &mut out);
        assert!((out[0].blend_weight - 0.5).abs() < 1e-6);
        // t = 0.25 (150 ms in): (3 - 0.5) * 0.0625 = 0.15625.
        p.evaluate_bones(&[-1], 350, &mut out);
        assert!((out[0].blend_weight - 0.15625).abs() < 1e-6);
        // Outgoing keeps running during the blend (`start = 101`, so at 350 it is at 249 ms).
        assert_eq!(out[0].outgoing_time_ms, 249);
        // At blend end (400 ms): outgoing is emptied and weight is 0 (`0x82f636`-`0x82f644`).
        p.step_clocks(400);
        assert_eq!(p.root().unwrap().outgoing.clip, None);
        p.evaluate_bones(&[-1], 400, &mut out);
        assert_eq!(out[0].blend_weight, 0.0);
    }

    /// The 0.5 refusal (`0x826c95`-`0x826cf6`): strictly > 0.5 keeps the old outgoing slot and
    /// end; at exact 0.5 and below 0.5 it replaces outgoing with current.
    #[test]
    fn half_weight_refusal_keeps_above_half_and_replaces_at_and_below_half() {
        let a = clip(0, 0, 1.0, 0.2, true);
        let b = clip(4, 1, 1.0, 0.2, true);
        let c = clip(5, 2, 1.0, 0.3, true);
        let blend_on = ArmParams {
            blend: true,
            ..Default::default()
        };

        // Strictly above 0.5 (99 ms into 200 ms blend -> t = 101/200 > 0.5 -> w > 0.5): keeps A.
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &a, ArmParams::default(), &AnimClock::at(100));
        p.arm_bone(0, 1, &b, blend_on, &AnimClock::at(200));
        p.arm_bone(0, 2, &c, blend_on, &AnimClock::at(299));
        let s = p.root().unwrap();
        assert_eq!(s.current.clip, Some(2));
        assert_eq!(s.outgoing.clip, Some(0), "w > 0.5 keeps old outgoing A");
        assert_eq!(s.blend_end_ms, 400, "and keeps old blend end");

        // Exactly 0.5 (100 ms into 200 ms blend -> t = 0.5 -> w == 0.5): replaces with B!
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &a, ArmParams::default(), &AnimClock::at(100));
        p.arm_bone(0, 1, &b, blend_on, &AnimClock::at(200));
        p.arm_bone(0, 2, &c, blend_on, &AnimClock::at(300));
        let s = p.root().unwrap();
        assert_eq!(s.current.clip, Some(2));
        assert_eq!(s.outgoing.clip, Some(1), "w == 0.5 replaces with B");
        assert_eq!(s.blend_end_ms, 600, "new blend end = 300 + 300");

        // Below 0.5 (101 ms into 200 ms blend -> w < 0.5): replaces with B.
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &a, ArmParams::default(), &AnimClock::at(100));
        p.arm_bone(0, 1, &b, blend_on, &AnimClock::at(200));
        p.arm_bone(0, 2, &c, blend_on, &AnimClock::at(301));
        let s = p.root().unwrap();
        assert_eq!(s.outgoing.clip, Some(1), "w < 0.5 replaces with B");
        assert_eq!(s.blend_end_ms, 601);
    }

    /// Ended same-sequence arm skips the outgoing copy (`0x826c85`-`0x826c8f`); blend off empties
    /// outgoing (`0x826c7a`).
    #[test]
    fn ended_same_sequence_arm_skips_copy_and_blend_off_empties_outgoing() {
        let one = clip(16, 0, 0.5, 0.2, false);
        let other = clip(5, 1, 1.0, 0.2, true);
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &one, ArmParams::default(), &AnimClock::at(100));
        p.bone_mut(0).unwrap().current.ended = true;
        // Same clip armed again with blend on after it ended: nothing copied to outgoing.
        p.arm_bone(
            0,
            0,
            &one,
            ArmParams {
                blend: true,
                ..Default::default()
            },
            &AnimClock::at(700),
        );
        assert_eq!(p.root().unwrap().outgoing.clip, None);

        // Now blend to `other`, then re-arm with blend off: outgoing is emptied.
        p.arm_bone(
            0,
            1,
            &other,
            ArmParams {
                blend: true,
                ..Default::default()
            },
            &AnimClock::at(750),
        );
        assert_eq!(p.root().unwrap().outgoing.clip, Some(0));
        p.arm_bone(
            0,
            0,
            &one,
            ArmParams {
                blend: false,
                ..Default::default()
            },
            &AnimClock::at(760),
        );
        assert_eq!(p.root().unwrap().outgoing.clip, None);
    }

    /// Outgoing-only arm (`0x826dd0`): amplitude 0.75 over the sequence's own length.
    #[test]
    fn outgoing_only_arm_uses_three_quarters_amplitude_over_sequence_length() {
        let stand = clip(0, 0, 1.0, 0.15, true);
        let wound = clip(8, 1, 0.4, 0.15, false);
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &stand, ArmParams::default(), &AnimClock::at(100));
        p.arm_outgoing(0, 1, &wound, 0, 0, 1.0, 1, &AnimClock::at(200));
        let s = p.root().unwrap();
        assert_eq!(s.current.clip, Some(0), "primary untouched");
        assert_eq!(s.outgoing.clip, Some(1));
        assert_eq!(s.blend_end_ms, 600, "200 + 400 ms duration");
        assert_eq!(s.amplitude, 0.75);

        let mut out = Vec::new();
        p.evaluate_bones(&[-1], 400, &mut out);
        // Halfway through 400 ms: smoothstep(0.5) * 0.75 = 0.375.
        assert!((out[0].blend_weight - 0.375).abs() < 1e-6);
    }

    /// Clear a bone (`0x832840`): 150 ms outgoing blend under the 0.5 rule; root bone 0 cannot be
    /// cleared.
    #[test]
    fn clear_bone_blends_over_150ms_and_refuses_root() {
        let stand = clip(0, 0, 1.0, 0.15, true);
        let swing = clip(16, 1, 0.8, 0.2, false);
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &stand, ArmParams::default(), &AnimClock::at(100));
        p.arm_bone(1, 1, &swing, ArmParams::default(), &AnimClock::at(100));

        // Root bone 0 cannot be cleared.
        p.clear_bone(0, true, true, &AnimClock::at(200));
        assert_eq!(p.root().unwrap().current.clip, Some(0));

        // Clearing bone 1 with blend on moves clip 1 to outgoing over 150 ms.
        p.clear_bone(1, true, true, &AnimClock::at(200));
        let b1 = p.bone(1).unwrap();
        assert_eq!(b1.current.clip, None);
        assert_eq!(b1.outgoing.clip, Some(1));
        assert_eq!(b1.blend_end_ms, 350);
        assert_eq!(b1.amplitude, 1.0);

        let mut out = Vec::new();
        // Bone 1 inherits bone 0's current clip (0), keeps its own outgoing (1), weight 0.5 at +75 ms.
        p.evaluate_bones(&[-1, 0, 1], 275, &mut out);
        assert_eq!(out[1].current_clip, Some(0));
        assert_eq!(out[1].outgoing_clip, Some(1));
        assert!((out[1].blend_weight - 0.5).abs() < 1e-6);
        // Bone 2 (child of bone 1) inherits bone 1's current, outgoing AND blend weight.
        assert_eq!(out[2].current_clip, Some(0));
        assert_eq!(out[2].outgoing_clip, Some(1));
        assert!((out[2].blend_weight - 0.5).abs() < 1e-6);
    }

    /// Inheritance (`0x82f51e`-`0x82f6ee`) and same-clip/same-time zero weight (`0x82f70c`).
    #[test]
    fn inheritance_propagates_slots_and_weight_and_same_pose_zeroes_weight() {
        let a = clip(0, 0, 1.0, 0.2, true);
        let b = clip(5, 1, 1.0, 0.2, true);
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &a, ArmParams::default(), &AnimClock::at(100));
        p.arm_bone(
            0,
            1,
            &b,
            ArmParams {
                blend: true,
                ..Default::default()
            },
            &AnimClock::at(200),
        );
        // Skeleton: 0 -> 1 -> 2, and detached root 3 (parent -1, inherits bone 0).
        let parents = [-1, 0, 1, -1];
        let mut out = Vec::new();
        p.evaluate_bones(&parents, 300, &mut out);
        for eval in &out {
            assert_eq!(eval.current_clip, Some(1));
            assert_eq!(eval.outgoing_clip, Some(0));
            assert!((eval.blend_weight - 0.5).abs() < 1e-6);
        }

        // Same clip at same time in both slots zeroes the weight (`0x82f70c`-`0x82f71c`).
        let mut same = AnimPlayer::default();
        same.arm_bone(0, 0, &a, ArmParams::default(), &AnimClock::at(100));
        let s = same.bone_mut(0).unwrap();
        s.outgoing = s.current;
        s.blend_end_ms = 500;
        s.inv_blend_ms = 1.0 / 400.0;
        s.amplitude = 1.0;
        same.evaluate_bones(&[-1], 200, &mut out);
        assert_eq!(out[0].blend_weight, 0.0);
    }

    /// Freeze (`0x82f455`, `0x82f571`, `0x832269`): both slots' start & end move with scene time,
    /// while `blend_end_ms` does not, so blends still complete while frozen.
    #[test]
    fn freeze_holds_both_clocks_while_blend_finishes() {
        let a = clip(0, 0, 1.0, 0.2, true);
        let b = clip(5, 1, 1.0, 0.2, true);
        let mut p = AnimPlayer::default();
        p.arm_bone(0, 0, &a, ArmParams::default(), &AnimClock::at(100));
        p.arm_bone(
            0,
            1,
            &b,
            ArmParams {
                blend: true,
                ..Default::default()
            },
            &AnimClock::at(200),
        );
        p.set_frozen(true, 250);
        let mut out = Vec::new();
        p.evaluate_bones(&[-1], 250, &mut out);
        let frozen_cur = out[0].current_time_ms;
        let frozen_out = out[0].outgoing_time_ms;
        assert!(out[0].blend_weight > 0.5);

        // Advance 100 ms while frozen: both clip clocks hold their frozen frame, blend weight drops.
        p.step_clocks(350);
        p.evaluate_bones(&[-1], 350, &mut out);
        assert_eq!(out[0].current_time_ms, frozen_cur);
        assert_eq!(out[0].outgoing_time_ms, frozen_out);
        assert!((out[0].blend_weight - 0.15625).abs() < 1e-6);

        // Advance past blend end (450 ms): outgoing clears while current still holds frozen frame.
        p.step_clocks(450);
        p.evaluate_bones(&[-1], 450, &mut out);
        assert_eq!(out[0].current_time_ms, frozen_cur);
        assert_eq!(out[0].blend_weight, 0.0);
        assert_eq!(p.root().unwrap().outgoing.clip, None);
    }

    /// Callback walk (`0x832260`, `0x82e790`, `0x830fb0`):
    /// - outside-walk arm starts at `now + 1` (`0x826bde`);
    /// - loop-end drops earlier keys in the same window (`0x82e7ce`);
    /// - bone filter skips lower-body event records on an upper-body bone state (`0x83104d`);
    /// - re-arm inside completion starts at `now` (no `+1`) and fires its 0 ms key in the SAME frame (`0x83241f`).
    #[test]
    fn callback_walk_enforces_plus_one_drop_bone_filter_and_same_frame_rearm() {
        let ev = |time: f32, ident: [u8; 4], bone: u16| ClipEvent {
            time,
            ident,
            data: 0,
            bone,
            offset: Vec3::ZERO,
            point: Vec3::ZERO,
        };
        let mut c0 = clip(0, 0, 0.1, 0.0, true);
        // Key at 0 ms (bone 0) and key at 97 ms (dropped by 99 ms loop end in a 16 ms frame).
        c0.events = vec![ev(0.0, *b"$HED", 0), ev(0.097, *b"$DRP", 0)].into();
        let mut c1 = clip(16, 1, 0.2, 0.0, false);
        // Bone 2 is upper-body (child of bone 1); bone 3 is lower-body (child of bone 0).
        c1.events = vec![ev(0.05, *b"$UPP", 2), ev(0.05, *b"$LOW", 3)].into();
        // Skeleton: 0 (root), 1 (SpineLow, parent 0), 2 (Hand, parent 1), 3 (Foot, parent 0).
        let anims = anims_with(
            vec![c0.clone(), c1.clone()],
            vec![-1, 0, 1, 0],
            vec![-1, 4, -1, -1],
        );

        let mut p = AnimPlayer::default();
        // Armed outside callback walk at t = 100 -> start_ms = 101!
        p.arm_bone(0, 0, &c0, ArmParams::default(), &AnimClock::at(100));
        assert_eq!(p.root().unwrap().current.start_ms, 101);

        // Arm upper body (bone 1) with c1 at t = 100 -> start_ms = 101.
        p.arm_bone(1, 1, &c1, ArmParams::default(), &AnimClock::at(100));

        // Frame (100, 116]: $HED at 101 fires once.
        let mut fired = Vec::new();
        p.walk_callbacks(&anims, 116, 16, true, |k| fired.push(k), |_, _, _| {});
        assert_eq!(fired.len(), 1);
        assert_eq!(
            anims.clips[fired[0].clip_idx as usize].events[fired[0].event_idx].ident,
            *b"$HED"
        );
        assert_eq!(fired[0].scene_ms, 101);

        // Frame (140, 160]: c1 on bone 1 crosses 50 ms (scene 151) -> $UPP fires, $LOW is filtered out!
        fired.clear();
        p.walk_callbacks(&anims, 160, 20, true, |k| fired.push(k), |_, _, _| {});
        assert_eq!(fired.len(), 1, "bone filter must drop lower-body key $LOW");
        assert_eq!(
            anims.clips[fired[0].clip_idx as usize].events[fired[0].event_idx].ident,
            *b"$UPP"
        );

        // Frame (190, 206]: c0's loop end is at 101 + 100 - 1 = 200.
        // $DRP at 101 + 97 = 198 is BEFORE 200 and must be DROPPED!
        // Completion re-arms c0 inside callback walk -> start_ms = 206 (no +1) -> $HED at 206 fires IN THE SAME FRAME!
        fired.clear();
        let mut completed = 0;
        p.walk_callbacks(
            &anims,
            206,
            16,
            true,
            |k| fired.push(k),
            |player, comp, cb_clock| {
                if comp.bone_state == 0 {
                    completed += 1;
                    player.arm_bone(0, 0, &c0, ArmParams::default(), cb_clock);
                }
            },
        );
        assert_eq!(completed, 1);
        assert_eq!(
            p.root().unwrap().current.start_ms,
            206,
            "in-walk arm has no +1"
        );
        assert_eq!(
            fired.len(),
            1,
            "$DRP dropped and new $HED fired in same frame: {fired:?}"
        );
        assert_eq!(
            anims.clips[fired[0].clip_idx as usize].events[fired[0].event_idx].ident,
            *b"$HED"
        );
        assert_eq!(fired[0].scene_ms, 206);
    }
}
