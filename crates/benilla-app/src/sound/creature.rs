//! Creature voice from CreatureSoundData: the barks (aggro, pet, death), the alert flare, the
//! anim-tag vocals, the body loop, the pet-dismiss sound and the hard-landing grunt. The swing
//! vocals and the `$AH0..3` custom attacks are in [`super::combat`].
//!
//! The reference never plays the stun (class 4, column 7) or jump-start (class 11, column 25)
//! vocals: no call site dispatches them. Jump-end (class 12, column 26) is dispatched with force 1
//! on landing, but columns 25 and 26 are empty in every `CreatureSoundData.dbc` row. None of the
//! three is played here.

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;

use benilla_formats::CreatureVoiceCatalog;
use benilla_protocol::{messages::ObjectFields, EntityKind};

use crate::creature_anim::AnimSoundEvent;
use crate::entities::mount::{MountBody, MountChild};
use crate::entities::DisplaySwapped;
use crate::net::{
    ActiveMover, FieldChanged, NetEntity, ObjectStore, SelfPlayer, UNIT_FLAG2_FEIGN_DEATH,
};
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_world::model_fade::DespawnFade;
use benilla_world::schedule::WorldStage;

use super::kit::{
    bark_chance_pass, fade_source_kit, object_sound_playing, play_kit, play_kit_ext,
    stop_unit_voice, unit_voice_state, KitRef, Latch, PlayExtras, SoundCategory, SoundKits,
    STAND_CHANCE, STAND_COOLDOWN,
};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The display→voice catalog (CreatureDisplayInfo.SoundID → CreatureSoundData).
#[derive(Resource)]
pub(super) struct CreatureVoices(pub(super) CreatureVoiceCatalog);

fn load_creature_voices(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_creature_voice_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} creature voice rows", cat.len());
            commands.insert_resource(CreatureVoices(cat));
        }
        Err(e) => warn!("sound: creature voices failed to load: {e:#}"),
    }
}

/// The reference's bark states in its jump table; the number is the priority (higher wins). State 3
/// plays nothing and has no known caller.
const BARK_AGGRO: u8 = 0;
const BARK_PET_ORDER: u8 = 1;
const BARK_PET_ATTACK: u8 = 2;
const BARK_DEATH: u8 = 4;

/// The priority test against the sounding bark's state: a free slot admits every state, a held one
/// only a strictly higher one (`jle`), so a burst plays once.
const fn bark_admitted(latched: Option<u8>, state: u8) -> bool {
    match latched {
        None => true,
        Some(held) => state > held,
    }
}

/// The jump table; 0 plays nothing, for state 3, a state past 4 and an empty column alike.
const fn bark_kit(voice: &benilla_formats::CreatureVoice, state: u8) -> u32 {
    match state {
        BARK_AGGRO => voice.aggro,
        BARK_PET_ORDER => voice.pet_order,
        BARK_PET_ATTACK => voice.pet_attack,
        BARK_DEATH => voice.death,
        _ => 0,
    }
}

/// Whether `Sound_EnablePetSounds` mutes this bark: states 0-2 of a unit with a pet number.
const fn pet_bark_muted(pet_sounds: bool, pet: bool, state: u8) -> bool {
    !pet_sounds && pet && state <= BARK_PET_ATTACK
}

/// Whether a unit's class vocal is our own ([`super::kit::PlayExtras::own`]): our character's, or
/// the active mover's when that is a creature (`0x747310`). A player asks for our character alone
/// (`0x7631a0`), so one we control through a spell is not.
pub(super) fn own_vocal(kind: EntityKind, is_you: bool, moved: bool) -> bool {
    is_you || moved && kind != EntityKind::Player
}

/// The creature bark dispatcher `(unit, state)`: 0 the hostile aggro flare, 1 and 2 the pet's order
/// and attack barks, 4 the death cry. Its order is the reference's:
///
/// 1. No voice row, no bark.
/// 2. A server-pushed object sound live on the unit mutes it; a direct call, so unlike the class
///    route players are not exempt.
/// 3. While `[unit+0x908]` holds a live bark, a state at or below its own is dropped.
/// 4. `Sound_EnablePetSounds` off silences a pet's aggro, order and attack barks
///    (the AI-reaction handler `0x7474b0`, `UNIT_FIELD_PETNUMBER` nonzero); the death cry is not
///    gated.
/// 5. Stop the old bark and latch the new, before the column is read.
/// 6. Resolve the column and play: a zero column still silences step 5's victim. `own` is the
///    active mover's.
fn play_bark(
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
    listener: Vec3,
    unit: Entity,
    pos: Vec3,
    voice: &benilla_formats::CreatureVoice,
    state: u8,
    pet: bool,
    own: bool,
    voice_filter: Option<super::dsp::VoiceFilter>,
) {
    if object_sound_playing(out, unit) {
        return;
    }
    if !bark_admitted(unit_voice_state(out, unit), state) {
        return;
    }
    if pet_bark_muted(config.pet_sounds, pet, state) {
        return;
    }
    stop_unit_voice(out, unit);
    let kit = bark_kit(voice, state);
    if kit == 0 {
        return;
    }
    if let Err(e) = play_kit_ext(
        kits,
        assets,
        out,
        config,
        listener,
        KitRef::Id(kit),
        Some(pos),
        SoundCategory::Sfx,
        PlayExtras {
            source: Some(unit),
            latch: Latch::Voice(state),
            own,
            voice_filter,
            ..default()
        },
    ) {
        warn!("creature bark state {state} (kit {kit}): {e:#}");
    }
}

/// A unit's death edge: health falling to 0 or `UNIT_DYNFLAG_DEAD` set, so a feign counts too.
fn died(e: &FieldChanged) -> bool {
    use benilla_protocol::field::{FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH, UNIT_DYNFLAG_DEAD};
    (e.unit_field(FIELD_UNIT_HEALTH) && e.old > 0 && e.new == 0)
        || (e.unit_field(FIELD_UNIT_DYNAMIC_FLAGS)
            && e.old & UNIT_DYNFLAG_DEAD == 0
            && e.new & UNIT_DYNFLAG_DEAD != 0)
}

/// A unit's death anim ran (`0x7561e0`): its body loop stops, and it cries if it may.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeathSound {
    pub(crate) entity: Entity,
    pub(crate) cries: bool,
}

/// A unit's voices stop outside a field's edge: the death its destroy runs cuts its greeting and
/// emote voice (`0x72937c`, `0x729399`), its disable fades out its body loop and its greeting
/// (`0x735068`, `0x735630`).
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnitVoicesEnd {
    pub(crate) entity: Entity,
    pub(crate) death: bool,
}

/// Send a [`UnitVoicesEnd`], where a world has sound.
pub(crate) fn stop_voices(world: &mut World, entity: Entity, death: bool) {
    if let Some(mut stops) = world.get_resource_mut::<Messages<UnitVoicesEnd>>() {
        stops.write(UnitVoicesEnd { entity, death });
    }
}

