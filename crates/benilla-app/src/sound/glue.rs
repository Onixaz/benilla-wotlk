//! Glue-screen music: `GlueParent.lua`'s `CurrentGlueMusic`, a SoundEntries kit by name
//! (`GS_LichKing`), which the stock screens' music verbs stream and keep across the glue screens
//! (`0x9861c0`), starting a new variation each time one ends (`0x986080`). Entering the world does
//! not end it: it plays through the map load and fades over 3.0 s once the load drains, still
//! behind the loading screen; the ambience is cut there.

use bevy::prelude::*;

use benilla_assets::{LockRecover, WorldAssets};
use benilla_session::char_select::ClientState;

use super::kit::{SoundCategory, SoundKits};
use super::{mixer, SoundConfig, SoundOutput};

/// The theme's fade when the world's load drains: `StopGlueMusic(3.0f)` at `0x4db91f`
/// (`[0x9ebbc4]`), linear in amplitude.
const GLUE_MUSIC_FADE_OUT_MS: u64 = 3000;

/// The stock glue screens' music verbs, which drive the theme, each run inside its call.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GlueMusicRequest {
    /// `PlayGlueMusic(name)` (`0x4dc070` → `0x9861c0`): the same kit still streaming plays on; the
    /// remembered name is kept (its poll restarts it); another name cuts the old kit and starts.
    Play(String),
    /// `StopGlueMusic()` (`0x4dc1a0` → `0x9860e0(−1)`): forgets the name, so nothing restarts it,
    /// and cuts the stream.
    Stop,
    /// `PlayGlueAmbience(name [, fade])` (`0x4dc0c0` → `0x985fb0`): the same kit still playing
    /// plays on; else the old one stops over 3.0 s and the kit starts looping on the ambience
    /// slider, faded in over `fade` seconds.
    Ambience { name: String, fade: Option<f32> },
    /// `StopGlueAmbience()` (`0x4dc130`): a 1.0 s fade (`0x985f70(1.0)`).
    StopAmbience,
}

/// `StartGlueAmbience`'s stop of the kit it replaces, `3.0f` (`0x985fb0`).
const GLUE_AMBIENCE_SWITCH_FADE_MS: u64 = 3000;

/// `StopGlueAmbience`'s fade, `1.0f` (`0x4dc130`).
const STOP_GLUE_AMBIENCE_FADE_MS: u64 = 1000;

/// The held glue-music stream and its starvation watch. The handle is kept through the stop-fade
/// so the watch still sees the stream during the world-entry load burst.
pub(super) struct GlueMusic {
    handle: Option<mixer::StreamingSoundHandle<kira::sound::FromFileError>>,
    /// The kit name `PlayGlueMusic` last started (`0xdce968`); empty once stopped.
    track: String,
    /// The streaming kit's id, which a repeated `PlayGlueMusic` compares against.
    kit: Option<u32>,
    /// The streaming variation's SoundEntries volume, under the Music slider.
    volume: f32,
    watch: mixer::StreamWatch,
    /// The stop-fade is running; the per-frame slider feed stands off so it cannot undo the ramp.
    fading: bool,
    /// The glue ambience (`0xdcea90`): its looping stream, kit and volume.
    ambience: Option<mixer::StreamingSoundHandle<kira::sound::FromFileError>>,
    ambience_kit: Option<u32>,
    ambience_volume: f32,
    /// The verbs taken, in the order their calls made them, for a rig with no device.
    #[cfg(test)]
    taken: Vec<GlueMusicRequest>,
}

impl Default for GlueMusic {
    fn default() -> Self {
        Self {
            handle: None,
            track: String::new(),
            kit: None,
            volume: 1.0,
            watch: mixer::StreamWatch::new("glue music"),
            fading: false,
            ambience: None,
            ambience_kit: None,
            ambience_volume: 1.0,
            #[cfg(test)]
            taken: Vec::new(),
        }
    }
}

/// Seat the glue theme over a sound engine with no device, for a rig that reads [`test_taken`].
#[cfg(test)]
pub(crate) fn test_rig(world: &mut World) {
    world.insert_non_send_resource(GlueMusic::default());
    world.insert_non_send_resource(SoundOutput {
        mixer: None,
        channels: Vec::new(),
        advanced: Default::default(),
        probe: None,
        zone_streams: 0,
        glue_streams: 0,
        cinematic_streams: 0,
        movie_streams: 0,
        voices_stolen: 0,
        voices_denied: 0,
        copies_dropped: 0,
        engine: super::engine::EngineSettings::default(),
        voice_filters: super::dsp::VoiceFilters::default(),
    });
    world.init_resource::<SoundConfig>();
}

