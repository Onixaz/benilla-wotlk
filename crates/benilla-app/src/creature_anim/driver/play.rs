//! Base-track playback: arming clips, the base-animation lock, entering and leaving Specials.

use std::time::Duration;

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_formats::AnimDataCatalog;
use bevy::animation::transition::AnimationTransitions;
use bevy::animation::RepeatAnimation;
use bevy::prelude::*;

use super::super::{anim_kit_flag, find_resolved, resolved, AnimDriver, AnimKitEffect};
use super::select::{self, jump_land_pick, Mode, Special};

/// The base-animation lock, the reference's `[unit+0xd58] & (0xc0000 | 0x2000000)` (`0x7385c0`):
/// while it is held, the unit's animation play returns at once, so a stun's `Stand(0)` recompute
/// is refused while `Knockdown` runs and a takeoff/landing spline's gait change cannot cut
/// `ToFly`/`FlyToGround`. The arm helper (`0x737ef0`) sets it on the armed clip's `BehaviorID`
/// (121 `Knockdown`, 192 `LiftOff`, 200 `Land`, and 458..=460 tier transitions); the
/// animation-finished callback (`0x73bbd0`) clears it on completion or pre-emption, as does a
/// model rebuild. Held as the armed id, since a second arm would be refused.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BaseAnimLock(Option<u16>);

impl BaseAnimLock {
    /// The ids whose arm takes the lock (`0x737ef0`).
    fn locking(id: u16, catalog: Option<&AnimDataCatalog>) -> bool {
        let behavior = select::behavior_of(id, catalog);
        matches!(
            behavior,
            select::KNOCKDOWN | select::LIFT_OFF | select::LAND | select::TO_FLY
                ..=select::TO_GROUND
        ) || id == select::FLY_TO_GROUND
    }

    /// Whether a play is refused: an unconditional early return, not a priority test.
    pub(super) fn refuses(self) -> bool {
        self.0.is_some()
    }

    /// The setter, run on the id actually armed and only when the arm happened.
    fn took(&mut self, id: u16, catalog: Option<&AnimDataCatalog>) {
        if Self::locking(id, catalog) {
            self.0 = Some(id);
        }
    }

    /// The clearer, keyed on the finished id: run once a frame before anything re-picks the base,
    /// so a clip that completes or is pre-empted releases it.
    pub(super) fn release_finished(
        &mut self,
        player: &AnimationPlayer,
        anims: &ModelAnimations,
        catalog: Option<&AnimDataCatalog>,
    ) {
        if let Some(id) = self.0 {
            if oneshot_finished(player, anims, id, catalog) {
                self.0 = None;
            }
        }
    }

    /// Drops the lock outright, for the arms the reference never gates: the death pose and the
    /// mount attach. A model rebuild needs no call: it removes [`AnimDriver`].
    pub(super) fn release(&mut self) {
        self.0 = None;
    }
}

/// Bit `0x8` of the animation-state word `[unit+0xa38]`: a Birth (behaviour 127) plays on the
/// base and must end before the next pick (`0x7380ad`).
const BIRTH_HOLD: u32 = 0x8;
/// Bit `0x400000`: a Submerge (behaviour 201) plays on the base (`0x7380e7`).
const SUBMERGE_HOLD: u32 = 0x40_0000;
/// Bit `0x40`, the stand-state pick enable the submerge and stand-state stages read (`0x71e00d`,
/// `0x71e1f6`) and the re-pick's stand-state store gates on (`0x73ac9b`).
const STAND_EDGE: u32 = 0x40;

/// The one-shot hold bits of the animation-state word `[unit+0xa38]`: the arm helper `0x737ef0`
/// sets `0x8` or `0x400000` on the armed anim's behaviour, the submerge stage claims every pick
/// while either is set (`0x71dffc`), and the anim end clears it (`0x73b971`, `0x73b934`; an
/// interrupted one, `0x73be5d`, `0x73be6d`). `held` is the armed id whose end is awaited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HoldBits {
    bits: u32,
    held: Option<u16>,
}

