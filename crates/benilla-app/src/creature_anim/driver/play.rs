//! Base-track playback: arming clips, the base-animation lock, entering and leaving Specials.

use std::time::Duration;

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_formats::AnimDataCatalog;
use bevy::animation::transition::AnimationTransitions;
use bevy::animation::RepeatAnimation;
use bevy::prelude::*;

use super::super::{anim_kit_flag, find_resolved, resolved, AnimDriver, AnimKitEffect};
use super::select::{self, jump_land_pick, Mode, Special};

/// Bit `0x8` of the animation-state word `[unit+0xa38]`: a Birth (behaviour 127) plays on the
/// base and must end before the next pick (`0x7380ad`).
const BIRTH_HOLD: u32 = 0x8;
/// Bit `0x400000`: a Submerge (behaviour 201) plays on the base (`0x7380e7`).
const SUBMERGE_HOLD: u32 = 0x40_0000;
/// Bit `0x40`, the stand-state pick enable the submerge and stand-state stages read (`0x71e00d`,
/// `0x71e1f6`) and the re-pick's stand-state store gates on (`0x73ac9b`).
const STAND_EDGE: u32 = 0x40;
/// Bit `0x2000`: a melee or cast anim plays on a [`WHOLE_BODY`] model (`0x738169`).
const SWING_LOCK: u32 = 0x2000;
/// Bit `0x20000`: the model's `CreatureModelData.Flags & 0x8` (`0x72db79`, `0x73e6e2`), whose
/// plays all take the whole body (`0x738aa8`, `0x738d0e`).
const WHOLE_BODY: u32 = 0x2_0000;
/// Bit `0x40000`: LiftOff (192) or Land (200) plays (`0x7380db`).
const TAXI_LOCK: u32 = 0x4_0000;
/// Bit `0x80000`: Knockdown (121) plays (`0x7380b6`).
const KNOCKDOWN_LOCK: u32 = 0x8_0000;
/// Bit `0x2000000`: a tier transition (458 to 460) plays (`0x7380fd`).
const TIER_LOCK: u32 = 0x200_0000;

/// What a held one-shot's end does (`0x73b510`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HoldEnd {
    /// Birth ended: `0x73b971` clears `0x8` and re-picks.
    Birth,
    /// Submerge ended: `0x73b934` clears `0x400000` and plays Submerged (202).
    Submerge,
}

/// What [`end_finished`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LockEnd {
    /// A tier transition, whose end plays an anim of its own (`0x73b5ac`-`0x73b5b8`).
    Tier,
    /// Any other lock.
    Other,
}

/// A vehicle's own seat anim on its base (`0x756f80`), which closes the base play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SeatHold {
    /// A passenger's enter or exit, to the anim's end (`0x757345`).
    Transit,
    /// A passenger's ride loop, to its leaving (`0x7577e0`).
    Ride,
}

/// The bone a sequence is armed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bone {
    Base,
    Key,
}

/// The animation-state word `[unit+0xa38]` and the kit latch `[unit+0xfa4]`. The arm helper
/// `0x737ef0` sets the bits on the armed anim's behaviour, the base play `0x7385c0` refuses by
/// them, and the anim end `0x73bbd0` clears the ended anim's bit, played out or cut. A model
/// rebuild drops both with [`AnimDriver`], as the display change does (`0x73e6f8`, `0x73e702`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BaseArm {
    bits: u32,
    /// The anim each [`Bone`] holds until its end, as requested, with the bit it set.
    held: [Option<(u16, u32)>; 2],
    /// The passes the base's loop had run when the model last armed it again by itself (`0x831fc0`).
    rearmed: u32,
    /// A type-0 kit's anim, set after its play (`0x73b397`).
    latch: Option<u16>,
    /// The display the [`WHOLE_BODY`] bit was read for.
    display: Option<u32>,
    /// A mount's model, armed past the helper (`0x739173`), so it sets no bits.
    pub(super) mount: bool,
    /// Whether the base was armed this pass.
    pub(super) armed: bool,
    /// The [`Bone`]s whose anim ended or was cut since last taken, which spends a seat's starts.
    pub(super) ended: [bool; 2],
    /// The model's clock is stopped (`[model+0x64]`, `0x735dd0`).
    pub(super) frozen: bool,
    /// Bit `0x4000000` of `[vehicle+0x58]`: a seat's anim plays on the base (`0x756fee`).
    pub(super) seat: Option<SeatHold>,
}

