//! The mode machine: what the base track (bone 0) plays this frame. It reads only [`Frame`], none
//! of the pass's frame-local flags, and writes the driver and the player.

use benilla_assets::ModelAnimations;
use benilla_formats::AnimDataCatalog;
use benilla_world::rig_anim::{AnimClock, AnimPlayer};
use bevy::prelude::*;

use crate::sound::EmoteSounds;
use benilla_session::net::{NetCommands, ObjectStore};

use super::super::select::{self, base_candidates, playback_rate, ready_anim, Mode, STAND};
use super::super::sheath::commit_sheath_state;
use super::super::{
    anim_kit_flag, move_event, move_flags, resolved, AnimDriver, AnimKitEffect, CastHold,
    MovementState, Repick, SheathGate, Wielded,
};
use super::play::{
    base_asked, base_id, base_play_id, enter_special, kit_on_base, kit_override_id,
    kit_override_raw, leave_special, loop_ran_out, model_loop_end, oneshot_finished,
    override_applies, override_loops, play, play_clip, play_requested, repick_loop, roll_loop,
    seek_base, stride_start, swing_over, torso_asked, HoldEnd, KitBase,
};
use super::{combat_anim, transplant_down, transplant_up, unset_key_bone};

/// The per-frame facts the mode machine reads, computed by [`super::drive_animations`] first.
#[derive(Clone, Copy)]
pub(super) struct Frame<'a> {
    pub(super) entity: Entity,
    pub(super) anims: &'a ModelAnimations,
    pub(super) catalog: Option<&'a AnimDataCatalog>,
    pub(super) mv: MovementState,
    pub(super) special: Option<select::Special>,
    pub(super) moving: bool,
    pub(super) relaxed: bool,
    pub(super) mounted: bool,
    /// The unit's mount animation (`unit+0xb7c`): `Mount` (91) from the constructor (`0x73f660`),
    /// or a mount aura's state kit `AnimID` (`0x724820`).
    pub(super) mount_anim: u16,
    /// The mount attach this frame (`0x73d5d0`), which arms past the base-animation lock.
    pub(super) mount_attach: bool,
    /// The first qualifying anim-kit effect, which replaces the base pick (`0x71e400`).
    pub(super) kit_override: Option<AnimKitEffect>,
    /// That effect at the last re-pick of a kit's play or a spell's clear (`0x73b34b`,
    /// `0x73c20b`).
    pub(super) kit_asked: Option<AnimKitEffect>,
    /// The anim of an effect gone with no re-pick, which plays on (`0x744cd0`, `0x744b62`).
    pub(super) kit_gone: Option<u16>,
    /// A living unit lies on in the anim of such an effect, which no event has cut.
    pub(super) lies_on: bool,
    /// A passenger's seat anim (`0x747b20`), pinned as the mounted rider's Mount is.
    pub(super) seat_pose: Option<u16>,
    /// That anim is a start or an exit's end, played once.
    pub(super) seat_once: Option<u16>,
    /// The seat's lower start played out this pass, which its loop follows (`0x748541`).
    pub(super) seat_start_ended: bool,
    /// The upper anim of a seat without a lower one (`0x7485b0`), and whether it is its start.
    pub(super) seat_upper: Option<(u16, bool)>,
    /// The anim asked for while the model loaded, offered ahead of the default pick (`0x72465c`).
    pub(super) load_pick: Option<u16>,
    pub(super) looting: bool,
    pub(super) engaged: bool,
    /// Whether the fall stage claims the pick (`0x7245a5`, `0x723350`).
    pub(super) falls: bool,
    /// The split test's inputs (`0x723e30`).
    pub(super) split: select::SplitState,
    /// Whether the cast hold is a precast's and not a channel's.
    pub(super) precast: bool,
    /// Another unit's raw loot flag; our own session re-picks by its stamps alone.
    pub(super) loot_flag: bool,
    /// Whether the base's one-shot of this pass was asked for behind the pass's stand change.
    pub(super) kit_stands: bool,
    /// Whether a player has its ranged sheath drawn (`0x6e2123`).
    pub(super) draws_ranged: bool,
    pub(super) mount_body: bool,
    /// Whether an arc that lands with an anim ended this pass (`0x73d320`).
    pub(super) touchdown: bool,
    /// Whether a landing told this pass neither plays nor re-picks (`0x73d345`).
    pub(super) lands_silent: bool,
    /// Whether the move event's own play of the arc's Special is due (`0x73ed7f`, `0x73edab`).
    pub(super) arc_start: bool,
    /// Whether the fall under way has a Fall 40 play of its own this pass: a knockback's
    /// (`0x73eda7`) or a far fall's latch (`0x73ad00`).
    pub(super) fall_plays: bool,
    /// Whether a rebuilt model took its old torso anim again this pass (`0x73e765`), which is no
    /// re-pick.
    pub(super) replayed: bool,
    /// Whether a move event came after this pass's landing.
    pub(super) past_landing: bool,
    /// The unit as this pass's landing found it (`0x73d358`-`0x73d39f`), else as it is.
    pub(super) landing: MovementState,
    /// A seat exit's end this pass (`0x74b9c0`): the fall or swim anim it plays, `None` for nothing.
    pub(super) seat_left: Option<Option<u16>>,
    /// Whether a landing plays nothing: an outranking vehicle's anim (`0x73d2e7`) or a seat's exit
    /// (`0x73d2f9`, `0x73d2fe`).
    pub(super) no_landing: bool,
    pub(super) auto_repeat: bool,
    /// An outranking vehicle's latched cast anim: only its own end moves bone 0.
    pub(super) latched: bool,
    /// Its precast, pinned full-body through any movement.
    pub(super) casting_over_movement: bool,
    pub(super) cast_hold: Option<&'a CastHold>,
    /// The precast start anim while its latch holds, offered in place of the hold.
    pub(super) cast_start: Option<u16>,
    pub(super) wielded: Option<&'a Wielded>,
    pub(super) store: Option<&'a ObjectStore>,
    /// `UNIT_FIELD_BYTES_1` byte 3 of the unit the model belongs to, the rider's for a mount.
    pub(super) anim_tier: u8,
    pub(super) emote_sounds: Option<&'a EmoteSounds>,
    /// Whether this unit is the current interact NPC.
    pub(super) interacting: bool,
    pub(super) walk: f32,
    pub(super) model_scale: f32,
    /// Whether this unit is the local player, whose posture path owns the stand-state stow.
    pub(super) is_self: bool,
    /// What the sheath setter `0x736d30` reads of the unit.
    pub(super) gate: SheathGate<'a>,
    /// The setter's `CMSG_SETSHEATHED` path for the local player.
    pub(super) net: &'a NetCommands,
    /// Whether this body's plays go to the anim trace; `subject` labels them (rider or mount).
    pub(super) traced: bool,
    pub(super) subject: &'a str,
    /// Whether a move event came this pass (`0x73ed10`, `0x73d28c`, the poll at `0x73e3d1`).
    pub(super) moved: bool,
    /// The unit stopped ahead of what this pass picks ([`move_event::stops_between`]).
    pub(super) stopped: bool,
}

/// The inputs of the base pick whose change is a re-pick event in 12340, each a caller of the
/// re-pick `0x73ac30`. A change re-picks; between changes nothing re-runs the chooser, so a pick
/// holds until the next event. The stand-state edge is handled apart (`0x73f060`). The attack
/// target, the sheath state, the auto-repeat bit, the melee weapons and the anim tier are no event:
/// the next one reads them (`0x71e0e3`, `0x714fa6`, `0x736d30`, `0x73af00`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct PickKey {
    /// The move events so far ([`super::super::move_event::MovesSeen`]).
    moves: u64,
    /// The flying spline, which only a path's set or end or a spline effect changes (`0x73d28c`,
    /// `0x740cc5`).
    flying: bool,
    /// The creep vis flag `0x2` (`0x73c856`).
    stealthed: bool,
    /// The Special the movement asks for, the move events' direct plays (`0x73ed7f`, `0x73edab`).
    special: Option<select::Special>,
    /// The ranged item, whose change re-picks a player with its ranged sheath drawn (`0x6e2142`).
    ranged: Option<(u8, u8)>,
    /// The state emote (`0x73f4d9`). The interact target's set and clear (`0x51fdaf`, `0x518db0`)
    /// force an event directly, whatever the emote state does.
    state_anim: Option<u16>,
    /// The hold: a channel's kit play (`0x73b34b`) and either one's end (`0x73ecdc`, `0x7fec7a`). A
    /// precast's start is a play of its own (`0x73b389`), no re-pick.
    cast: Option<(u16, u8, u64)>,
    cast_start: Option<u16>,
    casting_over_movement: bool,
    /// `UNIT_FLAG_LOOTING` (`0x73c391`), whatever else holds the kneel back.
    loot_flag: bool,
    /// The mount create and destroy (`0x73d8f3`, `0x73d9fd`).
    mounted: bool,
    /// Written silently (`0x724acf`), but only by an aura whose state kit re-picks as it plays and as
    /// it ends (`0x73b34b`, `0x73c20b`).
    mount_anim: u16,
    /// The first qualifying anim-kit effect at the last kit play that re-picked (`0x73b34b`), which one
    /// whose anim the torso has does not (`0x73b328`), or spell's clear (`0x73c20b`): the kit's
    /// (`0x744cd0`) and the list's (`0x744b62`) re-pick nothing (`0x6f87da`).
    kit: Option<(u32, u16, u32)>,
    /// The passenger's seat state: its set re-picks a live passenger (`0x748e58`).
    seat_pose: Option<u16>,
    seat_once: Option<u16>,
    seat_upper: Option<u16>,
    /// A mount's own: the rider's transition play, which re-picks at its end, takes the pair.
    mount_tier: Option<u8>,
    /// The base one-shot's end (`0x73b510` re-picks at `0x73ba72`).
    base_done: bool,
}

