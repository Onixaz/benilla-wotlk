//! The Bevy animation driver: [`drive_animations`] gathers the frame's requests and runs
//! [`drive_unit`], the state machine [`super::select`] picks, on every unit in parallel, as a
//! fixed sequence of phases (death, mount edge, sheath, one-shots, [`mode`], rate, fades, trace,
//! wound, sheath reconcile). The phases share many frame-local bindings, so they stay in one
//! function.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_formats::AnimDataCatalog;
use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::query::QueryItem;
use bevy::prelude::*;

use benilla_protocol::EntityKind;

use crate::net::{FacingStep, MonsterMoveCue, MoveEventCue, RemoteMotion, Spline};
use crate::sound::EmoteSounds;
use crate::spell::aura_visual::AnimRateFreeze;
use crate::units::names::type_flags::{DO_NOT_PLAY_WOUND_ANIM, NEVER_SHEATHE};
use crate::units::names::CreatureRecord;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore, SelfPlayer, UnitSpeeds};

use super::select::{
    self, current_special, defense_anim, is_swing_id, route_mounted, route_oneshot,
    swing_anim_main, swing_anim_off, unify, FallStart, Mode, OneShotRoute, Special, DEATH,
    DEFAULT_WALK_SPEED, STAND,
};
use super::sheath::{advance_sheath_ceremony, start_sheath_ceremony};
use super::{
    class_flags, move_event, move_flags, resolved, routed_behavior, AnimData, AnimDriver,
    AnimPlayFlags, AutoRepeatArmed, BaseAnimRecompute, CastHold, DeathRun, DefenseAnim, EmoteAnim,
    Engaged, KeyPlay, MovementState, NockLatch, Overlay, PrecastAnim, PrecastKind, SheathGate,
    SheathRequest, SheathSwapMessage, SwingMessage, UnitAnimRng, Wielded, WoundAnim,
};

mod grip;
pub(super) mod mode;
pub(super) mod play;
#[cfg(test)]
mod tests;
pub(super) mod wound;

pub(super) use grip::drive_hand_grip;
use play::{
    base_asked, loop_ran_out, model_loop_end, oneshot_finished, play_clip, roll_loop, roll_oneshot,
    swing_over, torso_asked, Bone, KitBase, Playing,
};
use wound::{wound_play, WoundEdge, WoundTurn};

/// A one-shot play request from this frame's messages, resolved to an anim id per unit.
#[derive(Clone, Copy)]
enum OneShotReq {
    Swing(u32),
    /// The id, whether it came through the emote player's armed-id test, and the play flags a kit
    /// passes ([`EmoteAnim::play`]).
    Emote(u16, bool, AnimPlayFlags),
    /// A type-0 kit's anim, latched right after its play.
    Latch(u16),
    /// A cast start's anim ([`PrecastAnim`]).
    Precast(u16, AnimPlayFlags, PrecastKind),
    /// A kit's play is over, its anim laid (`0x73b406`).
    KitDone,
    /// The torso's anim ends if it is this one ([`PrecastKind::End`]).
    TorsoEnd(u16),
}

/// One step of a unit's frame of one-shot calls, in call order.
#[derive(Clone, Copy)]
enum Arm {
    /// A seat's anim from the loading model's queue.
    Queued(super::QueuedSeat),
    /// The id to play, the raw id asked for, whether the armed test compares it, and whether the
    /// play keeps the weapons out.
    Play(u16, u16, bool, bool),
    Latch(u16),
    /// A passenger's enter or exit anim on its vehicle's base (`0x756f80`).
    Seat(u16),
    /// A cast start's anim: the id to play, the raw id, whether it keeps the weapons out and which of
    /// the kit's it is (`0x73b202`, `0x73b389`).
    Precast(u16, u16, bool, PrecastKind),
    /// The base re-picked by a [`super::RepickCue`], our melee enter (`0x6e286d`) when set.
    Repick(bool),
    /// A kit's play ends the turn of the precast start ahead of it (`0x73b406`).
    KitDone,
    /// The torso's anim ends if it is this raw id (`0x7fed64`).
    TorsoEnd(u16),
}

/// The live one-shot a missile's release and a parked swing wait on: the key bone's clip, else
/// bone 0's. An anim-kit effect's anim on the key bone is none, as it plays there while the effect
/// lasts. Returns `(anim_id, bone)`.
fn live_oneshot(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> Option<(u16, u16)> {
    if let Some(ov) = drv.overlay.filter(|ov| !ov.kit) {
        if player
            .bone(ov.bone)
            .filter(|s| s.current.clip == Some(ov.clip))
            .is_some_and(|s| !s.current.is_finished(now_ms))
        {
            return Some((ov.id, ov.bone));
        }
    }
    if let Mode::Swing { id: m, .. } = drv.mode {
        if !swing_over(drv, player, anims, m, catalog, now_ms) && player.root_clip().is_some() {
            return Some((m, 0));
        }
    }
    None
}

/// The id armed on the unit, as the reference's armed-id getter reads it: the key bone's while one
/// runs, else bone 0's. It is the REQUESTED id, not the fallback clip that plays (`0x826c40` stores
/// its raw argument at `+0x90`). A clip that has finished counts as gone: its completion callback
/// re-arms the base.
fn armed_id(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    now_ms: i64,
) -> Option<u16> {
    if let Some(ov) = drv.overlay.filter(|ov| {
        player
            .bone(ov.bone)
            .filter(|s| s.current.clip == Some(ov.clip))
            .is_some_and(|s| !s.current.is_finished(now_ms))
    }) {
        return Some(ov.id);
    }
    let root = player.root().filter(|s| !s.current.is_finished(now_ms))?;
    let clip_idx = root.current.clip?;
    // The clip's own id only when nothing says what was asked for.
    drv.arm.asked_base().or_else(|| {
        let clip = anims.clip(clip_idx);
        drv.active_anim().or(clip.map(|c| c.anim_id))
    })
}

/// What of a vehicle says whether its own anims outrank.
type AnimatedVehicle = (
    &'static crate::units::vehicle::Vehicle,
    Option<&'static CastHold>,
    Option<&'static ObjectStore>,
    Option<&'static AnimDriver>,
    Option<&'static crate::units::entities::mount::MountChild>,
);

/// The vehicles whose own anims keep others off (`0x7571c0`).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct VehicleAnims<'w, 's> {
    vehicles: Query<'w, 's, AnimatedVehicle>,
    tables: Option<Res<'w, crate::units::vehicle::VehicleTables>>,
    models: Query<'w, 's, &'static AnimDriver>,
}

impl VehicleAnims<'_, '_> {
    /// Whether `unit`'s own anims outrank: a seat's (`0x7571c0`), or a cast's under record flag `0x10000` (`0x7571d0`).
    pub(super) fn outrank(&self, unit: Entity) -> bool {
        let Ok((vehicle, hold, store, drv, mount)) = self.vehicles.get(unit) else {
            return false;
        };
        let Some(row) = self.tables.as_ref().and_then(|t| t.vehicle(vehicle.id)) else {
            return false;
        };
        let channel = store.map_or(0, |s| s.0.unit_channel_spell());
        let model = self
            .models
            .get(crate::units::vehicle::anim_model(unit, mount));
        model.is_ok_and(|d| d.arm.seat.is_some())
            || row.cast_outranks_movement()
                && (hold.is_some_and(|h| h.spell_id != channel)
                    || drv.is_some_and(|d| d.arm.latch().is_some()))
    }
}

/// The melee anim a swing parks behind (`0x7387be`-`0x7387d1`), an anim-kit effect's too: the torso's
/// in its first pass there, else the base's in its own (`0x738795`-`0x7387b6`). Returns `(id, bone)`.
fn combat_anim(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> Option<(u16, u16)> {
    torso_asked(drv, player, now_ms)
        .or_else(|| base_asked(drv, player, anims, now_ms))
        .filter(|p| select::is_combat_anim(select::behavior_of(p.id, catalog)))
        .map(|p| (p.id, p.bone))
}

/// Whether the base anim on `bone` is one a re-pick of this pass `cut`, which an anim-kit effect's
/// own anim outlasts (`0x738000`).
fn cut_base(drv: &AnimDriver, cut: bool, bone: u16, override_id: Option<u16>) -> bool {
    cut && bone == 0 && (override_id.is_none() || drv.arm.asked_base() != override_id)
}

/// Whether a unit refuses the flinch (`0x722180`): its template's `type_flags` 0x8, or with no
/// template, a player, the Knockdown clip (121) playing. A vehicle's own high-priority clip
/// refuses it too (`0x7571c0`), not read here.
pub(crate) fn refuses_wound_anim(
    template: Option<&CreatureRecord>,
    drv: Option<&AnimDriver>,
) -> bool {
    match template {
        Some(r) => r.type_flags & DO_NOT_PLAY_WOUND_ANIM != 0,
        None => drv.and_then(AnimDriver::sheath_anim) == Some(select::KNOCKDOWN),
    }
}

/// Whether a one-shot is live on the unit; the missile queue polls it to launch a missile whose
/// release keyframe never fired when the cast ends.
pub(crate) fn oneshot_is_live(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> bool {
    live_oneshot_id(drv, player, anims, catalog, now_ms).is_some()
}

/// The id the live one-shot was asked as.
pub(crate) fn live_oneshot_id(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> Option<u16> {
    live_oneshot(drv, player, anims, catalog, now_ms).map(|(id, _)| id)
}

/// Retire the key-bone clip into its 150 ms cross-fade to rest (`0x832840`).
fn retire_overlay(drv: &mut AnimDriver, player: &mut AnimPlayer, clock: &AnimClock) {
    drv.arm.end(Bone::Key);
    if let Some(ov) = drv.overlay.take() {
        player.clear_bone(ov.bone, true, true, clock);
    }
}

/// Drops the key bone's primary and outgoing slots at once, with no fade (`0x832840`, blend off).
fn unset_key_bone(drv: &mut AnimDriver, player: &mut AnimPlayer, clock: &AnimClock) {
    drv.arm.end(Bone::Key);
    if let Some(ov) = drv.overlay.take() {
        player.clear_bone(ov.bone, false, true, clock);
    }
}

/// Clears the upper key bone's primary and outgoing slots (including any retiring fade or masked
/// wound) with no fade (`0x7391f0`, `0x739312`).
fn clear_upper_bone(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    upper_bone: Option<u16>,
    clock: &AnimClock,
) {
    drv.arm.end(Bone::Key);
    let bone = drv.overlay.take().map(|ov| ov.bone).or(upper_bone);
    if let Some(bone) = bone {
        player.clear_bone(bone, false, true, clock);
    }
}

/// The base's clip, and its anim as a base play reads it (`0x7173f0`).
fn base_sequence<'a>(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &'a ModelAnimations,
    now_ms: i64,
) -> Option<(u16, &'a AnimClip, Option<Playing>)> {
    let clip_idx = player.root_clip()?;
    let clip = anims.clip(clip_idx)?;
    Some((clip_idx, clip, base_asked(drv, player, anims, now_ms)))
}

/// Spends the seat's starts whose bone's anim ended or was cut (`0x7484e0`): the bone's own under a
/// seat that holds the base with an upper anim left, else both (`0x74854d`).
fn spend_seat_starts(drv: &mut AnimDriver) {
    let [base, key] = std::mem::take(&mut drv.arm.ended);
    let Some(seat) = drv.seat else {
        return;
    };
    let both = !seat.holds_base() || seat.upper_anim(drv.seat_upper_spent).is_none();
    drv.seat_lower_spent |= base || key && both;
    drv.seat_upper_spent |= key || base && both;
}

/// The transplant: a locomotion request while bone 0 plays a live cast or combat one-shot moves
/// that clip, at its id, rate and elapsed position, onto the key bone with `blend = false` when
/// the torso is free (`0x73951e`-`0x739537`), so the torso finishes the cast while the legs take
/// the request. Over a live torso it takes its place, its own id for the rate alone
/// (`0x738000`-`0x73803a`), but where the `request` splits ([`select::lift_splits`]). A whole-body
/// model splits nothing (`0x738aa8`).
#[allow(clippy::too_many_arguments)]
fn transplant_up(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    entity: Entity,
    id: u16,
    request: u16,
    split: &select::SplitState,
    clock: &AnimClock,
) -> bool {
    let Some(upper_bone) = anims.pose.upper_bone else {
        return false;
    };
    // Each bone's anim in its first pass alone (`0x7174b0`, `0x71751f`).
    let live = drv
        .overlay
        .filter(|_| torso_asked(drv, player, clock.now_ms).is_some());
    // By BehaviorID (`0x71d5b1`, `0x71d3a1`).
    let behavior = select::behavior_of(id, catalog);
    let playing = |ov: Overlay| select::behavior_of(ov.id, catalog);
    if live.is_some_and(|ov| select::lift_splits(request, playing(ov), split))
        || split.seated_lower && drv.overlay.is_some()
        || drv.arm.whole_body()
        || !(select::is_cast_anim(behavior) || select::is_combat_anim(behavior))
    {
        return false;
    }
    // Read off the armed variation on bone 0.
    let Some(Playing {
        clip: clip_idx,
        at: seek,
        rate: speed,
        ..
    }) = base_asked(drv, player, anims, clock.now_ms)
    else {
        return false;
    };
    if let Some(ov) = live.filter(|ov| ov.id == id) {
        player.set_bone_speed(ov.bone, speed, clock.now_ms);
        return true;
    }
    let Some(clip) = anims.clip(clip_idx) else {
        return false;
    };
    // Only a free torso takes it with no cross-fade (`0x73951e`-`0x739537`).
    let fades = live.is_some_and(|ov| ov.clip != clip_idx);
    player.arm_bone(
        upper_bone,
        clip_idx,
        clip,
        ArmParams {
            requested_id: Some(id),
            dir_flags: 0,
            time_ms: (seek * 1000.0).round() as i32,
            rate: speed,
            blend: fades,
            auto_vary: false,
            replay: 1,
            looping: Some(false),
        },
        clock,
    );
    drv.overlay = Some(Overlay {
        clip: clip_idx,
        bone: upper_bone,
        id,
        looping: false,
        passes: 1,
        picked: false,
        kit: false,
        lifted: live.is_none(),
    });
    drv.arm.arm(Bone::Key, id, catalog);
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!("anim transplant unit={entity} id={id} -> key-bone at {seek:.3}s (bone 0 takes the request)"),
        );
    }
    true
}

/// The anim-kit effect's anim `id` on a torso whose anim is live, at a base play (`0x71e528`-`0x71e58c`),
/// or ended (`0x737ead`), for its rolled passes: one already there runs on (`0x738000`), and a live
/// torso hands on its rate (`0x71e543`) and, where it plays the kit's `raw` anim, its time (`0x71e54a`).
/// `None` on a free torso, one past its first pass too, else whether the anim was armed.
#[allow(clippy::too_many_arguments)]
fn lay_kit_on_torso(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    id: u16,
    raw: Option<u16>,
    ended: bool,
    clock: &AnimClock,
) -> Option<bool> {
    drv.overlay?;
    let upper_bone = anims.pose.upper_bone?;
    let live = torso_asked(drv, player, clock.now_ms).filter(|_| !ended);
    if live.is_none() && !ended {
        return None;
    }
    let KitBase::From { at, rate } = play::kit_over(live, id, raw, catalog) else {
        return Some(false);
    };
    let dir = resolved(anims, id, catalog);
    let head_idx = anims.find_index(dir.id)?;
    let (clip_idx, c, replay) = roll_oneshot(anims, head_idx, rng);
    player.arm_bone(
        upper_bone,
        clip_idx,
        c,
        ArmParams {
            requested_id: Some(id),
            dir_flags: dir.dir_flags,
            time_ms: 0,
            rate,
            blend: true,
            auto_vary: false,
            replay,
            looping: Some(false),
        },
        clock,
    );
    play::seek_bone(player, upper_bone, at, clock.now_ms);
    drv.overlay = Some(Overlay {
        clip: clip_idx,
        bone: upper_bone,
        id,
        looping: false,
        passes: 1,
        picked: false,
        kit: true,
        lifted: false,
    });
    if ended {
        drv.arm.arm_after_end(id);
    } else {
        drv.arm.arm(Bone::Key, id, catalog);
    }
    Some(true)
}

/// `request` asked of bone 0 over a live one-shot on the key bone that goes down for it
/// ([`select::goes_down`]): bone 0 takes that one-shot at its id, rate and elapsed position
/// (`0x739067`-`0x73909d`) and `request` is not played. The key bone plays on beside it, as the -1 put
/// in its slot arms nothing (`0x73908f`, `0x73804b`). `false` when the key bone holds no such clip.
#[allow(clippy::too_many_arguments)]
fn transplant_down(
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    request: u16,
    under: Option<select::Special>,
    clock: &AnimClock,
) -> bool {
    let Some(ov) = drv
        .overlay
        .filter(|ov| !ov.looping && select::goes_down(ov.id, request, catalog))
    else {
        return false;
    };
    let Some(Playing {
        at: seek,
        rate: speed,
        ..
    }) = torso_asked(drv, player, clock.now_ms)
    else {
        return false;
    };
    let Some(c) = anims.clip(ov.clip) else {
        return false;
    };
    // The anim already on bone 0 runs on and takes the rate alone (`0x738000`-`0x73803a`).
    let running = base_asked(drv, player, anims, clock.now_ms).filter(|p| p.id == ov.id);
    if running.is_some() {
        player.set_bone_speed(0, speed, clock.now_ms);
    } else {
        play_clip(
            &mut drv.arm,
            player,
            ov.clip,
            c,
            ov.id,
            0,
            false,
            1,
            false,
            speed,
            catalog,
            clock,
        );
        if seek > 0.0 {
            player.seek_bone_ms(0, (seek * 1000.0).round() as i32, clock.now_ms);
        }
    }
    drv.mode = Mode::Swing { id: ov.id, under };
    drv.gait = None;
    true
}