impl Default for BaseArm {
    /// The constructor seeds the word `0x70` (`0x73f882`; `0x10` and `0x20` are not carried here)
    /// and the latch -1 (`0x73fb01`).
    fn default() -> Self {
        Self {
            bits: STAND_EDGE,
            held: [None; 2],
            rearmed: 0,
            latch: None,
            display: None,
            mount: false,
            armed: false,
            ended: [false; 2],
            frozen: false,
            seat: None,
        }
    }
}

impl BaseArm {
    /// The bit an anim's arm sets (`0x738095`-`0x738169`) and its end clears.
    fn bit(&self, id: u16, catalog: Option<&AnimDataCatalog>) -> u32 {
        match select::behavior_of(id, catalog) {
            _ if self.mount => 0,
            select::BIRTH => BIRTH_HOLD,
            select::KNOCKDOWN => KNOCKDOWN_LOCK,
            select::LIFT_OFF | select::LAND => TAXI_LOCK,
            select::SUBMERGE => SUBMERGE_HOLD,
            select::TO_FLY..=select::TO_GROUND | select::FLY_TO_GROUND => TIER_LOCK,
            // `0x73813f`-`0x738169`.
            b if self.whole_body() && (select::is_combat_anim(b) || select::is_cast_anim(b)) => {
                SWING_LOCK
            }
            _ => 0,
        }
    }

    /// The base play's refusals of `raw`, the id asked for before any remap: a death or birth anim
    /// passes `0xc0000` (`0x7386a1`-`0x7386c1`) and `0x2000` (`0x7386d3`-`0x7386f3`), none passes
    /// `0x2000000` (`0x7386c7`-`0x7386cd`).
    pub(super) fn refuses(&self, raw: u16, catalog: Option<&AnimDataCatalog>) -> bool {
        self.closed()
            || self.bits & TIER_LOCK != 0
            || self.locked() && {
                let behavior = select::behavior_of(raw, catalog);
                !select::is_death_behavior(behavior) && !select::is_birth_behavior(behavior)
            }
    }

    /// Whether a plain anim is refused.
    pub(super) fn locked(&self) -> bool {
        self.closed() || self.bits & (TAXI_LOCK | KNOCKDOWN_LOCK | TIER_LOCK | SWING_LOCK) != 0
    }

    /// Whether every base play is refused ahead of the word's own locks: a stopped model
    /// (`0x738673`) or a vehicle under a seat's anim (`0x73868e`).
    pub(super) fn closed(&self) -> bool {
        self.frozen || self.seat.is_some()
    }

    /// The anim just armed is a seat's, played past the helper, so it sets no bit (`0x756fd7`).
    fn hold_seat(&mut self, hold: SeatHold) {
        if let Some((_, bit)) = &mut self.held[Bone::Base as usize] {
            self.bits &= !std::mem::take(bit);
        }
        self.seat = Some(hold);
    }

    /// The passenger under the ride loop left (`0x7577e0`): the base opens. Whether it did.
    pub(super) fn leave_ride(&mut self, riding: bool) -> bool {
        let left = self.seat == Some(SeatHold::Ride) && !riding;
        if left {
            self.end(Bone::Base);
        }
        left
    }

    /// An enter's or exit's anim that nobody waits on ends as a ride loop does, with its last rider.
    pub(crate) fn let_seat_go(&mut self) {
        if self.seat.is_some() {
            self.seat = Some(SeatHold::Ride);
        }
    }

    /// The ride loop on the base.
    fn ride(&self) -> Option<u16> {
        self.held[Bone::Base as usize]
            .filter(|_| self.seat == Some(SeatHold::Ride))
            .map(|(id, _)| id)
    }

    /// Whether every play takes the whole body (`0x738aa8`).
    pub(super) fn whole_body(&self) -> bool {
        self.bits & WHOLE_BODY != 0
    }

