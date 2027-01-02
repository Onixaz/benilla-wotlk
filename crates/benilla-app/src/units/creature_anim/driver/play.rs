//! Base-track playback: arming clips, the base-animation lock, entering and leaving Specials.

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_formats::AnimDataCatalog;
use benilla_world::rig_anim::{AnimClock, AnimPlayer, AnimSlot, ArmParams, WalkedCompletion};

use super::super::{anim_kit_flag, find_resolved, resolved, AnimDriver, AnimKitEffect, Overlay};
use super::select::{self, jump_land_pick, Mode, Special};

/// Bit `0x4` of the animation-state word `[unit+0xa38]`: JumpEnd (behaviour 39) plays, and no turn's
/// shuffle (`0x71df13`) nor default pick (`0x71e36a`) replaces it (`0x7380c2`).
const JUMP_END_HOLD: u32 = 0x4;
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
    /// JumpEnd ended: `0x73b956` clears `0x4` and re-picks.
    JumpEnd,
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
            select::JUMP_END => JUMP_END_HOLD,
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
        }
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

    /// The carried bits, for tests.
    #[cfg(test)]
    pub(super) fn bits(&self) -> u32 {
        self.bits
    }

    /// The id last asked for on the base (`[bone+0x90]`, `0x832d75`), whatever clip it fell back to.
    pub(crate) fn asked_base(&self) -> Option<u16> {
        self.held[Bone::Base as usize].map(|(id, _)| id)
    }

    /// The id last asked for on the key bone, as [`Self::asked_base`].
    pub(crate) fn asked_key(&self) -> Option<u16> {
        self.held[Bone::Key as usize].map(|(id, _)| id)
    }

    /// The held JumpEnd, Birth or Submerge whose end is awaited.
    pub(super) fn held(&self) -> Option<u16> {
        self.held[Bone::Base as usize]
            .filter(|&(_, bit)| bit & (JUMP_END_HOLD | BIRTH_HOLD | SUBMERGE_HOLD) != 0)
            .map(|(id, _)| id)
    }

    /// Whether `0x40000c` is set, so the turn gate refuses a shuffle (`0x71df13`).
    pub(super) fn holds_turn(&self) -> bool {
        self.holds() || self.holds_default()
    }

    /// Whether `0x4` is set, so the default stage picks nothing (`0x71e36a` tests `0x800004`).
    pub(super) fn holds_default(&self) -> bool {
        self.bits & JUMP_END_HOLD != 0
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

    /// The held JumpEnd, Birth or Submerge's end, polled once a frame (`0x73bf23` calls `0x73b510` when the
    /// base sequence completes): clears its bit and says what follows.
    pub(super) fn hold_ended(
        &mut self,
        player: &AnimPlayer,
        anims: &ModelAnimations,
        catalog: Option<&AnimDataCatalog>,
        now_ms: i64,
    ) -> Option<HoldEnd> {
        if !oneshot_finished(player, anims, self.held()?, catalog, now_ms) {
            return None;
        }
        let (_, bit) = self.held[Bone::Base as usize]?;
        self.end(Bone::Base);
        Some(match bit {
            SUBMERGE_HOLD => HoldEnd::Submerge,
            BIRTH_HOLD => HoldEnd::Birth,
            _ => HoldEnd::JumpEnd,
        })
    }
}

/// Whether the base's loop has come to the pass end the unit answers.
pub(super) fn loop_ran_out(drv: &AnimDriver, player: &AnimPlayer, now_ms: i64) -> bool {
    drv.loop_end.is_some_and(|(clip_idx, pass)| {
        !drv.unwalked
            && player.root().is_some_and(|s| {
                s.current.clip == Some(clip_idx) && s.current.completions(now_ms) >= pass
            })
    })
}

/// Whether the torso's play `ov` is over: a one-shot played out, or a loop at the pass end it is
/// told of.
pub(super) fn torso_over(drv: &AnimDriver, player: &AnimPlayer, ov: Overlay, now_ms: i64) -> bool {
    player
        .bone(ov.bone)
        .filter(|s| s.current.clip == Some(ov.clip))
        .is_none_or(|s| {
            s.current.is_finished(now_ms)
                || ov.looping
                    && (ov.passes == 0
                        || !drv.unwalked && s.current.completions(now_ms) >= ov.passes)
        })
}