/// The driver's per-unit row.
type UnitData = (
    Entity,
    &'static ModelAnimations,
    &'static mut AnimPlayer,
    &'static mut AnimDriver,
    Option<&'static Spline>,
    Option<&'static RemoteMotion>,
    Option<&'static MovementState>,
    Option<&'static UnitSpeeds>,
    Option<&'static ObjectStore>,
    Option<&'static Wielded>,
    Option<&'static CastHold>,
    // The held cast (`[unit+0xa60]`), which the sheath reconcile asks.
    Option<&'static super::Casting>,
    Option<&'static FacingStep>,
    (
        // The attack target `[unit+0xa20]`: the server's attack start or our own swing's send.
        (Has<Engaged>, Has<super::AttackSent>),
        // `[unit+0xa38] & 0x600`: the armed auto-repeat (`0x200`) and the weapon-visual hold.
        (Has<AutoRepeatArmed>, Has<super::RangedHold>),
        Has<SelfPlayer>,
        Option<&'static crate::units::entities::mount::MountBody>,
        Has<crate::net::CreatureSwimming>,
        // The in-hand arrow is latched (the `$BWP`..`$BWR` window).
        Has<NockLatch>,
        // `OBJECT_FIELD_SCALE_X` on the transform; the locomotion rate divides by it.
        &'static Transform,
        // Server-granted movement modes, folded by `unify` into the selector's flags word.
        Option<&'static crate::net::UnitMoveModes>,
        // A proc-11 rate node here (the freeze auras') refuses the wound flinch, a stopped model
        // every base play (`0x738673`): the mount's when there is one (`0x6e6f80`).
        (
            Option<&'static crate::spell::aura_visual::AuraNodes>,
            Has<AnimRateFreeze>,
            Option<&'static crate::units::entities::mount::MountChild>,
            // Asked for while the model loaded (`0x738637`), a seat's apart (`0x832ae4`).
            Option<&'static super::LoadAnim>,
            Option<&'static super::LoadSeat>,
            Option<&'static super::ModelAsked>,
        ),
        &'static mut UnitAnimRng,
        // A passenger's seat anims (`0x747b20`), a vehicle's seat ride loop and its vehicle.
        (
            Option<&'static crate::units::vehicle::SeatPose>,
            Option<&'static crate::units::vehicle::VehicleSeatLoop>,
            Option<&'static crate::units::vehicle::Vehicle>,
            Option<&'static crate::units::vehicle::Passenger>,
        ),
        // Created by update type 3: the stand-state seed its first pass reads.
        Has<benilla_session::net::FreshSpawn>,
        // The unit's anim-kit effects: its effect list's kit anims (`0x71f560`, `0x71e400`).
        Option<&'static super::AnimKitEffects>,
        Option<&'static crate::units::entities::spell_fx::FxAttached>,
        // A display swap's carry-over to this rebuilt driver (`0x73e410`), and the tier a
        // monster move set (`0x73af00`).
        (
            Option<&'static super::SwapReplay>,
            Option<&'static super::SplineTier>,
            Has<super::SplineDrowns>,
            // A server-moved body: its walk on its path is its block's.
            Option<&'static crate::net::UnitBody>,
            // The unit's mount animation (`0x73f660`, `0x724820`, `0x71e930`).
            Option<&'static crate::units::entities::mount::MountAnim>,
            // The last applied `SMSG_MONSTER_MOVE`, whose handler re-picks the base (`0x73d28c`).
            Option<&'static MonsterMoveCue>,
            // The last move event that re-picked (`0x73ed10`).
            Option<&'static MoveEventCue>,
            // Its display, whose model's flag gives the whole-body bit (`0x72db79`).
            Option<&'static benilla_session::net::NetEntity>,
            // The last packet that may re-pick.
            Option<&'static super::RepickCue>,
            // The death its destroy played.
            Option<&'static crate::player::death::DestroyedDying>,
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
    // The rider's player marker (the trace).
    Has<SelfPlayer>,
    Has<benilla_world::model_fade::DespawnFade>,
    // The rider's descriptor: its anim tier resolves the mount model's rows (`0x7176f0`).
    Option<&'static ObjectStore>,
    // The tier the rider's monster move set, over the descriptor's.
    Option<&'static super::SplineTier>,
    // The host's server-moved body.
    Option<&'static crate::net::UnitBody>,
    // The host's last applied monster move, whose re-pick is shared.
    Option<&'static MonsterMoveCue>,
    // The host's last move event, shared too.
    Option<&'static MoveEventCue>,
);

/// The units a driver picks for. A fading model plays on with its object gone (`0x7823e6`): none
/// picks for it, past the death its destroy played (`0x4d7682`).
type Driven = Or<(
    Without<benilla_world::model_fade::DespawnFade>,
    With<crate::player::death::DestroyedDying>,
)>;

/// What [`drive_unit`] reads besides its unit and the frame's requests.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct DriveWorld<'w, 's> {
    /// A mount child's movement view is its host's, fetched through `MountBody.host`.
    mount_hosts: Query<'w, 's, HostData>,
    anim_data: Option<Res<'w, AnimData>>,
    net: Res<'w, NetCommands>,
    /// Its `Emotes.dbc` → `AnimID` column resolves the `UNIT_NPC_EMOTESTATE` idle.
    emote_sounds: Option<Res<'w, EmoteSounds>>,
    /// Whether the latched loot target is one the self unit kneels at; false while cold.
    loot_kneel: Option<Res<'w, crate::frames::loot::LootKneel>>,
    /// Scene animation clock (falls back to `Time` in isolated harnesses without `WorldPlugin`).
    time: Res<'w, Time>,
    anim_clock: Option<Res<'w, AnimClock>>,
    /// Read for `DO_NOT_PLAY_WOUND_ANIM`; a missing cache reads as an unreceived template.
    names: Option<Res<'w, crate::units::names::NameCache>>,
    /// The interact target, whose state emote is passed over when the row's `EmoteFlags` carry
    /// `0x2000`, and the base re-picks its set and clear call (`0x51fdaf`, `0x518db0`).
    interact: Option<Res<'w, crate::frames::session::InteractTarget>>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    /// The displays' model rows, for the whole-body flag.
    creatures: Option<Res<'w, crate::units::entities::Creatures>>,
    /// A vehicle's record, for its flag `0x10000`.
    vehicle_tables: Option<Res<'w, crate::units::vehicle::VehicleTables>>,
    /// The models whose clock is stopped.
    stopped: Query<'w, 's, (), With<AnimRateFreeze>>,
    /// The player classes' sheath flag.
    classes: Option<Res<'w, crate::runtime::chr_classes::ChrClassTable>>,
    /// A held cast's record, for its sheath bit.
    spells: Option<Res<'w, crate::frames::action::Spells>>,
    /// The session seed each unit's own variation stream is cut from.
    session_rng: Res<'w, benilla_assets::AnimRng>,
    /// The scene walk's list, absent from a harness that runs no walk.
    walk: Option<Res<'w, crate::units::scene_keys::AnimateList>>,
}

impl DriveWorld<'_, '_> {
    fn clock(&self) -> AnimClock {
        self.anim_clock
            .as_deref()
            .map_or_else(|| AnimClock::from_time(&self.time), |c| *c)
    }

    /// `None` until `AnimationData.dbc` loads; every lookup then resolves to itself.
    fn catalog(&self) -> Option<&AnimDataCatalog> {
        self.anim_data.as_deref().map(|d| &d.0)
    }

    fn entity_of(&self, guid: u64) -> Option<Entity> {
        self.index.as_deref().and_then(|i| i.0.get(&guid).copied())
    }

    /// The shared inputs of a pass over `asks` on `clock`.
    fn cx<'a>(&'a self, asks: &'a FrameAsks, clock: AnimClock, cost: &'a DriveCost) -> UnitCx<'a> {
        UnitCx {
            mount_hosts: &self.mount_hosts,
            asks,
            creatures: self.creatures.as_deref(),
            vehicle_tables: self.vehicle_tables.as_deref(),
            stopped: &self.stopped,
            classes: self.classes.as_deref(),
            spells: self.spells.as_deref(),
            catalog: self.catalog(),
            net: &self.net,
            emote_sounds: self.emote_sounds.as_deref(),
            loot_kneel: self.loot_kneel.as_deref(),
            names: self.names.as_deref(),
            interact: self
                .interact
                .as_deref()
                .and_then(|t| t.0)
                .and_then(|guid| self.entity_of(guid)),
            session_rng: &self.session_rng,
            unwalked: self.walk.is_some() && !clock.in_callback_walk,
            clock,
            cost,
        }
    }
}

/// The frame's requests by unit, empty for a pass no message drives.
#[derive(Default)]
struct FrameAsks {
    /// One-shot plays, replayed in the reference's call order (`PlaySeq` stamps): a later call
    /// overwrites an earlier, and the combat fast path keys on what is playing when each call runs.
    pending: EntityHashMap<Vec<(OneShotReq, u64)>>,
    /// Wound flinches by victim, melee (`HitInfo & 0x2`) or spell; the last wins, as a re-trigger
    /// re-seeds the same secondary slot. A hit's own flinch is ahead of its kit's or behind it.
    pending_wound: EntityHashMap<(WoundTurn, WoundEdge)>,
    /// Defense reactions (`$CPP`) by victim, last wins; resolved per unit, as the parry keys the
    /// victim's own mainhand.
    pending_defense: EntityHashMap<u32>,
    /// Stage-2 base recomputes, last wins: of two in a frame the second's verdict stands.
    pending_recompute: EntityHashMap<(u16, AnimPlayFlags)>,
    /// The units a kit's play reached without a base play of its own: a state kit's, whose effect
    /// every one adds, a channel's Stand and a precast's hold cast (`0x73b39d`, `0x73b406`).
    kits_done: EntityHashSet,
    /// Sheath requests; the last sheath-state set wins.
    pending_sheath: EntityHashMap<SheathRequest>,
}

/// `WOW_ANIM_COST=1` counts the frame's resting rows, the ones an input memo could skip; no skip
/// is taken, as a parked rig's wake pose still needs the right clip armed.
#[derive(Default)]
struct DriveCost {
    on: bool,
    rows: AtomicU32,
    resting: AtomicU32,
}

/// The per-unit animation state machine: death overrides; otherwise Specials as bracketed loops,
/// one-shots over or instead of the base, and cross-faded gaits. A unit reads and writes only
/// itself and draws its own stream, so the units run on the compute pool, as 12340 splits its M2
/// animate list across two threads (`0x821a20`).
#[allow(clippy::type_complexity)]
pub(super) fn drive_animations(
    par_commands: ParallelCommands,
    mut units: Query<UnitData, Driven>,
    world: DriveWorld,
    mut swings: MessageReader<SwingMessage>,
    mut defenses: MessageReader<DefenseAnim>,
    mut emotes: MessageReader<EmoteAnim>,
    mut spell_wounds: MessageReader<WoundAnim>,
    mut sheath_requests: MessageReader<SheathRequest>,
    mut sheath_swaps: MessageWriter<SheathSwapMessage>,
    // One tuple: Bevy takes 16 parameters.
    (mut recomputes, mut precasts, mut effect_adds): (
        MessageReader<BaseAnimRecompute>,
        MessageReader<PrecastAnim>,
        MessageReader<super::AnimKitEffectAdd>,
    ),
    // A rider's mount child, where a full-set request goes.
    riders: Query<(&ObjectStore, &crate::units::entities::mount::MountChild)>,
    // The units' sheath-swap messages, written after the parallel pass.
    mut swaps: Local<bevy::utils::Parallel<Vec<SheathSwapMessage>>>,
    // The units whose model still loads.
    loading: Query<(&benilla_session::net::NetEntity, Option<&Wielded>), Without<AnimDriver>>,
) {
    let clock = world.clock();
    let catalog = world.catalog();
    let mut asks = FrameAsks::default();
    let FrameAsks {
        pending,
        pending_wound,
        pending_defense,
        pending_recompute,
        kits_done,
        pending_sheath,
    } = &mut asks;
    let mut lay = |unit: Entity, turn: WoundTurn, edge: WoundEdge| {
        let last = pending_wound.entry(unit).or_insert((turn, edge));
        if last.0 <= turn {
            *last = (turn, edge);
        }
    };
    for s in swings.read() {
        // `NO_ANIMATION` suppresses the swing animation only (`0x755130`).
        if s.hit_info & benilla_protocol::messages::hit_info::NO_ANIMATION == 0 {
            pending
                .entry(s.attacker)
                .or_default()
                .push((OneShotReq::Swing(s.hit_info), s.seq));
        }
    }
    for w in spell_wounds.read() {
        let turn = (w.seq, if w.after_kit { 2 } else { 0 });
        lay(w.entity, turn, WoundEdge { crit: false });
    }
    for d in defenses.read() {
        pending_defense.insert(d.victim, d.victim_state);
    }
    for p in precasts.read() {
        let req = match p.kind {
            PrecastKind::End => OneShotReq::TorsoEnd(p.anim_id),
            kind => OneShotReq::Precast(p.anim_id, p.play, kind),
        };
        pending.entry(p.entity).or_default().push((req, p.seq));
    }
    for e in emotes.read() {
        let reqs = pending.entry(e.entity).or_default();
        // A kit's wound id lays the flinch and plays nothing on the base (`0x73b36e`-`0x73b37b`).
        if e.play.kit() && select::is_wound_anim(e.anim_id, catalog) {
            lay(e.entity, (e.seq, 1), WoundEdge::kit(e.anim_id));
        } else {
            reqs.push((OneShotReq::Emote(e.anim_id, e.via_player, e.play), e.seq));
        }
        // The latch follows its own play (`0x73b38e`), before the next kit's.
        if e.play.latches() {
            reqs.push((OneShotReq::Latch(e.anim_id), e.seq));
        }
        if e.play.kit() {
            reqs.push((OneShotReq::KitDone, e.seq));
        }
    }
    // A play on a unit whose model still loads is kept, the last one, for its first pick (`0x738637`).
    for (&unit, reqs) in &*pending {
        let Ok((net, wielded)) = loading.get(unit) else {
            continue;
        };
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        let kept = reqs.iter().filter_map(|&(req, seq)| match req {
            OneShotReq::Swing(hit) => {
                Some((seq, swing_anim(hit, &wielded.copied().unwrap_or_default())))
            }
            OneShotReq::Emote(_, _, play) if play.seat() => None,
            OneShotReq::Emote(id, ..) | OneShotReq::Precast(id, ..) => Some((seq, id)),
            OneShotReq::Latch(_) | OneShotReq::KitDone | OneShotReq::TorsoEnd(_) => None,
        });
        if let Some((_, id)) = kept.max_by_key(|k| k.0) {
            par_commands.command_scope(|mut c| {
                let at = crate::net::MoveEventCue::stamp();
                c.entity(unit).try_insert(super::LoadAnim(id, at));
            });
        }
    }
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
            let (id, via_player, play) = match req {
                OneShotReq::Emote(id, via_player, play) => (id, via_player, play),
                OneShotReq::Precast(id, play, _) => (id, false, play),
                _ => continue,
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
                .and_then(|u| armed_id(u.3, u.2, u.1, clock.now_ms));
            if armed != Some(id) {
                to_mount.push((child.0, (OneShotReq::Emote(id, false, play), seq)));
            }
        }
    }
    for (child, req) in to_mount {
        pending.entry(child).or_default().push(req);
    }
    // In `PlaySeq` order.
    for reqs in pending.values_mut() {
        reqs.sort_by_key(|&(_, seq)| seq);
    }
    for r in recomputes.read() {
        pending_recompute.insert(r.entity, (r.anim_id, r.play));
    }
    kits_done.extend(pending_recompute.keys().copied());
    kits_done.extend(effect_adds.read().map(|a| a.entity));
    for r in sheath_requests.read() {
        pending_sheath.insert(r.entity, *r);
    }
    let cost = DriveCost {
        on: anim_cost_enabled(),
        ..default()
    };
    let cx = world.cx(&asks, clock, &cost);
    units.par_iter_mut().for_each(|item| {
        par_commands.command_scope(|mut commands| {
            drive_unit(&cx, &mut commands, &mut swaps.borrow_local_mut(), item);
        });
    });
    sheath_swaps.write_batch(swaps.drain());
    let (rows, resting) = (cost.rows.into_inner(), cost.resting.into_inner());
    if cost.on && rows > 0 {
        static FRAME: AtomicU32 = AtomicU32::new(0);
        // About once a second at 60 fps.
        if FRAME.fetch_add(1, Ordering::Relaxed).is_multiple_of(64) {
            eprintln!("[anim-cost] rows={rows} resting={resting}");
        }
    }
}