    /// A display change (`0x73e6dc`-`0x73e702`): the locks, the holds and the latch go, and the new
    /// model's flag is read.
    pub(super) fn set_display(&mut self, display: Option<u32>, whole_body: impl Fn(u32) -> bool) {
        if self.display == display {
            return;
        }
        *self = Self {
            display,
            ..Self::default()
        };
        if display.is_some_and(whole_body) {
            self.bits |= WHOLE_BODY;
        }
    }

    /// `id` armed on `bone`: the sequence it cuts ends (`0x8269c0`), then its bit is set.
    pub(super) fn arm(&mut self, bone: Bone, id: u16, catalog: Option<&AnimDataCatalog>) {
        self.end(bone);
        let bit = self.bit(id, catalog);
        self.held[bone as usize] = Some((id, bit));
        self.bits |= bit;
        if bone == Bone::Base {
            self.armed = true;
            self.rearmed = 0;
        }
    }

    /// The model armed the base's loop again by itself (`0x832182`), `passes` run on its node.
    pub(super) fn rearm_loop(&mut self, passes: u32) {
        self.rearmed = passes;
    }

    /// `id` played on the key bone at its last anim's end, past the helper (`0x737ece`): no bit.
    pub(super) fn arm_after_end(&mut self, id: u16) {
        self.end(Bone::Key);
        self.held[Bone::Key as usize] = Some((id, 0));
    }

    /// The end of `bone`'s sequence: its bit clears (`0x73bd2e`-`0x73be6d`), and the latch goes
    /// unless a bone still holds its anim (`0x73bc81`-`0x73bcfa`).
    pub(super) fn end(&mut self, bone: Bone) {
        if bone == Bone::Base {
            self.seat = None; // `0x757345`
        }
        let Some((_, bit)) = self.held[bone as usize].take() else {
            return;
        };
        self.bits &= !bit;
        self.ended[bone as usize] = true;
        if !self
            .held
            .iter()
            .flatten()
            .any(|&(id, _)| Some(id) == self.latch)
        {
            self.latch = None;
        }
    }

    /// A type-0 kit's anim latched after its play, a refused one too (`0x73b38e`-`0x73b397`).
    pub(crate) fn set_latch(&mut self, anim: u16) {
        self.latch = Some(anim);
    }

    /// The latch let go ahead of its anim's end.
    pub(super) fn drop_latch(&mut self) {
        self.latch = None;
    }

    /// The latched kit anim.
    pub(crate) fn latch(&self) -> Option<u16> {
        self.latch
    }

    /// An enter's or exit's anim on the base, and whether it is let go, for tests.
    #[cfg(test)]
    pub(crate) fn hold_transit(&mut self) {
        self.seat = Some(SeatHold::Transit);
    }

    #[cfg(test)]
    pub(crate) fn lets_seat_go(&self) -> bool {
        self.seat == Some(SeatHold::Ride)
    }

    /// The carried bits, for tests.
    #[cfg(test)]
    pub(super) fn bits(&self) -> u32 {
        self.bits
    }

    /// The id last asked for on the base (`[bone+0x90]`, `0x832d75`), whatever clip it fell back to.
    pub(crate) fn asked_base(&self) -> Option<u16> {
        self.held[Bone::Base as usize].map(|(id, _)| id)
    }

    /// The held Birth or Submerge whose end is awaited.
    pub(super) fn held(&self) -> Option<u16> {
        self.held[Bone::Base as usize]
            .filter(|&(_, bit)| bit & (BIRTH_HOLD | SUBMERGE_HOLD) != 0)
            .map(|(id, _)| id)
    }

    /// Whether `0x400008` is set, so the submerge stage claims the pick with no id (`0x71dffc`).
    pub(crate) fn holds(&self) -> bool {
        self.bits & (BIRTH_HOLD | SUBMERGE_HOLD) != 0
    }

    /// Whether `0x40` is set (`0x71e00d`).
    pub(crate) fn stand_edge(&self) -> bool {
        self.bits & STAND_EDGE != 0
    }

    /// The stand-state change sets `0x40` before its re-pick (`0x73f1a0`).
    pub(super) fn set_stand_edge(&mut self) {
        self.bits |= STAND_EDGE;
    }