/// Ends the sequences that played out (`0x73bbd0`), but a held Birth or Submerge, whose end is
/// [`BaseArm::hold_ended`]'s. The lock the base let go, whose end re-picks (`0x73b510`).
pub(super) fn end_finished(
    drv: &mut AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> Option<LockEnd> {
    // Nothing waits on an end, or the model's clock is stopped.
    if drv.arm.frozen || !drv.arm.locked() && drv.arm.latch.is_none() {
        return None;
    }
    if drv
        .overlay
        .is_some_and(|ov| torso_over(drv, player, ov, now_ms))
    {
        drv.arm.end(Bone::Key);
    }
    let (id, bit) = drv.arm.held[Bone::Base as usize].filter(|_| !drv.arm.holds())?;
    // A seat's ride loop replays at its end and holds on (`0x747980`).
    if drv.arm.seat == Some(SeatHold::Ride)
        || !oneshot_finished(player, anims, id, catalog, now_ms)
            && !loop_ran_out(drv, player, now_ms)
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

/// The passengers' ride loops on their vehicle's base, past any lock (`0x756fd7`): a new one at
/// once, over an enter or exit anim too (`0x748f91`); else the playing one again as its passes run
/// out (`0x7573c7`), and one an enter or exit cut at that anim's end. 12340 bug, not kept:
/// that end replays the ended anim in the ride's place (`0x7573c7`).
#[allow(clippy::too_many_arguments)]
pub(super) fn play_rides(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    rides: Option<&crate::units::vehicle::VehicleSeatLoop>,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    clock: &AnimClock,
) {
    let seated = rides.map_or(&[][..], |r| &r.0);
    let new = seated.iter().rfind(|r| !drv.rides.0.contains(r));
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
    if play_seat(drv, player, anims, id, hold, relaxed, catalog, rng, clock) {
        drv.mode = Mode::Gait;
        drv.gait = Some(id);
        drv.deferred = None;
    }
}

/// One seat anim from the queue of a model that has just loaded, started as of its ask
/// (`0x834339`); whether it took the base. A ride whose passenger has left, or whose place an exit
/// took, plays one pass.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_queued_seat(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    ask: crate::units::creature_anim::QueuedSeat,
    rides: Option<&crate::units::vehicle::VehicleSeatLoop>,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    clock: &AnimClock,
) -> bool {
    let clock = AnimClock {
        now_ms: ask.at_ms,
        ..*clock
    };
    if let Some(kb) = ask.key_bone {
        let bone = anims.pose.key_bone(kb);
        let clip = crate::units::creature_anim::resolved_clip_index(anims, ask.anim, catalog);
        if let (Some(bone), Some(clip)) = (bone, clip) {
            let (idx, data) = (clip as u16, &anims.clips[clip]);
            match ask.ride.filter(|r| r.claims) {
                Some(r) => player.ride_vehicle_key_bone(r.rider, kb, bone, idx, data, &clock),
                None => player.play_vehicle_key_bone(bone, idx, data, &clock),
            }
        }
        return false;
    }
    let looping = ask
        .ride
        .is_some_and(|r| rides.is_some_and(|l| l.0.contains(&(r.seat, ask.anim))));
    let hold = if looping {
        SeatHold::Ride
    } else {
        SeatHold::Transit
    };
    let played = play_seat(
        drv, player, anims, ask.anim, hold, relaxed, catalog, rng, &clock,
    );
    if played {
        if looping {
            drv.mode = Mode::Gait;
            drv.gait = Some(ask.anim);
        } else {
            drv.mode = Mode::Swing {
                id: ask.anim,
                under: None,
            };
            drv.gait = None;
        }
    }
    played
}

/// A seat's anim on its vehicle's base (`0x756fd7`), past every lock and as authored.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_seat(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    id: u16,
    hold: SeatHold,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    clock: &AnimClock,
) -> bool {
    let dir = resolved(anims, id, catalog);
    let Some(head_idx) = anims.find_index(dir.id) else {
        return false;
    };
    let (clip_idx, c, looping, replay, window) = match hold {
        SeatHold::Ride => {
            let (idx, c, passes) = roll_loop(anims, head_idx, relaxed, catalog, rng);
            (idx, c, true, passes, Some((idx, 1)))
        }
        SeatHold::Transit => {
            let (idx, c, replay) = roll_oneshot(anims, head_idx, rng);
            (idx, c, false, replay, None)
        }
    };
    drv.loop_end = window;
    play_clip(
        &mut drv.arm,
        player,
        clip_idx,
        c,
        id,
        dir.dir_flags,
        looping,
        replay,
        looping,
        1.0,
        catalog,
        clock,
    );
    drv.arm.hold_seat(hold);
    true
}