/// The glue music verbs the theme has taken so far, emptied, and the name it remembers.
#[cfg(test)]
pub(crate) fn test_taken(world: &mut World) -> (Vec<GlueMusicRequest>, String) {
    let mut music = world.non_send_resource_mut::<GlueMusic>();
    (std::mem::take(&mut music.taken), music.track.clone())
}

/// Stream a picked variation of the kit named `name` as the held theme, at its SoundEntries volume
/// on the Music slider (the glue kits play in sound group 1, music).
fn open_glue_music(
    music: &mut GlueMusic,
    out: &mut SoundOutput,
    assets: Option<&WorldAssets>,
    kits: Option<&mut SoundKits>,
    config: &SoundConfig,
    name: &str,
) {
    let (Some(assets), Some(kits), Some(mixer_ref)) = (assets, kits, out.mixer.as_mut()) else {
        return;
    };
    let Some(kit) = kits.catalog().by_name(name).map(|k| k.id) else {
        warn_once!("glue music: no SoundEntries kit named {name:?}");
        return;
    };
    let Some((file, volume)) = kits.pick_stream(kit) else {
        return;
    };
    let bytes = {
        let chain = assets.chain.lock_recover();
        chain.read(&file)
    };
    let data = match bytes.and_then(mixer::stream_from_bytes) {
        Ok(d) => d,
        Err(e) => {
            debug!("glue music: {file} — {e:#}");
            return;
        }
    };
    let amp = config.category_amp(SoundCategory::Music) * volume;
    match mixer_ref.play_stream(data.volume(mixer::amp_to_db(amp))) {
        Ok(h) => {
            info!("glue music: {name} — {file}");
            music.handle = Some(h);
            music.kit = Some(kit);
            music.volume = volume;
            music.fading = false;
            music.watch.reset();
        }
        Err(e) => debug!("glue music: {e:#}"),
    }
}

/// Start the kit named `name` as the glue ambience, looping, faded in over `fade` seconds
/// (`0x985fb0`: loop mode 1, sound group 2).
fn open_glue_ambience(
    music: &mut GlueMusic,
    out: &mut SoundOutput,
    assets: Option<&WorldAssets>,
    kits: Option<&mut SoundKits>,
    config: &SoundConfig,
    name: &str,
    fade: Option<f32>,
) {
    let (Some(assets), Some(kits), Some(mixer_ref)) = (assets, kits, out.mixer.as_mut()) else {
        return;
    };
    let Some(kit) = kits.catalog().by_name(name).map(|k| k.id) else {
        warn_once!("glue ambience: no SoundEntries kit named {name:?}");
        return;
    };
    let Some((file, volume)) = kits.pick_stream(kit) else {
        return;
    };
    let bytes = {
        let chain = assets.chain.lock_recover();
        chain.read(&file)
    };
    let data = match bytes.and_then(mixer::stream_from_bytes) {
        Ok(d) => d,
        Err(e) => {
            debug!("glue ambience: {file} — {e:#}");
            return;
        }
    };
    let amp = config.category_amp(SoundCategory::Ambience) * volume;
    let fade_in = fade
        .filter(|s| *s > 0.0)
        .map(|s| mixer::fade((s * 1000.0) as u64));
    let data = data
        .loop_region(..)
        .fade_in_tween(fade_in)
        .volume(mixer::amp_to_db(amp));
    match mixer_ref.play_stream(data) {
        Ok(h) => {
            info!("glue ambience: {name} — {file}");
            music.ambience = Some(h);
            music.ambience_kit = Some(kit);
            music.ambience_volume = volume;
        }
        Err(e) => debug!("glue ambience: {e:#}"),
    }
}

/// A stop passed −1, which keeps the sound's own fade-out (`0x879840`): the glue kits play with the
/// default 0 (`0x4c6a40`), so the channel stops at once, here behind the de-click ramp every
/// force-stop takes.
fn glue_cut() -> kira::Tween {
    mixer::declick()
}

/// Stop the glue ambience over `fade`.
fn fade_glue_ambience(music: &mut GlueMusic, fade: kira::Tween) {
    if let Some(mut h) = music.ambience.take() {
        h.stop(fade);
    }
    music.ambience_kit = None;
}

/// Stop the held theme over `fade`; the handle drops once the watch sees it stopped.
fn fade_glue_music(music: &mut GlueMusic, fade: kira::Tween) {
    if let Some(h) = music.handle.as_mut() {
        h.stop(fade);
        music.fading = true;
    }
}

/// What a `PlayGlueMusic(name)` does (`0x9861c0`): nothing while that kit streams, nothing for the
/// remembered name (whatever streams), else switch.
#[derive(Debug, PartialEq, Eq)]
enum PlayAction {
    Nothing,
    /// Stop what streams, remember `name` and start it.
    Switch,
}