impl Default for HoldBits {
    /// The constructor seeds the word `0x70` (`0x73f882`); `0x10` and `0x20` are not carried here.
    fn default() -> Self {
        Self {
            bits: STAND_EDGE,
            held: None,
        }
    }
}

/// What a held one-shot's end does (`0x73b510`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HoldEnd {
    /// Birth ended: `0x73b971` clears `0x8` and re-picks.
    Birth,
    /// Submerge ended: `0x73b934` clears `0x400000` and plays Submerged (202).
    Submerge,
}

impl HoldBits {
    /// `0x737ef0` on a fresh base arm: the arm interrupts a held one-shot, whose end clears its
    /// bit without a re-pick (`0x73be5d`, `0x73be6d`), then Birth sets `0x8` (`0x7380ad`) and
    /// Submerge `0x400000` (`0x7380e7`), keyed on the requested anim's behaviour.
    fn took(&mut self, requested: u16, catalog: Option<&AnimDataCatalog>) {
        self.interrupt();
        let bit = match select::behavior_of(requested, catalog) {
            select::BIRTH => BIRTH_HOLD,
            select::SUBMERGE => SUBMERGE_HOLD,
            _ => return,
        };
        self.bits |= bit;
        self.held = Some(requested);
    }

    /// An arm outside the base play helper (the death pose, the dismount's Stand) interrupts a
    /// held one-shot as any arm does (`0x73be5d`, `0x73be6d`).
    pub(super) fn interrupt(&mut self) {
        self.bits &= !(BIRTH_HOLD | SUBMERGE_HOLD);
        self.held = None;
    }

    /// The carried bits, for tests.
    #[cfg(test)]
    pub(super) fn bits(self) -> u32 {
        self.bits
    }

    /// The held one-shot whose end is awaited.
    pub(super) fn held(self) -> Option<u16> {
        self.held
    }

    /// Whether `0x400008` is set, so the submerge stage claims the pick with no id (`0x71dffc`).
    pub(crate) fn holds(self) -> bool {
        self.bits & (BIRTH_HOLD | SUBMERGE_HOLD) != 0
    }

    /// Whether `0x40` is set (`0x71e00d`).
    pub(crate) fn stand_edge(self) -> bool {
        self.bits & STAND_EDGE != 0
    }

    /// The stand-state change sets `0x40` before its re-pick (`0x73f1a0`).
    pub(super) fn set_stand_edge(&mut self) {
        self.bits |= STAND_EDGE;
    }

    /// The held one-shot's end, polled once a frame (`0x73bf23` calls `0x73b510` when the base
    /// sequence completes): clears its bit and says what follows.
    pub(super) fn ended(
        &mut self,
        player: &AnimationPlayer,
        anims: &ModelAnimations,
        catalog: Option<&AnimDataCatalog>,
    ) -> Option<HoldEnd> {
        let id = self.held?;
        if !oneshot_finished(player, anims, id, catalog) {
            return None;
        }
        self.held = None;
        if self.bits & SUBMERGE_HOLD != 0 {
            self.bits &= !SUBMERGE_HOLD;
            Some(HoldEnd::Submerge)
        } else {
            self.bits &= !BIRTH_HOLD;
            Some(HoldEnd::Birth)
        }
    }
}

/// The base-play bits of the animation-state word `[unit+0xa38]` that `0x737ef0` sets on a fresh
/// arm: the base-animation lock and the one-shot hold bits.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BaseArm {
    pub(super) lock: BaseAnimLock,
    pub(super) hold: HoldBits,
}

impl BaseArm {
    /// Whether the lock refuses a play ([`BaseAnimLock::refuses`]).
    pub(super) fn refuses(self) -> bool {
        self.lock.refuses()
    }