/// Cross-fades into an already-resolved clip, past the lock: the caller asks [`BaseArm::refuses`]
/// first, but for the arms the reference makes past `0x7385c0`. `requested` is the anim the play
/// arms, before the model's fallback.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_clip(
    lock: &mut BaseArm,
    player: &mut AnimPlayer,
    clip_idx: u16,
    c: &AnimClip,
    requested: u16,
    dir_flags: u16,
    looping: bool,
    replay: u32,
    auto_vary: bool,
    rate: f32,
    catalog: Option<&AnimDataCatalog>,
    clock: &AnimClock,
) {
    arm(
        player, clip_idx, c, requested, dir_flags, looping, replay, auto_vary, rate, true, clock,
    );
    lock.arm(Bone::Base, requested, catalog);
}

/// Arms a looping clip with no cross-fade, as the dismount teardown calls `0x826c40` with
/// `blend = false`: skips the blend block and its primary-to-outgoing copy, so the clip is the
/// pose at once.
#[allow(clippy::too_many_arguments)]
pub(super) fn cut_loop(
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    window: &mut Option<(u16, u32)>,
    clock: &AnimClock,
) {
    let dir = resolved(anims, id, catalog);
    let Some(head_idx) = anims.find_index(dir.id) else {
        return;
    };
    let (clip_idx, c, r) = roll_loop(anims, head_idx, true, catalog, rng);
    *window = Some((clip_idx, 1));
    arm(
        player,
        clip_idx,
        c,
        id,
        dir.dir_flags,
        true,
        r,
        true,
        1.0,
        false,
        clock,
    );
}

/// Arms `clip_idx` on bone 0, touching no driver lock bit.
#[allow(clippy::too_many_arguments)]
pub(super) fn arm(
    player: &mut AnimPlayer,
    clip_idx: u16,
    c: &AnimClip,
    requested: u16,
    dir_flags: u16,
    looping: bool,
    replay: u32,
    auto_vary: bool,
    rate: f32,
    blend: bool,
    clock: &AnimClock,
) {
    player.arm_bone(
        0,
        clip_idx,
        c,
        ArmParams {
            requested_id: Some(requested),
            dir_flags,
            time_ms: 0,
            rate,
            blend,
            auto_vary,
            replay,
            looping: Some(looping),
        },
        clock,
    );
}

/// A one-shot arm's rolls in `0x826c40`'s order: the variation, then the picked clip's replay
/// count, of which a clip authored as a loop plays its first ([`single_pass`]).
pub(super) fn roll_oneshot<'a>(
    anims: &'a ModelAnimations,
    head_idx: u16,
    rng: &mut benilla_assets::AnimRng,
) -> (u16, &'a AnimClip, u32) {
    let head = &anims.clips[head_idx as usize];
    let idx = anims
        .pick_variation_index(head.anim_id, rng.draw())
        .unwrap_or(head_idx);
    let c = &anims.clips[idx as usize];
    let r = rng.replay_count(c.replay);
    (idx, c, single_pass(c, r))
}

/// The passes a play of `c` made once runs of the `rolled` ones: a clip without flag `0x1` ends at its
/// first (`0x83234d`), and that end picks again.
pub(super) fn single_pass(c: &AnimClip, rolled: u32) -> u32 {
    if c.looping {
        1
    } else {
        rolled
    }
}

/// A looping arm's variation (`variationIdx = -1`): the weighted walk (the idle fidget), but the
/// head for a Stand or ready id under combat or cast ([`select::takes_head`]).
pub(super) fn pick_loop_variation<'a>(
    anims: &'a ModelAnimations,
    head_idx: u16,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
) -> (u16, &'a AnimClip) {
    let head = &anims.clips[head_idx as usize];
    let idx = if select::takes_head(relaxed, head.anim_id, catalog) {
        head_idx
    } else {
        anims
            .pick_variation_index(head.anim_id, rng.draw())
            .unwrap_or(head_idx)
    };
    (idx, &anims.clips[idx as usize])
}

/// A looping arm's rolls in `0x826c40`'s order. The replay count is drawn and set (`0x826b56`), but
/// ends a clamped sequence alone (`0x83234d`): a loop's every pass ends.
pub(super) fn roll_loop<'a>(
    anims: &'a ModelAnimations,
    head_idx: u16,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
) -> (u16, &'a AnimClip, u32) {
    let (idx, c) = pick_loop_variation(anims, head_idx, relaxed, catalog, rng);
    let r = rng.replay_count(c.replay);
    (idx, c, r)
}