    /// The held Birth or Submerge's end, polled once a frame (`0x73bf23` calls `0x73b510` when the
    /// base sequence completes): clears its bit and says what follows.
    pub(super) fn hold_ended(
        &mut self,
        player: &AnimationPlayer,
        anims: &ModelAnimations,
        catalog: Option<&AnimDataCatalog>,
    ) -> Option<HoldEnd> {
        if !oneshot_finished(player, anims, self.held()?, catalog) {
            return None;
        }
        let submerge = self.bits & SUBMERGE_HOLD != 0;
        self.end(Bone::Base);
        Some(if submerge {
            HoldEnd::Submerge
        } else {
            HoldEnd::Birth
        })
    }
}

/// Whether the base's loop has run the passes its arm rolled.
pub(super) fn loop_ran_out(
    drv: &AnimDriver,
    tr: &AnimationTransitions,
    player: &AnimationPlayer,
) -> bool {
    drv.loop_window.is_some_and(|(node, budget)| {
        tr.get_main_animation() == Some(node)
            && player
                .animation(node)
                .is_some_and(|a| a.completions() >= budget)
    })
}

/// Ends the sequences that played out (`0x73bbd0`), but a held Birth or Submerge, whose end is
/// [`BaseArm::hold_ended`]'s. The lock the base let go, whose end re-picks (`0x73b510`).
pub(super) fn end_finished(
    drv: &mut AnimDriver,
    tr: &AnimationTransitions,
    player: &AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
) -> Option<LockEnd> {
    // Nothing waits on an end, or the model's clock is stopped.
    if drv.arm.frozen || !drv.arm.locked() && drv.arm.latch.is_none() {
        return None;
    }
    if drv.overlay.is_some_and(|ov| {
        player
            .animation(ov.node)
            .is_none_or(|a| a.is_finished() || ov.looping && a.completions() >= ov.passes)
    }) {
        drv.arm.end(Bone::Key);
    }
    let (id, bit) = drv.arm.held[Bone::Base as usize].filter(|_| !drv.arm.holds())?;
    // A seat's ride loop replays at its end and holds on (`0x747980`).
    if drv.arm.seat == Some(SeatHold::Ride)
        || !oneshot_finished(player, anims, id, catalog) && !loop_ran_out(drv, tr, player)
    {
        return None;
    }
    let seat = drv.arm.seat.is_some();
    drv.arm.end(Bone::Base);
    match bit {
        TIER_LOCK => Some(LockEnd::Tier),
        _ => (bit != 0 || seat).then_some(LockEnd::Other),
    }
}

/// Whether the vehicle's base is at the end of a seat's anim (`0x73c0f4`), or plays none.
pub(super) fn seat_anim_over(
    drv: &AnimDriver,
    tr: &AnimationTransitions,
    player: &AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
) -> bool {
    let base = drv.arm.held[Bone::Base as usize].filter(|_| drv.arm.seat.is_some());
    !drv.arm.frozen
        && base.is_none_or(|(id, _)| {
            oneshot_finished(player, anims, id, catalog) || loop_ran_out(drv, tr, player)
        })
}

/// The passengers' ride loops on their vehicle's base, past any lock (`0x756fd7`): a new one at
/// once, over an enter or exit anim too (`0x748f91`); else the playing one again as its passes run
/// out (`0x7573c7`), and one an enter or exit cut at that anim's end. 12340 bug, not kept:
/// that end replays the ended anim in the ride's place (`0x7573c7`).
#[allow(clippy::too_many_arguments)]
pub(super) fn play_rides(
    drv: &mut AnimDriver,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    rides: Option<&crate::vehicle::VehicleSeatLoop>,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
) {
    let seated = rides.map_or(&[][..], |r| &r.0);
    let new = seated.iter().rfind(|r| !drv.rides.has_seen(r));
    let id = match (new, drv.arm.seat) {
        (Some(&(_, id)), _) => Some(id),
        (None, None) => seated.last().map(|&(_, id)| id),
        (None, Some(SeatHold::Ride)) => drv.arm.ride().filter(|_| drv.gait.is_none()),
        (None, Some(SeatHold::Transit)) => None,
    };
    if drv.rides.0 != seated {
        drv.rides.0 = seated.to_vec();
    }
    let Some(id) = id else {
        return;
    };
    let hold = SeatHold::Ride;
    if play_seat(drv, tr, player, anims, id, hold, relaxed, catalog, rng) {
        drv.mode = Mode::Gait;
        drv.gait = Some(id);
        drv.deferred = None;
    }
}

