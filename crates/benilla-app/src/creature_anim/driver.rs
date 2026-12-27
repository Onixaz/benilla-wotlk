//! The Bevy animation driver: [`drive_animations`] gathers the frame's requests and runs
//! [`drive_unit`], the state machine [`super::select`] picks, on every unit in parallel, as a
//! fixed sequence of phases (death, mount edge, sheath, one-shots, [`mode`], rate, fades, trace,
//! wound, sheath reconcile). The phases share many frame-local bindings, so they stay in one
//! function.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use benilla_assets::ModelAnimations;
use benilla_formats::AnimDataCatalog;
use bevy::animation::graph::AnimationNodeIndex;
use bevy::animation::transition::AnimationTransitions;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::query::QueryItem;
use bevy::prelude::*;

use crate::names::type_flags::{DO_NOT_PLAY_WOUND_ANIM, NEVER_SHEATHE};
use crate::net::{
    ClientCommand, FacingStep, NetCommands, ObjectStore, RemoteMotion, SelfPlayer, Spline,
    UnitSpeeds,
};
use crate::sound::EmoteSounds;

use super::select::{
    self, current_special, defense_anim, is_swing_id, route_mounted, route_oneshot,
    swing_anim_main, swing_anim_off, unify, FallStart, Mode, OneShotRoute, Special, DEATH,
    DEFAULT_WALK_SPEED, STAND,
};
use super::sheath::{advance_sheath_ceremony, start_sheath_ceremony};
use super::{
    class_flags, find_resolved, move_flags, resolved, routed_behavior, AnimData, AnimDriver,
    AnimPlayFlags, AutoRepeatArmed, BaseAnimRecompute, BaseRearm, CastHold, DeathRun, DefenseAnim,
    EmoteAnim, Engaged, MovementState, NockLatch, Overlay, OverlayFade, SheathGate, SheathRequest,
    SheathSwapMessage, SwingImpact, SwingMessage, SwingSlowdown, UnitAnimRng, Wielded, WoundAnim,
};

mod grip;
mod mode;
pub(super) mod play;
mod special_idle;
#[cfg(test)]
mod tests;
pub(super) mod wound;

pub(super) use grip::drive_hand_grip;
use play::{
    apply_direction, holds_own_clip, model_loop_end, oneshot_finished, play_clip, roll_loop,
    roll_oneshot,
};
use wound::{wound_evict, wound_play, wound_upkeep, WoundEdge};

/// The masked overlay's weight over the base clip on the SpineLow subtree, where the unmasked base
/// still blends: the overlay dominates about 8:1, the sheath ceremony overlay's value too.
const ONESHOT_OVERLAY_WEIGHT: f32 = 8.0;

/// The key-bone fade-to-rest: a finished one-shot's held final frame fades back to bone 0 over a
/// fixed 150 ms (op4 `param_3 = -1`), not the clip's own blendTime.
const ONESHOT_RELEASE_FADE: f32 = 0.150;

/// A one-shot play request from this frame's messages, resolved to an anim id per unit.
#[derive(Clone, Copy)]
enum OneShotReq {
    Swing(u32),
    /// The id, whether it came through the emote player's armed-id test, and the play flags a kit
    /// passes ([`EmoteAnim::play`]).
    Emote(u16, bool, AnimPlayFlags),
    /// A cast's end re-picking the base ([`BaseRearm`]).
    Rearm,
}

/// One step of a unit's frame of one-shot calls, in call order.
#[derive(Clone, Copy)]
enum Arm {
    /// The id to play, the raw id the armed test compares, and whether it keeps the weapons out.
    Play(u16, Option<u16>, bool),
    /// The base re-picked: a live one-shot ends and the next arm of its id starts from time 0.
    Rearm,
}

/// The live one-shot the combat fast path tests: the key bone's clip, else bone 0's.
fn live_oneshot(
    drv: &AnimDriver,
    player: &AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
) -> Option<(u16, AnimationNodeIndex)> {
    if let Some(ov) = drv.overlay {
        if player.animation(ov.node).is_some_and(|a| !a.is_finished()) {
            return Some((ov.id, ov.node));
        }
    }
    if let Mode::Swing { id: m, .. } = drv.mode {
        if !oneshot_finished(player, anims, m, catalog) {
            return tr.get_main_animation().map(|n| (m, n));
        }
    }
    None
}

/// The id armed on the unit, as the reference's armed-id getter reads it: the key bone's while one
/// runs, else bone 0's. It is the REQUESTED id, not the fallback clip that plays: op4 stores its
/// raw argument at `+0xf8` and the getter returns it. A clip that has finished counts as gone: its
/// completion callback re-arms the base.
fn armed_id(
    drv: &AnimDriver,
    player: &AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
) -> Option<u16> {
    let running = |n| player.animation(n).is_some_and(|a| !a.is_finished());
    if let Some(ov) = drv.overlay.filter(|ov| running(ov.node)) {
        return Some(ov.id);
    }
    let node = tr.get_main_animation().filter(|&n| running(n))?;
    // The clip's own id only when the mode holds no requested id.
    drv.active_anim().or_else(|| {
        anims
            .clips
            .iter()
            .find(|c| c.node == node)
            .map(|c| c.anim_id)
    })
}

/// Whether the key bone or bone 0 still plays anim `id`.
fn plays(
    drv: &AnimDriver,
    player: &AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    id: u16,
) -> bool {
    let live = |node| player.animation(node).is_some_and(|a| !a.is_finished());
    let key_bone = drv
        .overlay
        .map(|ov| (super::resolved_id(anims, ov.id, catalog), live(ov.node)));
    let base = tr.get_main_animation().and_then(|node| {
        let clip = anims.clips.iter().find(|c| c.node == node)?;
        Some((clip.anim_id, live(node)))
    });
    special_idle::holds(super::resolved_id(anims, id, catalog), key_bone, base)
}

/// The precast hold (`[unit+0xa38] & 0x400`): a channel's hold is not one.
fn holds_precast(hold: Option<&CastHold>, store: Option<&ObjectStore>) -> bool {
    let channel = store.map_or(0, |s| s.0.unit_channel_spell());
    hold.is_some_and(|h| h.spell_id != channel)
}

/// What of a vehicle its own anims are read from.
type AnimatedVehicle = (
    &'static crate::vehicle::Vehicle,
    Option<&'static crate::vehicle::VehicleSeatLoop>,
    Option<Ref<'static, crate::vehicle::VehicleBodyAnim>>,
    Option<&'static CastHold>,
    Option<&'static ObjectStore>,
    Option<(
        &'static AnimDriver,
        &'static AnimationPlayer,
        &'static AnimationTransitions,
        &'static ModelAnimations,
    )>,
);

/// The vehicles whose own anims keep others off (`0x7571c0`).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct VehicleAnims<'w, 's> {
    vehicles: Query<'w, 's, AnimatedVehicle>,
    tables: Option<Res<'w, crate::vehicle::VehicleTables>>,
    anim_data: Option<Res<'w, super::AnimData>>,
}

impl VehicleAnims<'_, '_> {
    /// Whether `unit` is a vehicle with a record (`0x4f6210`) that a seat's whole-model anim plays
    /// on (`0x7571c0`), or whose record flag 0x10000 (`0x7571d0`) ranks a held precast (`0x7571dc`)
    /// or a latched cast anim (`0x7571e9`).
    pub(super) fn outrank(&self, unit: Entity) -> bool {
        let Ok((vehicle, seat_loop, seat_anim, hold, store, body)) = self.vehicles.get(unit) else {
            return false;
        };
        let Some(row) = self.tables.as_ref().and_then(|t| t.vehicle(vehicle.id)) else {
            return false;
        };
        let catalog = self.anim_data.as_deref().map(|d| &d.0);
        // One just asked for reaches the driver after this.
        let seat_plays = seat_anim.is_some_and(|a| {
            a.is_changed()
                || body.is_some_and(|(drv, player, tr, anims)| {
                    plays(drv, player, tr, anims, catalog, a.0)
                })
        });
        seat_loop.is_some_and(|l| l.active_anim().is_some())
            || seat_plays
            || row.cast_outranks_movement()
                && (holds_precast(hold, store)
                    || body.is_some_and(|(drv, ..)| drv.special_idle.is_some()))
    }
}

/// Whether a one-shot is live on the unit; the missile queue polls it to launch a missile whose
/// release keyframe never fired when the cast ends.
pub(crate) fn oneshot_is_live(
    drv: &AnimDriver,
    player: &AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
) -> bool {
    live_oneshot(drv, player, tr, anims, catalog).is_some()
}

/// Retire the key-bone clip into its cross-fade over `total` seconds: op4 snapshots the outgoing
/// pose into the secondary (`+0x98 → +0xc4`). A fade still above λ = 0.5 is not re-seeded; the
/// superseded node is dropped.
fn retire_overlay(drv: &mut AnimDriver, player: &mut AnimationPlayer, total: f32) {
    let out = drv.overlay.take().map(|ov| ov.node);
    if drv.overlay_fade.is_some_and(|f| fade_lambda(&f) > 0.5) {
        if let Some(n) = out {
            player.stop(n);
        }
        return;
    }
    if let Some(prev) = drv.overlay_fade.take().and_then(|f| f.out) {
        player.stop(prev);
    }
    drv.overlay_fade = Some(OverlayFade {
        out,
        left: total,
        total,
    });
}

/// Drops the key bone's primary and secondary at once, with no fade: the live overlay and the
/// release fade's outgoing node.
fn unset_key_bone(drv: &mut AnimDriver, player: &mut AnimationPlayer) {
    if let Some(ov) = drv.overlay.take() {
        player.stop(ov.node);
    }
    if let Some(out) = drv.overlay_fade.take().and_then(|f| f.out) {
        player.stop(out);
    }
}

/// The cross-fade's λ this frame, decaying 1 → 0 over the window.
fn fade_lambda(f: &OverlayFade) -> f32 {
    select::blend_lambda(if f.total > 0.0 { f.left / f.total } else { 0.0 })
}

/// The key-bone cross-fade's advance. A release fades the old node alone against the base,
/// `w = W·λ / (1 + W·(1−λ))`; a re-arm splits the share by λ as `primary + (secondary − primary)·λ`
/// does, `W·λ` out and `W·(1−λ)` in.
fn overlay_fade_upkeep(drv: &mut AnimDriver, player: &mut AnimationPlayer, dt: f32) {
    let Some(mut f) = drv.overlay_fade else {
        return;
    };
    f.left = (f.left - dt).max(0.0);
    let lambda = fade_lambda(&f);
    let live = drv.overlay.map(|ov| ov.node);
    let w = ONESHOT_OVERLAY_WEIGHT;
    if let Some(a) = f.out.and_then(|n| player.animation_mut(n)) {
        a.set_weight(if live.is_some() {
            w * lambda
        } else {
            w * lambda / (1.0 + w * (1.0 - lambda))
        });
    }
    if let Some(a) = live.and_then(|n| player.animation_mut(n)) {
        a.set_weight(w * (1.0 - lambda));
    }
    if f.left <= 0.0 {
        if let Some(n) = f.out {
            player.stop(n);
        }
        if let Some(a) = live.and_then(|n| player.animation_mut(n)) {
            a.set_weight(w);
        }
        drv.overlay_fade = None;
    } else {
        drv.overlay_fade = Some(f);
    }
}

/// The transplant: a locomotion request while bone 0 plays a live cast or combat one-shot moves
/// that clip, at its id, rate and elapsed position, onto the key bone with `blendFlag = 0`, so the
/// torso finishes the cast while the legs take the request. A no-op when the key bone is armed. The
/// moved clip repeats `Never`, dropping any replay budget; every clip this fires for is authored
/// `(0, 0)`, so `R = 1`.
fn transplant_up(
    drv: &mut AnimDriver,
    player: &mut AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
    entity: Entity,
    id: u16,
) -> bool {
    if drv.overlay.is_some() || !(select::is_cast_anim(id) || select::is_combat_anim(id)) {
        return false;
    }
    let Some(node) = tr.get_main_animation() else {
        return false;
    };
    // Read off the armed variation node, which also names the masked twin to resume on.
    let Some((seek, speed)) = player
        .animation(node)
        .filter(|a| !a.is_finished())
        .map(|a| (a.seek_time(), a.speed()))
    else {
        return false;
    };
    let Some(upper) = anims
        .clips
        .iter()
        .find(|c| c.node == node)
        .and_then(|c| c.upper_node)
    else {
        return false;
    };
    let active = player.play(upper);
    active.replay();
    active.set_repeat(bevy::animation::RepeatAnimation::Never);
    active.seek_to(seek);
    active.set_speed(speed);
    active.set_weight(ONESHOT_OVERLAY_WEIGHT); // `blendFlag = 0`: no cross-fade
    drv.overlay = Some(Overlay {
        node: upper,
        id,
        looping: false,
    });
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!("anim transplant unit={entity} id={id} -> key-bone at {seek:.3}s (bone 0 takes the request)"),
        );
    }
    true
}