/// The model's own end of a pass no pick replaced (`0x831fc0`): an arm that rolled its variation,
/// of an id with several, rolls again from where the pass ended; any other loops on as it is.
pub(super) fn model_loop_end(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    rng: &mut benilla_assets::AnimRng,
    clock: &AnimClock,
) {
    let Some(state) = player.root() else {
        return;
    };
    let (slot, requested_id) = (state.current, state.requested_id);
    let Some(clip_idx) = slot.clip else {
        return;
    };
    let passes = slot.completions(clock.now_ms);
    let pass_end = slot.start_ms + i64::from(passes) * slot.period_ms() - 1;
    let end = WalkedCompletion {
        bone_state: 0,
        clip_idx,
        anim_id: slot.anim_id,
        requested_id,
        start_ms: slot.start_ms,
        overshoot_ms: (clock.now_ms - pass_end).max(0),
    };
    player.default_variation_rearm(end, anims, rng, clock);
    drv.loop_end = match player.root().map(|s| s.current) {
        Some(now) if now.start_ms != slot.start_ms || now.clip != slot.clip => {
            now.clip.map(|c| (c, 1))
        }
        _ => Some((clip_idx, passes + 1)),
    };
}

/// How far into its stride a moving unit's gait starts (`0x7388b4`-`0x73898c`): as far as the base's
/// anim had run into its own when that one travels too, scaled to the new one's length, so a gait
/// that replays itself loses no time to the frame its pass ended in. Any other starts at 0.
pub(super) fn stride_start(
    player: &AnimPlayer,
    anims: &ModelAnimations,
    id: u16,
    head: &AnimClip,
    speed: Option<f32>,
    now_ms: i64,
) -> i32 {
    let Some(was) = player.root().map(|s| s.current) else {
        return 0;
    };
    let Some(from) = was.clip.and_then(|c| anims.clip(c)) else {
        return 0;
    };
    let (from_ms, to_ms) = (i64::from(from.duration_ms()), i64::from(head.duration_ms()));
    if speed.is_none()
        || !select::is_locomotion(id)
        || head.move_speed == 0.0
        || from.move_speed == 0.0
        || from_ms == 0
        || to_ms == 0
    {
        return 0;
    }
    (was.run_ms(now_ms).max(0) * to_ms / from_ms % to_ms) as i32
}

/// Resolves `id` through the model's baked fallback and cross-fades into it with its rolls; a loop
/// publishes its clip and first pass to `window`, a one-shot clears it. The lock
/// tests `raw`, the id asked for before the override made it `id`.
#[allow(clippy::too_many_arguments)]
pub(super) fn play(
    lock: &mut BaseArm,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    raw: u16,
    id: u16,
    looping: bool,
    relaxed: bool,
    rate: f32,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    window: &mut Option<(u16, u32)>,
    clock: &AnimClock,
) {
    // The guard returns before the arm helper rolls, so a refused play draws nothing from the one
    // shared random stream.
    if lock.refuses(raw, catalog) {
        return;
    }
    let dir = resolved(anims, id, catalog);
    if let Some(head_idx) = anims.find_index(dir.id) {
        let (clip_idx, c, replay, auto_vary) = if looping {
            let (idx, c, r) = roll_loop(anims, head_idx, relaxed, catalog, rng);
            *window = Some((idx, 1));
            let vary = !select::takes_head(relaxed, c.anim_id, catalog);
            (idx, c, r, vary)
        } else {
            *window = None;
            let (idx, c, r) = roll_oneshot(anims, head_idx, rng);
            (idx, c, r, false)
        };
        play_clip(
            lock,
            player,
            clip_idx,
            c,
            id,
            dir.dir_flags,
            looping,
            replay,
            auto_vary,
            rate,
            catalog,
            clock,
        );
    }
}

