//! Zone music and ambience: the area-driven schedulers over the kit player.
//!
//! The zone update's sound state (`0x78e9a0` at `0x78f15b`: each effective id from the step
//! sample's inside verdict and exact group and whole-WMO `WMOAreaTable` rows, outdoors the leaf
//! `AreaTable` row then its zone) → `ZoneMusic`/`SoundAmbience`/`ZoneIntroMusicTable` →
//! SoundEntries kits → streamed MP3/WAV.
//!
//! Music: same-zone tracks are spaced by a random per-phase silence interval. A zone-music change
//! or world entry arms the next start to −1, so the incoming track opens that tick at full volume:
//! no fade-in primitive is called on a music slot. A start that plays nothing (no kit, a file
//! missing from the archive, a failed open) leaves that deadline armed, so every tick retries with
//! a fresh weighted pick: a missing file costs a tick, not the zone.
//!
//! Server-pushed music (`SMSG_PLAY_MUSIC`) takes the same slot. The server re-pushes an event track
//! to loop it (the Darkmoon Faire every 5 s, vmangos `go_scripts.cpp:318`), so a push for the kit
//! already playing is a no-op, the reference's early-out. Any other push takes the slot as a
//! zone-music change does; the reference's handler is untraced.
//!
//! Ambience: an area, interior, day/night or ghost change crossfades over 5.0 s; submerge/emerge is
//! instant. Day is 05:30 ≤ t < 21:00 on the server-synced clock, a hard step with no fade. The bed
//! is a looping stream read from the archive as it plays, opened on the IO pool so the frame that
//! changes it reads and decodes nothing.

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
use benilla_world::lighting::GameClock;

use super::kit::{play_kit_ext, KitRef, Latch, PlayExtras, SoundCategory, SoundKits, Volume};
use super::mixer::{self, StreamingSoundHandle};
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

/// The underwater ambience kit `0x4c8630` writes into slot 9.
const UNDERWATER_BED: u32 = 4209;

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

