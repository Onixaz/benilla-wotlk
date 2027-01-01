//! Zone music and ambience: the frame picks from the zone sound slots (`super::zone_slots`) and
//! moves each stream pair to its pick (`0x4c9910`). A start that plays nothing is retried every
//! tick with a fresh weighted pick: a missing file costs a tick, not the zone.

use std::sync::Mutex;

use anyhow::Context;
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use bevy::tasks::futures_lite::future;
use bevy::tasks::{block_on, IoTaskPool, Task};
use kira::sound::streaming::StreamingSoundData;
use kira::sound::FromFileError;

use benilla_formats::{AreaSoundCatalog, Chain};

use crate::net::{ServerSoundKind, ServerSoundMessage};
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_protocol::EntityKind;
use benilla_world::lighting::GameClock;

use super::advanced::AdvancedSounds;
use super::kit::{
    play_kit_ext, Follow, KitRef, Latch, PlayExtras, Priority, SoundCategory, SoundKits,
};
use super::mixer::{self, StreamingSoundHandle};
use super::zone_slots::{self, DesiredMusic, ZoneSoundSlots};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The zone-to-audio catalog; absent when the client data did not load.
#[derive(Resource)]
pub(crate) struct AreaSounds(pub(crate) AreaSoundCatalog);

/// The race to exploration-jingle catalog (`ChrRaces.dbc` column 3), played on
/// `SMSG_EXPLORATION_EXPERIENCE`; absent when the client data did not load.
#[derive(Resource)]
pub(crate) struct ExplorationSounds(pub(crate) benilla_formats::ExplorationSoundCatalog);

/// `ScreenEffect.dbc` rows; absent when the client data did not load.
#[derive(Resource)]
pub(crate) struct ScreenEffects(pub(crate) benilla_formats::ScreenEffectCatalog);

/// Aura effect id `0x104` (`260`): `Spell.dbc` `EffectApplyAuraName` for a screen-effect aura
/// (`0x4f88b0`).
const AURA_SCREEN_EFFECT: u32 = 260;

/// `ScreenEffect.dbc` row for a ghost outside an arena (`0x4f88b0`).
const SCREEN_EFFECT_GHOST: u32 = 1;

/// `ScreenEffect.dbc` row when `PLAYER_FIELD_BYTES2` byte 3 bit `0x40` is set (`0x4f88b0`).
const SCREEN_EFFECT_INVIS_VISION: u32 = 81;

/// Select the active `ScreenEffect.dbc` id (`0x4f88b0`):
/// 1. Reverse walk of the active player's auras for effect `260` (`0x104`), returning its
///    `effect_misc_value[j]`.
/// 2. `PLAYER_FLAGS & 0x10` (ghost) when the battlefield word is not an arena
///    (`[0xbea570] != 4`) → row `1`.
/// 3. `PLAYER_FIELD_BYTES2` byte 3 bit `0x40` (`0x4000_0000`) → row `81`.
/// 4. Otherwise `0` (clear override).
fn active_screen_effect_id(
    fields: Option<&benilla_protocol::ObjectFields>,
    auras: Option<&crate::unit_auras::UnitAuras>,
    spells: Option<&benilla_formats::SpellCatalog>,
    in_arena: bool,
) -> u32 {
    let Some(fields) = fields else {
        return 0;
    };
    if let (Some(auras), Some(spells)) = (auras, spells) {
        for aura in auras.iter().rev() {
            if aura.spell_id == 0 {
                continue;
            }
            let Some(spell) = spells.get(aura.spell_id) else {
                continue;
            };
            for (effect, misc) in spell
                .effect_apply_aura
                .iter()
                .zip(spell.effect_misc_value.iter())
            {
                if *effect == AURA_SCREEN_EFFECT {
                    return u32::try_from(*misc).unwrap_or(0);
                }
            }
        }
    }
    if fields.player_is_ghost() && !in_arena {
        return SCREEN_EFFECT_GHOST;
    }
    if fields.player_aura_vision().is_some_and(|v| v & 0x40 != 0) {
        return SCREEN_EFFECT_INVIS_VISION;
    }
    0
}

/// The effect row's `SoundAmbienceID` and `ZoneMusicID` (`0x4f7020`), `(0, 0)` without a row.
fn screen_effect_sound_ids(
    effects: Option<&benilla_formats::ScreenEffectCatalog>,
    effect_id: u32,
) -> (i32, i32) {
    let Some(row) = effects.and_then(|e| e.get(effect_id)) else {
        return (0, 0);
    };
    (row.sound_ambience_id as i32, row.zone_music_id as i32)
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct ScreenEffectInput<'w, 's> {
    effects: Option<Res<'w, ScreenEffects>>,
    spells: Option<Res<'w, crate::ui_action::Spells>>,
    arena: crate::ui_arena::ArenaInstance<'w>,
    self_player: Query<
        'w,
        's,
        (
            &'static crate::net::ObjectStore,
            Option<&'static crate::unit_auras::UnitAuras>,
        ),
        With<crate::net::SelfPlayer>,
    >,
}

impl ScreenEffectInput<'_, '_> {
    fn active_id(&self) -> u32 {
        let (fields, auras) = match self.self_player.single() {
            Ok((store, auras)) => (Some(&store.0), auras),
            Err(_) => (None, None),
        };
        active_screen_effect_id(
            fields,
            auras,
            self.spells.as_deref().map(|s| &s.catalog),
            self.arena.active(),
        )
    }
}

/// Day is 05:30 ≤ t < 21:00 on the server-synced clock, a hard step with no fade.
fn phase(clock: &GameClock) -> usize {
    if (330..1260).contains(&clock.minute) {
        zone_slots::DAY
    } else {
        zone_slots::NIGHT
    }
}

/// The outgoing music's fade: 4.0 s, stored as the pair's fade-out time (`0x4c9ab2`).
const MUSIC_FADE_OUT_MS: u64 = 4000;

/// The fade-in of a new or returning track while the pair plays: 4.0 s (`0x4c9a94`).
const MUSIC_FADE_IN_MS: u64 = 4000;

/// The fade-in when the pair is not playing: 0.01 s (`0x4c9aa6`).
const MUSIC_FADE_IN_IDLE_MS: u64 = 10;

/// The Lua `PlayMusic` slot's base volume, set with no fade under the MusicVolume slider (the glue
/// theme uses 0.8).
const LUA_MUSIC_VOLUME: f32 = 1.0;

/// The Lua slot's stop fade, 0.5 s (`0x4c8680`, `0x4c93bd`).
const LUA_MUSIC_STOP_FADE_MS: u64 = 500;

/// The ambience crossfade, both legs (out over `0x40a00000 = 5.0f`, in over `5.0f` to the kit
/// volume); submerge/emerge is instant instead.
const AMBIENCE_TRANSITION_FADE_MS: u64 = 5000;

/// A stream's finished callback (`0x4c9b15`): its kind, kit and interval as captured at the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MusicFinished {
    kind: usize,
    kit: u32,
    silence_min: u32,
    silence_max: u32,
}

/// A superseded stream still fading, with the callback it runs when its channel ends (`0x87b390`).
struct EndingMusic {
    handle: StreamingSoundHandle<FromFileError>,
    finished: MusicFinished,
    kit_vol: f32,
}

/// A fading ambience bed, kept resumable: a pick that returns to it fades it back in (`0x4c728a`).
struct EndingBed {
    handle: StreamingSoundHandle<FromFileError>,
    kit: u32,
    kit_vol: f32,
    /// The stored fade-out time (`0x878610`), which a stop with fade `-1.0` keeps (`0x87985b`).
    fade_out_ms: u64,
}

/// Scheduler state and the held stream handles; non-Send, as the handles are not `Sync`.
pub(super) struct ZoneAudio {
    /// The kit the music selector `0x4c88b0` last picked (0 = none), for the zone-update tests.
    zone_music: u32,
    /// The kit the ambience selector `0x4c86f0` last picked (0 = none), for the zone-update tests.
    zone_ambience: u32,
    /// The last slot-10 `ScreenEffect` row id written into slot 10 (`0x4f7020` -> `0x4c8fa0`).
    screen_effect: Option<u32>,
    /// The music slot: a zone track, an intro, or a server-pushed event track.
    music: Option<StreamingSoundHandle<kira::sound::FromFileError>>,
    music_watch: mixer::StreamWatch,
    /// The SoundEntries kit on the music slot (0 = none), what a repeat `SMSG_PLAY_MUSIC` is
    /// compared against.
    music_kit: u32,
    music_kit_vol: f32,
    /// The finished callback installed with `music` (`0x4c9b19`); a stop does not clear it.
    music_finished: Option<MusicFinished>,
    /// The pair's next slot: the replaced stream, fading out and still resumable (`0x4c727e`).
    music_next: Option<EndingMusic>,
    /// Detached fading streams, each running its callback when its channel ends (`0x87b390`).
    music_ending: Vec<EndingMusic>,
    /// The Lua `PlayMusic` slot, as in the reference: a second music stream beside the zone
    /// track's, driven only by `PlayMusic`/`StopMusic`.
    lua_music: Option<StreamingSoundHandle<kira::sound::FromFileError>>,
    /// The file on that slot, kept to reopen it at its natural end: the reference opens it with
    /// `SetLoopCount(-1)`, where this slot restarts it.
    lua_music_path: Option<String>,
    lua_music_watch: mixer::StreamWatch,
    /// Stopped Lua streams still fading over their 0.5 s (`0x4c8693`).
    lua_music_ending: Vec<StreamingSoundHandle<FromFileError>>,
    /// Music paths already warned about, so a retry every frame reports a bad file once.
    unplayable: std::collections::HashSet<String>,
    /// The camera shot last stopped for, as [`SoundConfig::cinematic_shot`]; a new one runs
    /// stop-all-music. No teardown resets it: a restart or a cover must not replay the stop, and
    /// every run's key is new.
    cinematic_shot: Option<(u64, usize)>,
    /// The looping ambience kit last asked for (0 = none): the bed playing, or the one opening.
    ambience_kit: u32,
    /// The kit the bed on `ambience` was started with (0 = none).
    ambience_playing_kit: u32,
    /// The bed playing and its base volume.
    ambience: Option<StreamingSoundHandle<FromFileError>>,
    ambience_kit_vol: f32,
    /// The bed's stored fade-out time: 0 as opened (`0x4c7091`), a swap's once faded (`0x4c7387`).
    ambience_fade_out_ms: u64,
    /// The pair's other bed, paused mid-fade: a pick back to its kit resumes it (`0x4c728a`).
    ambience_next: Option<EndingBed>,
    /// Detached fading beds whose pause has not completed yet.
    ambience_ending: Vec<EndingBed>,
    /// The next bed, opening off the main thread; the playing one holds until it lands.
    ambience_opening: Option<OpeningBed>,
    /// The playing bed's starvation meter: it reads from the archive as it plays.
    ambience_watch: mixer::StreamWatch,
    area: Option<u32>,
    rng: u32,
}

impl Default for ZoneAudio {
    fn default() -> Self {
        Self {
            zone_music: 0,
            zone_ambience: 0,
            screen_effect: None,
            music: None,
            music_watch: mixer::StreamWatch::new("zone music"),
            music_kit: 0,
            music_kit_vol: 1.0,
            music_finished: None,
            music_next: None,
            music_ending: Vec::new(),
            lua_music: None,
            lua_music_path: None,
            lua_music_watch: mixer::StreamWatch::new("Lua music"),
            lua_music_ending: Vec::new(),
            unplayable: std::collections::HashSet::new(),
            cinematic_shot: None,
            ambience_kit: 0,
            ambience_playing_kit: 0,
            ambience: None,
            ambience_kit_vol: 1.0,
            ambience_fade_out_ms: 0,
            ambience_next: None,
            ambience_ending: Vec::new(),
            ambience_opening: None,
            ambience_watch: mixer::StreamWatch::new("ambience"),
            area: None,
            rng: 0x1234_5677,
        }
    }
}

impl ZoneAudio {
    fn rand(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }

    /// The Lua music flag (`0xb4aaa4`, tested at `0x4c9a16`); asked of the path, not the handle, so
    /// it stays true across the loop's restart gap and a sound restart.
    fn lua_slot_live(&self) -> bool {
        self.lua_music_path.is_some()
    }
}

/// Startup: load the zone-audio catalog and the two race-sound ones.
fn load_area_sounds(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_area_sound_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} areas in the zone-audio catalog", cat.len());
            commands.insert_resource(AreaSounds(cat));
        }
        Err(e) => warn!("sound: zone-audio catalog failed to load: {e:#}"),
    }
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_exploration_sound_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!(
                "sound: {} races in the exploration-sound catalog",
                cat.len()
            );
            commands.insert_resource(ExplorationSounds(cat));
        }
        Err(e) => warn!("sound: exploration-sound catalog failed to load: {e:#}"),
    }
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_race_splash_sounds(&mut chain)
    };
    match loaded {
        Ok(kits) => {
            info!("sound: {} races with a splash sound", kits.len());
            commands.insert_resource(super::water::RaceSplashes(kits));
        }
        Err(e) => warn!("sound: race splash sounds failed to load: {e:#}"),
    }
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_screen_effects(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} rows in the screen-effect catalog", cat.len());
            commands.insert_resource(ScreenEffects(cat));
        }
        Err(e) => warn!("sound: screen-effect catalog failed to load: {e:#}"),
    }
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_world_state_zone_sounds(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!(
                "sound: {} rows in the world-state zone sound table",
                cat.len()
            );
            commands.insert_resource(zone_slots::ZoneSoundOverrides::from_catalog(&cat));
        }
        Err(e) => warn!("sound: world-state zone sound table failed to load: {e:#}"),
    }
}

/// The per-frame scheduler (`0x4c9910`): the polled slots, both selectors and the stream volumes.
pub(super) fn zone_audio(
    mut zone: NonSendMut<ZoneAudio>,
    mut out: NonSendMut<SoundOutput>,
    areas: Option<Res<AreaSounds>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    config: Res<SoundConfig>,
    clock: Res<GameClock>,
    time: Res<Time>,
    // The stream watch compares against wall time, not the paced virtual clock.
    real: Res<Time<bevy::time::Real>>,
    world: benilla_world::world_point::WorldPoint,
    mut slots: ResMut<ZoneSoundSlots>,
    screen_effect: ScreenEffectInput,
    movie: Option<Res<crate::ui_movie::MoviePlaying>>,
    ids: Option<Res<crate::area::ZoneIds>>,
) {
    let (Some(areas), Some(mut kits), Some(assets)) = (areas, kits, assets) else {
        return;
    };
    let now = time.elapsed_secs_f64();
    let phase = phase(&clock);
    let zone = &mut *zone;
    let slots = &mut *slots;
    let in_movie = movie.as_deref().is_some_and(|m| m.is_playing());
    let music_on = config.music_on(in_movie);
    let ambience_on = config.ambience_on(in_movie);
    let cx = zone_slots::music_context(now, Some(&config), movie.as_deref());

    // Each camera shot's music stop; ambience is untouched. Ahead of the cover's hold arm, which
    // returns, so the stop is not deferred to the reveal.
    apply_cinematic_shot(zone, slots, config.cinematic_shot, cx);

    // The screen's raise (`0x40ab70`) stops no sound: what plays runs on until `on_screen_drop`.
    if config.world_hold {
        under_loading_screen(zone, slots, &mut out, &config, cx);
        feed_streams(zone, &config, &out.advanced, f64::from(real.delta_secs()));
        return;
    }

    // The area the zone update resolved at its step (`0x78f020`), never the per-frame world state.
    zone.area = ids.as_deref().and_then(crate::area::ZoneIds::sound_area);

    // The idle writes the time of day when it moved (`0x4c9933`), then selects.
    if slots.time_of_day != phase {
        slots.time_of_day = phase;
    }
    // The intro cooldown array's length, `SoundEntries` max id + 1 (`0x4c8891`).
    slots.intro_table_len = kits.catalog().max_id().saturating_add(1);

    // `0x4f88b0` -> `0x4f7020`: the screen effect's row writes slot 10 (`0x4c8fa0`).
    let effect_id = screen_effect.active_id();
    if zone.screen_effect != Some(effect_id) {
        zone.screen_effect = Some(effect_id);
        let (ambience_id, music_id) =
            screen_effect_sound_ids(screen_effect.effects.as_deref().map(|e| &e.0), effect_id);
        slots.set_screen_effect_sounds(Some(&areas.0), ambience_id, music_id, cx);
    }

    // `0x5fe7c4` -> `0x4c8630`: the camera's underwater status writes slot 9's bed.
    let underwater = world.submersion().is_water();
    let underwater_changed = slots.set_submerged(underwater);

    // ---- music: the ended channels' callbacks (`0x87b390`), then the pick (`0x4c88b0`) ----
    reap_ended_music(zone, slots, music_on, cx.now, cx.no_delay);
    let desired = slots.pick_music(music_on, now, config.zone_music_no_delay);
    zone.zone_music = match desired {
        DesiredMusic::Kit { kit, .. } => kit,
        _ => 0,
    };

    // A Lua track (`0x4c9a1e`) or a cinematic (`0x4c9a57`) holds the transition for a later tick.
    if !zone.lua_slot_live() && !config.music_suppressed {
        transition_music(zone, slots, desired, music_on, |zone, kit, fade_in_ms| {
            start_music_stream(zone, &mut out, &mut kits, &assets, &config, kit, fade_in_ms)
        });
    }

    // ---- ambience: the pick (`0x4c86f0`); a non-submersion swap crossfades over 5.0 s ----
    reap_stopped_bed(zone);
    reap_ended_beds(zone);
    let desired_bed = slots.pick_ambience(ambience_on);
    let desired = u32::try_from(desired_bed.kit).unwrap_or(0);
    zone.zone_ambience = desired;
    if desired != zone.ambience_kit {
        // Submerge/emerge takes the no-fade branch: `0x4c8630`'s flag changed (`0x4c865c`).
        let fade_ms = if underwater_changed {
            0
        } else {
            AMBIENCE_TRANSITION_FADE_MS
        };
        // The type starts at 13 (`0x4c9944`) and keeps it when no slot carries a bed.
        swap_ambience(
            zone,
            &out,
            &mut kits,
            &assets,
            desired,
            desired_bed.kind.unwrap_or(13),
            fade_ms,
        );
    }
    land_ambience(zone, &mut out, &config);

    feed_streams(zone, &config, &out.advanced, f64::from(real.delta_secs()));
}

/// The frame under the loading screen (`0x40a958`): fades and callbacks run on, nothing is picked.
fn under_loading_screen(
    zone: &mut ZoneAudio,
    slots: &mut ZoneSoundSlots,
    out: &mut SoundOutput,
    config: &SoundConfig,
    cx: zone_slots::MusicContext,
) {
    // A bed selected before the raise still lands: 12340 opened it inside that call (`0x4c73c5`).
    land_ambience(zone, out, config);
    if zone.music.as_ref().is_some_and(|h| ended(h.state())) {
        // The pair no longer plays (`0x4c5d00`), which the callback's own selection reads.
        slots.music_playing = None;
        if let Some(f) = zone.music_finished.take() {
            slots.music_finished(
                f.kind,
                f.kit,
                f.silence_min,
                f.silence_max,
                cx.music_on,
                cx.now,
                cx.no_delay,
                || zone.rand(),
            );
        }
    }
    reap_ended_outgoing(zone, slots, cx.music_on, cx.now, cx.no_delay);
    reap_ended_beds(zone);
}

/// Whether a channel's sound is over: it stopped, or its fade-out ran out.
fn ended(state: kira::sound::PlaybackState) -> bool {
    matches!(
        state,
        kira::sound::PlaybackState::Stopped | kira::sound::PlaybackState::Paused
    )
}

/// The streams' frame: the watches, and the volumes under the advanced sounds' ducking (`0x4cb220`, `0x87a402`).
fn feed_streams(
    zone: &mut ZoneAudio,
    config: &SoundConfig,
    advanced: &AdvancedSounds,
    real_dt: f64,
) {
    let level = |c| config.category_amp(c) * advanced.duck(c, None);
    let music = level(SoundCategory::Music);
    let ambience = level(SoundCategory::Ambience);
    let tracks = zone.music_next.iter_mut().chain(&mut zone.music_ending);
    let beds = zone
        .ambience_next
        .iter_mut()
        .chain(&mut zone.ambience_ending);
    let fading = tracks
        .map(|e| (&mut e.handle, music * e.kit_vol))
        .chain(beds.map(|e| (&mut e.handle, ambience * e.kit_vol)));
    let playing = zone
        .music
        .iter_mut()
        .map(|h| (h, music * zone.music_kit_vol))
        .chain(
            zone.ambience
                .iter_mut()
                .map(|h| (h, ambience * zone.ambience_kit_vol)),
        );
    for (h, amp) in playing.chain(fading) {
        h.set_volume(mixer::amp_to_db(amp), mixer::glide());
    }
    // A track fading out on a dropped handle is not watched.
    if let Some(h) = &zone.music {
        zone.music_watch.feed(h, real_dt);
    }
    if let Some(h) = &zone.ambience {
        zone.ambience_watch.feed(h, real_dt);
    }
}

/// `0x4c9910`'s music transition (`0x4c7140`) over the selector's pick.
fn transition_music(
    zone: &mut ZoneAudio,
    slots: &mut ZoneSoundSlots,
    desired: DesiredMusic,
    music_on: bool,
    start: impl FnOnce(&mut ZoneAudio, u32, u64) -> bool,
) {
    match desired {
        // A slot 0-2 track waits out its silence interval (`0x4c9a44`).
        DesiredMusic::Delay => {}
        DesiredMusic::Off | DesiredMusic::None => {
            // Kind >= 11 stops the current sound and clears its kit, not the next's (`0x4c719a`).
            if let Some(mut h) = zone.music.take() {
                h.pause(mixer::fade(MUSIC_FADE_OUT_MS));
                if let Some(finished) = zone.music_finished.take() {
                    zone.music_ending.push(EndingMusic {
                        handle: h,
                        finished,
                        kit_vol: zone.music_kit_vol,
                    });
                } else {
                    h.stop(mixer::declick());
                }
                if music_on {
                    info!("zone music: stopped, no slot carries music");
                } else {
                    info!("zone music: faded out, music is off");
                }
                zone.music_watch.reset();
            }
            zone.music_finished = None;
            zone.music_kit = 0;
            zone.music_kit_vol = 1.0;
            slots.music_playing = None;
            slots.music_current_kind = desired.kind();
        }
        DesiredMusic::Kit {
            kit,
            kind,
            silence_min,
            silence_max,
        } => {
            // `0x4c725e`/`0x4c7270`/`0x4c7274`: the same kit still playing is left alone (0xf).
            if !(slot_holds(zone.music_kit, kit, zone.music.as_ref().map(|h| h.state()))
                && slots.music_playing == Some(kit))
            {
                // The pair's other slot still plays the kit: it fades back in (`0x4c728a`).
                if swap_back_music(zone, slots, kit) {
                    return;
                }
                // The next sound detaches before the start, its fade kept (`0x4c733f`, `0x87985b`).
                if let Some(old_next) = zone.music_next.take() {
                    zone.music_ending.push(old_next);
                }
                // The fade-in is 4.0 s while the pair plays, else 0.01 s (`0x4c9a8f`).
                let fade_in_ms = if zone
                    .music
                    .as_ref()
                    .is_some_and(|h| h.state().is_advancing())
                {
                    MUSIC_FADE_IN_MS
                } else {
                    MUSIC_FADE_IN_IDLE_MS
                };
                let old_kit = zone.music_kit;
                let old_kit_vol = zone.music_kit_vol;
                let old_playing = slots.music_playing;
                let old_finished = zone.music_finished.take();
                // The outgoing stream fades out, or keeps the fade under way (`0x4c73a0`).
                let outgoing = zone.music.take().map(|mut h| {
                    h.pause(mixer::fade(MUSIC_FADE_OUT_MS));
                    h
                });
                zone.music_finished = None;
                zone.music_watch.reset();
                zone.music_kit = 0;
                zone.music_kit_vol = 1.0;
                slots.music_playing = None;
                if start(zone, kit, fade_in_ms) {
                    // The slots swap: the outgoing stream becomes the pair's next (`0x4c73f0`).
                    if let Some(mut h) = outgoing {
                        if let Some(finished) = old_finished {
                            zone.music_next = Some(EndingMusic {
                                handle: h,
                                finished,
                                kit_vol: old_kit_vol,
                            });
                        } else {
                            h.stop(mixer::declick());
                        }
                    }
                    zone.music_finished = Some(MusicFinished {
                        kind,
                        kit,
                        silence_min,
                        silence_max,
                    });
                    slots.music_playing = Some(kit);
                    slots.music_current_kind = kind;
                } else {
                    // A failed start swaps nothing (`0x4c7402`): the outgoing stream stays current.
                    zone.music = outgoing;
                    zone.music_finished = old_finished;
                    zone.music_kit = old_kit;
                    zone.music_kit_vol = old_kit_vol;
                    slots.music_playing = old_playing;
                }
            }
        }
    }
}