fn play_action(name: &str, remembered: &str, same_kit_streaming: bool) -> PlayAction {
    if same_kit_streaming || name.eq_ignore_ascii_case(remembered) {
        PlayAction::Nothing
    } else {
        PlayAction::Switch
    }
}

/// A glue music verb inside its call (`0x4dc070`, `0x4dc1a0`, `0x4dc0c0`, `0x4dc130`); a world
/// with no sound engine plays nothing.
pub(crate) fn run_request(world: &mut World, request: GlueMusicRequest) {
    if world.run_system_cached_with(play_request, request).is_err() {
        debug!("glue music: no sound engine takes the verb");
    }
}

/// [`run_request`]'s step over the theme and the mixer.
fn play_request(
    In(request): In<GlueMusicRequest>,
    mut music: NonSendMut<GlueMusic>,
    mut out: NonSendMut<SoundOutput>,
    assets: Option<Res<WorldAssets>>,
    mut kits: Option<ResMut<SoundKits>>,
    config: Res<SoundConfig>,
) {
    #[cfg(test)]
    music.taken.push(request.clone());
    match &request {
        GlueMusicRequest::Play(name) => {
            let asked = kits
                .as_deref()
                .and_then(|k| k.catalog().by_name(name))
                .map(|k| k.id);
            let streaming = music.handle.is_some() && !music.fading;
            let same = streaming && asked.is_some() && asked == music.kit;
            if play_action(name, &music.track, same) == PlayAction::Switch {
                fade_glue_music(&mut music, glue_cut());
                music.track = name.clone();
                open_glue_music(
                    &mut music,
                    &mut out,
                    assets.as_deref(),
                    kits.as_deref_mut(),
                    &config,
                    name,
                );
            }
        }
        GlueMusicRequest::Stop => {
            music.track.clear();
            fade_glue_music(&mut music, glue_cut());
        }
        GlueMusicRequest::Ambience { name, fade } => {
            let asked = kits
                .as_deref()
                .and_then(|k| k.catalog().by_name(name))
                .map(|k| k.id);
            if asked.is_some() && asked == music.ambience_kit && music.ambience.is_some() {
                return;
            }
            fade_glue_ambience(&mut music, mixer::fade(GLUE_AMBIENCE_SWITCH_FADE_MS));
            open_glue_ambience(
                &mut music,
                &mut out,
                assets.as_deref(),
                kits.as_deref_mut(),
                &config,
                name,
                *fade,
            );
        }
        GlueMusicRequest::StopAmbience => {
            fade_glue_ambience(&mut music, mixer::fade(STOP_GLUE_AMBIENCE_FADE_MS));
        }
    }
}

/// Arm the theme's 3.0 s fade and cut the ambience when the world's load drains.
///
/// The reference's trigger: the glue manager's idle pass (`0x4dab40`) in its enter-world state
/// waits for the loading screen, and on the pass after the glue suspends it calls
/// `StopGlueMusic(3.0f)` and `StopGlueAmbience(−1.0f)` (`0x4db91f`, `0x4db92d`), then sends
/// `CMSG_PLAYER_LOGIN`. benilla's analogue is `world_hold`'s falling edge
/// ([`crate::ui_host::loading_screen`]), acted on only in the world, so a screen the game's destroy
/// drops does not fade the theme the glue just restarted.
fn hand_off_glue_music(
    config: Res<SoundConfig>,
    state: Res<State<ClientState>>,
    mut music: NonSendMut<GlueMusic>,
    mut was_covered: Local<bool>,
) {
    let covered = config.world_hold;
    let fell = std::mem::replace(&mut *was_covered, covered) && !covered;
    if !fell || *state.get() != ClientState::InWorld {
        return;
    }
    if let Some(h) = music.handle.as_mut() {
        info!("glue music: the world's load drained — {GLUE_MUSIC_FADE_OUT_MS} ms fade");
        h.stop(mixer::fade(GLUE_MUSIC_FADE_OUT_MS));
        music.fading = true;
    }
    fade_glue_ambience(&mut music, glue_cut());
}