    /// [`BaseAnimLock::release_finished`].
    pub(super) fn release_finished(
        &mut self,
        player: &AnimationPlayer,
        anims: &ModelAnimations,
        catalog: Option<&AnimDataCatalog>,
    ) {
        self.lock.release_finished(player, anims, catalog);
    }

    /// [`BaseAnimLock::release`].
    pub(super) fn release(&mut self) {
        self.lock.release();
    }

    /// The setters `0x737ef0` runs on an arm that happened: the lock on the armed clip, the hold
    /// bits on the requested anim.
    fn took(&mut self, requested: u16, armed: u16, catalog: Option<&AnimDataCatalog>) {
        self.lock.took(armed, catalog);
        self.hold.took(requested, catalog);
    }
}

/// Cross-fades into an already-resolved clip unless the lock refuses, returning whether it armed;
/// `repeat` is always set, so a reused node keeps no stale count. On `false` the caller must not
/// record the clip as held: the reference's guard returns before the arm's `[bone+0xf8] = animId`.
/// `requested` is the anim the play asked for, before the model's fallback.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_clip(
    lock: &mut BaseArm,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    c: &AnimClip,
    requested: u16,
    repeat: RepeatAnimation,
    rate: f32,
    catalog: Option<&AnimDataCatalog>,
) -> bool {
    // The guard comes first. `arm` stays ungated: the reference reaches it past the guard from the
    // dismount, the sheath family and the weapon attach.
    if lock.refuses() {
        return false;
    }
    arm(
        tr,
        player,
        c,
        repeat,
        rate,
        Duration::from_secs_f32(c.blend_time.max(0.0)),
    );
    lock.took(requested, c.anim_id, catalog);
    true
}

/// Arms a looping clip with no cross-fade, as the dismount teardown calls op4 with `crossFadeFlag =
/// 0`: op4 then skips the blend block and its primary-to-secondary copy, so the clip is the pose at
/// once and a full-body secondary overlay survives, while `[bone+0xf8] = animId` still runs.
pub(super) fn cut_loop(
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    window: &mut Option<(bevy::animation::graph::AnimationNodeIndex, u32)>,
) {
    let dir = resolved(anims, id, catalog);
    let Some(head) = anims.find(dir.id) else {
        return;
    };
    // op4's arg3 is a literal `-1` here: the variation always rolls.
    let (c, r) = roll_loop(anims, head, true, catalog, rng);
    *window = Some((c.node, r));
    arm(tr, player, c, RepeatAnimation::Forever, 1.0, Duration::ZERO);
    apply_direction(player, c, dir, 1.0);
}

/// Applies a fallback's direction mode to the clip just armed (`0x826b00`): reversed from its end,
/// or held on its first or last frame.
pub(super) fn apply_direction(
    player: &mut AnimationPlayer,
    c: &AnimClip,
    dir: benilla_assets::ResolvedAnim,
    rate: f32,
) {
    if dir.dir_flags != 0 {
        if let Some(active) = player.animation_mut(c.node) {
            dir.apply(active, rate, c.duration);
        }
    }
}

fn arm(
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    c: &AnimClip,
    repeat: RepeatAnimation,
    rate: f32,
    blend: Duration,
) {
    let active = tr.play(player, c.node, blend);
    active.set_repeat(repeat);
    active.set_speed(rate);
}

/// A one-shot arm's rolls in op4's order: the variation, then the picked clip's replay budget `R`,
/// which multiplies the play window and plays here as `Count(R)`.
pub(super) fn roll_oneshot<'a>(
    anims: &'a ModelAnimations,
    head: &'a AnimClip,
    rng: &mut benilla_assets::AnimRng,
) -> (&'a AnimClip, RepeatAnimation) {
    let c = anims
        .pick_variation(head.anim_id, rng.draw())
        .unwrap_or(head);
    let repeat = match rng.replay_count(c.replay) {
        r if r > 1 => RepeatAnimation::Count(r),
        _ => RepeatAnimation::Never,
    };
    (c, repeat)
}