/// Swap back to the pair's next sound when it still plays the desired kit (`0x4c728a`).
fn swap_back_music(zone: &mut ZoneAudio, slots: &mut ZoneSoundSlots, kit: u32) -> bool {
    let Some(next) = zone.music_next.as_ref() else {
        return false;
    };
    if next.finished.kit != kit || !next.handle.state().is_advancing() {
        return false;
    }
    let returning = zone
        .music_next
        .take()
        .expect("checked the pair's next sound");
    // `0x4c9a8f`-`0x4c9aa6`: the fade-in is 4.0 s while the pair plays, else 0.01 s.
    let fade_in_ms = if zone
        .music
        .as_ref()
        .is_some_and(|h| h.state().is_advancing())
    {
        MUSIC_FADE_IN_MS
    } else {
        MUSIC_FADE_IN_IDLE_MS
    };
    // The current sound fades out (`0x4c72e3`) into the next slot.
    if let Some(mut h) = zone.music.take() {
        h.pause(mixer::fade(MUSIC_FADE_OUT_MS));
        let kit_vol = zone.music_kit_vol;
        if let Some(finished) = zone.music_finished.take() {
            zone.music_next = Some(EndingMusic {
                handle: h,
                finished,
                kit_vol,
            });
        } else {
            h.stop(mixer::declick());
        }
    }
    zone.music_finished = None;
    zone.music_watch.reset();
    let EndingMusic {
        mut handle,
        finished,
        kit_vol,
    } = returning;
    // The old one fades back in from where it was (`0x4c731b`), its callback kept (`0x4c9af8`).
    handle.resume(mixer::fade(fade_in_ms));
    zone.music = Some(handle);
    zone.music_kit = finished.kit;
    zone.music_kit_vol = kit_vol;
    zone.music_finished = Some(finished);
    slots.music_playing = Some(finished.kit);
    slots.music_current_kind = finished.kind;
    true
}

/// Run the finished callbacks of the music that ended (`0x87b390`), each as captured at its start.
fn reap_ended_music(
    zone: &mut ZoneAudio,
    slots: &mut ZoneSoundSlots,
    music_on: bool,
    now: f64,
    no_delay: bool,
) {
    let paused = kira::sound::PlaybackState::Paused;
    if zone.music.as_ref().is_some_and(|h| ended(h.state())) {
        if let Some(mut h) = zone.music.take() {
            if h.state() == paused {
                h.stop(mixer::snap());
            }
        }
        let finished = zone.music_finished.take();
        zone.music_kit = 0;
        zone.music_kit_vol = 1.0;
        zone.music_watch.reset();
        // A natural end keeps the pair's type: only the stop paths clear it (`0x4c6450`).
        slots.music_playing = None;
        if let Some(f) = finished {
            slots.music_finished(
                f.kind,
                f.kit,
                f.silence_min,
                f.silence_max,
                music_on,
                now,
                no_delay,
                || zone.rand(),
            );
        }
    }
    reap_ended_outgoing(zone, slots, music_on, now, no_delay);
}

/// Release the next sound and the detached streams that ended, running each callback (`0x87b390`).
fn reap_ended_outgoing(
    zone: &mut ZoneAudio,
    slots: &mut ZoneSoundSlots,
    music_on: bool,
    now: f64,
    no_delay: bool,
) {
    let paused = kira::sound::PlaybackState::Paused;
    if zone
        .music_next
        .as_ref()
        .is_some_and(|e| ended(e.handle.state()))
    {
        let mut next = zone
            .music_next
            .take()
            .expect("checked the pair's next sound");
        if next.handle.state() == paused {
            next.handle.stop(mixer::snap());
        }
        let f = next.finished;
        slots.music_finished(
            f.kind,
            f.kit,
            f.silence_min,
            f.silence_max,
            music_on,
            now,
            no_delay,
            || zone.rand(),
        );
    }
    let mut i = 0;
    while i < zone.music_ending.len() {
        let state = zone.music_ending[i].handle.state();
        if ended(state) {
            let mut stream = zone.music_ending.remove(i);
            if state == paused {
                stream.handle.stop(mixer::snap());
            }
            let f = stream.finished;
            slots.music_finished(
                f.kind,
                f.kit,
                f.silence_min,
                f.silence_max,
                music_on,
                now,
                no_delay,
                || zone.rand(),
            );
        } else {
            i += 1;
        }
    }
}

/// Each camera shot's start stops all music (`0x52648a`); the cinematic's end writes no deadline.
fn apply_cinematic_shot(
    zone: &mut ZoneAudio,
    slots: &mut ZoneSoundSlots,
    shot: Option<(u64, usize)>,
    cx: zone_slots::MusicContext,
) {
    if shot == zone.cinematic_shot {
        return;
    }
    zone.cinematic_shot = shot;
    if shot.is_some() {
        stop_all_music(zone, slots, cx);
        info!("music: stopped for a cinematic shot");
    }
}

/// Whether the slot already runs `kit_id`; a `Stopped` handle not yet reaped does not hold it.
fn slot_holds(music_kit: u32, kit_id: u32, slot: Option<kira::sound::PlaybackState>) -> bool {
    music_kit == kit_id && slot.is_some_and(|s| s != kira::sound::PlaybackState::Stopped)
}

/// Whether `path` is newly unplayable: the reference retries a bad pick silently every tick, so
/// the log hears of each path once.
fn first_unplayable(zone: &mut ZoneAudio, path: &str) -> bool {
    zone.unplayable.insert(path.to_owned())
}

/// Open a music kit from silence under `fade_in_ms` in place of the slot's; whether one started.
fn start_music_stream(
    zone: &mut ZoneAudio,
    out: &mut SoundOutput,
    kits: &mut SoundKits,
    assets: &WorldAssets,
    config: &SoundConfig,
    kit_id: u32,
    fade_in_ms: u64,
) -> bool {
    // No zone track starts under a cinematic (`0x4c9a5d`), so no intro is stamped as played either.
    if config.music_suppressed {
        return false;
    }
    // Nor while a Lua track holds the override slot: the reference gates on the slot itself in the
    // pump, the zone-music change, the enable toggle, the play-by-id the reference's pause leg.
    if zone.lua_slot_live() {
        return false;
    }
    let Some(mixer_ref) = out.mixer.as_mut() else {
        return false;
    };
    let Some((path, kit_vol)) = kits.pick_stream(kit_id) else {
        return false;
    };
    let bytes = {
        let chain = assets.chain.lock_recover();
        chain.read(&path)
    };
    let data = match bytes.and_then(mixer::stream_from_bytes) {
        Ok(d) => d,
        Err(e) => {
            if first_unplayable(zone, &path) {
                warn!("zone music: {path} — {e:#}");
            }
            return false;
        }
    };
    let duck = out.advanced.duck(SoundCategory::Music, None);
    let start_amp = config.category_amp(SoundCategory::Music) * duck * kit_vol;
    play_music_stream(
        zone,
        data,
        &path,
        kit_id,
        kit_vol,
        start_amp,
        fade_in_ms,
        |data| mixer_ref.play_stream(data),
    )
}

/// Start a new sound from silence (`0x8797cc`) under the fade-in stored on it (`0x4c7077`).
fn music_stream_data(
    data: StreamingSoundData<FromFileError>,
    start_amp: f32,
    fade_in_ms: u64,
) -> StreamingSoundData<FromFileError> {
    data.volume(mixer::amp_to_db(start_amp))
        .fade_in_tween(Some(mixer::fade(fade_in_ms)))
}

/// Play an opened music stream and install it on the slot; a start error is logged once per path.
#[allow(clippy::too_many_arguments)] // the opened stream, its kit identity and the play seam
fn play_music_stream(
    zone: &mut ZoneAudio,
    data: StreamingSoundData<FromFileError>,
    path: &str,
    kit_id: u32,
    kit_vol: f32,
    start_amp: f32,
    fade_in_ms: u64,
    play: impl FnOnce(
        StreamingSoundData<FromFileError>,
    ) -> anyhow::Result<StreamingSoundHandle<FromFileError>>,
) -> bool {
    let data = music_stream_data(data, start_amp, fade_in_ms);
    match play(data) {
        Ok(h) => {
            info!("zone music: {path}");
            // One stream per slot: a dropped kira handle keeps playing, so the old one fades.
            if let Some(mut outgoing) = zone.music.take() {
                outgoing.stop(mixer::fade(MUSIC_FADE_OUT_MS));
            }
            zone.music = Some(h);
            zone.music_kit = kit_id;
            zone.music_kit_vol = kit_vol;
            true
        }
        Err(e) => {
            if first_unplayable(zone, path) {
                warn!("zone music: {path} — {e:#}");
            }
            false
        }
    }
}

/// `PlayMusic`'s body (`0x4c9110`), past its refusals: creating the stream cuts the slot's old one
/// first (`0x87eea7`-`0x87eec8`), even when the new name then opens nothing; only a stream that
/// plays sets the flag (`0x4c9278`) and stops the zone pair (`0x4c9282`). No zone deadline is
/// written: the zone track's own end arms its silence interval, as any finished track does. `open`
/// is [`open_lua_music`], which sets the flag only on a stream that opened.
fn play_lua_music(
    zone: &mut ZoneAudio,
    slots: Option<&mut ZoneSoundSlots>,
    open: impl FnOnce(&mut ZoneAudio) -> bool,
) {
    if let Some(mut h) = zone.lua_music.take() {
        h.stop(mixer::declick());
        info!("Lua music: replaced");
    }
    zone.lua_music_watch.reset();
    if open(zone) {
        stop_zone_pair_under_lua(zone, slots);
    }
}

/// The play's zone pair stop (`0x4c9282` -> `0x4c6450`): both sounds detach and fade on.
fn stop_zone_pair_under_lua(zone: &mut ZoneAudio, slots: Option<&mut ZoneSoundSlots>) {
    let kit_vol = zone.music_kit_vol;
    if let Some(mut h) = zone.music.take() {
        info!("zone music: faded out under a Lua PlayMusic");
        if let Some(finished) = zone.music_finished.take() {
            // A stream already fading keeps its fade: `0x879879` only sets the flags.
            if matches!(
                h.state(),
                kira::sound::PlaybackState::Playing | kira::sound::PlaybackState::Resuming
            ) {
                h.stop(mixer::fade(MUSIC_FADE_OUT_MS));
            }
            zone.music_ending.push(EndingMusic {
                handle: h,
                finished,
                kit_vol,
            });
        } else {
            h.stop(mixer::declick());
        }
    }
    zone.music_finished = None;
    // The slots read kit 0 (`0x4c64a6`), so neither is a swap-back target.
    zone.music_kit = 0;
    zone.music_kit_vol = 1.0;
    zone.music_watch.reset();
    // The next slot's sound detaches too, its stored fade under way kept (`0x4c64ad`, `0x87985b`).
    if let Some(next) = zone.music_next.take() {
        zone.music_ending.push(next);
    }
    if let Some(slots) = slots {
        slots.music_playing = None;
        slots.music_current_kind = 13;
    }
}

/// `StopMusic` (`0x985a10` -> `0x4c8680`): a 0.5 s fade (`0x4c8693`); the music delay is untouched.
fn stop_lua_music(zone: &mut ZoneAudio) {
    if let Some(mut h) = zone.lua_music.take() {
        h.stop(mixer::fade(LUA_MUSIC_STOP_FADE_MS));
        zone.lua_music_ending.push(h);
        info!("Lua music: stopped");
    }
    zone.lua_music_path = None;
    zone.lua_music_watch.reset();
}

/// Open a Lua music stream on the override slot, by path and looping; [`lua_music`] reopens here at
/// the natural end. A cinematic does not hold it: the play refuses only on all sound off, a movie
/// (`0x4c9151`) or music off (`0x4c9192`), so a track started mid-cinematic plays until the next
/// shot's stop-all-music.
fn open_lua_music(
    zone: &mut ZoneAudio,
    out: &mut SoundOutput,
    assets: &WorldAssets,
    config: &SoundConfig,
    path: &str,
) -> bool {
    let Some(mixer_ref) = out.mixer.as_mut() else {
        return false;
    };
    // The chain, then the addon folder: an addon's own track has an `Interface\AddOns\…` path.
    let Some(bytes) = assets.read_file_or_loose(path) else {
        // Silent, as in the reference; the name is used verbatim.
        debug!("Lua music: {path} — not in the patch chain or the AddOns folder");
        return false;
    };
    let data = match mixer::stream_from_bytes(bytes) {
        Ok(d) => d,
        Err(e) => {
            debug!("Lua music: {path} — {e:#}");
            return false;
        }
    };
    let duck = out.advanced.duck(SoundCategory::Sfx, None);
    let start_amp = config.category_amp(SoundCategory::Music) * duck * LUA_MUSIC_VOLUME;
    match mixer_ref.play_stream(data.volume(mixer::amp_to_db(start_amp))) {
        Ok(h) => {
            info!("Lua music: {path}");
            // Only the loop's reopen finds a stream here; the play already cut the old one.
            if let Some(mut outgoing) = zone.lua_music.replace(h) {
                outgoing.stop(mixer::declick());
            }
            zone.lua_music_path = Some(path.to_owned());
            zone.lua_music_watch.reset();
            true
        }
        Err(e) => {
            warn!("Lua music: {path} — {e:#}");
            false
        }
    }
}

/// Drop the Lua streams on leaving the world: `0x87ded0` stops every sound but voice chat (type 3).
fn drop_lua_music(zone: &mut ZoneAudio) {
    for mut h in zone
        .lua_music
        .take()
        .into_iter()
        .chain(zone.lua_music_ending.drain(..))
    {
        h.stop(mixer::fade(250));
    }
    zone.lua_music_path = None;
    zone.lua_music_watch.reset();
}

/// Stop-all-music (`0x4c93b0`): the music enable's, a cinematic shot's and the screen drop's.
fn stop_all_music(zone: &mut ZoneAudio, slots: &mut ZoneSoundSlots, cx: zone_slots::MusicContext) {
    let mut ended = Vec::new();
    // The pair's two slots are cut (`0x4c6450`); a stream detached earlier keeps its own fade.
    if let Some(mut h) = zone.music.take() {
        h.stop(mixer::declick());
        info!("zone music: stopped");
        ended.extend(zone.music_finished.take());
    }
    zone.music_finished = None;
    if let Some(mut next) = zone.music_next.take() {
        next.handle.stop(mixer::declick());
        ended.push(next.finished);
    }
    zone.music_watch.reset();
    zone.music_kit = 0;
    zone.music_kit_vol = 1.0;
    slots.music_playing = None;
    slots.music_current_kind = 13;
    // Their callbacks run inside the call (`0x87b390`), before the delay zeroes (`0x4c93fa`).
    for f in ended {
        slots.music_finished(
            f.kind,
            f.kit,
            f.silence_min,
            f.silence_max,
            cx.music_on,
            cx.now,
            cx.no_delay,
            || zone.rand(),
        );
    }
    slots.next_music_time = 0.0;
    // Slot 3 clears (`0xb4ab1c`) and the Lua track fades with its flag cleared (`0x4c93dc`).
    slots.drop_server_music();
    stop_lua_music(zone);
}

/// A loading screen's end (`0x409550`) stops all music (`0x409605`) and the ambience (`0x40960a`).
pub(super) fn on_screen_drop(
    zone: &mut ZoneAudio,
    slots: &mut ZoneSoundSlots,
    cx: zone_slots::MusicContext,
) {
    stop_all_music(zone, slots, cx);
    stop_zone_ambience(zone);
    // The next zone update selects for the destination.
    zone.zone_music = 0;
    zone.zone_ambience = 0;
    zone.area = None;
    info!("sound: world soundscape stopped (loading screen down)");
}

/// Every world entry sizes the intro cooldowns and zeroes them (`0x4c9330`, called at `0x4055ec`).
fn reset_intro_cooldowns(mut slots: ResMut<ZoneSoundSlots>, kits: Option<Res<SoundKits>>) {
    let len = kits.map_or(slots.intro_table_len, |k| {
        k.catalog().max_id().saturating_add(1)
    });
    slots.reset_intro_cooldowns(len);
}

/// The ambience stop (`0x4c85f0`), reached from the ambience enable (`0x4d1584`) and the loading
/// screen's drop (`0x40960a`): the bed goes at once and its kit is forgotten, so the selector opens
/// it afresh.
fn stop_zone_ambience(zone: &mut ZoneAudio) {
    if let Some(mut h) = zone.ambience.take() {
        h.stop(mixer::declick());
        info!("ambience: stopped");
    }
    // `0x4c85f0` -> `0x4c6450` stops both pair slots (`0x4c6450` -> `0x4c64ad` next slot too).
    if let Some(mut next) = zone.ambience_next.take() {
        next.handle.stop(mixer::declick());
    }
    zone.ambience_opening = None;
    zone.ambience_watch.reset();
    zone.ambience_kit = 0;
    zone.ambience_playing_kit = 0;
    zone.ambience_kit_vol = 1.0;
    zone.ambience_fade_out_ms = 0;
}

/// The music and ambience enables' callbacks, inside the set (`0x7668ec`): a write that leaves the
/// group muted (all sound off, the group off or a movie playing) stops its streams before the set
/// returns (`0x4d15e2`, `0x4d1582`).
pub(super) fn on_enable_cvar(
    ev: On<crate::cvars::CvarChanged>,
    zone: Option<NonSendMut<ZoneAudio>>,
    mut slots: Option<ResMut<ZoneSoundSlots>>,
    config: Res<SoundConfig>,
    movie: Option<Res<crate::ui_movie::MoviePlaying>>,
    time: Res<Time>,
) {
    let music = ev.is("Sound_EnableMusic");
    if !music && !ev.is("Sound_EnableAmbience") {
        return;
    }
    let Some(mut zone) = zone else {
        return;
    };
    let in_movie = movie.as_deref().is_some_and(|m| m.is_playing());
    let mute = !ev.flag() || !config.enabled || in_movie;
    if !mute {
        return;
    }
    if music {
        let Some(slots) = slots.as_deref_mut() else {
            return;
        };
        let cx = zone_slots::MusicContext {
            now: time.elapsed_secs_f64(),
            // The handler runs before the CVar's write (`0x7668ec`): callbacks read the old value.
            music_on: config.enabled
                && ev.old.trim().parse::<f32>().is_ok_and(|v| v != 0.0)
                && !in_movie,
            no_delay: config.zone_music_no_delay,
        };
        stop_all_music(&mut zone, slots, cx);
        // `0x4d15e9` follows stop-all-music with the slot-3 clear (`0x4c92f0`).
        slots.drop_server_music();
    } else {
        stop_zone_ambience(&mut zone);
    }
}

/// Crossfade the looping ambience bed to a new kit (0 = stop) over `fade_ms`. The new bed opens on
/// the IO pool ([`open_bed`]) and both legs start the frame it lands ([`land_ambience`]), a frame
/// or more after the swap, where the reference fades out and opens in the one call: a cold open can
/// take far longer than a frame. A newer swap drops an open still in flight, so the latest kit
/// wins.
fn swap_ambience(
    zone: &mut ZoneAudio,
    out: &SoundOutput,
    kits: &mut SoundKits,
    assets: &WorldAssets,
    kit_id: u32,
    kind: usize,
    fade_ms: u64,
) {
    let Some((path, kit_vol)) = plan_ambience_swap(zone, kit_id, kind, fade_ms, || {
        if kit_id != 0 && out.mixer.is_some() {
            kits.pick_stream(kit_id)
        } else {
            None
        }
    }) else {
        return;
    };
    let chain = assets.chain.clone();
    let open_path = path.clone();
    begin_bed_open(zone, path, kit_vol, fade_ms, move || {
        open_bed(&chain, &open_path)
    });
}

/// The file a swap opens, if any: the pair arms of `0x4c7140` that need no stream run first.
fn plan_ambience_swap(
    zone: &mut ZoneAudio,
    kit_id: u32,
    kind: usize,
    fade_ms: u64,
    pick: impl FnOnce() -> Option<(String, f32)>,
) -> Option<(String, f32)> {
    if kit_id == zone.ambience_kit {
        return None;
    }
    if ambience_pick_without_open(zone, kit_id, kind, fade_ms) {
        return None;
    }
    zone.ambience_kit = kit_id;
    zone.ambience_opening = None;
    let picked = pick();
    // A pick of nothing runs the start's error arm (`0x4c7402`).
    if picked.is_none() {
        ambience_start_failed(zone, fade_ms);
    }
    picked
}

/// The pair arms of `0x4c7140` that open no ambience stream; whether one took the pick.
fn ambience_pick_without_open(
    zone: &mut ZoneAudio,
    kit_id: u32,
    kind: usize,
    fade_ms: u64,
) -> bool {
    // A bed already playing the kit stays, whatever the underwater flag says (`0x4c995c`).
    if zone.ambience_playing_kit == kit_id
        && zone
            .ambience
            .as_ref()
            .is_some_and(|h| h.state().is_advancing())
    {
        zone.ambience_kit = kit_id;
        zone.ambience_opening = None;
        return true;
    }
    // Kind >= 11 stops only the current slot, ahead of the immediate arm (`0x4c7150`).
    if kind >= 11 {
        stop_bed_over_stored_fade(zone);
        return true;
    }
    // The immediate arm, the underwater flag changed, never swaps back (`0x4c71a4`).
    if fade_ms == 0 {
        return false;
    }
    // The pair's other bed still plays the kit: it fades back in, swapped (`0x4c727e`).
    swap_back_ambience(zone, kit_id, fade_ms)
}

/// Stop the current bed alone, over its stored fade-out (`0x4c7152`, `0x87985b`).
fn stop_bed_over_stored_fade(zone: &mut ZoneAudio) {
    let stored_ms = zone.ambience_fade_out_ms;
    if let Some(mut h) = zone.ambience.take() {
        if stored_ms == 0 {
            // A stored 0 cuts the channel at once (`0x879869`).
            h.stop(mixer::declick());
        } else {
            // A bed already fading keeps its fade: `0x879879` only sets the flags.
            h.pause(mixer::fade(stored_ms));
            zone.ambience_ending.push(EndingBed {
                handle: h,
                kit: zone.ambience_playing_kit,
                kit_vol: zone.ambience_kit_vol,
                fade_out_ms: stored_ms,
            });
        }
    }
    zone.ambience_opening = None;
    zone.ambience_watch.reset();
    // The current slot's kit clears (`0x4c7192`); the next slot stays a swap-back target.
    zone.ambience_kit = 0;
    zone.ambience_playing_kit = 0;
    zone.ambience_kit_vol = 1.0;
    zone.ambience_fade_out_ms = 0;
}

/// Swap back to the pair's next bed when it still plays the desired kit (`0x4c728a`).
fn swap_back_ambience(zone: &mut ZoneAudio, kit_id: u32, fade_ms: u64) -> bool {
    let Some(next) = zone.ambience_next.as_ref() else {
        return false;
    };
    if next.kit != kit_id || !next.handle.state().is_advancing() {
        return false;
    }
    let mut returning = zone
        .ambience_next
        .take()
        .expect("checked the pair's other bed");
    // The current bed fades out (`0x4c72e3`) and the old one back in (`0x4c731b`).
    fade_out_ambience(zone, fade_ms);
    returning.handle.resume(mixer::fade(fade_ms));
    zone.ambience = Some(returning.handle);
    zone.ambience_kit = kit_id;
    zone.ambience_opening = None;
    zone.ambience_playing_kit = kit_id;
    zone.ambience_kit_vol = returning.kit_vol;
    // The stored fade-out time survives the swap back: `0x879400` sets only the fade flags.
    zone.ambience_fade_out_ms = returning.fade_out_ms;
    zone.ambience_watch.reset();
    true
}