impl PickKey {
    /// The cast edge's stamp of the hold the last pick saw.
    pub(super) fn cast_seq(&self) -> Option<u64> {
        self.cast.map(|(_, _, seq)| seq)
    }

    /// The key of this frame's inputs; `base_done` reads whether the Gait one-shot has ended.
    fn of(f: &Frame<'_>, drv: &AnimDriver, player: &AnimPlayer, now_ms: i64) -> Self {
        let base_done = drv.mode == Mode::Gait
            && drv
                .gait
                .is_some_and(|g| oneshot_finished(player, f.anims, g, f.catalog, now_ms));
        Self {
            moves: drv.moves.count,
            flying: f.mv.flying,
            stealthed: f.mv.stealthed,
            special: f.special,
            ranged: f.wielded.and_then(|w| w.ranged),
            state_anim: state_anim(f),
            cast: f.cast_hold.map(|h| (h.anim_id, h.play.0, h.seq)),
            cast_start: f.cast_start,
            casting_over_movement: f.casting_over_movement,
            loot_flag: f.loot_flag,
            mounted: f.mounted,
            mount_anim: f.mount_anim,
            kit: f.kit_asked.map(|k| (k.spell_id, k.anim.anim_id, k.flags)),
            seat_pose: f.seat_pose,
            seat_once: f.seat_once,
            seat_upper: f.seat_upper.map(|(id, _)| id),
            mount_tier: f.mount_body.then_some(f.anim_tier),
            base_done,
        }
    }
}

/// The looping state-emote idle (`UNIT_NPC_EMOTESTATE`: `/dance`, NPC work loops, and `/stand`'s
/// state 26), the resolver ahead of the idle fallbacks.
fn state_anim(f: &Frame<'_>) -> Option<u16> {
    f.store.and_then(|s| {
        let state = s.0.unit_emote_state();
        f.emote_sounds.and_then(|e| {
            select::state_emote_anim(
                state,
                e.state_anim(state),
                e.emote_flags(state),
                f.interacting,
            )
        })
    })
}

/// Whether a stage ahead of the stand state (`0x72462b`) claims the pick: the cast hold
/// (`0x7245e2`), the Ready idle (`0x7245f7`), the shuffle (`0x72460b`) or the ranged idle
/// (`0x72461b`), none of which refuses a sitting, sleeping or kneeling unit.
fn outranks_stand_state(f: &Frame<'_>, drv: &AnimDriver, torso: Option<u16>) -> bool {
    let turning = f.mv.flags.intersects(move_flags::LEFT | move_flags::RIGHT)
        && move_event::may_turn(
            &f.mv,
            drv.arm.holds_turn(),
            torso.map(|id| select::behavior_of(id, f.catalog)),
        );
    // A hold with no anim claims nothing (`0x722597`).
    f.cast_hold
        .is_some_and(|h| h.anim_id != 0 || f.cast_start.is_some())
        || f.engaged
        || turning
        || select::ranged_idle_gate(f.auto_repeat, drv.sheath_cur)
}

/// What the chooser offers a seated passenger's torso.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TorsoPick {
    /// No stage claims the pick, and the default none over a seat's lower anim (`0x71e35a`).
    None,
    /// A stage claims it with no anim, which the torso's own end leaves as it is (`0x737cf4`).
    Held,
    /// The cast hold.
    Hold,
    /// An anim, as asked for, and whether it plays once.
    Play { raw: u16, once: bool },
}

/// The pick of a living passenger whose seat's lower anim has the base (`0x724500`), its stand state
/// `prev` at the last pick and `playing` its torso anim (`0x717260`): submerge (`0x71dff0`), the loot
/// kneel (`0x724280`), the cast hold (`0x724330`), the Ready idle (`0x71e0d0`), the shuffle
/// (`0x71e180`), the ranged idle (`0x714f90`), the stand state (`0x71e1f0`), the state emote
/// (`0x7171c0`), a Stand's too, the seat's `upper` anim (`0x7485b0`), then the anim asked for while
/// the model loaded (`0x72465c`). The fall (`0x7245a5`) and movement (`0x7245b9`) stages claim nothing:
/// a passenger never moves itself (`0x5fac90`, #1883). A stand state that just changed into 9 or
/// from it to 0 plays `direct`, past the chooser (`0x73f060`). State 7's death (`0x73f130`) is the
/// driver's dead branch, which takes the whole body (#2061).
pub(super) fn seated_pick(
    f: &Frame<'_>,
    drv: &AnimDriver,
    prev: u8,
    playing: Option<u16>,
    upper: Option<(u16, bool)>,
    direct: bool,
) -> TorsoPick {
    let play = |raw, once| TorsoPick::Play { raw, once };
    let stand = f.mv.stand_state;
    match (prev, stand) {
        (0..=8, 9) if direct => return play(select::SUBMERGE, true), // `0x73f112`
        // `0x73f17a`-`0x73f199`.
        (9, 0) if direct && f.anims.owns(select::BIRTH) => return play(select::BIRTH, true),
        (9, 0) if direct => return play(select::EMERGE, true),
        _ => {}
    }
    match select::submerge_pick(f.anims, &drv.arm, prev, stand, playing, false) {
        Some(Some(id)) => return play(id, select::is_submerge_oneshot(id)),
        Some(None) => return TorsoPick::Held,
        None => {}
    }
    // A re-pick over Loot offers no anim (`0x7242fd`), nor one over the Load (`0x714fc0`).
    let clamps = |id| match playing {
        Some(p) if p == id => TorsoPick::Held,
        _ => play(id, true),
    };
    if f.looting {
        return clamps(select::LOOT);
    }
    if f.cast_hold.is_some() {
        return TorsoPick::Hold;
    }
    if f.engaged {
        return play(
            ready_anim(
                f.wielded.and_then(|w| w.armed_main()),
                f.wielded.and_then(|w| w.armed_off()),
            ),
            false,
        );
    }
    let turns = f.mv.flags & (move_flags::LEFT | move_flags::RIGHT);
    let behavior = playing.map(|id| select::behavior_of(id, f.catalog));
    if !turns.is_empty() && move_event::may_turn(&f.mv, drv.arm.holds_turn(), behavior) {
        let left = turns.intersects(move_flags::LEFT);
        let id = if left {
            select::SHUFFLE_LEFT
        } else {
            select::SHUFFLE_RIGHT
        };
        return play(id, false);
    }
    if select::ranged_idle_gate(f.auto_repeat, drv.sheath_cur) {
        let load = select::ranged_load_anim(f.wielded.and_then(|w| w.ranged));
        return if select::is_ranged_load(load) {
            clamps(load)
        } else {
            play(load, false)
        };
    }
    let swimming = f.mv.flags.intersects(move_flags::SWIMMING);
    let death_start = match f.catalog.filter(|_| f.anim_tier != 0) {
        Some(cat) => f.anims.resolve_tier(select::DEATH_START, f.anim_tier, cat),
        None => select::DEATH_START,
    };
    let has_death_start = f.anims.owns(death_start);
    match select::stand_pick(prev, stand, playing, swimming, has_death_start) {
        Some(Some(id)) => return play(id, select::is_stand_change(id)),
        Some(None) => return TorsoPick::Held,
        None => {}
    }
    match (state_anim(f), upper, f.load_pick) {
        (Some(id), ..) => play(id, false),
        (None, Some((id, once)), _) => play(id, once),
        (None, None, Some(id)) => play(id, true),
        (None, None, None) => TorsoPick::None,
    }
}