/// The re-pick a sequence's completion makes inside the key walk (`0x73b510`, called from the drain
/// at `0x832415`): each unit [`crate::units::scene_keys::EndedUnits`] lists is driven again on the
/// walk's clock, so its next sequence starts on this frame's time and not a millisecond past it
/// (`0x826bc2`). Then the walk resumes from the end it stopped at (`0x83241f`-`0x832424`): the keys
/// at the new sequence's start fire this frame, unless the end fell on the frame's own time.
pub(crate) fn drive_ended_units(
    mut commands: Commands,
    mut ended: ResMut<crate::units::scene_keys::EndedUnits>,
    mut units: Query<UnitData, Driven>,
    world: DriveWorld,
    frames: Query<(&GlobalTransform, Option<&benilla_world::rig_anim::RigPose>)>,
    placed: benilla_world::rig_anim::KeyPlace,
    mut keys: MessageWriter<super::AnimSoundEvent>,
    mut sheath_swaps: MessageWriter<SheathSwapMessage>,
    mut swaps: Local<Vec<SheathSwapMessage>>,
) {
    let clock = world.clock();
    let clock = AnimClock::in_walk(clock.now_ms, clock.prev_ms);
    let (asks, cost) = (FrameAsks::default(), DriveCost::default());
    let cx = world.cx(&asks, clock, &cost);
    for end in ended.0.drain(..) {
        let slots = |p: &AnimPlayer| -> Vec<(u16, Option<u16>, i64)> {
            p.armed_bones()
                .iter()
                .map(|(bone, s)| (*bone, s.current.clip, s.current.start_ms))
                .collect()
        };
        let Ok(mut item) = units.get_mut(end.unit) else {
            continue;
        };
        // The walk's hold comes off: 12340 marks no loop ended (`0x832046`-`0x83204f`).
        if end.held_ms.is_some() {
            if let Some(root) = item.2.bone_mut(0) {
                root.current.ended = false;
            }
        }
        let was = slots(&item.2);
        drive_unit(&cx, &mut commands, &mut swaps, item);
        // A finished one-shot's pass only puts its mode down and leaves the base's pick to the
        // next; the callback makes that pick itself (`0x73ba72`).
        if let Ok(item) = units.get_mut(end.unit) {
            if item.3.mode == Mode::Gait && item.3.gait.is_none() {
                drive_unit(&cx, &mut commands, &mut swaps, item);
            }
        }
        let (Ok(mut item), Ok((at, pose))) = (units.get_mut(end.unit), frames.get(end.unit)) else {
            continue;
        };
        // A passenger's loop on a key bone comes back at the end of what cut it (`0x757280`).
        item.2.resume_vehicle_rides(item.1, &clock);
        let (anims, player) = (item.1, &*item.2);
        let at = placed.of(end.unit).unwrap_or(*at);
        let root = pose.and_then(|p| placed.frame(p));
        let frame = super::EventFrame {
            world: &at,
            rig: pose.zip(root.as_ref()),
        };
        for slot in slots(player) {
            // A sequence just armed starts now; a loop that plays on takes up its next pass.
            let from_ms = if !was.contains(&slot) {
                Some(end.from_ms)
            } else {
                end.held_ms.filter(|_| slot.0 == 0)
            };
            if let Some(from_ms) = from_ms {
                player.resume_keys(slot.0, anims, from_ms, clock.now_ms, |clip, ev| {
                    super::events::fire_clip_event(clip, end.unit, ev, &frame, &mut keys);
                });
            }
        }
    }
    sheath_swaps.write_batch(swaps.drain(..));
}

/// The whiff slow-down: a miss, dodge or evade plays the rest of the swing at 0.5. Deviation: the
/// reference writes bone 0's rate blindly; we scope it to the swing's own bones, because a moving
/// attacker's gait would otherwise slow too. A stop leaves the swing on the torso and the base at
/// one time (`0x73901d`-`0x73909d`), so both slow and end together. The id is re-checked, as
/// `Mode::Swing` also holds non-swing one-shots.
fn slow_swing(drv: &AnimDriver, player: &mut AnimPlayer, clock: &AnimClock) {
    let torso = drv
        .overlay
        .filter(|ov| is_swing_id(ov.id))
        .map(|ov| ov.bone);
    let base = matches!(drv.mode, Mode::Swing { id: m, .. } if is_swing_id(m)).then_some(0);
    for bone in torso.into_iter().chain(base) {
        player.set_bone_speed(bone, 0.5, clock.now_ms);
    }
}

/// Plays what the units' keys start on them, in the keys' order: a combat key runs its whole round
/// in its handler (`0x756240` at `0x7326ce`), a grab or a throw the passenger's held move
/// (`0x747990`). The handlers run inside the time advance (`0x79ac08`), the scene's clock already
/// moved, so each clip starts on this frame's time and the animate behind it (`0x79ac13`) poses it.
pub(super) fn play_keys(
    mut commands: Commands,
    mut plays: MessageReader<KeyPlay>,
    mut units: ParamSet<(Query<UnitData, Driven>, Query<wound::Struck, Driven>)>,
    world: DriveWorld,
    mut sheath_swaps: MessageWriter<SheathSwapMessage>,
    mut swaps: Local<Vec<SheathSwapMessage>>,
) {
    let clock = world.clock();
    let clock = AnimClock::in_walk(clock.now_ms, clock.prev_ms);
    let cost = DriveCost::default();
    for play in plays.read() {
        let (unit, asks) = match *play {
            KeyPlay::Slow(attacker) => {
                if let Ok(mut item) = units.p0().get_mut(attacker) {
                    slow_swing(&item.3, &mut item.2, &clock);
                }
                continue;
            }
            KeyPlay::Flinch { victim, hit_info } => {
                let catalog = world.catalog();
                if let Ok(unit) = units.p1().get_mut(victim) {
                    wound::strike(victim, unit, hit_info, catalog, &world.session_rng, &clock);
                }
                continue;
            }
            KeyPlay::Defense(d) => {
                let mut asks = FrameAsks::default();
                asks.pending_defense.insert(d.victim, d.victim_state);
                (d.victim, asks)
            }
            KeyPlay::Moved(unit) => (unit, FrameAsks::default()),
        };
        if let Ok(item) = units.p0().get_mut(unit) {
            let cx = world.cx(&asks, clock, &cost);
            drive_unit(&cx, &mut commands, &mut swaps, item);
        }
    }
    sheath_swaps.write_batch(swaps.drain(..));
}

/// The last anim trace line per traced unit; the trace writes only on change.
static ANIM_TRACE_LAST: LazyLock<Mutex<HashMap<Entity, String>>> = LazyLock::new(Default::default);