/// An ambience bed opening off the main thread, and how it goes in once open.
struct OpeningBed {
    path: String,
    kit_vol: f32,
    fade_ms: u64,
    task: Task<anyhow::Result<StreamingSoundData<FromFileError>>>,
}

/// A bed whose open finished, ready to land.
struct OpenedBed {
    path: String,
    kit_vol: f32,
    fade_ms: u64,
    stream: anyhow::Result<StreamingSoundData<FromFileError>>,
}

/// Run `open` on the IO pool as the next bed, replacing any open in flight.
fn begin_bed_open(
    zone: &mut ZoneAudio,
    path: String,
    kit_vol: f32,
    fade_ms: u64,
    open: impl FnOnce() -> anyhow::Result<StreamingSoundData<FromFileError>> + Send + 'static,
) {
    let task = IoTaskPool::get().spawn(async move { open() });
    zone.ambience_opening = Some(OpeningBed {
        path,
        kit_vol,
        fade_ms,
        task,
    });
}

/// The open in flight, once it has finished.
fn poll_bed_open(zone: &mut ZoneAudio) -> Option<OpenedBed> {
    let stream = block_on(future::poll_once(&mut zone.ambience_opening.as_mut()?.task))?;
    let OpeningBed {
        path,
        kit_vol,
        fade_ms,
        ..
    } = zone.ambience_opening.take()?;
    Some(OpenedBed {
        path,
        kit_vol,
        fade_ms,
        stream,
    })
}

/// Open `path` as a looping ambience stream, read from its archive a sector at a time as it plays:
/// the reference opens a bed with `FSOUND_Stream_Open` in mode `0x82002`, its `0x2` the loop bit,
/// and loop count −1, reading through its MPQ file callbacks. The chain's lock covers the archive
/// lookup alone.
fn open_bed(chain: &Mutex<Chain>, path: &str) -> anyhow::Result<StreamingSoundData<FromFileError>> {
    let archive = chain.lock_recover().archive_for(path)?;
    let file = archive
        .open_file(path)
        .with_context(|| format!("opening {path} in {}", archive.path().display()))?;
    let len = file.size();
    Ok(mixer::stream_from_source(file, len)?.loop_region(..))
}

/// Land the next bed once its open finishes: both legs over `fade_ms`, or a cut when it is 0.
fn land_ambience(zone: &mut ZoneAudio, out: &mut SoundOutput, config: &SoundConfig) {
    let Some(opened) = poll_bed_open(zone) else {
        return;
    };
    let kit = zone.ambience_kit;
    let ambience_amp = config.category_amp(SoundCategory::Ambience)
        * out.advanced.duck(SoundCategory::Ambience, None);
    start_bed(zone, opened, kit, ambience_amp, |data| {
        out.mixer
            .as_mut()
            .context("the audio device closed")?
            .play_stream(data)
    });
}

/// The outgoing leg of a bed start: a fade over `fade_ms`, or the immediate arm's cut at 0.
fn begin_bed_fade(zone: &mut ZoneAudio, fade_ms: u64) {
    if fade_ms == 0 {
        // `0x4c71a4`: both pair slots stop at once (`0x4c71cb`, `0x4c71f2`).
        if let Some(mut h) = zone.ambience.take() {
            h.stop(mixer::declick());
        }
        if let Some(mut next) = zone.ambience_next.take() {
            next.handle.stop(mixer::declick());
        }
        zone.ambience_playing_kit = 0;
        zone.ambience_kit_vol = 1.0;
        zone.ambience_fade_out_ms = 0;
    } else {
        // The next bed is detached, its own fade kept (`0x4c733f`, `0x87985b`).
        if let Some(next) = zone.ambience_next.take() {
            zone.ambience_ending.push(next);
        }
        if let Some(h) = zone.ambience.as_mut() {
            // It fades out in place (`0x4c73a0`); a fade already under way is kept (`0x879879`).
            h.pause(mixer::fade(fade_ms));
            // `0x4c7387` stores the time on the bed.
            zone.ambience_fade_out_ms = fade_ms;
        }
    }
    zone.ambience_watch.reset();
}

/// A failed bed start (`0x4c7402`) swaps nothing: the current bed keeps its kit, the pick retries.
fn ambience_start_failed(zone: &mut ZoneAudio, fade_ms: u64) {
    begin_bed_fade(zone, fade_ms);
    zone.ambience_opening = None;
    zone.ambience_kit = zone.ambience_playing_kit;
}

/// [`land_ambience`] once the bed is open: `play` starts it on the device.
fn start_bed(
    zone: &mut ZoneAudio,
    opened: OpenedBed,
    kit: u32,
    ambience_amp: f32,
    play: impl FnOnce(
        StreamingSoundData<FromFileError>,
    ) -> anyhow::Result<StreamingSoundHandle<FromFileError>>,
) {
    let OpenedBed {
        path,
        kit_vol,
        fade_ms,
        stream,
    } = opened;
    let old_playing_kit = zone.ambience_playing_kit;
    let old_kit_vol = zone.ambience_kit_vol;
    begin_bed_fade(zone, fade_ms);
    // The new bed fades in from silence (`0x8797cc`); the immediate arm plays it at full.
    let fade_in = (fade_ms > 0).then(|| mixer::fade(fade_ms));
    let start = mixer::amp_to_db(ambience_amp * kit_vol);
    match stream.and_then(|data| play(data.volume(start).fade_in_tween(fade_in))) {
        Ok(h) => {
            info!("ambience: {path}");
            // The slots swap (`0x4c73fa`): the outgoing bed becomes the pair's next.
            if let Some(outgoing) = zone.ambience.take() {
                zone.ambience_next = Some(EndingBed {
                    handle: outgoing,
                    kit: old_playing_kit,
                    kit_vol: old_kit_vol,
                    fade_out_ms: zone.ambience_fade_out_ms,
                });
            }
            zone.ambience = Some(h);
            zone.ambience_playing_kit = kit;
            zone.ambience_kit_vol = kit_vol;
            zone.ambience_kit = kit;
            zone.ambience_fade_out_ms = 0;
        }
        Err(e) => {
            if first_unplayable(zone, &path) {
                warn!("ambience: {path} — {e:#}");
            }
            // A failed start swaps nothing (`0x4c7402`): the current bed stays, the kit retries.
            zone.ambience_opening = None;
            zone.ambience_kit = zone.ambience_playing_kit;
        }
    }
}

/// Drop a bed that stopped on an error or whose failed-start fade ended; whether one was.
fn reap_stopped_bed(zone: &mut ZoneAudio) -> bool {
    let state = zone.ambience.as_ref().map(|h| h.state());
    match state {
        Some(kira::sound::PlaybackState::Stopped) => {
            let error = zone
                .ambience
                .as_mut()
                .and_then(|h| h.pop_error())
                .map_or_else(|| "no error reported".to_owned(), |e| e.to_string());
            warn!(
                "ambience: kit {} stopped mid-play — {error}",
                zone.ambience_playing_kit
            );
        }
        Some(kira::sound::PlaybackState::Paused) => {}
        _ => return false,
    }
    if let Some(mut h) = zone.ambience.take() {
        if h.state() == kira::sound::PlaybackState::Paused {
            h.stop(mixer::snap());
        }
    }
    zone.ambience_playing_kit = 0;
    zone.ambience_fade_out_ms = 0;
    zone.ambience_watch.reset();
    // The selection reopens the kit next; an open in flight replaces it anyway and keeps its own.
    if zone.ambience_opening.is_none() {
        zone.ambience_kit = 0;
    }
    true
}

/// Drop the pair's next bed and the detached beds whose fade or channel ended (`0x87b390`).
fn reap_ended_beds(zone: &mut ZoneAudio) {
    let done = |b: &EndingBed| {
        matches!(
            b.handle.state(),
            kira::sound::PlaybackState::Paused | kira::sound::PlaybackState::Stopped
        )
    };
    if zone.ambience_next.as_ref().is_some_and(done) {
        let mut next = zone.ambience_next.take().expect("checked next bed");
        if next.handle.state() == kira::sound::PlaybackState::Paused {
            next.handle.stop(mixer::snap());
        }
    }
    zone.ambience_ending
        .retain_mut(|bed| match bed.handle.state() {
            kira::sound::PlaybackState::Stopped => false,
            kira::sound::PlaybackState::Paused => {
                bed.handle.stop(mixer::snap());
                false
            }
            _ => true,
        });
}

/// The swap back's outgoing leg: fade the current bed out (`0x4c72e3`) into the pair's next slot.
fn fade_out_ambience(zone: &mut ZoneAudio, fade_ms: u64) {
    if let Some(mut h) = zone.ambience.take() {
        h.pause(mixer::fade(fade_ms));
        zone.ambience_next = Some(EndingBed {
            handle: h,
            kit: zone.ambience_playing_kit,
            kit_vol: zone.ambience_kit_vol,
            // Stored on the bed (`0x4c72ca`).
            fade_out_ms: fade_ms,
        });
    }
}

/// `PlayMusic` and `StopMusic` inside the call that made them (`0x98598f`, `0x985a10`): the
/// caller's stream starts or stops at once.
pub(crate) fn run_music(world: &mut World, req: benilla_ui::script::MusicRequest) {
    #[cfg(test)]
    super::ui::played::note(format!("Music({req:?})"));
    let _ = world.run_system_once_with(play_music, req);
}

/// [`run_music`]'s body over the Lua music slot.
fn play_music(
    In(req): In<benilla_ui::script::MusicRequest>,
    zone: Option<NonSendMut<ZoneAudio>>,
    out: Option<NonSendMut<SoundOutput>>,
    assets: Option<Res<WorldAssets>>,
    config: Option<Res<SoundConfig>>,
    movie: Option<Res<crate::ui_movie::MoviePlaying>>,
    mut slots: Option<ResMut<ZoneSoundSlots>>,
) {
    let (Some(mut zone), Some(mut out), Some(config)) = (zone, out, config) else {
        return;
    };
    match req {
        benilla_ui::script::MusicRequest::Stop => stop_lua_music(&mut zone),
        benilla_ui::script::MusicRequest::Play(path) => {
            // All sound off or a movie playing (`0x4c9142`-`0x4c9157`), or music off
            // (`0x4c9192`-`0x4c919c`): the play returns before it touches either slot.
            if !config.music_on(movie.as_deref().is_some_and(|m| m.is_playing())) {
                debug!("Lua music: {path} refused — music is off");
                return;
            }
            // Under the loading cover a start is dropped, not deferred: the reference's blocking
            // load plays nothing.
            let Some(assets) = assets.as_deref().filter(|_| !config.world_hold) else {
                debug!("Lua music: {path} dropped — no assets, or the loading cover is up");
                return;
            };
            play_lua_music(&mut zone, slots.as_deref_mut(), |zone| {
                open_lua_music(zone, &mut out, assets, &config, &path)
            });
        }
    }
}

/// The Lua music slot's frame: the loop, the slider and the watch.
/// Unconditional: the stream is the caller's, not the world soundscape's.
fn lua_music(
    mut zone: NonSendMut<ZoneAudio>,
    mut out: NonSendMut<SoundOutput>,
    assets: Option<Res<WorldAssets>>,
    config: Res<SoundConfig>,
    // Wall time for the stream watch.
    real: Res<Time<bevy::time::Real>>,
) {
    let zone = &mut *zone;
    // The loop: `SetLoopCount(-1)` in the reference, an explicit restart here.
    if zone
        .lua_music
        .as_ref()
        .is_some_and(|h| h.state() == kira::sound::PlaybackState::Stopped)
    {
        zone.lua_music = None;
        if let (Some(path), Some(assets)) = (zone.lua_music_path.clone(), assets.as_deref()) {
            open_lua_music(zone, &mut out, assets, &config, &path);
        }
    }

    feed_lua_streams(zone, &config, &out.advanced);
    if let Some(h) = zone.lua_music.as_ref() {
        zone.lua_music_watch.feed(h, f64::from(real.delta_secs()));
    }
}

/// The music slider on the Lua streams, the fading ones too (`0x87a402`); naming no group, they duck with the effects (`0x4cb282`).
fn feed_lua_streams(zone: &mut ZoneAudio, config: &SoundConfig, advanced: &AdvancedSounds) {
    zone.lua_music_ending.retain(|h| !ended(h.state()));
    let duck = advanced.duck(SoundCategory::Sfx, None);
    let amp = config.category_amp(SoundCategory::Music) * duck * LUA_MUSIC_VOLUME;
    let amp = mixer::amp_to_db(amp);
    for h in zone.lua_music.iter_mut().chain(&mut zone.lua_music_ending) {
        h.set_volume(amp, mixer::glide());
    }
}

/// Server-pushed sounds: kits go through the kit player, music writes slot 3 (`0x4c92b0`).
fn server_sounds(
    mut msgs: MessageReader<ServerSoundMessage>,
    mut out: NonSendMut<SoundOutput>,
    mut slots: ResMut<ZoneSoundSlots>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
    transforms: Query<&Transform, Without<Camera3d>>,
    movers: Query<(), With<crate::net::ActiveMover>>,
    net_objects: Query<&crate::net::NetEntity>,
) {
    if msgs.is_empty() {
        return;
    }
    // Under the cover a push is dropped, not deferred; recurring pushes re-arrive after it.
    if config.world_hold {
        msgs.clear();
        return;
    }
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for m in msgs.read() {
        match m.kind {
            ServerSoundKind::Music => {
                // The server re-pushes to loop a track: the pick keeps a playing kit (`0x4c9a3e`).
                slots.push_server_music(m.sound_id as i32);
            }
            ServerSoundKind::Sound2d | ServerSoundKind::ObjectSound { .. } => {
                // At the source entity when it is streamed to us; otherwise flat.
                let pos = m
                    .source
                    .and_then(|e| transforms.get(e).ok())
                    .map(|t| t.translation);
                let mover = m.source.is_some_and(|e| movers.contains(e));
                let unit = m
                    .source
                    .and_then(|e| net_objects.get(e).ok())
                    .is_some_and(|n| matches!(n.kind, EntityKind::Player | EntityKind::Unit));
                // A unit's object sound first stops its bark (`[unit+0x908]`, `0x7469d8`).
                if let (ServerSoundKind::ObjectSound { .. }, Some(unit)) = (m.kind, m.source) {
                    super::kit::stop_voice(&mut out, unit);
                }
                if let Err(e) = play_kit_ext(
                    &mut kits,
                    &assets,
                    &mut out,
                    &config,
                    listener,
                    KitRef::Id(m.sound_id),
                    pos,
                    SoundCategory::Sfx,
                    server_sound_extras(m, mover, unit, config.listener_at_character),
                ) {
                    warn!("server sound {}: {e:#}", m.sound_id);
                }
            }
        }
    }
}

/// How a pushed sound plays, from whether its source is the active mover and a unit. An object sound
/// of the active mover is our own (`0x746a0e`-`0x746a6d`). A unit's pushed one follows it
/// (`0x746ab3`); another object's stays where it starts (`0x5268d3`). Our own takes its priority
/// only with the listener at the character (`0x746a2c`, `0x746a63`).
fn server_sound_extras(
    m: &ServerSoundMessage,
    mover: bool,
    unit: bool,
    at_character: bool,
) -> PlayExtras {
    let object = matches!(m.kind, ServerSoundKind::ObjectSound { .. });
    // An object sound registers on its unit (the reference's `AISOUNDDESC` pool), so the vocal
    // gates keep the creature's grunts off a scripted voice line.
    let source = m.source.filter(|_| object);
    let follow = match (m.kind, source) {
        (ServerSoundKind::ObjectSound { pushed: true }, Some(e)) if unit => Follow::Object(e),
        (ServerSoundKind::ObjectSound { pushed: true }, _) => Follow::Stay,
        _ => Follow::default(),
    };
    PlayExtras {
        source,
        latch: if source.is_some() {
            Latch::ObjectSound
        } else {
            Latch::None
        },
        own: object && mover,
        priority: Priority::of_own(object && mover && at_character),
        follow,
        ..default()
    }
}

/// The music selection's inputs at this step.
fn music_context_of(world: &World) -> zone_slots::MusicContext {
    zone_slots::music_context(
        world
            .get_resource::<Time>()
            .map_or(0.0, |t| t.elapsed_secs_f64()),
        world.get_resource::<SoundConfig>(),
        world.get_resource::<crate::ui_movie::MoviePlaying>(),
    )
}

/// The game's destroy clears the screen effect (`0x406616`), and its sounds with it.
pub(crate) fn clear_screen_effect(world: &mut World) {
    let cx = music_context_of(world);
    if let Some(mut slots) = world.get_resource_mut::<ZoneSoundSlots>() {
        slots.set_screen_effect_sounds(None, 0, 0, cx);
    }
}

/// The zone sounds' shutdown (`0x4c9bf0`): the world soundscape stops on a 250 ms declick, not the
/// musical fades.
pub(crate) fn leave_world(world: &mut World) {
    let cx = music_context_of(world);
    if !world.contains_resource::<ZoneSoundSlots>() {
        return;
    }
    world.resource_scope(|world, mut slots: Mut<ZoneSoundSlots>| {
        if let Some(mut zone) = world.get_non_send_resource_mut::<ZoneAudio>() {
            stop_world_soundscape(&mut zone, &mut slots, "left world", cx);
            // The Lua slot only here: a loading cover stops it at its end (`0x409605` -> `0x4c93b0`).
            drop_lua_music(&mut zone);
        }
        // 12340 clears the kit at the next game's init (`0x40557d`), with no zone update between.
        slots.set_weather_kit(-1);
    });
}

/// A new world's load clears the screen effect (`0x403bb7`) and weather kit (`0x403be9`) sounds.
pub(crate) fn clear_for_new_world(world: &mut World) {
    if let Some(mut out) = world.get_non_send_resource_mut::<SoundOutput>() {
        super::kit::clear_advanced(&mut out);
    }
    if let Some(mut zone) = world.get_non_send_resource_mut::<ZoneAudio>() {
        // The next update writes the destination's own.
        zone.screen_effect = None;
    }
    if let Some(mut slots) = world.get_resource_mut::<ZoneSoundSlots>() {
        slots.set_screen_effect_sounds(None, 0, 0, zone_slots::music_context(0.0, None, None));
        slots.set_weather_kit(-1);
    }
}

/// Stop the music and the beds and reset the scheduler, on leaving the world (`0x4c9bf0`).
fn stop_world_soundscape(
    zone: &mut ZoneAudio,
    slots: &mut ZoneSoundSlots,
    reason: &str,
    cx: zone_slots::MusicContext,
) {
    // Fast enough to read as a cut, long enough not to pop.
    const WORLD_TEARDOWN_FADE_MS: u64 = 250;
    let had = zone.music.is_some() || zone.ambience.is_some();
    let mut ended = Vec::new();
    if let Some(mut h) = zone.music.take() {
        h.stop(mixer::fade(WORLD_TEARDOWN_FADE_MS));
        ended.extend(zone.music_finished.take());
    }
    zone.music_finished = None;
    if let Some(mut next) = zone.music_next.take() {
        next.handle.stop(mixer::fade(WORLD_TEARDOWN_FADE_MS));
        ended.push(next.finished);
    }
    for mut e in std::mem::take(&mut zone.music_ending) {
        e.handle.stop(mixer::fade(WORLD_TEARDOWN_FADE_MS));
        ended.push(e.finished);
    }
    // The next track starts at position 0, behind this one's baseline.
    zone.music_watch.reset();
    if let Some(mut h) = zone.ambience.take() {
        h.stop(mixer::fade(WORLD_TEARDOWN_FADE_MS));
    }
    if let Some(mut next) = zone.ambience_next.take() {
        next.handle.stop(mixer::fade(WORLD_TEARDOWN_FADE_MS));
    }
    for mut e in std::mem::take(&mut zone.ambience_ending) {
        e.handle.stop(mixer::fade(WORLD_TEARDOWN_FADE_MS));
    }
    // An open still in flight lands nowhere.
    zone.ambience_opening = None;
    zone.ambience_watch.reset();
    zone.zone_music = 0;
    zone.zone_ambience = 0;
    zone.screen_effect = None;
    zone.music_kit = 0;
    zone.music_kit_vol = 1.0;
    zone.ambience_kit = 0;
    zone.ambience_playing_kit = 0;
    zone.ambience_kit_vol = 1.0;
    zone.ambience_fade_out_ms = 0;
    zone.area = None;
    slots.music_playing = None;
    slots.music_current_kind = 13;
    // The pair's callbacks run inside the call (`0x87b390`), before the delay zeroes (`0x4c93fa`).
    for f in ended {
        slots.music_finished(
            f.kind,
            f.kit,
            f.silence_min,
            f.silence_max,
            cx.music_on,
            cx.now,
            cx.no_delay,
            || zone.rand(),
        );
    }
    slots.next_music_time = 0.0;
    if had {
        info!("sound: world soundscape stopped ({reason})");
    }
}

/// A sound restart (`0x87ded0`) stops the zone channels; slot 3 and the Lua flag stay.
pub(super) fn stop_for_restart(world: &mut World) {
    let Some(mut zone) = world.remove_non_send_resource::<ZoneAudio>() else {
        return;
    };
    let now = world
        .get_resource::<Time>()
        .map_or(0.0, |t| t.elapsed_secs_f64());
    let cx = {
        let config = world.get_resource::<SoundConfig>();
        let movie = world.get_resource::<crate::ui_movie::MoviePlaying>();
        zone_slots::music_context(now, config, movie)
    };
    if let Some(mut slots) = world.get_resource_mut::<ZoneSoundSlots>() {
        restart_stop_channels(&mut zone, &mut slots, cx);
    }
    stop_lua_stream_keep_flag(&mut zone);
    world.insert_non_send_resource(zone);
}

/// Stop every zone channel and run its callback (`0x87b390`); the delay the callbacks set is kept.
fn restart_stop_channels(
    zone: &mut ZoneAudio,
    slots: &mut ZoneSoundSlots,
    cx: zone_slots::MusicContext,
) {
    let mut ended = Vec::new();
    if let Some(mut h) = zone.music.take() {
        h.stop(mixer::declick());
        ended.extend(zone.music_finished.take());
    }
    zone.music_finished = None;
    if let Some(mut next) = zone.music_next.take() {
        next.handle.stop(mixer::declick());
        ended.push(next.finished);
    }
    for mut e in std::mem::take(&mut zone.music_ending) {
        e.handle.stop(mixer::declick());
        ended.push(e.finished);
    }
    zone.music_watch.reset();
    zone.music_kit = 0;
    zone.music_kit_vol = 1.0;
    slots.music_playing = None;
    for f in ended {
        slots.music_finished(
            f.kind,
            f.kit,
            f.silence_min,
            f.silence_max,
            cx.music_on,
            cx.now,
            cx.no_delay,
            || zone.rand(),
        );
    }
    if let Some(mut h) = zone.ambience.take() {
        h.stop(mixer::declick());
    }
    if let Some(mut next) = zone.ambience_next.take() {
        next.handle.stop(mixer::declick());
    }
    for mut e in std::mem::take(&mut zone.ambience_ending) {
        e.handle.stop(mixer::declick());
    }
    zone.ambience_opening = None;
    zone.ambience_watch.reset();
    zone.ambience_kit = 0;
    zone.ambience_playing_kit = 0;
    zone.ambience_kit_vol = 1.0;
    zone.ambience_fade_out_ms = 0;
}

/// Stop the Lua stream and keep its path, the flag `0xb4aaa4`: the restart writes the flag nowhere
/// (only `0x4c9278` sets it, `0x4c869b` and `0x4c93dc` clear it), and with no handle the loop does
/// not reopen the stream.
fn stop_lua_stream_keep_flag(zone: &mut ZoneAudio) {
    if let Some(mut h) = zone.lua_music.take() {
        h.stop(mixer::declick());
        info!("Lua music: stopped by a sound restart, the zone music stays off");
    }
    for mut h in zone.lua_music_ending.drain(..) {
        h.stop(mixer::declick());
    }
    zone.lua_music_watch.reset();
}

/// The stream voices this module mixes: the current ones and every held one still fading.
fn live_streams(zone: &ZoneAudio) -> usize {
    let current = [&zone.music, &zone.lua_music, &zone.ambience]
        .into_iter()
        .flatten()
        .filter(|h| h.state() != kira::sound::PlaybackState::Stopped);
    let music = zone.music_next.iter().chain(&zone.music_ending);
    let beds = zone.ambience_next.iter().chain(&zone.ambience_ending);
    let fading = music
        .map(|e| &e.handle)
        .chain(beds.map(|e| &e.handle))
        .chain(&zone.lua_music_ending)
        .filter(|h| h.state().is_advancing());
    current.count() + fading.count()
}