/// Where a base play over a seat's lower anim leaves the torso.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TorsoPlay {
    /// As it is.
    Keep,
    /// The base's anim of before the play goes on there (`0x738eb5`-`0x738edb`).
    Base,
    /// The anim asked for.
    Request,
    /// The anim-kit effect's anim in its place (`0x71e400`).
    Kit,
}

/// What a base play over a seat's lower anim reads.
#[derive(Clone, Copy)]
pub(super) struct SeatedPlay<'a> {
    pub(super) catalog: Option<&'a AnimDataCatalog>,
    /// The key bone's anim, and the base's.
    pub(super) torso: Option<u16>,
    pub(super) base: Option<u16>,
    /// Bit `0x400` of `[unit+0xa38]` with no channel (`0x738a1f`-`0x738a35`).
    pub(super) precast: bool,
    /// The sheath state is 2 (`0x738bfc`).
    pub(super) ranged: bool,
    /// Bit `0x20000` (`0x738aa8`, `0x738d0e`).
    pub(super) whole_body: bool,
    /// Swimming or flying (`0x738ba5`).
    pub(super) swims: bool,
    /// The play is the base's own end, its bit `0x20` clear (`0x7389e8`, `0x738a51`).
    pub(super) own_end: bool,
    /// An anim-kit effect replaces the base's anim, and the torso's when it has one (`0x738db0`).
    pub(super) kit: bool,
}

impl SeatedPlay<'_> {
    /// The torso of a base play that asks for `id`, 0 for no anim (`0x73ac92`): the routing
    /// (`0x738b7f`-`0x738ca7`, `0x738ff0`-`0x73909d`), then the seat's (`0x738e88`-`0x738ee9`).
    pub(super) fn torso(&self, id: u16) -> TorsoPlay {
        let of = |id: u16| select::behavior_of(id, self.catalog);
        let request = of(id);
        let current = self.torso.or(self.base).map(of);
        let is = |test: fn(u16) -> bool| current.is_some_and(test);
        let fights = is(select::is_combat_anim) || is(select::is_ready_anim);
        let casts = is(select::is_cast_anim) || is(select::is_precast_anim);
        let ready = select::is_ready_anim(request) || id == 0;
        let work = 69; // `0x738bd8`
        let emotes = select::is_emote_anim(request) && id != work;
        let on_base = self.base.map(of);
        // What the routing puts on the torso, `None` where it plays nothing there.
        let routed = if self.whole_body || select::is_forced_full_body(request) {
            None // `0x738d2c`
        } else if id == select::EMOTE_EAT || id == select::EMOTE_WORK && self.swims {
            Some(TorsoPlay::Request) // `0x738b84`, `0x738bb0`
        } else if self.own_end {
            let lifts = |b| select::is_combat_anim(b) || select::is_cast_anim(b);
            if select::is_locomotion(id) && on_base.is_some_and(lifts) {
                Some(TorsoPlay::Base) // `0x738c77`
            } else if self.torso.is_some()
                && (fights && ready || casts && (ready || select::is_precast_anim(request)))
            {
                // The torso's anim goes to the base's slot, which the seat's takes, and -1 to the
                // torso's (`0x73908f`), which plays nothing (`0x738048`).
                return if self.kit {
                    TorsoPlay::Kit
                } else {
                    TorsoPlay::Keep
                };
            } else {
                None // `0x738c92`
            }
        } else if !emotes
            && (self.precast || fights || casts || self.ranged)
            && (ready || select::is_locomotion(id))
        {
            // `0x738c71`.
            Some(if self.torso.is_some() {
                TorsoPlay::Keep
            } else {
                TorsoPlay::Base
            })
        } else {
            Some(TorsoPlay::Request) // `0x738b84`, `0x738c23`
        };
        if self.kit && self.torso.is_some() {
            return TorsoPlay::Kit; // `0x71e52e`
        }
        // A Stand in the torso's slot gives way to the base's slot (`0x738e97`-`0x738eae`).
        let plays = |b: Option<u16>| b.is_some_and(|b| b != STAND);
        let slot = match routed {
            None => None,
            Some(TorsoPlay::Request) => plays(Some(request)).then_some(TorsoPlay::Request),
            Some(TorsoPlay::Base) => plays(on_base).then_some(TorsoPlay::Base),
            Some(_) => plays(current).then_some(TorsoPlay::Keep),
        };
        // The base's slot holds the kit's anim, the one it had where the request went to the torso,
        // else the request; a Stand goes nowhere (`0x738ec1`-`0x738ec3`).
        slot.unwrap_or(match routed {
            _ if self.kit => TorsoPlay::Kit,
            Some(TorsoPlay::Request) if plays(on_base) => TorsoPlay::Base,
            Some(TorsoPlay::Request) => TorsoPlay::Keep,
            _ if plays(Some(request)) => TorsoPlay::Request,
            _ => TorsoPlay::Keep,
        })
    }
}