/// Writes the rate of whatever bone 0 holds, once a frame in every mode: the client's per-frame
/// write over the armed clip sits outside the selector, and a creature's JumpLandRun (187) resolves
/// to its Run (5) through the model's lookup, a gait cycle that needs the rate. Only a clip the
/// scaler covers is written, so the fast path's 2× and the whiff's 0.5× survive. The rate keeps the
/// direction mode the requested id's fallback gave the clip (`0x826b00`), so a reversed Walk stays
/// reversed at its gait rate. [`AnimDriver::gait_rate`] gets the rate read back off bone 0.
#[allow(clippy::too_many_arguments)]
pub(super) fn sync_base_rate(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    speed: f32,
    model_scale: f32,
    now_ms: i64,
) {
    let Some(clip_idx) = player.root_clip() else {
        return;
    };
    if let Some((clip, rate)) = anims
        .clip(clip_idx)
        .and_then(|c| select::scaled_rate(c, speed, model_scale).map(|r| (c, r)))
    {
        let requested = drv.playing().0;
        let dir = match drv.base_dir {
            Some((idx, req, dir)) if idx == clip_idx && Some(req) == requested => dir,
            _ => {
                // Re-resolved only when the clip or the request changes.
                let dir = requested
                    .map(|req| resolved(anims, req, catalog))
                    .filter(|r| r.id == clip.anim_id)
                    .map_or(0, |r| r.dir_flags);
                drv.base_dir = requested.map(|req| (clip_idx, req, dir));
                dir
            }
        };
        let rate = benilla_assets::ResolvedAnim {
            id: clip.anim_id,
            dir_flags: dir,
        }
        .rate(rate);
        player.set_bone_speed(0, rate, now_ms);
    }
    drv.gait_rate = player.root().map_or(1.0, |s| s.current.rate);
}