/// The frame's shared inputs to [`drive_unit`], read-only across the parallel pass.
struct UnitCx<'a> {
    stopped: &'a Query<'a, 'a, (), With<AnimRateFreeze>>,
    mount_hosts: &'a Query<'a, 'a, HostData>,
    asks: &'a FrameAsks,
    creatures: Option<&'a crate::units::entities::Creatures>,
    vehicle_tables: Option<&'a crate::units::vehicle::VehicleTables>,
    classes: Option<&'a crate::runtime::chr_classes::ChrClassTable>,
    spells: Option<&'a crate::frames::action::Spells>,
    catalog: Option<&'a AnimDataCatalog>,
    net: &'a NetCommands,
    emote_sounds: Option<&'a EmoteSounds>,
    loot_kneel: Option<&'a crate::frames::loot::LootKneel>,
    names: Option<&'a crate::units::names::NameCache>,
    /// The interact target's unit.
    interact: Option<Entity>,
    session_rng: &'a benilla_assets::AnimRng,
    /// This pass is not the scene walk's, and there is one ([`AnimDriver::unwalked`]).
    unwalked: bool,
    clock: AnimClock,
    cost: &'a DriveCost,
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
        asks:
            FrameAsks {
                pending,
                pending_wound,
                pending_defense,
                pending_recompute,
                kits_done,
                pending_sheath,
            },
        creatures,
        vehicle_tables,
        stopped,
        classes,
        spells,
        catalog,
        net,
        emote_sounds,
        loot_kneel,
        names,
        interact,
        session_rng,
        unwalked,
        clock,
        cost,
    } = *cx;
    let (
        entity,
        anims,
        mut player,
        mut drv,
        spline,
        remote,
        movement,
        speeds,
        store,
        wielded,
        cast_hold,
        casting,
        facing_step,
        (
            (engaged, attack_sent),
            (auto_repeat, ranged_hold),
            is_self,
            mount_body,
            creature_swimming,
            nock_latched,
            transform,
            move_modes,
            (aura_nodes, frozen, mount_child, load_anim, load_seat, model_asked),
            mut unit_rng,
            (seat_pose, seat_loop, vehicle, passenger),
            fresh_spawn,
            anim_effects,
            kit_fx,
            (
                swap_replay,
                spline_tier,
                spline_drowns,
                body,
                mount_anim,
                monster_move_cue,
                move_event_cue,
                net_entity,
                repick_cue,
                destroyed_dying,
            ),
        ),
    ) = item;
    let mount_anim = mount_anim.map_or(select::MOUNT, |m| m.0);
    drv.flinch = None;
    drv.unwalked = unwalked;
    let engaged = engaged || attack_sent;
    let repick_cue = repick_cue.copied().unwrap_or_default();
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
        monster_move,
        move_event,
    ) = match mount_body {
        // The mount model resolves on the rider's tier, the unit's own (`0x7176f0`): a fly-tier
        // rider's drake asks for FlyStand. Deviation: the reference resolves the request on the
        // rider's own model first and hands that result to the mount's resolve; this resolves once,
        // on the mount, which differs only where the rider's model folds the request elsewhere.
        Some(mb) => match mount_hosts.get(mb.host) {
            Ok((
                s,
                r,
                m,
                sp,
                f,
                sw,
                md,
                t,
                host_self,
                _,
                host_store,
                host_tier,
                host_body,
                host_move,
                host_move_event,
            )) => (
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
                host_move,
                host_move_event,
            ),
            Err(_) => (
                None, None, None, None, None, false, None, 1.0, false, 0, None, None, None,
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
            monster_move_cue,
            move_event_cue,
        ),
    };
    let monster_move = monster_move.map_or(0, |c| c.0);
    let MoveEventCue(move_event, found) = move_event.copied().unwrap_or_default();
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
    // A unit killed seated, or raised the dynamic dead bit, plays no death and picks none
    // (`0x729277`-`0x72929d`, `0x724089`-`0x7240a3`), until its seat state goes to 5 or 0
    // (`0x748ce3`-`0x748cf2`).
    let dies = store_dead && drv.death_owed.is_none();
    let flags2 = store.map_or(0, |s| s.0.unit_flags2());
    // The feign flag's play (`0x73c639`) and stand state 7's (`0x73f130`) ask for no seat; a model
    // that loads over them saw neither.
    let lies_down = store_dead
        && (flags2 & crate::net::UNIT_FLAG2_FEIGN_DEATH != 0
            || store.is_some_and(|s| s.0.unit_stand_state() == 7));
    let lay_down = std::mem::replace(&mut drv.lies_down, lies_down);
    let lies_now = lies_down && !lay_down && drv.passed;
    let was_in_seat = drv.dead_in_seat;
    drv.dead_in_seat = store_dead
        && !lies_now
        && match passenger.map(|p| p.state) {
            Some(crate::units::vehicle::SEATED) if dies => {
                !crate::player::death::runs_death_anim(true, flags2)
            }
            None | Some(0 | 5) => false,
            Some(_) => drv.dead_in_seat,
        };
    let keeps_seat = drv.dead_in_seat;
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
    let dead = store_dead && !keeps_seat || !dying_kits.is_empty() || dying_recompute.is_some();
    // The first qualifying anim-kit effect overrides the base pick (`0x71e400`): newest first.
    let kit_override = anim_effects.and_then(|e| e.picked());
    // A spell's clear re-picks (`0x73c20b`), ahead of this pass's plays, which read the effect gone; a
    // kit's or the list's leaves the anim playing (`0x744cd0`, `0x744b62`).
    let clears = anim_effects.map_or(0, |e| e.spell_clears());
    let kit_left = std::mem::replace(&mut drv.kit_clears, clears) < clears && drv.passed;
    // A dying kit's anim too, for a unit alive and lying in it (`0x73b717`).
    let lies_on = std::mem::take(&mut drv.kit_lies) && !dead && !kit_left;
    // A death starts the body's stopped clock (`0x729220`).
    let frozen = frozen
        && !(dies && {
            commands.entity(entity).try_remove::<AnimRateFreeze>();
            true
        });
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
    let kit_gone = drv
        .kit_on_base
        .filter(|&k| override_id != Some(k) && !kit_left);
    // Latched before the death override so an early return still consumes the edge: a unit
    // that mounts and dies in one frame must not arm Mount over Death later.
    let mount_edge = std::mem::replace(&mut drv.mount_display, mount_display) != mount_display;
    // The model's first pass, 12340's re-pick at its load (`0x73e9a0`): a unit already dead there
    // takes the dead pose, and one that dies on a later pass owes its death play (`0x73af80`).
    let first = !std::mem::replace(&mut drv.passed, true);
    drv.death_owed = store_dead.then(|| {
        // The seat's exit plays it on a unit at no health, whatever the torso held.
        if keeps_seat {
            store.is_some_and(|s| s.0.unit_is_dead())
        } else if lies_now && was_in_seat {
            true
        } else {
            drv.death_owed.unwrap_or(!first)
        }
    });
    // Every other play is refused on a dead unit (`0x73864f`): the seat's anims play on.
    if keeps_seat && !dead {
        if player.root_clip().is_none() {
            // A model holds its Stand from its load.
            play::cut_loop(
                &mut player,
                anims,
                STAND,
                catalog,
                rng,
                &mut drv.loop_end,
                &clock,
            );
        }
        if drv.overlay.is_some_and(|ov| {
            player
                .bone(ov.bone)
                .filter(|s| s.current.clip == Some(ov.clip))
                .is_none_or(|s| !ov.looping && s.current.is_finished(clock.now_ms))
        }) {
            retire_overlay(&mut drv, &mut player, &clock);
        }
        drv.repick_cue = repick_cue;
        drv.pick_key = None;
        return;
    }
    let path = body.and_then(crate::net::path_gait);
    let mut mv = unify(
        movement,
        remote,
        spline,
        path,
        creature_swimming,
        move_modes,
    );
    // The stamps of the re-picks called since the last pass.
    let cue_before = std::mem::replace(&mut drv.repick_cue, repick_cue);
    let stand_told = (repick_cue.stand != cue_before.stand).then_some(repick_cue.stand);
    let always_told = (repick_cue.always != cue_before.always).then_some(repick_cue.always);
    let enter_told = (repick_cue.enter != cue_before.enter).then_some(repick_cue.enter);
    let told = stand_told.max(always_told).max(enter_told);
    // One ahead of the model's load is the load's own pick (`0x73e9a0`).
    let interact_told = !first && repick_cue.interact != cue_before.interact;
    // The move events since the last pass; the polled turn joins them below.
    let own_event = drv.moves.is_new(move_event);
    let landed = drv.moves.landing(found);
    // A seat's exit leaves its landing no play and no re-pick (`0x73d2f9`, `0x73d2fe`), and a seat
    // exit's own fall lands loud (`0x73d332`), past the quiet landing's re-pick.
    let exiting = seat_pose.is_some_and(|p| p.exits);
    let quiet = landed.is_some_and(|l| l.repicks) && !exiting && !drv.fall_loud;
    let mut moved = drv
        .moves
        .take((move_event, monster_move), found.landed, quiet, mv.path);
    // A halt's last event picks with the forward or backward move still set (`0x6e9a3a`, ahead of
    // `0x6e9a43`); any later event reads the halted word.
    if moved {
        drv.halted_walk = found.walk.filter(|_| own_event);
    }
    if let Some((walk, speed)) = drv.halted_walk {
        mv.flags |= walk;
        mv.base_speed = Some(speed);
    }
    let past_landing = own_event && found.past_landing;
    // A unit without a controller poses from its `UNIT_FIELD_BYTES_1` stand-state byte; our own
    // avatar's controller overlays its in-flight request.
    if movement.is_none() {
        mv.stand_state = store.map_or(0, |s| s.0.unit_stand_state());
    }
    // No sit/sleep/kneel pose holds in the saddle (the standState leg's `[+0x98c]==0` gate).
    if mounted {
        mv.stand_state = 0;
    }
    // A live passenger holds its seat state's anims (`0x7385c0`), out of any stand state.
    let seat = seat_pose.copied().filter(|_| !dead);
    // A passenger's ride loop on this vehicle's base.
    let ride = seat_loop.and_then(crate::units::vehicle::VehicleSeatLoop::active_anim);
    let mut seat_left = None;
    let seat_changed = seat != drv.seat;
    if seat_changed {
        // A new seat state clears the start flags (`0x748e4a`) and a living unit's key bone
        // (`0x748cdc`). An exit's end runs `0x74b9c0` while alive (`0x748d0d`): on the ground or
        // under the seat's forcing flag it plays its anim, a run's JumpEnd as JumpLandRun; else
        // Fall 40 in a fall and the swim idle 41 swimming.
        if drv.overlay.is_some_and(|ov| !dead || ov.picked) {
            retire_overlay(&mut drv, &mut player, &clock);
        }
        let left = drv.seat.filter(|s| s.exits || s.end.is_some());
        let left = left.filter(|_| seat.is_none() && !dead);
        let forced = |s: &crate::units::vehicle::SeatPose| s.end_forced && s.end.is_some();
        let play = left.filter(|s| !forced(s)).map(|_| {
            if mv.flags.intersects(move_flags::FALLING) {
                Some(select::FALL) // `0x74b9e7`
            } else {
                // `0x74ba08`
                (mv.flags.intersects(move_flags::SWIMMING)).then_some(select::SWIM_IDLE)
            }
        });
        // `0x74ba1f`: a flyer's end plays nothing either.
        let grounded = play == Some(None) && !mv.flags.intersects(move_flags::FLYING);
        drv.seat_end = left.filter(|s| grounded || forced(s)).and_then(|s| {
            s.end.map(|e| {
                // JumpEnd 39 and JumpLandRun 187 (`0x748d1d`-`0x748d2e`).
                if e == 39 && mv.flags.intersects(move_flags::ANY_MOVE) {
                    187
                } else {
                    e
                }
            })
        });
        seat_left = play.filter(|_| drv.seat_end.is_none());
        drv.seat = seat;
        drv.seat_lower_spent = false;
        drv.seat_upper_spent = false;
        drv.arm.ended = [false; 2];
    }
    spend_seat_starts(&mut drv);
    let seat_tier = |id: u16| match catalog.filter(|_| anim_tier != 0) {
        Some(cat) => anims.resolve_tier(id, anim_tier, cat),
        None => id,
    };
    // An exit's end is a single base play (`0x74b9c0`), so any mode change or move event
    // supersedes it rather than replaying it after.
    if let Some(end) = drv.seat_end {
        let end_id = seat_tier(end);
        if drv.mode != Mode::Gait || (drv.gait == Some(end_id) && moved) {
            drv.seat_end = None;
            if drv.gait == Some(end_id) {
                drv.gait = None;
            }
        }
    }
    // The base's seat anim: the start until it ends or is cut, then the loop (`0x747b20`); an
    // exit's end once, after. A start spent by the torso's end plays on (`0x74854d`).
    let gait = drv.gait;
    let runs = |s: &u16| gait == Some(seat_tier(*s));
    let mut seat_start_ended = false;
    let lower_start = seat
        .and_then(|s| s.lower[0])
        .filter(|s| !drv.seat_lower_spent || runs(s));
    if let Some(start) = lower_start.or(drv.seat_end) {
        let start_id = seat_tier(start);
        // Only a clip the model lacks altogether is spent at once; a resolved clip (including a
        // looping fallback) plays once until its end (`0x7484e0`).
        let missing = anims.find(resolved(anims, start_id, catalog).id).is_none();
        if missing
            || drv.gait == Some(start_id)
                && oneshot_finished(&player, anims, start_id, catalog, clock.now_ms)
        {
            drv.base_ended |= !missing;
            if lower_start.is_some() {
                seat_start_ended = !missing && !seat_changed;
                drv.seat_lower_spent = true;
            } else {
                drv.seat_end = None;
            }
            drv.gait = None;
        }
    }
    // The upper anim of a seat without a lower one is the base's (`0x7485b0`), its start once.
    let upper_only = seat.filter(|s| !s.holds_base());
    if let Some(start) = upper_only.and_then(|s| s.upper[0]).map(seat_tier) {
        let missing = anims.find(resolved(anims, start, catalog).id).is_none();
        if !drv.seat_upper_spent
            && (missing
                || drv.gait == Some(start)
                    && oneshot_finished(&player, anims, start, catalog, clock.now_ms))
        {
            drv.seat_upper_spent = true;
            drv.gait = None;
        }
    }
    let seat_upper = upper_only.and_then(|s| {
        let id = s.upper_anim(drv.seat_upper_spent)?;
        Some((id, !drv.seat_upper_spent && s.upper[0] == Some(id)))
    });
    let gait = drv.gait;
    let runs = |s: &u16| gait == Some(seat_tier(*s));
    let seat_once = seat
        .and_then(|s| s.lower[0])
        .filter(|s| !drv.seat_lower_spent || runs(s))
        .or(drv.seat_end.filter(|_| seat.is_none()));
    let seat_pose = seat_once.or_else(|| seat.and_then(|s| s.lower[1]));
    let seat_once = seat_once.map(seat_tier);
    // The creep vis flag off the unit's own descriptor (`[[unit+0x110]+0x213] & 2`), never
    // predicted: the crouch lands with the server's aura.
    mv.stealthed = store.is_some_and(|s| s.0.unit_is_stealthed());
    let moving = mv.flags.intersects(move_flags::ANY_MOVE);
    let falling = mv.flags.intersects(move_flags::FALLING);
    let last_fall = std::mem::replace(&mut drv.fall, mv.fall);
    // A far fall latched on one under way, which a status written over a landed unit is not
    // (`0x6eb32a` -> `0x73ad00`).
    let far = mv.flags.intersects(move_flags::FALLING_FAR);
    let latched_far = std::mem::replace(&mut drv.near_fall, falling && !far) && falling && far;
    // Resting: Gait mode, nothing in flight or pending, grounded and still.
    if cost.on {
        cost.rows.fetch_add(1, Ordering::Relaxed);
        if drv.mode == Mode::Gait
            && drv.overlay.is_none()
            && drv.sheath_swap.is_none()
            && player
                .armed_bones()
                .iter()
                .all(|(_, s)| s.outgoing.clip.is_none())
            && !first
            && !mount_edge
            && cast_hold.is_none()
            && !moving
            && !falling
            && last_fall.is_none()
            && !pending.contains_key(&entity)
            && !pending_wound.contains_key(&entity)
            && !pending_defense.contains_key(&entity)
            && !pending_sheath.contains_key(&entity)
        {
            cost.resting.fetch_add(1, Ordering::Relaxed);
        }
    }
    // The jump event or a knockback's, a second one inside the frame too (`0x73ed7b`, `0x73eda7`);
    // a model first loaded over a fall under way saw none, and its load re-picks (`0x73e9a0`).
    let launches = !first
        && matches!(mv.fall, Some(FallStart::Jump(_) | FallStart::Knockback(_)))
        && mv.fall != last_fall;
    // Whether the fall stage claims every re-pick (`0x723350`). It also gates the deferred-cache
    // consumer: a parked clip never plays mid-air.
    let falls = mv.air().falls;
    // A landing with an anim (`0x73d320`-`0x73d32e`), a seat exit's fall landing loud whatever it is:
    // the landing alone clears its bit (`0x73d2c5`, `0x73d332`).
    let touchdown = landed.is_some_and(|l| std::mem::take(&mut drv.fall_loud) || l.loud);
    drv.fall_loud |= seat_left == Some(Some(select::FALL)); // `0x74b9f9`

    // The unit as its landing found it; with none told, as it is.
    let walked = mv.path.is_some();
    let landing = landed.map_or(mv, |l| {
        let held = move_flags::SWIMMING | move_flags::FLYING | move_flags::ROOT;
        let decides = move_flags::ANY_MOVE | move_flags::WALKING | held;
        // A server-moved unit's word lacks the swim its depth gives it.
        let derived = if walked {
            mv.flags & move_flags::SWIMMING
        } else {
            move_flags::MoveFlags::empty()
        };
        MovementState {
            flags: l.flags & decides | mv.flags & !decides | derived,
            base_speed: Some(l.speed),
            ..mv
        }
    });
    if launches || landed.is_some() || !falls {
        drv.fall_picked = false;
    }
    // The move event's direct play of the arc's anim is due once, as the arc takes it; a model
    // swapped mid-arc plays its old anim again instead (`0x73e765`).
    let arc = current_special(&mv).filter(|s| s.is_arc());
    let arc_start =
        std::mem::replace(&mut drv.last_arc, arc) != arc || launches || landed.is_some();
    let arc_start = arc_start && swap_replay.is_none() && !first;
    // A stationary unit easing its yaw reads as turning (`0x73e33f`, `0x73e35a`), so it shuffles
    // where no cast or Ready idle is picked ahead, and each return to Stand re-rolls the fidget. A
    // positive step is counterclockwise, turning left.
    let latches = !mv.flags.intersects(move_flags::TURN_LATCH_VOID) && mv.stand_state == 0;
    let turns = move_flags::LEFT | move_flags::RIGHT;
    let eases = latches && facing_step.is_some() && !mv.flags.intersects(turns);
    let dirs = mv.flags & move_flags::DIRECTIONS;
    let travelled = std::mem::replace(&mut drv.travelled, dirs);
    let halts = move_event::stops_between(travelled, dirs, eases);
    if let Some(step) = facing_step.filter(|_| latches) {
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

    // The stand-state seed lasts one pass (`0x73acf1`), this one: `0x740068` seeds the previous
    // stand state past the last so the first pick enters the pose.
    if fresh_spawn {
        commands
            .entity(entity)
            .remove::<benilla_session::net::FreshSpawn>();
        drv.anim_stand_state = 10;
    }

    // The creature template's `type_flags`, keyed by `OBJECT_FIELD_ENTRY`; 0 when not received.
    let template = store
        .and_then(|s| s.0.object_entry())
        .zip(names)
        .and_then(|(entry, n)| n.creature_record(entry));
    let type_flags = template.map_or(0, |r| r.type_flags);
    let gate = SheathGate {
        catalog,
        wielded,
        class_flags: class_flags(store, classes),
        never_sheathe: !is_self && type_flags & NEVER_SHEATHE != 0,
    };
    if let Some(creatures) = creatures {
        drv.arm
            .set_display(net_entity.and_then(|n| n.display_id), |d| {
                creatures.plays_whole_body(d)
            });
    }
    if let Some(l) = load_anim {
        commands.entity(entity).try_remove::<super::LoadAnim>();
        drv.load_anim = Some(l.0);
    }
    if let Some(l) = found.landed.filter(|l| first && l.loud && !exiting) {
        // A landing on a model still loading is kept for its first pick (`0x73d387`), over an anim
        // asked for before it: each ask takes the one slot (`0x7395a6`).
        if model_asked.is_some_and(|asked| l.stamp > load_anim.map_or(asked.0, |a| a.1)) {
            let landing = MovementState {
                flags: l.flags,
                base_speed: Some(l.speed),
                ..mv
            };
            drv.load_anim = select::jump_land_pick(&landing, walk).or(drv.load_anim);
        }
    }
    drv.arm.armed = false;
    drv.arm.mount = mount_body.is_some();
    let frozen = mount_child.map_or(frozen, |m| stopped.contains(m.0));
    // Under `0x20000` a rider takes the request itself, not its mount's pose (`0x738d1a`-`0x738d3a`).
    let saddled = mounted && !drv.arm.whole_body();
    // The sequences that played out end before anything re-picks. The end of a lock re-picks over
    // whatever it refused (`0x73b510`): a pose holds at its loop, an arc is chosen anew.
    let ended = play::end_finished(&mut drv, &player, anims, catalog, clock.now_ms);
    if ended.is_some() {
        match drv.mode {
            Mode::Entering(sp @ select::Special::Pose(_))
            | Mode::Looping(sp @ select::Special::Pose(_)) => drv.mode = Mode::Entering(sp),
            // A tier transition's end plays its own anim below, no pick.
            Mode::Gait if ended == Some(play::LockEnd::Tier) => {}
            Mode::Gait => drv.pick_key = None,
            Mode::Swing { .. } => {}
            _ => {
                drv.mode = Mode::Gait;
                drv.gait = None;
            }
        }
    }
    // A clock that starts again (`0x6f8839`) and a rider that leaves (`0x7577e0`) re-pick over what
    // was refused, a stand state already stored at its loop.
    let thawed = std::mem::replace(&mut drv.arm.frozen, frozen) && !frozen;
    if (drv.arm.leave_ride(ride.is_some()) || thawed) && !drv.arm.closed() {
        let pose = current_special(&mv)
            .filter(|s| matches!(s, select::Special::Pose(_)) && seat_pose.is_none());
        drv.mode = match (pose, drv.mode) {
            (Some(sp), Mode::Entering(at) | Mode::Looping(at)) if sp == at => drv.mode,
            (Some(sp), _) => Mode::Entering(sp),
            (None, Mode::Gait) => Mode::Gait,
            (None, _) => {
                drv.gait = None;
                Mode::Gait
            }
        };
        drv.pick_key = None;
    }
    // A tier transition's end plays Settle (`0x73b98c`-`0x73b996`), ahead of this pass's plays.
    if ended == Some(play::LockEnd::Tier) && !dead {
        mode::play_direct_base(
            &mut drv,
            &mut player,
            anims,
            catalog,
            rng,
            select::SETTLE,
            override_id,
            override_raw,
            anim_tier,
            &clock,
        );
    }
    // So does a ride loop take the base back.
    if ended.is_some() && !dead {
        play::play_rides(
            &mut drv,
            &mut player,
            anims,
            seat_loop,
            relaxed,
            catalog,
            rng,
            &clock,
        );
    }
    // Death overrides every state: the dead pose, armed on an edge and held.
    if dead {
        mode::stow_for_stand(&mut drv, mv.stand_state, mounted, is_self, gate, net);
        let tier = anim_tier;
        let torso = drv.gait;
        let falling = mv.flags.intersects(move_flags::FALLING);
        // A server path's drop reads as a fall here (docs/deviations/bugs.md, "Falling path"), but the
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
                    let root = player.root()?;
                    // A looping clip ends each time round, and asking for it again changes nothing.
                    let fin = root.current.is_finished(clock.now_ms);
                    let ended = fin || root.current.completions(clock.now_ms) > 0;
                    let next =
                        select::death_follow(select::behavior_of(torso, catalog), run.falls)?;
                    // Dead and Drowned are asked for as they are, off the tier (`0x73b74a`,
                    // `0x73b79c`).
                    let play = match next {
                        6 | 132 => AnimPlayFlags(AnimPlayFlags::NO_TIER),
                        _ => AnimPlayFlags::default(),
                    };
                    (ended && (next != torso || fin)).then_some((next, play))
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
            } else if drv.death_owed == Some(true) && !keeps_seat {
                // A destroyed unit's movement went with its disable (`0x4d7682`, `0x4d76be`).
                let id = destroyed_dying
                    .map_or_else(|| select::death_play(mv.flags, spline_drowns), |d| d.0);
                Some((id, AnimPlayFlags::default(), false))
            } else {
                pose_after(torso).map(|id| (id, AnimPlayFlags::default(), false))
            };
        // 12340 bug: a death under a tier transition is refused (`0x7386c7`) and nothing plays it
        // after (`0x73864f` refuses the successor); here it plays at the transition's end.
        let waits = arm.is_some_and(|(id, ..)| drv.arm.refuses(id, catalog)) && !drv.arm.closed();
        if store_dead && !waits {
            // One refused under a passenger's anim (`0x738695`) is lost: the re-pick as the ride
            // ends takes the dead pose (`0x7578ba`).
            drv.death_owed = Some(false);
        }
        if let Some((id, mut play, restart)) = arm.filter(|&(id, ..)| !drv.arm.refuses(id, catalog))
        {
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
            let main_idx = player.root_clip();
            let main = main_idx.and_then(|idx| anims.clip(idx).map(|c| (idx, c)));
            // A follow held at the end of the clip already resting there moves nothing: replaying
            // it would fire that clip's event keys again.
            let rests = follows
                && dir.dir_flags == 3
                && main.is_some_and(|(_, c)| {
                    let done = player
                        .root()
                        .is_some_and(|s| s.current.is_finished(clock.now_ms));
                    c.anim_id == dir.id && done
                });
            let head_idx = anims.find_index(dir.id).or_else(|| anims.find_index(STAND));
            if let Some(head_idx) = head_idx.filter(|_| !rests) {
                let head_anim_id = anims.clips[head_idx as usize].anim_id;
                // A witnessed death rolls its variation; a streamed-in corpse takes the head.
                let settle = first && !restart;
                // A pose after a dead or dying anim keeps its variation (`0x738850`-`0x738884`,
                // `0x73ba18`-`0x73ba27`), rolled only where the model has none of that index.
                let kept = main
                    .filter(|_| lying && select::keeps_death_variation(behavior))
                    .and_then(|(old_idx, old)| {
                        let of = |id| {
                            anims
                                .clips
                                .iter()
                                .enumerate()
                                .filter(move |(_, c)| c.anim_id == id)
                        };
                        let variation = of(old.anim_id).position(|(i, _)| i == old_idx as usize)?;
                        of(head_anim_id).nth(variation).map(|(i, _)| i as u16)
                    });
                let clip_idx = match kept {
                    _ if settle => head_idx,
                    Some(kept) => kept,
                    None => anims
                        .pick_variation_index(head_anim_id, rng.draw())
                        .unwrap_or(head_idx),
                };
                let c = &anims.clips[clip_idx as usize];
                let dir_flags = if dir.id == c.anim_id {
                    dir.dir_flags
                } else {
                    0
                };
                player.arm_bone(
                    0,
                    clip_idx,
                    c,
                    ArmParams {
                        requested_id: Some(id),
                        dir_flags,
                        time_ms: 0,
                        rate: 1.0,
                        blend: true,
                        auto_vary: false,
                        replay: 1,
                        looping: Some(c.looping),
                    },
                    &clock,
                );
            }
            // A dead or dying play unsets the key bone's primary and outgoing slots (`0x7391f0`,
            // `0x739312`): the upper overlay, its release fade and any masked wound.
            clear_upper_bone(&mut drv, &mut player, anims.pose.upper_bone, &clock);
            drv.arm.arm(Bone::Base, id, catalog);
            drv.mode = Mode::Gait;
            drv.gait = Some(id);
            drv.deferred = None; // a normal arm clears the cache
            drv.load_anim = None; // `0x738640`

            // The clip's end asks only whether the unit is dead (`0x73b9a4`), so a corpse first seen
            // falling runs on too. The pose a clip's end arms (DeathEndHold, Dead, Drowned) goes past the arm that writes the fall bit (`0x73ba36`-`0x73ba3c`).
            let held = drv
                .death
                .filter(|_| follows && matches!(behavior, 6 | 132 | 472));
            drv.death = store_dead.then(|| DeathRun {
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
                        player
                            .root_clip()
                            .and_then(|idx| anims.clip(idx))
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
        // Leaving death is a re-pick event: the life change (`0x73d56a`) or the dying kit's
        // effect leaving by its spell's clear (`0x73c20b`).
        drv.pick_key = None;
        drv.kit_lies = !store_dead;
        return;
    }
    // A swap mid-fall (`0x73e75a`) plays the old torso anim again on the rebuilt model
    // (`0x73e765`), or a state kit's in its place (`0x738db0`), which holds until the next re-pick.
    let mut replayed = false;
    if let Some(id) = swap_replay.and_then(|r| r.torso).filter(|_| first && falls) {
        let plays = play::base_play_id(id, override_id, catalog);
        if let Some(c) = anims.find(resolved(anims, plays, catalog).id) {
            play::play_requested(
                &mut drv,
                &mut player,
                anims,
                id,
                c.looping,
                relaxed,
                1.0,
                catalog,
                rng,
                override_id,
                override_raw,
                &clock,
            );
            drv.gait = Some(plays);
            replayed = true;
        }
    }

    // The mount transition arms bone 0's primary through `0x826c40`: the build plays the unit's
    // mount animation (`0x73d5d0`) with a cross-fade, the teardown plays 0 Stand without one. Last
    // writer wins, so it displaces a full-body one-shot mid-clip (the mount summon's SpellCastOmni,
    // armed while still unmounted). The key-bone overlay rides it untouched; while mounted re-pins
    // the mount animation on every play, rendered by the gait pin.
    if mount_edge {
        if matches!(drv.mode, Mode::Swing { .. }) {
            drv.mode = Mode::Gait;
        }
        // The mount anim plays directly on bone 0 (`0x73d7d5`, through `0x735820`) before the
        // re-pick (`0x73d8f3`): it cuts what the base held (`0x8269c0`), as the teardown's does.
        drv.arm.end(Bone::Base);
        if !mounted {
            // The teardown cuts to Stand: it pushes blend = false where the build pushes blend =
            // true. The gait re-pick that follows, a base recompute with no id, blends normally,
            // from Stand.
            play::cut_loop(
                &mut player,
                anims,
                STAND,
                catalog,
                rng,
                &mut drv.loop_end,
                &clock,
            );
            drv.arm.arm(Bone::Base, STAND, catalog);
        }
        // Force a fresh pick even for an unchanged id: bone 0 may still hold the displaced
        // one-shot's clip.
        drv.gait = None;
        drv.deferred = None; // a normal arm clears the fast-path cache
    }

    // The loot kneel: self reads `LootKneel`, the open-session latch folded with the target-class
    // filter (which refuses a fishing bobber); a remote reads `UNIT_FLAG_LOOTING` (0x400) set with
    // `0x10000000` clear (`0x7222a0`, `0x71b6b0`). Never mounted (`[+0x98c]==0`); any direction bit
    // (`[+0x7cc]&0xf`) outranks it, so a stationary swimmer kneels mid-tread.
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
    let special = if saddled { None } else { current_special(&mv) };
    if launches && special == Some(Special::Fall) {
        // A knockback plays Fall over a one-shot of the last one's (`0x73edab`), a Fall plays on
        // (`0x738000`).
        if let Mode::Swing { under, .. } = &mut drv.mode {
            *under = under.filter(|sp| *sp != Special::Fall);
            drv.last_special = None;
        }
    }
    if launches && special == Some(Special::Jump) {
        match &mut drv.mode {
            // A path replaced in the air lands nothing (`0x6eb69a`), so its jump asks for the anim
            // that plays (`0x738000`).
            Mode::Entering(Special::Jump) if walked && landed.is_none() => {}
            // Any other jump plays JumpStart from its start, whatever plays (`0x73ed7b`).
            Mode::Entering(Special::Jump) | Mode::Looping(Special::Jump) | Mode::Gait => {
                drv.mode = Mode::Gait;
                drv.gait = None;
            }
            Mode::Swing { under, .. } if *under == Some(Special::Jump) => *under = None,
            _ => {}
        }
        drv.last_special = None;
    }
    // The chain calls loot before standState, after the fall stage: a looting unit kneels
    // rather than sits, but still jumps.
    // A seat's lower anim keeps the base from a stand state too (`0x738e47`).
    let is_pose = |s: &select::Special| matches!(s, select::Special::Pose(_));
    let special = special.filter(|s| !((looting || seat_pose.is_some()) && is_pose(s)));
    if seat_pose.is_some()
        && matches!(&drv.mode,
            Mode::Entering(s) | Mode::Looping(s) if is_pose(s))
    {
        drv.mode = Mode::Gait;
        drv.gait = None;
    }

    // ── Sheath state: the committed cache (`[+0xb5c]`), not the descriptor byte, adopting the byte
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
            &clock,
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
        &clock,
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
    // The precast hold (`[unit+0xa38] & 0x400`): a channel's hold is not one.
    let channel_spell = store.map_or(0, |s| s.0.unit_channel_spell());
    let precast = cast_hold.is_some_and(|h| h.spell_id != channel_spell);
    // Read ahead of this frame's plays, as a latch follows its own play (`0x73b38e`).
    let unsplit = cast_outranks && (precast || drv.arm.latch().is_some());

    // What a base play over a seat's lower anim reads. The precast bit counts out of a channel alone
    // (`0x738a1f`-`0x738a35`).
    let swims = mv
        .flags
        .intersects(move_flags::SWIMMING | move_flags::FLYING);
    let seated_play =
        |drv: &AnimDriver, torso, base: Option<u16>, own_end: bool, kit: bool| mode::SeatedPlay {
            catalog,
            torso,
            base,
            precast: precast && channel_spell == 0,
            ranged: drv.sheath_cur == Some(2),
            whole_body: drv.arm.whole_body(),
            swims,
            own_end,
            kit,
        };

    // The split test's inputs. A facing ease ([`FacingStep`]) stands for the turn latch, which the
    // reference sets out of movement and at stand state 0.
    let split = select::SplitState {
        flags: mv.flags,
        stand_state: mv.stand_state,
        turn_latch: facing_step.is_some()
            && !mv.flags.intersects(move_flags::TURN_LATCH_VOID)
            && mv.stand_state == 0,
        falling: falls,
        cast_anim: cast_hold.is_some(),
        channeling: store.is_some_and(|s| s.0.unit_channel_spell() != 0),
        attacking: engaged,
        seated_lower: seat.is_some_and(|p| p.holds_base()),
    };
    // ── This frame's one-shots, each routed per play from live state (`route_oneshot`): masked
    // onto the SpineLow overlay beside `mode`, or full-body on the base track. A wound is a
    // per-bone secondary that a blended arm on the same bone overwrites (op4 copies over
    // `+0xc4..`), so plays are tracked per bone; a play on the other bone leaves it.
    let pre_state = (drv.mode, drv.gait);
    let mut base_played = false;
    let mut masked_played = false;
    // The stamp of the last torso play, until a re-pick cuts it.
    let mut kit_seq: Option<u64> = None;
    let mut played_oneshot: Option<u16> = None;
    // Read by the parry and the flinch.
    let no_wound_anim = refuses_wound_anim(template, Some(&drv));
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
        // The parry reads the hands through the weapon getter's held read: a disarmed victim
        // parries unarmed.
        let id = defense_anim(
            vs,
            wielded.and_then(|w| w.armed_main()),
            wielded.and_then(|w| w.armed_off()),
            store.is_none_or(|s| s.0.unit_sheath_state() != Some(0)),
        );
        if let Some(id) = id {
            debug!("defense: unit {entity} anim {id} (victimState {vs})");
        }
        id
    });
    // In `PlaySeq` order, defense last: the reference plays it from the deferred impact scan,
    // after every message handler.
    let tier = anim_tier;
    // The id a play arms: its Special remap, then the unit's anim tier unless the kit skips it
    // (`0x73870a`, `0x73875f`).
    let armed_as = |id: u16, play: AnimPlayFlags| {
        let id = play.special(id, wielded);
        match catalog.filter(|_| tier != 0 && play.tier_resolve()) {
            Some(cat) => anims.resolve_tier(id, tier, cat),
            None => id,
        }
    };
    let mut requests: Vec<(Arm, u64)> = pending
        .get(&entity)
        .map(|v| {
            v.iter()
                .map(|&(req, seq)| match req {
                    OneShotReq::Emote(id, _, play) if play.seat() => (Arm::Seat(id), seq),
                    OneShotReq::Swing(hit_info) => {
                        let id = swing_anim(hit_info, &wielded.copied().unwrap_or_default());
                        debug!("swing: unit {entity} anim {id} (hitInfo {hit_info:#x})");
                        (Arm::Play(id, id, false, false), seq)
                    }
                    // The armed-id test compares the record's own AnimID, before the play
                    // seam's Special remap from the held hands.
                    OneShotReq::Emote(id, via_player, play) => {
                        let keeps = play.keep_weapons();
                        (Arm::Play(armed_as(id, play), id, via_player, keeps), seq)
                    }
                    OneShotReq::Latch(id) => (Arm::Latch(id), seq),
                    OneShotReq::Precast(id, play, kind) => {
                        let keeps = play.keep_weapons();
                        (Arm::Precast(armed_as(id, play), id, keeps, kind), seq)
                    }
                    OneShotReq::KitDone => (Arm::KitDone, seq),
                    OneShotReq::TorsoEnd(id) => (Arm::TorsoEnd(id), seq),
                })
                .collect()
        })
        .unwrap_or_default();
    requests.extend(defense.map(|id| (Arm::Play(id, id, false, false), u64::MAX)));
    // The seat anims the model queued while it loaded play ahead of them, in the order asked
    // (`0x834330`). Their rides are asked already.
    if let Some(queue) = load_seat {
        commands.entity(entity).try_remove::<super::LoadSeat>();
        drv.rides = seat_loop.cloned().unwrap_or_default();
        debug!(
            "anim: {entity} loaded, plays its {} queued at {} ms",
            queue.0.len(),
            clock.now_ms
        );
        let asks = queue.0.iter().map(|&ask| (Arm::Queued(ask), 0));
        requests.splice(0..0, asks);
    }
    // The deferred cache (`+0xb88`): the combat stage hands the parked clip back (`0x71e124`) behind
    // the movement stage (`0x7245b9`, `0x7245f7`), so never to a moving unit, and after a stop at the
    // running gait's own end. Fresh requests supersede it. Never mid-air: the fall stage is ahead.
    let gait_runs = drv.mode == Mode::Gait
        && drv
            .gait
            .is_some_and(|g| select::is_locomotion(select::behavior_of(g, catalog)));
    if requests
        .iter()
        .all(|(req, _)| matches!(req, Arm::KitDone | Arm::TorsoEnd(_)))
        && drv.deferred.is_some()
        && !falls
        && !moving
        && !gait_runs
        && live_oneshot(&drv, &player, anims, catalog, clock.now_ms).is_none()
        // Behind an anim-kit effect's melee anim it would only park again.
        && combat_anim(&drv, &player, anims, catalog, clock.now_ms).is_none()
    {
        requests.extend(
            drv.deferred
                .take()
                .map(|id| (Arm::Play(id, id, false, false), 0)),
        );
    }
    let loot_flag =
        !is_self && store.is_some_and(|s| s.0.unit_flags() & select::UNIT_FLAG_LOOTING != 0);
    // The re-picks take their turns among the plays.
    for (at, enters) in [(enter_told, true), (always_told, false)] {
        if let Some(at) = at {
            let turn = requests.partition_point(|&(_, seq)| seq < at);
            requests.insert(turn, (Arm::Repick(enters), at));
        }
    }
    if kit_left {
        requests.insert(0, (Arm::Repick(false), 0));
    }
    // A play ahead of the pass's stand change routes by the state it leaves (`0x73f1be`).
    let split_before = select::SplitState {
        stand_state: drv.anim_stand_state,
        turn_latch: facing_step.is_some()
            && !mv.flags.intersects(move_flags::TURN_LATCH_VOID)
            && drv.anim_stand_state == 0,
        ..split
    };
    let stands_at = stand_told.filter(|_| drv.anim_stand_seen);
    // The stamp of the base's last one-shot of the pass, until a re-pick cuts it.
    let mut base_seq: Option<u64> = None;
    // The combat stage's turn (`0x7245f7`), which keeps a running swing for the melee enter.
    let fights = engaged && !moving && !falls && !looting;
    let mut oneshot_keeps = false;
    // Whether a re-pick came since the base's last arm, so the hold it plays is cut.
    let mut cut = false;
    // The hold whose start latch the last re-pick of the pass read as cleared (`0x722581`).
    let mut over_at_pick = drv.start_over;
    let mut wound = pending_wound.get(&entity).copied();
    for (req, seq) in requests {
        let (id, raw, armed_test, keeps, precast_kind) = match req {
            Arm::Play(id, raw, armed_test, keeps) => (id, raw, armed_test, keeps, None),
            Arm::Precast(id, raw, keeps, kind) => {
                // The spell's cast kit's anim plays on in the hold's place (`0x73b220`-`0x73b263`).
                let playing = armed_id(&drv, &player, anims, clock.now_ms)
                    .filter(|_| !(cut && drv.overlay.is_none()));
                if matches!(kind, PrecastKind::Hold { cast_kit: Some(kit) } if playing == Some(kit))
                {
                    continue;
                }
                // The kit's wound id is a flinch, its start anim a base play whatever it is
                // (`0x73b202`, `0x73b367`-`0x73b37b`).
                if matches!(kind, PrecastKind::Hold { .. }) && select::is_wound_anim(raw, catalog) {
                    if wound.is_none_or(|(turn, _)| turn <= (seq, 1)) {
                        wound = Some(((seq, 1), WoundEdge::kit(raw)));
                    }
                    continue;
                }
                (id, raw, false, keeps, Some(kind))
            }
            Arm::Latch(id) => {
                drv.arm.set_latch(id);
                continue;
            }
            Arm::KitDone => {
                if let Some(h) = cast_hold.filter(|h| h.seq < seq || drv.hold_seen == Some(h.seq)) {
                    drv.start_over = Some(h.seq);
                }
                continue;
            }
            Arm::TorsoEnd(id) => {
                // Its passes are up, so the pass's torso end picks again (`0x737bd0`), as at its own.
                if let Some(ov) = drv.overlay.as_mut().filter(|ov| ov.id == id) {
                    (ov.looping, ov.passes) = (true, 0);
                }
                continue;
            }
            Arm::Queued(ask) => {
                base_played |= play::play_queued_seat(
                    &mut drv,
                    &mut player,
                    anims,
                    ask,
                    seat_loop,
                    relaxed,
                    catalog,
                    rng,
                    &clock,
                );
                continue;
            }
            Arm::Seat(id) => {
                let hold = play::SeatHold::Transit;
                if play::play_seat(
                    &mut drv,
                    &mut player,
                    anims,
                    id,
                    hold,
                    relaxed,
                    catalog,
                    rng,
                    &clock,
                ) {
                    drv.mode = Mode::Swing { id, under: None };
                    drv.gait = None;
                    base_played = true;
                }
                continue;
            }
            Arm::Repick(enters) => {
                if drv.arm.locked() || (cast_outranks && drv.arm.latch().is_some()) {
                    continue;
                }
                let swing = combat_anim(&drv, &player, anims, catalog, clock.now_ms)
                    .filter(|_| fights && cast_hold.is_none_or(|h| h.seq > seq))
                    .filter(|&(_, bone)| !cut_base(&drv, cut, bone, override_id));
                // The enter picks the running swing again (`0x71e0ff`-`0x71e117`), any other pick a
                // parked one (`0x71e124`): either is parked over it at twice its rate (`0x7387d1`).
                if let Some((cur, bone)) = swing.filter(|_| enters || drv.deferred.is_some()) {
                    player.set_bone_speed(bone, 2.0, clock.now_ms);
                    if enters {
                        drv.deferred = Some(cur);
                    }
                    continue;
                }
                drv.pick_key = None;
                drv.deferred = None;
                kit_seq = None;
                base_seq = None;
                cut = true;
                over_at_pick = drv.start_over;
                if let Mode::Swing { id, .. } = drv.mode {
                    // A gait over a melee or cast clip lifts it to the torso (`0x738c77`).
                    if !falls && moving && select::gait_is_locomotion(&mv, walk) {
                        transplant_up(
                            &mut drv,
                            &mut player,
                            anims,
                            catalog,
                            entity,
                            id,
                            select::RUN,
                            &split,
                            &clock,
                        );
                    }
                    drv.mode = Mode::Gait;
                    drv.gait = None;
                }
                continue;
            }
        };
        // The emote player's own test first: an id already armed on the key bone or bone 0 plays
        // nothing, ahead of the lock and the fast path.
        if armed_test && armed_id(&drv, &player, anims, clock.now_ms) == Some(raw) {
            if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "fct",
                    &format!("anim armed-skip unit={entity} id={raw}"),
                );
            }
            continue;
        }
        // The lock first: the play call's head guard returns before routing, the fast path and the
        // dedup, so a locked unit gets no arm and no deferral.
        if drv.arm.refuses(raw, catalog) {
            continue;
        }
        // The combat fast path: a combat clip over a live combat clip is not armed; the current
        // clip's rate doubles (`0x827000`, 2.0) and the request parks in `+0xb88`.
        if let Some((cur, bone)) =
            combat_anim(&drv, &player, anims, catalog, clock.now_ms).filter(|&(_, bone)| {
                select::is_combat_anim(select::behavior_of(id, catalog))
                    && !cut_base(&drv, cut, bone, override_id)
            })
        {
            player.set_bone_speed(bone, 2.0, clock.now_ms);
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
        // A normal arm clears the cache.
        drv.deferred = None;
        let split = match stands_at {
            Some(at) if seq < at => split_before,
            _ => split,
        };
        // A mounted rider plays only its upper-set ids off the full set, on the key bone, and
        // nothing else, but a death, a special attack or anything under `0x20000` on its own base
        // (`0x738cf8`-`0x738d3a`); a mount child plays the clip on its own bone 0.
        // `0x7385c0` runs the attachment override (`0x71e400`) on every base play whose request is
        // not dead or dying (`0x738d6e`); the effective id is what plays, so the dedup below
        // compares it too.
        let requested = id;
        let overridden = play::override_applies(requested, override_id, catalog);
        // Over a seat's lower anim the current anims say where it goes (`0x738bc5`-`0x738ee9`).
        let seated = (split.seated_lower && !mounted).then(|| {
            let torso = torso_asked(&drv, &player, clock.now_ms);
            let base = base_sequence(&drv, &player, anims, clock.now_ms)
                .and_then(|(_, c, p)| Some((c, p?)));
            let play = seated_play(
                &drv,
                torso.map(|p| p.id),
                base.map(|(c, _)| c.anim_id),
                false,
                overridden,
            );
            let slot = torso.or(base.map(|(_, p)| p));
            (play.torso(requested), slot)
        });
        // The slot whose rate and time an effect's anim takes there (`0x71e4ce`, `0x71e543`).
        let seated_slot = seated.and_then(|(_, slot)| slot);
        let seated = seated.map(|(play, _)| play);
        if seated == Some(mode::TorsoPlay::Base) && drv.overlay.is_some() {
            retire_overlay(&mut drv, &mut player, &clock);
        }
        let id = match seated {
            Some(mode::TorsoPlay::Keep | mode::TorsoPlay::Base) => continue,
            Some(mode::TorsoPlay::Request) => requested,
            _ => play::base_play_id(requested, override_id, catalog),
        };
        // The request routes, ahead of the override (`0x738a46`, `0x738db0`).
        let unseated_kit = overridden && seated.is_none();
        let route_id = if unseated_kit { requested } else { id };
        // The model's own fallback walk runs on every arm, a raw kit id's too (`0x832bb7`).
        let dir = resolved(anims, route_id, catalog);
        let behavior = select::behavior_of(dir.id, catalog);
        let masked = if mounted && (drv.arm.whole_body() || select::is_forced_full_body(behavior)) {
            false
        } else if mounted {
            if !route_mounted(behavior).rider_upper {
                continue;
            }
            true
        } else {
            // `0x20000` splits nothing (`0x738aa8`), yet a seat's lower anim moves the base request
            // to the torso (`0x738e47`-`0x738ee9`).
            mount_body.is_none()
                && !unsplit
                && (seated.is_some()
                    || !drv.arm.whole_body()
                        && route_oneshot(dir.id, behavior, &split) == OneShotRoute::Masked)
        };
        // Stand never takes the key bone: split, it goes to bone 0 under it (`0x738c1f`), where a
        // seat's own anim replaces it (`0x738ee2`); else the key bone's clip goes down in its place, as in
        // a Ready idle's and, over a cast, a precast's (`0x73902b`, `0x739049`).
        if id == STAND && split.seated_lower {
            continue;
        }
        let masked = masked && route_id != STAND;
        // The override takes the base's slot and a live torso's (`0x71e4c7`-`0x71e58c`), so nothing goes
        // down; a free torso takes the request (`0x71e52c`).
        let laid = unseated_kit
            .then(|| {
                lay_kit_on_torso(
                    &mut drv,
                    &mut player,
                    anims,
                    catalog,
                    rng,
                    id,
                    override_raw,
                    false,
                    &clock,
                )
            })
            .flatten();
        // A torso play arms the base's slot too (`0x738dc4`, `0x739555`), save over a pick's own anim (`0x738000`).
        if unseated_kit
            && masked
            && play::kit_on_base(
                &drv,
                &player,
                anims,
                id,
                override_raw,
                catalog,
                clock.now_ms,
            ) != KitBase::Runs
        {
            mode::play_direct_base(
                &mut drv,
                &mut player,
                anims,
                catalog,
                rng,
                requested,
                override_id,
                override_raw,
                anim_tier,
                &clock,
            );
            if special.is_some() {
                drv.mode = Mode::Swing { id, under: special };
                drv.gait = None;
            }
            cut = false;
            base_seq = Some(seq);
            base_played = true;
        }
        if let Some(armed) = laid.filter(|_| masked) {
            // The play ends in the hand items' update by the torso's anim (`0x739585`, `0x7381a4`).
            masked_played |= armed;
            kit_seq = Some(seq);
            played_oneshot = Some(id);
            oneshot_keeps = keeps;
            continue;
        }
        let overridden = overridden && !(unseated_kit && masked);
        let (id, dir, behavior) = if unseated_kit && !masked {
            let dir = resolved(anims, id, catalog);
            (id, dir, select::behavior_of(dir.id, catalog))
        } else {
            (route_id, dir, behavior)
        };
        if !masked
            && !mounted
            && !overridden
            && transplant_down(&mut drv, &mut player, anims, catalog, id, special, &clock)
        {
            base_played = true;
            continue;
        }
        // Stand already on bone 0 plays on (`0x738000`), compared on the id last asked for there
        // (`0x82673c`) and not on the fallback it plays.
        if behavior == STAND && drv.mode == Mode::Gait && !masked && !overridden {
            let armed = player.root_clip().and_then(|idx| anims.clip(idx));
            let asked = drv.gait.or(armed.map(|c| c.anim_id));
            if asked == Some(id)
                && armed.is_some_and(|c| c.anim_id == dir.id)
                && base_asked(&drv, &player, anims, clock.now_ms).is_some()
            {
                continue;
            }
        }
        // Same-id dedup: an id still playing in its own slot (`0x73954e`, `0x739572`) is not re-armed
        // (`0x738000`) in its first pass, past which it reads as none (`0x7174b0`, `0x71751f`); a re-pick
        // between re-arms.
        let overlay_live =
            masked && torso_asked(&drv, &player, clock.now_ms).is_some_and(|p| p.id == id);
        let on_base = base_asked(&drv, &player, anims, clock.now_ms);
        let base_live =
            matches!(drv.mode, Mode::Swing { id: m, .. } if m == id) && on_base.is_some();
        // An override already on the base runs on (`0x738000`), on a model that lacks its anim too.
        let kit_base =
            (overridden && !masked).then(|| play::kit_over(on_base, id, override_raw, catalog));
        let kept_override = kit_base == Some(KitBase::Runs);
        // A precast hold is the base's gait, or its start (`0x738000`).
        let hold_live = precast_kind.is_some()
            && !masked
            && !cut
            && drv.mode == Mode::Gait
            && drv.gait == Some(id)
            && on_base.is_some();
        if overlay_live || base_live || kept_override || hold_live {
            if kept_override
                && !base_live
                && !matches!(drv.mode, Mode::Swing { id: m, .. } if m == id)
            {
                // The request takes the base slot without restarting the playing override.
                drv.mode = Mode::Swing { id, under: special };
                drv.gait = None;
                base_seq = Some(seq);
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
        // On the base over a gait a precast's anim is that gait; in the air or over a pose it runs one
        // pass, whose end picks again (`0x73ba72`).
        let gaits = precast_kind.is_some() && id != STAND && !masked && special.is_none() && !falls;
        // The kit's anim is held (`0x7243cc`), its start plays one pass (`0x73bc77`).
        let held = matches!(precast_kind, Some(PrecastKind::Hold { .. }))
            && raw != STAND
            && (masked || gaits);
        let looping_override = overridden && anims.find(dir.id).is_some_and(|h| h.looping);
        let picked = anims.find_index(dir.id).map(|head_idx| {
            if looping_override || held {
                let (idx, c, budget) = roll_loop(anims, head_idx, relaxed, catalog, rng);
                (idx, c, true, budget, Some((idx, 1)))
            } else if dir.id == STAND {
                // Under combat or a cast Stand takes its head variation (`0x737f83`). Its end is its
                // own, not the idle Stand's left on the same clip.
                drv.loop_end = None;
                let (idx, c, passes) = roll_loop(anims, head_idx, relaxed, catalog, rng);
                (idx, c, false, play::single_pass(c, passes), None)
            } else {
                // A loop runs on past its first pass, whose end picks again (`0x83234d`-`0x8323a7`).
                let (idx, c, replay) = roll_oneshot(anims, head_idx, rng);
                let loops = c.looping && !masked;
                (idx, c, loops, replay, loops.then_some((idx, 1)))
            }
        });
        // No split bone (`[+0xd5c] == -1`): a key-bone play arms nothing.
        let upper_bone = anims.pose.upper_bone;
        if masked && (upper_bone.is_none() || (picked.is_none() && mounted)) {
            continue;
        }
        if let (true, Some(bone), Some((clip_idx, c, looping, replay, _))) =
            (masked, upper_bone, picked)
        {
            // Masked: a blended key-bone re-arm (`0x826c40` with blend = true) over the incoming
            // clip's own blendTime (`M2Sequence+0x20`). The full-body route below leaves the key
            // bone as it is.
            let slot = seated_slot.filter(|_| seated == Some(mode::TorsoPlay::Kit));
            let (at, rate) = play::kit_start(slot, id, override_raw, catalog);
            player.arm_bone(
                bone,
                clip_idx,
                c,
                ArmParams {
                    requested_id: Some(id),
                    dir_flags: dir.dir_flags,
                    time_ms: 0,
                    rate,
                    blend: true,
                    auto_vary: false,
                    replay,
                    looping: Some(looping),
                },
                &clock,
            );
            play::seek_bone(&mut player, bone, at, clock.now_ms);
            drv.overlay = Some(Overlay {
                clip: clip_idx,
                bone,
                id,
                looping: held,
                passes: 1,
                picked: false,
                kit: false,
                lifted: false,
            });
            drv.arm.arm(Bone::Key, id, catalog);
            masked_played = true;
            kit_seq = Some(seq);
            played_oneshot = Some(id);
            oneshot_keeps = keeps;
        } else {
            // Full-body: the clip replaces the base on bone 0 even over a Special, last writer
            // wins.
            if let Some((clip_idx, c, looping, replay, window)) = picked {
                drv.loop_end = window;
                let (at, rate) = match kit_base {
                    Some(KitBase::From { at, rate }) => (at, rate),
                    _ => (0.0, 1.0),
                };
                play_clip(
                    &mut drv.arm,
                    &mut player,
                    clip_idx,
                    c,
                    id,
                    dir.dir_flags,
                    looping,
                    replay,
                    looping,
                    rate,
                    catalog,
                    &clock,
                );
                if kit_base.is_some() {
                    play::seek_base(&mut player, at, clock.now_ms);
                }
            }
            if gaits {
                drv.mode = Mode::Gait;
                drv.gait = Some(id);
                drv.gait_rate = 1.0;
            } else {
                drv.mode = Mode::Swing { id, under: special };
                drv.gait = None;
                // The start's latch ends with its one pass (`0x73bc77`).
                if precast_kind == Some(PrecastKind::Start) {
                    drv.start_spent = cast_hold.map(|h| h.seq);
                }
            }
            cut = false;
            base_seq = Some(seq);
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

    // The per-frame turn poll (`0x73e2e0`-`0x73e3d1`), behind the frame's plays: at stand state 0 with no
    // loot of ours open, refused by what the turn's own play is refused for (`0x71de90`).
    let polls_turn = mv.stand_state == 0
        && !saddled
        && !(is_self && looting)
        && !unsplit
        && move_event::may_turn(
            &mv,
            drv.arm.holds_turn(),
            drv.torso_anim(&player, anims)
                .map(|id| select::behavior_of(id, catalog)),
        );
    let turn = if polls_turn {
        move_event::polled_turn(mv.flags)
    } else {
        move_flags::MoveFlags::empty()
    };
    let base = drv.playing().0;
    moved |= drv.moves.polls(turn, base);

    // The latched cast anim holds bone 0: no base re-pick offers anything over it.
    let latched = cast_outranks && drv.arm.latch().is_some();
    // While the latch holds, the cast and channel kit anim is not offered (`0x7224dc`).
    let kit_hold = cast_hold.filter(|_| drv.arm.latch().is_none());
    // The precast start latch: its anim is offered until its one pass ends (`0x73bc77`), then the
    // base re-picks the hold.
    let mut start_anim = kit_hold.and_then(|h| {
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
    if let Some((seq, start)) = start_anim {
        let base = drv.gait == Some(hold_armed(start))
            && oneshot_finished(&player, anims, hold_armed(start), catalog, clock.now_ms);
        let torso = drv.overlay.is_some_and(|ov| {
            ov.id == hold_armed(start)
                && player
                    .bone(ov.bone)
                    .filter(|s| s.current.clip == Some(ov.clip))
                    .is_none_or(|s| s.current.is_finished(clock.now_ms))
        });
        if base || torso {
            drv.start_spent = Some(seq);
            start_anim = None;
        }
        if base {
            drv.gait = None;
        }
    }
    // The start a pick offers: none once a kit has played over it (`0x73b406`, `0x722581`).
    let over = if cut { over_at_pick } else { drv.start_over };
    let cast_start = start_anim.filter(|&(seq, _)| over != Some(seq));
    // A kit with no anim offers nothing after its start (`0x722597`).
    let kit_hold = kit_hold.filter(|h| h.anim_id != 0 || start_anim.is_some());
    // A state kit re-picks ahead of its clear (`0x73b34b`, `0x73b406`), so the next pick reads it.
    drv.hold_seen = cast_hold.map(|h| h.seq);
    if kits_done.contains(&entity) {
        drv.start_over = drv.hold_seen;
    }
    // What the base plays of the hold ahead of this pass's re-pick.
    let base_hold = drv.gait.filter(|_| drv.mode == Mode::Gait);
    let base_hold = base_hold.filter(|_| base_asked(&drv, &player, anims, clock.now_ms).is_some());

    // A Special edge is a normal play, so it clears the deferred cache; the level does not, as the
    // fall stage picks none over its own anims (`0x724250`).
    let special_edge = special != drv.last_special;
    drv.last_special = special;
    if special_edge {
        drv.deferred = None;
    }
    // The anim end's restore (`0x73bea3`): a body clip ending by itself after the queue drained.
    if drv.sheath_restore && body_clip_ended(&drv, &player, anims, catalog, clock.now_ms) {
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
    // A loop's pass end (the unit's `model+0x70` callback, raised each pass, `0x83234d`-`0x8323a7`):
    // a fresh weighted pick follows (a gryphon's flap/glide, a multi-part /dance). In the gait slot
    // the callback is a base recompute with no id, a re-selection: clearing the target lets
    // `mode::run` re-pick, which is what ends a turn-shuffle.
    let main = player.root_clip();
    // A unit left lying by a dying kit lies to its anim's end or the next event (`0x73ba72`).
    let lies_on =
        lies_on && !cut && !moved && !interact_told && !pending_recompute.contains_key(&entity);
    if let Some((idx, s)) = main
        .filter(|_| lies_on)
        .and_then(|idx| Some((idx, player.root()?)))
    {
        if s.current.looping {
            drv.loop_end = Some((idx, s.current.completions(clock.now_ms) + 1));
        }
    }
    let window = drv.loop_end.filter(|&(idx, _)| main == Some(idx));
    // A jump's or a fall's anim a re-pick left on the base (`0x724250`) loops at its end (`0x73b6d3`,
    // `0x73b6eb`), a flyer's re-picks (`0x73b6c3`, `0x73ee9f`).
    let arc_loop = play::base_id(&drv, &player, anims)
        .filter(|_| {
            drv.mode == Mode::Gait
                && !mv.flags.intersects(move_flags::FLYING)
                && ended.is_none()
                && ride.is_none()
                && seat_pose.is_none()
                && seat_upper.is_none()
        })
        .and_then(|id| match select::behavior_of(id, catalog) {
            37 | 38 => Some(select::Special::Jump.loop_id()),
            select::FALL => Some(select::FALL),
            _ => None,
        });
    let ends = match window {
        Some(_) => loop_ran_out(&drv, &player, clock.now_ms),
        // A state kit's anim of one pass in a Special loop's place, or the jump's start.
        None => {
            (matches!(drv.mode, Mode::Looping(_)) || arc_loop.is_some())
                && player
                    .root()
                    .is_some_and(|s| s.current.is_finished(clock.now_ms))
        }
    };
    if ends {
        // HoldBow's end with a ranged weapon (`0x73b7be`, BehaviorID 109) plays it again under a
        // channel or `0x600`, else takes the arrow off the string and re-picks.
        let bow_held = drv.mode == Mode::Gait
            && wielded.is_some_and(|w| w.ranged.is_some())
            && play::base_id(&drv, &player, anims)
                .is_some_and(|id| select::behavior_of(id, catalog) == select::HOLD_BOW);
        let bow_sustained = auto_repeat || ranged_hold || channel_spell != 0;
        // The held kit anim, armed as its own id, picks itself again only under kit flag
        // `0x40` (`0x7243cc`); without it no id is picked and the model's own end re-rolls.
        let held = kit_hold.filter(|h| {
            // The hold's anim is on the base as its gait, or as the play of another of the spell's kits.
            let on_base = match drv.mode {
                Mode::Swing { id, under: None } => Some(id),
                _ => drv.gait,
            };
            // The movement and fall stages are ahead of the hold's (`0x7245a5`, `0x7245b9`).
            !bow_held
                && cast_start.is_none()
                && (cast_outranks || !moving && !falls)
                // A held load's end armed its Hold, whose end plays it again with no kit flag asked
                // (`0x73b7be`, `0x73b844`).
                && (on_base == Some(hold_armed(h.anim_id)) && !h.play.hold_repick()
                    || matches!(h.anim_id, 105 | 106)
                        && on_base == Some(hold_armed(select::ranged_hold_anim(h.anim_id))))
        });
        let airborne = play::base_id(&drv, &player, anims)
            .is_some_and(|id| select::is_airborne(select::behavior_of(id, catalog)));
        match (drv.mode, window) {
            // A base play of its own (`0x73b7a6`), so the locks and the override rule it.
            (Mode::Gait, _) if bow_held && bow_sustained => {
                if !drv.arm.refuses(select::HOLD_BOW, catalog) {
                    play::play_requested(
                        &mut drv,
                        &mut player,
                        anims,
                        select::HOLD_BOW,
                        true,
                        relaxed,
                        1.0,
                        catalog,
                        rng,
                        override_id,
                        override_raw,
                        &clock,
                    );
                    drv.gait = Some(play::base_play_id(select::HOLD_BOW, override_id, catalog));
                }
            }
            // The model's own re-roll (`0x831fc0`), which sets no bit.
            (Mode::Gait | Mode::Swing { .. }, Some(_)) if held.is_some() => {
                if let Mode::Swing { id, .. } = drv.mode {
                    drv.mode = Mode::Gait;
                    drv.gait = Some(id);
                }
                model_loop_end(&mut drv, &mut player, anims, rng, &clock);
            }
            // The loop again, through the effect live by now (`0x73b60c`, `0x73b62a`, `0x73b712`, `0x73b6eb`).
            (Mode::Entering(sp) | Mode::Looping(sp), _) if airborne || !sp.is_arc() => {
                if !drv.arm.refuses(sp.loop_id(), catalog) {
                    play::play_requested(
                        &mut drv,
                        &mut player,
                        anims,
                        sp.loop_id(),
                        true,
                        relaxed,
                        1.0,
                        catalog,
                        rng,
                        override_id,
                        override_raw,
                        &clock,
                    );
                    drv.mode = Mode::Looping(sp);
                }
            }
            (Mode::Gait, _) if arc_loop.is_some_and(|id| !drv.arm.refuses(id, catalog)) => {
                let id = arc_loop.unwrap_or(select::FALL);
                play::play_requested(
                    &mut drv,
                    &mut player,
                    anims,
                    id,
                    true,
                    relaxed,
                    1.0,
                    catalog,
                    rng,
                    override_id,
                    override_raw,
                    &clock,
                );
                drv.gait = Some(play::base_play_id(id, override_id, catalog));
            }
            // Over a pose the end goes back to its loop ([`mode::run`]).
            (Mode::Swing { under: Some(_), .. }, _) => {}
            // Any other anim's end re-picks (`0x73ba72`).
            _ => {
                // The arm takes the ammo model alone off (`0x73b804`-`0x73b80b`), so its display
                // stays cached; the latch's fall resets the weapon's sequence (`0x73b82b`).
                if bow_held && nock_latched {
                    commands.entity(entity).remove::<super::NockLatch>();
                }
                drv.mode = Mode::Gait;
                drv.gait = None;
                drv.base_ended = true;
                drv.interact_hold = false; // the window's end is a re-pick
            }
        }
    }
    // ── Stage-2 base recompute: a state kit's id that differs from the one playing (the key
    // bone's, else bone 0's) runs a base recompute with no id; it never plays the id. It must run
    // after this frame's one-shot arms, so the state kit cuts the impact kit (Charge 22911:
    // Knockdown 121, then Stun 14). A unit inside a Special keeps it.
    if let Some(&(want, _)) = pending_recompute.get(&entity).filter(|_| !latched) {
        let armed = drv.overlay.map(|ov| ov.id).or_else(|| {
            player
                .root_clip()
                .and_then(|idx| anims.clip(idx))
                .map(|c| c.anim_id)
        });
        let re_picks = armed != Some(want) && !drv.arm.closed();
        if re_picks && matches!(drv.mode, Mode::Entering(_) | Mode::Looping(_)) {
            drv.pick_key = None;
        } else if re_picks && !matches!(drv.mode, Mode::Land { .. }) {
            drv.deferred = None; // a normal arm clears the cache

            // A gait the chooser (`0x73b34b`) picks again plays on (`0x738000`).
            if drv.mode != Mode::Gait {
                drv.mode = Mode::Gait;
                drv.gait = None;
            }
            drv.pick_key = None;
            drv.base_ended = false;
        }
    }

    // The interact target's set and clear re-pick the base at once (`0x51fdaf`, `0x518db0`), over a
    // live one-shot as any base arm, a pose's to its loop (`0x71e23f`); the forced key change runs
    // the chooser next pass whatever the state emote did (`0x73ac30`).
    let interacting = interact == Some(entity);
    if interact_told && !latched && !drv.arm.closed() {
        // The set re-picks with the NPC named, so it ends a hold; the clear re-picks with it still
        // named, so the state stays passed over until the next re-pick.
        drv.interact_hold = !interacting;
        drv.pick_key = None;
        if matches!(drv.mode, Mode::Swing { .. }) {
            drv.deferred = None;
            drv.mode = Mode::Gait;
            drv.gait = None;
        }
    }
    if drv.interact_hold && (moved || !matches!(drv.mode, Mode::Gait | Mode::Swing { .. })) {
        drv.interact_hold = false;
    }

    // A CREATE_OBJECT2 creature's first pass, its previous stand state seeded past the last
    // (`0x740068`): Birth when the model owns it (`0x716fe5`), else a pose it streams in with
    // starts at its loop, not its way down (`0x71e22a`). Death and a mount outrank both. Birth is
    // the pick and holds on its `0x8` bit (`0x7380ad`) until its end re-picks (`0x73b971`).
    if fresh_spawn && !mounted && !drv.arm.closed() && matches!(drv.mode, Mode::Gait) {
        let drv = &mut *drv;
        if anims.owns(select::BIRTH) {
            let id = play::base_play_id(select::BIRTH, override_id, catalog);
            play::play(
                &mut drv.arm,
                &mut player,
                anims,
                select::BIRTH,
                id,
                false,
                false,
                1.0,
                catalog,
                rng,
                &mut drv.loop_end,
                &clock,
            );
            drv.mode = Mode::Gait;
            drv.gait = Some(id);
            trace_spawn_seed(entity, "birth");
        } else if let Some(sp @ select::Special::Pose(_)) = special {
            play::play_requested(
                drv,
                &mut player,
                anims,
                sp.loop_id(),
                true,
                relaxed,
                1.0,
                catalog,
                rng,
                override_id,
                override_raw,
                &clock,
            );
            drv.mode = Mode::Looping(sp);
            drv.gait = None;
            trace_spawn_seed(entity, "pose loop");
        } else {
            trace_spawn_seed(entity, "no birth, no pose");
        }
    }

    play::play_rides(
        &mut drv,
        &mut player,
        anims,
        seat_loop,
        relaxed,
        catalog,
        rng,
        &clock,
    );

    // The anim asked for while the model loaded is offered until it ends or another base play takes
    // its place (`0x738640`, `0x73bbf7`).
    if let Some(id) = drv.load_anim {
        let armed = drv.gait == Some(seat_tier(id));
        let over = armed && oneshot_finished(&player, anims, seat_tier(id), catalog, clock.now_ms);
        if over || drv.mode != Mode::Gait || drv.gait.is_some() && !armed {
            drv.load_anim = None;
        }
        if over {
            drv.gait = None;
        }
    }
    let load_pick = drv.load_anim;

    // ── The mode machine: the base track's decision.
    let mode_before = drv.mode;
    // A vehicle's outranking anim takes no landing (`0x73d2e7`), nor does a seat's exit.
    let no_landing = unsplit || exiting;
    // An outranking vehicle's precast re-picks its own anim whatever the movement
    // (`0x724330`): no fall, gait or loot ahead of it.
    let casting_over_movement = cast_outranks && !latched && precast && kit_hold.is_some();
    // One play arms the torso, then the base (`0x73954e`, `0x739572`), so the lock is asked once.
    let before = drv.arm;
    // The stamp of a channel's hold this pass offers first; a precast's comes with its own play.
    let held = kit_hold.filter(|_| !precast).map(|h| h.seq);
    let held = held.filter(|_| drv.pick_key.and_then(|k| k.cast_seq()) != held);
    drv.repicked = None;
    let base_before = base_sequence(&drv, &player, anims, clock.now_ms);
    // A precast begun behind the pass's last re-pick is none to it (`0x73f1ad` from `0x80aed6`, then
    // `0x7fa3b4` from `0x80b573`), but its own play that took the base stays there (`0x73b389`).
    let begun = |h: &CastHold| {
        precast && told.is_some_and(|at| at < h.seq) && base_seq.is_none_or(|at| at < h.seq)
    };
    let hold_at_pick = kit_hold.filter(|h| !begun(h));
    drv.arm.armed = false;
    let frame = mode::Frame {
        entity,
        anims,
        catalog,
        mv,
        special: special.filter(|_| !casting_over_movement),
        moving,
        relaxed,
        mounted: saddled,
        mount_anim,
        mount_attach: mount_edge && saddled,
        kit_override: kit_override.filter(|_| !mounted),
        kit_asked: anim_effects.and_then(|e| e.asked()).filter(|_| !mounted),
        kit_gone,
        lies_on,
        seat_pose,
        seat_once,
        seat_start_ended,
        seat_upper,
        load_pick,
        looting: looting && !casting_over_movement,
        loot_flag,
        precast,
        kit_stands: stands_at.zip(base_seq).is_some_and(|(at, kit)| kit > at),
        draws_ranged: drv.sheath_cur == Some(2)
            && net_entity.is_none_or(|n| n.kind == benilla_protocol::EntityKind::Player),
        mount_body: mount_body.is_some(),
        engaged,
        falls: falls && !casting_over_movement,
        split: select::SplitState {
            cast_anim: cast_hold.is_some_and(|h| !begun(h)),
            ..split
        },
        touchdown: touchdown && !no_landing,
        lands_silent: landed.is_some() && !touchdown && !quiet,
        arc_start,
        fall_plays: launches || latched_far,
        replayed,
        past_landing,
        landing,
        seat_left,
        no_landing,
        auto_repeat,
        latched,
        casting_over_movement,
        cast_hold: hold_at_pick,
        cast_start: cast_start
            .filter(|_| hold_at_pick.is_some())
            .map(|(_, a)| a),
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
        moved,
        stopped: halts,
    };
    mode::run(frame, &mut drv, &mut player, rng, &clock);
    let on_base = play::base_id(&drv, &player, anims);
    let kits = [override_id, kit_gone];
    drv.kit_on_base = on_base.filter(|&id| kits.contains(&Some(id)));
    // The pass's pick lays the anim-kit effect's anim over a torso it found live (`0x71e52c`); one still
    // owed, parked, claimed or refused plays nothing.
    let owed = drv.mode == Mode::Gait && drv.gait.is_none();
    if drv.repicked.is_some() && !owed && !latched && !split.seated_lower {
        let lifted = drv
            .overlay
            .as_mut()
            .is_some_and(|ov| std::mem::take(&mut ov.lifted));
        let plays = drv.deferred.is_none() && !drv.arm.holds() && !before.refuses(STAND, catalog);
        // A torso play came after the pass's re-picks (`0x7fec7a`, `0x73b389`), a state kit's own after every play.
        let behind = kit_seq.is_none_or(|kit| told.max(held).is_some_and(|s| s > kit))
            || pending_recompute.contains_key(&entity);
        if let Some(id) = override_id.filter(|_| plays && !lifted && behind) {
            let laid = lay_kit_on_torso(
                &mut drv,
                &mut player,
                anims,
                catalog,
                rng,
                id,
                override_raw,
                false,
                &clock,
            );
            // The hand items follow the torso's new anim (`0x739585`, `0x7381a4`).
            if laid == Some(true) {
                masked_played = true;
                played_oneshot = Some(id);
                oneshot_keeps = false;
            }
        }
    }
    // A state change picks (`0x748e58`), as the base's own end does (`0x73ba72`).
    if drv.repicked.is_none() && (seat_changed || drv.arm.armed) {
        drv.repicked = Some(super::Repick {
            prev: drv.anim_stand_state,
            event: seat_changed,
        });
    }
    drv.arm.armed |= before.armed;
    // The starts are clear again after the state change's own plays (`0x748e63`).
    if seat_changed {
        drv.arm.ended = [false; 2];
    }
    // A pick still owed reads the halt's move on the next pass.
    if !(drv.mode == Mode::Gait && drv.gait.is_none()) {
        drv.halted_walk = None;
    }
    if drv.mode != mode_before && benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!("anim mode unit={entity} {mode_before:?} -> {:?}", drv.mode),
        );
    }
    // The base slot's playback rate, written over whatever the mode machine settled on: the rate
    // write sits outside the selector. JumpLandRun 187 resolves to Run 5 on creature models, so a
    // mount's landing is rate-scaled like any locomotion.
    // 12340 rates by the unit's base speed (`0x7388ee`) and only while it moves (`0x7388d6`): a gait a
    // stop left playing, with no event behind the stop (`0x6e9a43`), runs on to its end.
    if let Some(speed) = mv.rated_speed().filter(|_| !drv.arm.closed()) {
        play::sync_base_rate(
            &mut drv,
            &mut player,
            anims,
            catalog,
            speed,
            model_scale,
            clock.now_ms,
        );
    }

    // A latched Stand ends with its own play: the idle Stand after it is not the kit's.
    if drv.arm.latch() == Some(STAND) && !matches!(drv.mode, Mode::Swing { id: STAND, .. }) {
        drv.arm.drop_latch();
    }

    // ── Masked one-shot completion: a finished overlay is faded to rest over 150 ms (`0x832840`).
    // Over a seat's lower anim the end picks what is next (`0x737c85`), held until then.
    let mut torso_ended = false;
    let mut torso_free = false;
    let mut torso_kit = false;
    if let Some(ov) = drv.overlay {
        let done = play::torso_over(&drv, &player, ov, clock.now_ms);
        if split.seated_lower {
            torso_ended = !drv.arm.frozen && done;
            if torso_ended {
                drv.arm.end(Bone::Key);
            }
        } else {
            let ends = done && !drv.arm.frozen;
            // The end of any torso anim plays the effect's (`0x737d62`-`0x737ead`).
            if let Some(id) = override_id.filter(|_| ends) {
                torso_kit = lay_kit_on_torso(
                    &mut drv,
                    &mut player,
                    anims,
                    catalog,
                    rng,
                    id,
                    override_raw,
                    true,
                    &clock,
                )
                .is_some();
            }
            if done && !torso_kit {
                drv.arm.end(Bone::Key);
                torso_free = true;
            }
        }
    }
    spend_seat_starts(&mut drv);

    let mut hold_played: Option<u16> = None;
    let repick = drv.repicked.take();
    let own_end = repick.is_some_and(|r| drv.base_ended && !r.event);
    // An event behind the base's end finds what that end put there (`0x73b574`).
    let base_before = if drv.base_ended && !own_end {
        base_sequence(&drv, &player, anims, clock.now_ms)
    } else {
        base_before
    };
    if repick.is_some() || !split.seated_lower {
        drv.base_ended = false;
    }
    if split.seated_lower {
        // The chooser's pick goes on the torso over the seat's lower anim: at a base play, where the
        // current anims decide (`0x738bc5`-`0x738edb`) and the base's lock is asked, and at the
        // torso's own end, past both (`0x737bd0`).
        let clip_of = |id: u16| {
            let bone = anims.pose.upper_bone?;
            let dir = resolved(anims, id, catalog);
            let idx = anims.find_index(dir.id)?;
            let c = anims.clip(idx)?;
            Some((id, bone, idx, c, dir))
        };
        let playable = |raw: u16| clip_of(play::base_play_id(seat_tier(raw), override_id, catalog));
        let start = drv.seat.and_then(|s| s.upper[0]);
        drv.seat_upper_spent |= start.is_some_and(|s| playable(s).is_none());
        let spent = drv.seat_upper_spent;
        let upper = drv.seat.and_then(|s| {
            let id = s.upper_anim(spent)?;
            playable(id)?;
            Some((id, !spent && s.upper[0] == Some(id)))
        });
        let torso = drv.overlay.map(|ov| ov.id);
        // A kit re-picks (`0x73b34b`) or plays (`0x73b389`), never both, so the pass's re-pick is a
        // call of its own: behind the kit it runs over it, ahead of it the kit has the torso.
        let repick =
            repick.filter(|_| kit_seq.is_none_or(|kit| told.max(held).is_some_and(|s| s > kit)));
        let base_id = base_before.map(|(_, c, _)| c.anim_id);
        // What a base play reads of the two (`0x7173f0`).
        let torso_now = torso_asked(&drv, &player, clock.now_ms);
        let base_now = base_before.and_then(|(idx, c, p)| Some((idx, c, p?)));
        let play = if torso_ended {
            // 12340 bug, not kept: on a seat with an upper anim (`0x737d0c`-`0x737d16`) a way down's
            // end still reads as that way down and is picked again for ever (`0x71e233`, `0x8267e0`).
            let playing = torso.filter(|&id| id != 96).or(base_id);
            let pick = mode::seated_pick(&frame, &drv, mv.stand_state, playing, upper, false);
            let picked = match pick {
                mode::TorsoPick::Hold => kit_hold.map(|h| (hold_armed(h.anim_id), false)),
                mode::TorsoPick::Play { raw, once } => Some((seat_tier(raw), once)),
                mode::TorsoPick::None | mode::TorsoPick::Held => None,
            };
            let played = match override_id {
                _ if pick == mode::TorsoPick::Held => None,
                // The effect's anim plays whatever the pick (`0x737d62`-`0x737ead`).
                Some(id) => Some((id, clip_of(id).is_some_and(|p| !p.3.looping))),
                // `0x737cfe`-`0x737d41`.
                None => picked.filter(|&(id, _)| {
                    upper.is_some()
                        || select::is_upper_set(select::behavior_of(id, catalog))
                            && drv.playing().0 != Some(id)
                }),
            };
            let clip = played.and_then(|(id, once)| clip_of(id).map(|p| (p, once, 0.0, 1.0)));
            if clip.is_none() && pick != mode::TorsoPick::Held {
                // The key bone is unset (`0x737dbf`).
                retire_overlay(&mut drv, &mut player, &clock);
            }
            clip
        } else if let Some(r) = repick {
            let stand = mv.stand_state;
            let direct = r.prev != stand;
            let pick = mode::seated_pick(&frame, &drv, r.prev, torso.or(base_id), upper, direct);
            let (raw, id, once) = match pick {
                mode::TorsoPick::Hold => kit_hold.map_or((STAND, STAND, false), |h| {
                    (h.anim_id, hold_armed(h.anim_id), false)
                }),
                mode::TorsoPick::Play { raw, once } => (raw, seat_tier(raw), once),
                // No anim asks for 0 (`0x73ac92`).
                mode::TorsoPick::None | mode::TorsoPick::Held => (STAND, STAND, false),
            };
            // 12340 bug, not kept: a re-pick over the running kneel offers no anim (`0x7242fd`), to keep
            // it, and a passenger's plays 0 for none (`0x73ac92`), which cuts it.
            let kneels = pick == mode::TorsoPick::Held && looting && torso == Some(select::LOOT);
            let kit = play::override_applies(id, override_id, catalog);
            let base_play_id = base_now.map(|(_, c, _)| c.anim_id);
            let torso_play_id = torso_now.map(|p| p.id);
            match seated_play(&drv, torso_play_id, base_play_id, own_end, kit).torso(id) {
                _ if kneels || before.refuses(raw, catalog) => None,
                mode::TorsoPlay::Keep => None,
                mode::TorsoPlay::Request => clip_of(id).map(|p| (p, once, 0.0, 1.0)),
                // At the rate, and over its raw anim the time, of the slot it takes (`0x71e4ce`).
                mode::TorsoPlay::Kit => override_id.and_then(clip_of).map(|p| {
                    let slot = torso_now.or(base_now.map(|(_, _, p)| p));
                    let (at, rate) = play::kit_start(slot, p.0, override_raw, catalog);
                    (p, !p.3.looping, at, rate)
                }),
                mode::TorsoPlay::Base => {
                    // The seat's own anim shows through a torso that holds none.
                    let now = base_sequence(&drv, &player, anims, clock.now_ms)
                        .map(|(_, c, _)| c.anim_id);
                    let left = base_now
                        .filter(|&(_, c, _)| now != Some(c.anim_id))
                        .and_then(|(idx, c, p)| Some((idx, c, anims.pose.upper_bone?, p)));
                    if left.is_none() && drv.overlay.is_some() {
                        retire_overlay(&mut drv, &mut player, &clock);
                    }
                    left.map(|(idx, c, bone, p)| {
                        let dir = resolved(anims, c.anim_id, catalog);
                        ((c.anim_id, bone, idx, c, dir), !c.looping, p.at, p.rate)
                    })
                }
            }
            // The torso's own anim again plays on (`0x738000`), in its first pass.
            .filter(|&((id, ..), ..)| torso_play_id != Some(id))
        } else {
            None
        };
        if let Some(((id, bone, clip_idx, c, dir), once, at, rate)) = play {
            let passes = rng.replay_count(c.replay);
            let runs_on = torso_ended && drv.overlay.is_some_and(|ov| ov.id == id);
            player.arm_bone(
                bone,
                clip_idx,
                c,
                ArmParams {
                    requested_id: Some(id),
                    dir_flags: dir.dir_flags,
                    time_ms: 0,
                    rate,
                    blend: true,
                    auto_vary: false,
                    replay: if once { 1 } else { passes },
                    looping: Some(!once),
                },
                &clock,
            );
            play::seek_bone(&mut player, bone, at, clock.now_ms);
            drv.overlay = Some(Overlay {
                clip: clip_idx,
                bone,
                id,
                looping: !once,
                passes,
                picked: true,
                kit: false,
                lifted: false,
            });
            // The torso's own end is no base play, whose end updates the hand items (`0x739585`).
            if !runs_on {
                hold_played = Some(id);
            }
            if torso_ended {
                drv.arm.arm_after_end(id);
            } else {
                drv.arm.arm(Bone::Key, id, catalog);
            }
        }
    } else {
        // The hold on the key bone, whose own plays are above ([`PrecastAnim`]). A channel's kit only
        // re-picks (`0x73b34b`), with the fall and the movement ahead of its hold (`0x7245a5`,
        // `0x7245b9`), so a unit that moves or falls plays none.
        let on_base = |drv: &AnimDriver, id: u16| drv.mode == Mode::Gait && drv.gait == Some(id);
        let hold = kit_hold.filter(|h| h.anim_id != 0);
        let held = |id: u16| hold.is_some_and(|h| id == hold_armed(h.anim_id));
        if drv
            .overlay
            .is_some_and(|ov| ov.looping && (!held(ov.id) || on_base(&drv, ov.id)))
            && !drv.arm.closed()
        {
            // The hold ended (`0x7fecd8`), or the base took it at its time (`0x739083`), the same pose
            // the torso's own pass end leaves to the base (`0x737dbf`).
            retire_overlay(&mut drv, &mut player, &clock);
        }
        let splits = mv.flags.intersects(move_flags::SPLIT_CAST_MOVE)
            && !unsplit
            && !mounted
            && !drv.arm.whole_body();
        let turn = |id: u16| (id, id == hold.map_or(0, |h| hold_armed(h.anim_id)));
        // A move's own play over the base's precast lifts it to a free torso where it splits (`0x738c71`),
        // else only a cast anim, over a live torso's too (`0x739010`).
        let lift_splits = select::lift_splits(select::RUN, STAND, &split);
        let lifted = base_hold
            .filter(|&id| splits && moving && !falls && !on_base(&drv, id))
            .filter(|&id| {
                torso_asked(&drv, &player, clock.now_ms)
                    .is_none_or(|p| !lift_splits && override_id.is_none() && p.id != id)
            })
            .map(turn)
            .filter(|&(id, holds)| {
                holds || start_anim.is_some_and(|(_, start)| id == hold_armed(start))
            })
            .filter(|&(id, _)| {
                lift_splits || select::is_cast_anim(select::behavior_of(id, catalog))
            });
        // A swimmer, flyer or seated caster at rest splits the pick it is offered (`0x723fe0`,
        // `0x723f71`), at a re-pick and at its torso's own end (`0x737c85`).
        let offered = hold
            .filter(|h| {
                let hold_splits = splits
                    || mv.stand_state != 0
                        && !unsplit
                        && !mounted
                        && !drv.arm.whole_body()
                        && select::is_upper_set(select::behavior_of(h.anim_id, catalog));
                hold_splits
                    && !moving
                    && !falls
                    && !looting
                    && !masked_played
                    && cast_start.is_none()
                    && (repick.is_some() && hold_at_pick.is_some() || torso_free)
            })
            .map(|h| turn(hold_armed(h.anim_id)))
            // A live torso under an anim-kit effect has that one's (`0x71e52c`).
            .filter(|&(id, _)| {
                torso_free
                    || torso_asked(&drv, &player, clock.now_ms)
                        .is_none_or(|p| override_id.is_none() && p.id != id)
            });
        let raw = hold.map_or(STAND, |h| h.anim_id);
        let mut armed_torso = false;
        if let Some((id, looping)) = lifted.or(offered).filter(|_| !before.refuses(raw, catalog)) {
            let dir = resolved(anims, id, catalog);
            if let (Some(bone), Some(clip_idx)) = (anims.pose.upper_bone, anims.find_index(dir.id))
            {
                let c = &anims.clips[clip_idx as usize];
                let passes = rng.replay_count(c.replay);
                player.arm_bone(
                    bone,
                    clip_idx,
                    c,
                    ArmParams {
                        requested_id: Some(id),
                        dir_flags: dir.dir_flags,
                        time_ms: 0,
                        rate: 1.0,
                        blend: true,
                        auto_vary: false,
                        replay: if looping { passes } else { 1 },
                        looping: Some(looping),
                    },
                    &clock,
                );
                if let Some((_, _, Some(p))) =
                    base_before.filter(|(_, b, _)| lifted.is_some() && b.anim_id == c.anim_id)
                {
                    if p.at > 0.0 {
                        player.seek_bone_ms(bone, (p.at * 1000.0).round() as i32, clock.now_ms);
                    }
                }
                drv.overlay = Some(Overlay {
                    clip: clip_idx,
                    bone,
                    id,
                    looping,
                    passes,
                    picked: false,
                    kit: false,
                    lifted: false,
                });
                drv.arm.arm(Bone::Key, id, catalog);
                hold_played = Some(id);
                armed_torso = true;
            }
        }
        if torso_free && !armed_torso {
            retire_overlay(&mut drv, &mut player, &clock);
        }
    }

    // The anim half of the `WOW_MOVE_TRACE` trace: one line whenever the traced unit's settled
    // state changes, both slots included. `base=` is the resolved clip bone 0 holds (`?` for a
    // bone with no clip record); `+fade` marks an upper-bone blend running.
    if traced && benilla_assets::trace::enabled() {
        let base = player
            .root_clip()
            .and_then(|idx| anims.clip(idx))
            .map_or_else(|| "?".to_string(), |c| c.anim_id.to_string());
        let upper_fading = anims.pose.upper_bone.is_some_and(|b| {
            player
                .bone(b)
                .is_some_and(|s| s.raw_blend_weight(clock.now_ms) > 0.0)
        });
        let state = format!(
            "{subject}mode={:?} gait={:?} base={base} special={:?} flags={:08x} \
             speed={:.2} base_speed={:.2} scale={:.2} rate={:.2} upper={:?}{}",
            drv.mode,
            drv.gait,
            special,
            mv.flags,
            mv.speed,
            mv.base_speed(),
            model_scale,
            drv.gait_rate,
            drv.overlay.map(|ov| ov.id),
            if upper_fading { "+fade" } else { "" },
        );
        let mut last = ANIM_TRACE_LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.get(&entity) != Some(&state) {
            benilla_assets::trace::line("anim", &state);
            last.insert(entity, state);
        }
    }
    if traced && benilla_assets::trace::enabled_for("blnd") {
        for &(bone, state) in player.armed_bones() {
            let w = state.raw_blend_weight(clock.now_ms);
            if w > 0.0 {
                let cur = state
                    .current
                    .clip
                    .and_then(|idx| anims.clip(idx))
                    .map(|c| c.anim_id);
                let out = state
                    .outgoing
                    .clip
                    .and_then(|idx| anims.clip(idx))
                    .map(|c| c.anim_id);
                benilla_assets::trace::line(
                    "blnd",
                    &format!(
                        "{subject}bone={bone} cur={cur:?} out={out:?} w={w:.4} rem={}ms amp={:.2}",
                        state.blend_end_ms - clock.now_ms,
                        state.amplitude,
                    ),
                );
            }
        }
    }

    // A mode or gait change stands in for the mode machine's plays, except under the base-anim
    // lock, where the machine walks its brackets with every play refused.
    let changed = (drv.mode, drv.gait) != pre_state;
    let base_played = base_played || (changed && (drv.arm.armed || !drv.arm.locked()));

    let flinch = wound::Flinch {
        stand_state: mv.stand_state,
        stands: select::wound_stands(&mv, mounted),
        refused: no_wound_anim,
    };
    drv.flinch = Some(flinch);
    if let Some((_, edge)) = wound {
        use benilla_protocol::messages::hit_info;
        // The id by severity and engagement (`0x7366a3`, `0x736727`).
        let id = select::wound_anim(if edge.crit { hit_info::CRIT } else { 0 }, engaged);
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
            &clock,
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
        || base_played && drv.arm.seat.is_none()
        || (mounted && drv.sheath_cur.unwrap_or(0) != 0)
    {
        let cur = drv.sheath_cur.unwrap_or(0);
        // No channel holds it, and a cast with no precast anim does. A missing record stows nothing
        // (`0x738313`).
        let held_cast = casting.map(|c| {
            spells
                .and_then(|s| s.catalog.get(c.spell_id))
                .is_some_and(|d| !d.leaves_sheath_while_cast())
        });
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
        // `0x738180` also decides whether held props may show: a stowing clip, a held cast or a
        // target under a combat clip says no (`0x73822e`, `0x73833d`, `0x7383a0`), reaching the
        // end says yes (`0x738432`), and every other leg leaves the answer.
        if flags & 4 != 0 {
            drv.clip_allows_props = false;
        } else if cur != 2 {
            if precast || (engaged && select::is_combat_anim(anim)) {
                drv.clip_allows_props = false;
            } else if !engaged && flags & (0x10 | 0x20) == 0 && (is_self || cur == sheath_byte) {
                drv.clip_allows_props = true;
            }
        }
        if let Some(forced) = select::reconcile_sheath(
            cur,
            anim,
            flags,
            engaged,
            is_self,
            sheath_byte,
            mounted,
            held_cast,
        ) {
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
    // Leaving sheath state 2 by any path un-nocks and drops the ammo (gated `[+0xb5c] != 2`) until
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
}

/// A swing's anim by its hand (`hitInfo & 0x4`, the off hand), from the weapon getter's held read:
/// a disarmed attacker swings AttackUnarmed(16) / AttackUnarmedOff(117), weapon still in hand.
fn swing_anim(hit_info: u32, w: &Wielded) -> u16 {
    if hit_info & 0x4 != 0 {
        swing_anim_off(w.armed_off())
    } else {
        swing_anim_main(w.armed_main())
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

/// Whether the body clip ended by itself this frame: a one-shot finished, or a loop's pass did.
fn body_clip_ended(
    drv: &AnimDriver,
    player: &AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    now_ms: i64,
) -> bool {
    match drv.mode {
        Mode::Swing { id, .. } => swing_over(drv, player, anims, id, catalog, now_ms),
        _ => loop_ran_out(drv, player, now_ms),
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