/// A looping arm's variation (`variationIdx = −1`): the weighted walk (the idle fidget), but the
/// head for a Stand or ready id under combat or cast ([`select::takes_head`]). Only the watchdog's
/// re-arm re-rolls, never the kernel.
pub(super) fn pick_loop_variation<'a>(
    anims: &'a ModelAnimations,
    head: &'a AnimClip,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
) -> &'a AnimClip {
    if select::takes_head(relaxed, head.anim_id, catalog) {
        head
    } else {
        anims
            .pick_variation(head.anim_id, rng.draw())
            .unwrap_or(head)
    }
}

/// A looping arm's rolls in op4's order; the budget `R ∈ [min, max−1]`, floored to 1, sets the
/// watchdog window `windowHi = arm + span·R`.
pub(super) fn roll_loop<'a>(
    anims: &'a ModelAnimations,
    head: &'a AnimClip,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
) -> (&'a AnimClip, u32) {
    let c = pick_loop_variation(anims, head, relaxed, catalog, rng);
    let r = rng.replay_count(c.replay);
    (c, r)
}

/// The model's own end of a loop no pick replayed (`0x831fc0`): a rolled arm of an id with
/// variations picks one again by frequency, else the armed clip loops on; with a fresh budget.
pub(super) fn model_loop_end<'a>(
    anims: &'a ModelAnimations,
    armed: &'a AnimClip,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
) -> (&'a AnimClip, u32) {
    let variants = anims
        .clips
        .iter()
        .filter(|c| c.anim_id == armed.anim_id)
        .count();
    let c = if variants > 1 && !select::takes_head(relaxed, armed.anim_id, catalog) {
        anims
            .pick_variation(armed.anim_id, rng.draw())
            .unwrap_or(armed)
    } else {
        armed
    };
    (c, rng.replay_count(c.replay))
}

/// Resolves `id` through the model's baked fallback and cross-fades into it with its rolls; a loop
/// publishes its `(node, R)` to `window` for the watchdog, a one-shot clears it.
pub(super) fn play(
    lock: &mut BaseArm,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    id: u16,
    looping: bool,
    relaxed: bool,
    rate: f32,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    window: &mut Option<(bevy::animation::graph::AnimationNodeIndex, u32)>,
) {
    // The guard returns before the arm helper rolls, so a refused play draws nothing from the one
    // shared random stream.
    if lock.refuses() {
        return;
    }
    let dir = resolved(anims, id, catalog);
    if let Some(c) = anims.find(dir.id) {
        let (c, repeat) = if looping {
            let (c, r) = roll_loop(anims, c, relaxed, catalog, rng);
            *window = Some((c.node, r));
            (c, RepeatAnimation::Forever)
        } else {
            *window = None;
            roll_oneshot(anims, c, rng)
        };
        if play_clip(lock, tr, player, c, id, repeat, rate, catalog) {
            apply_direction(player, c, dir, rate);
        }
    }
}

