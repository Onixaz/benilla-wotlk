//! The mode machine: what the base track (bone 0) plays this frame. It reads only [`Frame`], none
//! of the pass's frame-local flags, and writes the driver, the player and the transitions.

use benilla_assets::ModelAnimations;
use benilla_formats::AnimDataCatalog;
use bevy::animation::transition::AnimationTransitions;
use bevy::prelude::*;

use crate::net::{NetCommands, ObjectStore};
use crate::sound::EmoteSounds;

use super::super::select::{self, base_candidates, playback_rate, ready_anim, Mode, DEATH, STAND};
use super::super::{
    anim_kit_flag, move_flags, resolved, AnimDriver, AnimKitEffect, CastHold, MovementState,
    Wielded,
};
use super::play::{
    apply_direction, base_keeps_time, base_play_id, enter_special, kit_override_id,
    kit_override_raw, leave_special, oneshot_finished, override_applies, override_loops, play,
    play_clip, roll_loop,
};
use super::{set_sheath, transplant_up, unset_key_bone};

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
    /// A passenger's seat anim (`0x747b20`), pinned as the mounted rider's Mount is.
    pub(super) seat_pose: Option<u16>,
    /// That anim is a start or an exit's end, played once.
    pub(super) seat_once: Option<u16>,
    pub(super) looting: bool,
    pub(super) engaged: bool,
    pub(super) airborne_frozen: bool,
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
    /// Whether the creature template's type flags carry `0x10000000`, which the sheath setter
    /// `0x736d30` refuses a state change for (`0x736dde`-`0x736deb`).
    pub(super) never_sheathe: bool,
    /// The setter's `CMSG_SETSHEATHED` path for the local player.
    pub(super) net: &'a NetCommands,
    /// Whether this body's plays go to the anim trace; `subject` labels them (rider or mount).
    pub(super) traced: bool,
    pub(super) subject: &'a str,
}