/// Report [`live_streams`] into the global voice budget every frame.
pub(super) fn report_stream_voices(
    zone: NonSend<ZoneAudio>,
    mut out: NonSendMut<super::SoundOutput>,
) {
    out.zone_streams = live_streams(&zone);
}

pub(super) fn plugin(app: &mut App) {
    app.insert_non_send_resource(ZoneAudio::default())
        .add_systems(Startup, load_area_sounds.after(AssetSet::Open))
        .add_observer(on_enable_cvar)
        // The zone sounds' idle (`0x4c9910`, registered at `0x4c9bd7` before the water sounds' at
        // `0x4d2747`, which therefore runs first): the Lua music's loop ahead of it, so a
        // `PlayMusic` stream already holds the slot, then the server's plays and the scheduler.
        .add_systems(
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::ZoneSounds),
            (
                lua_music,
                (server_sounds, zone_audio)
                    .chain()
                    .run_if(super::world_audio_live),
            )
                .chain(),
        )
        // Unconditional, so the count falls to zero when the soundscape stops.
        .add_systems(
            Update,
            // The voice budget's count, on the sound engine's heartbeat (`0x87c9be` -> `0x87c4b0`).
            report_stream_voices
                .after(super::glue::report_stream_voices)
                .in_set(crate::game_loop::NetStep::Startup),
        )
        .add_systems(
            OnEnter(crate::char_select::ClientState::InWorld),
            reset_intro_cooldowns,
        );
}

/// The area the zone audio scheduler last keyed on, for the zone-update tests.
#[cfg(test)]
pub(crate) fn zone_sound_area(world: &World) -> Option<Option<u32>> {
    world
        .get_non_send_resource::<ZoneAudio>()
        .map(|zone| zone.area)
}

/// The selectors' last picks, for the zone-update tests: a failed start keeps the pair's own kits.
#[cfg(test)]
pub(crate) fn zone_sound_mix(world: &World) -> Option<(u32, u32)> {
    world
        .get_non_send_resource::<ZoneAudio>()
        .map(|zone| (zone.zone_music, zone.zone_ambience))
}

#[cfg(test)]
#[derive(Debug, PartialEq)]
pub(crate) struct TestSlots {
    pub(crate) music: Option<kira::sound::PlaybackState>,
    pub(crate) ambience: Option<kira::sound::PlaybackState>,
    pub(crate) lua_music: Option<kira::sound::PlaybackState>,
    pub(crate) next_track_at: Option<f64>,
}

#[cfg(test)]
pub(crate) fn test_slots(world: &World) -> TestSlots {
    let zone = world.non_send_resource::<ZoneAudio>();
    let slots = world.resource::<ZoneSoundSlots>();
    TestSlots {
        music: zone.music.as_ref().map(|h| h.state()),
        ambience: zone.ambience.as_ref().map(|h| h.state()),
        lua_music: zone.lua_music.as_ref().map(|h| h.state()),
        next_track_at: (zone.music.is_none() && zone.zone_music != 0)
            .then_some(slots.next_music_time),
    }
}

/// Fill the three slots with looping streams on a mock device, as if the scheduler's selection and
/// a `PlayMusic` had started them.
#[cfg(test)]
pub(crate) fn test_play_slots(
    world: &mut World,
) -> kira::AudioManager<kira::backend::mock::MockBackend> {
    let mut manager = mixer::tests::mock_manager();
    let mut play = || {
        let wav = mixer::tests::pcm16_wav(22_050, 2, 4, 20_000, |i| i as i16);
        let len = wav.len() as u64;
        let data = mixer::stream_from_source(std::io::Cursor::new(wav), len).expect("a stream");
        manager.play(data.loop_region(..)).expect("play")
    };
    let mut zone = world.non_send_resource_mut::<ZoneAudio>();
    zone.music = Some(play());
    zone.ambience = Some(play());
    zone.ambience_opening = None;
    zone.lua_music = Some(play());
    zone.lua_music_path = Some(r"Sound\Music\a.mp3".into());
    manager
}

/// Run the zone track out on its mock device.
#[cfg(test)]
pub(crate) fn test_end_music(
    world: &mut World,
    manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>,
) {
    let mut zone = world.non_send_resource_mut::<ZoneAudio>();
    let h = zone.music.as_mut().expect("a zone track");
    h.stop(mixer::declick());
    assert!(mixer::tests::plays_out(manager, h), "the track ends");
}