/// Writes the rate of whatever bone 0 holds, once a frame in every mode: the client's per-frame
/// write over the armed clip sits outside the selector, and a creature's JumpLandRun (187) resolves
/// to its Run (5) through the model's lookup, a gait cycle that needs the rate. Only a clip the
/// scaler covers is written, so the fast path's 2× and the whiff's 0.5× survive; the frozen node is
/// skipped even so. The rate keeps the direction mode the requested id's fallback gave the clip
/// (`0x826b00`), so a reversed Walk stays reversed at its gait rate. [`AnimDriver::gait_rate`] gets
/// the rate read back off the node.
pub(super) fn sync_base_rate(
    drv: &mut AnimDriver,
    tr: &AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    speed: f32,
    model_scale: f32,
) {
    let Some(node) = tr.get_main_animation() else {
        return;
    };
    if drv.frozen != Some(node) {
        drv.frozen = None;
        let index = match drv
            .rate_clip
            .filter(|&(n, i)| n == node && anims.clips.get(i).is_some_and(|c| c.node == node))
        {
            Some((_, i)) => Some(i),
            None => {
                let i = anims.clips.iter().position(|c| c.node == node);
                drv.rate_clip = i.map(|i| (node, i));
                i
            }
        };
        if let Some((clip, rate)) = index
            .map(|i| &anims.clips[i])
            .and_then(|c| select::scaled_rate(c, speed, model_scale).map(|r| (c, r)))
        {
            let requested = drv.playing().0;
            let dir = match drv.base_dir {
                Some((n, req, dir)) if n == node && Some(req) == requested => dir,
                _ => {
                    // Re-resolved only when the clip or the request changes.
                    let dir = requested
                        .map(|req| resolved(anims, req, catalog))
                        .filter(|r| r.id == clip.anim_id)
                        .map_or(0, |r| r.dir_flags);
                    drv.base_dir = requested.map(|req| (node, req, dir));
                    dir
                }
            };
            let rate = benilla_assets::ResolvedAnim {
                id: clip.anim_id,
                dir_flags: dir,
            }
            .rate(rate);
            if let Some(active) = player.animation_mut(node) {
                active.set_speed(rate);
            }
        }
    }
    drv.gait_rate = player.animation(node).map_or(1.0, |a| a.speed());
}

/// Whether one-shot `id`, resolved as [`play`] resolved it, has finished in every variation (the
/// play rolled one); a model with no clip for it counts as finished.
pub(super) fn oneshot_finished(
    player: &AnimationPlayer,
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
) -> bool {
    match find_resolved(anims, id, catalog) {
        Some(head) => anims
            .clips
            .iter()
            .filter(|c| c.anim_id == head.anim_id)
            .all(|c| player.animation(c.node).is_none_or(|a| a.is_finished())),
        None => true,
    }
}

/// Whether bone 0 holds `sp`'s own enter or loop clip, compared on the resolved id so a rolled
/// variation counts. Leaving an arc must still only that clip: a refused arc leaves the locked
/// clip on bone 0, and a stilled clip never finishes, so it would never release the lock.
pub(super) fn holds_own_clip(
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    sp: Special,
    node: bevy::animation::graph::AnimationNodeIndex,
) -> bool {
    let Some(cur) = anims.clips.iter().find(|c| c.node == node) else {
        return false;
    };
    [sp.enter(), sp.loop_id()]
        .into_iter()
        .filter_map(|id| find_resolved(anims, id, catalog))
        .any(|head| head.anim_id == cur.anim_id)
}

/// The live qualifying anim-kit effect's raw kit anim id (`[kit+0x8]`, `0x71e4d0`-`0x71e4d5`),
/// which `0x71e400` compares with the playing base sequence before any resolve.
pub(super) fn kit_override_raw(kit_override: Option<AnimKitEffect>, mounted: bool) -> Option<u16> {
    kit_override
        .filter(|k| k.anim.anim_id > 0 && !mounted)
        .map(|k| k.anim.anim_id)
}

/// The anim a live qualifying anim-kit effect plays over a base request (`0x71e400`,
/// `0x71e43e`): a mount aura's skipped (`0x71e423`), `0x1000000` keeps the kit's own id
/// (`0x71e4e1`), else it resolves through the unit's tier (`0x71e504`, `0x7176f0`). Deviation: a
/// mounted rider keeps Mount, where the reference also plays the id on the mount model.
pub(super) fn kit_override_id(
    kit_override: Option<AnimKitEffect>,
    mounted: bool,
    anim_tier: u8,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
) -> Option<u16> {
    let k = kit_override.filter(|k| k.anim.anim_id > 0 && !mounted)?;
    if k.flags & anim_kit_flag::RAW_ANIM != 0 {
        return Some(k.anim.anim_id);
    }
    Some(match catalog.filter(|_| anim_tier != 0) {
        Some(cat) => anims.resolve_tier(k.anim.anim_id, anim_tier, cat),
        None => k.anim.anim_id,
    })
}