/// Stand asked for over a live cast or combat clip on the key bone: that clip moves down to bone 0,
/// at its id, rate and elapsed position, and the key bone is let go (`0x739067`-`0x739096`), so
/// Stand itself is not played. `false` when the key bone holds no such clip.
#[allow(clippy::too_many_arguments)]
fn transplant_down(
    drv: &mut AnimDriver,
    player: &mut AnimationPlayer,
    tr: &mut AnimationTransitions,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    under: Option<select::Special>,
) -> bool {
    let Some(ov) = drv
        .overlay
        .filter(|ov| !ov.looping && (select::is_cast_anim(ov.id) || select::is_combat_anim(ov.id)))
    else {
        return false;
    };
    let Some((seek, speed)) = player
        .animation(ov.node)
        .filter(|a| !a.is_finished())
        .map(|a| (a.seek_time(), a.speed()))
    else {
        return false;
    };
    let Some(c) = anims.clips.iter().find(|c| c.upper_node == Some(ov.node)) else {
        return false;
    };
    let once = bevy::animation::RepeatAnimation::Never;
    if !play_clip(&mut drv.base_lock, tr, player, c, once, speed, catalog) {
        return false;
    }
    if let Some(active) = player.animation_mut(c.node) {
        active.seek_to(seek);
    }
    unset_key_bone(drv, player);
    drv.mode = Mode::Swing { id: ov.id, under };
    drv.gait = None;
    true
}

/// The driver's per-unit row.
type UnitData = (
    Entity,
    &'static ModelAnimations,
    &'static mut AnimationPlayer,
    &'static mut AnimationTransitions,
    &'static mut AnimDriver,
    Option<&'static mut benilla_world::rig_anim::SecondaryAnimNodes>,
    Option<&'static Spline>,
    Option<&'static RemoteMotion>,
    Option<&'static MovementState>,
    Option<&'static UnitSpeeds>,
    Option<&'static ObjectStore>,
    Option<&'static Wielded>,
    Option<&'static CastHold>,
    Option<&'static FacingStep>,
    (
        Has<Engaged>,
        Has<AutoRepeatArmed>,
        Has<SelfPlayer>,
        Option<&'static crate::entities::mount::MountBody>,
        Has<crate::net::CreatureSwimming>,
        // The in-hand arrow is latched (the `$BWP`..`$BWR` window).
        Has<NockLatch>,
        // `OBJECT_FIELD_SCALE_X` on the transform; the locomotion rate divides by it.
        &'static Transform,
        // Server-granted movement modes, folded by `unify` into the selector's flags word.
        Option<&'static crate::net::UnitMoveModes>,
        // A proc-11 rate node here (the freeze auras') refuses the wound flinch.
        Option<&'static crate::aura_visual::AuraNodes>,
        &'static mut UnitAnimRng,
        // A passenger's seat anims (`0x747b20`), a vehicle's seat ride loop and its vehicle.
        (
            Option<&'static crate::vehicle::SeatPose>,
            Option<&'static crate::vehicle::VehicleSeatLoop>,
            Option<&'static crate::vehicle::Vehicle>,
        ),
        // Created by update type 3: the stand-state seed its first pass reads.
        Has<crate::net::FreshSpawn>,
        // The unit's anim-kit effects: its effect list's kit anims (`0x71f560`, `0x71e400`).
        Option<&'static super::AnimKitEffects>,
        Option<&'static crate::entities::spell_fx::FxAttached>,
        // A display swap's carry-over to this rebuilt driver (`0x73e410`), and the tier a
        // monster move set (`0x73af00`).
        (
            Option<&'static super::SwapReplay>,
            Option<&'static super::SplineTier>,
            Has<super::SplineDrowns>,
            // A server-moved body: its walk on its path is its block's.
            Option<&'static crate::net::UnitBody>,
            // The unit's mount animation (`0x73f660`, `0x724820`, `0x71e930`).
            Option<&'static crate::entities::mount::MountAnim>,
        ),
    ),
);

/// A mount host's movement view, read by its mount child.
type HostData = (
    Option<&'static Spline>,
    Option<&'static RemoteMotion>,
    Option<&'static MovementState>,
    Option<&'static UnitSpeeds>,
    Option<&'static FacingStep>,
    Has<crate::net::CreatureSwimming>,
    Option<&'static crate::net::UnitMoveModes>,
    // The rider's scale: the mount renders at the rider's scale times its own.
    &'static Transform,
    // Read only by the debug trace.
    Has<SelfPlayer>,
    Has<benilla_world::model_fade::DespawnFade>,
    // The rider's descriptor: its anim tier resolves the mount model's rows (`0x7176f0`).
    Option<&'static ObjectStore>,
    // The tier the rider's monster move set, over the descriptor's.
    Option<&'static super::SplineTier>,
    // The host's server-moved body.
    Option<&'static crate::net::UnitBody>,
);

/// The per-unit animation state machine: death overrides; otherwise Specials as bracketed loops,
/// one-shots over or instead of the base, and cross-faded gaits. A unit reads and writes only
/// itself and draws its own stream, so the units run on the compute pool, as 12340 splits its M2
/// animate list across two threads (`0x821a20`).
#[allow(clippy::type_complexity)]
pub(super) fn drive_animations(
    par_commands: ParallelCommands,
    // A fading model plays on with its object gone (`0x7823e6`): no driver picks for it.
    mut units: Query<UnitData, Without<benilla_world::model_fade::DespawnFade>>,
    // A mount child's movement view is its host's, fetched through `MountBody.host`.
    mount_hosts: Query<HostData>,
    mut swings: MessageReader<SwingMessage>,
    mut impacts: MessageReader<SwingImpact>,
    mut defenses: MessageReader<DefenseAnim>,
    mut slows: MessageReader<SwingSlowdown>,
    mut emotes: MessageReader<EmoteAnim>,
    mut spell_wounds: MessageReader<WoundAnim>,
    mut sheath_requests: MessageReader<SheathRequest>,
    mut sheath_swaps: MessageWriter<SheathSwapMessage>,
    anim_data: Option<Res<AnimData>>,
    net: Res<NetCommands>,
    // One tuple: this system is at Bevy's 16-SystemParam ceiling.
    aux: (
        // Its `Emotes.dbc` → `AnimID` column resolves the `UNIT_NPC_EMOTESTATE` idle.
        Option<Res<EmoteSounds>>,
        // Whether the latched loot target is one the self unit kneels at; false while cold.
        Option<Res<crate::ui_loot::LootKneel>>,
        // The key-bone cross-fade's clock: its retiring node is frozen, so it has no playback
        // clock of its own.
        Res<Time>,
        // Read for `DO_NOT_PLAY_WOUND_ANIM`; a missing cache reads as an unreceived template.
        Option<Res<crate::names::NameCache>>,
        MessageReader<BaseAnimRecompute>,
        // A rider's mount child, where a full-set request goes.
        Query<(&ObjectStore, &crate::entities::mount::MountChild)>,
        // The interact target, whose state emote is passed over when the row's `EmoteFlags` carry
        // `0x2000`, and the base re-picks its set and clear call (`0x51fdaf`, `0x518db0`).
        (
            Option<Res<crate::ui_session::InteractTarget>>,
            Option<Res<crate::net::GuidIndex>>,
            MessageReader<crate::ui_session::InteractCue>,
        ),
        // The units' sheath-swap messages, written after the parallel pass.
        Local<bevy::utils::Parallel<Vec<SheathSwapMessage>>>,
        // Server-pushed kits and their anims, for the stage-0 special idle latch.
        MessageReader<super::KitPush>,
        Option<Res<super::spell_visual::SpellVisuals>>,
        MessageReader<BaseRearm>,
        // A vehicle's record, for its flag `0x10000`.
        Option<Res<crate::vehicle::VehicleTables>>,
        // The player classes' sheath flag.
        Option<Res<crate::chr_classes::ChrClassTable>>,
    ),
    // The session seed each unit's own variation stream is cut from.
    session_rng: Res<benilla_assets::AnimRng>,
    // The last anim trace line per traced unit; the trace writes only on change.
    anim_trace_last: Local<Mutex<HashMap<Entity, String>>>,
) {
    let (
        emote_sounds,
        loot_kneel,
        time,
        names,
        mut recomputes,
        riders,
        interact,
        mut swaps,
        mut kit_pushes,
        visuals,
        mut rearms,
        vehicle_tables,
        classes,
    ) = aux;
    let dt = time.delta_secs();
    // This frame's one-shot plays per unit, replayed in the reference's call order (`PlaySeq`
    // stamps): a later call overwrites an earlier, and the combat fast path keys on what is playing
    // when each call runs.
    let mut pending: bevy::ecs::entity::EntityHashMap<Vec<(OneShotReq, u64)>> = default();
    // Wound flinches by victim, melee (`HitInfo & 0x2`) or spell (severity 0); the last wins, as a
    // re-trigger re-seeds the same secondary slot.
    let mut pending_wound: bevy::ecs::entity::EntityHashMap<WoundEdge> = default();
    for s in swings.read() {
        // `NO_ANIMATION` suppresses the swing animation only (`0x755130`).
        if s.hit_info & benilla_protocol::messages::hit_info::NO_ANIMATION == 0 {
            pending
                .entry(s.attacker)
                .or_default()
                .push((OneShotReq::Swing(s.hit_info), s.seq));
        }
    }
    // The flinch fires at the swing clip's impact keyframe, not at packet receive.
    for SwingImpact {
        swing: s,
        text_only,
        ..
    } in impacts.read()
    {
        if !text_only && s.hit_info & 0x2 != 0 {
            if let Some(victim) = s.victim {
                pending_wound.insert(victim, WoundEdge::Melee(s.hit_info));
            }
        }
    }
    for w in spell_wounds.read() {
        pending_wound.insert(w.entity, WoundEdge::Spell);
    }
    // Defense reactions (`$CPP`) by victim, last wins; resolved per unit, as the parry keys the
    // victim's own mainhand.
    let mut pending_defense: bevy::ecs::entity::EntityHashMap<u32> = default();
    for d in defenses.read() {
        pending_defense.insert(d.victim, d.victim_state);
    }
    // Whiff slow-downs: the attacker's in-flight swing drops to half speed.
    let mut pending_slow: bevy::ecs::entity::EntityHashSet = default();
    for s in slows.read() {
        pending_slow.insert(s.0);
    }
    // Ahead of the emotes: a cast kit's anim shares its cast edge's stamp and is the later call.
    for r in rearms.read() {
        pending
            .entry(r.entity)
            .or_default()
            .push((OneShotReq::Rearm, r.seq));
    }
    // A cast kit's latching play (`0x7453f2`, `0x73b38e`), by unit, last wins.
    let mut pending_cast_latch: bevy::ecs::entity::EntityHashMap<u16> = default();
    for e in emotes.read() {
        if e.play.latches() {
            pending_cast_latch.insert(e.entity, e.anim_id);
        }
        pending
            .entry(e.entity)
            .or_default()
            .push((OneShotReq::Emote(e.anim_id, e.via_player, e.play), e.seq));
    }
    // `None` until `AnimationData.dbc` loads; every lookup then resolves to itself.
    let catalog = anim_data.as_deref().map(|d| &d.0);
    // A mounted rider's full-set emotes go to the mount model; the rider keeps the request for its
    // own upper set and nowhere routes. The emote player's armed test runs once, on the rider,
    // ahead of that routing, so the forwarded copy carries none.
    let mut to_mount: Vec<(Entity, (OneShotReq, u64))> = Vec::new();
    for (rider, reqs) in pending.iter() {
        let Ok((store, child)) = riders.get(*rider) else {
            continue;
        };
        if store.0.unit_mount_display_id() == 0 {
            continue;
        }
        for &(req, seq) in reqs {
            let OneShotReq::Emote(id, via_player, play) = req else {
                continue;
            };
            let behavior = units
                .get(*rider)
                .map_or(id, |u| routed_behavior(u.1, id, catalog));
            if !route_mounted(behavior).mount {
                continue;
            }
            let armed = via_player
                .then(|| units.get(*rider).ok())
                .flatten()
                .and_then(|u| armed_id(u.4, u.2, u.3, u.1));
            if armed != Some(id) {
                to_mount.push((child.0, (OneShotReq::Emote(id, false, play), seq)));
            }
        }
    }
    for (child, req) in to_mount {
        pending.entry(child).or_default().push(req);
    }
    let (interact, index, mut cues) = interact;
    let entity_of = |guid: u64| index.as_deref().and_then(|i| i.0.get(&guid).copied());
    let interact = interact.as_deref().and_then(|t| t.0).and_then(entity_of);
    let repicks: bevy::ecs::entity::EntityHashSet = cues
        .read()
        .filter_map(|c| match *c {
            crate::ui_session::InteractCue::RePick(guid) => entity_of(guid),
            _ => None,
        })
        .collect();
    // In `PlaySeq` order.
    for reqs in pending.values_mut() {
        reqs.sort_by_key(|&(_, seq)| seq);
    }
    // Stage-2 base recomputes by unit, last wins: of two in a frame the second's verdict stands.
    let mut pending_recompute: bevy::ecs::entity::EntityHashMap<(u16, AnimPlayFlags)> = default();
    for r in recomputes.read() {
        pending_recompute.insert(r.entity, (r.anim_id, r.play));
    }
    // A stage-0 kit with an anim latches it as the special idle after its play (`0x73b38e`, flag
    // `0x80`); stage 1 never does. The last push of the frame wins.
    let mut pending_latch: bevy::ecs::entity::EntityHashMap<u16> = default();
    for p in kit_pushes.read().filter(|p| p.stage == 0) {
        if let Some(anim) = visuals
            .as_deref()
            .and_then(|v| v.0.kit(p.kit_id))
            .and_then(|k| k.anim_id)
        {
            pending_latch.insert(p.entity, anim);
        }
    }
    // Sheath requests by unit; the last sheath-state set wins.
    let mut pending_sheath: bevy::ecs::entity::EntityHashMap<SheathRequest> = default();
    for r in sheath_requests.read() {
        pending_sheath.insert(r.entity, *r);
    }
    // `WOW_ANIM_COST=1` counts the frame's resting rows, the ones an input memo could skip; no skip
    // is taken, as a parked rig's wake pose still needs the right clip armed.
    let anim_cost = anim_cost_enabled();
    let (cost_rows, cost_resting) = (AtomicU32::new(0), AtomicU32::new(0));
    let cx = UnitCx {
        mount_hosts: &mount_hosts,
        pending: &pending,
        pending_wound: &pending_wound,
        pending_defense: &pending_defense,
        pending_slow: &pending_slow,
        pending_recompute: &pending_recompute,
        pending_sheath: &pending_sheath,
        pending_latch: &pending_latch,
        pending_cast_latch: &pending_cast_latch,
        vehicle_tables: vehicle_tables.as_deref(),
        classes: classes.as_deref(),
        catalog,
        net: &net,
        emote_sounds: emote_sounds.as_deref(),
        loot_kneel: loot_kneel.as_deref(),
        names: names.as_deref(),
        interact,
        repicks: &repicks,
        session_rng: &session_rng,
        dt,
        anim_cost,
        cost_rows: &cost_rows,
        cost_resting: &cost_resting,
        anim_trace_last: &anim_trace_last,
    };
    units.par_iter_mut().for_each(|item| {
        par_commands.command_scope(|mut commands| {
            drive_unit(&cx, &mut commands, &mut swaps.borrow_local_mut(), item);
        });
    });
    sheath_swaps.write_batch(swaps.drain());
    let (cost_rows, cost_resting) = (cost_rows.into_inner(), cost_resting.into_inner());
    if anim_cost && cost_rows > 0 {
        static FRAME: AtomicU32 = AtomicU32::new(0);
        // About once a second at 60 fps.
        if FRAME.fetch_add(1, Ordering::Relaxed).is_multiple_of(64) {
            eprintln!("[anim-cost] rows={cost_rows} resting={cost_resting}");
        }
    }
}