/// The starvation watch over the held theme, and the handle's drop once it reaches `Stopped`.
/// On the glue screens the remembered kit then starts again (`0x986080`); in the world it runs out
/// and stays out.
fn watch_glue_music(
    mut music: NonSendMut<GlueMusic>,
    // Wall time: the watch compares against the stream's own position, and the paced virtual
    // clock is snapped and capped by `frame_pace`.
    time: Res<Time<bevy::time::Real>>,
    config: Res<SoundConfig>,
    state: Option<Res<State<ClientState>>>,
    mut out: NonSendMut<SoundOutput>,
    assets: Option<Res<WorldAssets>>,
    mut kits: Option<ResMut<SoundKits>>,
) {
    let music = &mut *music;
    let on_glue = state.is_none_or(|s| *s.get() != ClientState::InWorld);
    if music.handle.is_none() && on_glue && !music.track.is_empty() {
        let track = music.track.clone();
        open_glue_music(
            music,
            &mut out,
            assets.as_deref(),
            kits.as_deref_mut(),
            &config,
            &track,
        );
    }
    if let Some(h) = music.ambience.as_mut() {
        h.set_volume(
            mixer::amp_to_db(config.category_amp(SoundCategory::Ambience) * music.ambience_volume),
            mixer::glide(),
        );
    }
    // The Music slider rescales the playing theme in place (the `MusicVolume` re-apply walker
    // matches the glue stream), except while the stop-fade runs.
    if !music.fading {
        if let Some(h) = music.handle.as_mut() {
            h.set_volume(
                mixer::amp_to_db(config.category_amp(SoundCategory::Music) * music.volume),
                mixer::glide(),
            );
        }
    }
    let Some(h) = music.handle.as_ref() else {
        return;
    };
    if h.state() == kira::sound::PlaybackState::Stopped {
        // Logged: the theme outlives world entry, and nothing else reports when it stops.
        info!("glue music: stream ended");
        music.handle = None;
        music.fading = false;
        music.watch.reset();
        return;
    }
    music.watch.feed(h, f64::from(time.delta_secs()));
}

/// A sound-system restart stops the theme and the ambience (`0x87ded0`); on the glue screens
/// [`watch_glue_music`] starts the remembered theme again.
pub(super) fn stop_for_restart(world: &mut World) {
    if let Some(mut music) = world.get_non_send_resource_mut::<GlueMusic>() {
        fade_glue_music(&mut music, glue_cut());
        fade_glue_ambience(&mut music, glue_cut());
    }
}

/// Report the glue theme's voice into the global budget; it plays into `InWorld` too.
pub(super) fn report_stream_voices(
    music: NonSend<GlueMusic>,
    mut out: NonSendMut<super::SoundOutput>,
) {
    let live = |h: &Option<mixer::StreamingSoundHandle<kira::sound::FromFileError>>| {
        usize::from(
            h.as_ref()
                .is_some_and(|h| h.state() != kira::sound::PlaybackState::Stopped),
        )
    };
    out.glue_streams = live(&music.handle) + live(&music.ambience);
}

pub(super) fn plugin(app: &mut App) {
    app.insert_non_send_resource(GlueMusic::default())
        .add_systems(
            Update,
            (
                // No run condition: the theme plays into `InWorld`, and the entry load burst is
                // the window the watch exists for.
                // The music's update, registered on the poll when it starts (`0x9862b0`).
                (hand_off_glue_music, watch_glue_music)
                    .chain()
                    .after(super::engine::restart_on_lost_device)
                    .in_set(crate::game_loop::NetStep::Runtime),
                // The voice budget's count, on the sound engine's heartbeat (`0x87c9be` ->
                // `0x87c4b0`).
                report_stream_voices
                    .after(super::poll_mix_health)
                    .in_set(crate::game_loop::NetStep::Startup),
            ),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0x9861c0`'s legs: the asked kit still streaming plays on, the remembered name is kept even
    /// when nothing streams (the poll restarts it), any other name switches.
    #[test]
    fn play_glue_music_keeps_the_kit_or_the_name_else_switches() {
        assert_eq!(play_action("GS_LichKing", "", true), PlayAction::Nothing);
        assert_eq!(
            play_action("GS_LichKing", "gs_lichking", false),
            PlayAction::Nothing
        );
        assert_eq!(play_action("GS_LichKing", "", false), PlayAction::Switch);
        assert_eq!(
            play_action("GS_BurningCrusade", "GS_LichKing", false),
            PlayAction::Switch
        );
    }

    /// `GlueParent.lua`'s `CurrentGlueMusic` and the login's `GlueAmbienceTracks["DARKPORTAL"]`
    /// name SoundEntries kits, not files: every variation reads off the chain and opens as a stream.
    #[test]
    fn the_stock_glue_music_and_ambience_are_kits_whose_files_stream() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let catalog = benilla_formats::load_sound_kit_catalog(&mut chain).expect("SoundEntries");
        for name in ["GS_LichKing", "GlueScreenIntro"] {
            let kit = catalog.by_name(name).expect("the glue kit");
            assert!(!kit.files.is_empty(), "{name} has variations");
            for (file, _) in &kit.files {
                let bytes = chain.read(file).expect("the variation reads");
                assert!(
                    mixer::stream_from_bytes(bytes).is_ok(),
                    "{file} opens as a stream"
                );
            }
        }
    }
}