/// The id a base play requests through the override (`0x7385c0` runs `0x71e400` at `0x738db0`):
/// a dead or dying request keeps its id (`0x738d6e` skips the override).
pub(super) fn base_play_id(
    id: u16,
    override_id: Option<u16>,
    catalog: Option<&AnimDataCatalog>,
) -> u16 {
    match override_id {
        Some(o) if !select::is_dead_or_dying(id, catalog) => o,
        _ => id,
    }
}

/// Whether the override replaces `requested` (`0x7385c0` through `0x71e400`; `0x738d6e` spares a
/// dead or dying request).
pub(super) fn override_applies(
    requested: u16,
    override_id: Option<u16>,
    catalog: Option<&AnimDataCatalog>,
) -> bool {
    override_id.is_some() && !select::is_dead_or_dying(requested, catalog)
}

/// Whether the base sequence already plays the kit's own anim and is still running: `0x71e400`
/// copies the current sequence info first (`0x71e4ce`) and compares its id with the kit's raw anim
/// (`0x71e4d0`-`0x71e4d5`) before `0x1000000` and the resolve, zeroing its time on a mismatch
/// (`0x71e4da`). 12340 bug, kept on purpose: the compare tests the playing clip against the raw
/// anim (`0x71e473`, `0x71e4d5`, `0x71e54a`), so a model lacking the kit's anim restarts its
/// fallback on every base play.
pub(super) fn base_keeps_time(
    tr: &AnimationTransitions,
    player: &AnimationPlayer,
    anims: &ModelAnimations,
    raw_anim: u16,
) -> bool {
    let Some(node) = tr.get_main_animation() else {
        return false;
    };
    let current = anims
        .clips
        .iter()
        .find(|c| c.node == node)
        .is_some_and(|c| c.anim_id == raw_anim);
    current && player.animation(node).is_some_and(|a| !a.is_finished())
}

/// The loop flag of the sequence an override play arms: `0x71e400` writes the kit's anim onto
/// the copied sequence info, so the sequence's own loop decides rather than the request's kind.
pub(super) fn override_loops(
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
    default: bool,
) -> bool {
    anims
        .find(resolved(anims, id, catalog).id)
        .map_or(default, |c| c.looping)
}

/// Arms a base request through the override (`0x7385c0` -> `0x71e400`): a live override anim
/// already on the base sequence keeps its time, and a fresh override plays with the sequence's
/// own loop flag.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_requested(
    lock: &mut BaseArm,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    requested: u16,
    looping: bool,
    relaxed: bool,
    rate: f32,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    window: &mut Option<(bevy::animation::graph::AnimationNodeIndex, u32)>,
    override_id: Option<u16>,
    override_raw: Option<u16>,
) {
    let id = base_play_id(requested, override_id, catalog);
    if override_applies(requested, override_id, catalog) {
        if override_raw.is_some_and(|raw| base_keeps_time(tr, player, anims, raw)) {
            return;
        }
        let looping = override_loops(anims, id, catalog, looping);
        play(
            lock, tr, player, anims, id, looping, relaxed, rate, catalog, rng, window,
        );
    } else {
        play(
            lock, tr, player, anims, id, looping, relaxed, rate, catalog, rng, window,
        );
    }
}