/// The frame's shared inputs to [`drive_unit`], read-only across the parallel pass.
struct UnitCx<'a, 'w, 's> {
    mount_hosts: &'a Query<'w, 's, HostData>,
    pending: &'a EntityHashMap<Vec<(OneShotReq, u64)>>,
    pending_wound: &'a EntityHashMap<WoundEdge>,
    pending_defense: &'a EntityHashMap<u32>,
    pending_slow: &'a EntityHashSet,
    pending_recompute: &'a EntityHashMap<(u16, AnimPlayFlags)>,
    pending_sheath: &'a EntityHashMap<SheathRequest>,
    pending_latch: &'a EntityHashMap<u16>,
    pending_cast_latch: &'a EntityHashMap<u16>,
    vehicle_tables: Option<&'a crate::vehicle::VehicleTables>,
    classes: Option<&'a crate::chr_classes::ChrClassTable>,
    catalog: Option<&'a AnimDataCatalog>,
    net: &'a NetCommands,
    emote_sounds: Option<&'a EmoteSounds>,
    loot_kneel: Option<&'a crate::ui_loot::LootKneel>,
    names: Option<&'a crate::names::NameCache>,
    /// The interact target's unit.
    interact: Option<Entity>,
    /// The units whose base the interact target's set or clear re-picked this frame.
    repicks: &'a bevy::ecs::entity::EntityHashSet,
    session_rng: &'a benilla_assets::AnimRng,
    dt: f32,
    anim_cost: bool,
    cost_rows: &'a AtomicU32,
    cost_resting: &'a AtomicU32,
    anim_trace_last: &'a Mutex<HashMap<Entity, String>>,
}

/// The `fct` trace's line for a CREATE_OBJECT2 creature's first pass.
fn trace_spawn_seed(entity: Entity, what: &str) {
    if benilla_assets::trace::enabled_for("fct") {
        benilla_assets::trace::line("fct", &format!("anim spawn seed unit={entity} {what}"));
    }
}