/// Run one frame of the mode machine over `drv`.
pub(super) fn run(
    f: Frame<'_>,
    drv: &mut AnimDriver,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    rng: &mut benilla_assets::AnimRng,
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
        seat_pose,
        seat_once,
        looting,
        engaged,
        airborne_frozen,
        auto_repeat,
        latched,
        casting_over_movement,
        cast_hold,
        cast_start,
        wielded,
        store,
        anim_tier,
        emote_sounds,
        interacting,
        walk,
        model_scale,
        is_self,
        never_sheathe,
        net,
        traced,
        subject,
    } = f;
    // The first qualifying anim-kit effect's anim, resolved for the unit's tier unless raw
    // (`0x71e4e1`), as any base play takes it (`0x7385c0` through `0x71e400`).
    let override_id = kit_override_id(kit_override, mounted, anim_tier, anims, catalog);
    let override_raw = kit_override_raw(kit_override, mounted);
    let base = |id: u16| base_play_id(id, override_id, catalog);
    // `0x73f060` answers a changed stand state at once, before the mode machine. Entering 9 plays
    // Submerge (201) (`0x73f112`); leaving 9 for 0 plays Birth (127)
    // when the model has it, else Emerge (224) (`0x73f17a`-`0x73f199`); any other change runs the
    // chooser (`0x73f1a0`); then the new state is stored (`0x73f1be`). A vehicle with a
    // high-priority anim declines the play (`0x73f0f6`, `0x73f140`), here the cast latch.
    //
    // `0x73ac9b`'s animation-state `0x40` gate on the previous-state store is not modelled: the
    // word is seeded `0x70` (`0x73f882`) and set again at `0x73bee2`-`0x73bef1` and `0x73f1a0`,
    // and its only clear, `0x73c06a` inside `0x73bff0`'s synchronous call to `0x73b510` (the mount
    // anim end handler), has no benilla counterpart because the mount transition arms directly.
    let first_stand = !drv.anim_stand_seen;
    drv.anim_stand_seen = true;
    if !first_stand && mv.stand_state != drv.anim_stand_state {
        let old = drv.anim_stand_state;
        let new = mv.stand_state;
        // `0x73f088`-`0x73f0ba`: a drawn weapon stows for any stand state but 0 or 2 through the
        // setter `0x736d30`, whose `0x736dd4`-`0x736deb` refuses a type-flagged creature; the
        // local player's posture path already covers its own.
        if !is_self && new != 0 && new != 2 && drv.sheath_cur.unwrap_or(0) != 0 {
            let _ = set_sheath(drv, 0, mounted, is_self, never_sheathe, net);
        }
        // The state is stored after the pick (`0x73f1be`), so the chooser on the `_` branch reads
        // the old state as its previous stand state (`0x71dff0`'s `[unit+0x9f8]`).
        let plays = !latched && !mounted && seat_pose.is_none() && seat_once.is_none();
        match new {
            9 => {
                if plays {
                    play_direct_base(
                        drv,
                        tr,
                        player,
                        anims,
                        catalog,
                        rng,
                        select::SUBMERGE,
                        override_id,
                        override_raw,
                        anim_tier,
                        mv.flags,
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
                        tr,
                        player,
                        anims,
                        catalog,
                        rng,
                        id,
                        override_id,
                        override_raw,
                        anim_tier,
                        mv.flags,
                    );
                    drv.anim_stand_state = new;
                    return;
                }
                drv.anim_stand_state = new;
            }
            _ => {
                if plays {
                    drv.mode = Mode::Gait;
                    drv.gait = None;
                    drv.deferred = None;
                }
            }
        }
    }
    // The base re-pick of a latched vehicle picks nothing (`0x724500`), so a playing anim, or the
    // gait under a cast that had no bone to take, stays until the latch goes.
    if latched
        && !matches!(drv.mode, Mode::Swing { id, .. } if oneshot_finished(player, anims, id, catalog))
    {
        drv.anim_stand_state = mv.stand_state;
        return;
    }
    match drv.mode {
        Mode::Entering(sp) => {
            // A swim re-latch lets JumpStart play out and the swim gait resume at its end, as the
            // reference plays it; the byte reading, a cut where the airborne freeze releases, does
            // not reproduce that. A ground landing, a water exit or a new Special still cuts.
            let swim_relatch_hold = sp == select::Special::Jump
                && special.is_none()
                && mv.flags.intersects(move_flags::SWIMMING)
                && !oneshot_finished(player, anims, base(sp.enter()), catalog);
            if swim_relatch_hold {
                // Hold: the kick keeps playing; the gait recompute waits at its end.
            } else if special != Some(sp) {
                drv.mode = leave_special(
                    &mut drv.base_lock,
                    sp,
                    special,
                    moving,
                    relaxed,
                    mv.flags,
                    tr,
                    player,
                    anims,
                    catalog,
                    rng,
                    &mut drv.loop_window,
                    &mut drv.frozen,
                    override_id,
                    override_raw,
                );
            } else if oneshot_finished(player, anims, base(sp.enter()), catalog) {
                play(
                    &mut drv.base_lock,
                    tr,
                    player,
                    anims,
                    base(sp.loop_id()),
                    true,
                    relaxed,
                    1.0,
                    catalog,
                    rng,
                    &mut drv.loop_window,
                );
                drv.mode = Mode::Looping(sp);
            }
        }
        Mode::Looping(sp) => {
            if special != Some(sp) {
                drv.mode = leave_special(
                    &mut drv.base_lock,
                    sp,
                    special,
                    moving,
                    relaxed,
                    mv.flags,
                    tr,
                    player,
                    anims,
                    catalog,
                    rng,
                    &mut drv.loop_window,
                    &mut drv.frozen,
                    override_id,
                    override_raw,
                );
            }
        }
        Mode::Land { id, flags } => {
            // The jump landing (39/187), a freely overwritten pick.
            if let Some(sp) = special {
                drv.mode = enter_special(
                    &mut drv.base_lock,
                    sp,
                    relaxed,
                    tr,
                    player,
                    anims,
                    catalog,
                    rng,
                    &mut drv.loop_window,
                    override_id,
                    override_raw,
                );
            } else if landing_repicks(mv.flags, flags) {
                // A movement-flag change re-picks from live state at once.
                drv.mode = Mode::Gait;
                drv.gait = None;
            } else if oneshot_finished(player, anims, base(id), catalog) {
                drv.mode = Mode::Gait;
                drv.gait = None;
            }
        }
        Mode::Exiting(sp, exit) => {
            // Pose stand-ups only; a jump lands through `Mode::Land`.
            if let Some(next) = special {
                drv.mode = enter_special(
                    &mut drv.base_lock,
                    next,
                    relaxed,
                    tr,
                    player,
                    anims,
                    catalog,
                    rng,
                    &mut drv.loop_window,
                    override_id,
                    override_raw,
                );
            } else if sp.interruptible_by_move() && moving {
                drv.mode = Mode::Gait;
                drv.gait = None;
            } else if oneshot_finished(player, anims, base(exit), catalog) {
                drv.mode = Mode::Gait;
                drv.gait = None; // recompute a fresh gait next frame
            }
        }
        // A cleared anim-kit effect leaves an overridden looping one-shot playing (`0x743b40`,
        // `0x744bd0` only unlink the effect) until the next base play (`0x7385c0`, `0x71e400`).
        Mode::Swing { id, under } => {
            if special != under {
                // The replaced state changed: the next event play (a Special entry, the latch's
                // Fall) takes bone 0 plainly, but a live cast or combat clip facing a locomotion
                // request (37, 39/187) first transplants to the key-bone.
                let incoming_locomotion = match (under, special) {
                    (_, Some(next)) => select::is_locomotion(next.enter()),
                    (Some(select::Special::Jump | select::Special::Fall), None) => {
                        select::jump_land_pick(mv.flags).is_some_and(select::is_locomotion)
                    }
                    _ => false,
                };
                if incoming_locomotion {
                    transplant_up(drv, player, tr, anims, entity, id);
                }
                drv.mode = if let Some(sp) = under {
                    leave_special(
                        &mut drv.base_lock,
                        sp,
                        special,
                        moving,
                        relaxed,
                        mv.flags,
                        tr,
                        player,
                        anims,
                        catalog,
                        rng,
                        &mut drv.loop_window,
                        &mut drv.frozen,
                        override_id,
                        override_raw,
                    )
                } else if let Some(sp) = special {
                    enter_special(
                        &mut drv.base_lock,
                        sp,
                        relaxed,
                        tr,
                        player,
                        anims,
                        catalog,
                        rng,
                        &mut drv.loop_window,
                        override_id,
                        override_raw,
                    )
                } else {
                    Mode::Gait // unreachable: special != under with under None ⇒ special Some
                };
            } else if matches!(under, Some(select::Special::Jump | select::Special::Fall)) {
                // The airborne freeze: nothing re-picks bone 0 mid-arc and a finished clip clamps.
                // Fall plays once, at its latch, never per tick, so a clip armed after the latch
                // holds until landing.
            } else if let Some(sp) = under {
                // A pose under the one-shot: on finish, straight back to its loop, never the enter.
                if oneshot_finished(player, anims, id, catalog) {
                    play(
                        &mut drv.base_lock,
                        tr,
                        player,
                        anims,
                        base(sp.loop_id()),
                        true,
                        relaxed,
                        1.0,
                        catalog,
                        rng,
                        &mut drv.loop_window,
                    );
                    drv.mode = Mode::Looping(sp);
                }
            } else if oneshot_finished(player, anims, id, catalog) || mv.flags != drv.gait_flags {
                // A finished one-shot recomputes the base, fire clips too: bow ids reach the
                // dispatcher through its deferred site, and 46/49/107 land on slot 22, a base
                // recompute with no id, so a shooter re-pulls. A movement-flag edge re-arms the
                // base over any one-shot; steady flags let it play out. The edge is against
                // `gait_flags`, what the base was armed for, as the reference keeps no per-one-shot
                // latch.
                if mv.flags != drv.gait_flags {
                    // The re-arm is a normal play, so the deferred-combat cache clears with it.
                    drv.deferred = None;
                    // Only a locomotion re-arm moves a live cast or combat clip to the key-bone;
                    // Stand overwrites it, and a finished clip reads as id −1, so it never moves.
                    if select::gait_is_locomotion(&mv, walk) && !casting_over_movement {
                        transplant_up(drv, player, tr, anims, entity, id);
                    }
                }
                drv.mode = Mode::Gait;
                drv.gait = None; // recompute a fresh gait next frame
            }
        }
        Mode::Gait => {
            let torso = drv.torso_anim(tr, anims);
            // `0x71dff0` picks Submerge (201), Emerge (224) or Birth (127), base one-shots: 12340's
            // chooser runs on base re-picks, so a one-shot plays to its end (`0x73b510`), unless a
            // live anim-kit override replaces the base play (`0x7385c0` through `0x71e400`).
            if let Some(id) = drv.gait.filter(|&id| select::is_submerge_oneshot(id)) {
                if !oneshot_finished(player, anims, id, catalog)
                    && (override_id.is_none()
                        || select::is_dead_or_dying(id, catalog)
                        || torso == override_id)
                {
                    return;
                }
            }
            // `0x71dff0`: the submerge stage runs after death, the special idle and the vehicle
            // and ahead of the rest of the chain. A claim with no id holds what plays.
            let submerge =
                select::submerge_pick(anims, drv.anim_stand_state, mv.stand_state, torso, mounted);
            // The chooser read the old state; store the new one after the pick (`0x73f1be`), before
            // any early return holds the pick.
            drv.anim_stand_state = mv.stand_state;
            let claimed = submerge.is_some();
            if let Some(None) = submerge {
                if override_id.is_none() {
                    return;
                }
            }
            let submerge_anim = submerge.flatten();
            if let Some(sp) = special.filter(|_| !claimed) {
                drv.mode = enter_special(
                    &mut drv.base_lock,
                    sp,
                    relaxed,
                    tr,
                    player,
                    anims,
                    catalog,
                    rng,
                    &mut drv.loop_window,
                    override_id,
                    override_raw,
                );
                drv.gait = None;
            } else if !claimed && airborne_frozen && drv.gait.is_some_and(|g| g != DEATH) {
                // The step-off arc's airborne freeze, right after the death legs:
                // `FALLING && (FALLING_FAR || vz ≠ 0)` holds the takeoff gait against every pin
                // until touchdown. Death is excluded: a mid-air revive must re-select.
            } else {
                // The ordinary pick, which a step-off landing also takes: the land dispatcher plays
                // nothing for an unlatched arc, so an unchanged target keeps its clip (a re-pick
                // would restart it) and changed keys cross-fade. A fresh walk-off's vz == 0
                // substep, which the freeze gate leaves uncovered, takes this pick too.
                //
                // Ready pick (visFlag 0): a disarmed unit stands in ReadyUnarmed(25).
                let ready =
                    (engaged && !moving).then(|| ready_anim(wielded.and_then(|w| w.armed_main())));
                // The ranged idle, entered on the drawn ranged sheath and the local auto-repeat bit
                // `0x200` (`select::ranged_idle_gate`): the Load plays once and its completion arms
                // the Hold, 105/106/112 → 109/110/111.
                let ranged_load =
                    (!moving && select::ranged_idle_gate(auto_repeat, drv.sheath_cur)).then(|| {
                        let load = select::ranged_load_anim(wielded.and_then(|w| w.ranged));
                        let hold = select::ranged_hold_anim(load);
                        // The Load's completion arms the Hold unconditionally (slots 11/12/15); a
                        // candidate, not a latch, it re-selects itself until the volley ends.
                        let holding = drv.gait == Some(hold)
                            || (drv.gait == Some(load)
                                && oneshot_finished(player, anims, load, catalog));
                        if holding {
                            hold
                        } else {
                            load
                        }
                    });
                // The looping state-emote idle (`UNIT_NPC_EMOTESTATE`: `/dance`, NPC work loops,
                // and `/stand`'s state 26) is the resolver: it claims the base ahead of the idle
                // fallbacks (swim, prowl, Stand) and behind everything else in the chain.
                let state_anim = store.and_then(|s| {
                    let state = s.0.unit_emote_state();
                    emote_sounds.and_then(|e| {
                        select::state_emote_anim(
                            state,
                            e.state_anim(state),
                            e.emote_flags(state),
                            interacting,
                        )
                    })
                });
                let base = base_candidates(&mv, walk, ready, ranged_load, state_anim);
                let cands = base.as_slice();
                // The stationary cast/channel pin (`[unit+0xb4]`), full-body over the Ready and
                // state-emote idles; a held cast splits onto the torso on `0x2e0000f`
                // (`0x723fe0`), never the turn bits, so a turning caster keeps the pin.
                let hold_cands;
                let cands: &[u16] = match cast_hold {
                    Some(h)
                        if !mv.flags.intersects(move_flags::SPLIT_CAST_MOVE)
                            || casting_over_movement =>
                    {
                        // The hold id takes the play's Special remap unless the kit skips it.
                        let hold = h.play.special(h.anim_id, wielded);
                        hold_cands = [cast_start.unwrap_or(hold), STAND];
                        &hold_cands
                    }
                    _ => cands,
                };
                // The loot kneel (Loot 50) of a stationary, unmounted unit with the trigger up,
                // over the cast pin, the Ready and ranged idles, the chair loops and the state
                // emote: the reference's base selector tries locomotion, then loot, then the
                // cast/channel pin and the Ready idle before the rest.
                let loot_cands;
                let cands: &[u16] = if looting {
                    loot_cands = [select::LOOT, STAND];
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
                // The first anim-kit effect that qualifies replaces the pick, the submerge stage's
                // included, as 12340's `0x7385c0` runs `0x71e400` on every base play: without
                // `0x800000`, anim above 0 and the state stage's `0x1000`. Deviation: a mounted
                // rider keeps Mount, where the reference also plays the id on the mount model.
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
                let seat_cands;
                let cands: &[u16] = match seat_pose {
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
                // A turn shuffle ends at its own clip window, not with the turn: the reference's
                // per-frame tail can start one but not stop it (stopping needs a turn bit), and the
                // completion callback ends it, so a step lasts `ceil(t_turn / span) · span`. Only
                // against Stand: other targets arrive through the base recompute's edge sites at
                // once.
                let target = match drv.gait {
                    Some(g @ (select::SHUFFLE_LEFT | select::SHUFFLE_RIGHT))
                        if target == STAND && !window_complete(drv, player) =>
                    {
                        g
                    }
                    _ => target,
                };
                // Each candidate in priority order, through the model's baked fallback first.
                let clip = cands.iter().find_map(|&id| {
                    let dir = resolved(anims, id, catalog);
                    anims.find(dir.id).map(|c| (c, dir))
                });
                // `0x738f0a`-`0x738f88`: a mounted unit whose base holds the mount animation
                // releases a torso key bone holding that same animation.
                if mounted
                    && !drv.base_lock.refuses()
                    && clip.is_some_and(|(c, _)| c.anim_id == mount_anim)
                    && drv
                        .overlay
                        .is_some_and(|ov| resolved(anims, ov.id, catalog).id == mount_anim)
                {
                    unset_key_bone(drv, player);
                }
                // Whether the base took a clip; only the lock refuses, skipping the bookkeeping.
                let mut armed = true;
                // An override anim already on the base sequence keeps its time (`0x71e4ce`-
                // `0x71e4da`), compared on the kit's raw anim (`0x71e4d0`-`0x71e4d5`), so
                // re-entering Gait over it does not re-arm it.
                let kit_kept = kit_pick
                    && override_raw.is_some_and(|raw| base_keeps_time(tr, player, anims, raw));
                if drv.gait == Some(target) || kit_kept {
                    // Already armed; the per-frame rate write keeps its rate.
                    if kit_kept {
                        drv.gait = Some(target);
                    }
                } else if let Some((c, dir)) = clip {
                    // The death pose and the mount attach arm past the lock in the reference; here
                    // they are gait targets, so they drop it first.
                    if target == DEATH || (mount_attach && target == mount_anim) {
                        drv.base_lock.release();
                    }
                    // Locked: no roll. The reference re-picks on events, so a per-frame retry would
                    // drain the shared random stream; it picks on release.
                    if drv.base_lock.refuses() {
                        armed = false;
                    } else {
                        // Variation (when relaxed) and budget, the watchdog window.
                        let (c, budget) = roll_loop(anims, c, relaxed, catalog, rng);
                        if traced && benilla_assets::trace::enabled() {
                            // Every fresh gait play, same-clip replays included.
                            benilla_assets::trace::line(
                                "anim",
                                &format!(
                                    "{subject}PLAY gait {} (was {:?}) rate {:.2}",
                                    c.anim_id,
                                    drv.gait,
                                    playback_rate(c, mv.speed, model_scale)
                                ),
                            );
                        }
                        // The ranged Load and Loot 50 are authored clamp: played once, they hold
                        // their last frame (full draw, the rummage pose), where a loop would wrap.
                        // The precast start anim plays once, as its end is what clears it.
                        let repeat = if select::is_ranged_load(target)
                            || target == select::LOOT
                            || Some(target) == cast_start
                            || Some(target) == seat_once
                            || select::is_submerge_oneshot(target)
                        {
                            // No watchdog window either, so nothing re-arms them.
                            drv.loop_window = None;
                            bevy::animation::RepeatAnimation::Never
                        } else {
                            drv.loop_window = Some((c.node, budget));
                            bevy::animation::RepeatAnimation::Forever
                        };
                        drv.gait_rate = playback_rate(c, mv.speed, model_scale);
                        let rate = drv.gait_rate;
                        armed = play_clip(&mut drv.base_lock, tr, player, c, repeat, rate, catalog);
                        if armed {
                            apply_direction(player, c, dir, rate);
                            drv.gait = Some(target);
                        } else {
                            drv.loop_window = None;
                        }
                    }
                } else {
                    drv.gait = Some(target); // no clip (bind pose): record it so it does not churn
                }
                if armed {
                    // What the base was armed for: a later one-shot's flag edge tests against it.
                    drv.gait_flags = mv.flags;
                }
            }
        }
    }
    // `0x73acf1`: the stand state stored after the pick, so the first observation is the create
    // baseline and a pickless frame never leaves it stale.
    drv.anim_stand_state = mv.stand_state;
}

/// A direct base play from the stand-state edge (`0x73f112`, `0x73f18d`, `0x73f199`): the request
/// through the live override (`0x7385c0`, `0x71e400`) and the unit's tier (`0x73876f`), armed as
/// the Gait target so a one-shot holds to its end. The base-animation lock's refusals
/// (`0x7386a1`-`0x7386cd`) leave the mode untouched.
#[allow(clippy::too_many_arguments)]
fn play_direct_base(
    drv: &mut AnimDriver,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    requested: u16,
    override_id: Option<u16>,
    override_raw: Option<u16>,
    anim_tier: u8,
    flags: move_flags::MoveFlags,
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
    if drv.base_lock.refuses() {
        return;
    }
    // A live override already on the base sequence keeps its time (`0x71e4ce`-`0x71e4da`),
    // compared on the kit's raw anim (`0x71e4d0`-`0x71e4d5`); a fresh one plays with its
    // sequence's own loop flag.
    let overridden = override_applies(requested, override_id, catalog);
    if !(overridden && override_raw.is_some_and(|raw| base_keeps_time(tr, player, anims, raw))) {
        let looping = overridden && override_loops(anims, target, catalog, false);
        play(
            &mut drv.base_lock,
            tr,
            player,
            anims,
            target,
            looping,
            false,
            1.0,
            catalog,
            rng,
            &mut drv.loop_window,
        );
    }
    drv.mode = Mode::Gait;
    drv.gait = Some(target);
    drv.gait_flags = flags;
    drv.deferred = None;
}

/// Whether the base's looping clip has run its replay window, `windowHi = windowLo + span·R`;
/// `true` when there is no window to wait on.
fn window_complete(drv: &AnimDriver, player: &AnimationPlayer) -> bool {
    drv.loop_window.is_none_or(|(node, budget)| {
        player
            .animation(node)
            .is_none_or(|a| a.completions() >= budget)
    })
}

/// Whether a flag change cuts the landing for the live pick. A fall that starts and lands again
/// with no FALLING_FAR picks nothing (`0x73ad00` plays only on FALLING_FAR; `0x73d2b0` re-picks
/// only on a `0x40F` change), and a step-up's flag is no move event, so neither cuts it.
fn landing_repicks(now: move_flags::MoveFlags, at_landing: move_flags::MoveFlags) -> bool {
    let quiet = move_flags::FALLING | move_flags::SPLINE_ELEVATION;
    now.bits() & !quiet.bits() != at_landing.bits() & !quiet.bits()
}