/// Slot-10 zone-sound override from `ScreenEffect.dbc` (`0x4f7020` -> `0x4c8fa0`):
/// `(ambience_kit, zone_music_row)`.
/// - `ambience_kit`: `Some(kit)` (including `Some(0)` silence) when `SoundAmbienceID` resolves
///   in `SoundAmbience.dbc`; `None` otherwise so lower slots (underwater, weather, area) run.
/// - `zone_music_row`: `ZoneMusicID` when it resolves in `ZoneMusic.dbc`; `0` otherwise.
fn screen_effect_sound_override(
    effects: Option<&benilla_formats::ScreenEffectCatalog>,
    areas: &AreaSoundCatalog,
    effect_id: u32,
    phase: usize,
) -> (Option<u32>, u32) {
    let Some(row) = effects.and_then(|e| e.get(effect_id)) else {
        return (None, 0);
    };
    let ambience = (row.sound_ambience_id != 0)
        .then(|| {
            areas
                .ambience_row(row.sound_ambience_id)
                .map(|a| a.kits[phase])
        })
        .flatten();
    let music = if row.zone_music_id != 0 && areas.zone_music(row.zone_music_id).is_some() {
        row.zone_music_id
    } else {
        0
    };
    (ambience, music)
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

fn phase(clock: &GameClock) -> usize {
    if (330..1260).contains(&clock.minute) {
        0
    } else {
        1
    }
}

/// The selector's two forced ambience beds ahead of weather and zone (`0x4c86f0`): slot 10's
/// `ScreenEffect` ambience (`0x4c8fa0` -> `0x4c8c90`), else slot 9's underwater bed (`0x4c8630`).
fn forced_bed(override_ambience: Option<u32>, submerged: bool) -> Option<u32> {
    if let Some(kit) = override_ambience {
        Some(kit)
    } else if submerged {
        Some(UNDERWATER_BED)
    } else {
        None
    }
}

/// The outgoing music fade, the only fade on the music slot: 4.0 s (`0x40800000 = 4.0f`).
const MUSIC_FADE_OUT_MS: u64 = 4000;

/// The Lua `PlayMusic` slot's base volume, set with no fade under the MusicVolume slider (the glue
/// theme uses 0.8).
const LUA_MUSIC_VOLUME: f32 = 1.0;

/// The Lua slot's stop fade, 0.5 s (`0x4c8680`, `0x4c93bd`).
const LUA_MUSIC_STOP_FADE_MS: u64 = 500;

/// The ambience crossfade, both legs (out over `0x40a00000 = 5.0f`, in over `5.0f` to the kit
/// volume); submerge/emerge is instant instead.
const AMBIENCE_TRANSITION_FADE_MS: u64 = 5000;

/// The linear fade-in of a new ambience bed, driven per frame because the per-frame volume feed
/// would override a handle-level ramp.
#[derive(Clone, Copy)]
struct FadeIn {
    start: f64,
    dur: f64,
}

impl FadeIn {
    fn new(start: f64, dur_ms: u64) -> Self {
        Self {
            start,
            dur: dur_ms as f64 / 1000.0,
        }
    }

    /// Gain in `[0, 1]` at `now`, holding at 1 once complete.
    fn gain(&self, now: f64) -> f32 {
        if self.dur <= 0.0 {
            return 1.0;
        }
        (((now - self.start) / self.dur) as f32).clamp(0.0, 1.0)
    }
}

/// The active fade-in gain for a slot, clearing the envelope once it reaches full.
fn fade_in_gain(fade: &mut Option<FadeIn>, now: f64) -> f32 {
    match fade {
        Some(f) => {
            let g = f.gain(now);
            if g >= 1.0 {
                *fade = None;
            }
            g
        }
        None => 1.0,
    }
}

/// Scheduler state and the held stream handles; non-Send, as the handles are not `Sync`.
pub(super) struct ZoneAudio {
    /// The `ZoneMusic` row currently scheduled (0 = none).
    zone_music: u32,
    /// The last slot-10 `ScreenEffect` `ZoneMusic` override acted on (0 = none).
    override_music: u32,
    /// Whether `zone_music` comes from slot 10 (`ScreenEffect`): no silence delay between plays
    /// (`0x4c87d0`, `0x4c9910`).
    music_is_override: bool,
    /// The music slot: a zone track, an intro, or a server-pushed event track.
    music: Option<StreamingSoundHandle<kira::sound::FromFileError>>,
    music_watch: mixer::StreamWatch,
    /// The SoundEntries kit on the music slot (0 = none), what a repeat `SMSG_PLAY_MUSIC` is
    /// compared against.
    music_kit: u32,
    music_kit_vol: f32,
    /// The Lua `PlayMusic` slot, as in the reference: a second music stream beside the zone
    /// track's, driven only by `PlayMusic`/`StopMusic`.
    lua_music: Option<StreamingSoundHandle<kira::sound::FromFileError>>,
    /// The file on that slot, kept to reopen it at its natural end: the reference opens it with
    /// `SetLoopCount(-1)`, where this slot restarts it.
    lua_music_path: Option<String>,
    lua_music_watch: mixer::StreamWatch,
    /// When the next zone track starts (`Time::elapsed_secs_f64`); `None` while one plays or the
    /// zone has no music. A due start that plays nothing leaves it set, so the next frame retries.
    next_track_at: Option<f64>,
    /// Music paths already warned about, so a retry every frame reports a bad file once.
    unplayable: std::collections::HashSet<String>,
    /// The camera shot last stopped for, as [`SoundConfig::cinematic_shot`]; a new one runs
    /// stop-all-music. No teardown resets it: a restart or a cover must not replay the stop, and
    /// every run's key is new.
    cinematic_shot: Option<(u64, usize)>,
    /// The looping ambience kit last asked for (0 = none): the bed playing, or the one opening.
    ambience_kit: u32,
    /// The bed playing and its base volume.
    ambience: Option<StreamingSoundHandle<FromFileError>>,
    ambience_kit_vol: f32,
    /// The incoming leg of an ambience crossfade, while the new bed ramps up.
    ambience_fade_in: Option<FadeIn>,
    /// The next bed, opening off the main thread; the playing one holds until it lands.
    ambience_opening: Option<OpeningBed>,
    /// The playing bed's starvation meter: it reads from the archive as it plays.
    ambience_watch: mixer::StreamWatch,
    /// Intro row id to last-played time (secs), against `MinDelayMinutes`.
    intro_last: std::collections::HashMap<u32, f64>,
    area: Option<u32>,
    /// The last sound state the zone step resolved (`0x78e9a0` at `0x78f15b`).
    step: crate::area::ZoneSoundState,
    /// Last submersion state; a flip makes the ambience swap instant.
    was_underwater: bool,
    rng: u32,
}

impl Default for ZoneAudio {
    fn default() -> Self {
        Self {
            zone_music: 0,
            override_music: 0,
            music_is_override: false,
            music: None,
            music_watch: mixer::StreamWatch::new("zone music"),
            music_kit: 0,
            music_kit_vol: 1.0,
            lua_music: None,
            lua_music_path: None,
            lua_music_watch: mixer::StreamWatch::new("Lua music"),
            next_track_at: None,
            unplayable: std::collections::HashSet::new(),
            cinematic_shot: None,
            ambience_kit: 0,
            ambience: None,
            ambience_kit_vol: 1.0,
            ambience_fade_in: None,
            ambience_opening: None,
            ambience_watch: mixer::StreamWatch::new("ambience"),
            intro_last: std::collections::HashMap::new(),
            area: None,
            step: crate::area::ZoneSoundState::default(),
            was_underwater: false,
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

    /// Uniform silence interval (ms) in `[min, max]` for the phase.
    fn silence_ms(&mut self, min: u32, max: u32) -> u32 {
        if max > min {
            min + self.rand() % (max - min + 1)
        } else {
            min
        }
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
}

/// The per-frame scheduler: area and phase changes, the silence timer, the next track, and the
/// stream volumes.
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
    weather: Res<super::weather::WeatherAmbience>,
    screen_effect: ScreenEffectInput,
    movie: Option<Res<crate::ui_movie::MoviePlaying>>,
    ids: Option<Res<crate::area::ZoneIds>>,
    sound: Option<Res<crate::area::ZoneSoundState>>,
) {
    let (Some(areas), Some(mut kits), Some(assets)) = (areas, kits, assets) else {
        return;
    };
    let now = time.elapsed_secs_f64();
    let phase = phase(&clock);
    let zone = &mut *zone;
    let in_movie = movie.as_deref().is_some_and(|m| m.is_playing());
    let music_on = config.music_on(in_movie);

    // Each camera shot's music stop; ambience is untouched. Ahead of the cover's hold arm, which
    // returns, so the stop is not deferred to the reveal.
    apply_cinematic_shot(zone, config.cinematic_shot, now);

    // The loading screen's raise (`0x40ab70`) stops no sound: what plays runs on under it, its
    // fades with it, until the drop ([`stop_at_screen_drop`]). Nothing new starts here.
    if config.world_hold {
        feed_streams(zone, &config, now, f64::from(real.delta_secs()));
        return;
    }

    let effect_id = screen_effect.active_id();
    let (override_ambience, override_music) = screen_effect_sound_override(
        screen_effect.effects.as_deref().map(|e| &e.0),
        &areas.0,
        effect_id,
        phase,
    );

    // ---- area, interior, or ScreenEffect music change (slot 10 > WMO > terrain chain) ----
    // The area is the one the zone update resolved at its step (`ZoneIds.area`, `0x78f020`), and
    // the sound state is what `0x78e9a0` wrote there (`0x78f15b`), never the per-frame world state.
    let area = ids.as_deref().and_then(crate::area::ZoneIds::sound_area);
    let step = sound.as_deref().copied().unwrap_or_default();
    if area != zone.area || step != zone.step || override_music != zone.override_music {
        zone.area = area;
        zone.step = step;
        zone.override_music = override_music;
        let (music_row, intro, is_override) = if override_music != 0 {
            (override_music, None, true)
        } else {
            // `0x78e9a0` passes the effective `ZoneMusic` and `ZoneIntroMusicTable` ids to
            // `0x4c8d80` and `0x4c8cf0`; the intro row resolves by that id.
            let intro = areas.0.intro(step.intro_sound);
            (step.zone_music, intro, false)
        };

        zone.music_is_override = is_override;
        if music_row != zone.zone_music {
            zone.zone_music = music_row;
            // The fade finishes on the audio thread after the handle drops.
            if let Some(mut h) = zone.music.take() {
                h.stop(mixer::fade(MUSIC_FADE_OUT_MS));
            }
            let kit = zone_music_row(&areas.0, music_row).map(|m| m.sounds[phase]);
            begin_zone_music(zone, intro, kit, now, |zone, kit| {
                music_on && start_music_stream(zone, &mut out, &mut kits, &assets, &config, kit)
            });
        } else if is_override && zone.music.is_none() && music_row != 0 {
            // Slot 10 (`0x4c87d0`) has no silence delay, so entering an override whose row matches
            // the zone's cancels any pending silence interval (`0x4c8d80`).
            zone.next_track_at = Some(now);
        }
    }

    // ---- ambience: the reference's selector (`0x4c86f0`) ranks slot 10 ScreenEffect > slot 9
    // submerged > slot 8 weather > interior/zone day/night; non-submersion swaps crossfade over
    // 5.0 s ----
    reap_stopped_bed(zone);
    // The selector picks nothing while ambience is off (`0x4c86f0`), so the bed fades out.
    let desired = if !config.ambience_on(in_movie) {
        0
    } else if let Some(bed) = forced_bed(override_ambience, world.submersion().is_water()) {
        bed
    } else if weather.0 != 0 && !step.inside {
        // Slot 8 is skipped while the zone step's inside flag is set (`0x4c87a4` reads
        // `0xb4aa94`, written by `0x78e9a0` at `0x4c8600`), and the swap crossfades.
        weather.0
    } else {
        // `0x78e9a0` passes the effective `SoundAmbience` id to `0x4c8c90`.
        areas
            .0
            .ambience_row(step.ambience)
            .map(|a| a.kits[phase])
            .unwrap_or(0)
    };
    if desired != zone.ambience_kit {
        // Submerge/emerge takes the reference's no-fade branch.
        let fade_ms = if world.submersion().is_water() != zone.was_underwater {
            0
        } else {
            AMBIENCE_TRANSITION_FADE_MS
        };
        swap_ambience(zone, &out, &mut kits, &assets, desired, fade_ms);
    }
    zone.was_underwater = world.submersion().is_water();
    land_ambience(zone, &mut out, &config, now);

    // ---- music transport ---- Reap a finished track and schedule the next after a silence
    // interval (or immediately for slot-10 ScreenEffect overrides, `0x4c87d0`/`0x4c9910`).
    if let Some(h) = &zone.music {
        if h.state() == kira::sound::PlaybackState::Stopped {
            zone.music = None;
            let zm = zone.zone_music;
            zone.next_track_at = if zone.music_is_override {
                (zm != 0).then_some(now)
            } else {
                next_track_time(zone, &areas.0, zm, phase, now, config.zone_music_no_delay)
            };
        }
    }
    // The deadline passed: start the next track. Under the Lua flag the reference's update bails
    // before the music transition (`0x4c9a16`), and under a cinematic it skips it (`0x4c9a5d`); here
    // the start is refused at the slot and the deadline stays armed, so the track starts once the
    // flag clears or the cinematic ends, the same outcome.
    if zone.next_track_at.is_some_and(|t| now >= t) && zone.music.is_none() {
        let kit = zone_music_row(&areas.0, zone.zone_music).map(|m| m.sounds[phase]);
        pump_zone_music(zone, kit, |zone, kit| {
            music_on && start_music_stream(zone, &mut out, &mut kits, &assets, &config, kit)
        });
    }
    // With music off the selector picks nothing (`0x4c88b0`) and the update moves the slot to
    // silence with its own 4.0 s fade (`0x4c9910`), unless a Lua track holds it; the track's end
    // leaves the next start due at once.
    if !music_on && !zone.lua_slot_live() {
        if let Some(mut h) = zone.music.take() {
            h.stop(mixer::fade(MUSIC_FADE_OUT_MS));
            info!("zone music: faded out, music is off");
            zone.music_watch.reset();
            zone.music_kit = 0;
            zone.next_track_at = Some(now);
        }
    }

    feed_streams(zone, &config, now, f64::from(real.delta_secs()));
}

/// The playing streams' frame: the volumes (sliders are live), the bed's fade-in and the watches.
fn feed_streams(zone: &mut ZoneAudio, config: &SoundConfig, now: f64, real_dt: f64) {
    if let Some(h) = &mut zone.music {
        h.set_volume(
            mixer::amp_to_db(config.category_amp(SoundCategory::Music) * zone.music_kit_vol),
            mixer::glide(),
        );
    }
    // A track fading out on a dropped handle is not watched.
    if let Some(h) = &zone.music {
        zone.music_watch.feed(h, real_dt);
    }
    // The incoming leg of the ambience crossfade.
    let ambience_gain = fade_in_gain(&mut zone.ambience_fade_in, now);
    if let Some(h) = &mut zone.ambience {
        h.set_volume(
            mixer::amp_to_db(
                config.category_amp(SoundCategory::Ambience)
                    * zone.ambience_kit_vol
                    * ambience_gain,
            ),
            mixer::glide(),
        );
    }
    if let Some(h) = &zone.ambience {
        zone.ambience_watch.feed(h, real_dt);
    }
}

/// Each camera shot's start runs stop-all-music (`0x52648a` in `0x526370`, reached for the first
/// shot at `0x527ff4` and for each next one at `0x52359f`), so a Lua track started mid-cinematic
/// is stopped and its flag cleared at the next shot. The end writes no music deadline: the start
/// stop-all-music left due fires once the cinematic flag stops refusing it (`0x4c9a5d`).
fn apply_cinematic_shot(zone: &mut ZoneAudio, shot: Option<(u64, usize)>, now: f64) {
    if shot == zone.cinematic_shot {
        return;
    }
    zone.cinematic_shot = shot;
    if shot.is_some() {
        stop_all_music(zone, now);
        info!("music: stopped for a cinematic shot");
    }
}

fn zone_music_row(cat: &AreaSoundCatalog, _id: u32) -> Option<&benilla_formats::ZoneMusicEntry> {
    cat.zone_music(_id)
}

/// When the next track starts after this one ends, as the reference schedules it: `now` plus the
/// row's random per-phase silence interval, or `now` under `SoundZoneMusicNoDelay`. That CVar
/// removes only the same-zone gap; a zone change is immediate either way. Its
/// `== 0 → now + 6000 ms` arm is not a cold start: world entry never reaches this function.
fn next_track_time(
    zone: &mut ZoneAudio,
    cat: &AreaSoundCatalog,
    music_row: u32,
    phase: usize,
    now: f64,
    no_delay: bool,
) -> Option<f64> {
    if music_row == 0 {
        return None;
    }
    if no_delay {
        return Some(now);
    }
    let interval =
        zone_music_row(cat, music_row).map(|m| (m.silence_min[phase], m.silence_max[phase]));
    Some(match interval {
        Some((min, max)) => now + zone.silence_ms(min, max) as f64 / 1000.0,
        None => now + 6.0,
    })
}

/// Whether the music slot is already running `kit_id`, the reference's early-out. A `Stopped`
/// handle not yet reaped does not hold the slot.
fn slot_holds(music_kit: u32, kit_id: u32, slot: Option<kira::sound::PlaybackState>) -> bool {
    music_kit == kit_id && slot.is_some_and(|s| s != kira::sound::PlaybackState::Stopped)
}

/// A zone-music change's start: the intro if off cooldown, else the zone track now, on a change and
/// on world entry alike; the silence interval is same-zone spacing only. `kit` is the row's kit for
/// the phase, `None` with no row. A start that plays nothing leaves the pump armed for the next
/// frame, which is also how a phase with no kit waits for the other one.
fn begin_zone_music(
    zone: &mut ZoneAudio,
    intro: Option<&benilla_formats::ZoneIntroEntry>,
    kit: Option<u32>,
    now: f64,
    mut start: impl FnMut(&mut ZoneAudio, u32) -> bool,
) {
    zone.next_track_at = None;
    if let Some(intro) = intro {
        let ok_at = zone
            .intro_last
            .get(&intro.id)
            .map(|t| t + intro.min_delay_minutes as f64 * 60.0);
        if ok_at.is_none_or(|t| now >= t) && intro.sound_id != 0 && start(zone, intro.sound_id) {
            zone.intro_last.insert(intro.id, now);
            return;
        }
    }
    let Some(kit) = kit else {
        return;
    };
    if kit == 0 || !start(zone, kit) {
        zone.next_track_at = Some(now);
    }
}

/// The due start: the row's kit for the phase (`None` with no row) with a fresh weighted pick per
/// attempt. The deadline is spent only by a stream that opened; a missing file, no kit or a refused
/// slot leaves it armed.
fn pump_zone_music(
    zone: &mut ZoneAudio,
    kit: Option<u32>,
    mut start: impl FnMut(&mut ZoneAudio, u32) -> bool,
) {
    match kit {
        None => zone.next_track_at = None,
        Some(0) => {}
        Some(kit) => {
            if start(zone, kit) {
                zone.next_track_at = None;
            }
        }
    }
}

/// Whether `path` is newly unplayable: the reference retries a bad pick silently every tick, so
/// the log hears of each path once.
fn first_unplayable(zone: &mut ZoneAudio, path: &str) -> bool {
    zone.unplayable.insert(path.to_owned())
}

/// Open a music kit on the music slot at full volume, replacing what is there; whether a stream
/// started.
fn start_music_stream(
    zone: &mut ZoneAudio,
    out: &mut SoundOutput,
    kits: &mut SoundKits,
    assets: &WorldAssets,
    config: &SoundConfig,
    kit_id: u32,
) -> bool {
    // No zone track starts while a cinematic is in progress (`0x4c9a5d` reads `0xbd07fc`).
    // Refusing here also keeps an intro from being stamped as played.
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
    let start_amp = config.category_amp(SoundCategory::Music) * kit_vol;
    match mixer_ref.play_stream(data.volume(mixer::amp_to_db(start_amp))) {
        Ok(h) => {
            info!("zone music: {path}");
            // One stream per slot: a dropped kira handle keeps playing, so the old one fades.
            if let Some(mut outgoing) = zone.music.replace(h) {
                outgoing.stop(mixer::fade(MUSIC_FADE_OUT_MS));
            }
            zone.music_kit = kit_id;
            zone.music_kit_vol = kit_vol;
            true
        }
        Err(e) => {
            if first_unplayable(zone, &path) {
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
fn play_lua_music(zone: &mut ZoneAudio, open: impl FnOnce(&mut ZoneAudio) -> bool) {
    if let Some(mut h) = zone.lua_music.take() {
        h.stop(mixer::declick());
        info!("Lua music: replaced");
    }
    zone.lua_music_watch.reset();
    if open(zone) {
        stop_zone_pair_under_lua(zone);
    }
}

/// The play's zone pair stop (`0x4c9282` -> `0x4c6450`): not immediate and with no fade of its own
/// (`-1.0` at `0x9e2ef4`), so the track fades over its stored 4.0 s; the slot's kit is forgotten
/// (`0x4c64a6`). The handle stays on the slot so its end is reaped like any track's, which arms
/// the silence interval.
fn stop_zone_pair_under_lua(zone: &mut ZoneAudio) {
    if let Some(h) = zone.music.as_mut() {
        h.stop(mixer::fade(MUSIC_FADE_OUT_MS));
        info!("zone music: faded out under a Lua PlayMusic");
    }
    zone.music_kit = 0;
}

/// `StopMusic` (`0x985a10` -> `0x4c8680`): the Lua slot fades over 0.5 s (`0x4c8693`) and the
/// flag clears (`0x4c869b`); the zone pump's clock is not touched, so zone music returns when its
/// own silence interval runs out (`0x4c9a16` falls through to the transition).
fn stop_lua_music(zone: &mut ZoneAudio) {
    if let Some(mut h) = zone.lua_music.take() {
        h.stop(mixer::fade(LUA_MUSIC_STOP_FADE_MS));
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
    let start_amp = config.category_amp(SoundCategory::Music) * LUA_MUSIC_VOLUME;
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

/// Drop the Lua stream on a teardown: a short declick and no schedule rearm. Idempotent.
fn drop_lua_music(zone: &mut ZoneAudio) {
    if let Some(mut h) = zone.lua_music.take() {
        h.stop(mixer::fade(250));
    }
    zone.lua_music_path = None;
    zone.lua_music_watch.reset();
}

/// Stop-all-music (`0x4c93b0`), reached from the music enable (`0x4d15e4`), a cinematic's start
/// (`0x52648a`) and the loading screen's drop (`0x409605`): the zone slot goes at once (`0x4c93b8`,
/// immediate), its kit is forgotten and the next start is due now; the Lua slot fades over 0.5 s
/// and its flag clears (`0x4c93d1`, `0x4c93dc`). The zone's own music row survives, so music coming
/// back starts it at once.
fn stop_all_music(zone: &mut ZoneAudio, now: f64) {
    if let Some(mut h) = zone.music.take() {
        h.stop(mixer::declick());
        info!("zone music: stopped");
    }
    zone.music_watch.reset();
    zone.music_kit = 0;
    zone.music_kit_vol = 1.0;
    zone.next_track_at = Some(now);
    stop_lua_music(zone);
}

/// The ambience stop (`0x4c85f0`), reached from the ambience enable (`0x4d1584`) and the loading
/// screen's drop (`0x40960a`): the bed goes at once and its kit is forgotten, so the selector opens
/// it afresh.
fn stop_zone_ambience(zone: &mut ZoneAudio) {
    if let Some(mut h) = zone.ambience.take() {
        h.stop(mixer::declick());
        info!("ambience: stopped");
    }
    zone.ambience_opening = None;
    zone.ambience_watch.reset();
    zone.ambience_kit = 0;
    zone.ambience_kit_vol = 1.0;
    zone.ambience_fade_in = None;
}

/// The loading screen's drop (`0x409550`) stops all music (`0x409605`) and the ambience
/// (`0x40960a`); the scheduler goes cold, so the next update is a fresh zone entry.
pub(super) fn stop_at_screen_drop(zone: &mut ZoneAudio, now: f64) {
    stop_all_music(zone, now);
    stop_zone_ambience(zone);
    stop_world_soundscape(zone, "loading screen down");
}

/// The music and ambience enables' callbacks, inside the set (`0x7668ec`): a write that leaves the
/// group muted (all sound off, the group off or a movie playing) stops its streams before the set
/// returns (`0x4d15e2`, `0x4d1582`).
pub(super) fn on_enable_cvar(
    ev: On<crate::cvars::CvarChanged>,
    zone: Option<NonSendMut<ZoneAudio>>,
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
        stop_all_music(&mut zone, time.elapsed_secs_f64());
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
    fade_ms: u64,
) {
    if kit_id == zone.ambience_kit {
        return;
    }
    zone.ambience_kit = kit_id;
    zone.ambience_opening = None;
    let pick = if kit_id != 0 && out.mixer.is_some() {
        kits.pick_stream(kit_id)
    } else {
        None
    };
    let Some((path, kit_vol)) = pick else {
        // Nothing opens, so the old bed goes now: the reference's fade-out precedes its open.
        fade_out_ambience(zone, fade_ms);
        return;
    };
    let chain = assets.chain.clone();
    let open_path = path.clone();
    begin_bed_open(zone, path, kit_vol, fade_ms, move || {
        open_bed(&chain, &open_path)
    });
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

/// The frame the next bed's open lands: the old bed fades out over the swap's `fade_ms` and the new
/// one starts under the per-frame fade-in envelope, or at full with the old one cut when the swap
/// is instant. A bed that failed to open leaves silence, as the reference's failed open leaves
/// empty behind the fade.
fn land_ambience(zone: &mut ZoneAudio, out: &mut SoundOutput, config: &SoundConfig, now: f64) {
    let Some(opened) = poll_bed_open(zone) else {
        return;
    };
    let ambience_amp = config.category_amp(SoundCategory::Ambience);
    start_bed(zone, opened, ambience_amp, now, |data| {
        out.mixer
            .as_mut()
            .context("the audio device closed")?
            .play_stream(data)
    });
}

/// [`land_ambience`] once the bed is open: `play` starts it on the device.
fn start_bed(
    zone: &mut ZoneAudio,
    opened: OpenedBed,
    ambience_amp: f32,
    now: f64,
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
    fade_out_ambience(zone, fade_ms);
    let start_amp = if fade_ms > 0 {
        0.0
    } else {
        ambience_amp * kit_vol
    };
    match stream.and_then(|data| play(data.volume(mixer::amp_to_db(start_amp)))) {
        Ok(h) => {
            info!("ambience: {path}");
            zone.ambience = Some(h);
            zone.ambience_kit_vol = kit_vol;
            if fade_ms > 0 {
                zone.ambience_fade_in = Some(FadeIn::new(now, fade_ms));
            }
        }
        Err(e) => warn!("ambience: {path} — {e:#}"),
    }
}

/// Drop a bed that stopped by itself, which a looping stream does only on a read or decode
/// error, and clear its kit so the selection reopens it next; whether one was reaped. An open in
/// flight replaces it anyway, so its kit is kept.
fn reap_stopped_bed(zone: &mut ZoneAudio) -> bool {
    let Some(h) = zone.ambience.as_mut() else {
        return false;
    };
    if h.state() != kira::sound::PlaybackState::Stopped {
        return false;
    }
    let error = h
        .pop_error()
        .map_or_else(|| "no error reported".to_owned(), |e| e.to_string());
    warn!(
        "ambience: kit {} stopped mid-play — {error}",
        zone.ambience_kit
    );
    zone.ambience = None;
    zone.ambience_fade_in = None;
    zone.ambience_watch.reset();
    if zone.ambience_opening.is_none() {
        zone.ambience_kit = 0;
    }
    true
}

/// Release the playing bed to fade out over `fade_ms` on the backend; `0` cuts it.
fn fade_out_ambience(zone: &mut ZoneAudio, fade_ms: u64) {
    if let Some(mut h) = zone.ambience.take() {
        h.stop(mixer::fade(fade_ms));
    }
    zone.ambience_fade_in = None;
    zone.ambience_watch.reset();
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
            play_lua_music(&mut zone, |zone| {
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

    // The Music slider is live here too (the MusicVolume re-apply walker).
    if let Some(h) = zone.lua_music.as_mut() {
        h.set_volume(
            mixer::amp_to_db(config.category_amp(SoundCategory::Music) * LUA_MUSIC_VOLUME),
            mixer::glide(),
        );
    }
    if let Some(h) = zone.lua_music.as_ref() {
        zone.lua_music_watch.feed(h, f64::from(real.delta_secs()));
    }
}

/// Server-pushed sounds (`SMSG_PLAY_SOUND`/`PLAY_MUSIC`/`PLAY_OBJECT_SOUND`): kits go through
/// the kit player, music takes the zone music slot until it ends.
fn server_sounds(
    mut msgs: MessageReader<ServerSoundMessage>,
    mut zone: NonSendMut<ZoneAudio>,
    mut out: NonSendMut<SoundOutput>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
    transforms: Query<&Transform, Without<Camera3d>>,
    selves: Query<(), With<crate::net::SelfPlayer>>,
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
                // A push for the track already on the slot is a no-op.
                if slot_holds(
                    zone.music_kit,
                    m.sound_id,
                    zone.music.as_ref().map(|h| h.state()),
                ) {
                    continue;
                }
                start_music_stream(&mut zone, &mut out, &mut kits, &assets, &config, m.sound_id);
            }
            ServerSoundKind::Sound2d | ServerSoundKind::ObjectSound => {
                // At the source entity when it is streamed to us; otherwise flat. Our own
                // player's, with the listener on the character, plays flat at 0.65
                // (`0x746a0e`-`0x746a6d`).
                let own_flat = m.kind == ServerSoundKind::ObjectSound
                    && config.listener_at_character
                    && m.source.is_some_and(|e| selves.contains(e));
                let pos = m
                    .source
                    .filter(|_| !own_flat)
                    .and_then(|e| transforms.get(e).ok())
                    .map(|t| t.translation);
                // A unit's object sound first stops its bark (`[unit+0x908]`, `0x7469d8`).
                if let (ServerSoundKind::ObjectSound, Some(unit)) = (m.kind, m.source) {
                    super::kit::stop_voice(&mut out, unit);
                }
                // An object sound registers on its unit (the reference's `AISOUNDDESC` pool), so
                // the vocal gates keep the creature's grunts off a scripted voice line.
                let source = match m.kind {
                    ServerSoundKind::ObjectSound => m.source,
                    _ => None,
                };
                let latch = if source.is_some() {
                    Latch::ObjectSound
                } else {
                    Latch::None
                };
                if let Err(e) = play_kit_ext(
                    &mut kits,
                    &assets,
                    &mut out,
                    &config,
                    listener,
                    KitRef::Id(m.sound_id),
                    pos,
                    SoundCategory::Sfx,
                    PlayExtras {
                        source,
                        latch,
                        volume_mult: Volume(if own_flat { 0.65 } else { 1.0 }),
                        ..default()
                    },
                ) {
                    warn!("server sound {}: {e:#}", m.sound_id);
                }
            }
        }
    }
}

/// `OnExit(InWorld)`: the world soundscape dies with the world. The reference destroys its world
/// sound state outright; here the beds stop on a 250 ms declick, not the musical fades.
/// `intro_last` and the RNG survive a relog, as process-global statics do in the reference.
fn leave_world(mut zone: NonSendMut<ZoneAudio>) {
    stop_world_soundscape(&mut zone, "left world");
    drop_lua_music(&mut zone);
}

/// Stop the beds and reset the scheduler to cold, on leaving the world, at the loading screen's
/// drop or at a sound restart. Idempotent.
fn stop_world_soundscape(zone: &mut ZoneAudio, reason: &str) {
    // Fast enough to read as a cut, long enough not to pop.
    const WORLD_TEARDOWN_FADE_MS: u64 = 250;
    let had = zone.music.is_some() || zone.ambience.is_some();
    if let Some(mut h) = zone.music.take() {
        h.stop(mixer::fade(WORLD_TEARDOWN_FADE_MS));
    }
    // The next track starts at position 0, behind this one's baseline.
    zone.music_watch.reset();
    if let Some(mut h) = zone.ambience.take() {
        h.stop(mixer::fade(WORLD_TEARDOWN_FADE_MS));
    }
    // An open still in flight lands nowhere.
    zone.ambience_opening = None;
    zone.ambience_watch.reset();
    zone.zone_music = 0;
    zone.override_music = 0;
    zone.music_is_override = false;
    zone.music_kit = 0;
    zone.music_kit_vol = 1.0;
    zone.next_track_at = None;
    zone.ambience_kit = 0;
    zone.ambience_kit_vol = 1.0;
    zone.ambience_fade_in = None;
    zone.area = None;
    zone.step = crate::area::ZoneSoundState::default();
    zone.was_underwater = false;
    if had {
        info!("sound: world soundscape stopped ({reason})");
    }
}

/// A sound-system restart stops the music, the Lua track and the bed (`0x87ded0`) and the scheduler
/// starts cold: the bed comes back (`0x4c99f4` runs before the flag test), but the Lua music flag
/// (`0xb4aaa4`) survives, so zone music stays off (`0x4c9a16`) until `StopMusic` (`0x4c869b`) or
/// stop-all-music (`0x4c93dc`) clears it.
pub(super) fn stop_for_restart(world: &mut World) {
    if let Some(mut zone) = world.get_non_send_resource_mut::<ZoneAudio>() {
        stop_world_soundscape(&mut zone, "sound restart");
        stop_lua_stream_keep_flag(&mut zone);
    }
}

/// Stop the Lua stream and keep its path, the flag `0xb4aaa4`: the restart writes the flag nowhere
/// (only `0x4c9278` sets it, `0x4c869b` and `0x4c93dc` clear it), and with no handle the loop does
/// not reopen the stream.
fn stop_lua_stream_keep_flag(zone: &mut ZoneAudio) {
    if let Some(mut h) = zone.lua_music.take() {
        h.stop(mixer::declick());
        info!("Lua music: stopped by a sound restart, the zone music stays off");
    }
    zone.lua_music_watch.reset();
}

/// Report this module's live stream voices into the global budget, recounted from the held
/// handles every frame; a released outgoing ambience bed is not counted.
pub(super) fn report_stream_voices(
    zone: NonSend<ZoneAudio>,
    mut out: NonSendMut<super::SoundOutput>,
) {
    let live = |s: kira::sound::PlaybackState| s != kira::sound::PlaybackState::Stopped;
    out.zone_streams = usize::from(zone.music.as_ref().is_some_and(|h| live(h.state())))
        + usize::from(zone.lua_music.as_ref().is_some_and(|h| live(h.state())))
        + usize::from(zone.ambience.as_ref().is_some_and(|h| live(h.state())));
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
            OnExit(crate::char_select::ClientState::InWorld),
            leave_world,
        );
}

/// The area the zone audio scheduler last keyed on, for the zone-update tests.
#[cfg(test)]
pub(crate) fn zone_sound_area(world: &World) -> Option<Option<u32>> {
    world
        .get_non_send_resource::<ZoneAudio>()
        .map(|zone| zone.area)
}

/// The zone music row and ambience kit the zone audio scheduler last keyed on, for the
/// zone-update tests.
#[cfg(test)]
pub(crate) fn zone_sound_mix(world: &World) -> Option<(u32, u32)> {
    world
        .get_non_send_resource::<ZoneAudio>()
        .map(|zone| (zone.zone_music, zone.ambience_kit))
}

/// The scheduler's slots, for the zone-update tests: the music's, the bed's and the Lua track's
/// playback state, and when the next track is due.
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
    TestSlots {
        music: zone.music.as_ref().map(|h| h.state()),
        ambience: zone.ambience.as_ref().map(|h| h.state()),
        lua_music: zone.lua_music.as_ref().map(|h| h.state()),
        next_track_at: zone.next_track_at,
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
    zone.next_track_at = None;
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
        active_screen_effect_id, apply_cinematic_shot, begin_bed_open, begin_zone_music,
        first_unplayable, forced_bed, open_bed, poll_bed_open, pump_zone_music, reap_stopped_bed,
        screen_effect_sound_override, slot_holds, start_bed, stop_lua_music, stop_world_soundscape,
        OpenedBed, ZoneAudio, AURA_SCREEN_EFFECT, SCREEN_EFFECT_GHOST, SCREEN_EFFECT_INVIS_VISION,
    };
    use crate::sound::kit::SoundKits;
    use crate::sound::mixer;
    use kira::sound::streaming::StreamingSoundData;
    use kira::sound::{FromFileError, PlaybackState};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};

    /// A kit of `files`, of which only the `present` ones open, picked uniformly per attempt as
    /// the reference's weighted pick does: every attempt is logged in `tried`.
    struct Kit {
        files: usize,
        present: Vec<usize>,
        tried: Vec<usize>,
        /// Picks to make first, then the RNG's.
        script: Vec<usize>,
    }

    impl Kit {
        fn start(&mut self, zone: &mut ZoneAudio, _kit: u32) -> bool {
            let pick = if self.script.is_empty() {
                zone.rand() as usize % self.files
            } else {
                self.script.remove(0)
            };
            self.tried.push(pick);
            self.present.contains(&pick)
        }
    }

    /// The pump's frame loop, as `zone_audio` runs it: a track starts once the deadline passed.
    fn frames(zone: &mut ZoneAudio, kit: &mut Kit, n: usize, mut playing: impl FnMut() -> bool) {
        for f in 0..n {
            let now = f as f64 / 60.0;
            if zone.next_track_at.is_some_and(|t| now >= t) && !playing() {
                pump_zone_music(zone, Some(7), |z, k| kit.start(z, k));
            }
        }
    }

    /// The Crossroads' shape: four tracks, one in the install.
    #[test]
    fn a_pick_that_lands_on_a_missing_file_is_retried_until_one_plays() {
        let mut zone = ZoneAudio {
            next_track_at: Some(0.0),
            ..ZoneAudio::default()
        };
        let mut kit = Kit {
            files: 4,
            present: vec![2],
            tried: vec![],
            script: vec![0, 1],
        };
        frames(&mut zone, &mut kit, 600, || false);
        assert_eq!(kit.tried.last(), Some(&2), "a later frame found the track");
        assert!(kit.tried.len() > 1, "the seed's first pick is a miss");
        assert_eq!(
            zone.next_track_at, None,
            "the deadline is spent by the start"
        );
        let n = kit.tried.len();
        frames(&mut zone, &mut kit, 60, || false);
        assert_eq!(kit.tried.len(), n, "nothing retries once a stream opened");
    }

    #[test]
    fn a_zone_change_whose_start_fails_keeps_the_pump_armed() {
        let mut zone = ZoneAudio::default();
        let mut kit = Kit {
            files: 4,
            present: vec![],
            tried: vec![],
            script: vec![0],
        };
        begin_zone_music(&mut zone, None, Some(7), 5.0, |z, k| kit.start(z, k));
        assert_eq!(kit.tried.len(), 1, "the change starts inline");
        assert_eq!(zone.next_track_at, Some(5.0), "and arms the retry at once");

        kit.present = vec![0, 1, 2, 3];
        let mut now = 5.0;
        while zone.next_track_at.is_some() {
            pump_zone_music(&mut zone, Some(7), |z, k| kit.start(z, k));
            now += 1.0 / 60.0;
            assert!(now < 10.0);
        }
        assert_eq!(kit.tried.len(), 2, "the next frame's pick played");
    }

    #[test]
    fn a_zone_change_that_starts_leaves_nothing_armed() {
        let mut zone = ZoneAudio {
            next_track_at: Some(1.0),
            ..ZoneAudio::default()
        };
        let mut kit = Kit {
            files: 1,
            present: vec![0],
            tried: vec![],
            script: vec![],
        };
        begin_zone_music(&mut zone, None, Some(7), 5.0, |z, k| kit.start(z, k));
        assert_eq!(zone.next_track_at, None);
        // No row: no music, nothing to retry.
        begin_zone_music(&mut zone, None, None, 5.0, |_, _| {
            panic!("no row starts nothing")
        });
        assert_eq!(zone.next_track_at, None);
    }

    /// Everlook: a kit for one phase only. The pump waits for the phase that has one.
    #[test]
    fn a_phase_with_no_kit_stays_armed_until_the_other_phase_has_one() {
        let mut zone = ZoneAudio::default();
        begin_zone_music(&mut zone, None, Some(0), 3.0, |_, _| {
            panic!("kit 0 opens nothing")
        });
        assert_eq!(zone.next_track_at, Some(3.0));
        for _ in 0..100 {
            pump_zone_music(&mut zone, Some(0), |_, _| panic!("kit 0 opens nothing"));
        }
        assert_eq!(zone.next_track_at, Some(3.0));

        let mut started = vec![];
        pump_zone_music(&mut zone, Some(9), |_, k| {
            started.push(k);
            true
        });
        assert_eq!(started, [9]);
        assert_eq!(zone.next_track_at, None);
    }

    #[test]
    fn a_zone_with_no_music_row_drops_the_deadline() {
        let mut zone = ZoneAudio {
            next_track_at: Some(0.0),
            ..ZoneAudio::default()
        };
        pump_zone_music(&mut zone, None, |_, _| panic!("no row starts nothing"));
        assert_eq!(zone.next_track_at, None);
    }

    /// The intro wins when it plays; one that fails falls through to the zone track.
    #[test]
    fn an_intro_that_fails_falls_through_to_the_zone_track() {
        let intro = benilla_formats::ZoneIntroEntry {
            id: 1,
            sound_id: 11,
            priority: 0,
            min_delay_minutes: 10,
        };
        let mut zone = ZoneAudio::default();
        let mut asked = vec![];
        begin_zone_music(&mut zone, Some(&intro), Some(7), 0.0, |_, k| {
            asked.push(k);
            k == 7
        });
        assert_eq!(asked, [11, 7]);
        assert_eq!(zone.next_track_at, None);
        assert!(
            !zone.intro_last.contains_key(&1),
            "a failed intro is not stamped"
        );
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
        super::play_lua_music(zone, |z| {
            z.lua_music_path = Some(r"Sound\Music\x.mp3".into());
            true
        });
    }

    /// Each camera shot's start runs stop-all-music (`0x52648a` in `0x526370`): the zone track is
    /// cut and its next start falls due, which the cinematic flag holds (`0x4c9a5d`); the end
    /// writes no deadline, so that start fires the frame the flag clears.
    #[test]
    fn a_cinematic_shot_cuts_the_music_and_its_end_writes_no_deadline() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            music_kit: 8440,
            next_track_at: Some(100.0),
            ..ZoneAudio::default()
        };
        apply_cinematic_shot(&mut zone, Some((1, 0)), 10.0);
        assert_eq!(zone.music_kit, 0, "the zone track is cut");
        assert_eq!(
            zone.next_track_at,
            Some(10.0),
            "its start is due, held by the flag"
        );

        apply_cinematic_shot(&mut zone, Some((1, 0)), 20.0);
        assert_eq!(
            zone.next_track_at,
            Some(10.0),
            "the same shot stops nothing again"
        );

        apply_cinematic_shot(&mut zone, None, 112.5);
        assert_eq!(
            zone.next_track_at,
            Some(10.0),
            "the end arms nothing of its own"
        );
        assert_eq!(zone.zone_music, 42, "the zone row is remembered");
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
        apply_cinematic_shot(&mut zone, Some((1, 0)), 10.0);
        play(&mut zone);
        assert!(zone.lua_slot_live(), "the play set the flag");

        apply_cinematic_shot(&mut zone, Some((1, 1)), 20.0);
        assert!(!zone.lua_slot_live(), "the next shot cleared it");
        assert_eq!(zone.next_track_at, Some(20.0));
    }

    /// Cinematic, a `PlayMusic` after its last shot, the end, then `StopMusic`: the flag held the
    /// zone start (`0x4c9a16` reads `0xb4aaa4`); once `0x4c869b` clears it, the start the shot's
    /// stop-all-music left due fires, with no deadline written by either edge.
    #[test]
    fn zone_music_comes_due_after_a_mid_cinematic_lua_track_is_stopped() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            next_track_at: Some(100.0),
            ..ZoneAudio::default()
        };
        apply_cinematic_shot(&mut zone, Some((1, 0)), 10.0);
        play(&mut zone);
        apply_cinematic_shot(&mut zone, None, 30.0);
        assert!(zone.lua_slot_live(), "the end leaves the flag set");
        let due = |z: &ZoneAudio, now: f64| {
            z.next_track_at.is_some_and(|t| now >= t) && z.music.is_none() && !z.lua_slot_live()
        };
        assert!(!due(&zone, 31.0), "the flag holds the zone start");

        stop_lua_music(&mut zone);
        assert!(
            due(&zone, 40.0),
            "the zone start comes due once StopMusic clears the flag"
        );
    }

    /// The first shot's stop-all-music (`0x527ff4` -> `0x526370` -> `0x52648a`) clears the flag
    /// of a track that played before the cinematic (`0x4c93dc`).
    #[test]
    fn a_cinematic_stops_a_lua_music_track_and_clears_its_flag() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            next_track_at: Some(100.0),
            lua_music_path: Some(r"Sound\Music\x.mp3".into()),
            ..ZoneAudio::default()
        };
        apply_cinematic_shot(&mut zone, Some((7, 0)), 10.0);
        assert!(!zone.lua_slot_live(), "the first shot cleared the Lua flag");
        assert_eq!(zone.next_track_at, Some(10.0));
    }

    /// `StopMusic` (`0x4c8680`) fades the Lua slot and clears the flag (`0x4c869b`), and writes no
    /// zone deadline: a start that was due stays due, and none is armed from cold.
    #[test]
    fn stop_music_clears_the_flag_and_leaves_the_zone_clock_alone() {
        let mut zone = ZoneAudio {
            zone_music: 42,
            next_track_at: Some(10.0),
            ..ZoneAudio::default()
        };
        stop_lua_music(&mut zone);
        assert_eq!(zone.next_track_at, Some(10.0), "a due start stays due");

        let mut zone = ZoneAudio {
            zone_music: 42,
            music_kit: 8440,
            lua_music_path: Some(r"Sound\Music\x.mp3".into()),
            ..ZoneAudio::default()
        };
        stop_lua_music(&mut zone);
        assert!(!zone.lua_slot_live(), "the flag is clear");
        assert_eq!(zone.next_track_at, None, "no deadline is written");
        assert_eq!(
            (zone.music_kit, zone.zone_music),
            (8440, 42),
            "zone music is not what this verb stops"
        );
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
        assert_eq!(forced_bed(Some(4160), false), Some(4160));
        assert_eq!(
            forced_bed(Some(4160), true),
            Some(4160),
            "slot 10 outranks water"
        );
        assert_eq!(forced_bed(Some(0), true), Some(0), "slot 10 silence");
        assert_eq!(forced_bed(None, true), Some(4209));
        assert_eq!(
            forced_bed(None, false),
            None,
            "the weather and zone beds follow"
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

        let (ghost_amb, ghost_zm) =
            screen_effect_sound_override(Some(&effects), &areas, SCREEN_EFFECT_GHOST, 0);
        assert_eq!(ghost_amb, Some(4160));
        assert_ne!(ghost_zm, 0, "ghost ScreenEffect overrides zone music");
        assert_eq!(forced_bed(ghost_amb, false), Some(4160));
        assert_eq!(forced_bed(None, true), Some(4209));

        for (kit, file) in [(4160, "GhostState.wav"), (4209, "UndwaterLoop.wav")] {
            let (path, _) = kits.pick_stream(kit).expect("the kit has a bed");
            assert!(path.ends_with(file), "kit {kit} plays {path}");
            assert!(chain.contains(&path), "{path} is in the archives");
        }
        let zm = areas.zone_music(ghost_zm).expect("ghost ZoneMusic row");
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
        stop_world_soundscape(&mut zone, "test");
        let _ = release.send(());
        std::thread::sleep(Duration::from_millis(100));
        assert!(poll_bed_open(&mut zone).is_none());
        assert_eq!(zone.ambience_kit, 0);
    }

    /// A landed bed: 5 s in under the envelope, or cut in at full; a failed open leaves silence.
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
        let mut play = |d| manager.play(d).map_err(|e| anyhow::anyhow!("{e}"));
        let opened = |fade_ms, stream| OpenedBed {
            path: "a.wav".into(),
            kit_vol: 0.5,
            fade_ms,
            stream,
        };
        let mut zone = ZoneAudio::default();

        start_bed(&mut zone, opened(5000, bed()), 1.0, 10.0, &mut play);
        assert!(zone.ambience.is_some());
        assert_eq!(zone.ambience_kit_vol, 0.5);
        let fade = zone.ambience_fade_in.expect("the in-leg ramps");
        assert_eq!(fade.gain(10.0), 0.0);
        assert!((fade.gain(12.5) - 0.5).abs() < 1e-6);

        start_bed(&mut zone, opened(0, bed()), 1.0, 20.0, &mut play);
        assert!(zone.ambience.is_some());
        assert!(zone.ambience_fade_in.is_none(), "an instant swap cuts in");

        let failed = opened(5000, Err(anyhow::anyhow!("missing")));
        start_bed(&mut zone, failed, 1.0, 30.0, &mut play);
        assert!(
            zone.ambience.is_none(),
            "the old bed went, nothing replaced it"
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
        start_bed(&mut zone, landed, 1.0, 0.0, |d| {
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
            start_bed(&mut zone, landed, 1.0, 0.0, |d| {
                manager.play(d).map_err(|e| anyhow::anyhow!("{e}"))
            });
            let start = ms(t);
            assert!(zone.ambience.is_some(), "{path} plays");
            stop_world_soundscape(&mut zone, "next");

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

    /// A mock device and a world holding a zone track, a Lua track and a bed, with the enables'
    /// callback and the sound flags' observer installed as the plugins install them.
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
        assert_eq!(z.next_track_at, Some(0.0), "the next start is due at once");
        assert_eq!(z.zone_music, 3, "the zone's own row survives");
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
        super::stop_all_music(&mut off, 0.0);
        assert!(!off.lua_slot_live(), "stop-all-music clears the flag");
        z.next_track_at = Some(40.0);
        stop_lua_music(&mut z);
        assert!(!z.lua_slot_live(), "StopMusic clears the flag");
        assert_eq!(
            z.next_track_at,
            Some(40.0),
            "and writes no deadline: the start held by the flag is due at once"
        );
    }

    /// `PlayMusic` (`0x4c9110`): the create cuts the slot's old stream before it opens the new one
    /// (`0x87eea7`-`0x87eec8`); a name that opens nothing leaves the flag as it was (`0x4c9278` is
    /// the only write) and the zone track playing, and writes no zone deadline.
    #[test]
    fn play_music_that_opens_nothing_cuts_the_old_track_and_keeps_the_flag() {
        let (_device, mut app) = enable_rig();
        let z = &mut *app.world_mut().non_send_resource_mut::<ZoneAudio>();
        z.next_track_at = Some(7.0);
        super::play_lua_music(z, |_| false);
        assert!(z.lua_music.is_none(), "the old stream is cut");
        assert!(z.lua_slot_live(), "the flag stays set");
        assert!(z.music.is_some(), "the zone track is not stopped");
        assert_eq!(z.music_kit, 7);
        assert_eq!(z.next_track_at, Some(7.0), "no deadline is written");
    }

    /// A `PlayMusic` that plays stops the zone pair (`0x4c9282` -> `0x4c6450`): a fade over the
    /// track's own time, the slot's kit forgotten (`0x4c64a6`), no deadline written. The fading
    /// handle stays on the slot, so its end arms the silence interval like any finished track.
    #[test]
    fn play_music_fades_the_zone_track_and_leaves_its_end_to_the_reap() {
        let (_device, mut app) = enable_rig();
        let z = &mut *app.world_mut().non_send_resource_mut::<ZoneAudio>();
        z.lua_music_path = None;
        super::play_lua_music(z, |z| {
            z.lua_music_path = Some(r"Sound\Music\b.mp3".into());
            true
        });
        assert!(z.lua_slot_live(), "the flag is set");
        assert!(z.music.is_some(), "the fading zone track stays on its slot");
        assert_eq!(z.music_kit, 0, "the pair's kit is forgotten");
        assert_eq!(z.next_track_at, None, "no deadline is written");
    }

    /// The mute test reads all sound too (`0x4d15b6`-`0x4d15c9`): music turned on while all sound
    /// is off still stops the streams.
    #[test]
    fn music_on_under_all_sound_off_still_stops_the_streams() {
        let (_device, mut app) = enable_rig();
        set(&mut app, "Sound_EnableAllSound", "0");
        assert!(zone(&app).music.is_some(), "all sound off only mutes");
        set(&mut app, "Sound_EnableMusic", "1");
        assert!(zone(&app).music.is_none());
        assert!(zone(&app).lua_music.is_none());
    }

    /// `Sound_EnableAmbience 0` stops the bed before the set returns (`0x4d1584` -> `0x4c85f0`)
    /// and forgets its kit, so the selector opens it afresh; the music plays on.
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

    /// The drop stops what the screen covered, never a `PlayMusic` of the frame it drops in or later.
    #[test]
    fn a_play_after_the_loading_screens_drop_is_not_stopped() {
        use crate::loading_screen::LoadingScreen;
        let mut app = bevy::prelude::App::new();
        app.insert_resource(bevy::prelude::Time::<()>::default())
            .init_resource::<crate::sound::SoundConfig>()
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
}