/// The feign flag's rise, whose play cries first whatever the seat (`0x73c630`).
fn feigned(e: &FieldChanged) -> bool {
    e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS_2)
        && e.old & UNIT_FLAG2_FEIGN_DEATH == 0
        && e.new & UNIT_FLAG2_FEIGN_DEATH != 0
}

/// The death cry, as the death anim runs ([`DeathSound`]) and as the feign flag sets; either
/// [`died`] edge stops the unit's greeting and emote voice, a seated unit's too (`0x72937c`,
/// `0x729399`), and a [`UnitVoicesEnd`] ends its voices for a destroy. A unit that streams in dead
/// cries nothing: create edges are suppressed.
fn death_vocals(
    (mut edges, mut deaths, mut stops): (
        MessageReader<FieldChanged>,
        MessageReader<DeathSound>,
        MessageReader<UnitVoicesEnd>,
    ),
    units: Query<(
        &NetEntity,
        &Transform,
        Option<&ObjectStore>,
        Has<SelfPlayer>,
        Has<ActiveMover>,
    )>,
    names: Option<Res<crate::names::NameCache>>,
    voices: Option<Res<CreatureVoices>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    let mut crying = Vec::new();
    // A field's edge comes ahead of the unit's teardown, after which nothing writes its fields.
    for e in edges.read() {
        if died(e) {
            super::kit::stop_greeting(&mut out, e.entity);
            super::kit::stop_emote_voice(&mut out, e.entity);
        }
        if feigned(e) {
            crying.push(e.entity);
        }
    }
    for s in stops.read() {
        if s.death {
            super::kit::stop_greeting(&mut out, s.entity);
            super::kit::stop_emote_voice(&mut out, s.entity);
        } else {
            super::kit::release_body_loop(&mut out, s.entity);
            super::kit::release_greeting(&mut out, s.entity);
        }
    }
    let (Some(voices), Some(mut kits), Some(assets)) = (voices, kits, assets) else {
        deaths.clear();
        return;
    };
    let listener = listener.pos;
    crying.extend(deaths.read().filter(|d| d.cries).map(|d| d.entity));
    for unit in crying {
        let Ok((net, transform, store, is_you, moved)) = units.get(unit) else {
            continue;
        };
        let type_flags = store
            .filter(|_| net.kind == EntityKind::Unit)
            .and_then(|s| s.0.object_entry())
            .and_then(|entry| names.as_ref()?.creature_record(entry))
            .map_or(0, |r| r.type_flags);
        if type_flags & crate::names::type_flags::NO_DEATH_CRY != 0 {
            continue;
        }
        // Our own cry takes our Death Knight voice (`0x747659`-`0x747698`).
        let voice_filter = is_you
            .then(|| super::kit::voice_filter(&out, store))
            .flatten();
        let Some(voice) = net.display_id.and_then(|d| voices.0.for_display(d)) else {
            continue;
        };
        play_bark(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            unit,
            transform.translation,
            voice,
            BARK_DEATH,
            false,
            moved,
            voice_filter,
        );
    }
}

/// What [`ai_reaction_vocals`] reads of the reacting unit.
type ReactionUnit = (
    &'static NetEntity,
    &'static Transform,
    Option<&'static MountChild>,
    Option<&'static ObjectStore>,
    Has<SelfPlayer>,
    Has<ActiveMover>,
);