/// A seat's anim on its vehicle's base (`0x756fd7`), past every lock and as authored.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_seat(
    drv: &mut AnimDriver,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    id: u16,
    hold: SeatHold,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
) -> bool {
    let dir = resolved(anims, id, catalog);
    let Some(head) = anims.find(dir.id) else {
        return false;
    };
    let (c, repeat, window) = match hold {
        SeatHold::Ride => {
            let (c, passes) = roll_loop(anims, head, relaxed, catalog, rng);
            (c, RepeatAnimation::Forever, Some((c.node, passes)))
        }
        SeatHold::Transit => {
            let (c, repeat) = roll_oneshot(anims, head, rng);
            (c, repeat, None)
        }
    };
    drv.loop_window = window;
    play_clip(&mut drv.arm, tr, player, c, id, repeat, 1.0, catalog);
    apply_direction(player, c, dir, 1.0);
    drv.arm.hold_seat(hold);
    true
}

/// Cross-fades into an already-resolved clip, past the lock: the caller asks [`BaseArm::refuses`]
/// first, but for the arms the reference makes past `0x7385c0`. `repeat` is always set, so a reused
/// node keeps no stale count. `requested` is the anim the play arms, before the model's fallback.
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
) {
    arm(
        tr,
        player,
        c,
        repeat,
        rate,
        Duration::from_secs_f32(c.blend_time.max(0.0)),
    );
    lock.arm(Bone::Base, requested, catalog);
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

/// Cross-fades into `c` over `blend`, touching no bit.
pub(super) fn arm(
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
/// publishes its `(node, R)` to `window` for the watchdog, a one-shot clears it. The lock tests
/// `raw`, the id asked for before the override made it `id`.
#[allow(clippy::too_many_arguments)]
pub(super) fn play(
    lock: &mut BaseArm,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    raw: u16,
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
    if lock.refuses(raw, catalog) {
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
        play_clip(lock, tr, player, c, id, repeat, rate, catalog);
        apply_direction(player, c, dir, rate);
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

/// A bone's anim as a base play reads it (`0x7173f0`): by the id asked for (`0x82673c`), not the clip
/// it fell back to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Playing {
    pub(super) id: u16,
    pub(super) node: bevy::animation::graph::AnimationNodeIndex,
    /// Its time (`0x82677e`) and its rate (`0x826781`).
    pub(super) at: f32,
    pub(super) rate: f32,
}

/// Whether a base play reads no anim there: its time, never wrapped, is out of its one length
/// (`0x8267b0`-`0x8267bc`, `0x717495`-`0x7174b0`), however many passes were rolled (`0x826b56`). So one
/// of several passes is over after its first, `rearmed` passes in, and a reversed one, which starts at
/// all `passes`' end (`0x826b7a`), until its last. One held on a frame ends as it is armed (`0x826c26`).
pub(super) fn past_one_pass(
    active: &bevy::animation::ActiveAnimation,
    rearmed: u32,
    passes: u32,
) -> bool {
    let passes = match active.repeat_mode() {
        RepeatAnimation::Count(n) => n,
        RepeatAnimation::Never => 1,
        RepeatAnimation::Forever => passes,
    };
    let run = active.completions().saturating_sub(rearmed);
    active.is_finished()
        || if active.speed() > 0.0 {
            run >= 1
        } else {
            active.speed() == 0.0 || run + 1 < passes
        }
}

/// The base's anim as a base play reads it, `None` past its first pass ([`past_one_pass`]).
pub(super) fn base_asked(
    drv: &AnimDriver,
    tr: &AnimationTransitions,
    player: &AnimationPlayer,
    anims: &ModelAnimations,
) -> Option<Playing> {
    let node = tr.get_main_animation()?;
    let active = player.animation(node)?;
    let passes = drv.loop_window.filter(|&(n, _)| n == node);
    let rearmed = drv.arm.rearmed;
    let passes = passes.map_or(1, |(_, to)| to.saturating_sub(rearmed));
    // An arc's clip a landing stilled still counts as running, at its own rate.
    let stilled = drv.frozen == Some(node);
    if !stilled && past_one_pass(active, rearmed, passes) {
        return None;
    }
    let clip = || anims.clips.iter().find(|c| c.node == node);
    let id = drv.arm.asked_base().or_else(|| Some(clip()?.anim_id))?;
    Some(Playing {
        id,
        node,
        at: active.seek_time(),
        rate: if stilled { 1.0 } else { active.speed() },
    })
}

/// The torso's anim as a base play reads it, `None` past its first pass (`0x717504`-`0x717525`).
pub(super) fn torso_asked(drv: &AnimDriver, player: &AnimationPlayer) -> Option<Playing> {
    let ov = drv.overlay?;
    let active = player.animation(ov.node)?;
    (!past_one_pass(active, 0, ov.passes)).then(|| Playing {
        id: ov.id,
        node: ov.node,
        at: active.seek_time(),
        rate: active.speed(),
    })
}

/// What an anim-kit effect's `id` finds in a bone's slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum KitBase {
    /// Itself, which runs on (`0x738000`).
    Runs,
    /// Another anim, or none: it starts at the time `at`, the kit's raw anim's own when that plays
    /// (`0x71e4d0`-`0x71e4da`), and at the `rate` of the anim it replaces (`0x71e4ce`, `0x738065`).
    From { at: f32, rate: f32 },
}

impl KitBase {
    /// The start and the authored rate, over no anim (`0x7174ae`-`0x7174c0`).
    pub(super) const FRESH: Self = Self::From { at: 0.0, rate: 1.0 };
}

/// See [`KitBase`]: `playing` is the slot's anim.
pub(super) fn kit_over(
    playing: Option<Playing>,
    id: u16,
    raw: Option<u16>,
    catalog: Option<&AnimDataCatalog>,
) -> KitBase {
    if playing.is_some_and(|p| p.id == id) {
        return KitBase::Runs;
    }
    let (at, rate) = kit_start(playing, id, raw, catalog);
    KitBase::From { at, rate }
}

/// The time and the rate an anim-kit effect's `id` takes from its slot's anim (`0x71e4ce`-`0x71e4da`),
/// a dead or dying one the authored rate (`0x737f97`).
pub(super) fn kit_start(
    playing: Option<Playing>,
    id: u16,
    raw: Option<u16>,
    catalog: Option<&AnimDataCatalog>,
) -> (f32, f32) {
    let Some(p) = playing else {
        return (0.0, 1.0);
    };
    let at = if Some(p.id) == raw { p.at } else { 0.0 };
    let dead = select::is_dead_or_dying(id, catalog);
    (at, if dead { 1.0 } else { p.rate })
}

/// See [`KitBase`].
pub(super) fn kit_on_base(
    drv: &AnimDriver,
    tr: &AnimationTransitions,
    player: &AnimationPlayer,
    anims: &ModelAnimations,
    id: u16,
    raw: Option<u16>,
    catalog: Option<&AnimDataCatalog>,
) -> KitBase {
    kit_over(base_asked(drv, tr, player, anims), id, raw, catalog)
}

/// Moves an anim just armed, `duration` seconds long, to the time `at` it takes over: a reversed one's
/// counts from its end (`0x826b7a`, `0x826bd5`), one held on a frame stays there.
pub(super) fn take_over_at(active: &mut bevy::animation::ActiveAnimation, duration: f32, at: f32) {
    let speed = active.speed();
    if speed < 0.0 {
        active.seek_to((duration - at).max(0.0));
    } else if speed > 0.0 && active.seek_time() != at {
        active.seek_to(at);
    }
}

/// [`take_over_at`] for the anim just armed on the base.
pub(super) fn seek_base(
    tr: &AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    at: f32,
) {
    let node = tr.get_main_animation();
    let clip = node.and_then(|n| anims.clips.iter().find(|c| c.node == n));
    if let Some((c, active)) = clip.and_then(|c| Some((c, player.animation_mut(c.node)?))) {
        take_over_at(active, c.duration, at);
    }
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

/// The base's id as the fall stage reads it (`0x724239`), its last asked for however long it ran.
pub(super) fn base_id(
    drv: &AnimDriver,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
) -> Option<u16> {
    drv.arm.asked_base().or_else(|| {
        let node = tr.get_main_animation()?;
        let clip = anims.clips.iter().find(|c| c.node == node);
        clip.map(|c| c.anim_id)
    })
}

/// A re-pick that picks the loop `requested`, which runs on if it is the base's already (`0x738000`).
#[allow(clippy::too_many_arguments)]
pub(super) fn repick_loop(
    drv: &mut AnimDriver,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    requested: u16,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    override_id: Option<u16>,
    override_raw: Option<u16>,
) {
    let id = base_play_id(requested, override_id, catalog);
    if base_asked(drv, tr, player, anims).is_some_and(|p| p.id == id) {
        return;
    }
    play_requested(
        drv,
        tr,
        player,
        anims,
        requested,
        true,
        relaxed,
        1.0,
        catalog,
        rng,
        override_id,
        override_raw,
    );
}

/// Arms a base request through the override (`0x7385c0` -> `0x71e400`): a live override anim
/// already on the base sequence keeps its time, and a fresh override plays with the sequence's
/// own loop flag.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_requested(
    drv: &mut AnimDriver,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    requested: u16,
    looping: bool,
    relaxed: bool,
    rate: f32,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    override_id: Option<u16>,
    override_raw: Option<u16>,
) {
    let id = base_play_id(requested, override_id, catalog);
    let (looping, at, rate) = if override_applies(requested, override_id, catalog) {
        let on_base = kit_on_base(drv, tr, player, anims, id, override_raw, catalog);
        let KitBase::From { at, rate } = on_base else {
            return;
        };
        (override_loops(anims, id, catalog, looping), at, rate)
    } else {
        (looping, 0.0, rate)
    };
    if drv.arm.refuses(requested, catalog) {
        return;
    }
    play(
        &mut drv.arm,
        tr,
        player,
        anims,
        requested,
        id,
        looping,
        relaxed,
        rate,
        catalog,
        rng,
        &mut drv.loop_window,
    );
    seek_base(tr, player, anims, at);
}

/// Enters Special `sp`, returning the mode to adopt. Fall has no enter: the client loops Fall(40)
/// from the tick FALLING_FAR latches.
pub(super) fn enter_special(
    drv: &mut AnimDriver,
    sp: Special,
    relaxed: bool,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    override_id: Option<u16>,
    override_raw: Option<u16>,
) -> Mode {
    if sp == Special::Fall {
        play_requested(
            drv,
            tr,
            player,
            anims,
            sp.loop_id(),
            true,
            relaxed,
            1.0,
            catalog,
            rng,
            override_id,
            override_raw,
        );
        Mode::Looping(sp)
    } else {
        play_requested(
            drv,
            tr,
            player,
            anims,
            sp.enter(),
            false,
            false,
            1.0,
            catalog,
            rng,
            override_id,
            override_raw,
        );
        Mode::Entering(sp)
    }
}

/// Leaves Special `sp`, returning the mode to adopt: a new Special's entry, the land pick after an
/// airborne state, else the gait's pick. `mv` is the unit
/// as it landed, `moving` as it is, `past_landing` a re-pick that came after the landing.
pub(super) fn leave_special(
    drv: &mut AnimDriver,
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
                    drv.frozen = Some(node);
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
            drv,
            next,
            relaxed,
            tr,
            player,
            anims,
            catalog,
            rng,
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
                    drv,
                    tr,
                    player,
                    anims,
                    id,
                    false,
                    false,
                    1.0,
                    catalog,
                    rng,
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
    } else {
        // A pose's end is a re-pick (`0x73f1ad`, `0x73ed10`), its way up the stand state's own.
        Mode::Gait
    }
}