/// Run one frame of the mode machine over `drv`.
pub(super) fn run(
    f: Frame<'_>,
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    rng: &mut benilla_assets::AnimRng,
    clock: &AnimClock,
) {
    let Frame {
        entity,
        anims,
        catalog,
        mv,
        special,
        moving,
        relaxed,
        mounted,
        mount_anim,
        mount_attach,
        kit_override,
        kit_asked: _,
        kit_gone,
        lies_on,
        seat_pose,
        seat_once,
        seat_start_ended,
        seat_upper,
        load_pick,
        looting,
        engaged,
        falls,
        split,
        loot_flag: _,
        precast: _,
        kit_stands,
        draws_ranged,
        mount_body: _,
        touchdown,
        lands_silent,
        arc_start,
        fall_plays,
        replayed,
        past_landing,
        landing,
        seat_left,
        no_landing,
        auto_repeat,
        latched,
        casting_over_movement,
        cast_hold,
        cast_start,
        wielded,
        store,
        anim_tier,
        emote_sounds: _,
        interacting: _,
        walk,
        model_scale,
        is_self,
        gate,
        net,
        traced,
        subject,
        moved,
        stopped,
    } = f;
    // A closed base takes no play, a death or a birth neither (`0x738677`, `0x738695`); a changed
    // stand state still stows (`0x73f0ba`) and is stored (`0x73f1be`).
    if drv.arm.closed() && !mount_attach {
        if drv.anim_stand_seen {
            stow_for_stand(drv, mv.stand_state, mounted, is_self, gate, net);
        }
        drv.anim_stand_state = mv.stand_state;
        return;
    }
    // The first qualifying anim-kit effect's anim, resolved for the unit's tier unless raw
    // (`0x71e4e1`), as any base play takes it (`0x7385c0` through `0x71e400`).
    let override_id = kit_override_id(kit_override, mounted, anim_tier, anims, catalog);
    let override_raw = kit_override_raw(kit_override, mounted);
    let base = |id: u16| base_play_id(id, override_id, catalog);
    // A held one-shot's end (`0x73b510`): Submerge clears `0x400000` and plays Submerged (202)
    // (`0x73b934`); JumpEnd clears `0x4` and Birth `0x8`, and each re-picks (`0x73b956`, `0x73b971`).
    match drv.arm.hold_ended(player, anims, catalog, clock.now_ms) {
        Some(HoldEnd::Submerge) => play_direct_base(
            drv,
            player,
            anims,
            catalog,
            rng,
            select::SUBMERGED,
            override_id,
            override_raw,
            anim_tier,
            clock,
        ),
        Some(HoldEnd::Birth | HoldEnd::JumpEnd)
            if matches!(
                drv.mode,
                Mode::Gait | Mode::Land { .. } | Mode::Swing { under: None, .. }
            ) =>
        {
            drv.mode = Mode::Gait;
            drv.gait = None;
        }
        _ => {}
    }
    // The re-pick events this frame: a changed input re-picks (`0x73ac30`), else the pick holds.
    let key = PickKey::of(&f, drv, player, clock.now_ms);
    // An end is the event, not the play after it.
    let precast_on = f.precast && f.cast_hold.is_some();
    let prev_key = drv.pick_key.or(lies_on.then_some(key)).map(|p| PickKey {
        cast: if precast_on { key.cast } else { p.cast },
        cast_start: if precast_on {
            key.cast_start
        } else {
            p.cast_start
        },
        casting_over_movement: p.casting_over_movement || precast_on && key.casting_over_movement,
        base_done: p.base_done && key.base_done,
        ranged: if draws_ranged { p.ranged } else { key.ranged },
        ..p
    });
    // A seat's own change to state 0 re-picks nothing (`0x748e2e`); any other event of the pass runs
    // behind it, as the movement idle follows the passengers' walk that ended the seat (`0x74b07a`).
    let past_seat = !replayed
        && prev_key.is_none_or(|p| {
            key != PickKey {
                seat_pose: key.seat_pose,
                seat_once: key.seat_once,
                seat_upper: key.seat_upper,
                base_done: p.base_done && key.base_done,
                ..p
            }
        });
    let event = if seat_left.is_some() {
        past_seat
    } else {
        prev_key != Some(key) && !replayed
    };
    // Whether anything but the base's own end came, a seat start's with its change to the loop
    // (`0x73b554`-`0x73b574`).
    let asked = !replayed
        && prev_key.is_none_or(|p| {
            let seat = if seat_start_ended { key } else { p };
            key != PickKey {
                base_done: key.base_done,
                seat_pose: seat.seat_pose,
                seat_once: seat.seat_once,
                ..p
            }
        });
    drv.base_ended |= key.base_done;
    drv.pick_key = Some(key);
    let first_stand = !drv.anim_stand_seen;
    if event || drv.mode == Mode::Gait && drv.gait.is_none() {
        drv.repicked = Some(Repick {
            prev: if first_stand {
                mv.stand_state
            } else {
                drv.anim_stand_state
            },
            event: asked,
        });
    }
    // `0x73f060` answers a changed stand state at once, before the mode machine. Entering 9 plays
    // Submerge (201) (`0x73f112`); leaving 9 for 0 plays Birth (127)
    // when the model has it, else Emerge (224) (`0x73f17a`-`0x73f199`); any other change runs the
    // chooser (`0x73f1a0`); then the new state is stored (`0x73f1be`). A vehicle with a
    // high-priority anim declines the play (`0x73f0f6`, `0x73f140`), here the cast latch.
    //
    // The animation-state `0x40` bit is seeded (`0x73f882`) and set again at `0x73bee2`-`0x73bef1`
    // and `0x73f1a0`; its only clear, `0x73c06a` inside `0x73bff0`'s synchronous call to `0x73b510`
    // (the mount anim end handler), has no counterpart since the mount transition arms directly,
    // so `0x73ac9b`'s gate on the previous-state store always passes.
    drv.anim_stand_seen = true;
    let prev_stand = drv.anim_stand_state;
    let stands = !first_stand && mv.stand_state != prev_stand;
    // Whether the change's own pick runs below (`0x73f1ad`).
    let mut stand_picks = false;
    if stands {
        let old = drv.anim_stand_state;
        drv.repicked = Some(Repick {
            prev: old,
            event: true,
        });
        let new = mv.stand_state;
        stow_for_stand(drv, new, mounted, is_self, gate, net);
        // The state is stored after the pick (`0x73f1be`), so the chooser on the `_` branch reads
        // the old state as its previous stand state (`0x71dff0`'s `[unit+0x9f8]`).
        // A one-shot asked for behind the change has the base, the change's own play cut (`0x73b389`).
        let plays =
            !latched && !mounted && seat_pose.is_none() && seat_once.is_none() && !kit_stands;
        match new {
            9 => {
                if plays {
                    play_direct_base(
                        drv,
                        player,
                        anims,
                        catalog,
                        rng,
                        select::SUBMERGE,
                        override_id,
                        override_raw,
                        anim_tier,
                        clock,
                    );
                    drv.anim_stand_state = new;
                    return;
                }
                drv.anim_stand_state = new;
            }
            0 if old == 9 => {
                if plays {
                    let id = if anims.owns(select::BIRTH) {
                        select::BIRTH
                    } else {
                        select::EMERGE
                    };
                    play_direct_base(
                        drv,
                        player,
                        anims,
                        catalog,
                        rng,
                        id,
                        override_id,
                        override_raw,
                        anim_tier,
                        clock,
                    );
                    drv.anim_stand_state = new;
                    return;
                }
                drv.anim_stand_state = new;
            }
            _ => {
                // `0x73f1a0` sets `0x40` and re-picks.
                drv.arm.set_stand_edge();
                if plays {
                    if drv.mode != Mode::Gait {
                        drv.mode = Mode::Gait;
                        drv.gait = None;
                    }
                    drv.deferred = None;
                    stand_picks = true;
                }
            }
        }
    }
    // The base re-pick of a latched vehicle picks nothing (`0x724500`), so a playing anim, or the
    // gait under a cast that had no bone to take, stays until the latch goes.
    if latched
        && !matches!(drv.mode, Mode::Swing { id, .. } if swing_over(drv, player, anims, id, catalog, clock.now_ms))
    {
        drv.anim_stand_state = mv.stand_state;
        return;
    }
    // A seat exit's end off the ground plays Fall 40 (`0x74b9f4`) or the swim idle 41 (`0x74ba15`)
    // itself, over any base, and re-picks nothing (`0x748e2e`); an event behind it picks over it, in
    // a fall none (`0x724250`) but a jump's own play (`0x73ed7f`).
    if let Some(id) = seat_left.flatten().filter(|_| !mounted) {
        if !drv.arm.refuses(id, catalog) {
            play_requested(
                drv,
                player,
                anims,
                id,
                true,
                relaxed,
                1.0,
                catalog,
                rng,
                override_id,
                override_raw,
                clock,
            );
            drv.deferred = None;
            (drv.mode, drv.gait) = if id == select::FALL {
                drv.fall_picked = falls && !arc_start;
                (Mode::Looping(select::Special::Fall), None)
            } else {
                (Mode::Gait, Some(id))
            };
            if event && !falls {
                (drv.mode, drv.gait) = (Mode::Gait, None);
            }
        }
        if !event {
            drv.anim_stand_state = mv.stand_state;
            return;
        }
    }
    // The combat stage hands a parked combat clip back (`0x71e124`), which parks again over the live
    // one (`0x7387d1`): a re-pick of a standing fighter leaves the base.
    let parked = engaged && !moving && !falls && !looting && cast_hold.is_none();
    // A re-pick in the air over no airborne anim, a state kit's, picks Fall 40 (`0x724266`).
    if event
        && falls
        && !touchdown
        && !mounted
        && seat_pose.is_none()
        && matches!(drv.mode, Mode::Entering(sp) | Mode::Looping(sp) if sp.is_arc())
        && !drv.arm.refuses(select::FALL, catalog)
        && base_id(drv, player, anims)
            .is_some_and(|id| !select::is_airborne(select::behavior_of(id, catalog)))
    {
        drv.mode = Mode::Gait;
        drv.gait = None;
    }
    // Whether the base's one-shot `id` is over: an anim left by a cleared effect plays to its own end or
    // the next re-pick (`0x73ba72`), as does a pose's way down under an effect added with none (`0x73b328`);
    // an arc's (`0x724250`) and JumpEnd (`0x71e36a`) play to their end.
    let down = matches!(drv.mode, Mode::Entering(select::Special::Pose(_)));
    let now_ms = clock.now_ms;
    let over = |drv: &AnimDriver, player: &AnimPlayer, id: u16| match kit_gone
        .filter(|&k| base_id(drv, player, anims) == Some(k))
    {
        Some(k) => event || oneshot_finished(player, anims, k, catalog, now_ms),
        None if base(id) != id && base_id(drv, player, anims) == Some(id) => {
            event && down || oneshot_finished(player, anims, id, catalog, now_ms)
        }
        None => oneshot_finished(player, anims, base(id), catalog, now_ms),
    };
    // A re-pick of a posed unit asks the stages ahead of the stand state too; one that claims it
    // leaves the pose for the ordinary pick. A state kit's anim replaces either (`0x738db0`).
    if event
        && kit_override.is_none()
        && matches!(drv.mode, Mode::Entering(sp @ select::Special::Pose(_)) | Mode::Looping(sp @ select::Special::Pose(_)) if special == Some(sp))
        && outranks_stand_state(&f, drv, drv.torso_anim(player, anims))
    {
        drv.mode = Mode::Gait;
        drv.gait = None;
    }
    match drv.mode {
        Mode::Entering(select::Special::Jump) | Mode::Looping(select::Special::Jump)
            if no_landing && special.is_none() =>
        {
            // A landing that plays nothing (`0x73d2e7`, `0x73d2f9`, `0x73d2fe`) leaves the jump's
            // anim to its end or the next re-pick.
            let id = drv.playing().0.filter(|_| !event);
            drv.mode = Mode::Gait;
            drv.gait = id;
        }
        Mode::Entering(sp) => {
            // A swim re-latch lets JumpStart play out and the swim gait resume at its end, as the
            // reference plays it; the byte reading, a cut where the fall ends, does
            // not reproduce that. A ground landing, a water exit or a new Special still cuts.
            let swim_relatch_hold = sp == select::Special::Jump
                && special.is_none()
                && mv.flags.intersects(move_flags::SWIMMING)
                && !over(drv, player, sp.enter());
            if swim_relatch_hold {
                // Hold: the kick keeps playing; the gait recompute waits at its end.
            } else if special != Some(sp) {
                drv.mode = leave_special(
                    drv,
                    sp,
                    special,
                    moving,
                    relaxed,
                    &landing,
                    walk,
                    player,
                    anims,
                    catalog,
                    rng,
                    override_id,
                    override_raw,
                    past_landing,
                    clock,
                );
            } else if over(drv, player, sp.enter())
                // A re-pick on the way down to a sleep or a kneel finds the stand state stored
                // and picks the loop (`0x71e24d`, `0x71e28f`); a sit's 96 stays (`0x71e23a`).
                || event && matches!(sp, select::Special::Pose(3 | 8))
            {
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
                drv.mode = Mode::Looping(sp);
            }
        }
        Mode::Looping(select::Special::Fall)
            if drv.fall_picked && special != Some(select::Special::Fall) && falls =>
        {
            // The stage's own Fall 40 plays on; the base is airborne, so it picks none (`0x724250`).
        }
        Mode::Looping(select::Special::Fall)
            if drv.fall_loud
                && special.is_none()
                && !event
                && mv.flags.intersects(move_flags::FALLING) =>
        {
            // A seat exit's Fall 40 over a fall from rest, which is none to the chooser yet, plays
            // on to its next re-pick (`0x74b9f4`).
        }
        Mode::Looping(select::Special::Fall) if special.is_none() && !touchdown => {
            // The fall ended with no landing anim: its end re-picks (`0x73d34d`, `0x73ede4`), but a silent
            // landing leaves the anim to the next event (`0x73d345`).
            let stays = lands_silent && !event;
            drv.mode = Mode::Gait;
            drv.gait = base_id(drv, player, anims).filter(|_| stays);
        }
        Mode::Looping(sp) => {
            if special != Some(sp) {
                drv.mode = leave_special(
                    drv,
                    sp,
                    special,
                    moving,
                    relaxed,
                    &landing,
                    walk,
                    player,
                    anims,
                    catalog,
                    rng,
                    override_id,
                    override_raw,
                    past_landing,
                    clock,
                );
            } else if event && matches!(sp, select::Special::Pose(_)) {
                // The pose's loop again (`0x71e23f`, `0x71e24d`, `0x71e28f`), or the kit's anim (`0x738db0`).
                repick_loop(
                    drv,
                    player,
                    anims,
                    sp.loop_id(),
                    relaxed,
                    catalog,
                    rng,
                    override_id,
                    override_raw,
                    clock,
                );
            }
        }
        Mode::Land { id } => {
            // The jump landing (39/187), a freely overwritten pick. A status that writes a far fall
            // back over it plays nothing: a heartbeat sends no event (`0x73ef11`).
            let relapsed = special == Some(select::Special::Fall) && !moved && !fall_plays;
            // The same landing again plays on (`0x738000`).
            let again =
                touchdown && !past_landing && select::jump_land_pick(&landing, walk) == Some(id);
            if let Some(sp) = special.filter(|_| !relapsed) {
                drv.mode = enter_special(
                    drv,
                    sp,
                    relaxed,
                    player,
                    anims,
                    catalog,
                    rng,
                    override_id,
                    override_raw,
                    clock,
                );
            } else if event && !relapsed && !again {
                // A re-pick (`0x73ac30`). Over JumpLandRun, which holds no bit, any pick lands;
                // over JumpEnd its `0x4` refuses the shuffle and the default one.
                drv.mode = Mode::Gait;
                drv.gait = None;
            } else if over(drv, player, id) {
                drv.mode = Mode::Gait;
                drv.gait = None;
            }
        }
        Mode::Swing { id, under } => {
            let silent = no_landing && special.is_none();
            let under = under.filter(|sp| !(silent && sp.is_arc()));
            drv.mode = Mode::Swing { id, under };
            // A landing plays over any base (`0x73d387`, `0x73d3c1`), a new arc's own play over it.
            let lands = touchdown && special.is_none() && !mounted && seat_pose.is_none();
            let under = under.or(lands.then_some(select::Special::Fall));
            if special != under {
                // The replaced state changed: the next event play (a Special entry, the latch's
                // Fall) takes bone 0 plainly, but a live cast or combat clip facing a locomotion
                // request (37, 39/187) first transplants to the key-bone.
                let incoming_locomotion = match (under, special) {
                    (_, Some(next)) => select::is_locomotion(next.enter()),
                    (Some(select::Special::Jump | select::Special::Fall), None) => {
                        // With no landing anim the gait plays at once (`0x73d34d`).
                        select::jump_land_pick(&landing, walk).map_or_else(
                            || select::gait_is_locomotion(&mv, walk),
                            select::is_locomotion,
                        )
                    }
                    _ => false,
                };
                if incoming_locomotion {
                    let request = match special {
                        Some(next) => next.enter(),
                        None => select::jump_land_pick(&landing, walk).unwrap_or(select::RUN),
                    };
                    transplant_up(
                        drv, player, anims, catalog, entity, id, request, &split, clock,
                    );
                }
                drv.mode = if let Some(sp) = under {
                    leave_special(
                        drv,
                        sp,
                        special,
                        moving,
                        relaxed,
                        &landing,
                        walk,
                        player,
                        anims,
                        catalog,
                        rng,
                        override_id,
                        override_raw,
                        past_landing,
                        clock,
                    )
                } else if let Some(sp) = special {
                    enter_special(
                        drv,
                        sp,
                        relaxed,
                        player,
                        anims,
                        catalog,
                        rng,
                        override_id,
                        override_raw,
                        clock,
                    )
                } else {
                    Mode::Gait // unreachable: special != under with under None ⇒ special Some
                };
            } else if let Some(sp @ select::Special::Pose(_)) = under {
                // A pose under the one-shot: its end re-picks (`0x73ba72`), which finds the loop,
                // never the enter, unless a stage ahead of the stand state claims it.
                let over = swing_over(drv, player, anims, id, catalog, clock.now_ms);
                if over
                    && kit_override.is_none()
                    && outranks_stand_state(&f, drv, drv.torso_anim(player, anims))
                {
                    drv.mode = Mode::Gait;
                    drv.gait = None;
                } else if over {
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
                    drv.mode = Mode::Looping(sp);
                }
            } else if {
                let over = swing_over(drv, player, anims, id, catalog, clock.now_ms);
                drv.base_ended |= over;
                over
            } || moved && !(parked && drv.deferred.is_some())
            {
                // A finished one-shot recomputes the base, fire clips too: bow ids reach the
                // dispatcher through its deferred site, and 46/49/107 land on slot 22, a base
                // recompute with no id, so a shooter re-pulls. A move event re-picks the base over
                // any one-shot (`0x73ac30`). Mid-air both pick Fall 40 (`0x724266`).
                if moved {
                    // The re-arm is a normal play, so the deferred-combat cache clears with it.
                    drv.deferred = None;
                    // Only a locomotion re-arm moves a live cast or combat clip to the key-bone;
                    // Stand and Fall overwrite it, and a finished clip reads as id −1, so it never
                    // moves. The loot, the hold and the Ready idle are picked ahead of the shuffle
                    // and split nothing (`0x724046`, `0x73901d`).
                    let mut picked = mv;
                    if engaged || looting || cast_hold.is_some() {
                        picked.flags &= !(move_flags::LEFT | move_flags::RIGHT);
                    }
                    if !falls && select::gait_is_locomotion(&picked, walk) && !casting_over_movement
                    {
                        transplant_up(
                            drv,
                            player,
                            anims,
                            catalog,
                            entity,
                            id,
                            select::RUN,
                            &split,
                            clock,
                        );
                    }
                }
                drv.mode = Mode::Gait;
                drv.gait = None; // recompute a fresh gait next frame
            }
        }
        Mode::Gait => {
            // `0x738f0a`-`0x738f88`: a mounted unit's play with the mount animation on both the base
            // and the torso unsets the key bone; the torso play that armed it is that play here.
            if mounted
                && !drv.arm.refuses(mount_anim, catalog)
                && drv
                    .gait
                    .is_some_and(|g| resolved(anims, g, catalog).id == mount_anim)
                && drv
                    .overlay
                    .is_some_and(|ov| resolved(anims, ov.id, catalog).id == mount_anim)
            {
                unset_key_bone(drv, player, clock);
            }
            // 12340 re-picks only on its events (`0x73ac30`'s callers); between them the pick
            // holds, a one-shot included, until its end re-picks (`0x73ba72`).
            if drv.gait.is_some() && !event && !stand_picks && !touchdown {
                drv.anim_stand_state = mv.stand_state;
                return;
            }
            // A landing plays its anim over any base (`0x73d387`, `0x73d3c1`).
            if touchdown && special.is_none() && !mounted && seat_pose.is_none() {
                drv.mode = leave_special(
                    drv,
                    select::Special::Fall,
                    None,
                    moving,
                    relaxed,
                    &landing,
                    walk,
                    player,
                    anims,
                    catalog,
                    rng,
                    override_id,
                    override_raw,
                    past_landing,
                    clock,
                );
                drv.gait = None;
                drv.anim_stand_state = mv.stand_state;
                return;
            }
            // The tier transition's own anim is on the base, and its end is all that came: it plays
            // the default pick alone (`0x73ba51`).
            let settling = drv
                .gait
                .is_some_and(|g| select::behavior_of(g, catalog) == select::SETTLE);
            let settled = settling
                && prev_key.is_some_and(|p| {
                    !p.base_done
                        && key.base_done
                        && key
                            == PickKey {
                                base_done: true,
                                ..p
                            }
                });
            let torso = drv.torso_anim(player, anims);
            // The move events play JumpStart (37) and Fall (40) directly through `0x7385c0`
            // (`0x73ed7f`, `0x73edab`, `0x73eedd`), not the chooser: they cut a held Birth or
            // Submerge and clear its bit (`0x73be5d`, `0x73be6d`), ahead of the `0x71dffc` claim.
            if let Some(sp) = special.filter(|sp| {
                arc_start && matches!(sp, select::Special::Jump | select::Special::Fall)
            }) {
                drv.mode = enter_special(
                    drv,
                    sp,
                    relaxed,
                    player,
                    anims,
                    catalog,
                    rng,
                    override_id,
                    override_raw,
                    clock,
                );
                drv.gait = None;
                drv.anim_stand_state = mv.stand_state;
                return;
            }
            // `0x71dff0`: the submerge stage runs after death, the special idle and the vehicle
            // and ahead of the rest of the chain; while a held Birth or Submerge plays it claims
            // the pick with no id (`0x71dffc`).
            let submerge = select::submerge_pick(
                anims,
                &drv.arm,
                drv.anim_stand_state,
                mv.stand_state,
                torso,
                mounted,
            );
            // The chooser read the old state; store the new one after the pick (`0x73f1be`), before
            // any early return holds the pick.
            drv.anim_stand_state = mv.stand_state;
            let claimed = submerge.is_some();
            // A claim with no id picks nothing (`0x1fa`), so nothing plays (`0x73ac62`): the base
            // keeps the held one-shot or the torso's anim as its pick until the next event.
            if let Some(None) = submerge {
                if drv.gait.is_none() {
                    drv.gait = drv.arm.held().or(torso);
                }
                return;
            }
            let submerge_anim = submerge.flatten();
            // The fall stage (`0x7245a5`), ahead of every gait and pin: an airborne anim on the base
            // stays (`0x724250`), over any other it picks Fall 40 (`0x724266`).
            if falls && !claimed && !mounted && seat_pose.is_none() {
                if let Some(id) = base_id(drv, player, anims)
                    .filter(|&id| select::is_airborne(select::behavior_of(id, catalog)))
                {
                    drv.gait = Some(id);
                } else if !drv.arm.refuses(select::FALL, catalog) {
                    drv.mode = enter_special(
                        drv,
                        select::Special::Fall,
                        relaxed,
                        player,
                        anims,
                        catalog,
                        rng,
                        override_id,
                        override_raw,
                        clock,
                    );
                    drv.fall_picked = true;
                    drv.gait = None;
                    drv.deferred = None;
                }
                return;
            }
            // A moving unit's pick is its gait, a base play, which drops a parked clip (`0x738817`).
            if moving {
                drv.deferred = None;
            }
            // A parked swing (`0x71e124`): an event parks it again (`0x7387d1`), the base's end plays it (`0x738c92`).
            let swinging = combat_anim(drv, player, anims, catalog, clock.now_ms);
            let parked_swing = drv
                .deferred
                .filter(|_| parked && !claimed && !mounted && seat_pose.is_none());
            if let Some((swing, (_, bone))) = parked_swing.zip(swinging) {
                if drv.gait.is_some() && asked {
                    player.set_bone_speed(bone, 2.0, clock.now_ms);
                } else if !drv.arm.refuses(swing, catalog) {
                    drv.deferred = None;
                    play(
                        &mut drv.arm,
                        player,
                        anims,
                        swing,
                        base(swing),
                        false,
                        relaxed,
                        1.0,
                        catalog,
                        rng,
                        &mut drv.loop_end,
                        clock,
                    );
                    drv.mode = Mode::Swing {
                        id: base(swing),
                        under: None,
                    };
                    drv.gait = None;
                }
                return;
            }
            // Another unit whose looting ends on LootHold gets up (`0x7242b1`-`0x7242de`): a kneel still
            // on its way down, a torso anim over it (`0x717260`), movement (`0x717050`), a mount
            // (`0x724286`) or a suppressed kneel (`0x7222a0`) gets none. Our own unit never does, as
            // its kneel test needs the loot target (`0x7222d2`).
            let gets_up = !is_self
                && !looting
                && !mounted
                && !mv.flags.intersects(move_flags::ANY_MOVE)
                && torso == Some(select::LOOT_HOLD)
                && store.is_some_and(|s| s.0.unit_flags() & select::UNIT_FLAG_LOOT_SUPPRESS == 0);
            let outranked = outranks_stand_state(&f, drv, torso);
            // The get-up is a loot pick, ahead of the stand state too (`0x7245cd`, `0x72462b`).
            let special = special
                .filter(|sp| !((outranked || gets_up) && matches!(sp, select::Special::Pose(_))));
            // A pose the last pick already stood in is picked at its loop (`0x71e22a`).
            let held_pose = special.filter(|sp| {
                !claimed
                    && !settled
                    && !(stands && prev_stand == 0)
                    && !first_stand
                    && matches!(sp, select::Special::Pose(_))
            });
            if let Some(sp) = held_pose {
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
                drv.mode = Mode::Looping(sp);
                drv.gait = None;
            } else if let Some(sp) = special.filter(|_| !claimed && !settled) {
                drv.mode = enter_special(
                    drv,
                    sp,
                    relaxed,
                    player,
                    anims,
                    catalog,
                    rng,
                    override_id,
                    override_raw,
                    clock,
                );
                drv.gait = None;
            } else {
                // The ordinary pick, which a step-off's re-picks take too, its fall being none until
                // it is far (`0x723350`): an unchanged target keeps its clip and a changed one
                // cross-fades.
                //
                // Ready pick (visFlag 0): a disarmed unit stands in ReadyUnarmed(25).
                let ready = (engaged && !moving).then(|| {
                    ready_anim(
                        wielded.and_then(|w| w.armed_main()),
                        wielded.and_then(|w| w.armed_off()),
                    )
                });
                // A load on the base that has played out, whoever asked for it: its end arms the
                // Hold.
                let loaded = |load: u16| {
                    drv.gait == Some(load)
                        && oneshot_finished(player, anims, load, catalog, clock.now_ms)
                };
                // The ranged idle, entered on the drawn ranged sheath and the local auto-repeat bit
                // `0x200` (`select::ranged_idle_gate`): the Load plays once and its completion arms
                // the Hold, 105/106/112 → 109/110/111.
                let ranged_load =
                    (!moving && select::ranged_idle_gate(auto_repeat, drv.sheath_cur)).then(|| {
                        let load = select::ranged_load_anim(wielded.and_then(|w| w.ranged));
                        let hold = select::ranged_hold_anim(load);
                        // The Load's completion arms the Hold unconditionally (slots 11/12/15); a
                        // candidate, not a latch, it re-selects itself until the volley ends.
                        let holding = drv.gait == Some(hold) || loaded(load);
                        if holding {
                            hold
                        } else {
                            load
                        }
                    });
                // The looping state-emote idle (`UNIT_NPC_EMOTESTATE`: `/dance`, NPC work loops,
                // and `/stand`'s state 26) is the resolver: it claims the base ahead of the idle
                // fallbacks (swim, prowl, Stand) and behind everything else in the chain.
                let state_anim = state_anim(&f);
                // The shuffle is refused by what the poll is refused by (`0x71e186`).
                let mut turning = mv;
                if !move_event::may_turn(
                    &mv,
                    drv.arm.holds_turn(),
                    torso.map(|id| select::behavior_of(id, catalog)),
                ) {
                    turning.flags &= !(move_flags::LEFT | move_flags::RIGHT);
                }
                // A seat's upper anim over no lower one is a base pick behind the state emote
                // (`0x724653`): only a lower one moves it onto the torso (`0x738e7d`-`0x738e86`).
                // The way up from the last state (`0x71e2d3`-`0x71e2ff`) is ahead of both (`0x72462b`).
                let stand_up = (stand_picks && mv.stand_state == 0)
                    .then(|| select::stand_pick(prev_stand, 0, torso, false, false))
                    .flatten()
                    .flatten();
                let idle = stand_up.or(state_anim).or(seat_upper.map(|(id, _)| id));
                let base = base_candidates(&turning, walk, ready, ranged_load, idle);
                let cands = base.as_slice();
                // The stationary cast/channel pin (`[unit+0xb4]`), full-body over the Ready and
                // state-emote idles; a held cast splits onto the torso on `0x2e0000f`
                // (`0x723fe0`), never the turn bits, so a turning caster keeps the pin.
                let hold_cands;
                let cands: &[u16] = match cast_hold {
                    Some(h)
                        if (h.anim_id != 0 || cast_start.is_some())
                            && (!mv.flags.intersects(move_flags::SPLIT_CAST_MOVE)
                                || casting_over_movement) =>
                    {
                        // The hold id takes the play's Special remap unless the kit skips it.
                        let hold = h.play.special(h.anim_id, wielded);
                        let asked = cast_start.unwrap_or(hold);
                        // LoadBow's and LoadRifle's ends test nothing (`0x73b7a6`, `0x73b86d`);
                        // the other loads' arm does (`0x73b885`).
                        let asked = if matches!(asked, 105 | 106) && loaded(asked) {
                            select::ranged_hold_anim(asked)
                        } else {
                            asked
                        };
                        hold_cands = [asked, STAND];
                        &hold_cands
                    }
                    _ => cands,
                };
                let cands = if settled {
                    select::idle_fallback(&turning)
                } else {
                    cands
                };
                let load_cands;
                let cands: &[u16] = match load_pick {
                    Some(id) if cands == select::idle_fallback(&turning) => {
                        load_cands = [id, STAND];
                        &load_cands
                    }
                    _ => cands,
                };
                // The loot kneel (Loot 50) of a stationary, unmounted unit with the trigger up,
                // over the cast pin, the Ready and ranged idles, the chair loops and the state
                // emote: the reference's base selector tries locomotion, then loot, then the
                // cast/channel pin and the Ready idle before the rest.
                // Loot's end steps to LootHold (`0x73b91c`), which a re-pick leaves (`0x7242f5`).
                let kneels_down = torso == Some(select::LOOT_HOLD)
                    || drv.gait == Some(select::LOOT)
                        && oneshot_finished(player, anims, select::LOOT, catalog, clock.now_ms);
                let loot_cands;
                let cands: &[u16] = if looting {
                    let id = if kneels_down {
                        select::LOOT_HOLD
                    } else {
                        select::LOOT
                    };
                    loot_cands = [id, STAND];
                    &loot_cands
                } else if gets_up {
                    loot_cands = [select::LOOT_UP, STAND];
                    &loot_cands
                } else {
                    cands
                };
                // The mounted pin: the rider holds the unit's mount animation, the mount plays the
                // locomotion. The client arms it outside this chain, at attach (`0x73d5d0`) and on
                // every base play (`0x7385c0`); the mount edge arms the attach over a live one-shot.
                let mount_cands;
                let cands: &[u16] = if mounted {
                    mount_cands = [mount_anim, STAND];
                    &mount_cands
                } else {
                    cands
                };
                // The submerge stage (`0x71dff0`) outranks this chain; the vehicle seat stays
                // above it with the passenger's high-priority pick (`0x72454c`).
                let submerge_cands;
                let cands: &[u16] = match submerge_anim {
                    Some(id) => {
                        submerge_cands = [id, STAND];
                        &submerge_cands
                    }
                    None => cands,
                };
                // The default pick leaves the tier transition's own anim to its end
                // (`0x71e385`-`0x71e398`).
                if settling && !key.base_done && cands == select::idle_fallback(&turning) {
                    return;
                }
                // The default stage picks none over a held JumpEnd (`0x71e36a`).
                if drv.arm.holds_default()
                    && seat_pose.is_none()
                    && cands == select::idle_fallback(&turning)
                {
                    drv.gait = drv.gait.or(drv.arm.asked_base());
                    return;
                }
                // The first anim-kit effect that qualifies replaces the pick, the submerge stage's
                // included, as 12340's `0x7385c0` runs `0x71e400` on every base play: without
                // `0x800000`, anim above 0 and the state stage's `0x1000`. Deviation: a mounted
                // rider keeps Mount, where the reference also plays the id on the mount model.
                // The lock tests the pick ahead of the override.
                let raw = cands[0];
                let kit_cands;
                let kit = kit_override.filter(|k| k.anim.anim_id > 0 && !mounted);
                let cands: &[u16] = match kit {
                    Some(k) => {
                        kit_cands = [k.anim.anim_id, STAND];
                        &kit_cands
                    }
                    None => cands,
                };
                // A live seated passenger's lower anim replaces the base pick (`0x7385c0`).
                // An exit's end is one play (`0x74ba30`): an event's pick replaces it, but the default
                // one over JumpEnd, whose bit `0x4` holds (`0x7380c2`, `0x71e36a`).
                let ends = drv.seat_end.filter(|_| past_seat && seat_once.is_some());
                let ended =
                    ends.is_some_and(|e| e != 39 || cands != select::idle_fallback(&turning));
                if ended {
                    drv.seat_end = None;
                }
                let seat_cands;
                let cands: &[u16] = match seat_pose.filter(|_| !ended) {
                    Some(anim) => {
                        seat_cands = [anim, STAND];
                        &seat_cands
                    }
                    None => cands,
                };
                // A unit on an anim tier asks for that tier's rows (`0x7176f0`): a fly-tier
                // drake's Stand is FlyStand (229).
                // A held kit flagged `0x4` or `0x8` plays its id unresolved (`0x724398`).
                let held_raw = cast_hold.is_some_and(|h| {
                    !h.play.tier_resolve()
                        && cands.first()
                            == Some(&cast_start.unwrap_or(h.play.special(h.anim_id, wielded)))
                });
                // So does a state kit flagged `0x4` or `0x8`: its effect carries `0x1000000`
                // (`0x71e4e1`).
                let kit_pick = kit.is_some_and(|k| cands.first() == Some(&k.anim.anim_id));
                let kit_raw = kit.is_some_and(|k| {
                    k.flags & anim_kit_flag::RAW_ANIM != 0 && cands.first() == Some(&k.anim.anim_id)
                });
                let tier = if held_raw || kit_raw { 0 } else { anim_tier };
                let mut tier_cands = [0u16; 8];
                let cands: &[u16] = match catalog.filter(|_| tier != 0) {
                    Some(cat) => {
                        let n = cands.len().min(tier_cands.len());
                        for (dst, &id) in tier_cands.iter_mut().zip(&cands[..n]) {
                            *dst = anims.resolve_tier(id, tier, cat);
                        }
                        &tier_cands[..n]
                    }
                    None => cands,
                };
                let target = cands[0];
                // Where the pick is the base's (`0x723e30`), a torso's anim may go down in its place; an
                // anim-kit effect's then replaces both slots (`0x738db0`, `0x71e4c7`-`0x71e58c`).
                let unsplit = !mounted
                    && kit.is_none()
                    && !split.seated_lower
                    && !drv.arm.whole_body()
                    && !drv.arm.refuses(raw, catalog)
                    && select::route_oneshot(target, select::behavior_of(target, catalog), &split)
                        == select::OneShotRoute::FullBody;
                if unsplit && transplant_down(drv, player, anims, catalog, target, f.special, clock)
                {
                    drv.deferred = None; // `0x738817`
                    return;
                }
                // So does the torso's own hold, a loop, for the same hold (`0x739049`).
                let hold_down = drv
                    .overlay
                    .filter(|_| torso_asked(drv, player, clock.now_ms).is_some())
                    .filter(|ov| {
                        unsplit
                            && ov.looping
                            && ov.id == target
                            && select::goes_down(ov.id, target, catalog)
                    })
                    .and_then(|ov| {
                        let c = anims.clip(ov.clip)?;
                        let at = player.bone(ov.bone)?.current.sample_time_secs(clock.now_ms);
                        Some((ov.clip, c, at))
                    });
                // Each candidate in priority order, through the model's baked fallback first.
                let clip = cands.iter().find_map(|&id| {
                    let dir = resolved(anims, id, catalog);
                    anims.find_index(dir.id).map(|idx| (idx, dir))
                });
                // An override anim already on the base runs on (`0x738000`), so re-entering Gait over
                // it does not re-arm it.
                let kit_base = kit_pick.then(|| {
                    kit_on_base(
                        drv,
                        player,
                        anims,
                        target,
                        override_raw,
                        catalog,
                        clock.now_ms,
                    )
                });
                let kit_kept = kit_base == Some(KitBase::Runs);
                // So does the pick's own loop, but past its first pass it reads as none (`0x7174b0`).
                let loops = drv.loop_end.map(|(idx, _)| idx);
                let again = loops.is_some()
                    && loops == player.root_clip()
                    && base_asked(drv, player, anims, clock.now_ms).is_none();
                // And so does any loop its own end or an event picks again in its first pass
                // (`0x738000`), as one whose pass ends on the frame's own time still is.
                let runs_on = drv.gait.is_none()
                    && player.root().is_some_and(|s| s.current.looping)
                    && base_asked(drv, player, anims, clock.now_ms).is_some_and(|p| p.id == target);
                if drv.gait == Some(target) && !again || kit_kept {
                    // Already armed; the per-frame rate write keeps its rate.
                    if kit_kept {
                        drv.gait = Some(target);
                    }
                } else if runs_on {
                    drv.gait = Some(target);
                    if loop_ran_out(drv, player, clock.now_ms) {
                        model_loop_end(drv, player, anims, rng, clock);
                    } else if drv.loop_end.is_none() {
                        drv.loop_end = player.root_clip().map(|c| (c, 1));
                    }
                } else if let Some((head_idx, dir)) = clip {
                    // The mount attach arms past the lock (`0x73d7d5`). Locked: no roll. The
                    // reference re-picks on events, so a per-frame retry would drain the shared
                    // random stream; it picks on release.
                    if mount_attach && target == mount_anim || !drv.arm.refuses(raw, catalog) {
                        // A stop's own event picks its idle ahead of what follows it in the frame, so
                        // that starts over the idle, in the time the idle blends.
                        let halted = stopped && !mounted && target != STAND;
                        let still = halted.then(|| match engaged {
                            true => ready_anim(
                                wielded.and_then(|w| w.armed_main()),
                                wielded.and_then(|w| w.armed_off()),
                            ),
                            false => STAND,
                        });
                        let still = still.map(|id| (id, resolved(anims, id, catalog)));
                        if let Some((id, dir, idx)) =
                            still.and_then(|(id, d)| Some((id, d, anims.find_index(d.id)?)))
                        {
                            let (idx, c, r) = roll_loop(anims, idx, relaxed, catalog, rng);
                            let vary = !select::takes_head(relaxed, c.anim_id, catalog);
                            play_clip(
                                &mut drv.arm,
                                player,
                                idx,
                                c,
                                id,
                                dir.dir_flags,
                                true,
                                r,
                                vary,
                                1.0,
                                catalog,
                                clock,
                            );
                        }
                        // Variation (when relaxed) and budget, the watchdog window.
                        let (clip_idx, c, budget) = match hold_down {
                            Some((idx, c, _)) => (idx, c, rng.replay_count(c.replay)),
                            None => roll_loop(anims, head_idx, relaxed, catalog, rng),
                        };
                        if traced && benilla_assets::trace::enabled() {
                            // Every fresh gait play, same-clip replays included.
                            benilla_assets::trace::line(
                                "anim",
                                &format!(
                                    "{subject}PLAY gait {} (was {:?}) rate {:.2}",
                                    c.anim_id,
                                    drv.gait,
                                    playback_rate(c, mv.rated_speed(), model_scale)
                                ),
                            );
                        }
                        // The ranged Load and Loot 50 are authored clamp: played once, they hold
                        // their last frame (full draw, the rummage pose), where a loop would wrap.
                        // The loot's LootHold and LootUp play once too.
                        // The precast start anim plays once, as its end is what clears it.
                        let clamped = select::is_ranged_load(target)
                            || target == select::LOOT
                            // Only the loot's own picks: a kit's 189 loops.
                            || kit.is_none()
                                && seat_pose.is_none()
                                && (looting && raw == select::LOOT_HOLD
                                    || gets_up && raw == select::LOOT_UP)
                            || Some(target) == cast_start
                            || Some(target) == seat_once
                            || stand_up == Some(raw) && kit.is_none() && seat_pose.is_none()
                            || state_anim.is_none()
                                && seat_upper.is_some_and(|(id, once)| once && id == raw)
                            || Some(raw) == load_pick && kit.is_none() && seat_pose.is_none()
                            || select::is_submerge_oneshot(target);
                        let (looping, replay, auto_vary) = if clamped {
                            // No watchdog window either, so nothing re-arms them.
                            drv.loop_end = None;
                            (false, 1, false)
                        } else {
                            drv.loop_end = Some((clip_idx, 1));
                            let vary = !select::takes_head(relaxed, c.anim_id, catalog);
                            (true, budget, vary)
                        };
                        let rate = match kit_base {
                            Some(KitBase::From { rate, .. }) => rate,
                            _ => playback_rate(c, mv.rated_speed(), model_scale),
                        };
                        drv.gait_rate = rate;
                        let stride = match (hold_down, kit_base) {
                            (None, None) => {
                                let head = &anims.clips[usize::from(head_idx)];
                                let speed = mv.rated_speed();
                                stride_start(player, anims, target, head, speed, clock.now_ms)
                            }
                            _ => 0,
                        };
                        play_clip(
                            &mut drv.arm,
                            player,
                            clip_idx,
                            c,
                            target,
                            dir.dir_flags,
                            looping,
                            replay,
                            auto_vary,
                            rate,
                            catalog,
                            clock,
                        );
                        if let Some(root) = player.bone_mut(0).filter(|_| stride != 0) {
                            root.current.start_in(stride);
                        }
                        if let Some((_, _, at)) = hold_down {
                            if at > 0.0 {
                                player.seek_bone_ms(0, (at * 1000.0).round() as i32, clock.now_ms);
                            }
                        }
                        if let Some(KitBase::From { at, .. }) = kit_base {
                            seek_base(player, at, clock.now_ms);
                        }
                        drv.gait = Some(target);
                    }
                } else {
                    drv.gait = Some(target); // no clip (bind pose): record it so it does not churn
                }
            }
        }
    }
    // `0x73acf1`: the stand state stored after the pick, so the first observation is the create
    // baseline and a pickless frame never leaves it stale.
    drv.anim_stand_state = mv.stand_state;
}