/// One unit's frame of [`drive_animations`], in the reference's phase order.
fn drive_unit(
    cx: &UnitCx,
    commands: &mut Commands,
    swaps: &mut Vec<SheathSwapMessage>,
    item: QueryItem<'_, '_, UnitData>,
) {
    let UnitCx {
        mount_hosts,
        pending,
        pending_wound,
        pending_defense,
        pending_slow,
        pending_recompute,
        pending_sheath,
        pending_latch,
        pending_cast_latch,
        vehicle_tables,
        classes,
        catalog,
        net,
        emote_sounds,
        loot_kneel,
        names,
        interact,
        repicks,
        session_rng,
        dt,
        anim_cost,
        cost_rows,
        cost_resting,
        anim_trace_last,
    } = *cx;
    let (
        entity,
        anims,
        mut player,
        mut tr,
        mut drv,
        secondaries,
        spline,
        remote,
        movement,
        speeds,
        store,
        wielded,
        cast_hold,
        facing_step,
        (
            engaged,
            auto_repeat,
            is_self,
            mount_body,
            creature_swimming,
            nock_latched,
            transform,
            move_modes,
            aura_nodes,
            mut unit_rng,
            (seat_pose, seat_loop, vehicle),
            fresh_spawn,
            anim_effects,
            kit_fx,
            (swap_replay, spline_tier, spline_drowns, body, mount_anim),
        ),
    ) = item;
    let mount_anim = mount_anim.map_or(select::MOUNT, |m| m.0);
    drv.flinch = None;
    // A mount fades with its host, so it plays on with it too.
    if mount_body.is_some_and(|mb| mount_hosts.get(mb.host).is_ok_and(|host| host.9)) {
        return;
    }
    let rng = unit_rng
        .bypass_change_detection()
        .stream(session_rng, entity);
    // A mount child drives from its host's movement view, so it plays the locomotion the
    // rider suppresses; a vanished host reads as stationary. `ridden_by_self` feeds only the
    // trace, never `is_self`: the sheath reconcile and wire echoes mean the player's own unit.
    let (
        spline,
        remote,
        movement,
        speeds,
        facing_step,
        creature_swimming,
        move_modes,
        host_scale,
        ridden_by_self,
        anim_tier,
        body,
    ) = match mount_body {
        // The mount model resolves on the rider's tier, the unit's own (`0x7176f0`): a fly-tier
        // rider's drake asks for FlyStand. Deviation: the reference resolves the request on the
        // rider's own model first and hands that result to the mount's resolve; this resolves once,
        // on the mount, which differs only where the rider's model folds the request elsewhere.
        Some(mb) => match mount_hosts.get(mb.host) {
            Ok((s, r, m, sp, f, sw, md, t, host_self, _, host_store, host_tier, host_body)) => (
                s,
                r,
                m,
                sp,
                f,
                sw,
                md,
                t.scale.x,
                host_self,
                super::SplineTier::effective(
                    host_tier,
                    host_store.map_or(0, |s| s.0.unit_anim_tier()),
                ),
                host_body,
            ),
            Err(_) => (
                None, None, None, None, None, false, None, 1.0, false, 0, None,
            ),
        },
        None => (
            spline,
            remote,
            movement,
            speeds,
            facing_step,
            creature_swimming,
            move_modes,
            1.0,
            false,
            super::SplineTier::effective(spline_tier, store.map_or(0, |s| s.0.unit_anim_tier())),
            body,
        ),
    };
    // The rate divisor's `|modelScale|`: a mount child's display column composes under the rider's
    // scale.
    let model_scale = transform.scale.x * host_scale;
    // `WOW_ANIM_TRACE_ALL=1` traces every unit, each line led by its entity.
    let trace_all = anim_trace_all();
    let traced = is_self || ridden_by_self || trace_all;
    // Borrowed unless tracing every unit: this runs per unit per frame.
    let subject: std::borrow::Cow<'static, str> = match (trace_all, mount_body.is_some()) {
        (true, true) => format!("{entity} mount ").into(),
        (true, false) => format!("{entity} ").into(),
        (false, true) => "mount ".into(),
        (false, false) => "".into(),
    };
    let walk = speeds.map_or(DEFAULT_WALK_SPEED, |s| s.0.walk);
    // Dead is zero health or `UNIT_DYNFLAG_DEAD`: the flag's watcher plays Death and holds it, the
    // pair the death handler runs, so a feign lies down and stands when the flag clears. Absent
    // health reads as zero: a create block omits zero fields, so a corpse streams in with no
    // HEALTH.
    let store_dead = store.is_some_and(|s| s.0.unit_reads_dead());
    // A live kit effect whose anim is dead or dying reads the unit dead too (`0x71f591`), as does
    // the state kit arming one this frame.
    let dying_kits: Vec<super::KitAnim> = anim_effects
        .into_iter()
        .flat_map(|s| s.0.iter().map(|e| e.anim))
        .chain(kit_fx.into_iter().flat_map(|f| f.kit_anims()))
        .filter(|k| select::is_dead_or_dying(k.anim_id, catalog))
        .collect();
    let dying_recompute = pending_recompute
        .get(&entity)
        .copied()
        .filter(|&(id, _)| select::is_dead_or_dying(id, catalog));
    let dead = store_dead || !dying_kits.is_empty() || dying_recompute.is_some();
    // The first qualifying anim-kit effect overrides the base pick (`0x71e400`): newest first.
    let kit_override = anim_effects.and_then(|e| e.override_anim());
    if drv.dead != dead {
        drv.dead = dead;
    }
    if !store_dead {
        drv.death = None;
    }
    // A display swap's carry-over is read once, by the rebuilt driver's first pass.
    let swap_replay = swap_replay.copied();
    if swap_replay.is_some() {
        commands.entity(entity).remove::<super::SwapReplay>();
    }
    // `UNIT_FIELD_MOUNTDISPLAYID` is the one mounted signal; a mount child has no store, so it
    // never reads as mounted.
    let mount_display = store.map_or(0, |s| s.0.unit_mount_display_id());
    let mounted = mount_display != 0;
    // The live anim-kit override's anim as every base play requests it (`0x7385c0` through
    // `0x71e400`, `0x71e4e1`).
    let override_id = play::kit_override_id(kit_override, mounted, anim_tier, anims, catalog);
    let override_raw = play::kit_override_raw(kit_override, mounted);
    // Latched before the death override so an early return still consumes the edge: a unit
    // that mounts and dies in one frame must not arm Mount over Death later.
    let mount_edge = std::mem::replace(&mut drv.mount_display, mount_display) != mount_display;
    // Nothing chosen yet: a corpse streamed in settles on its end pose.
    let first = drv.gait.is_none() && drv.mode == Mode::Gait;
    let path = body.and_then(crate::net::path_gait);
    let mut mv = unify(
        movement,
        remote,
        spline,
        path,
        creature_swimming,
        move_modes,
    );
    // A unit without a controller poses from its `UNIT_FIELD_BYTES_1` stand-state byte; our own
    // avatar's controller overlays its in-flight request.
    if movement.is_none() {
        mv.stand_state = store.map_or(0, |s| s.0.unit_stand_state());
    }
    // No sit/sleep/kneel pose holds in the saddle (the standState leg's `[+0xdc]==0` gate).
    if mounted {
        mv.stand_state = 0;
    }
    // A live passenger holds its seat state's anims (`0x7385c0`), out of any stand state.
    // A vehicle's whole-model seat ride loop holds its base as a passenger's ride loop does.
    let seat = seat_pose
        .copied()
        .or_else(|| {
            seat_loop
                .and_then(crate::vehicle::VehicleSeatLoop::active_anim)
                .map(|anim| crate::vehicle::SeatPose {
                    lower: [None, Some(anim)],
                    ..Default::default()
                })
        })
        .filter(|_| !dead);
    if seat.is_some() {
        mv.stand_state = 0;
    }
    if seat != drv.seat {
        // A new seat state clears the start flags and resets a seat-upper start overlay
        // (`0x7489c0`). An exit leaving its anims owes its end while alive (`0x7489c0`,
        // `0x74b9c0`): played landed or under the seat's forcing flag, a run's JumpEnd as
        // JumpLandRun; falling, swimming or flying it leaves the base to the fall or swim.
        if drv
            .overlay
            .is_some_and(|ov| !ov.looping && drv.seat.and_then(|s| s.upper[0]) == Some(ov.id))
        {
            retire_overlay(&mut drv, &mut player, ONESHOT_RELEASE_FADE);
        }
        drv.seat_end = match (seat, drv.seat) {
            (None, Some(last)) if !dead => {
                let afloat = mv
                    .flags
                    .intersects(move_flags::FALLING | move_flags::SWIMMING | move_flags::FLYING);
                last.end.filter(|_| last.end_forced || !afloat).map(|e| {
                    // JumpEnd 39 and JumpLandRun 187.
                    if e == 39 && mv.flags.intersects(move_flags::ANY_MOVE) {
                        187
                    } else {
                        e
                    }
                })
            }
            _ => None,
        };
        drv.seat = seat;
        drv.seat_lower_spent = false;
        drv.seat_upper_spent = false;
    }
    let seat_tier = |id: u16| match catalog.filter(|_| anim_tier != 0) {
        Some(cat) => anims.resolve_tier(id, anim_tier, cat),
        None => id,
    };
    // An exit's end is a single base play (`0x74b9c0`), so any mode or movement-flag change
    // supersedes it rather than replaying it after.
    if let Some(end) = drv.seat_end {
        let end_id = seat_tier(end);
        if drv.mode != Mode::Gait || (drv.gait == Some(end_id) && mv.flags != drv.gait_flags) {
            drv.seat_end = None;
            if drv.gait == Some(end_id) {
                drv.gait = None;
            }
        }
    }
    // The base's seat anim: the start until it plays out, then the loop (`0x747b20`); an exit's
    // end once, after.
    let lower_start = seat
        .and_then(|s| s.lower[0])
        .filter(|_| !drv.seat_lower_spent);
    if let Some(start) = lower_start.or(drv.seat_end) {
        let start_id = seat_tier(start);
        // Only a clip the model lacks altogether is spent at once; a resolved clip (including a
        // looping fallback) plays once until its end (`0x7484e0`).
        let missing = anims.find(resolved(anims, start_id, catalog).id).is_none();
        if missing
            || drv.gait == Some(start_id) && oneshot_finished(&player, anims, start_id, catalog)
        {
            if lower_start.is_some() {
                drv.seat_lower_spent = true;
            } else {
                drv.seat_end = None;
            }
            drv.gait = None;
        }
    }
    let seat_once = seat
        .and_then(|s| s.lower[0])
        .filter(|_| !drv.seat_lower_spent)
        .or(drv.seat_end.filter(|_| seat.is_none()));
    let seat_pose = seat_once.or_else(|| seat.and_then(|s| s.lower[1]));
    let seat_once = seat_once.map(seat_tier);
    // The creep vis flag off the unit's own descriptor (`[[unit+0x110]+0x213] & 2`), never
    // predicted: the crouch lands with the server's aura.
    mv.stealthed = store.is_some_and(|s| s.0.unit_is_stealthed());
    let moving = mv.flags.intersects(move_flags::ANY_MOVE);
    let falling = mv.flags.intersects(move_flags::FALLING);
    let last_fall = std::mem::replace(&mut drv.fall, mv.fall);
    // Resting: Gait mode, nothing in flight or pending, grounded and still.
    if anim_cost {
        cost_rows.fetch_add(1, Ordering::Relaxed);
        if drv.mode == Mode::Gait
            && drv.overlay.is_none()
            && drv.overlay_fade.is_none()
            && drv.wound.is_none()
            && drv.sheath_swap.is_none()
            && !first
            && !mount_edge
            && cast_hold.is_none()
            && !moving
            && !falling
            && last_fall.is_none()
            && !pending.contains_key(&entity)
            && !pending_wound.contains_key(&entity)
            && !pending_defense.contains_key(&entity)
            && !pending_slow.contains(&entity)
            && !pending_sheath.contains_key(&entity)
        {
            cost_resting.fetch_add(1, Ordering::Relaxed);
        }
    }
    // The airborne freeze: keep the current clip iff `FALLING && (FALLING_FAR || vz ≠ 0)`; a
    // walk-off's first vz == 0 substep may re-pick. It also gates the deferred-cache consumer: a
    // parked clip never plays mid-air.
    let airborne_frozen =
        falling && (mv.flags.intersects(move_flags::FALLING_FAR) || mv.vertical_speed != 0.0);
    // A stationary unit easing its yaw reads as turning, so it shuffles, and each return to Stand
    // re-rolls the fidget. Gated like the reference's shuffle: no combat or cast. A positive step
    // is counterclockwise, turning left.
    if let Some(step) = facing_step.filter(|_| !moving && !engaged && cast_hold.is_none()) {
        mv.flags |= if step.0 > 0.0 {
            move_flags::LEFT
        } else {
            move_flags::RIGHT
        };
    }
    // Whether a looping base arm may roll its variation (`variationIdx = −1`) or takes the
    // head, decided from the outgoing armed id before this frame's transitions. A stun does
    // not gate it: no `UNIT_FLAG_STUNNED` reader touches animation selection.
    let outgoing = drv.active_anim().unwrap_or(STAND);
    let relaxed = !select::arm_forces_head(engaged, cast_hold.is_some(), outgoing);

    wound_upkeep(entity, &mut drv, &mut player);

    // The stand-state seed lasts one pass (`0x73acf1`), this one: `0x740068` seeds the previous
    // stand state past the last so the first pick enters the pose.
    if fresh_spawn {
        commands.entity(entity).remove::<crate::net::FreshSpawn>();
        drv.anim_stand_state = 10;
    }

    // The creature template's `type_flags`, keyed by `OBJECT_FIELD_ENTRY`; 0 when not received.
    let type_flags = store
        .and_then(|s| s.0.object_entry())
        .zip(names)
        .and_then(|(entry, n)| n.creature_record(entry))
        .map_or(0, |r| r.type_flags);
    let gate = SheathGate {
        catalog,
        wielded,
        class_flags: class_flags(store, classes),
        never_sheathe: !is_self && type_flags & NEVER_SHEATHE != 0,
    };
    // Death overrides every state: the dead pose, armed on an edge and held.
    if dead {
        // `0x73f088`-`0x73f0ba`: a drawn weapon stows for any stand state but 0 or 2 through the
        // setter `0x736d30`, whose `0x736dd4`-`0x736deb` refuses a type-flagged creature; the
        // local player's posture path already covers its own.
        if !is_self
            && drv.anim_stand_state != mv.stand_state
            && mv.stand_state != 0
            && mv.stand_state != 2
            && drv.sheath_cur.unwrap_or(0) != 0
        {
            let _ = set_sheath(&mut drv, 0, mounted, is_self, gate, net);
        }
        let tier = anim_tier;
        let torso = drv.gait;
        let falling = mv.flags.intersects(move_flags::FALLING);
        // A server path's drop reads as a fall here (docs/DEVIATIONS.md, "Falling path"), but the
        // word the fall bit is armed from has no FALLING on one (`0x98838a`).
        let on_fall_path = movement.is_none()
            && remote.is_none()
            && spline.is_some_and(|s| s.fall_from.is_some() && s.deck.is_none());
        let word = if on_fall_path {
            mv.flags & !move_flags::FALLING
        } else {
            mv.flags
        };
        let lying = torso.is_some_and(|g| g == DEATH || select::is_dead_or_dying(g, catalog));
        // The pick's own pose past the raw kit, on the model holding DeathStart as its tier asks
        // for it (`0x71dfc0`).
        let pose_after = |torso: Option<u16>| {
            let death_start = match catalog.filter(|_| tier != 0) {
                Some(cat) => anims.resolve_tier(select::DEATH_START, tier, cat),
                None => select::DEATH_START,
            };
            let has_death_start = anims.owns(death_start);
            select::choose_death_pose(mv.flags, torso, has_death_start, catalog)
        };
        // A witnessed death's next clip, `(id, play flags)`: once this one ends, or on landing. A
        // dying kit names the pose itself, but for the impact.
        let landed = drv.death.filter(|run| run.falling && !falling);
        let follow = if landed.is_some_and(|run| run.falls) {
            // With the fall bit set a landing plays the impact at once (`0x73d300`).
            Some((select::DEATH_END, AnimPlayFlags::default()))
        } else {
            drv.death
                .filter(|_| dying_kits.is_empty() && dying_recompute.is_none())
                .zip(torso)
                .and_then(|(run, torso)| {
                    // Without it a path's end re-picks the base, as its motion bit drops
                    // (`0x73d33f`-`0x73d34d`).
                    let pose = landed
                        .filter(|run| run.path)
                        .and_then(|_| pose_after(Some(torso)));
                    if let Some(pose) = pose {
                        return Some((pose, AnimPlayFlags::default()));
                    }
                    let clip = player.animation(tr.get_main_animation()?)?;
                    // A looping clip ends each time round, and asking for it again changes nothing.
                    let ended = clip.is_finished() || clip.completions() > 0;
                    let next =
                        select::death_follow(select::behavior_of(torso, catalog), run.falls)?;
                    // Dead and Drowned are asked for as they are, off the tier (`0x73b74a`,
                    // `0x73b79c`).
                    let play = match next {
                        6 | 132 => AnimPlayFlags(AnimPlayFlags::NO_TIER),
                        _ => AnimPlayFlags::default(),
                    };
                    (ended && (next != torso || clip.is_finished())).then_some((next, play))
                })
        };
        // (id, play flags, from its start)
        let arm: Option<(u16, AnimPlayFlags, bool)> =
            if let Some(b) = swap_replay.and_then(|r| r.restart) {
                // A swap under half through a dying anim replays it from its start (`0x73e496`).
                Some((b, AnimPlayFlags::default(), true))
            } else if let Some(raw) = select::raw_death_kit(&dying_kits) {
                // The first dying kit flagged `0x4` names the pose, raw (`0x724185`).
                let play = dying_recompute.map_or(0, |(_, p)| p.0) | AnimPlayFlags::RAW;
                (torso != Some(raw)).then_some((raw, AnimPlayFlags(play), false))
            } else if let Some((id, play)) = dying_recompute.filter(|&(id, _)| torso != Some(id)) {
                // A state kit's dead or dying anim plays, then the pick re-chooses (`0x73b33e`).
                Some((pose_after(Some(id)).unwrap_or(id), play, false))
            } else if let Some((id, play)) = follow {
                Some((id, play, false))
            } else if lying {
                None
            } else if store_dead {
                // A witnessed death runs the death play (`0x73af80`); a unit streamed in dead
                // settles on Death.
                let id = if first {
                    DEATH
                } else {
                    select::death_play(mv.flags, spline_drowns)
                };
                Some((id, AnimPlayFlags::default(), false))
            } else {
                pose_after(torso).map(|id| (id, AnimPlayFlags::default(), false))
            };
        if let Some((id, mut play, restart)) = arm {
            // The rebuilt model replays its pose with the dying kits' flags (`0x73e7e7`).
            if swap_replay.is_some() && !restart {
                play.0 |= select::replay_flags(&dying_kits).0;
            }
            debug!(
                "death pose: unit {entity} arms {id} (play {:#x}) — {}{}",
                play.0,
                if store.is_some_and(|s| s.0.unit_is_dead()) {
                    "killed"
                } else if store_dead {
                    "feign (UNIT_DYNFLAG_DEAD, health intact)"
                } else {
                    "a dying kit"
                },
                if first { ", streamed in dead" } else { "" }
            );
            // The unit's anim tier resolves the id unless the play skips it (`0x73875f`).
            let played = match catalog.filter(|_| tier != 0 && play.tier_resolve()) {
                Some(cat) => anims.resolve_tier(id, tier, cat),
                None => id,
            };
            // The fallback walk and its direction mode run on a raw id too (`0x832bb7`).
            let dir = resolved(anims, played, catalog);
            let follows = follow.is_some_and(|(next, _)| next == id);
            let behavior = select::behavior_of(id, catalog);
            let main = tr
                .get_main_animation()
                .and_then(|n| anims.clips.iter().find(|c| c.node == n));
            // A follow held at the end of the clip already resting there moves nothing: replaying
            // it would fire that clip's event keys again.
            let rests = follows
                && dir.dir_flags == 3
                && main.is_some_and(|c| {
                    let done = player.animation(c.node).is_some_and(|a| a.is_finished());
                    c.anim_id == dir.id && done
                });
            let clip = anims.find(dir.id).or_else(|| anims.find(STAND));
            if let Some(c) = clip.filter(|_| !rests) {
                // A witnessed death rolls its variation; a streamed-in corpse takes the head.
                let settle = first && !restart;
                // A pose after a dead or dying anim keeps its variation (`0x738850`-`0x738884`,
                // `0x73ba18`-`0x73ba27`), rolled only where the model has none of that index.
                let kept = main
                    .filter(|_| lying && select::keeps_death_variation(behavior))
                    .and_then(|old| {
                        let of = |id| anims.clips.iter().filter(move |c| c.anim_id == id);
                        let variation = of(old.anim_id).position(|c| c.node == old.node)?;
                        of(c.anim_id).nth(variation)
                    });
                let c = match kept {
                    _ if settle => c,
                    Some(kept) => kept,
                    None => anims.pick_variation(c.anim_id, rng.draw()).unwrap_or(c),
                };
                let active = tr.play(&mut player, c.node, Duration::from_secs_f32(c.blend_time));
                if c.looping {
                    active.repeat();
                }
                if dir.dir_flags != 0 && dir.id == c.anim_id {
                    dir.apply(active, 1.0, c.duration);
                }
                // Streamed in dead: settled at the play's end, not replayed; a held mode is already.
                if settle && !c.looping && dir.dir_flags == 0 {
                    active.seek_to(c.duration);
                } else if settle && dir.dir_flags == 1 {
                    active.seek_to(0.0);
                }
            }
            // A blended bone-0 arm overwrites bone 0's secondary slot, evicting a full-body wound;
            // a dead or dying play unsets the key bone's primary and secondary (`0x7391f0`,
            // `0x739312`): the upper overlay, its release fade and a masked wound.
            unset_key_bone(&mut drv, &mut player);
            if let Some(wd) = drv.wound.take() {
                player.stop(wd.node);
            }
            drv.mode = Mode::Gait;
            drv.gait = Some(id);
            drv.deferred = None; // a normal arm clears the cache

            // Only a witnessed death runs on. The pose a clip's end arms (DeathEndHold, Dead,
            // Drowned) goes past the arm that writes the fall bit (`0x73ba36`-`0x73ba3c`).
            let held = drv
                .death
                .filter(|_| follows && matches!(behavior, 6 | 132 | 472));
            drv.death = (store_dead && (restart || !first)).then(|| DeathRun {
                falls: held.map_or_else(
                    || select::arms_death_fall(behavior, tier, word),
                    |run| run.falls,
                ),
                falling,
                path: on_fall_path,
            });
            if traced && benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "anim",
                    &format!(
                        "{subject}death arm {id} base={} falls={} tier={tier} flags={word:08x}",
                        tr.get_main_animation()
                            .and_then(|n| anims.clips.iter().find(|c| c.node == n))
                            .map_or(0, |c| c.anim_id),
                        drv.death.is_some_and(|run| run.falls),
                    ),
                );
            }
        }
        if let Some(run) = &mut drv.death {
            run.falling = falling;
            run.path = on_fall_path;
        }
        // The stand-state handler runs for a dead unit too (`0x73f060`, `0x73f1be`).
        drv.anim_stand_state = mv.stand_state;
        return;
    }
    // A swap mid-fall plays the old torso anim again on the rebuilt model (`0x73e765`), which the
    // airborne freeze then holds.
    if let Some(id) = swap_replay
        .and_then(|r| r.torso)
        .filter(|_| first && airborne_frozen)
    {
        let dir = resolved(anims, id, catalog);
        if let Some(c) = anims.find(dir.id) {
            let active = tr.play(&mut player, c.node, Duration::from_secs_f32(c.blend_time));
            if c.looping {
                active.repeat();
            }
            apply_direction(&mut player, c, dir, 1.0);
            drv.gait = Some(id);
            drv.gait_flags = mv.flags;
        }
    }

    // The mount transition arms bone 0's primary through op4: the build plays the unit's mount
    // animation (`0x73d5d0`) with a cross-fade, the teardown plays 0 Stand without one. Last writer
    // wins, so it displaces a full-body one-shot mid-clip (the mount summon's SpellCastOmni, armed
    // while still unmounted). The key-bone overlay rides it untouched; while mounted re-pins the
    // mount animation on every play, rendered by the gait pin.
    if mount_edge {
        if matches!(drv.mode, Mode::Swing { .. }) {
            drv.mode = Mode::Gait;
        }
        if mounted {
            // Only the build blends, and a blended arm snapshots into the secondary, evicting a
            // full-body wound; the teardown skips that copy.
            if let Some(wd) = drv.wound.take_if(|wd| !wd.masked) {
                player.stop(wd.node);
            }
        } else {
            // The teardown cuts to Stand: it pushes crossFade 0 where the build pushes 1. The gait
            // re-pick that follows, a base recompute with no id, blends normally, from Stand.
            play::cut_loop(
                &mut tr,
                &mut player,
                anims,
                STAND,
                catalog,
                rng,
                &mut drv.loop_window,
            );
        }
        // Force a fresh pick even for an unchanged id: bone 0 may still hold the displaced
        // one-shot's node.
        drv.gait = None;
        drv.deferred = None; // a normal arm clears the fast-path cache
    }

    // The loot kneel: self reads `LootKneel`, the open-session latch folded with the target-class
    // filter (which refuses a fishing bobber); a remote reads `UNIT_FLAG_LOOTING` (0x400) set with
    // `0x10000000` clear. Never mounted (`[+0xdc]==0`); any direction bit (`[+0x7cc]&0xf`) outranks
    // it, so a stationary swimmer kneels mid-tread.
    let looting = !mounted
        && !mv.flags.intersects(move_flags::ANY_MOVE)
        && if is_self {
            loot_kneel.as_ref().is_some_and(|k| k.0)
        } else {
            store.is_some_and(|s| {
                let f = s.0.unit_flags();
                f & select::UNIT_FLAG_LOOTING != 0 && f & select::UNIT_FLAG_LOOT_SUPPRESS == 0
            })
        };

    // No Special claims a mounted rider: the jump arc plays on the mount child.
    let special = if mounted { None } else { current_special(&mv) };
    match last_fall {
        // A jump that landed and left the ground again between frames plays JumpStart anew: the
        // jump event plays it whatever plays (`0x73ed7b`).
        Some(FallStart::Jump(_)) if special == Some(Special::Jump) && mv.fall != last_fall => {
            match &mut drv.mode {
                Mode::Entering(Special::Jump) | Mode::Looping(Special::Jump) => {
                    drv.mode = Mode::Gait;
                }
                Mode::Swing { under, .. } if *under == Some(Special::Jump) => *under = None,
                _ => {}
            }
            drv.last_special = None;
        }
        // A fall that started with a speed lands in the pick with no jump before it (`0x73d320`).
        Some(FallStart::Speed)
            if mv.fall.is_none() && special.is_none() && !mounted && drv.mode == Mode::Gait =>
        {
            drv.mode = Mode::Looping(Special::Fall);
        }
        _ => {}
    }
    // The chain calls loot before standState, after the airborne freeze: a looting unit kneels
    // rather than sits, but still jumps.
    let special = special.filter(|s| !(looting && matches!(s, select::Special::Pose(_))));

    // ── Sheath state: the committed cache (`[+0xd40]`), not the descriptor byte, adopting the byte
    // whenever it changes. Every sheath-state set snaps except the manual toggle's, whose ceremony
    // carries the draw/stow sound.
    // A toggle since the last update left from the state it set off.
    let sheath_frame_start = drv.sheath_animate_from.or(drv.sheath_cur);
    let sheath_byte = store.and_then(|s| s.0.unit_sheath_state()).unwrap_or(0);
    // The unit is built on the byte (`0x73fa02`); a later change goes through the setter with
    // no-send 1 (`0x737b05`), for our own unit only while it holds the byte's old state
    // (`0x737ae9`): the echo of an older ask leaves a newer third state alone.
    let cur = drv.sheath_cur.unwrap_or(0);
    if drv.sheath_cur.is_none() {
        drv.commit_sheath(sheath_byte);
    } else if drv.sheath_byte != Some(sheath_byte) && (!is_self || drv.sheath_byte == Some(cur)) {
        if let Some(state) = gate.admit(drv.sheath_anim(), cur, sheath_byte, true) {
            drv.commit_sheath(state);
        }
    }
    drv.sheath_byte = Some(sheath_byte);
    // The setter: a no-op when unchanged (`newState == CUR`), else commit and volunteer
    // `CMSG_SETSHEATHED` for the local player, a snap.
    if let Some(req) = pending_sheath.get(&entity) {
        if let Some(cur) = set_sheath(&mut drv, req.state, mounted, is_self, gate, net) {
            debug!(
                "sheath: unit {entity} {cur} -> {:?} (request {})",
                drv.sheath_cur, req.state
            );
        }
    }
    // The manual toggle's draw/stow, set in its call: per-arm masked overlays by each item's stow
    // family (hip 90, back 89), as the setter's animate starts them (`0x736b60`).
    if let Some(old) = drv.take_sheath_animate() {
        let new = drv.sheath_cur.unwrap_or(0);
        debug!("sheath: unit {entity} {old} -> {new} (toggle)");
        start_sheath_ceremony(
            commands,
            entity,
            &mut drv,
            &mut player,
            anims,
            wielded,
            old,
            new,
            catalog,
        );
    }
    // Ceremony upkeep: each arm's weapon moves at its clip's `$SHL`/`$SHR` event, and a finished
    // stow runs phase 2, the on-finish draw.
    let sheath_now = drv.sheath_cur.unwrap_or(0);
    advance_sheath_ceremony(
        commands,
        entity,
        &mut drv,
        &mut player,
        anims,
        wielded,
        sheath_now,
        catalog,
        swaps,
    );

    // A vehicle whose record carries `0x10000` ranks its cast over its movement while its precast
    // anim holds or a cast kit's anim is latched (`0x756f40`): nothing splits onto the torso
    // (`0x723e30`), and the base re-pick offers only that cast (`0x724500`). A seat's pose, which
    // the reference picks ahead of it, keeps the ordinary rules.
    let cast_outranks = !mounted
        && mount_body.is_none()
        && drv.seat.is_none()
        && vehicle
            .zip(vehicle_tables)
            .and_then(|(v, t)| t.vehicle(v.id))
            .is_some_and(|r| r.cast_outranks_movement());
    let precast = holds_precast(cast_hold, store);
    // Read ahead of this frame's plays, as a latch follows its own play (`0x73b38e`).
    let unsplit = cast_outranks && (precast || drv.special_idle.is_some());

    // The split test's inputs. A facing ease ([`FacingStep`]) stands for the turn latch, which the
    // reference sets out of movement and at stand state 0.
    let split = select::SplitState {
        flags: mv.flags,
        stand_state: mv.stand_state,
        turn_latch: facing_step.is_some()
            && !mv.flags.intersects(move_flags::TURN_LATCH_VOID)
            && mv.stand_state == 0,
        falling: airborne_frozen,
        cast_anim: cast_hold.is_some(),
        channeling: store.is_some_and(|s| s.0.unit_channel_spell() != 0),
        attacking: engaged,
        seated_lower: seat.is_some_and(|p| p.seated_lower),
    };
    // ── This frame's one-shots, each routed per play from live state (`route_oneshot`): masked
    // onto the SpineLow overlay beside `mode`, or full-body on the base track. A wound is a
    // per-bone secondary that a blended arm on the same bone overwrites (op4 copies over
    // `+0xc4..`), so plays are tracked per bone; a play on the other bone leaves it.
    //
    // The base-animation lock releases on the finished id before anything re-picks the base, so
    // completion and pre-emption both release it.
    drv.base_lock.release_finished(&player, anims, catalog);

    let pre_state = (drv.mode, drv.gait);
    let mut base_played = false;
    let mut masked_played = false;
    let mut played_oneshot: Option<u16> = None;
    // `DO_NOT_PLAY_WOUND_ANIM` (`type_flags` 0x8); false when the template was not received. Read
    // by the parry and the flinch.
    let no_wound_anim = type_flags & DO_NOT_PLAY_WOUND_ANIM != 0;
    // Defense plays after a same-frame own swing or emote: the `$CPP` arm is the later call. Gated
    // alive.
    let defense = pending_defense.get(&entity).and_then(|&vs| {
        if dead {
            return None;
        }
        // The flag refuses only the parry (victimState 3); dodge (30) and block (24) play straight,
        // ungated.
        if vs == 3 && no_wound_anim {
            return None;
        }
        // The parry reads the mainhand through the weapon getter's held read: a disarmed victim
        // gets no clip.
        let id = defense_anim(vs, wielded.and_then(|w| w.armed_main()));
        if let Some(id) = id {
            debug!("defense: unit {entity} anim {id} (victimState {vs})");
        }
        id
    });
    // In `PlaySeq` order, defense last: the reference plays it from the deferred impact scan,
    // after every message handler.
    let tier = anim_tier;
    let mut requests: Vec<Arm> = pending
        .get(&entity)
        .map(|v| {
            v.iter()
                .map(|&(req, _)| match req {
                    OneShotReq::Swing(hit_info) => {
                        let w = wielded.copied().unwrap_or_default();
                        // The reference's swing takes the weapon getter's held read: a disarmed
                        // attacker swings AttackUnarmed(16) / AttackUnarmedOff(117), weapon still
                        // in hand.
                        let id = if hit_info & 0x4 != 0 {
                            swing_anim_off(w.armed_off())
                        } else {
                            swing_anim_main(w.armed_main())
                        };
                        debug!("swing: unit {entity} anim {id} (hitInfo {hit_info:#x})");
                        Arm::Play(id, None, false)
                    }
                    // The armed-id test compares the record's own AnimID, before the play
                    // seam's Special remap from the held hands.
                    OneShotReq::Emote(id, via_player, play) => {
                        let played = play.special(id, wielded);
                        // The unit's anim tier resolves the id unless the kit skips it (`0x73875f`).
                        let played = match catalog.filter(|_| tier != 0 && play.tier_resolve()) {
                            Some(cat) => anims.resolve_tier(played, tier, cat),
                            None => played,
                        };
                        Arm::Play(played, via_player.then_some(id), play.keep_weapons())
                    }
                    OneShotReq::Rearm => Arm::Rearm,
                })
                .collect()
        })
        .unwrap_or_default();
    requests.extend(defense.map(|id| Arm::Play(id, None, false)));
    // The deferred cache (`+0xd60`): once no one-shot is live, the parked combat clip plays. Fresh
    // requests supersede it. Never mid-air: the read is past the airborne freeze, so the landing
    // play clears it.
    if requests.is_empty()
        && drv.deferred.is_some()
        && !airborne_frozen
        && live_oneshot(&drv, &player, &tr, anims, catalog).is_none()
    {
        requests.extend(drv.deferred.take().map(|id| Arm::Play(id, None, false)));
    }
    let mut oneshot_keeps = false;
    // A base re-pick since the last arm: the same-id keep below has nothing to keep.
    let mut rearmed = false;
    for req in requests {
        let (id, armed_test, keeps) = match req {
            Arm::Play(id, armed_test, keeps) => (id, armed_test, keeps),
            Arm::Rearm => {
                // The base play's head guard: a locked unit re-picks nothing (`0x7385c0`), and a
                // latched vehicle's re-pick offers nothing.
                if drv.base_lock.refuses() || (cast_outranks && drv.special_idle.is_some()) {
                    continue;
                }
                // A base arm clears the cache; mid-arc the airborne freeze keeps bone 0.
                drv.deferred = None;
                rearmed = true;
                if matches!(drv.mode, Mode::Swing { under: None, .. }) && !airborne_frozen {
                    drv.mode = Mode::Gait;
                    drv.gait = None;
                }
                if drv.overlay.is_some_and(|ov| !ov.looping) {
                    retire_overlay(&mut drv, &mut player, ONESHOT_RELEASE_FADE);
                }
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line("fct", &format!("anim rearm unit={entity}"));
                }
                continue;
            }
        };
        // The emote player's own test first: an id already armed on the key bone or bone 0 plays
        // nothing, ahead of the lock and the fast path.
        if let Some(raw) = armed_test {
            if armed_id(&drv, &player, &tr, anims) == Some(raw) {
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line(
                        "fct",
                        &format!("anim armed-skip unit={entity} id={raw}"),
                    );
                }
                continue;
            }
        }
        // The lock first: the play call's head guard returns before routing, the fast path and the
        // dedup, so a locked unit gets no arm and no deferral.
        if drv.base_lock.refuses() {
            continue;
        }
        // The combat fast path: a combat clip over a live combat clip is not armed; the current
        // clip's rate doubles (op6 2.0) and the request parks in `+0xd60`.
        if let Some((cur, node)) = live_oneshot(&drv, &player, &tr, anims, catalog) {
            if select::is_combat_anim(cur) && select::is_combat_anim(id) {
                if let Some(active) = player.animation_mut(node) {
                    active.set_speed(2.0);
                }
                drv.deferred = Some(id);
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line(
                        "fct",
                        &format!(
                            "anim fastpath unit={entity} cur={cur} req={id} (cur 2x, req deferred)"
                        ),
                    );
                }
                continue;
            }
        }
        // A normal arm clears the cache.
        drv.deferred = None;
        // A mounted rider plays only its upper-set ids off the full set, on the key bone, and
        // nothing else; a mount child plays the clip on its own bone 0.
        // `0x7385c0` runs the attachment override (`0x71e400`) on every base play whose request is
        // not dead or dying (`0x738d6e`); the effective id is what plays, so the dedup below
        // compares it too.
        let requested = id;
        let id = play::base_play_id(requested, override_id, catalog);
        let overridden = play::override_applies(requested, override_id, catalog);
        // The model's own fallback walk runs on every arm, a raw kit id's too (`0x832bb7`).
        let dir = resolved(anims, id, catalog);
        let behavior = select::behavior_of(dir.id, catalog);
        let masked = if mounted {
            if !route_mounted(behavior).rider_upper {
                continue;
            }
            true
        } else {
            mount_body.is_none()
                && !unsplit
                && route_oneshot(dir.id, behavior, &split) == OneShotRoute::Masked
        };
        // Stand never takes the key bone: split, it goes to bone 0 under it (`0x738c1f`), where a
        // seat's own anim replaces it (`0x738ee2`); else a live key-bone clip replaces it.
        if id == STAND && split.seated_lower {
            continue;
        }
        if id == STAND
            && !masked
            && transplant_down(&mut drv, &mut player, &mut tr, anims, catalog, special)
        {
            base_played = true;
            continue;
        }
        let masked = masked && id != STAND;
        // Stand already on bone 0 plays on (`0x738000`), whoever armed it.
        if behavior == STAND && drv.mode == Mode::Gait && !masked && !overridden {
            let armed = tr
                .get_main_animation()
                .and_then(|n| anims.clips.iter().find(|c| c.node == n));
            if armed.is_some_and(|c| c.anim_id == dir.id) {
                continue;
            }
        }
        // Same-id dedup: an id still playing in its slot is not re-armed (`0x738000`), so an
        // eat/drink loop free-runs across the server's ~5 s kit resends; a re-pick between re-arms.
        let overlay_live = drv.overlay.is_some_and(|ov| {
            ov.id == id && player.animation(ov.node).is_some_and(|a| !a.is_finished())
        });
        let base_live = matches!(drv.mode, Mode::Swing { id: m, .. } if m == id)
            && !oneshot_finished(&player, anims, id, catalog);
        // `0x71e400` copies the current sequence info first (`0x71e4ce`) and compares its id with
        // the kit's raw anim (`0x71e4d0`-`0x71e4d5`) before any resolve, zeroing its time on a
        // mismatch (`0x71e4da`), so an override already on the base keeps its clock; a model
        // lacking the kit's anim restarts its fallback on every base play (12340 bug, kept).
        let kept_override = overridden
            && !masked
            && override_raw.is_some_and(|raw| play::base_keeps_time(&tr, &player, anims, raw));
        if !std::mem::take(&mut rearmed) && (overlay_live || base_live || kept_override) {
            if kept_override
                && !base_live
                && !matches!(drv.mode, Mode::Swing { id: m, .. } if m == id)
            {
                // The request takes the base slot without restarting the playing override.
                drv.mode = Mode::Swing { id, under: special };
                drv.gait = None;
                base_played = true;
                played_oneshot = Some(id);
                oneshot_keeps = keeps;
            }
            if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "fct",
                    &format!(
                        "anim dedup-eat unit={entity} id={id} overlay_live={overlay_live} base_live={base_live} kept_override={kept_override}"
                    ),
                );
            }
            continue;
        }
        // Resolve to a clip this model has, roll its variation and its replay budget (a clamp
        // one-shot authored `(min,max)` plays R times). An override plays with the sequence's own
        // loop flag: a looping kit anim loops rather than running one pass as a one-shot.
        let looping_override = overridden && anims.find(dir.id).is_some_and(|h| h.looping);
        let picked = anims.find(dir.id).map(|h| {
            if looping_override {
                let (c, budget) = roll_loop(anims, h, relaxed, catalog, rng);
                (
                    c,
                    bevy::animation::RepeatAnimation::Forever,
                    Some((c.node, budget)),
                )
            } else if dir.id == STAND {
                // Under combat or a cast Stand takes its head variation (`0x737f83`). Its passes are
                // its own, not the idle Stand's window left on the same node.
                drv.loop_window = None;
                let (c, passes) = roll_loop(anims, h, relaxed, catalog, rng);
                (c, bevy::animation::RepeatAnimation::Count(passes), None)
            } else {
                let (c, repeat) = roll_oneshot(anims, h, rng);
                (c, repeat, None)
            }
        });
        // No split bone (`[+0xd5c] == -1`): a key-bone play arms nothing.
        if masked
            && match picked {
                Some((c, _, _)) => c.upper_node.is_none(),
                None => mounted,
            }
        {
            continue;
        }
        let upper = masked
            .then(|| picked.and_then(|(c, r, _)| c.upper_node.map(|n| (n, r))))
            .flatten();
        if let Some((node, repeat)) = upper {
            // Masked: a blended key-bone re-arm (op4 `blendFlag = 1`) over the incoming clip's own
            // blendTime (`M2Sequence+0x20`). The full-body route below leaves the key bone as it
            // is.
            retire_overlay(
                &mut drv,
                &mut player,
                picked.map_or(0.0, |(c, _, _)| c.blend_time.max(0.0)),
            );
            let active = player.play(node);
            active.replay();
            active.set_repeat(repeat); // a reused node keeps no stale count
            active.set_speed(1.0); // nor a stale whiff slow-down
            active.set_weight(0.0); // the fade upkeep raises it this same frame
            if let Some((c, _, _)) = picked.filter(|_| dir.dir_flags != 0) {
                dir.apply(active, 1.0, c.duration);
            }
            drv.overlay = Some(Overlay {
                node,
                id,
                looping: false,
            });
            masked_played = true;
            played_oneshot = Some(id);
            oneshot_keeps = keeps;
        } else {
            // Full-body: the clip replaces the base on bone 0 even over a Special, last writer
            // wins. An airborne arc's own clip freezes first, op4's pose-snapshot decay.
            if let Some(sp) =
                special.filter(|sp| matches!(sp, select::Special::Jump | select::Special::Fall))
            {
                if let Some(active) = tr
                    .get_main_animation()
                    .filter(|&n| holds_own_clip(anims, catalog, sp, n))
                    .and_then(|n| player.animation_mut(n))
                {
                    active.set_speed(0.0);
                }
            }
            if let Some((c, repeat, window)) = picked {
                if window.is_some() {
                    drv.loop_window = window;
                }
                if play_clip(
                    &mut drv.base_lock,
                    &mut tr,
                    &mut player,
                    c,
                    repeat,
                    1.0,
                    catalog,
                ) {
                    apply_direction(&mut player, c, dir, 1.0);
                }
            }
            drv.mode = Mode::Swing { id, under: special };
            drv.gait = None;
            base_played = true;
            played_oneshot = Some(id);
            oneshot_keeps = keeps;
        }
        if benilla_assets::trace::enabled() {
            benilla_assets::trace::line(
                "fct",
                &format!(
                    "anim play unit={entity} id={id} clip={} dir={} masked={masked_played} base={base_played} under={special:?}",
                    dir.id, dir.dir_flags
                ),
            );
        }
    }

    if let Some(&anim) = pending_latch.get(&entity) {
        drv.special_idle = Some(anim);
    }
    if let Some(&anim) = pending_cast_latch.get(&entity) {
        drv.special_idle = Some(anim);
    }
    // The latched cast anim holds bone 0: no base re-pick offers anything over it.
    let latched = cast_outranks && drv.special_idle.is_some();
    // While the latch holds, the cast and channel kit anim is not offered (`0x7224dc`).
    let kit_hold = cast_hold.filter(|_| drv.special_idle.is_none());
    // The precast start latch: its anim is offered until its one pass ends (`0x73bc77`), then the
    // base re-picks the hold.
    let mut cast_start = kit_hold.and_then(|h| {
        h.start_anim
            .filter(|_| drv.start_spent != Some(h.seq))
            .map(|a| (h.seq, h.play.special(a, wielded)))
    });
    // A hold id as the base arms it: remapped and tier-resolved unless the kit skips them
    // (`0x724398`).
    let hold_armed = |id: u16| match (catalog, kit_hold) {
        (Some(cat), Some(h)) if tier != 0 && h.play.tier_resolve() => {
            anims.resolve_tier(h.play.special(id, wielded), tier, cat)
        }
        (_, Some(h)) => h.play.special(id, wielded),
        _ => id,
    };
    if let Some((seq, start)) = cast_start {
        if drv.gait == Some(start) && oneshot_finished(&player, anims, start, catalog) {
            drv.start_spent = Some(seq);
            drv.gait = None;
            cast_start = None;
        }
    }

    // The whiff slow-down: a miss, dodge or evade plays the rest of the swing at 0.5. Deviation:
    // the reference writes bone 0's rate blindly; we scope it to the swing's own node, because a
    // moving attacker's gait would otherwise slow too. The id is re-checked, as `Mode::Swing` also
    // holds non-swing one-shots.
    if pending_slow.contains(&entity) {
        let node = match drv.overlay {
            Some(ov) if is_swing_id(ov.id) => Some(ov.node),
            _ if matches!(drv.mode, Mode::Swing { id: m, .. } if is_swing_id(m)) => {
                tr.get_main_animation()
            }
            _ => None,
        };
        if let Some(active) = node.and_then(|n| player.animation_mut(n)) {
            active.set_speed(0.5);
        }
    }

    // A Special edge is a normal play, so it clears the deferred cache; the level does not, as the
    // airborne freeze issues no plays mid-arc.
    let special_edge = special != drv.last_special;
    drv.last_special = special;
    if special_edge {
        drv.deferred = None;
    }
    // The anim end's restore (`0x73bea3`): a body clip ending by itself after the queue drained.
    if drv.sheath_restore && body_clip_ended(&drv, &player, &tr, anims, catalog) {
        drv.sheath_restore = false;
        let prev = drv.sheath_prev;
        if let Some(cur) = set_sheath(&mut drv, prev, mounted, is_self, gate, net) {
            if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "fct",
                    &format!("anim sheath-restore unit={entity} {cur}->{prev}"),
                );
            }
        }
    }
    // Looping-variation advance (the unit's `model+0x70` callback): when the main node completes
    // its `R` passes, a fresh weighted pick with a fresh window follows (a gryphon's flap/glide, a
    // multi-part /dance). In the gait slot the callback is a base recompute with no id, a
    // re-selection: clearing the target lets `mode::run` re-pick, which is what ends a
    // turn-shuffle. A Special loop re-arms its id.
    if let Some((node, budget)) = drv.loop_window {
        let done = player.animation(node).map_or(0, |a| a.completions());
        if tr.get_main_animation() == Some(node) && done >= budget {
            // The held kit anim, armed as its own id, picks itself again only under kit flag
            // `0x40` (`0x7243cc`); without it no id is picked and the model's own end re-rolls.
            let held = kit_hold.filter(|h| {
                cast_start.is_none()
                    && drv.gait == Some(hold_armed(h.anim_id))
                    && !h.play.hold_repick()
            });
            if drv.mode == Mode::Gait && held.is_some() {
                let armed = anims.clips.iter().find(|c| c.node == node);
                if let Some(armed) = armed {
                    let rate = player.animation(node).map_or(1.0, |a| a.speed());
                    let (c, fresh) = model_loop_end(anims, armed, relaxed, catalog, rng);
                    if c.node == node {
                        drv.loop_window = Some((node, done + fresh));
                    } else if play_clip(
                        &mut drv.base_lock,
                        &mut tr,
                        &mut player,
                        c,
                        bevy::animation::RepeatAnimation::Forever,
                        rate,
                        catalog,
                    ) {
                        drv.loop_window = Some((c.node, fresh));
                    }
                }
            } else if drv.mode == Mode::Gait {
                drv.gait = None;
                drv.interact_hold = false; // the window's end is a re-pick
            } else {
                let head = anims
                    .clips
                    .iter()
                    .find(|c| c.node == node)
                    .and_then(|armed| find_resolved(anims, armed.anim_id, catalog));
                if let Some(head) = head {
                    let rate = player.animation(node).map_or(1.0, |a| a.speed());
                    let (c, fresh) = roll_loop(anims, head, relaxed, catalog, rng);
                    play_clip(
                        &mut drv.base_lock,
                        &mut tr,
                        &mut player,
                        c,
                        bevy::animation::RepeatAnimation::Forever,
                        rate,
                        catalog,
                    );
                    drv.loop_window = Some((c.node, fresh));
                }
            }
        }
    }
    // ── Stage-2 base recompute: a state kit's id that differs from the one playing (the key
    // bone's, else bone 0's) runs a base recompute with no id; it never plays the id. It must run
    // after this frame's one-shot arms, so the state kit cuts the impact kit (Charge 22911:
    // Knockdown 121, then Stun 14). A unit inside a Special is left alone: the recompute would land
    // in the same state, and forcing Gait replays its entry.
    if let Some(&(want, _)) = pending_recompute.get(&entity).filter(|_| !latched) {
        let armed = drv.overlay.map(|ov| ov.id).or_else(|| {
            tr.get_main_animation()
                .and_then(|n| anims.clips.iter().find(|c| c.node == n))
                .map(|c| c.anim_id)
        });
        if armed != Some(want) && matches!(drv.mode, Mode::Swing { .. } | Mode::Gait) {
            drv.deferred = None; // a normal arm clears the cache

            // A gait the re-pick picks again plays on (`0x738000`); one that ends by itself gives way.
            let ends = |g| {
                matches!(g, select::SHUFFLE_LEFT | select::SHUFFLE_RIGHT)
                    || select::is_submerge_oneshot(g)
            };
            if drv.mode != Mode::Gait || drv.gait.is_some_and(ends) {
                drv.mode = Mode::Gait;
                drv.gait = None; // recompute a fresh gait next frame
            }
        }
    }

    // The interact target's set and clear re-pick the base at once (`0x51fdaf`, `0x518db0`), over a
    // live one-shot as any base arm; in Gait the per-frame pick already follows. A pose under the
    // one-shot re-picks to its own id and an airborne unit to the freeze, which cut nothing.
    let interacting = interact == Some(entity);
    if repicks.contains(&entity) && !latched {
        // The set re-picks with the NPC named, so it ends a hold; the clear re-picks with it still
        // named, so the state stays passed over until the next re-pick.
        drv.interact_hold = !interacting;
        if matches!(drv.mode, Mode::Swing { under: None, .. }) && !airborne_frozen {
            drv.deferred = None;
            drv.mode = Mode::Gait;
            drv.gait = None;
        }
    }
    if drv.interact_hold
        && (mv.flags != drv.gait_flags || !matches!(drv.mode, Mode::Gait | Mode::Swing { .. }))
    {
        drv.interact_hold = false;
    }

    // A CREATE_OBJECT2 creature's first pass, its previous stand state seeded past the last
    // (`0x740068`): Birth when the model owns it (`0x716fe5`), else a pose it streams in with
    // starts at its loop, not its way down (`0x71e22a`). Death and a mount outrank both.
    if fresh_spawn && !mounted && matches!(drv.mode, Mode::Gait) {
        let drv = &mut *drv;
        if anims.owns(select::BIRTH) {
            let id = play::base_play_id(select::BIRTH, override_id, catalog);
            play::play(
                &mut drv.base_lock,
                &mut tr,
                &mut player,
                anims,
                id,
                false,
                false,
                1.0,
                catalog,
                rng,
                &mut drv.loop_window,
            );
            drv.mode = Mode::Swing { id, under: None };
            drv.gait = None;
            drv.gait_flags = mv.flags;
            trace_spawn_seed(entity, "birth");
        } else if let Some(sp @ select::Special::Pose(_)) = special {
            play::play(
                &mut drv.base_lock,
                &mut tr,
                &mut player,
                anims,
                play::base_play_id(sp.loop_id(), override_id, catalog),
                true,
                relaxed,
                1.0,
                catalog,
                rng,
                &mut drv.loop_window,
            );
            drv.mode = Mode::Looping(sp);
            drv.gait = None;
            trace_spawn_seed(entity, "pose loop");
        } else {
            trace_spawn_seed(entity, "no birth, no pose");
        }
    }

    // ── The mode machine: the base track's decision.
    let mode_before = drv.mode;
    // An outranking vehicle's precast re-picks its own anim whatever the movement
    // (`0x724330`): no fall, gait or loot ahead of it.
    let casting_over_movement = cast_outranks && !latched && precast && kit_hold.is_some();
    mode::run(
        mode::Frame {
            entity,
            anims,
            catalog,
            mv,
            special: special.filter(|_| !casting_over_movement),
            moving,
            relaxed,
            mounted,
            mount_anim,
            mount_attach: mount_edge && mounted,
            kit_override,
            seat_pose,
            seat_once,
            looting: looting && !casting_over_movement,
            engaged,
            airborne_frozen: airborne_frozen && !casting_over_movement,
            auto_repeat,
            latched,
            casting_over_movement,
            cast_hold: kit_hold,
            cast_start: cast_start.map(|(_, a)| a),
            wielded,
            store,
            anim_tier,
            emote_sounds,
            interacting: interacting || drv.interact_hold,
            walk,
            model_scale,
            is_self,
            gate,
            net,
            traced,
            subject: &subject,
        },
        &mut drv,
        &mut tr,
        &mut player,
        rng,
    );
    if drv.mode != mode_before && benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!("anim mode unit={entity} {mode_before:?} -> {:?}", drv.mode),
        );
    }
    // The base slot's playback rate, written over whatever the mode machine settled on: the rate
    // write sits outside the selector. JumpLandRun 187 resolves to Run 5 on creature models, so a
    // mount's landing is rate-scaled like any locomotion.
    play::sync_base_rate(
        &mut drv,
        &tr,
        &mut player,
        anims,
        catalog,
        mv.speed,
        model_scale,
    );

    // The special idle's release (`0x73bc81`): kept while the key bone or bone 0 still plays the
    // latched anim. Deviation: polled each frame, where the reference waits for an animation end
    // (a one-shot's end, a loop's pass, a replaced clip), so an id that never armed goes at once,
    // not at the unit's next end, and a loop on one bone keeps it past the pass end that drops it.
    if let Some(latched) = drv.special_idle {
        // A latched Stand ends with its own play: the idle Stand after it is not the kit's.
        let idles = latched == STAND && !matches!(drv.mode, Mode::Swing { id: STAND, .. });
        if idles || !plays(&drv, &player, &tr, anims, catalog, latched) {
            drv.special_idle = None;
        }
    }

    // ── Masked one-shot completion: a finished overlay is not stopped but faded to rest, its held
    // final frame cross-fading onto the base over 150 ms.
    if let Some(ov) = drv.overlay {
        let seat_upper_start_active =
            !ov.looping && drv.seat.and_then(|s| s.upper[0]) == Some(ov.id);
        let done = if ov.looping {
            false // a cast-hold loop: the hold block below owns its release
        } else if !seat_upper_start_active
            && find_resolved(anims, ov.id, catalog).is_some_and(|c| c.looping)
        {
            // A hold-less looping clip (a kit's seated eat/drink) releases on movement; the
            // reference's release for this case is untraced. A Special does not release it:
            // a jump is a bone-0 play and leaves the key bone alone.
            moving
        } else {
            player.animation(ov.node).is_none_or(|a| a.is_finished())
        };
        if done {
            // The seat's torso start played out: its loop takes the torso next (`0x7484e0`).
            if seat_upper_start_active {
                drv.seat_upper_spent = true;
            }
            // Freeze on the final frame: the snapshot clamps to `seq.end`.
            if let Some(a) = player.animation_mut(ov.node) {
                a.set_speed(0.0);
            }
            retire_overlay(&mut drv, &mut player, ONESHOT_RELEASE_FADE);
        }
    }

    // ── The moving cast hold: a caster that translates, swims, flies or rises (`0x2e0000f`,
    // `0x723fe0`) loops the
    // hold clip on its torso; a merely turning one stays pinned in the gait slot. A masked one-shot
    // wins while it plays. A jump does not cancel it: the reference's transplant sends locomotion
    // to bone 0 while the key bone is armed.
    let mut hold_played: Option<u16> = None;
    let masked_hold = kit_hold
        .filter(|_| mv.flags.intersects(move_flags::SPLIT_CAST_MOVE) && !casting_over_movement)
        .and_then(|h| {
            // The masked torso play takes the attachment override like any base play (`0x71e400`).
            let id = play::base_play_id(h.play.special(h.anim_id, wielded), override_id, catalog);
            let dir = resolved(anims, id, catalog);
            anims
                .find(dir.id)
                .and_then(|c| c.upper_node.map(|node| (id, node, c, dir)))
        });
    // With no hold, a seated passenger's torso takes the seat's upper anim (`0x747bd0`), the pick
    // the base chooser ends on (`0x724500`) moved onto the torso over the seat's base
    // (`0x7385c0`): its start once, then its loop. A one-shot on the key bone wins while it plays.
    let mut seat_upper_start = drv
        .seat
        .and_then(|s| s.upper[0])
        .filter(|_| !drv.seat_upper_spent && kit_hold.is_none());
    if let Some(start) = seat_upper_start {
        let dir = resolved(anims, start, catalog);
        let unusable = anims.find(dir.id).is_none_or(|c| c.upper_node.is_none());
        if unusable {
            drv.seat_upper_spent = true;
            seat_upper_start = None;
        }
    }
    let seat_upper = drv
        .seat
        .and_then(|s| seat_upper_start.or(s.upper[1]))
        .filter(|_| kit_hold.is_none())
        .and_then(|id| {
            let dir = resolved(anims, id, catalog);
            anims
                .find(dir.id)
                .and_then(|c| c.upper_node.map(|node| (id, node, c, dir)))
        });
    let seat_upper_once = seat_upper
        .map(|(id, ..)| id)
        .filter(|&id| Some(id) == seat_upper_start);
    let masked_hold = masked_hold.or(seat_upper);
    match (masked_hold, drv.overlay) {
        (Some((id, node, c, dir)), prior) if prior.is_none_or(|ov| ov.looping && ov.id != id) => {
            // Free slot or a stale hold loop: a blended key-bone re-arm.
            retire_overlay(&mut drv, &mut player, c.blend_time.max(0.0));
            let once = seat_upper_once == Some(id);
            let active = player.play(node);
            active.replay();
            if once {
                active.set_repeat(bevy::animation::RepeatAnimation::Never);
            } else {
                active.repeat();
            }
            active.set_weight(0.0); // the fade upkeep raises it this same frame
            if dir.dir_flags != 0 {
                dir.apply(active, 1.0, c.duration);
            }
            // A seat start ends as a one-shot does, and its end hands the torso to the loop.
            drv.overlay = Some(Overlay {
                node,
                id,
                looping: !once,
            });
            hold_played = Some(id);
        }
        (None, Some(ov)) if ov.looping => {
            // The hold ended or the unit stopped: fade to rest. The reference's release of a
            // looping hold is untraced.
            retire_overlay(&mut drv, &mut player, ONESHOT_RELEASE_FADE);
        }
        _ => {}
    }
    // The cross-fade advances last, after every arm and release, as the reference's kernel runs λ
    // after the frame's animation play calls.
    overlay_fade_upkeep(&mut drv, &mut player, dt);

    // The anim half of the `WOW_MOVE_TRACE` trace: one line whenever the traced unit's settled
    // state changes, both slots included. `base=` is the resolved clip bone 0 holds (`?` for a
    // node with no clip record); `+fade` marks a fade running.
    if traced && benilla_assets::trace::enabled() {
        let base = tr
            .get_main_animation()
            .and_then(|n| anims.clips.iter().find(|c| c.node == n))
            .map_or_else(|| "?".to_string(), |c| c.anim_id.to_string());
        let state = format!(
            "{subject}mode={:?} gait={:?} base={base} special={:?} flags={:08x} \
             speed={:.2} scale={:.2} rate={:.2} upper={:?}{}",
            drv.mode,
            drv.gait,
            special,
            mv.flags,
            mv.speed,
            model_scale,
            drv.gait_rate,
            drv.overlay.map(|ov| ov.id),
            if drv.overlay_fade.is_some() {
                "+fade"
            } else {
                ""
            },
        );
        let mut last = anim_trace_last.lock().unwrap_or_else(|e| e.into_inner());
        if last.get(&entity) != Some(&state) {
            benilla_assets::trace::line("anim", &state);
            last.insert(entity, state);
        }
    }

    let masked_played = masked_played || hold_played.is_some();

    // A mode or gait change stands in for the mode machine's plays, except under the base-anim
    // lock, where the machine walks its brackets with every play refused.
    let base_played =
        base_played || ((drv.mode, drv.gait) != pre_state && !drv.base_lock.refuses());
    // The weapon-trail latch's edge: the reference's play call is the single animation entry point,
    // so any start counts. Written every pass, so it is this frame's alone.
    drv.started_anim = masked_played || base_played;
    wound_evict(entity, &mut drv, &mut player, masked_played, base_played);

    let flinch = wound::Flinch {
        flags: mv.flags,
        stand_state: mv.stand_state,
        mounted,
        refused: no_wound_anim,
    };
    drv.flinch = Some(flinch);
    if let Some(&edge) = pending_wound.get(&entity) {
        // The id by severity and engagement; a spell edge is severity 0.
        let id = match edge {
            WoundEdge::Melee(hit_info) => select::wound_anim(hit_info, engaged),
            WoundEdge::Spell => select::wound_anim(0, engaged),
        };
        wound_play(
            entity,
            &mut drv,
            &mut player,
            anims,
            catalog,
            rng,
            id,
            &flinch,
            aura_nodes,
        );
    }

    // ── The sheath reconcile (inside every animation play): the played clip's `AnimationData.dbc`
    // WeaponFlags and engagement force a snap, and a remote unit with no force returns to the
    // server byte; the local player volunteers `CMSG_SETSHEATHED`. It tests the requested id, not
    // the model's substitute: the arm descriptor that the armed-id getter reads carries the id
    // asked for (stored at `+0xf8`), so a model lacking the clip still stows by the requested row.
    // It runs on plays only, this frame's one-shot first: re-running it on a silent frame would
    // undo a masked stow against the base gait. A mounted unit still drawn (the byte adopt bypasses
    // the setter) forces once, as our rider track never plays.
    if played_oneshot.is_some()
        || hold_played.is_some()
        || base_played
        || (mounted && drv.sheath_cur.unwrap_or(0) != 0)
    {
        let cur = drv.sheath_cur.unwrap_or(0);
        let anim = played_oneshot
            .or(hold_played)
            .or_else(|| drv.active_anim())
            .unwrap_or(STAND);
        // A kit's keep-weapons flag rides the play that armed the clip (`0x73957a`).
        let keeps = if played_oneshot.is_some() {
            oneshot_keeps
        } else {
            // The hold's anim or its precast start anim, raw or as armed (`0x73b1f4`).
            kit_hold.is_some_and(|h| {
                h.play.keep_weapons()
                    && [Some(h.anim_id), h.start_anim]
                        .into_iter()
                        .flatten()
                        .any(|id| anim == id || anim == hold_armed(id))
            })
        };
        let flags =
            select::kept_weapon_flags(catalog.map_or(0, |cat| cat.weapon_flags(anim)), cur, keeps);
        if let Some(forced) =
            select::reconcile_sheath(cur, anim, flags, engaged, is_self, sheath_byte, mounted)
        {
            // The reference brackets every ranged kit play with ranged snaps, before and after, so
            // a live ranged hold resolves a stow or a melee draw to 2.
            let forced = if forced != 2 && cast_hold.is_some_and(|h| h.ranged) {
                2
            } else {
                forced
            };
            // The reconcile's setter calls pass no-send 0 (`0x738216`, `0x73827f`,
            // `0x7382d7`, `0x738329`, `0x738388`, `0x7383d7`, `0x738420`), so a flagged
            // creature refuses the snap (`0x736dd4`-`0x736deb`). The state already held is asked
            // for too, as the unarmed rewrite may change it.
            if let Some(cur) = set_sheath(&mut drv, forced, mounted, is_self, gate, net) {
                debug!(
                    "sheath: unit {entity} {cur} -> {:?} (anim {anim} flags {flags:#x}, \
                     engaged {engaged}, asked {forced})",
                    drv.sheath_cur
                );
            }
        }
    }
    // Leaving sheath state 2 by any path un-nocks and drops the ammo (gated `[+0xd40] != 2`) until
    // the next `SMSG_SPELL_START`.
    if sheath_frame_start == Some(2) && drv.sheath_cur != Some(2) {
        commands
            .entity(entity)
            .remove::<(super::NockedAmmo, super::NockLatch)>();
    }
    // Translating or swimming un-nocks too, keeping the ammo and the draw: the reference's
    // move-start arm 0 runs on MSG_MOVE_START_{FORWARD, BACKWARD, STRAFE_LEFT, STRAFE_RIGHT, SWIM}
    // (181/182/184/185/202); turning and stopping do not. A level test matches the start edge,
    // since only the Load clips' `$BWP` re-latches.
    if mv
        .flags
        .intersects(move_flags::ANY_MOVE | move_flags::SWIMMING)
        && nock_latched
    {
        commands.entity(entity).remove::<super::NockLatch>();
    }
    if let Some(secondaries) = secondaries {
        wound::note_secondaries(&drv, secondaries);
    }
}