#[cfg(test)]
mod tests {
    use super::{
        active_screen_effect_id, apply_cinematic_shot, begin_bed_open, first_unplayable, open_bed,
        poll_bed_open, reap_stopped_bed, screen_effect_sound_ids, server_sound_extras, slot_holds,
        start_bed, stop_lua_music, stop_world_soundscape, OpenedBed, ZoneAudio, AURA_SCREEN_EFFECT,
        SCREEN_EFFECT_GHOST, SCREEN_EFFECT_INVIS_VISION,
    };
    use crate::net::{ServerSoundKind, ServerSoundMessage};
    use crate::sound::kit::{placement, SoundKits};
    use crate::sound::mixer;
    use crate::sound::zone_slots::{DesiredMusic, ZoneSoundSlots};
    use bevy::prelude::{Vec3, World};
    use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle};
    use kira::sound::{FromFileError, PlaybackState};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};

    /// The music context of a stop with the enables on and no delay CVar.
    fn zcx(now: f64) -> crate::sound::zone_slots::MusicContext {
        crate::sound::zone_slots::music_context(now, None, None)
    }

    #[test]
    fn a_missing_path_is_reported_once_across_retries() {
        let mut zone = ZoneAudio::default();
        let hits = (0..500)
            .filter(|_| first_unplayable(&mut zone, "Sound\\Music\\a.mp3"))
            .count();
        assert_eq!(hits, 1);
        assert!(first_unplayable(&mut zone, "Sound\\Music\\b.mp3"));
    }

    /// A `PlayMusic` that opened: the flag is the path (`0x4c9278`).
    fn play(zone: &mut ZoneAudio) {
        super::play_lua_music(zone, None, |z| {
            z.lua_music_path = Some(r"Sound\Music\x.mp3".into());
            true
        });
    }

    /// A shot's start cuts the music and zeroes the delay (`0x4c93b0`); the end writes no deadline.
    #[test]
    fn a_cinematic_shot_cuts_the_music_and_its_end_writes_no_deadline() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            music_kit: 8440,
            ..ZoneAudio::default()
        };
        let mut slots = ZoneSoundSlots {
            next_music_time: 100.0,
            music_playing: Some(8440),
            music_current_kind: 0,
            ..Default::default()
        };
        apply_cinematic_shot(&mut zone, &mut slots, Some((1, 0)), zcx(10.0));
        assert_eq!(zone.music_kit, 0, "the zone track is cut");
        assert_eq!(slots.next_music_time, 0.0, "its start is due at once");
        assert_eq!(slots.music_playing, None);
        assert_eq!(slots.music_current_kind, 13);

        slots.next_music_time = 10.0;
        apply_cinematic_shot(&mut zone, &mut slots, Some((1, 0)), zcx(20.0));
        assert_eq!(
            slots.next_music_time, 10.0,
            "the same shot stops nothing again"
        );

        apply_cinematic_shot(&mut zone, &mut slots, None, zcx(112.5));
        assert_eq!(
            slots.next_music_time, 10.0,
            "the end arms nothing of its own"
        );
        assert_eq!(zone.zone_music, 42, "the zone pick is remembered");
    }

    /// A `PlayMusic` mid-cinematic plays (`0x4c9110` refuses only on a movie, `0x4c9151`, or music
    /// off, `0x4c9192`) and sets the flag; the next shot's stop-all-music (`0x52359f` ->
    /// `0x526370` -> `0x52648a`) stops it and clears the flag (`0x4c93dc`).
    #[test]
    fn the_next_shot_stops_a_lua_track_started_mid_cinematic() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            ..ZoneAudio::default()
        };
        let mut slots = ZoneSoundSlots::default();
        apply_cinematic_shot(&mut zone, &mut slots, Some((1, 0)), zcx(10.0));
        play(&mut zone);
        assert!(zone.lua_slot_live(), "the play set the flag");

        apply_cinematic_shot(&mut zone, &mut slots, Some((1, 1)), zcx(20.0));
        assert!(!zone.lua_slot_live(), "the next shot cleared it");
        assert_eq!(slots.next_music_time, 0.0);
    }

    /// Cinematic, a `PlayMusic` after its last shot, the end, then `StopMusic`: the flag held the
    /// zone start (`0x4c9a16` reads `0xb4aaa4`); once `0x4c869b` clears it, the start the shot's
    /// stop-all-music left due fires, with no deadline written by either edge.
    #[test]
    fn zone_music_comes_due_after_a_mid_cinematic_lua_track_is_stopped() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            ..ZoneAudio::default()
        };
        let mut slots = ZoneSoundSlots {
            next_music_time: 100.0,
            ..Default::default()
        };
        apply_cinematic_shot(&mut zone, &mut slots, Some((1, 0)), zcx(10.0));
        play(&mut zone);
        apply_cinematic_shot(&mut zone, &mut slots, None, zcx(30.0));
        assert!(zone.lua_slot_live(), "the end leaves the flag set");
        let due = |z: &ZoneAudio, slots: &ZoneSoundSlots, now: f64| {
            now >= slots.next_music_time && z.music.is_none() && !z.lua_slot_live()
        };
        assert!(!due(&zone, &slots, 31.0), "the flag holds the zone start");

        stop_lua_music(&mut zone);
        assert!(
            due(&zone, &slots, 40.0),
            "the zone start comes due once StopMusic clears the flag"
        );
    }

    /// The first shot's stop-all-music (`0x527ff4` -> `0x526370` -> `0x52648a`) clears the flag
    /// of a track that played before the cinematic (`0x4c93dc`).
    #[test]
    fn a_cinematic_stops_a_lua_music_track_and_clears_its_flag() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            lua_music_path: Some(r"Sound\Music\x.mp3".into()),
            ..ZoneAudio::default()
        };
        let mut slots = ZoneSoundSlots {
            next_music_time: 100.0,
            ..Default::default()
        };
        apply_cinematic_shot(&mut zone, &mut slots, Some((7, 0)), zcx(10.0));
        assert!(!zone.lua_slot_live(), "the first shot cleared the Lua flag");
        assert_eq!(slots.next_music_time, 0.0);
    }

    /// `StopMusic` (`0x4c8680`) fades the Lua slot and clears the flag (`0x4c869b`), and writes no
    /// zone deadline: a start that was due stays due, and none is armed from cold.
    #[test]
    fn stop_music_clears_the_flag_and_leaves_the_zone_clock_alone() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            ..ZoneAudio::default()
        };
        let slots = ZoneSoundSlots {
            next_music_time: 10.0,
            ..Default::default()
        };
        stop_lua_music(&mut zone);
        assert_eq!(slots.next_music_time, 10.0, "a due start stays due");

        let mut zone = ZoneAudio {
            zone_music: 42,
            music_kit: 8440,
            lua_music_path: Some(r"Sound\Music\x.mp3".into()),
            ..ZoneAudio::default()
        };
        let slots = ZoneSoundSlots {
            next_music_time: 0.0,
            music_playing: Some(8440),
            ..Default::default()
        };
        stop_lua_music(&mut zone);
        assert!(!zone.lua_slot_live(), "the flag is clear");
        assert_eq!(
            (zone.music_kit, zone.zone_music),
            (8440, 42),
            "zone music is not what this verb stops"
        );
        assert_eq!(slots.music_playing, Some(8440), "neither is the pair");
    }

    /// 8440 is the Darkmoon Faire music the server re-pushes every 5 s.
    #[test]
    fn repeat_music_push_only_no_ops_while_the_track_plays() {
        assert!(slot_holds(8440, 8440, Some(PlaybackState::Playing)));
        assert!(!slot_holds(8440, 8440, Some(PlaybackState::Stopped)));
        assert!(!slot_holds(8440, 8440, None));
        assert!(!slot_holds(8440, 4123, Some(PlaybackState::Playing)));
    }

    /// Slot 10 (`ScreenEffect` ambience) outranks slot 9 (underwater, kit 4209 from `0x4c8630`),
    /// slot 10's kit 0 is silence rather than a fall-through, and with neither the weather and zone
    /// beds follow (`0x4c86f0`).
    #[test]
    fn screen_effect_ambience_outranks_the_water_bed() {
        use crate::sound::zone_slots::{SLOT_AREA, SLOT_SCREEN_EFFECT};
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA].ambience = [4100, 4100];
        slots.set_weather_kit(4120);
        assert_eq!(slots.pick_ambience(true).kit, 4120, "weather over zone");
        slots.set_submerged(true);
        assert_eq!(
            slots.pick_ambience(true).kit,
            4209,
            "slot 9 water over slot 8 weather"
        );
        slots.set_indoors(true);
        assert_eq!(
            slots.pick_ambience(true).kit,
            4209,
            "water with weather hidden"
        );
        slots.set_submerged(false);
        assert_eq!(
            slots.pick_ambience(true).kit,
            4100,
            "slot 8 skipped indoors, slot 0 follows"
        );
        slots.set_indoors(false);
        assert_eq!(slots.pick_ambience(true).kit, 4120);
        slots.slots[SLOT_SCREEN_EFFECT].ambience = [4160, 4160];
        assert_eq!(
            slots.pick_ambience(true).kit,
            4160,
            "slot 10 outranks water"
        );
        slots.set_submerged(true);
        assert_eq!(
            slots.pick_ambience(true).kit,
            4160,
            "slot 10 outranks water"
        );
        slots.slots[SLOT_SCREEN_EFFECT].ambience = [0, 0];
        assert_eq!(
            slots.pick_ambience(true).kit,
            0,
            "slot 10 silence is not a fall-through"
        );
    }

    /// `0x4f88b0`: aura `260` (walked in reverse slot order) > ghost outside an arena (`1`) >
    /// `PLAYER_FIELD_BYTES2` byte 3 bit `0x40` (`81`) > `0`.
    #[test]
    fn screen_effect_id_matches_0x4f88b0_priority() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::field::{FIELD_PLAYER_FIELD_BYTES2, FIELD_PLAYER_FLAGS};
        use benilla_protocol::ObjectFields;
        use std::collections::HashMap;

        let spell_a = SpellDisplay {
            effect_apply_aura: [AURA_SCREEN_EFFECT, 0, 0],
            effect_misc_value: [12, 0, 0],
            ..Default::default()
        };
        let spell_b = SpellDisplay {
            effect_apply_aura: [0, AURA_SCREEN_EFFECT, 0],
            effect_misc_value: [0, 34, 0],
            ..Default::default()
        };

        let spells = SpellCatalog::from_displays(HashMap::from([(100, spell_a), (200, spell_b)]));

        let ghost = ObjectFields::from_pairs(&[(FIELD_PLAYER_FLAGS, 0x10)]);
        let invis_vision = ObjectFields::from_pairs(&[(FIELD_PLAYER_FIELD_BYTES2, 0x4000_0000)]);
        let ghost_and_vision = ObjectFields::from_pairs(&[
            (FIELD_PLAYER_FLAGS, 0x10),
            (FIELD_PLAYER_FIELD_BYTES2, 0x4000_0000),
        ]);
        let alive = ObjectFields::default();

        assert_eq!(active_screen_effect_id(None, None, Some(&spells), false), 0);
        assert_eq!(
            active_screen_effect_id(Some(&alive), None, Some(&spells), false),
            0
        );
        assert_eq!(
            active_screen_effect_id(Some(&ghost), None, Some(&spells), false),
            SCREEN_EFFECT_GHOST,
            "ghost outside arena selects row 1"
        );
        assert_eq!(
            active_screen_effect_id(Some(&ghost), None, Some(&spells), true),
            0,
            "ghost inside an arena skips row 1"
        );
        assert_eq!(
            active_screen_effect_id(Some(&ghost_and_vision), None, Some(&spells), true),
            SCREEN_EFFECT_INVIS_VISION,
            "ghost inside arena falls through to invisibility-vision row 81"
        );
        assert_eq!(
            active_screen_effect_id(Some(&invis_vision), None, Some(&spells), false),
            SCREEN_EFFECT_INVIS_VISION
        );
        assert_eq!(
            active_screen_effect_id(Some(&ghost_and_vision), None, Some(&spells), false),
            SCREEN_EFFECT_GHOST,
            "ghost outranks row 81 outside an arena"
        );

        let auras = crate::unit_auras::UnitAuras::of(1, &[(0, 100, 1), (3, 200, 1)]);
        assert_eq!(
            active_screen_effect_id(Some(&ghost), Some(&auras), Some(&spells), true),
            34,
            "reverse aura walk picks the highest slot and outranks ghost/arena"
        );
    }

    /// With the install: `ScreenEffect` row 1 resolves the ghost ambience (`4160`,
    /// `GhostState.wav`) and ghost `ZoneMusic`, and the underwater bed (`4209`,
    /// `UndwaterLoop.wav`) opens from the archives.
    #[test]
    fn the_install_s_ghost_screen_effect_and_water_bed_open() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let effects = benilla_formats::load_screen_effects(&mut chain).expect("ScreenEffect");
        let areas = benilla_formats::load_area_sound_catalog(&mut chain).expect("area sounds");
        let catalog = benilla_formats::load_sound_kit_catalog(&mut chain).expect("SoundEntries");
        let mut kits = SoundKits::new(catalog);

        let (ghost_amb_id, ghost_zm_id) =
            screen_effect_sound_ids(Some(&effects), SCREEN_EFFECT_GHOST);
        assert_ne!(ghost_amb_id, 0);
        assert_ne!(ghost_zm_id, 0, "ghost ScreenEffect overrides zone music");
        let mut slots = ZoneSoundSlots::default();
        slots.set_screen_effect_sounds(
            Some(&areas),
            ghost_amb_id,
            ghost_zm_id,
            crate::sound::zone_slots::music_context(0.0, None, None),
        );
        assert_eq!(slots.pick_ambience(true).kit, 4160);
        let music = slots.pick_music(true, 0.0, false);
        assert!(matches!(music, DesiredMusic::Kit { kind: 10, .. }));
        slots.set_submerged(true);
        slots.set_screen_effect_sounds(
            Some(&areas),
            0,
            0,
            crate::sound::zone_slots::music_context(0.0, None, None),
        );
        assert_eq!(slots.pick_ambience(true).kit, 4209);

        for (kit, file) in [(4160, "GhostState.wav"), (4209, "UndwaterLoop.wav")] {
            let (path, _) = kits.pick_stream(kit).expect("the kit has a bed");
            assert!(path.ends_with(file), "kit {kit} plays {path}");
            assert!(chain.contains(&path), "{path} is in the archives");
        }
        let zm = areas
            .zone_music(ghost_zm_id as u32)
            .expect("ghost ZoneMusic row");
        for kit in zm.sounds {
            let (path, _) = kits.pick_stream(kit).expect("ghost music kit has a stream");
            assert!(chain.contains(&path), "{path} is in the archives");
        }
    }

    fn io_pool() {
        bevy::tasks::IoTaskPool::get_or_init(bevy::tasks::TaskPool::new);
    }

    /// A short synthetic bed, stereo with the install's mono `nBlockAlign`.
    fn bed() -> anyhow::Result<StreamingSoundData<FromFileError>> {
        let wav = mixer::tests::pcm16_wav(22_050, 2, 2, 100, |i| i as i16);
        Ok(mixer::stream_from_bytes(wav)?.loop_region(..))
    }

    /// An opener held until `gate` fires; run on the caller's thread it gives up after 2 s.
    fn held(
        gate: mpsc::Receiver<()>,
        ran_on: Arc<Mutex<Option<std::thread::ThreadId>>>,
    ) -> impl FnOnce() -> anyhow::Result<StreamingSoundData<FromFileError>> + Send + 'static {
        move || {
            *ran_on.lock().unwrap() = Some(std::thread::current().id());
            let _ = gate.recv_timeout(Duration::from_secs(2));
            bed()
        }
    }

    /// The deadline only ends a hang: the IO pool is the process's own, and the tests that build
    /// the whole client keep its threads on shader loads for seconds.
    fn wait_landed(zone: &mut ZoneAudio) -> Option<OpenedBed> {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if let Some(bed) = poll_bed_open(zone) {
                return Some(bed);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    /// The swap's frame reads and decodes nothing: the open runs on the IO pool, and the caller
    /// is back while it is still held.
    #[test]
    fn a_bed_opens_off_the_calling_thread() {
        io_pool();
        let mut zone = ZoneAudio::default();
        let (release, gate) = mpsc::channel();
        let ran_on = Arc::new(Mutex::new(None));
        begin_bed_open(
            &mut zone,
            "a.wav".into(),
            1.0,
            5000,
            held(gate, ran_on.clone()),
        );
        assert!(
            poll_bed_open(&mut zone).is_none(),
            "nothing lands while the open is held"
        );
        let _ = release.send(());
        let landed = wait_landed(&mut zone).expect("the open lands");
        assert_eq!(landed.path, "a.wav");
        assert!(landed.stream.is_ok());
        let ran_on = ran_on.lock().unwrap().expect("the open ran");
        assert_ne!(ran_on, std::thread::current().id(), "opened off the caller");
    }

    /// Latest wins: a swap made while an open is in flight drops it.
    #[test]
    fn a_newer_swap_drops_the_open_in_flight() {
        io_pool();
        let mut zone = ZoneAudio::default();
        let (release, gate) = mpsc::channel();
        begin_bed_open(
            &mut zone,
            "old.wav".into(),
            1.0,
            5000,
            held(gate, Arc::default()),
        );
        begin_bed_open(&mut zone, "new.wav".into(), 0.5, 5000, bed);
        let _ = release.send(());
        let landed = wait_landed(&mut zone).expect("the open lands");
        assert_eq!(landed.path, "new.wav");
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            poll_bed_open(&mut zone).is_none(),
            "the dropped open never lands"
        );
    }

    /// Leaving the world (or the loading cover) takes an open in flight with it.
    #[test]
    fn leaving_the_world_drops_an_open_in_flight() {
        io_pool();
        let mut zone = ZoneAudio {
            ambience_kit: 7,
            ..Default::default()
        };
        let (release, gate) = mpsc::channel();
        begin_bed_open(
            &mut zone,
            "a.wav".into(),
            1.0,
            5000,
            held(gate, Arc::default()),
        );
        let mut slots = ZoneSoundSlots::default();
        stop_world_soundscape(&mut zone, &mut slots, "test", zcx(0.0));
        let _ = release.send(());
        std::thread::sleep(Duration::from_millis(100));
        assert!(poll_bed_open(&mut zone).is_none());
        assert_eq!(zone.ambience_kit, 0);
    }

    /// A bed fades in or cuts in; a failed start leaves the old one fading in place (`0x4c7402`).
    #[test]
    fn a_landed_bed_fades_in_or_cuts_in() {
        use kira::backend::mock::{MockBackend, MockBackendSettings};
        use kira::{AudioManager, AudioManagerSettings};
        let mut manager = AudioManager::<MockBackend>::new(AudioManagerSettings {
            backend_settings: MockBackendSettings {
                sample_rate: 22_050,
            },
            ..Default::default()
        })
        .expect("mock backend");
        let mut started = Vec::new();
        let mut play = |d: kira::sound::streaming::StreamingSoundData<FromFileError>| {
            let fade_in = d.settings.fade_in_tween.map(|t| t.duration);
            started.push((fade_in, d.settings.volume));
            manager.play(d).map_err(|e| anyhow::anyhow!("{e}"))
        };
        let opened = |fade_ms, stream| OpenedBed {
            path: "a.wav".into(),
            kit_vol: 0.5,
            fade_ms,
            stream,
        };
        let mut zone = ZoneAudio::default();

        start_bed(&mut zone, opened(5000, bed()), 7, 1.0, &mut play);
        assert!(zone.ambience.is_some());
        assert_eq!(zone.ambience_playing_kit, 7);
        assert_eq!(zone.ambience_kit_vol, 0.5);

        start_bed(&mut zone, opened(0, bed()), 8, 1.0, &mut play);
        assert!(zone.ambience.is_some());
        assert_eq!(zone.ambience_playing_kit, 8);

        let failed = opened(5000, Err(anyhow::anyhow!("missing")));
        start_bed(&mut zone, failed, 9, 1.0, &mut play);
        assert!(
            zone.ambience.is_some(),
            "the failed start keeps the old bed as the pair's current sound"
        );
        assert_eq!(zone.ambience_playing_kit, 8);
        assert_eq!(zone.ambience_kit_vol, 0.5);
        assert_eq!(
            zone.ambience_fade_out_ms, 5000,
            "0x4c7387 stored the caller's 5.0 s fade-out"
        );
        assert!(
            zone.ambience_next.is_none(),
            "nothing is left for a swap back"
        );
        assert_eq!(zone.ambience_kit, 8, "the failed kit is retried next tick");
        let volume = kira::Value::Fixed(mixer::amp_to_db(0.5));
        assert_eq!(
            started,
            [(Some(Duration::from_secs(5)), volume), (None, volume)],
            "the first bed ramps in from silence over 5.0 s and the instant swap cuts in"
        );
        assert!(
            !first_unplayable(&mut zone, "a.wav"),
            "the per-tick retry has already reported the path"
        );
    }

    /// The main thread's cost of an ambience change, before (read and decode the bed whole) and
    /// after (queue the open; start the opened stream), over every bed in the install.
    #[test]
    #[ignore = "instrument: run by hand — cargo test -p benilla-app --lib sound::zone::tests::bed_swap_cost -- --ignored --nocapture"]
    fn bed_swap_cost() {
        use kira::backend::mock::{MockBackend, MockBackendSettings};
        use kira::{AudioManager, AudioManagerSettings};
        let data = benilla_formats::wow_data_or_skip!();
        let chain = Arc::new(Mutex::new(
            benilla_formats::open_chain(&data).expect("chain"),
        ));
        io_pool();
        let mut manager = AudioManager::<MockBackend>::new(AudioManagerSettings {
            backend_settings: MockBackendSettings {
                sample_rate: 44_100,
            },
            ..Default::default()
        })
        .expect("mock backend");
        let beds: Vec<String> = chain
            .lock()
            .unwrap()
            .list()
            .expect("listing")
            .into_iter()
            .map(|e| e.name)
            .filter(|n| {
                let n = n.to_ascii_lowercase();
                n.starts_with("sound\\ambience\\") && n.ends_with(".wav")
            })
            .collect();
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
        // Warm, as a running client's IO pool and kira are by its first swap.
        let mut zone = ZoneAudio::default();
        let (c, p) = (chain.clone(), beds[0].clone());
        begin_bed_open(&mut zone, p.clone(), 1.0, 0, move || open_bed(&c, &p));
        let landed = wait_landed(&mut zone).expect("lands");
        start_bed(&mut zone, landed, 1, 1.0, |d| {
            manager.play(d).map_err(|e| anyhow::anyhow!("{e}"))
        });
        let (mut before, mut after, mut worker) = (Vec::new(), Vec::new(), Vec::new());
        for path in &beds {
            // After: the swap's frame queues the open; the landing frame starts the stream.
            let mut zone = ZoneAudio::default();
            let (c, p) = (chain.clone(), path.clone());
            let worker_ms = Arc::new(Mutex::new(0.0));
            let w = worker_ms.clone();
            let t = Instant::now();
            begin_bed_open(&mut zone, path.clone(), 1.0, 5000, move || {
                let t = Instant::now();
                let bed = open_bed(&c, &p);
                *w.lock().unwrap() = ms(t);
                bed
            });
            let queue = ms(t);
            let landed = wait_landed(&mut zone).expect("lands");
            let t = Instant::now();
            start_bed(&mut zone, landed, 1, 1.0, |d| {
                manager.play(d).map_err(|e| anyhow::anyhow!("{e}"))
            });
            let start = ms(t);
            assert!(zone.ambience.is_some(), "{path} plays");
            let mut slots = ZoneSoundSlots::default();
            stop_world_soundscape(&mut zone, &mut slots, "next", zcx(0.0));

            // Before: the whole bed read and decoded on the caller.
            let t = Instant::now();
            let bytes = chain.lock().unwrap().read(path).expect("reads");
            let read = ms(t);
            let t = Instant::now();
            let _bed = mixer::sfx_from_bytes(bytes)
                .expect("decodes")
                .loop_region(..);
            let decode = ms(t);

            eprintln!(
                "{path}: before read {read:.1} + decode {decode:.1} ms | after queue {queue:.3} \
                 + start {start:.3} ms on the caller, open {:.2} ms on the IO pool",
                worker_ms.lock().unwrap()
            );
            before.push(read + decode);
            after.push(queue + start);
            worker.push(*worker_ms.lock().unwrap());
        }
        let summary = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
            format!("{:.3} / {:.3} / {:.3}", at(0.5), at(0.9), at(1.0))
        };
        eprintln!(
            "{} beds, median / p90 / max ms: before, on the caller {}; after, on the caller {}, \
             on the IO pool {}",
            beds.len(),
            summary(&mut before),
            summary(&mut after),
            summary(&mut worker),
        );
    }

    /// A source whose reads fail past `limit` bytes, as a bad archive sector would mid-play.
    struct FailsAfter(std::io::Cursor<Vec<u8>>, u64);

    impl std::io::Read for FailsAfter {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let left = self.1.saturating_sub(self.0.position());
            if left == 0 {
                return Err(std::io::Error::other("unreadable sector"));
            }
            let n = buf.len().min(left as usize);
            self.0.read(&mut buf[..n])
        }
    }

    impl std::io::Seek for FailsAfter {
        fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
            self.0.seek(to)
        }
    }

    /// A bed that a read error stops mid-play is reaped and its kit cleared, so the selection
    /// reopens it the next frame instead of leaving silence until the kit changes.
    #[test]
    fn a_bed_that_stops_mid_play_is_reaped() {
        let wav = mixer::tests::pcm16_wav(22_050, 2, 4, 20_000, |i| i as i16);
        let len = wav.len() as u64;
        let bed = mixer::stream_from_source(FailsAfter(std::io::Cursor::new(wav), 60_000), len)
            .expect("the header reads")
            .loop_region(..);
        let mut manager = mixer::tests::mock_manager();
        let h = manager.play(bed).expect("play");
        let mut zone = ZoneAudio {
            ambience_kit: 7,
            ..Default::default()
        };
        zone.ambience = Some(h);
        assert!(!reap_stopped_bed(&mut zone), "a playing bed stays");
        assert!(
            mixer::tests::plays_out(&mut manager, zone.ambience.as_ref().unwrap()),
            "the read error stops the bed"
        );
        assert!(reap_stopped_bed(&mut zone));
        assert!(zone.ambience.is_none());
        assert_eq!(zone.ambience_kit, 0, "the selection reopens it");
    }

    /// Play a small synthetic stream on `zone.music` and stamp the kit, as `start_music_stream`.
    fn play_stream(
        manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>,
        zone: &mut ZoneAudio,
        kit: u32,
    ) {
        let data = mixer::stream_from_bytes(mixer::tests::pcm16_wav(22_050, 1, 2, 64, |_| 0))
            .expect("opens")
            .loop_region(..);
        zone.music = Some(manager.play(data).expect("plays"));
        zone.music_kit = kit;
    }

    /// A one-second looping synthetic stream, long enough to watch its position move.
    fn long_data() -> StreamingSoundData<FromFileError> {
        let wav = mixer::tests::pcm16_wav(22_050, 1, 2, 22_050, |i| (i as i16).wrapping_mul(13));
        mixer::stream_from_bytes(wav)
            .expect("opens")
            .loop_region(..)
    }

    fn long_stream(
        manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>,
    ) -> StreamingSoundHandle<FromFileError> {
        manager.play(long_data()).expect("plays")
    }

    /// Run `calls` mock render chunks (128 frames each at 44.1 kHz).
    fn pump(manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>, calls: usize) {
        let backend = manager.backend_mut();
        for _ in 0..calls {
            backend.on_start_processing();
            backend.process();
        }
    }

    /// Run mock render chunks until `h`'s fade finishes (`Paused` or `Stopped`); the chunks run.
    fn pump_until_paused(
        manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>,
        h: &StreamingSoundHandle<FromFileError>,
    ) -> usize {
        for calls in 1..=5000 {
            let backend = manager.backend_mut();
            backend.on_start_processing();
            backend.process();
            if matches!(h.state(), PlaybackState::Paused | PlaybackState::Stopped) {
                return calls;
            }
        }
        panic!("the fade did not end within 5000 chunks");
    }

    /// Long stream on `zone.music`, as a zone track starts.
    fn play_long_stream(
        manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>,
        zone: &mut ZoneAudio,
        kit: u32,
    ) {
        zone.music = Some(long_stream(manager));
        zone.music_kit = kit;
    }

    /// Pump the mock device until the stream's position reaches `target` (or 5 s pass).
    fn play_until(
        manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>,
        h: &StreamingSoundHandle<FromFileError>,
        target: f64,
    ) -> f64 {
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.position() < target && Instant::now() < deadline {
            let backend = manager.backend_mut();
            backend.on_start_processing();
            backend.process();
            std::thread::sleep(Duration::from_millis(1));
        }
        h.position()
    }

    /// Pump the mock device until a paused stream's fade ends (state `Paused` or `Stopped`).
    fn pause_fade_ends(
        manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>,
        h: &StreamingSoundHandle<FromFileError>,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        let backend = manager.backend_mut();
        while !matches!(h.state(), PlaybackState::Paused | PlaybackState::Stopped)
            && Instant::now() < deadline
        {
            backend.on_start_processing();
            backend.process();
            std::thread::sleep(Duration::from_micros(200));
        }
        matches!(h.state(), PlaybackState::Paused | PlaybackState::Stopped)
    }

    /// A pick back to the pair's fading track resumes it where it was, callback kept (`0x4c728a`).
    #[test]
    fn a_reverted_zone_kit_resumes_the_fading_stream_instead_of_reopening() {
        use crate::sound::zone_slots::{DAY, SLOT_AREA};
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots {
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA].music = [522, 522];
        slots.slots[SLOT_AREA].silence_min = [100, 200];
        slots.slots[SLOT_AREA].silence_max = [300, 400];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(
            desired,
            DesiredMusic::Kit {
                kit: 522,
                kind: 0,
                silence_min: 100,
                silence_max: 300
            }
        );
        let mut opened = Vec::new();
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            opened.push(kit);
            play_long_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(opened, [522]);
        let pos = play_until(
            &mut manager,
            zone.music.as_ref().expect("first stream"),
            0.25,
        );
        assert!(pos > 0.2, "the first track advanced: {pos}");

        // 4096 = 1 changes the pick to 527; the old 522 stream fades out in the pair's next slot.
        slots.slots[SLOT_AREA].music = [527, 527];
        slots.slots[SLOT_AREA].silence_min = [1000, 2000];
        slots.slots[SLOT_AREA].silence_max = [3000, 4000];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(desired.kit_id(), 527);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            opened.push(kit);
            play_long_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(opened, [522, 527]);
        assert_eq!(zone.music_kit, 527);
        assert_eq!(zone.music_next.as_ref().map(|e| e.finished.kit), Some(522));

        // 4096 = 0 inside the 4.0 s fade: the returning 522 is still playing in the next slot.
        slots.slots[SLOT_AREA].music = [522, 522];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(desired.kit_id(), 522);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            opened.push(kit);
            play_long_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(
            opened,
            [522, 527],
            "no fresh stream opens for the returning kit"
        );
        assert_eq!(zone.music_kit, 522);
        assert_eq!(slots.music_playing, Some(522));
        assert_eq!(slots.music_current_kind, 0);
        assert_eq!(
            zone.music_finished,
            Some(super::MusicFinished {
                kind: 0,
                kit: 522,
                silence_min: 100,
                silence_max: 300
            }),
            "the returning sound keeps the callback installed at its original start"
        );
        assert_eq!(
            zone.music_next.as_ref().map(|e| e.finished.kit),
            Some(527),
            "the outgoing 527 becomes the pair's next sound"
        );
        let resumed = zone.music.as_ref().expect("the returning stream");
        let pos_back = resumed.position();
        assert!(
            pos_back >= pos - 1e-6,
            "it resumes where it faded instead of at 0: {pos_back} after {pos}"
        );
        let advanced = play_until(&mut manager, resumed, pos_back + 0.05);
        assert!(
            advanced > pos_back + 0.01,
            "it keeps playing from there: {advanced} after {pos_back}"
        );
    }

    /// A pick that opens nothing is retried next tick; a playing track is left alone (`0x4c9a37`).
    #[test]
    fn a_pick_that_lands_on_a_missing_file_is_retried_until_one_plays() {
        use crate::sound::zone_slots::SLOT_AREA;
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA].music = [7, 7];
        slots.slots[SLOT_AREA].silence_min = [1000, 2000];
        slots.slots[SLOT_AREA].silence_max = [3000, 4000];
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |_, _, _| false);
        assert_eq!(zone.music_kit, 0, "the failed start leaves the slot empty");
        assert_eq!(slots.music_playing, None);
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(zone.music_kit, 7);
        assert_eq!(slots.music_playing, Some(7));
        assert_eq!(slots.music_current_kind, 0);
        let finished = zone.music_finished.expect("the installed callback");
        assert_eq!(finished.silence_min, 2000, "night is index 1");
        assert_eq!(finished.silence_max, 4000);
        let mut retried = false;
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |_, _, _| {
            retried = true;
            false
        });
        assert!(!retried, "a stream that opened is not picked again");
        assert_eq!(zone.music_kit, 7);
    }

    /// A zone change clears the delay (`0x4c8f87`); a failed start stays armed for the next tick.
    #[test]
    fn a_zone_change_whose_start_fails_keeps_the_pump_armed() {
        use crate::sound::zone_slots::{SLOT_AREA, SLOT_COUNT};
        use benilla_formats::{AreaSoundCatalog, ZoneMusicEntry};
        let cat = AreaSoundCatalog::from_rows(
            Vec::new(),
            vec![ZoneMusicEntry {
                id: 21,
                set_name: String::new(),
                silence_min: [1000, 2000],
                silence_max: [3000, 4000],
                sounds: [210, 211],
            }],
            Vec::new(),
            Vec::new(),
        );
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots {
            next_music_time: 0.5,
            ..Default::default()
        };
        slots.set_music_id(
            Some(&cat),
            SLOT_AREA,
            21,
            super::zone_slots::music_context(1.0, None, None),
        );
        assert_eq!(slots.next_music_time, 0.0);
        assert_eq!(slots.slots[SLOT_AREA].music, [210, 211]);
        let desired = slots.pick_music(true, 1.0, false);
        assert_eq!(
            desired,
            DesiredMusic::Kit {
                kit: 211,
                kind: 0,
                silence_min: 2000,
                silence_max: 4000
            }
        );
        super::transition_music(&mut zone, &mut slots, desired, true, |_, _, _| false);
        assert_eq!(zone.music_kit, 0);
        assert_eq!(slots.music_playing, None);
        let desired = slots.pick_music(true, 2.0, false);
        assert_eq!(desired.kit_id(), 211, "the next tick picks the kit again");
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(zone.music_kit, 211);
        assert_eq!(slots.music_playing, Some(211));
        assert_eq!(
            slots.next_music_time, 0.0,
            "a start that played arms nothing"
        );
        assert_eq!(slots.slots.len(), SLOT_COUNT);
    }

    /// A phase with only kit 0 opens nothing and stays picked until the other has one (`0x4c9910`).
    #[test]
    fn a_phase_with_no_kit_stays_armed_until_the_other_phase_has_one() {
        use crate::sound::zone_slots::{DAY, SLOT_AREA};
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA].music = [9, 0];
        assert_eq!(slots.time_of_day, 1, "night");
        for _ in 0..3 {
            let desired = slots.pick_music(true, 0.0, false);
            assert_eq!(desired.kit_id(), 0, "kit 0 is the night's only entry");
            super::transition_music(&mut zone, &mut slots, desired, true, |_, kit, _| {
                assert_eq!(kit, 0, "kit 0 opens nothing");
                false
            });
            assert_eq!(zone.music_kit, 0);
            assert_eq!(slots.music_playing, None);
        }
        slots.time_of_day = DAY;
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(desired.kit_id(), 9);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(zone.music_kit, 9);
        assert_eq!(slots.music_playing, Some(9));
        assert_eq!(slots.music_current_kind, 0);
    }

    /// A pick back to the pair's fading bed resumes it (`0x4c728a`); one whose fade ended does not.
    #[test]
    fn a_reverted_ambience_kit_fades_the_fading_bed_back_in_instead_of_reopening() {
        let mut manager = mixer::tests::mock_manager();
        let first = long_stream(&mut manager);
        let pos = play_until(&mut manager, &first, 0.25);
        assert!(pos > 0.2, "the first bed advanced: {pos}");
        let mut zone = ZoneAudio {
            ambience: Some(first),
            ambience_kit: 10,
            ambience_playing_kit: 10,
            ambience_kit_vol: 0.5,
            ..Default::default()
        };
        // A new bed replaces it: the old one becomes the pair's next bed, paused mid-fade.
        super::fade_out_ambience(&mut zone, 5000);
        assert_eq!(zone.ambience_next.as_ref().map(|b| b.kit), Some(10));
        assert!(zone.ambience.is_none());
        zone.ambience = Some(long_stream(&mut manager));
        zone.ambience_playing_kit = 20;
        zone.ambience_kit = 20;
        zone.ambience_kit_vol = 0.8;

        assert!(
            super::swap_back_ambience(&mut zone, 10, 5000),
            "the desired kit reverts to the pair's next bed"
        );
        assert_eq!(zone.ambience_kit, 10);
        assert_eq!(zone.ambience_playing_kit, 10);
        assert_eq!(zone.ambience_kit_vol, 0.5);
        assert_eq!(
            zone.ambience_next.as_ref().map(|b| b.kit),
            Some(20),
            "the replaced bed becomes the pair's next bed"
        );
        let resumed = zone.ambience.as_ref().expect("the returning bed");
        assert!(
            resumed.position() >= pos - 1e-6,
            "the returning bed resumes where it faded: {} after {pos}",
            resumed.position()
        );

        // A bed whose pause fade has ended is no longer playing: no swap back for it.
        let mut ended = long_stream(&mut manager);
        ended.pause(mixer::fade(1));
        assert!(pause_fade_ends(&mut manager, &ended));
        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 30,
            ambience_playing_kit: 30,
            ambience_next: Some(super::EndingBed {
                handle: ended,
                kit: 10,
                kit_vol: 0.5,
                fade_out_ms: super::AMBIENCE_TRANSITION_FADE_MS,
            }),
            ..Default::default()
        };
        assert!(
            !super::swap_back_ambience(&mut zone, 10, 5000),
            "a played-out fade does not swap back"
        );
        assert_eq!(zone.ambience_playing_kit, 30);
    }

    /// An intro outranks the zone track; a failed start stamps no cooldown (`0x4c9af8`).
    #[test]
    fn an_intro_that_fails_retries_until_it_plays() {
        use crate::sound::zone_slots::{SLOT_AREA, SLOT_AREA_INTRO};
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA].music = [9, 9];
        slots.slots[SLOT_AREA_INTRO].music = [11, 11];
        slots.slots[SLOT_AREA_INTRO].silence_min = [5, 5];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(
            desired,
            DesiredMusic::Kit {
                kit: 11,
                kind: 5,
                silence_min: 5,
                silence_max: 0
            }
        );
        super::transition_music(&mut zone, &mut slots, desired, true, |_, kit, _| {
            assert_eq!(kit, 11);
            false
        });
        assert_eq!(slots.music_playing, None);
        assert!(
            slots.intro_next_valid.is_empty(),
            "a failed intro is not stamped"
        );
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(
            desired.kit_id(),
            11,
            "the next tick picks the intro again, never the zone track"
        );
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(slots.music_playing, Some(11));
        assert_eq!(slots.music_current_kind, 5);
        assert_eq!(zone.music_kit, 11);
    }

    /// The loading screen's end stops all music (`0x409605`) and the zone ambience (`0x40960a`).
    #[test]
    fn the_loading_cover_drop_runs_stop_all_music() {
        use crate::sound::zone_slots::{ZoneSoundSlot, SLOT_SERVER_MUSIC};
        let (_device, mut app) = enable_rig();
        {
            let world = app.world_mut();
            let mut slots = world.resource_mut::<ZoneSoundSlots>();
            slots.next_music_time = 50.0;
            slots.music_playing = Some(7);
            slots.music_current_kind = 3;
            slots.slots[SLOT_SERVER_MUSIC] = ZoneSoundSlot {
                music: [1, 2],
                silence_min: [3, 4],
                silence_max: [5, 6],
                ambience: [7, 8],
                reverb: 9,
            };
            world.insert_resource(crate::loading_screen::LoadingScreen::test_covering());
        }
        app.world_mut()
            .run_system_cached(crate::sound::feed_world_hold)
            .expect("runs");
        assert!(
            app.world()
                .resource::<crate::sound::SoundConfig>()
                .world_hold
        );
        assert!(
            zone(&app).music.is_some(),
            "the cover's rise keeps the track"
        );
        assert!(zone(&app).lua_music.is_some());
        assert_ne!(
            app.world().resource::<ZoneSoundSlots>().slots[SLOT_SERVER_MUSIC],
            ZoneSoundSlot::default()
        );

        app.world_mut()
            .insert_resource(crate::loading_screen::LoadingScreen::default());
        app.world_mut()
            .run_system_cached(crate::sound::feed_world_hold)
            .expect("runs");
        assert!(
            !app.world()
                .resource::<crate::sound::SoundConfig>()
                .world_hold
        );
        let z = zone(&app);
        assert!(z.music.is_none(), "slot 0's track stopped");
        assert!(z.ambience.is_none(), "the zone ambience stopped");
        assert!(z.lua_music.is_none(), "the Lua track stopped");
        assert!(!z.lua_slot_live(), "the Lua flag cleared");
        let slots = app.world().resource::<ZoneSoundSlots>();
        assert_eq!(slots.slots[SLOT_SERVER_MUSIC], ZoneSoundSlot::default());
        assert_eq!(slots.next_music_time, 0.0, "the music delay zeroed");
        assert_eq!(slots.music_playing, None);
        assert_eq!(slots.music_current_kind, 13);
    }

    /// A world entry resizes the intro cooldown array and zeroes every entry (`0x4c9330`).
    #[test]
    fn world_entry_zeroes_the_intro_cooldowns() {
        use benilla_formats::SoundKitCatalog;
        let mut app = bevy::prelude::App::new();
        app.insert_resource(SoundKits::new(SoundKitCatalog::named_for_tests(&[(
            5, "a",
        )])));
        app.insert_resource(ZoneSoundSlots {
            intro_next_valid: std::collections::HashMap::from([(5, 100.0)]),
            intro_table_len: 1,
            ..Default::default()
        });
        app.world_mut()
            .run_system_cached(super::reset_intro_cooldowns)
            .expect("runs");
        let slots = app.world().resource::<ZoneSoundSlots>();
        assert_eq!(slots.intro_table_len, 6);
        assert!(slots.intro_next_valid.is_empty());
    }

    /// A mock device and a world with a zone track, a Lua track, a bed and the enables' observers.
    fn enable_rig() -> (
        kira::AudioManager<kira::backend::mock::MockBackend>,
        bevy::prelude::App,
    ) {
        use bevy::prelude::*;
        use kira::backend::mock::{MockBackend, MockBackendSettings};
        use kira::{AudioManager, AudioManagerSettings};
        let mut manager = AudioManager::<MockBackend>::new(AudioManagerSettings {
            backend_settings: MockBackendSettings {
                sample_rate: 22_050,
            },
            ..Default::default()
        })
        .expect("mock backend");
        let zone = ZoneAudio {
            music: Some(manager.play(bed().unwrap()).unwrap()),
            music_kit: 7,
            zone_music: 3,
            lua_music: Some(manager.play(bed().unwrap()).unwrap()),
            lua_music_path: Some(r"Sound\Music\a.mp3".into()),
            ambience: Some(manager.play(bed().unwrap()).unwrap()),
            ambience_kit: 9,
            ..Default::default()
        };
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .init_resource::<crate::sound::SoundConfig>()
            .init_resource::<ZoneSoundSlots>()
            .insert_non_send_resource(zone)
            .add_observer(crate::sound::on_cvar)
            .add_observer(super::on_enable_cvar);
        (manager, app)
    }

    fn set(app: &mut bevy::prelude::App, name: &str, new: &str) {
        app.world_mut().trigger(crate::cvars::CvarChanged {
            name: name.into(),
            old: String::new(),
            new: new.into(),
            from_vm: true,
        });
    }

    fn zone(app: &bevy::prelude::App) -> &ZoneAudio {
        app.world().non_send_resource::<ZoneAudio>()
    }

    /// `Sound_EnableMusic 0` stops the zone track and the Lua track before the set returns
    /// (`0x4d15e4` -> `0x4c93b0`, `0x4d15ee` -> `0x4c8680`), forgets the kit and leaves the next
    /// start due now (`0x4c93b0`); the zone row and the bed stay.
    #[test]
    fn music_off_stops_both_music_slots_inside_the_set() {
        let (_device, mut app) = enable_rig();
        set(&mut app, "Sound_EnableMusic", "1");
        assert!(
            zone(&app).music.is_some(),
            "a write that leaves music on stops nothing"
        );
        assert!(zone(&app).lua_music.is_some());

        set(&mut app, "Sound_EnableMusic", "0");
        let z = zone(&app);
        assert!(z.music.is_none(), "the zone track stopped in the set");
        assert!(z.lua_music.is_none(), "the Lua track stopped in the set");
        assert!(
            !z.lua_slot_live(),
            "the Lua slot no longer holds the zone pump"
        );
        assert_eq!(z.music_kit, 0);
        let slots = app.world().resource::<ZoneSoundSlots>();
        assert_eq!(slots.next_music_time, 0.0, "the next start is due at once");
        assert_eq!(slots.music_playing, None);
        assert_eq!(slots.music_current_kind, 13);
        assert_eq!(z.zone_music, 3, "the zone's own pick survives");
        assert!(z.ambience.is_some(), "the bed is not the music's");
    }

    /// A sound restart stops the Lua stream but never writes the Lua music flag (`0xb4aaa4`: set only
    /// at `0x4c9278`, cleared only at `0x4c869b` and `0x4c93dc`), so the zone update's flag test
    /// (`0x4c9a16`) keeps zone music off until `StopMusic` clears it; the bed is picked again first.
    #[test]
    fn a_sound_restart_keeps_the_lua_music_flag_and_zone_music_off() {
        let (_device, mut app) = enable_rig();
        super::stop_for_restart(app.world_mut());
        let z = zone(&app);
        assert!(z.lua_music.is_none(), "the restart stopped the Lua stream");
        assert!(
            z.music.is_none() && z.ambience.is_none(),
            "and every other channel"
        );
        assert!(
            z.lua_slot_live(),
            "the flag survives the restart, so the zone pump stays off"
        );
        assert_eq!(z.ambience_kit, 0, "the bed is selected afresh");

        // The music-off stop (`0x4c93dc`) clears it too; `StopMusic` (`0x4c869b`) below.
        let mut z = std::mem::take(
            app.world_mut()
                .non_send_resource_mut::<ZoneAudio>()
                .into_inner(),
        );
        let mut off = ZoneAudio {
            lua_music_path: z.lua_music_path.clone(),
            ..ZoneAudio::default()
        };
        let mut off_slots = ZoneSoundSlots {
            next_music_time: 50.0,
            ..Default::default()
        };
        super::stop_all_music(&mut off, &mut off_slots, zcx(0.0));
        assert!(!off.lua_slot_live(), "stop-all-music clears the flag");
        assert_eq!(off_slots.next_music_time, 0.0);
        let slots = ZoneSoundSlots {
            next_music_time: 40.0,
            ..Default::default()
        };
        stop_lua_music(&mut z);
        assert!(!z.lua_slot_live(), "StopMusic clears the flag");
        assert_eq!(
            slots.next_music_time, 40.0,
            "and writes no deadline: the start held by the flag is due at once"
        );
    }

    /// A restart (`0x87ded0`) runs each music callback (`0x87b390`) and keeps the delay it arms.
    #[test]
    fn a_sound_restart_runs_callbacks_and_leaves_the_delay_they_arm_alone() {
        use crate::sound::zone_slots::SLOT_AREA_INTRO;
        let (mut device, mut app) = enable_rig();
        {
            let mut slots = app.world_mut().resource_mut::<ZoneSoundSlots>();
            slots.next_music_time = 42.0;
            slots.slots[SLOT_AREA_INTRO].music = [11, 11];
            slots.slots[SLOT_AREA_INTRO].silence_min = [5, 5];
        }
        {
            let mut zone = app.world_mut().non_send_resource_mut::<ZoneAudio>();
            zone.music = Some(device.play(bed().expect("opens")).expect("plays"));
            zone.music_kit = 11;
            zone.music_finished = Some(super::MusicFinished {
                kind: 5,
                kit: 11,
                silence_min: 5,
                silence_max: 0,
            });
        }
        super::stop_for_restart(app.world_mut());
        let slots = app.world().resource::<ZoneSoundSlots>();
        assert_eq!(
            slots.intro_next_valid.get(&11).copied(),
            Some(300.0),
            "the stopped intro channel ran 0x4c9080 inside the restart"
        );
        assert_eq!(
            slots.next_music_time, 42.0,
            "the callback touched no delay and nothing zeroed it"
        );
        let z = zone(&app);
        assert!(z.music.is_none() && z.ambience.is_none() && z.lua_music.is_none());
        assert!(z.lua_slot_live(), "the Lua flag survives the restart");
    }

    /// The random offset is drawn only in the random arm (`0x4c8c47`), not the fixed (`0x4c8c1f`).
    #[test]
    fn a_zone_track_callback_draws_the_random_only_in_its_random_arm() {
        use crate::sound::zone_slots::{DAY, SLOT_AREA};
        let mut manager = mixer::tests::mock_manager();
        let mut slots = ZoneSoundSlots {
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA].music = [7, 7];
        slots.slots[SLOT_AREA].silence_min = [2000, 2000];
        slots.slots[SLOT_AREA].silence_max = [2000, 2000];
        let mut zone = ZoneAudio::default();
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        let before = zone.rng;
        super::stop_all_music(&mut zone, &mut slots, zcx(10.0));
        assert_eq!(zone.rng, before, "the fixed arm (max == min) draws nothing");

        let mut slots = ZoneSoundSlots {
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA].music = [7, 7];
        slots.slots[SLOT_AREA].silence_min = [1000, 1000];
        slots.slots[SLOT_AREA].silence_max = [3000, 3000];
        let mut zone = ZoneAudio::default();
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        let before = zone.rng;
        super::stop_all_music(&mut zone, &mut slots, zcx(10.0));
        assert_ne!(zone.rng, before, "the random arm draws once");
        let mut expected = ZoneAudio {
            rng: before,
            ..Default::default()
        };
        expected.rand();
        assert_eq!(zone.rng, expected.rng, "exactly one draw (0x4c8c47)");
    }

    /// `PlayMusic` (`0x4c9110`): the create cuts the slot's old stream before it opens the new one
    /// (`0x87eea7`-`0x87eec8`); a name that opens nothing leaves the flag as it was (`0x4c9278` is
    /// the only write) and the zone track playing, and writes no zone deadline.
    #[test]
    fn play_music_that_opens_nothing_cuts_the_old_track_and_keeps_the_flag() {
        let (_device, mut app) = enable_rig();
        let z = &mut *app.world_mut().non_send_resource_mut::<ZoneAudio>();
        let mut slots = ZoneSoundSlots {
            next_music_time: 7.0,
            music_playing: Some(7),
            ..Default::default()
        };
        super::play_lua_music(z, Some(&mut slots), |_| false);
        assert!(z.lua_music.is_none(), "the old stream is cut");
        assert!(z.lua_slot_live(), "the flag stays set");
        assert!(z.music.is_some(), "the zone track is not stopped");
        assert_eq!(z.music_kit, 7);
        assert_eq!(slots.next_music_time, 7.0, "no deadline is written");
        assert_eq!(slots.music_playing, Some(7), "the pair is not stopped");
    }

    /// `PlayMusic` detaches the zone track to fade with its callback (`0x4c6450`), no deadline set.
    #[test]
    fn play_music_fades_the_zone_track_and_leaves_its_end_to_the_reap() {
        let (_device, mut app) = enable_rig();
        let z = &mut *app.world_mut().non_send_resource_mut::<ZoneAudio>();
        z.lua_music_path = None;
        z.music_finished = Some(super::MusicFinished {
            kind: 0,
            kit: 7,
            silence_min: 1000,
            silence_max: 1000,
        });
        let mut slots = ZoneSoundSlots {
            next_music_time: 5.5,
            music_playing: Some(7),
            music_current_kind: 1,
            ..Default::default()
        };
        super::play_lua_music(z, Some(&mut slots), |z| {
            z.lua_music_path = Some(r"Sound\Music\b.mp3".into());
            true
        });
        assert!(z.lua_slot_live(), "the flag is set");
        assert!(
            z.music.is_none(),
            "the fading zone track is detached from the slot"
        );
        assert_eq!(
            z.music_ending.len(),
            1,
            "it keeps fading as a detached stream"
        );
        assert_eq!(
            z.music_ending[0].finished.kit, 7,
            "with the callback it was started under"
        );
        assert!(
            z.music_finished.is_none(),
            "the slot's callback moves with it"
        );
        assert_eq!(z.music_kit, 0, "the pair's kit is forgotten");
        assert_eq!(slots.next_music_time, 5.5, "no deadline is written");
        assert_eq!(slots.music_playing, None);
        assert_eq!(slots.music_current_kind, 13);
    }

    /// A track `PlayMusic` stopped still arms its interval at its end (`0x87b390` -> `0x4c8ab0`).
    #[test]
    fn a_stopped_zone_track_arms_its_installed_callback_s_interval_under_lua_music() {
        use crate::sound::zone_slots::{DAY, SLOT_AREA};
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots {
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA].music = [7, 7];
        slots.slots[SLOT_AREA].silence_min = [2000, 2000];
        slots.slots[SLOT_AREA].silence_max = [2000, 2000];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(
            desired,
            DesiredMusic::Kit {
                kit: 7,
                kind: 0,
                silence_min: 2000,
                silence_max: 2000
            }
        );
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(
            zone.music_finished,
            Some(super::MusicFinished {
                kind: 0,
                kit: 7,
                silence_min: 2000,
                silence_max: 2000
            })
        );

        super::play_lua_music(&mut zone, Some(&mut slots), |z| {
            z.lua_music_path = Some(r"Sound\Music\a.mp3".into());
            true
        });
        assert_eq!(zone.music_kit, 0, "the pair forgets the kit at the stop");
        assert_eq!(slots.music_playing, None);
        assert_eq!(slots.music_current_kind, 13);
        assert_eq!(slots.next_music_time, 0.0, "no deadline at the stop");
        assert!(
            zone.music.is_none(),
            "the fading track is detached from its slot"
        );
        assert_eq!(
            zone.music_ending.len(),
            1,
            "it fades as a detached stream with its installed callback"
        );

        let h = &zone.music_ending[0].handle;
        assert!(mixer::tests::plays_out(&mut manager, h), "the fade ends");
        let now = 10.0;
        super::reap_ended_music(&mut zone, &mut slots, true, now, false);
        assert!(zone.music_ending.is_empty());
        assert_eq!(
            slots.next_music_time,
            now + 2.0,
            "0x4c8ab0 armed the installed track's interval"
        );
        assert_eq!(
            slots.pick_music(true, now + 1.0, false),
            DesiredMusic::Delay,
            "with the Lua flag cleared the selector holds the zone track"
        );
        assert_eq!(
            slots.pick_music(true, now + 3.0, false).kit_id(),
            7,
            "the zone track returns once the interval elapses"
        );
    }

    /// Stop-all-music runs a cut intro's callback (`0x4c9080`), then zeroes the delay (`0x4c93fa`).
    #[test]
    fn stop_all_music_stamps_a_stopped_intro_s_cooldown_before_zeroing_the_delay() {
        use crate::sound::zone_slots::SLOT_AREA_INTRO;
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA_INTRO].music = [11, 11];
        slots.slots[SLOT_AREA_INTRO].silence_min = [5, 5];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(
            desired,
            DesiredMusic::Kit {
                kit: 11,
                kind: 5,
                silence_min: 5,
                silence_max: 0
            }
        );
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        slots.next_music_time = 50.0;
        super::stop_all_music(&mut zone, &mut slots, zcx(10.0));
        assert!(zone.music.is_none(), "the channel stopped in the call");
        assert_eq!(
            slots.intro_next_valid.get(&11).copied(),
            Some(310.0),
            "0x4c9080 stamped now + 60 s per minute"
        );
        assert_eq!(slots.next_music_time, 0.0, "0x4c93fa zeroed the delay");
    }

    /// Stop-all-music runs the next slot's callback too (`0x4c6450`); a detached stream fades on.
    #[test]
    fn stop_all_music_runs_an_ending_intro_s_callback_before_zeroing_the_delay() {
        use crate::sound::zone_slots::{DAY, SLOT_AREA_INTRO};
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots {
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA_INTRO].music = [11, 11];
        slots.slots[SLOT_AREA_INTRO].silence_min = [5, 5];
        let intro = slots.pick_music(true, 0.0, false);
        assert_eq!(intro.kind(), 5);
        super::transition_music(&mut zone, &mut slots, intro, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        let zone_track = DesiredMusic::Kit {
            kit: 9,
            kind: 0,
            silence_min: 0,
            silence_max: 0,
        };
        super::transition_music(&mut zone, &mut slots, zone_track, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert!(
            zone.music_next.is_some(),
            "the intro is the pair's next sound"
        );
        let mut detached = long_stream(&mut manager);
        detached.pause(mixer::fade(super::MUSIC_FADE_OUT_MS));
        zone.music_ending.push(super::EndingMusic {
            handle: detached,
            finished: super::MusicFinished {
                kind: 5,
                kit: 12,
                silence_min: 5,
                silence_max: 0,
            },
            kit_vol: 1.0,
        });
        assert_eq!(
            super::live_streams(&zone),
            3,
            "the current, next and detached streams each hold a voice"
        );
        let now = 10.0;
        super::stop_all_music(&mut zone, &mut slots, zcx(now));
        assert_eq!(
            slots.intro_next_valid.get(&11).copied(),
            Some(now + 300.0),
            "0x4c6450 with the immediate flag stops the next slot too; 0x4c9080 stamped it"
        );
        assert_eq!(slots.next_music_time, 0.0, "0x4c93fa zeroed the delay");
        assert!(zone.music.is_none());
        assert!(zone.music_next.is_none());
        assert_eq!(
            zone.music_ending.len(),
            1,
            "a stream detached earlier is not a pair slot and is left alone"
        );
        assert_eq!(
            slots.intro_next_valid.get(&12),
            None,
            "stop-all-music ran no callback for the detached stream"
        );
        let h = &zone.music_ending[0].handle;
        assert!(pause_fade_ends(&mut manager, h), "its own fade ends later");
        assert_eq!(h.state(), PlaybackState::Paused, "it was not stopped");
        assert_eq!(super::live_streams(&zone), 0, "a paused stream holds none");
        let later = now + 5.0;
        super::reap_ended_music(&mut zone, &mut slots, true, later, false);
        assert!(zone.music_ending.is_empty());
        assert_eq!(
            slots.intro_next_valid.get(&12).copied(),
            Some(later + 300.0),
            "the detached intro's callback runs at its own fade end, after the delay zeroed"
        );
    }

    /// An intro cut by a new kit (`0x4c73a0`) still stamps its cooldown when its fade ends.
    #[test]
    fn an_intro_cut_by_a_transition_stamps_its_cooldown_when_the_fade_ends() {
        use crate::sound::zone_slots::SLOT_AREA_INTRO;
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA_INTRO].music = [11, 11];
        slots.slots[SLOT_AREA_INTRO].silence_min = [5, 5];
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(zone.music_kit, 11);
        let next = DesiredMusic::Kit {
            kit: 9,
            kind: 0,
            silence_min: 0,
            silence_max: 0,
        };
        super::transition_music(&mut zone, &mut slots, next, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(zone.music_kit, 9);
        assert!(
            zone.music_next.is_some(),
            "the intro is the pair's next sound, fading on its channel"
        );
        let h = &zone.music_next.as_ref().unwrap().handle;
        assert!(pause_fade_ends(&mut manager, h), "the intro's fade ends");
        let now = 20.0;
        super::reap_ended_music(&mut zone, &mut slots, true, now, false);
        assert!(zone.music_next.is_none());
        assert_eq!(
            slots.intro_next_valid.get(&11).copied(),
            Some(320.0),
            "the intro's installed callback stamped its cooldown"
        );
        assert_eq!(zone.music_kit, 9, "the new track is untouched");
    }

    /// Leaving the world (`0x4c9bf0`) runs a cut intro's callback before the music delay zeroes.
    #[test]
    fn stop_world_soundscape_runs_the_installed_intro_callback() {
        use crate::sound::zone_slots::SLOT_AREA_INTRO;
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA_INTRO].music = [11, 11];
        slots.slots[SLOT_AREA_INTRO].silence_min = [5, 5];
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        super::stop_world_soundscape(&mut zone, &mut slots, "test", zcx(30.0));
        assert!(zone.music.is_none());
        assert_eq!(slots.intro_next_valid.get(&11).copied(), Some(330.0));
    }

    /// The mute test reads all sound too (`0x4d15b6`): music on with it off stops the streams.
    #[test]
    fn music_on_under_all_sound_off_still_stops_the_streams() {
        let (_device, mut app) = enable_rig();
        set(&mut app, "Sound_EnableAllSound", "0");
        assert!(zone(&app).music.is_some(), "all sound off only mutes");
        set(&mut app, "Sound_EnableMusic", "1");
        assert!(zone(&app).music.is_none());
        assert!(zone(&app).lua_music.is_none());
    }

    /// `Sound_EnableAmbience 0` stops the bed inside the set (`0x4d1584`); the music plays on.
    #[test]
    fn ambience_off_stops_the_bed_inside_the_set() {
        let (_device, mut app) = enable_rig();
        set(&mut app, "Sound_EnableAmbience", "0");
        let z = zone(&app);
        assert!(z.ambience.is_none(), "the bed stopped in the set");
        assert_eq!(z.ambience_kit, 0);
        assert!(z.music.is_some() && z.lua_music.is_some());
    }

    /// The selectors' and `PlayMusic`'s one test (`0x4c88b0`, `0x4c86f0`, `0x4c9142`-`0x4c919c`):
    /// all sound on, the group on and no movie playing.
    #[test]
    fn a_group_is_on_only_with_all_sound_on_and_no_movie() {
        let mut c = crate::sound::SoundConfig::default();
        assert!(c.music_on(false) && c.ambience_on(false));
        assert!(
            !c.music_on(true) && !c.ambience_on(true),
            "a movie mutes both"
        );
        c.music_enabled = false;
        assert!(!c.music_on(false) && c.ambience_on(false));
        c.music_enabled = true;
        c.enabled = false;
        assert!(!c.music_on(false) && !c.ambience_on(false));
    }

    /// A new track fades in over 4.0 s while the pair plays, else over 0.01 s (`0x4c9a8f`).
    #[test]
    fn a_new_zone_track_starts_from_silence_under_the_pair_s_fade_in() {
        use crate::sound::zone_slots::SLOT_AREA;
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA].music = [7, 7];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(desired.kit_id(), 7);
        let mut fades = Vec::new();
        super::transition_music(
            &mut zone,
            &mut slots,
            desired,
            true,
            |zone, kit, fade_in_ms| {
                fades.push(fade_in_ms);
                super::play_music_stream(
                    zone,
                    long_data(),
                    "a.wav",
                    kit,
                    1.0,
                    1.0,
                    fade_in_ms,
                    |data| {
                        let tween = data
                            .settings
                            .fade_in_tween
                            .expect("the stream starts from silence under a fade-in");
                        assert_eq!(tween.duration, Duration::from_millis(fade_in_ms));
                        assert_eq!(
                            data.settings.volume,
                            kira::Value::Fixed(mixer::amp_to_db(1.0)),
                            "the target volume, reached from silence"
                        );
                        manager.play(data).map_err(|e| anyhow::anyhow!("{e}"))
                    },
                )
            },
        );
        assert_eq!(
            fades,
            [super::MUSIC_FADE_IN_IDLE_MS],
            "nothing was playing, so the fade is 0.01 s"
        );

        slots.slots[SLOT_AREA].music = [8, 8];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(desired.kit_id(), 8);
        super::transition_music(
            &mut zone,
            &mut slots,
            desired,
            true,
            |zone, kit, fade_in_ms| {
                fades.push(fade_in_ms);
                super::play_music_stream(
                    zone,
                    long_data(),
                    "b.wav",
                    kit,
                    1.0,
                    1.0,
                    fade_in_ms,
                    |data| {
                        let tween = data
                            .settings
                            .fade_in_tween
                            .expect("the stream starts from silence under a fade-in");
                        assert_eq!(tween.duration, Duration::from_millis(fade_in_ms));
                        manager.play(data).map_err(|e| anyhow::anyhow!("{e}"))
                    },
                )
            },
        );
        assert_eq!(
            fades,
            [super::MUSIC_FADE_IN_IDLE_MS, super::MUSIC_FADE_IN_MS],
            "the playing track makes the next one fade in over 4.0 s"
        );
    }

    /// The pair's next track is detached before the start, its fade kept (`0x4c733f`, `0x87985b`).
    #[test]
    fn a_replaced_next_track_keeps_its_fade_and_is_detached_before_the_start() {
        use crate::sound::zone_slots::SLOT_AREA;
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA].music = [527, 527];
        let playing = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, playing, true, |zone, kit, _| {
            play_stream(&mut manager, zone, kit);
            true
        });
        assert_eq!(zone.music_kit, 527);
        let mut next = long_stream(&mut manager);
        next.pause(mixer::fade(super::MUSIC_FADE_OUT_MS));
        zone.music_next = Some(super::EndingMusic {
            handle: next,
            finished: super::MusicFinished {
                kind: 0,
                kit: 522,
                silence_min: 1000,
                silence_max: 1000,
            },
            kit_vol: 1.0,
        });
        pump(&mut manager, 1000);
        assert_eq!(
            zone.music_next.as_ref().expect("next").handle.state(),
            PlaybackState::Pausing,
            "the next track is mid-fade"
        );
        let desired = DesiredMusic::Kit {
            kit: 600,
            kind: 0,
            silence_min: 0,
            silence_max: 0,
        };
        super::transition_music(&mut zone, &mut slots, desired, true, |_, _, _| false);
        assert!(
            zone.music_next.is_none(),
            "the old next is detached before the start even when the start fails"
        );
        let old_next = zone
            .music_ending
            .iter()
            .position(|e| e.finished.kit == 522)
            .expect("the old next moved to the ending streams");
        assert_eq!(
            zone.music_ending[old_next].handle.state(),
            PlaybackState::Pausing,
            "its fade is still under way"
        );
        let remaining = pump_until_paused(&mut manager, &zone.music_ending[old_next].handle);
        assert_eq!(
            zone.music_ending[old_next].handle.state(),
            PlaybackState::Paused,
            "its pause fade ends"
        );
        assert!(
            remaining < 1000,
            "the fade under way kept its rate instead of restarting over 4.0 s: {remaining} chunks left"
        );
    }

    /// The pair's next bed is detached before the start, its fade kept (`0x4c733f`, `0x87985b`).
    #[test]
    fn a_replaced_next_bed_keeps_its_fade_without_restarting() {
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 20,
            ambience_playing_kit: 20,
            ambience_kit_vol: 0.8,
            ..Default::default()
        };
        let mut next = long_stream(&mut manager);
        next.pause(mixer::fade(super::AMBIENCE_TRANSITION_FADE_MS));
        zone.ambience_next = Some(super::EndingBed {
            handle: next,
            kit: 10,
            kit_vol: 0.5,
            fade_out_ms: super::AMBIENCE_TRANSITION_FADE_MS,
        });
        pump(&mut manager, 1000);
        assert_eq!(
            zone.ambience_next
                .as_ref()
                .expect("next bed")
                .handle
                .state(),
            PlaybackState::Pausing
        );
        let failed = OpenedBed {
            path: "missing.wav".into(),
            kit_vol: 0.5,
            fade_ms: super::AMBIENCE_TRANSITION_FADE_MS,
            stream: Err(anyhow::anyhow!("missing")),
        };
        start_bed(&mut zone, failed, 30, 1.0, |d| {
            manager.play(d).map_err(|e| anyhow::anyhow!("{e}"))
        });
        assert!(
            zone.ambience.is_some(),
            "the failed open keeps the current bed fading in the current slot"
        );
        assert_eq!(zone.ambience_playing_kit, 20);
        assert_eq!(zone.ambience_kit_vol, 0.8);
        assert_eq!(
            zone.ambience_fade_out_ms,
            super::AMBIENCE_TRANSITION_FADE_MS
        );
        assert!(
            zone.ambience_next.is_none(),
            "nothing is left for a swap back"
        );
        assert_eq!(zone.ambience_kit, 20, "the failed kit is retried next tick");
        assert_eq!(
            zone.ambience_ending.len(),
            1,
            "the old next bed is detached before the start"
        );
        assert_eq!(zone.ambience_ending[0].kit, 10);
        let remaining = pump_until_paused(&mut manager, &zone.ambience_ending[0].handle);
        assert_eq!(
            zone.ambience_ending[0].handle.state(),
            PlaybackState::Paused,
            "its pause fade ends"
        );
        assert!(
            remaining < 1200,
            "its fade under way kept its rate instead of restarting over 5.0 s: {remaining} chunks left"
        );
    }

    /// An immediate swap precedes the swap back (`0x4c71a4`): both beds stop, the kit opens fresh.
    #[test]
    fn an_immediate_ambience_swap_stops_both_pair_beds_instead_of_swapping_back() {
        let mut manager = mixer::tests::mock_manager();
        let mut fading = long_stream(&mut manager);
        fading.pause(mixer::fade(super::AMBIENCE_TRANSITION_FADE_MS));
        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 20,
            ambience_playing_kit: 20,
            ambience_kit_vol: 0.8,
            ambience_next: Some(super::EndingBed {
                handle: fading,
                kit: 10,
                kit_vol: 0.5,
                fade_out_ms: super::AMBIENCE_TRANSITION_FADE_MS,
            }),
            ..Default::default()
        };
        assert!(
            !super::ambience_pick_without_open(&mut zone, 10, 10, 0),
            "the immediate arm precedes the swap-back check"
        );
        assert_eq!(
            zone.ambience_playing_kit, 20,
            "the fading bed was not resumed"
        );
        assert_eq!(zone.ambience_next.as_ref().map(|b| b.kit), Some(10));
        let opened = OpenedBed {
            path: "a.wav".into(),
            kit_vol: 0.5,
            fade_ms: 0,
            stream: bed(),
        };
        start_bed(&mut zone, opened, 30, 1.0, |d| {
            assert!(
                d.settings.fade_in_tween.is_none(),
                "the immediate arm plays at full volume"
            );
            manager.play(d).map_err(|e| anyhow::anyhow!("{e}"))
        });
        assert!(
            zone.ambience.is_some(),
            "the new bed plays fresh on the current slot"
        );
        assert_eq!(zone.ambience_playing_kit, 30);
        assert!(zone.ambience_next.is_none(), "no swap-back target is kept");
        assert!(
            zone.ambience_ending.is_empty(),
            "the old next stopped at once, not over 5.0 s"
        );
    }

    /// The playing-kit test (`0x4c995c`) precedes the immediate arm (`0x4c71a4`): the bed plays on.
    #[test]
    fn a_reverted_ambience_pick_leaves_the_playing_bed_alone_when_the_underwater_flag_changes() {
        io_pool();
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 20,
            ambience_playing_kit: 10,
            ambience_kit_vol: 0.5,
            ..Default::default()
        };
        let (release, gate) = mpsc::channel();
        begin_bed_open(
            &mut zone,
            "b.wav".into(),
            0.5,
            5000,
            held(gate, Arc::default()),
        );
        assert!(
            zone.ambience_opening.is_some(),
            "an open for another kit is in flight"
        );
        assert!(
            super::ambience_pick_without_open(&mut zone, 10, 10, 0),
            "the playing kit stays even with fade 0"
        );
        assert_eq!(zone.ambience_kit, 10, "the pick settles on the playing kit");
        assert!(
            zone.ambience_opening.is_none(),
            "the open for the other kit is dropped"
        );
        let playing = zone.ambience.as_ref().expect("the playing bed stays");
        assert_eq!(
            playing.state(),
            PlaybackState::Playing,
            "the playing bed was not stopped"
        );
        assert_eq!(zone.ambience_playing_kit, 10);
        let _ = release.send(());
    }

    /// Kind >= 11 stops only the current bed, over its stored fade or at once when 0 (`0x4c7150`).
    #[test]
    fn a_kind_eleven_ambience_transition_stops_only_the_current_bed_over_its_stored_fade() {
        let mut manager = mixer::tests::mock_manager();
        let mut next = long_stream(&mut manager);
        next.pause(mixer::fade(super::AMBIENCE_TRANSITION_FADE_MS));
        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 20,
            ambience_playing_kit: 20,
            ambience_kit_vol: 0.8,
            ambience_next: Some(super::EndingBed {
                handle: next,
                kit: 10,
                kit_vol: 0.5,
                fade_out_ms: super::AMBIENCE_TRANSITION_FADE_MS,
            }),
            ..Default::default()
        };
        assert_eq!(
            zone.ambience_fade_out_ms, 0,
            "a fresh bed's stored fade-out is properties+0x14 = 0"
        );
        assert!(super::ambience_pick_without_open(&mut zone, 0, 13, 5000));
        assert!(zone.ambience.is_none(), "the current bed is stopped");
        assert!(
            zone.ambience_ending.is_empty(),
            "the fresh bed is cut at once, not paused into a 5.0 s fade"
        );
        assert_eq!(zone.ambience_kit, 0, "the current slot's kit clears");
        assert_eq!(zone.ambience_playing_kit, 0);
        assert_eq!(
            zone.ambience_next.as_ref().map(|b| b.kit),
            Some(10),
            "the next slot is untouched"
        );

        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 10,
            ambience_playing_kit: 10,
            ambience_kit_vol: 0.5,
            ..Default::default()
        };
        // The first bed fades out once and reverts: it carries the stored 5.0 s fade-out.
        super::fade_out_ambience(&mut zone, super::AMBIENCE_TRANSITION_FADE_MS);
        zone.ambience = Some(long_stream(&mut manager));
        zone.ambience_playing_kit = 20;
        zone.ambience_kit = 20;
        zone.ambience_kit_vol = 0.8;
        assert!(super::swap_back_ambience(
            &mut zone,
            10,
            super::AMBIENCE_TRANSITION_FADE_MS
        ));
        assert_eq!(
            zone.ambience_fade_out_ms,
            super::AMBIENCE_TRANSITION_FADE_MS,
            "the resumed bed keeps the stored fade-out from its first fade"
        );
        pump(&mut manager, 1);
        // Kind 14 precedes the immediate arm: the current bed fades and the next keeps fading.
        assert!(super::ambience_pick_without_open(&mut zone, 0, 14, 0));
        assert!(zone.ambience.is_none());
        assert_eq!(zone.ambience_ending.len(), 1, "the current bed fades out");
        assert_eq!(zone.ambience_ending[0].kit, 10);
        pump(&mut manager, 1);
        assert_eq!(
            zone.ambience_ending[0].handle.state(),
            PlaybackState::Pausing,
            "it fades over its stored 5.0 s instead of being cut"
        );
        assert_eq!(
            zone.ambience_next.as_ref().map(|b| b.kit),
            Some(20),
            "the next bed is not stopped by the immediate arm"
        );
        assert_eq!(
            zone.ambience_next
                .as_ref()
                .expect("next bed")
                .handle
                .state(),
            PlaybackState::Pausing
        );
    }

    /// `PlayMusic` detaches the pair's next track without restarting its fade (`0x87985b`).
    #[test]
    fn a_lua_music_stop_leaves_the_pair_s_next_track_s_fade_under_way() {
        use crate::sound::zone_slots::{DAY, SLOT_AREA};
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots {
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA].music = [7, 7];
        slots.slots[SLOT_AREA].silence_min = [2000, 2000];
        slots.slots[SLOT_AREA].silence_max = [2000, 2000];
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            zone.music = Some(long_stream(&mut manager));
            zone.music_kit = kit;
            true
        });
        let mut next = long_stream(&mut manager);
        next.pause(mixer::fade(super::MUSIC_FADE_OUT_MS));
        zone.music_next = Some(super::EndingMusic {
            handle: next,
            finished: super::MusicFinished {
                kind: 0,
                kit: 9,
                silence_min: 2000,
                silence_max: 2000,
            },
            kit_vol: 1.0,
        });
        pump(&mut manager, 1000);
        assert_eq!(
            zone.music_next.as_ref().expect("next").handle.state(),
            PlaybackState::Pausing,
            "the next track is mid-fade"
        );
        super::play_lua_music(&mut zone, Some(&mut slots), |z| {
            z.lua_music_path = Some(r"Sound\Music\a.mp3".into());
            true
        });
        assert!(zone.music_next.is_none(), "the next slot is detached");
        let next_ending = zone
            .music_ending
            .iter()
            .position(|e| e.finished.kit == 9)
            .expect("the next track moved to the ending streams");
        let remaining = pump_until_paused(&mut manager, &zone.music_ending[next_ending].handle);
        assert_eq!(
            zone.music_ending[next_ending].handle.state(),
            PlaybackState::Paused,
            "its pause fade ends"
        );
        assert!(
            remaining < 1000,
            "the fade under way kept its rate instead of restarting over 4.0 s: {remaining} chunks left"
        );
    }

    /// `PlayMusic` leaves a current track already fading on its own fade (`0x4c9282`, `0x879879`).
    #[test]
    fn a_lua_music_stop_leaves_a_fading_current_track_s_fade_under_way() {
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut track = long_stream(&mut manager);
        track.pause(mixer::fade(super::MUSIC_FADE_OUT_MS));
        zone.music = Some(track);
        zone.music_kit = 7;
        zone.music_finished = Some(super::MusicFinished {
            kind: 0,
            kit: 7,
            silence_min: 2000,
            silence_max: 2000,
        });
        pump(&mut manager, 1000);
        assert_eq!(
            zone.music.as_ref().expect("track").state(),
            PlaybackState::Pausing,
            "the track is mid-fade"
        );
        super::play_lua_music(&mut zone, None, |z| {
            z.lua_music_path = Some(r"Sound\Music\a.mp3".into());
            true
        });
        assert!(
            zone.music.is_none(),
            "the fading current is detached from its slot"
        );
        let ending = zone
            .music_ending
            .iter()
            .position(|e| e.finished.kit == 7)
            .expect("it fades on in the ending list");
        let remaining = pump_until_paused(&mut manager, &zone.music_ending[ending].handle);
        assert_eq!(
            zone.music_ending[ending].handle.state(),
            PlaybackState::Paused,
            "its pause fade ends"
        );
        assert!(
            remaining < 1000,
            "the fade under way kept its rate instead of restarting over 4.0 s: {remaining} chunks left"
        );
    }

    /// A failed start keeps the old track current (`0x4c7402`): a pick back lets its fade end.
    #[test]
    fn a_failed_music_start_keeps_the_current_track_fading_through_a_reverted_pick() {
        use crate::sound::zone_slots::{DAY, SLOT_AREA};
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots {
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA].music = [7, 7];
        slots.slots[SLOT_AREA].silence_min = [1000, 1000];
        slots.slots[SLOT_AREA].silence_max = [1000, 1000];
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            zone.music = Some(long_stream(&mut manager));
            zone.music_kit = kit;
            true
        });
        assert_eq!(zone.music_kit, 7);
        let pos = play_until(&mut manager, zone.music.as_ref().expect("track"), 0.25);
        assert!(pos > 0.2, "the first track advanced: {pos}");

        // The pick moves to kit 8, whose start fails.
        slots.slots[SLOT_AREA].music = [8, 8];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(desired.kit_id(), 8);
        super::transition_music(&mut zone, &mut slots, desired, true, |_, kit, _| {
            assert_eq!(kit, 8);
            false
        });
        assert!(
            zone.music.is_some(),
            "the outgoing stream stays the pair's current sound"
        );
        assert_eq!(zone.music_kit, 7, "its kit stays on the slot");
        assert_eq!(slots.music_playing, Some(7));
        assert_eq!(slots.music_current_kind, 0, "its type stays");
        assert_eq!(
            zone.music_finished,
            Some(super::MusicFinished {
                kind: 0,
                kit: 7,
                silence_min: 1000,
                silence_max: 1000
            }),
            "its installed callback stays with it"
        );
        assert!(zone.music_next.is_none());
        assert!(
            zone.music_ending.is_empty(),
            "the fading current is not detached into the ending list"
        );
        let after_fail = zone.music.as_ref().expect("fading track").position();
        assert!(
            after_fail >= pos - 1e-6,
            "it kept playing: {after_fail} after {pos}"
        );
        // Most of the 4.0 s fade has run when the pick reverts.
        pump(&mut manager, 1000);
        assert_eq!(
            zone.music.as_ref().expect("fading track").state(),
            PlaybackState::Pausing,
            "it fades out in the current slot"
        );

        // The pick reverts to 7 while it still fades: the caller's same-kit skip leaves it alone.
        slots.slots[SLOT_AREA].music = [7, 7];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(desired.kit_id(), 7);
        let mut restarted = Vec::new();
        super::transition_music(&mut zone, &mut slots, desired, true, |_, kit, _| {
            restarted.push(kit);
            true
        });
        assert!(
            restarted.is_empty(),
            "the reverting pick opens no fresh stream"
        );
        assert_eq!(
            zone.music.as_ref().map(|h| h.state()),
            Some(PlaybackState::Pausing),
            "it fades on instead of being resumed"
        );
        assert!(zone.music_next.is_none(), "nothing is kept for a swap back");
        assert_eq!(slots.music_playing, Some(7));

        // Its fade ends and 0x4c8ab0 arms the 1000 ms silence interval.
        let remaining = pump_until_paused(&mut manager, zone.music.as_ref().expect("fading track"));
        assert!(
            remaining < 500,
            "the fade under way was not restarted: {remaining} chunks left"
        );
        super::reap_ended_music(&mut zone, &mut slots, true, 10.0, false);
        assert!(zone.music.is_none(), "the ended channel is reaped");
        assert_eq!(zone.music_kit, 0);
        assert_eq!(slots.music_playing, None);
        assert_eq!(slots.next_music_time, 11.0);

        // The selector waits out the interval, then the same track starts fresh.
        assert_eq!(slots.pick_music(true, 10.5, false), DesiredMusic::Delay);
        slots.slots[SLOT_AREA].silence_max = [3000, 3000];
        let desired = slots.pick_music(true, 12.0, false);
        assert_eq!(desired.kit_id(), 7);
        let mut opened = Vec::new();
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            opened.push(kit);
            zone.music = Some(long_stream(&mut manager));
            zone.music_kit = kit;
            true
        });
        assert_eq!(opened, [7], "the track starts again after its silence");
        assert_eq!(
            zone.music_finished,
            Some(super::MusicFinished {
                kind: 0,
                kit: 7,
                silence_min: 1000,
                silence_max: 3000
            })
        );

        // Stop-all-music cuts the fading current and runs its callback before zeroing the delay.
        slots.slots[SLOT_AREA].music = [8, 8];
        let desired = slots.pick_music(true, 12.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |_, _, _| false);
        assert!(zone.music.is_some(), "the track is the fading current");
        slots.slots[SLOT_AREA].music = [7, 7];
        slots.next_music_time = 0.0;
        let before = zone.rng;
        super::stop_all_music(&mut zone, &mut slots, zcx(20.0));
        assert!(
            zone.music.is_none(),
            "stop-all-music cuts the fading current"
        );
        assert!(zone.music_ending.is_empty(), "and detaches it nowhere");
        assert_ne!(
            zone.rng, before,
            "its callback ran and drew the random offset"
        );
        assert_eq!(
            slots.next_music_time, 0.0,
            "0x4c93fa zeroed the delay after the callback"
        );
        assert_eq!(zone.music_kit, 0);
        assert_eq!(slots.music_playing, None);
    }

    /// A failed start keeps the old bed current (`0x4c7402`): a pick back lets its fade end.
    #[test]
    fn a_failed_ambience_start_keeps_the_current_bed_fading_through_a_reverted_pick() {
        let mut manager = mixer::tests::mock_manager();
        let first = long_stream(&mut manager);
        let pos = play_until(&mut manager, &first, 0.25);
        assert!(pos > 0.2, "the first bed advanced: {pos}");
        let mut zone = ZoneAudio {
            ambience: Some(first),
            ambience_kit: 10,
            ambience_playing_kit: 10,
            ambience_kit_vol: 0.5,
            ..Default::default()
        };
        // The pick moves to kit 20, which opens nothing (`0x4c73c5`/`0x4c73cf` -> `0x4c7402`).
        let picked = super::plan_ambience_swap(&mut zone, 20, 1, 5000, || None);
        assert!(picked.is_none(), "nothing opens for the missing bed");
        assert_eq!(
            zone.ambience_playing_kit, 10,
            "the current bed keeps its playing kit"
        );
        assert_eq!(zone.ambience_kit_vol, 0.5);
        assert_eq!(zone.ambience_kit, 10, "the failed kit is retried next tick");
        assert_eq!(
            zone.ambience_fade_out_ms, 5000,
            "0x4c7387 stored the 5.0 s fade-out on the current bed"
        );
        assert!(
            zone.ambience_next.is_none(),
            "the fading bed is not moved to the swap-back slot"
        );
        assert!(zone.ambience_ending.is_empty(), "nothing was detached");
        let pos_after = zone.ambience.as_ref().expect("bed").position();
        assert!(
            pos_after >= pos - 1e-6,
            "it played on from where it was: {pos_after} after {pos}"
        );
        // Most of the 5.0 s fade has run when the pick reverts.
        pump(&mut manager, 1000);
        assert_eq!(
            zone.ambience.as_ref().expect("bed").state(),
            PlaybackState::Pausing,
            "it fades out in the current slot"
        );

        // The pick reverts while the bed still fades: the same-kit skip leaves it (`0x4c995c`).
        zone.ambience_kit = 20;
        let reverted = super::plan_ambience_swap(&mut zone, 10, 1, 5000, || {
            panic!("the caller's same-kit skip opens nothing")
        });
        assert!(reverted.is_none());
        assert_eq!(zone.ambience_kit, 10, "the skip keeps the playing kit");
        assert!(
            zone.ambience_next.is_none(),
            "nothing is a swap-back target"
        );
        assert_eq!(
            zone.ambience.as_ref().map(|h| h.state()),
            Some(PlaybackState::Pausing),
            "the bed keeps fading instead of being resumed"
        );
        assert_eq!(zone.ambience_playing_kit, 10);

        // Its fade ends: the bed is reaped and the selector opens it fresh.
        let remaining = pump_until_paused(&mut manager, zone.ambience.as_ref().expect("bed"));
        assert!(
            remaining < 850,
            "the fade under way was not restarted: {remaining} chunks left"
        );
        assert!(super::reap_stopped_bed(&mut zone));
        assert!(zone.ambience.is_none());
        assert_eq!(zone.ambience_playing_kit, 0);
        assert_eq!(zone.ambience_kit, 0, "the selector picks the bed afresh");
        assert_eq!(zone.ambience_fade_out_ms, 0);
        let reopened =
            super::plan_ambience_swap(&mut zone, 10, 1, 5000, || Some(("fresh.wav".into(), 0.5)));
        assert!(
            reopened.is_some(),
            "the ended bed opens fresh instead of resuming mid-fade"
        );
        assert_eq!(zone.ambience_kit, 10);
        assert!(zone.ambience.is_none(), "the fresh bed is still opening");
        assert!(zone.ambience_next.is_none());
        assert_eq!(
            zone.ambience_fade_out_ms, 0,
            "the new bed carries no stored fade-out"
        );
    }

    /// A start retried every tick never restarts the track's fade: `0x879410` only sets the flags.
    #[test]
    fn a_failing_music_kit_retried_every_tick_lets_the_fading_current_track_s_fade_end() {
        use crate::sound::zone_slots::{DAY, SLOT_AREA};
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let mut slots = ZoneSoundSlots {
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA].music = [7, 7];
        slots.slots[SLOT_AREA].silence_min = [1000, 1000];
        slots.slots[SLOT_AREA].silence_max = [1000, 1000];
        let desired = slots.pick_music(true, 0.0, false);
        super::transition_music(&mut zone, &mut slots, desired, true, |zone, kit, _| {
            zone.music = Some(long_stream(&mut manager));
            zone.music_kit = kit;
            true
        });
        assert_eq!(zone.music_kit, 7);

        // The pick moves to kit 8, whose start fails every tick.
        slots.slots[SLOT_AREA].music = [8, 8];
        let desired = slots.pick_music(true, 0.0, false);
        assert_eq!(desired.kit_id(), 8);
        super::transition_music(&mut zone, &mut slots, desired, true, |_, kit, _| {
            assert_eq!(kit, 8);
            false
        });
        assert!(zone.music.is_some(), "the outgoing track stays current");
        pump(&mut manager, 1);
        assert_eq!(
            zone.music.as_ref().expect("fading track").state(),
            PlaybackState::Pausing,
            "the first failed start begins the 4.0 s fade"
        );

        // Three more failing ticks land 400 chunks apart while it is already fading.
        let mut elapsed = 1;
        for tick in 0..3 {
            pump(&mut manager, 400);
            elapsed += 400;
            assert_eq!(
                zone.music.as_ref().expect("fading track").state(),
                PlaybackState::Pausing,
                "still fading before tick {tick}"
            );
            super::transition_music(&mut zone, &mut slots, desired, true, |_, kit, _| {
                assert_eq!(kit, 8);
                false
            });
            assert_eq!(zone.music_kit, 7, "the failed retry keeps the playing kit");
            assert_eq!(slots.music_playing, Some(7));
            assert!(
                zone.music_ending.is_empty(),
                "the fading current stays the current slot"
            );
        }

        // Its fade ends on the first failure's 4.0 s (~1378 chunks), not on the last retry's.
        let remaining = pump_until_paused(&mut manager, zone.music.as_ref().expect("fading track"));
        let total = elapsed + remaining;
        assert_eq!(
            zone.music.as_ref().expect("fading track").state(),
            PlaybackState::Paused,
            "its pause fade ends"
        );
        assert!(
            total < 1500,
            "the fade ended after {total} chunks (remaining {remaining}), not restarted per retry"
        );
    }

    /// A start retried every tick never restarts the bed's fade: `0x879410` only sets the flags.
    #[test]
    fn a_failing_ambience_kit_retried_every_tick_lets_the_fading_bed_s_fade_end() {
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 10,
            ambience_playing_kit: 10,
            ambience_kit_vol: 0.5,
            ..Default::default()
        };
        assert!(super::plan_ambience_swap(&mut zone, 20, 1, 5000, || None).is_none());
        pump(&mut manager, 1);
        assert_eq!(
            zone.ambience.as_ref().expect("fading bed").state(),
            PlaybackState::Pausing,
            "the first failed open begins the stored 5.0 s fade"
        );

        // Three more failing ticks land 500 chunks apart while it is already fading.
        let mut elapsed = 1;
        for tick in 0..3 {
            pump(&mut manager, 500);
            elapsed += 500;
            assert_eq!(
                zone.ambience.as_ref().expect("fading bed").state(),
                PlaybackState::Pausing,
                "still fading before tick {tick}"
            );
            assert!(super::plan_ambience_swap(&mut zone, 20, 1, 5000, || None).is_none());
            assert_eq!(
                zone.ambience_playing_kit, 10,
                "the failed retry keeps the playing kit"
            );
            assert_eq!(zone.ambience_kit, 10, "the failed kit is retried next tick");
            assert!(
                zone.ambience_ending.is_empty(),
                "the fading bed stays the current slot"
            );
        }

        // Its fade ends on the original 5.0 s budget (~1723 chunks from the first failure).
        let remaining =
            pump_until_paused(&mut manager, zone.ambience.as_ref().expect("fading bed"));
        let total = elapsed + remaining;
        assert_eq!(
            zone.ambience.as_ref().expect("fading bed").state(),
            PlaybackState::Paused,
            "its pause fade ends"
        );
        assert!(
            total < 1900,
            "the fade ended after {total} chunks (remaining {remaining}), not restarted per retry"
        );
    }

    /// Kind >= 11 leaves a track already fading out on its own fade (`0x879410` only sets flags).
    #[test]
    fn a_kind_eleven_music_stop_leaves_a_fading_current_track_s_fade_under_way() {
        for (desired, kind) in [(DesiredMusic::Off, 14), (DesiredMusic::None, 13)] {
            let mut manager = mixer::tests::mock_manager();
            let mut zone = ZoneAudio::default();
            let mut track = long_stream(&mut manager);
            track.pause(mixer::fade(super::MUSIC_FADE_OUT_MS));
            zone.music = Some(track);
            zone.music_kit = 7;
            zone.music_finished = Some(super::MusicFinished {
                kind: 0,
                kit: 7,
                silence_min: 2000,
                silence_max: 2000,
            });
            pump(&mut manager, 1000);
            assert_eq!(
                zone.music.as_ref().expect("track").state(),
                PlaybackState::Pausing,
                "the track is mid-fade"
            );
            let mut slots = ZoneSoundSlots::default();
            super::transition_music(&mut zone, &mut slots, desired, true, |_, _, _| {
                panic!("the kind >= 11 arm starts nothing")
            });
            assert!(zone.music.is_none(), "the fading current leaves its slot");
            assert_eq!(slots.music_current_kind, kind, "the type is the kind");
            assert_eq!(zone.music_kit, 0);
            assert_eq!(slots.music_playing, None);
            let ending = zone
                .music_ending
                .iter()
                .position(|e| e.finished.kit == 7)
                .expect("the fading current moves to the ending streams");
            assert_eq!(
                zone.music_ending[ending].handle.state(),
                PlaybackState::Pausing,
                "it keeps fading over its stored 4.0 s"
            );
            let remaining = pump_until_paused(&mut manager, &zone.music_ending[ending].handle);
            assert_eq!(
                zone.music_ending[ending].handle.state(),
                PlaybackState::Paused,
                "its pause fade ends"
            );
            assert!(
                remaining < 1000,
                "the fade under way kept its rate instead of restarting over 4.0 s: \
                 {remaining} chunks left"
            );
        }
    }

    /// Kind >= 11 leaves a bed already fading out on its stored fade (`0x879410` only sets flags).
    #[test]
    fn a_kind_eleven_ambience_stop_leaves_a_fading_current_bed_s_fade_under_way() {
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 10,
            ambience_playing_kit: 10,
            ambience_kit_vol: 0.5,
            ..Default::default()
        };
        // A failed pick starts the bed's 5.0 s fade and stores 5000 ms on it (`0x4c7387`).
        assert!(super::plan_ambience_swap(&mut zone, 20, 1, 5000, || None).is_none());
        pump(&mut manager, 1001);
        assert_eq!(
            zone.ambience.as_ref().expect("bed").state(),
            PlaybackState::Pausing,
            "the bed is mid-fade"
        );
        assert_eq!(zone.ambience_fade_out_ms, 5000);
        // Ambience off (kind 14 >= 11) stops only the current bed, over its stored fade.
        assert!(super::ambience_pick_without_open(&mut zone, 0, 14, 5000));
        assert!(zone.ambience.is_none(), "the bed leaves its slot");
        assert_eq!(
            zone.ambience_ending.len(),
            1,
            "the bed fades in the ending list"
        );
        assert_eq!(zone.ambience_ending[0].kit, 10);
        let remaining = pump_until_paused(&mut manager, &zone.ambience_ending[0].handle);
        assert_eq!(
            zone.ambience_ending[0].handle.state(),
            PlaybackState::Paused,
            "its pause fade ends"
        );
        assert!(
            remaining < 1000,
            "the fade under way kept its rate instead of restarting over 5.0 s: \
             {remaining} chunks left"
        );
    }

    /// The loading screen's raise (`0x40ab70`) stops no stream; its drop (`0x409550`) cuts the zone
    /// track and the bed (`0x409605`, `0x40960a`), fades the Lua track over 0.5 s and clears its flag
    /// (`0x4c93d1`, `0x4c93dc`). Timed on the mock device's own clock.
    #[test]
    fn the_loading_screen_keeps_the_streams_and_its_drop_stops_them() {
        use crate::loading_screen::LoadingScreen;
        let (mut device, mut app) = enable_rig();
        app.insert_resource(LoadingScreen::test_covering())
            .add_systems(bevy::prelude::PreUpdate, crate::sound::feed_world_hold);
        // 128 frames a block at 22,050 Hz.
        let mut advance = |secs: f64| {
            for _ in 0..(secs * 22_050.0 / 128.0).ceil() as usize {
                device.backend_mut().on_start_processing();
                device.backend_mut().process();
            }
            device.backend_mut().on_start_processing();
            device.main_track().num_sounds()
        };
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(advance(1.0), 3, "every stream plays on under the screen");
        let z = zone(&app);
        for h in [&z.music, &z.ambience, &z.lua_music] {
            assert_eq!(h.as_ref().map(|h| h.state()), Some(PlaybackState::Playing));
        }

        app.insert_resource(LoadingScreen::default());
        app.update();
        let z = zone(&app);
        assert!(z.music.is_none() && z.ambience.is_none() && z.lua_music.is_none());
        assert!(!z.lua_slot_live(), "the Lua flag is clear");
        assert_eq!(
            (z.zone_music, z.ambience_kit, z.area),
            (0, 0, None),
            "the next update is a fresh zone entry"
        );
        assert_eq!(advance(0.4), 1, "the Lua track alone is still fading");
        assert_eq!(advance(0.2), 0, "and is gone after its 0.5 s");
    }

    /// A track ending under the loading screen runs its callback there, once (`0x40a958`).
    #[test]
    fn a_track_that_ends_under_the_loading_screen_runs_its_callback_there_once() {
        let mut manager = mixer::tests::mock_manager();
        let mut out = deviceless_output();
        let config = crate::sound::SoundConfig::default();
        let mut cover = |zone: &mut ZoneAudio, slots: &mut ZoneSoundSlots, cx| {
            super::under_loading_screen(zone, slots, &mut out, &config, cx);
        };
        let finished = |kind, kit| super::MusicFinished {
            kind,
            kit,
            silence_min: 1000,
            silence_max: 1000,
        };
        let mut zone = ZoneAudio {
            music: Some(long_stream(&mut manager)),
            music_kit: 7,
            music_finished: Some(finished(0, 7)),
            ..Default::default()
        };
        zone.music_ending.push(super::EndingMusic {
            handle: long_stream(&mut manager),
            finished: finished(5, 9),
            kit_vol: 1.0,
        });
        let mut slots = ZoneSoundSlots {
            intro_table_len: 10,
            ..Default::default()
        };
        slots.slots[crate::sound::zone_slots::SLOT_AREA].music = [7, 7];
        slots.music_playing = Some(7);
        cover(&mut zone, &mut slots, zcx(5.0));
        assert!(zone.music_finished.is_some(), "both still play");
        assert_eq!(zone.music_ending.len(), 1);

        zone.music.as_mut().unwrap().stop(mixer::snap());
        zone.music_ending[0].handle.stop(mixer::snap());
        pump(&mut manager, 4);
        cover(&mut zone, &mut slots, zcx(10.0));
        assert!(zone.music.is_some(), "nothing replaces the ended track");
        assert_eq!(zone.music_kit, 7, "the pair keeps its kit");
        assert!(zone.music_finished.is_none(), "its callback ran");
        assert!(zone.music_ending.is_empty(), "the intro was released");
        let stamped = slots.intro_next_valid.get(&9).copied();
        assert!(stamped.is_some(), "the intro stamped its cooldown");

        cover(&mut zone, &mut slots, zcx(20.0));
        super::on_screen_drop(&mut zone, &mut slots, zcx(30.0));
        assert_eq!(slots.next_music_time, 0.0, "the drop zeroes the delay last");
        super::reap_ended_music(&mut zone, &mut slots, true, 31.0, false);
        assert_eq!(slots.next_music_time, 0.0, "no callback is left to arm it");
        assert_eq!(slots.intro_next_valid.get(&9).copied(), stamped);
    }

    /// The fade beat pushes sliders and enables to every fading stream (`0x87a402`, `0x878fd0`).
    #[test]
    fn a_fading_stream_follows_the_sliders_and_the_enables() {
        use std::sync::atomic::Ordering;
        type Put = fn(&mut ZoneAudio, StreamingSoundHandle<FromFileError>);
        fn track(mut handle: StreamingSoundHandle<FromFileError>) -> super::EndingMusic {
            handle.pause(mixer::fade(60_000));
            super::EndingMusic {
                handle,
                finished: super::MusicFinished {
                    kind: 0,
                    kit: 7,
                    silence_min: 0,
                    silence_max: 0,
                },
                kit_vol: 0.5,
            }
        }
        fn old_bed(mut handle: StreamingSoundHandle<FromFileError>) -> super::EndingBed {
            handle.pause(mixer::fade(60_000));
            super::EndingBed {
                handle,
                kit: 7,
                kit_vol: 0.5,
                fade_out_ms: 60_000,
            }
        }
        let slots: [(&str, f32, Put); 5] = [
            ("music next", 0.5, |z, h| z.music_next = Some(track(h))),
            ("music ending", 0.5, |z, h| z.music_ending.push(track(h))),
            ("ambience next", 0.5, |z, h| {
                z.ambience_next = Some(old_bed(h))
            }),
            ("ambience ending", 0.5, |z, h| {
                z.ambience_ending.push(old_bed(h))
            }),
            ("Lua ending", 1.0, |z, mut h| {
                h.stop(mixer::fade(60_000));
                z.lua_music_ending.push(h);
            }),
        ];
        for (name, kit_vol, put) in slots {
            let (mut manager, last) = mixer::tests::metered_manager();
            let wav = mixer::tests::pcm16_wav(22_050, 1, 2, 22_050, |_| 8_000);
            let data = mixer::stream_from_bytes(wav)
                .expect("opens")
                .loop_region(..);
            let mut zone = ZoneAudio::default();
            put(&mut zone, manager.play(data).expect("plays"));
            let mut level = |zone: &mut ZoneAudio, config: &crate::sound::SoundConfig| {
                super::feed_streams(zone, config, &Default::default(), 0.0);
                super::feed_lua_streams(zone, config, &Default::default());
                for _ in 0..12 {
                    // 35 ms, past the 15 ms glide; the wait lets the decoder keep ahead.
                    pump(&mut manager, 1);
                    std::thread::sleep(Duration::from_millis(5));
                }
                f32::from_bits(last.load(Ordering::Relaxed)) / (8_000.0 / 32_768.0)
            };
            let mut config = crate::sound::SoundConfig {
                music: 1.0,
                ambience: 1.0,
                ..Default::default()
            };
            let mut heard = 0.0;
            for _ in 0..200 {
                heard = level(&mut zone, &config);
                if heard > 0.0 {
                    break;
                }
            }
            heard = heard.max(level(&mut zone, &config));
            assert!(
                (heard / kit_vol - 1.0).abs() < 0.1,
                "{name}: {heard} at full"
            );
            (config.music, config.ambience) = (0.25, 0.25);
            let quarter = level(&mut zone, &config);
            assert!((quarter / heard - 0.25).abs() < 0.03, "{name}: {quarter}");
            (config.music_enabled, config.ambience_enabled) = (false, false);
            let off = level(&mut zone, &config);
            assert!(off.abs() < 1e-3, "{name}: {off} with its group off");
        }
    }

    /// A new world's load zeroes slot 10 (`0x403bb7`), so the update writes the effect's row again.
    #[test]
    fn a_new_world_load_forgets_the_written_screen_effect() {
        let mut world = bevy::prelude::World::new();
        world.insert_non_send_resource(ZoneAudio {
            screen_effect: Some(1),
            ..Default::default()
        });
        super::clear_for_new_world(&mut world);
        assert_eq!(world.non_send_resource::<ZoneAudio>().screen_effect, None);
    }

    /// A stopped Lua track is kept for its 0.5 s fade (`0x4c8693`) and let go at its end.
    #[test]
    fn a_stopped_lua_track_is_held_until_its_fade_ends() {
        let mut manager = mixer::tests::mock_manager();
        let config = crate::sound::SoundConfig::default();
        let mut zone = ZoneAudio {
            lua_music: Some(long_stream(&mut manager)),
            lua_music_path: Some("a.mp3".into()),
            ..Default::default()
        };
        stop_lua_music(&mut zone);
        assert!(zone.lua_music.is_none() && !zone.lua_slot_live());
        // 344.5 chunks a second.
        pump(&mut manager, 140);
        super::feed_lua_streams(&mut zone, &config, &Default::default());
        assert_eq!(zone.lua_music_ending.len(), 1);
        pump(&mut manager, 50);
        super::feed_lua_streams(&mut zone, &config, &Default::default());
        assert!(zone.lua_music_ending.is_empty());
    }

    /// Leaving the world stops a fading Lua track (`0x87ded0`) on the teardown's own 250 ms.
    #[test]
    fn leaving_the_world_stops_a_fading_lua_track() {
        use std::sync::atomic::Ordering;
        let (mut manager, last) = mixer::tests::metered_manager();
        let wav = mixer::tests::pcm16_wav(22_050, 1, 2, 22_050, |_| 8_000);
        let data = mixer::stream_from_bytes(wav)
            .expect("opens")
            .loop_region(..);
        let mut zone = ZoneAudio {
            lua_music: Some(manager.play(data).expect("plays")),
            ..Default::default()
        };
        let mut level = |chunks: usize| {
            for _ in 0..chunks {
                pump(&mut manager, 1);
                std::thread::sleep(Duration::from_millis(1));
            }
            f32::from_bits(last.load(Ordering::Relaxed)) / (8_000.0 / 32_768.0)
        };
        assert!((0..200).any(|_| level(1) > 0.9), "the track is heard");
        // 344.5 chunks a second: 10 are 29 ms, 100 are 290 ms.
        stop_lua_music(&mut zone);
        let fading = level(10);
        assert!(fading > 0.5, "still fading: {fading}");
        super::drop_lua_music(&mut zone);
        assert!(zone.lua_music_ending.is_empty());
        let after = level(100);
        assert!(after.abs() < 1e-3, "{after} after the teardown's fade");
    }

    /// The sound output with no device, whose starts all fail.
    fn deviceless_output() -> crate::sound::SoundOutput {
        let mut world = bevy::prelude::World::new();
        crate::sound::glue::test_rig(&mut world);
        world.remove_non_send_resource().expect("the output")
    }

    /// A bed picked before the loading screen lands under it, as 12340's own call did (`0x4c73c5`).
    #[test]
    fn a_bed_picked_before_the_loading_screen_lands_under_it() {
        io_pool();
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio {
            ambience: Some(long_stream(&mut manager)),
            ambience_kit: 20,
            ambience_playing_kit: 10,
            ..Default::default()
        };
        begin_bed_open(&mut zone, "b.wav".into(), 0.5, 5000, bed);
        let mut slots = ZoneSoundSlots::default();
        let mut out = deviceless_output();
        let deadline = Instant::now() + Duration::from_secs(60);
        while zone.ambience_opening.is_some() && Instant::now() < deadline {
            let config = crate::sound::SoundConfig::default();
            super::under_loading_screen(&mut zone, &mut slots, &mut out, &config, zcx(1.0));
        }
        assert!(zone.ambience_opening.is_none(), "the open landed");
        pump(&mut manager, 1);
        assert_eq!(
            zone.ambience.as_ref().map(|h| h.state()),
            Some(PlaybackState::Pausing),
            "the outgoing bed fades"
        );
    }

    /// A fade turned around midway takes the time it ran: its rate is constant (`0x87a43c`).
    #[test]
    fn a_pair_fade_turned_around_midway_takes_the_time_it_ran() {
        let mut manager = mixer::tests::mock_manager();
        let mut zone = ZoneAudio::default();
        let opened = OpenedBed {
            path: "a.wav".into(),
            kit_vol: 0.5,
            fade_ms: 5000,
            stream: Ok(long_data()),
        };
        start_bed(&mut zone, opened, 10, 1.0, |d| {
            manager.play(d).map_err(|e| anyhow::anyhow!("{e}"))
        });
        // 344.5 chunks a second.
        pump(&mut manager, 861);
        assert!(super::plan_ambience_swap(&mut zone, 20, 1, 5000, || None).is_none());
        let out = pump_until_paused(&mut manager, zone.ambience.as_ref().expect("the bed"));
        assert!((850..880).contains(&out), "2.5 s out, not 5.0 s: {out}");

        let mut slots = ZoneSoundSlots::default();
        let mut next = long_stream(&mut manager);
        next.pause(mixer::fade(super::MUSIC_FADE_OUT_MS));
        pump(&mut manager, 345);
        zone.music_next = Some(super::EndingMusic {
            handle: next,
            finished: super::MusicFinished {
                kind: 0,
                kit: 7,
                silence_min: 0,
                silence_max: 0,
            },
            kit_vol: 1.0,
        });
        zone.music = Some(long_stream(&mut manager));
        assert!(super::swap_back_music(&mut zone, &mut slots, 7));
        let back = zone.music.as_ref().expect("the returning track");
        let mut chunks = 0;
        while back.state() != PlaybackState::Playing && chunks < 2000 {
            pump(&mut manager, 1);
            chunks += 1;
        }
        assert!(
            (335..360).contains(&chunks),
            "1.0 s back in, not 4.0 s: {chunks}"
        );
    }

    /// The drop stops what the screen covered, never a `PlayMusic` of the frame it drops in or later.
    #[test]
    fn a_play_after_the_loading_screens_drop_is_not_stopped() {
        use crate::loading_screen::LoadingScreen;
        let mut app = bevy::prelude::App::new();
        app.insert_resource(bevy::prelude::Time::<()>::default())
            .init_resource::<crate::sound::SoundConfig>()
            .init_resource::<ZoneSoundSlots>()
            .insert_non_send_resource(ZoneAudio::default())
            .insert_resource(LoadingScreen::test_covering())
            .add_systems(bevy::prelude::PreUpdate, crate::sound::feed_world_hold)
            .add_systems(
                bevy::prelude::Update,
                |mut zone: bevy::prelude::NonSendMut<ZoneAudio>,
                 config: bevy::prelude::Res<crate::sound::SoundConfig>| {
                    if !config.world_hold {
                        play(&mut zone);
                    }
                },
            );
        app.update();
        app.insert_resource(LoadingScreen::default());
        app.update();
        assert!(zone(&app).lua_slot_live(), "the drop's own frame");
        app.update();
        assert!(zone(&app).lua_slot_live(), "and the next");
    }

    /// A rig whose one advanced sound ducks the effects to 0.25 and the music and ambience to 0.5.
    fn ducking_rig() -> crate::sound::test_rig::Rig {
        let hum = benilla_formats::SoundKit {
            advanced_id: 1,
            ..crate::sound::test_rig::kit(1, 50.0)
        };
        let row = benilla_formats::SoundAdvancedRow {
            id: 1,
            duck: [0.25, 0.5, 0.5],
            influence: [30.0, 30.0],
            outer_radius_2d: 1.0,
            ..Default::default()
        };
        let mut rig = crate::sound::test_rig::Rig::with([hum], [row]);
        rig.play(1, Some(bevy::prelude::Vec3::X), Default::default());
        rig.frames(3, 0.1);
        rig
    }

    /// A new world's load drops the advanced sounds and their ducking (`0x40665a`).
    #[test]
    fn a_new_world_load_drops_the_advanced_sounds() {
        let mut rig = ducking_rig();
        assert!(!rig.out().advanced.idle());
        super::clear_for_new_world(&mut rig.world);
        assert!(rig.out().advanced.idle());
    }

    /// A ducking sound lowers the zone's streams by their own group's level (`0x4cb2a9`), and a Lua track by the effects' (`0x4cb2bc`).
    #[test]
    fn a_ducking_sound_lowers_the_streams() {
        use std::sync::atomic::Ordering;
        type Put = fn(&mut ZoneAudio, StreamingSoundHandle<FromFileError>);
        let slots: [(&str, f32, Put); 2] = [
            ("ambience", 0.5, |z, mut handle| {
                handle.pause(mixer::fade(60_000));
                z.ambience_ending.push(super::EndingBed {
                    handle,
                    kit: 7,
                    kit_vol: 1.0,
                    fade_out_ms: 60_000,
                });
            }),
            ("Lua music", 0.25, |z, h| z.lua_music = Some(h)),
        ];
        for (name, ducked, put) in slots {
            let (mut manager, last) = mixer::tests::metered_manager();
            let wav = mixer::tests::pcm16_wav(22_050, 1, 2, 22_050, |_| 8_000);
            let data = mixer::stream_from_bytes(wav).expect("opens");
            let mut zone = ZoneAudio::default();
            let stream = manager.play(data.loop_region(..)).expect("plays");
            put(&mut zone, stream);
            let config = crate::sound::SoundConfig {
                music: 1.0,
                ambience: 1.0,
                ..Default::default()
            };
            let mut level = |advanced: &crate::sound::advanced::AdvancedSounds| {
                super::feed_streams(&mut zone, &config, advanced, 0.0);
                super::feed_lua_streams(&mut zone, &config, advanced);
                for _ in 0..12 {
                    // 35 ms, past the 15 ms glide; the wait lets the decoder keep ahead.
                    pump(&mut manager, 1);
                    std::thread::sleep(Duration::from_millis(5));
                }
                f32::from_bits(last.load(Ordering::Relaxed))
            };
            let mut whole = 0.0;
            for _ in 0..200 {
                whole = level(&Default::default());
                if whole > 0.0 {
                    break;
                }
            }
            whole = whole.max(level(&Default::default()));
            let mut rig = ducking_rig();
            let under = level(&rig.out().advanced) / whole;
            assert!((under - ducked).abs() < 0.03, "{name}: {under}");
        }
    }

    /// A unit's pushed object sound follows it (`0x746ab3`), flat on our own it does not
    /// (`0x746a30`), and another object's stays where it starts, looping or not (`0x5268d3`).
    /// The client's own object sounds are not pushed ones.
    #[test]
    fn a_pushed_object_sound_follows_only_a_unit() {
        let source = World::new().spawn_empty().id();
        let play = |pushed, own, unit, looping| {
            let m = ServerSoundMessage {
                kind: ServerSoundKind::ObjectSound { pushed },
                sound_id: 1,
                source: Some(source),
            };
            let extras = server_sound_extras(&m, own, unit, true);
            let (pos, _) = placement(extras.own, true, Some(Vec3::X));
            let follow = extras.follow;
            (pos, follow.attach(pos, extras.source, looping, None))
        };
        let at = Some(Vec3::X);
        assert_eq!(play(true, false, true, false), (at, Some(source)));
        assert_eq!(play(true, true, true, false), (None, None));
        assert_eq!(play(true, false, false, false), (at, None));
        assert_eq!(play(true, false, false, true), (at, None));
        assert_eq!(play(false, false, true, false), (at, None));
    }
}

#[cfg(test)]
mod own_unit_tests {
    use super::*;

    /// An object sound pushed on the active mover is our own unit's (`0x746a0e`); a plain sound at it
    /// is not.
    #[test]
    fn the_active_movers_object_sound_has_no_position() {
        const SPLASH: u32 = 1096;
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, case, own, _) in super::super::OWN_CASES {
            for (push, heard) in [
                (ServerSoundKind::ObjectSound { pushed: true }, own),
                (ServerSoundKind::Sound2d, false),
            ] {
                let mut world = World::new();
                let chain = benilla_formats::open_chain(&data).expect("open chain");
                super::super::deviceless_rig(&mut world, chain);
                world.init_resource::<ZoneSoundSlots>();
                world.init_resource::<Messages<ServerSoundMessage>>();
                let unit = world.spawn(Transform::default()).id();
                super::super::stand_off(&mut world, unit, case);
                world.write_message(ServerSoundMessage {
                    kind: push,
                    sound_id: SPLASH,
                    source: Some(unit),
                });
                world.run_system_once(server_sounds).unwrap();
                let got = world.resource::<SoundKits>().opened(SPLASH);
                assert_eq!(got, heard, "object {heard}, {kind:?} {case:?}");
            }
        }
    }
}