/// Whether one-shot `id`, resolved as [`play`] resolved it, has finished on bone 0; a model with
/// no clip for it (or bone 0 playing another id) counts as finished.
pub(super) fn oneshot_finished(
    player: &AnimPlayer,
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> bool {
    let Some(head) = find_resolved(anims, id, catalog) else {
        return true;
    };
    let Some(state) = player.root() else {
        return true;
    };
    let Some(clip_idx) = state.current.clip else {
        return true;
    };
    let Some(clip) = anims.clip(clip_idx) else {
        return true;
    };
    if clip.anim_id != head.anim_id {
        return true;
    }
    state.current.is_finished(now_ms)
}

/// Whether the kit or swing anim `id` on the base is over: a one-shot played out, or a loop at the
/// pass end the unit answers.
pub(super) fn swing_over(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> bool {
    oneshot_finished(player, anims, id, catalog, now_ms) || loop_ran_out(drv, player, now_ms)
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
    pub(super) clip: u16,
    pub(super) bone: u16,
    /// Its time (`0x82677e`) and its rate (`0x826781`).
    pub(super) at: f32,
    pub(super) rate: f32,
}

/// Whether a base play reads no anim there: its time, never wrapped, is out of its one length
/// (`0x8267b0`-`0x8267bc`, `0x717495`-`0x7174b0`), however many passes were rolled (`0x826b56`). So one
/// of several passes is over after its first, and a reversed one, which starts at all its passes' end
/// (`0x826b7a`), until its last. One held on a frame ends as it is armed (`0x826c26`).
pub(super) fn past_one_pass(slot: &AnimSlot, now_ms: i64) -> bool {
    slot.is_finished(now_ms)
        || slot.rate == 0.0
        || slot.run_ms(now_ms) >= i64::from(slot.duration_ms)
}

/// The base's anim as a base play reads it, `None` past its first pass ([`past_one_pass`]).
pub(super) fn base_asked(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    now_ms: i64,
) -> Option<Playing> {
    let state = player.root()?;
    let clip_idx = state.current.clip?;
    if past_one_pass(&state.current, now_ms) {
        return None;
    }
    let id = drv
        .arm
        .asked_base()
        .or_else(|| Some(anims.clip(clip_idx)?.anim_id))?;
    Some(Playing {
        id,
        clip: clip_idx,
        bone: 0,
        at: state.current.sample_time_secs(now_ms),
        rate: state.current.rate,
    })
}

/// The torso's anim as a base play reads it, `None` past its first pass (`0x717504`-`0x717525`).
pub(super) fn torso_asked(drv: &AnimDriver, player: &AnimPlayer, now_ms: i64) -> Option<Playing> {
    let ov = drv.overlay?;
    let state = player.bone(ov.bone)?;
    if state.current.clip != Some(ov.clip) {
        return None;
    }
    (!past_one_pass(&state.current, now_ms)).then(|| Playing {
        id: ov.id,
        clip: ov.clip,
        bone: ov.bone,
        at: state.current.sample_time_secs(now_ms),
        rate: state.current.rate,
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
    player: &AnimPlayer,
    anims: &ModelAnimations,
    id: u16,
    raw: Option<u16>,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> KitBase {
    kit_over(base_asked(drv, player, anims, now_ms), id, raw, catalog)
}

/// Moves the anim just armed on `bone` to the time `at` it takes over: a reversed one counts from
/// its end (`0x826b7a`, `0x826bd5`), one held on a frame stays there.
pub(super) fn seek_bone(player: &mut AnimPlayer, bone: u16, at: f32, now_ms: i64) {
    if at <= 0.0 {
        return;
    }
    let Some(state) = player.bone(bone) else {
        return;
    };
    let speed = state.current.rate;
    let dur = state.current.duration_ms as f32 / 1000.0;
    if speed < 0.0 {
        let target = ((dur - at).max(0.0) * 1000.0).round() as i32;
        player.seek_bone_ms(bone, target, now_ms);
    } else if speed > 0.0 {
        let target = (at * 1000.0).round() as i32;
        player.seek_bone_ms(bone, target, now_ms);
    }
}

/// [`seek_bone`] for bone 0.
pub(super) fn seek_base(player: &mut AnimPlayer, at: f32, now_ms: i64) {
    seek_bone(player, 0, at, now_ms);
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
    player: &AnimPlayer,
    anims: &ModelAnimations,
) -> Option<u16> {
    drv.arm.asked_base().or_else(|| {
        let clip_idx = player.root_clip()?;
        anims.clip(clip_idx).map(|c| c.anim_id)
    })
}

/// A re-pick that picks the loop `requested`, which runs on if it is the base's already (`0x738000`).
#[allow(clippy::too_many_arguments)]
pub(super) fn repick_loop(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    requested: u16,
    relaxed: bool,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    override_id: Option<u16>,
    override_raw: Option<u16>,
    clock: &AnimClock,
) {
    let id = base_play_id(requested, override_id, catalog);
    if base_asked(drv, player, anims, clock.now_ms).is_some_and(|p| p.id == id) {
        return;
    }
    play_requested(
        drv,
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
        clock,
    );
}

/// Arms a base request through the override (`0x7385c0` -> `0x71e400`): a live override anim
/// already on the base sequence keeps its time, and a fresh override plays with the sequence's
/// own loop flag.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_requested(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    requested: u16,
    looping: bool,
    relaxed: bool,
    rate: f32,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    override_id: Option<u16>,
    override_raw: Option<u16>,
    clock: &AnimClock,
) {
    let id = base_play_id(requested, override_id, catalog);
    let (looping, at, rate) = if override_applies(requested, override_id, catalog) {
        let on_base = kit_on_base(drv, player, anims, id, override_raw, catalog, clock.now_ms);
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
        player,
        anims,
        requested,
        id,
        looping,
        relaxed,
        rate,
        catalog,
        rng,
        &mut drv.loop_end,
        clock,
    );
    seek_base(player, at, clock.now_ms);
}

/// Enters Special `sp`, returning the mode to adopt. Fall has no enter: the client loops Fall(40)
/// from the tick FALLING_FAR latches.
#[allow(clippy::too_many_arguments)]
pub(super) fn enter_special(
    drv: &mut AnimDriver,
    sp: Special,
    relaxed: bool,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    override_id: Option<u16>,
    override_raw: Option<u16>,
    clock: &AnimClock,
) -> Mode {
    if sp == Special::Fall {
        play_requested(
            drv,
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
            clock,
        );
        Mode::Looping(sp)
    } else {
        play_requested(
            drv,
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
            clock,
        );
        Mode::Entering(sp)
    }
}

/// Leaves Special `sp`, returning the mode to adopt: a new Special's entry, the land pick after an
/// airborne state, else the gait's pick. The arc's clip runs on in the outgoing slot (`0x826c95`).
/// `mv` is the unit as it landed, `moving` as it is, `past_landing` a re-pick that came after the
/// landing.
#[allow(clippy::too_many_arguments)]
pub(super) fn leave_special(
    drv: &mut AnimDriver,
    sp: Special,
    special: Option<Special>,
    moving: bool,
    relaxed: bool,
    mv: &select::MovementState,
    walk: f32,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    override_id: Option<u16>,
    override_raw: Option<u16>,
    past_landing: bool,
    clock: &AnimClock,
) -> Mode {
    if let Some(next) = special {
        enter_special(
            drv,
            next,
            relaxed,
            player,
            anims,
            catalog,
            rng,
            override_id,
            override_raw,
            clock,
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
                    clock,
                );
                Mode::Land { id }
            }
            None => Mode::Gait,
        }
    } else {
        // A pose's end is a re-pick (`0x73f1ad`, `0x73ed10`), its way up the stand state's own.
        Mode::Gait
    }
}