/// The sheath setter's gate ([`SheathGate`]), commit and `CMSG_SETSHEATHED`, returning the state
/// left; `None` where it changes nothing. Every caller here passes no-send 0.
fn set_sheath(
    drv: &mut AnimDriver,
    requested: u8,
    mounted: bool,
    is_self: bool,
    gate: SheathGate,
    net: &NetCommands,
) -> Option<u8> {
    let cur = drv.sheath_cur.unwrap_or(0);
    let state = gate.admit(drv.sheath_anim(), cur, requested, false)?;
    // Deviation: a mounted draw is refused, as our rider track never replays the force-stow.
    if mounted && state != 0 {
        return None;
    }
    drv.commit_sheath(state);
    if is_self {
        let _ = net.0.send(ClientCommand::SetSheathed {
            state: u32::from(state),
        });
    }
    Some(cur)
}

/// Whether the body clip ended by itself this frame: a one-shot finished, or a loop ran its window.
fn body_clip_ended(
    drv: &AnimDriver,
    player: &AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
) -> bool {
    match drv.mode {
        Mode::Swing { id, .. } => oneshot_finished(player, anims, id, catalog),
        _ => drv.loop_window.is_some_and(|(node, budget)| {
            tr.get_main_animation() == Some(node)
                && player
                    .animation(node)
                    .is_some_and(|a| a.completions() >= budget)
        }),
    }
}

/// `WOW_ANIM_TRACE_ALL=1`: the anim trace covers every unit, not only our own; read once.
fn anim_trace_all() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WOW_ANIM_TRACE_ALL").as_deref() == Ok("1"))
}

/// `WOW_ANIM_COST=1` arms the resting-row counter; read once.
fn anim_cost_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WOW_ANIM_COST").as_deref() == Ok("1"))
}