/// `0x73f088`-`0x73f0ba`: a drawn weapon stows for any changed stand state but 0 or 2 through the
/// setter `0x736d30`, whose refusals [`SheathGate`] carries; the local
/// player's posture path already covers its own.
pub(super) fn stow_for_stand(
    drv: &mut AnimDriver,
    stand_state: u8,
    mounted: bool,
    is_self: bool,
    gate: SheathGate,
    net: &NetCommands,
) {
    if !is_self
        && drv.anim_stand_state != stand_state
        && !matches!(stand_state, 0 | 2)
        && drv.sheath_cur.unwrap_or(0) != 0
    {
        let _ = commit_sheath_state(drv, 0, mounted, is_self, gate, Some(net));
    }
}

/// A direct base play from the stand-state edge (`0x73f112`, `0x73f18d`, `0x73f199`) or a tier
/// transition's end (`0x73b98c`-`0x73b996`): the request
/// through the live override (`0x7385c0`, `0x71e400`) and the unit's tier (`0x73876f`), armed as
/// the Gait target so a one-shot holds to its end. The base-animation lock's refusals
/// (`0x7386a1`-`0x7386f3`) leave the mode untouched.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_direct_base(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    requested: u16,
    override_id: Option<u16>,
    override_raw: Option<u16>,
    anim_tier: u8,
    clock: &AnimClock,
) {
    let id = base_play_id(requested, override_id, catalog);
    let target = if Some(id) == override_id {
        id
    } else {
        match catalog.filter(|_| anim_tier != 0) {
            Some(cat) => anims.resolve_tier(id, anim_tier, cat),
            None => id,
        }
    };
    if drv.arm.refuses(requested, catalog) {
        return;
    }
    // A live override already on the base runs on (`0x738000`); a fresh one plays with its
    // sequence's own loop flag.
    let overridden = override_applies(requested, override_id, catalog);
    let on_base = match overridden {
        true => kit_on_base(
            drv,
            player,
            anims,
            target,
            override_raw,
            catalog,
            clock.now_ms,
        ),
        false => KitBase::FRESH,
    };
    if let KitBase::From { at, rate } = on_base {
        let looping = overridden && override_loops(anims, target, catalog, false);
        play(
            &mut drv.arm,
            player,
            anims,
            requested,
            target,
            looping,
            false,
            rate,
            catalog,
            rng,
            &mut drv.loop_end,
            clock,
        );
        seek_base(player, at, clock.now_ms);
    }
    drv.mode = Mode::Gait;
    drv.gait = Some(target);
    drv.deferred = None;
}