/// `SMSG_AI_REACTION` vocals, audio only (the reference plays no animation). HOSTILE is the aggro
/// bark (column 10) through [`play_bark`], whose slot drops a repeat while one sounds: vmangos
/// sends HOSTILE on every target acquisition (`Unit::Attack`) and every pet autocast or self-picked
/// target (`Unit::SendPetAIReaction`), so a pet draws them in bursts.
///
/// ALERT is the class-8 route (`vtable+0x88(8,0)` → the class play → column 13): its roll
/// threshold is 100, inclusive, so it always plays unless a server-pushed object sound
/// (`SMSG_PLAY_OBJECT_SOUND`, registered as `Latch::ObjectSound`) is live on a non-player unit. It
/// stores no latch.
fn ai_reaction_vocals(
    mut reactions: MessageReader<crate::net::AiReactionMessage>,
    units: Query<ReactionUnit>,
    mounts: Query<&NetEntity, With<MountBody>>,
    voices: Option<Res<CreatureVoices>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if reactions.is_empty() {
        return;
    }
    let (Some(voices), Some(mut kits), Some(assets)) = (voices, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for r in reactions.read() {
        let Ok((net, transform, mount_child, store, is_you, moved)) = units.get(r.unit) else {
            continue;
        };
        // ALERT reads the mount-preferred row (`+0xb44 ?: +0xb40`), so a mounted unit alerts in
        // its mount's voice; HOSTILE, like death, reads the rider's own row.
        let display = if r.hostile {
            net.display_id
        } else {
            mount_child
                .and_then(|mc| mounts.get(mc.0).ok())
                .and_then(|m| m.display_id)
                .or(net.display_id)
        };
        let Some(voice) = display.and_then(|d| voices.0.for_display(d)) else {
            continue;
        };
        // HOSTILE is the bark route.
        if r.hostile {
            // Your own bark takes your Death Knight voice (`0x7474b0`, the active mover).
            let voice_filter = is_you
                .then(|| super::kit::voice_filter(&out, store))
                .flatten();
            play_bark(
                &mut kits,
                &assets,
                &mut out,
                &config,
                listener,
                r.unit,
                transform.translation,
                voice,
                BARK_AGGRO,
                store.is_some_and(|s| s.0.unit_pet_number() != 0),
                moved,
                voice_filter,
            );
            continue;
        }
        // ALERT neither tests nor stores the voice slot. Its object-sound mute runs through a
        // virtual whose player twin omits it.
        if voice.alert == 0 {
            continue;
        }
        if net.kind != EntityKind::Player && object_sound_playing(&out, r.unit) {
            continue;
        }
        // A player alerts through the player's unit-sound play with class 8 (`0x7631a0`), which
        // filters a Death Knight's voice.
        let voice_filter = (net.kind == EntityKind::Player)
            .then(|| super::kit::voice_filter(&out, store))
            .flatten();
        if let Err(e) = play_kit_ext(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Id(voice.alert),
            Some(transform.translation),
            SoundCategory::Sfx,
            PlayExtras {
                own: own_vocal(net.kind, is_you, moved),
                voice_filter,
                ..default()
            },
        ) {
            warn!("alert vocal (kit {}): {e:#}", voice.alert);
        }
    }
}

/// `SMSG_PET_ACTION_SOUND`: the reference plays selector 0 as bark state 1, 1 as bark state 2, and
/// any other value not at all. Only the Imp, Succubus, Doomguard and Voidwalker voices carry
/// these columns, and vmangos sends it only for a `SUMMON_PET`, on a 10% roll per order
/// (`Unit.cpp:8960`, `PetHandler.cpp:522`, `PetAI.cpp:335`).
fn pet_talk_vocals(
    mut talks: MessageReader<crate::net::PetTalkMessage>,
    units: Query<(
        &NetEntity,
        &Transform,
        Option<&ObjectStore>,
        Has<ActiveMover>,
    )>,
    voices: Option<Res<CreatureVoices>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if talks.is_empty() {
        return;
    }
    let (Some(voices), Some(mut kits), Some(assets)) = (voices, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for t in talks.read() {
        let state = match t.talk {
            benilla_protocol::messages::PET_TALK_ORDER => BARK_PET_ORDER,
            benilla_protocol::messages::PET_TALK_ATTACK => BARK_PET_ATTACK,
            _ => continue,
        };
        let Ok((net, transform, store, moved)) = units.get(t.unit) else {
            continue;
        };
        // The reference resolves the guid with the `TYPEMASK_UNIT` test, which a player passes.
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        // The pet's own row: the reference reads the base `[unit+0xb40]`, not the mount redirect.
        let Some(voice) = net.display_id.and_then(|d| voices.0.for_display(d)) else {
            continue;
        };
        play_bark(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            t.unit,
            transform.translation,
            voice,
            state,
            store.is_some_and(|s| s.0.unit_pet_number() != 0),
            moved,
            None,
        );
    }
}

/// `SMSG_PET_DISMISS_SOUND`: `CreatureSoundData` column 29 at the packet's point. Not a bark: the
/// reference resolves the row by model id (`CreatureModelData[id].SoundID`, no display step, no
/// fallback), reads `[row+0x74]` and plays it with no unit, latch or mute. vmangos never sends it.
fn pet_dismiss_sounds(
    mut dismissals: MessageReader<crate::net::PetDismissSoundMessage>,
    voices: Option<Res<CreatureVoices>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if dismissals.is_empty() {
        return;
    }
    let (Some(voices), Some(mut kits), Some(assets)) = (voices, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for d in dismissals.read() {
        let kit = voices
            .0
            .for_model(d.model_id)
            .map(|v| v.pet_dismiss)
            .unwrap_or(0);
        if kit == 0 {
            continue;
        }
        if let Err(e) = play_kit(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Id(kit),
            Some(d.pos),
            SoundCategory::Sfx,
        ) {
            warn!("pet dismiss sound (kit {kit}): {e:#}");
        }
    }
}

/// The kit a unit's body loop holds, 0 none. A living unit's plays; a dead one's armed loop runs on
/// until its death anim stops it (`0x756227`), a seated one's at its seat's exit, or the feign flag
/// does (`0x73c627`). None starts on the dead (`0x74680b`-`0x74681c`), a rebuild's ask neither.
fn body_loop(
    kit: u32,
    armed: Option<u32>,
    f: &ObjectFields,
    death_ran: bool,
    disabled: bool,
) -> u32 {
    let feigns = f.unit_flags2() & UNIT_FLAG2_FEIGN_DEATH != 0;
    let alive = f.unit_health().unwrap_or(0) > 0 && !f.unit_reads_dead();
    let runs_on = !death_ran && armed == Some(kit);
    if !disabled && !feigns && (alive || runs_on) {
        kit
    } else {
        0
    }
}

/// The fade a unit's body loop stops with, 0.5 s (`0x746340`, `0x9e2ec4`).
const BODY_LOOP_FADE_MS: u64 = 500;

/// A unit's armed body loop.
#[derive(Clone, Copy)]
struct ArmedLoop {
    kit: u32,
    /// The unit's display at the last ask, 0 for none.
    seen: u32,
    /// The display it was last rebuilt with, which the rebuild's gate compares against.
    built: u32,
    /// A rebuild's ask was refused: the unit is silent until its next ask.
    refused: bool,
}

/// The body loop (column 23, an elemental's rumble, a shredder's engine) while alive, under the
/// reference's gate ([`body_loop`]), the column nonzero. A unit is asked when it is created or its
/// display, mount or descriptor changes, as the reference asks from its create, display, mount, life
/// and flag handlers (`0x7467f0`); an armed loop is then tended each frame, which restarts it after an
/// out-of-range cull. A display rebuild (`0x73e410`) fades it out and asks again; on the same kit that
/// ask is refused, as one within 2.45 yd still sounds, its own fading one (`0x746871` -> `0x4cfe00`),
/// and the unit stays silent until a later one: another rebuild, its next life or another loop. It
/// loops whatever the kit's `0x200` flag, which half the column's kits omit: the
/// reference never reads the kit's flags.
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // one Bevy system's full input set
fn creature_body_loops(
    units: Query<(
        Entity,
        &NetEntity,
        &ObjectStore,
        &Transform,
        Option<&MountChild>,
        Has<DespawnFade>,
    )>,
    changed: Query<
        Entity,
        (
            With<ObjectStore>,
            Or<(
                Changed<NetEntity>,
                Changed<ObjectStore>,
                Changed<MountChild>,
            )>,
        ),
    >,
    mut dismounted: RemovedComponents<MountChild>,
    mut swaps: MessageReader<DisplaySwapped>,
    mounts: Query<&NetEntity, With<MountBody>>,
    changed_mounts: Query<&MountBody, Changed<NetEntity>>,
    mut deaths: MessageReader<DeathSound>,
    // The loop last armed per unit: a mount swap changes its kit, and the old loop must stop.
    (mut armed, mut due, mut primed): (
        Local<EntityHashMap<ArmedLoop>>,
        Local<EntityHashSet>,
        Local<bool>,
    ),
    voices: Option<Res<CreatureVoices>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    let ran: Vec<Entity> = deaths.read().map(|d| d.entity).collect();
    // Read every run, so no swap is left to look like a forced update later.
    let swapped: EntityHashSet = swaps.read().map(|s| s.entity).collect();
    let (Some(voices), Some(mut kits), Some(assets)) = (voices, kits, assets) else {
        // A change seen here is spent, so the first run with sound asks every unit.
        *primed = false;
        return;
    };
    let listener = listener.pos;
    due.clear();
    if std::mem::replace(&mut *primed, true) && !voices.is_changed() {
        due.extend(&changed);
        due.extend(dismounted.read());
        due.extend(changed_mounts.iter().map(|m| m.host));
        due.extend(armed.keys());
    } else {
        dismounted.clear();
        due.extend(units.iter().map(|(entity, ..)| entity));
    }
    if due.is_empty() {
        return;
    }
    // What plays now, once: each unit asks about itself alone, and its own stop and play below
    // touch no other unit's answer (a per-unit channel scan was units × channels).
    let playing: bevy::platform::collections::HashSet<(Entity, u32)> = out
        .channels
        .iter()
        .filter_map(|c| c.source().map(|s| (s, c.kit)))
        .collect();
    armed.retain(|&entity, _| units.contains(entity));
    for (entity, net, store, transform, mount_child, disabled) in units.iter_many(due.iter()) {
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        // The mount-preferred row (`+0xb44 ?: +0xb40`): a mechanostrider's engine.
        let display = mount_child
            .and_then(|mc| mounts.get(mc.0).ok())
            .and_then(|m| m.display_id)
            .or(net.display_id);
        let kit = display
            .and_then(|d| voices.0.for_display(d))
            .map(|v| v.loop_sound)
            // A kit absent from SoundEntries is silent, as `0x4c6a40` returns 5 on it.
            .filter(|&k| kits.catalog().get(k).is_some())
            .unwrap_or(0);
        let prev = armed.get(&entity).copied();
        let display = net.display_id.unwrap_or(0);
        // A display change the rebuild's gate passes, or a forced update (`0x716d0a`), which
        // swaps with no change.
        let rebuilt = prev.is_some_and(|p| {
            if p.seen == display {
                swapped.contains(&entity)
            } else {
                voices.0.rebuilds(p.built, display)
            }
        });
        let runs = prev.filter(|p| !rebuilt && !p.refused).map(|p| p.kit);
        let desired = body_loop(kit, runs, &store.0, ran.contains(&entity), disabled);
        let sounding = prev.filter(|p| playing.contains(&(entity, p.kit)));
        let refused = if rebuilt {
            sounding.is_some_and(|p| p.kit == desired)
        } else {
            prev.is_some_and(|p| p.refused && p.kit == desired)
        };
        // Stop a superseded loop: a rebuild, death, or a mount swap that changed the row.
        if let Some(prev) = sounding {
            if rebuilt || prev.kit != desired {
                fade_source_kit(&mut out, entity, prev.kit, BODY_LOOP_FADE_MS);
            }
        }
        if desired == 0 {
            armed.remove(&entity);
            continue;
        }
        let built = prev.filter(|_| !rebuilt).map_or(display, |p| p.built);
        armed.insert(
            entity,
            ArmedLoop {
                kit: desired,
                seen: display,
                built,
                refused,
            },
        );
        // 12340 bug, not kept: an ask over the playing loop stops it (`0x746845`, `0x7468da`).
        if !refused && !playing.contains(&(entity, desired)) {
            // Out of range this allocates nothing, and the next frame retries.
            if let Err(e) = play_kit_ext(
                &mut kits,
                &assets,
                &mut out,
                &config,
                listener,
                KitRef::Id(desired),
                Some(transform.translation),
                SoundCategory::Sfx,
                PlayExtras {
                    source: Some(entity),
                    latch: Latch::BodyLoop,
                    force_loop: true,
                    ..default()
                },
            ) {
                warn!("body loop (kit {desired}): {e:#}");
            }
        }
    }
}

/// Routes the CreatureSoundData anim tags. A mounted unit's tags fire on the mount child, which
/// carries the mount's display, so they resolve the mount's voice.
///
/// - `$FD1..$FD4`: fidget columns 1 to 4, ungated; the reference reads `row[+0x38 + 4*(n-1)]`, and
///   a zero column is silent. `$FD5..$FD9` are silent in the reference too, which reads only four
///   fidget columns. The reference plays these and `$FDX` at the unit's origin + 2.0 z; here they
///   play at the origin.
/// - `$WNG`/`$WGG`: wing flap and glide, on the class route against a threshold of 100, so always
///   played, outside the mute set {0, 1, 2, 3, 8}.
/// - `$FDX`: the stand vocal, never the local player's, then a [`STAND_CHANCE`] roll, then a
///   [`STAND_COOLDOWN`] on one world-wide timestamp. `Crocodile.m2` keys it at t=0 of a looping
///   Stand, so ungated it would croak every 4 s.
fn creature_anim_vocals(
    mut events: MessageReader<AnimSoundEvent>,
    // GlobalTransform: the mount child's local Transform is seat-relative.
    units: Query<(
        &NetEntity,
        &GlobalTransform,
        Has<SelfPlayer>,
        Has<ActiveMover>,
    )>,
    mounts: Query<&MountBody>,
    // The class-5 window: one timestamp for the whole world, as in the reference.
    mut stand_window: Local<Option<std::time::Duration>>,
    time: Res<Time>,
    voices: Option<Res<CreatureVoices>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if events.is_empty() {
        return;
    }
    let (Some(voices), Some(mut kits), Some(assets)) = (voices, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    let now = time.elapsed();
    for ev in events.read() {
        let Ok((net, transform, is_self, _)) = units.get(ev.entity) else {
            continue;
        };
        let Some(voice) = net.display_id.and_then(|d| voices.0.for_display(d)) else {
            continue;
        };
        // `$FDX`'s gates run before the zero-column bail, and any allowed attempt stamps the
        // window, even a silent or culled one.
        if ev.ident == *b"$FDX" {
            if is_self {
                continue; //
            }
            if !bark_chance_pass(STAND_CHANCE, kits.roll()) {
                continue;
            }
            if stand_window.is_some_and(|last| now < last + STAND_COOLDOWN) {
                continue;
            }
            *stand_window = Some(now);
        }
        let kit = match &ev.ident {
            b"$FD1" => voice.fidget[0],
            b"$FD2" => voice.fidget[1],
            b"$FD3" => voice.fidget[2],
            b"$FD4" => voice.fidget[3],
            b"$FDX" => voice.stand,
            b"$WNG" => voice.wing_flap,
            b"$WGG" => voice.wing_glide,
            _ => 0,
        };
        if kit == 0 {
            continue;
        }
        // The class vocals ask whose they are, a mount's keys for the rider; a fidget never does
        // (`0x7462e0`).
        let class_vocal = matches!(&ev.ident, b"$FDX" | b"$WNG" | b"$WGG");
        let unit = mounts.get(ev.entity).map_or(ev.entity, |m| m.host);
        let own = class_vocal
            && units
                .get(unit)
                .is_ok_and(|(net, _, is_you, moved)| own_vocal(net.kind, is_you, moved));
        if let Err(e) = play_kit_ext(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Id(kit),
            Some(transform.translation()),
            SoundCategory::Sfx,
            PlayExtras { own, ..default() },
        ) {
            warn!("creature vocal (kit {kit}): {e:#}");
        }
    }
}

/// The hard-landing grunt: the reference's landing predictor voices a landing past the hard
/// threshold with the class-2 wound vocal (column `+0xc`, `injury[0]`), predicted client-side;
/// `SMSG_ENVIRONMENTALDAMAGELOG` plays nothing. The dust in `creature_anim::env_damage` shares
/// [`crate::creature_anim::HardLanding`], which the landing decides ([`crate::creature_anim::lands_hard`]).
fn fall_landing_vocals(
    mut landings: MessageReader<crate::creature_anim::HardLanding>,
    units: Query<(&NetEntity, &Transform, Has<SelfPlayer>, Has<ActiveMover>)>,
    voices: Option<Res<CreatureVoices>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if landings.is_empty() {
        return;
    }
    let (Some(voices), Some(mut kits), Some(assets)) = (voices, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for l in landings.read() {
        if !l.voiced {
            continue;
        }
        let Ok((net, transform, is_you, moved)) = units.get(l.entity) else {
            continue;
        };
        let kit = net
            .display_id
            .and_then(|d| voices.0.for_display(d))
            .map(|v| v.injury[0])
            .unwrap_or(0);
        if kit == 0 {
            continue;
        }
        if let Err(e) = play_kit_ext(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Id(kit),
            Some(transform.translation),
            SoundCategory::Sfx,
            PlayExtras {
                own: own_vocal(net.kind, is_you, moved),
                ..default()
            },
        ) {
            warn!("fall-landing vocal (kit {kit}): {e:#}");
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_message::<DeathSound>()
        .add_message::<UnitVoicesEnd>()
        .add_systems(Startup, load_creature_voices.after(AssetSet::Open))
        .add_systems(
            PostUpdate,
            (
                death_vocals,
                creature_anim_vocals,
                ai_reaction_vocals,
                pet_talk_vocals,
                pet_dismiss_sounds,
                fall_landing_vocals,
                creature_body_loops,
            )
                // A freed unit's voices are let go of before the reaper reaches them.
                .before(super::greeting::stop_on_despawn)
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
}

#[cfg(test)]
mod tests {
    use super::super::kit::occupies_voice_slot;
    use super::*;

    /// Every `SMSG_AI_REACTION` HOSTILE arrival for a bear pet in one traced session, in seconds
    /// from the first: 63 inside 19 s, the rate vmangos sends by design.
    const BEAR_BURST_S: [f32; 63] = [
        0.000, 0.000, 0.000, 1.417, 2.950, 4.481, 5.997, 7.530, 9.046, 10.589, 10.670, 10.792,
        12.312, 12.413, 12.546, 12.603, 12.713, 12.813, 12.912, 13.013, 13.112, 13.214, 13.315,
        13.424, 13.528, 13.624, 13.740, 13.829, 13.928, 14.032, 14.137, 14.239, 14.331, 14.449,
        14.545, 14.646, 14.745, 14.847, 16.393, 16.499, 16.684, 16.789, 16.909, 17.013, 17.096,
        17.205, 17.303, 17.411, 17.540, 17.612, 17.711, 17.811, 17.920, 18.032, 18.111, 18.232,
        18.340, 18.418, 18.553, 18.623, 18.728, 18.827, 18.928,
    ];

    /// Kit 478 `BearAggro`'s one variation, `mBearAggroA.wav`: 3.166 s at 22 050 Hz.
    const BEAR_AGGRO_S: f32 = 3.166;

    /// Replays a burst through the `[unit+0x908]` slot and returns the arrivals that sound; the
    /// slot frees when its sound ends.
    fn barks_that_sound(arrivals: &[f32], clip: f32) -> Vec<f32> {
        let bear = Entity::from_raw_u32(1).expect("valid entity id");
        let mut slot: Option<(Option<Entity>, Latch, f32)> = None;
        let mut sounded = Vec::new();
        for &t in arrivals {
            if slot.is_some_and(|(_, _, ends)| ends <= t) {
                slot = None;
            }
            if slot.is_some_and(|(src, l, _)| occupies_voice_slot(src, l, bear)) {
                continue; // category 0 is the lowest: a live bark wins
            }
            slot = Some((Some(bear), Latch::Voice(BARK_AGGRO), t + clip));
            sounded.push(t);
        }
        sounded
    }

    /// Through the voice slot the measured burst is five barks, none overlapping.
    #[test]
    fn the_voice_slot_collapses_the_measured_bear_burst() {
        assert_eq!(
            BEAR_BURST_S.len(),
            63,
            "ungated, every arrival sounds — the reported symptom",
        );

        let sounded = barks_that_sound(&BEAR_BURST_S, BEAR_AGGRO_S);
        assert_eq!(
            sounded,
            vec![0.0, 4.481, 9.046, 12.312, 16.393],
            "the slot admits a bark only once the last one has finished",
        );
        for pair in sounded.windows(2) {
            assert!(
                pair[1] - pair[0] >= BEAR_AGGRO_S,
                "two barks {pair:?} overlap — the phasing the report describes",
            );
        }
    }

    /// The slot is per unit: a second bear keeps its own voice.
    #[test]
    fn the_voice_slot_is_per_unit() {
        let (a, b) = (
            Entity::from_raw_u32(1).expect("valid entity id"),
            Entity::from_raw_u32(2).expect("valid entity id"),
        );
        let barking = (Some(a), Latch::Voice(BARK_AGGRO));
        assert!(occupies_voice_slot(barking.0, barking.1, a));
        assert!(!occupies_voice_slot(barking.0, barking.1, b));
    }

    /// Both death edges, which stop the emote voice; a health change that lands above 0 is none.
    #[test]
    fn a_death_edge_is_health_reaching_zero_or_the_dead_flag_setting() {
        use benilla_protocol::field::{
            FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH, UNIT_DYNFLAG_DEAD,
        };
        use benilla_protocol::messages::ObjectType;
        let edge = |index, old, new| FieldChanged {
            entity: Entity::PLACEHOLDER,
            guid: 7,
            kind: ObjectType::Player,
            index,
            old,
            new,
        };
        assert!(died(&edge(FIELD_UNIT_HEALTH, 10, 0)));
        assert!(!died(&edge(FIELD_UNIT_HEALTH, 10, 3)));
        assert!(!died(&edge(FIELD_UNIT_HEALTH, 0, 0)));
        assert!(died(&edge(FIELD_UNIT_DYNAMIC_FLAGS, 0, UNIT_DYNFLAG_DEAD)));
        assert!(!died(&edge(
            FIELD_UNIT_DYNAMIC_FLAGS,
            UNIT_DYNFLAG_DEAD,
            UNIT_DYNFLAG_DEAD
        )));
    }

    /// A death cuts the unit's greeting and emote voice (`0x72937c`, `0x729399`), by its field's edge
    /// or run by its destroy; a disable fades its body loop over 0.5 s (`0x735068`) and its greeting
    /// over 2 s (`0x735630`), each let go of at once, and finds no greeting a death cut. Its bark and
    /// another unit's voices sound on.
    #[test]
    fn a_death_cuts_the_greeting_and_emote_voice_and_a_disable_fades_the_loop_and_greeting() {
        use super::super::spell::LoopRig;
        use bevy::ecs::system::RunSystemOnce;
        let id = |n| Entity::from_raw_u32(n).expect("valid entity id");
        let (unit, other) = (id(1), id(2));
        let bark = Latch::Voice(BARK_DEATH);
        let own = [Latch::Greeting, Latch::EmoteVoice, bark, Latch::BodyLoop];
        let dead = vec![bark, Latch::BodyLoop];
        // The levels a quarter second in, a half, a whole and nearly two.
        let (greeting, body) = ([0.875, 0.75, 0.5, 0.05], [0.5, 0.0, 0.0, 0.0]);
        for (edge, stops, left, faded) in [
            (true, vec![], dead.clone(), vec![]),
            (false, vec![true], dead, vec![]),
            (
                false,
                vec![false],
                vec![Latch::EmoteVoice, bark],
                vec![greeting, body],
            ),
            (false, vec![true, false], vec![bark], vec![body]),
            (true, vec![false], vec![bark], vec![body]),
        ] {
            let case = format!("edge {edge}, stops {stops:?}");
            let mut rig = LoopRig::new();
            for e in [unit, other] {
                own.iter().for_each(|&l| rig.hold(e, l));
            }
            let mut world = World::new();
            world.insert_non_send_resource(rig.out);
            world.init_resource::<SoundConfig>();
            world.init_resource::<AudioListener>();
            world.init_resource::<Time<Real>>();
            world.init_resource::<Messages<FieldChanged>>();
            world.init_resource::<Messages<DeathSound>>();
            world.init_resource::<Messages<UnitVoicesEnd>>();
            if edge {
                world.write_message(FieldChanged {
                    entity: unit,
                    guid: 7,
                    kind: benilla_protocol::messages::ObjectType::Unit,
                    index: benilla_protocol::field::FIELD_UNIT_HEALTH,
                    old: 10,
                    new: 0,
                });
            }
            for death in stops {
                stop_voices(&mut world, unit, death);
            }
            world.run_system_once(death_vocals).unwrap();
            let of = |world: &World, e: Entity| -> Vec<Latch> {
                let out = world.non_send_resource::<SoundOutput>();
                let held = out.channels.iter().filter(|c| c.source() == Some(e));
                held.map(|c| c.latch).collect()
            };
            assert_eq!(of(&world, unit), left, "{case}");
            for (i, step) in [0.25, 0.25, 0.5, 0.9].into_iter().enumerate() {
                world
                    .resource_mut::<Time<Real>>()
                    .advance_by(std::time::Duration::from_secs_f32(step));
                world
                    .run_system_once(super::super::kit::pump_channels)
                    .unwrap();
                let out = world.non_send_resource::<SoundOutput>();
                let freed = out.channels.iter().filter(|c| c.source().is_none());
                let levels: Vec<f32> = freed.map(|c| c.fade.unwrap().level()).collect();
                let want: Vec<f32> = faded.iter().map(|f| f[i]).filter(|&l| l > 0.0).collect();
                assert_eq!(levels.len(), want.len(), "{case}, step {i}: {levels:?}");
                for (level, want) in levels.iter().zip(&want) {
                    assert!((level - want).abs() < 1e-3, "{case}, step {i}: {levels:?}");
                }
            }
            assert_eq!(of(&world, other), own, "{case}");
        }
    }

    /// A freed unit's body loop fades out as its destructor leaves it (`0x734bc9`), its greeting cut
    /// (`0x734bbf`).
    #[test]
    fn a_freed_units_body_loop_fades_and_its_greeting_is_cut() {
        use super::super::spell::LoopRig;
        let mut app = App::new();
        app.add_systems(Update, super::super::greeting::stop_on_despawn);
        let unit = app.world_mut().spawn_empty().id();
        let mut rig = LoopRig::new();
        [Latch::Greeting, Latch::BodyLoop]
            .iter()
            .for_each(|&l| rig.hold(unit, l));
        app.world_mut().insert_non_send_resource(rig.out);
        app.world_mut().entity_mut(unit).insert(NetEntity {
            kind: EntityKind::Unit,
            display_id: None,
            scale: 1.0,
        });
        app.update();
        app.world_mut().entity_mut(unit).despawn();
        app.update();
        let out = app.world().non_send_resource::<SoundOutput>();
        assert_eq!(out.channels.len(), 1, "the loop alone, fading");
        assert!(out.channels[0].source().is_none() && out.channels[0].fade.is_some());
    }

    /// A killed unit's loop runs on until its death anim, at its seat's exit for a passenger
    /// (`0x756227`); the feign flag stops it at once, none starts on the dead (`0x74680b`), and a
    /// disabled unit's is not asked for again (`0x735068`).
    #[test]
    fn a_body_loop_ends_with_the_death_anim() {
        use benilla_protocol::field::{
            FIELD_UNIT_FLAGS_2, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
        };
        let unit = |health, flags2| {
            ObjectFields::from_pairs(&[
                (FIELD_UNIT_MAXHEALTH, 100),
                (FIELD_UNIT_HEALTH, health),
                (FIELD_UNIT_FLAGS_2, flags2),
            ])
        };
        assert_eq!(body_loop(9, None, &unit(100, 0), false, false), 9, "alive");
        assert_eq!(body_loop(9, Some(9), &unit(0, 0), false, false), 9, "held");
        assert_eq!(
            body_loop(9, Some(9), &unit(0, 0), true, false),
            0,
            "the anim"
        );
        assert_eq!(
            body_loop(9, Some(9), &unit(100, 1), false, false),
            0,
            "a feign"
        );
        assert_eq!(body_loop(9, None, &unit(0, 0), false, false), 0, "a corpse");
        assert_eq!(
            body_loop(9, Some(8), &unit(0, 0), false, false),
            0,
            "a new row"
        );
        assert_eq!(
            body_loop(9, Some(9), &unit(100, 0), false, true),
            0,
            "a disabled unit"
        );
    }

    /// The feign flag's own rise cries (`0x73c630`); its fall and another bit's rise do not.
    #[test]
    fn the_feign_flag_cries_as_it_sets() {
        let edge = |index, old, new| FieldChanged {
            entity: Entity::PLACEHOLDER,
            guid: 7,
            kind: benilla_protocol::messages::ObjectType::Unit,
            index,
            old,
            new,
        };
        let flags2 = benilla_protocol::field::FIELD_UNIT_FLAGS_2;
        assert!(feigned(&edge(flags2, 0x800, 0x801)));
        assert!(!feigned(&edge(flags2, 0x801, 0x800)));
        assert!(!feigned(&edge(flags2, 0x801, 0x2_0801)));
        assert!(!feigned(&edge(flags2 + 1, 0, 1)));
    }

    /// `Sound_EnablePetSounds` off mutes a pet's aggro, order and attack barks, never its death cry
    /// and never a unit without a pet number (`0x7474b0`).
    #[test]
    fn pet_sounds_off_mutes_a_pets_barks_but_not_its_death() {
        for state in [BARK_AGGRO, BARK_PET_ORDER, BARK_PET_ATTACK] {
            assert!(pet_bark_muted(false, true, state));
            assert!(!pet_bark_muted(true, true, state));
            assert!(!pet_bark_muted(false, false, state));
        }
        assert!(!pet_bark_muted(false, true, BARK_DEATH));
    }

    /// The priority rule at each boundary; refusing an equal state is what collapses a burst.
    #[test]
    fn a_held_bark_admits_only_a_strictly_higher_state() {
        // A free slot admits everything, including the lowest state.
        for state in [BARK_AGGRO, BARK_PET_ORDER, BARK_PET_ATTACK, BARK_DEATH] {
            assert!(bark_admitted(None, state), "free slot, state {state}");
        }
        // Equal is refused: `jle`, not `jl`.
        for state in [BARK_AGGRO, BARK_PET_ORDER, BARK_PET_ATTACK, BARK_DEATH] {
            assert!(!bark_admitted(Some(state), state), "equal, state {state}");
        }
        // A pet's attack bark cuts through its own aggro flare and order bark.
        assert!(bark_admitted(Some(BARK_AGGRO), BARK_PET_ORDER));
        assert!(bark_admitted(Some(BARK_AGGRO), BARK_PET_ATTACK));
        assert!(bark_admitted(Some(BARK_PET_ORDER), BARK_PET_ATTACK));
        // Nothing cuts through the death cry, the table's maximum.
        assert!(bark_admitted(Some(BARK_PET_ATTACK), BARK_DEATH));
        for state in [BARK_AGGRO, BARK_PET_ORDER, BARK_PET_ATTACK] {
            assert!(
                !bark_admitted(Some(BARK_DEATH), state),
                "over death: {state}"
            );
        }
        // The order bark does not interrupt an attack bark.
        assert!(!bark_admitted(Some(BARK_PET_ATTACK), BARK_PET_ORDER));
    }

    /// The five-arm jump table, column for column, and its two silences.
    #[test]
    fn the_bark_table_maps_each_state_to_its_column() {
        let voice = benilla_formats::CreatureVoice {
            exertion: [0; 2],
            injury: [0; 3],
            death: 314,
            stun: 0,
            stand: 0,
            footstep_class: 0,
            aggro: 694,
            wing_flap: 0,
            wing_glide: 0,
            alert: 1107,
            fidget: [0; 4],
            custom_attack: [0; 4],
            loop_sound: 0,
            impact_type: 0,
            jump_start: 0,
            jump_end: 0,
            pet_attack: 9097,
            pet_order: 9098,
            pet_dismiss: 9096,
        };
        assert_eq!(bark_kit(&voice, BARK_AGGRO), 694);
        assert_eq!(bark_kit(&voice, BARK_PET_ORDER), 9098);
        assert_eq!(bark_kit(&voice, BARK_PET_ATTACK), 9097);
        assert_eq!(bark_kit(&voice, BARK_DEATH), 314);
        // State 3 reads no column and a state past 4 is the range check's default; `alert`
        // (column 13) and `pet_dismiss` (column 29) are reached off this table.
        assert_eq!(bark_kit(&voice, 3), 0);
        assert_eq!(bark_kit(&voice, 5), 0);
        assert_eq!(bark_kit(&voice, 255), 0);
    }

    /// `UNIT_FIELD_HEALTH`.
    const HEALTH: u16 = 24;

    /// A live creature of `display` with its body loop armed and playing, over the install's
    /// files with no device: a later ask shows as a decode of its kit.
    fn looping_unit(
        data: &std::path::Path,
        display: u32,
    ) -> (World, Schedule, Entity, u32, impl Sized + use<>) {
        let mut chain = benilla_formats::open_chain(data).expect("open chain");
        let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
        let kit = voices.for_display(display).expect("a voice").loop_sound;
        assert_ne!(kit, 0, "display {display} has a body loop");
        let mut world = World::new();
        super::super::deviceless_rig(&mut world, chain);
        world.insert_resource(CreatureVoices(voices));
        world.init_resource::<Messages<DisplaySwapped>>();
        world.init_resource::<Messages<DeathSound>>();
        let unit = world
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: Some(display),
                    scale: 1.0,
                },
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(HEALTH, 100)])),
                Transform::default(),
            ))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems(creature_body_loops);
        schedule.run(&mut world);
        // The arming ask decoded the kit: forget it, and seat the channel the device would hold.
        let chain = world.resource::<WorldAssets>().chain.clone();
        let catalog = benilla_formats::load_sound_kit_catalog(&mut chain.lock_recover());
        world.insert_resource(SoundKits::new(catalog.expect("SoundEntries")));
        let mut device = super::super::mixer::tests::mock_manager();
        let fade = super::super::kit::ChannelFade::from_silence(1.0, 1.0);
        let channel = super::super::kit::silent_loop(&mut device, kit, unit, 0, fade);
        world
            .non_send_resource_mut::<SoundOutput>()
            .channels
            .push(channel);
        schedule.run(&mut world);
        assert!(!world.resource::<SoundKits>().opened(kit), "a tended loop");
        (world, schedule, unit, kit, device)
    }

    /// `(the old channel still live, the loop asked for again)` after the frame's run.
    fn after_run(world: &mut World, schedule: &mut Schedule, kit: u32) -> (bool, bool) {
        schedule.run(world);
        let live = !world.non_send_resource::<SoundOutput>().channels.is_empty();
        (live, world.resource::<SoundKits>().opened(kit))
    }

    fn change_display(world: &mut World, unit: Entity, display: u32) {
        world.get_mut::<NetEntity>(unit).expect("a unit").display_id = Some(display);
        world.write_message(DisplaySwapped { entity: unit });
    }

    /// Displays 69 and 171 are one model with `SoundID` 0, so one loop, and 12340 rebuilds
    /// between them, its new ask refused by the old loop's fade (`0x746871`); 17191 and 18848 are one
    /// model on one `SoundID`, which its gate passes over.
    #[test]
    fn a_display_rebuild_fades_the_body_loop_and_starts_none_on_the_same_kit() {
        let data = benilla_formats::wow_data_or_skip!();
        for (from, to, rebuilds) in [(69, 171, true), (17191, 18848, false)] {
            let (mut world, mut schedule, unit, kit, _device) = looping_unit(&data, from);
            change_display(&mut world, unit, to);
            assert_eq!(
                after_run(&mut world, &mut schedule, kit),
                (!rebuilds, false),
                "{from} -> {to}"
            );
            // Nor does a later health change start it, only the next life.
            for (health, asked) in [(90, false), (0, false), (100, rebuilds)] {
                let fields = benilla_protocol::ObjectFields::from_pairs(&[(HEALTH, health)]);
                world.entity_mut(unit).insert(ObjectStore(fields));
                let (_, opened) = after_run(&mut world, &mut schedule, kit);
                if rebuilds {
                    assert_eq!(opened, asked, "{from} -> {to}, health {health}");
                }
            }
        }
    }

    /// `SMSG_FORCE_DISPLAY_UPDATE` swaps with no display change, and rebuilds all the same; a second
    /// one, with the old loop gone, starts it.
    #[test]
    fn a_forced_display_update_fades_the_body_loop_and_the_next_starts_it() {
        let data = benilla_formats::wow_data_or_skip!();
        let (mut world, mut schedule, unit, kit, _device) = looping_unit(&data, 17191);
        world.write_message(DisplaySwapped { entity: unit });
        assert_eq!(after_run(&mut world, &mut schedule, kit), (false, false));
        assert_eq!(after_run(&mut world, &mut schedule, kit), (false, false));
        world.write_message(DisplaySwapped { entity: unit });
        assert_eq!(after_run(&mut world, &mut schedule, kit), (false, true));
    }

    #[test]
    fn a_display_change_on_a_dead_unit_starts_no_body_loop() {
        let data = benilla_formats::wow_data_or_skip!();
        let (mut world, mut schedule, unit, kit, _device) = looping_unit(&data, 69);
        world
            .entity_mut(unit)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (HEALTH, 0),
            ])));
        change_display(&mut world, unit, 171);
        assert_eq!(after_run(&mut world, &mut schedule, kit), (false, false));
        change_display(&mut world, unit, 69);
        assert_eq!(after_run(&mut world, &mut schedule, kit), (false, false));
    }

    /// `GryphonWound`'s creature: a voice for every play here but the stand and the pet barks.
    const GRYPHON: u32 = 935;

    /// Runs the vocal systems over what `send` writes for a unit of `kind` and `display`, one of
    /// [`super::super::OWN_CASES`], and says whether `kit` was played without a position.
    fn heard(
        data: &std::path::Path,
        (kind, case): (EntityKind, [bool; 3]),
        display: u32,
        kit: u32,
        send: impl Fn(&mut World, Entity),
    ) -> bool {
        use bevy::ecs::system::RunSystemOnce;
        let mut chain = benilla_formats::open_chain(data).expect("open chain");
        let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
        let mut world = World::new();
        super::super::deviceless_rig(&mut world, chain);
        world.insert_resource(CreatureVoices(voices));
        world.insert_resource(Time::<()>::default());
        world.init_resource::<Messages<FieldChanged>>();
        world.init_resource::<Messages<DeathSound>>();
        world.init_resource::<Messages<UnitVoicesEnd>>();
        world.init_resource::<Messages<AnimSoundEvent>>();
        world.init_resource::<Messages<crate::net::AiReactionMessage>>();
        world.init_resource::<Messages<crate::net::PetTalkMessage>>();
        world.init_resource::<Messages<crate::creature_anim::HardLanding>>();
        let net = NetEntity {
            kind,
            display_id: Some(display),
            scale: 1.0,
        };
        let unit = world
            .spawn((net, Transform::default(), GlobalTransform::default()))
            .id();
        super::super::stand_off(&mut world, unit, case);
        send(&mut world, unit);
        world.run_system_once(death_vocals).unwrap();
        world.run_system_once(creature_anim_vocals).unwrap();
        world.run_system_once(ai_reaction_vocals).unwrap();
        world.run_system_once(pet_talk_vocals).unwrap();
        world.run_system_once(fall_landing_vocals).unwrap();
        world.resource::<SoundKits>().opened(kit)
    }

    fn key(entity: Entity, ident: &[u8; 4]) -> AnimSoundEvent {
        AnimSoundEvent {
            entity,
            ident: *ident,
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        }
    }

    /// The active mover's barks are our own unit's (`0x7474b0`).
    #[test]
    fn the_active_movers_barks_have_no_position() {
        use benilla_protocol::messages::{ObjectType, PET_TALK_ORDER};
        const IMP: u32 = 268;
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, case, own, _) in super::super::OWN_CASES {
            let death = heard(&data, (kind, case), GRYPHON, 1376, |world, entity| {
                world.write_message(FieldChanged {
                    entity,
                    guid: 7,
                    kind: ObjectType::Unit,
                    index: benilla_protocol::field::FIELD_UNIT_HEALTH,
                    old: 10,
                    new: 0,
                });
            });
            let aggro = heard(&data, (kind, case), GRYPHON, 1378, |world, unit| {
                world.write_message(crate::net::AiReactionMessage {
                    unit,
                    hostile: true,
                });
            });
            let order = heard(&data, (kind, case), IMP, 9098, |world, unit| {
                world.write_message(crate::net::PetTalkMessage {
                    unit,
                    talk: PET_TALK_ORDER,
                });
            });
            assert_eq!([death, aggro, order], [own; 3], "{kind:?} {case:?}");
        }
    }

    /// The class vocals are our own unit's for our character and for a creature we move, not for a
    /// player we move (`0x747310`, `0x7631a0`). The fidgets always have a position (`0x7462e0`).
    #[test]
    fn our_own_class_vocals_have_no_position() {
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, case, _, own) in super::super::OWN_CASES {
            let alert = heard(&data, (kind, case), GRYPHON, 1377, |world, unit| {
                world.write_message(crate::net::AiReactionMessage {
                    unit,
                    hostile: false,
                });
            });
            let landing = heard(&data, (kind, case), GRYPHON, 1374, |world, entity| {
                world.write_message(crate::creature_anim::HardLanding {
                    entity,
                    descent: 20.0,
                    voiced: true,
                });
            });
            let keys = [(b"$WNG", 1103), (b"$WGG", 1274), (b"$FD1", 10083)].map(|(ident, kit)| {
                heard(&data, (kind, case), GRYPHON, kit, |world, unit| {
                    world.write_message(key(unit, ident));
                })
            });
            assert_eq!([alert, landing], [own; 2], "{kind:?} {case:?}");
            assert_eq!(keys, [own, own, false], "{kind:?} {case:?}");
        }
    }

    /// A mount's wing beat is the rider's vocal, whose unit it is in the reference.
    #[test]
    fn our_own_mounts_wing_beat_has_no_position() {
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, case, _, own) in super::super::OWN_CASES {
            let got = heard(&data, (kind, case), 1, 1103, |world, host| {
                let net = NetEntity {
                    kind: EntityKind::Unit,
                    display_id: Some(GRYPHON),
                    scale: 1.0,
                };
                let mount = world
                    .spawn((net, GlobalTransform::default(), MountBody { host }))
                    .id();
                world.write_message(key(mount, b"$WNG"));
            });
            assert_eq!(got, own, "{kind:?} {case:?}");
        }
    }
}