/// Enters Special `sp`, returning the mode to adopt. Fall has no enter: the client loops Fall(40)
/// from the tick FALLING_FAR latches.
pub(super) fn enter_special(
    lock: &mut BaseArm,
    sp: Special,
    relaxed: bool,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    window: &mut Option<(bevy::animation::graph::AnimationNodeIndex, u32)>,
    override_id: Option<u16>,
    override_raw: Option<u16>,
) -> Mode {
    if sp == Special::Fall {
        play_requested(
            lock,
            tr,
            player,
            anims,
            sp.loop_id(),
            true,
            relaxed,
            1.0,
            catalog,
            rng,
            window,
            override_id,
            override_raw,
        );
        Mode::Looping(sp)
    } else {
        play_requested(
            lock,
            tr,
            player,
            anims,
            sp.enter(),
            false,
            false,
            1.0,
            catalog,
            rng,
            window,
            override_id,
            override_raw,
        );
        Mode::Entering(sp)
    }
}

/// Leaves Special `sp`, returning the mode to adopt: a new Special's entry, the land pick after an
/// airborne state, the gait for a pose cut by movement, else `sp`'s exit one-shot. `mv` is the unit
/// as it landed, `moving` as it is, `past_landing` a re-pick that came after the landing.
pub(super) fn leave_special(
    lock: &mut BaseArm,
    sp: Special,
    special: Option<Special>,
    moving: bool,
    relaxed: bool,
    mv: &select::MovementState,
    walk: f32,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    window: &mut Option<(bevy::animation::graph::AnimationNodeIndex, u32)>,
    frozen: &mut Option<bevy::animation::graph::AnimationNodeIndex>,
    override_id: Option<u16>,
    override_raw: Option<u16>,
    past_landing: bool,
) -> Mode {
    // Stills the cut airborne clip, so the gait fades in over a held kick as the reference shows.
    // How the reference holds it is untraced, and it is no pose snapshot (its blend source keeps
    // its own clock), so this must not spread to other cross-fades. Only the arc's own clip is
    // stilled; `frozen` names it for the rate write.
    if matches!(sp, Special::Jump | Special::Fall) {
        if let Some(node) = tr.get_main_animation() {
            if holds_own_clip(anims, catalog, sp, node) {
                if let Some(active) = player.animation_mut(node) {
                    active.set_speed(0.0);
                    *frozen = Some(node);
                }
            } else if benilla_assets::trace::enabled() {
                // Traced, since a declined freeze is otherwise invisible.
                let held = anims
                    .clips
                    .iter()
                    .find(|c| c.node == node)
                    .map(|c| c.anim_id);
                benilla_assets::trace::line(
                    "anim",
                    &format!(
                        "anim freeze DECLINED leaving {sp:?}: bone 0 holds {held:?}, not this \
                         arc's clip"
                    ),
                );
            }
        }
    }
    if let Some(next) = special {
        enter_special(
            lock,
            next,
            relaxed,
            tr,
            player,
            anims,
            catalog,
            rng,
            window,
            override_id,
            override_raw,
        )
    } else if matches!(sp, Special::Jump | Special::Fall) {
        // The land pick at touchdown. A backpedal, a walk or a walking pace picks none and the gait
        // starts at once, as it does when a re-pick came after the landing over JumpLandRun (187),
        // which holds no bit (`0x73d3c1`, then `0x741096`), or over JumpEnd (39) with a move set:
        // its bit `0x4` holds the default pick alone (`0x71e36a`), not a move's (`0x717050`).
        match jump_land_pick(mv, walk).filter(|&id| !past_landing || id == 39 && !moving) {
            Some(id) => {
                play_requested(
                    lock,
                    tr,
                    player,
                    anims,
                    id,
                    false,
                    false,
                    1.0,
                    catalog,
                    rng,
                    window,
                    override_id,
                    override_raw,
                );
                Mode::Land {
                    id,
                    flags: mv.flags,
                }
            }
            None => Mode::Gait,
        }
    } else if sp.interruptible_by_move() && moving {
        Mode::Gait
    } else {
        let exit = sp.exit();
        play_requested(
            lock,
            tr,
            player,
            anims,
            exit,
            false,
            false,
            1.0,
            catalog,
            rng,
            window,
            override_id,
            override_raw,
        );
        Mode::Exiting(sp, exit)
    }
}
