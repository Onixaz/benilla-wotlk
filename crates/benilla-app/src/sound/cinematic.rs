//! The cinematic narration: the race intro's voice-over, held by a handle so a skip cuts it off.
//!
//! Each race fly-by's `CinematicCamera` row names one streamed `<Race>Narration.mp3` kit (type 31);
//! the two non-intro rows name id 0. A dropped kira handle keeps playing, so the handle is held
//! here. The reference keeps the narration and releases it on shot advance, stop/ESC and local
//! abort; this module follows [`Cinematic`]'s published shot the same way.

use bevy::prelude::*;

use benilla_assets::{LockRecover, WorldAssets};
use benilla_world::schedule::WorldStage;

use super::advanced::{self, AdvancedSounds};
use super::kit::{SoundCategory, SoundKits};
use super::mixer::{self, StreamingSoundHandle};
use super::{SoundConfig, SoundOutput};
use crate::cinematic::Cinematic;

/// A stopped narration is cut with no fade: every release in the reference is plain. The 0.25 s
/// fade the reference schedules at both edges is a screen fade.
const CUT_FADE_MS: u64 = 0;

/// The narration channel: which shot it belongs to, and its live handle.
#[derive(Default)]
pub(super) struct CinematicVoice {
    /// `(run, shot index)` of the playing narration. Keyed on the run, not the sequence id:
    /// re-triggering the sequence on screen restarts the picture and must restart the voice.
    shot: Option<(u64, usize)>,
    handle: Option<StreamingSoundHandle<kira::sound::FromFileError>>,
    /// The kit's volume, and the slider its advanced row plays it under.
    level: (f32, Option<SoundCategory>),
}

impl CinematicVoice {
    /// Whether the device is still mixing this voice; a narration shorter than its shot ends
    /// `Stopped` on its own.
    fn is_live(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|h| !matches!(h.state(), kira::sound::PlaybackState::Stopped))
    }

    /// The narration's amplitude. It plays in a group no slider scales, but for the Death Knight's,
    /// whose advanced row moves it to its own (`0x4c6e3e`).
    fn amp(&self, config: &SoundConfig, advanced: &AdvancedSounds) -> f32 {
        let (volume, slider) = self.level;
        volume * slider.map_or(1.0, |c| config.category_amp(c) * advanced.duck(c, None))
    }

    fn stop(&mut self) {
        self.shot = None;
        if let Some(mut h) = self.handle.take() {
            h.stop(mixer::fade(CUT_FADE_MS));
        }
    }
}

pub(super) fn plugin(app: &mut App) {
    // In `Present`, after the cinematic driver in `Input` has settled this frame's shot. Gated on
    // `SoundKits`, which exists only once the install's kits load: without it the bare `ResMut`
    // panics.
    app.add_systems(
        PostUpdate,
        drive_narration
            .in_set(WorldStage::Present)
            .run_if(resource_exists::<SoundKits>),
    );
}

/// The narration channel, plus its line in the voice budget: each stream owner rewrites its own
/// count in `SoundOutput` every frame from its live handle, after the body has settled it.
fn drive_narration(
    cine: Option<Res<Cinematic>>,
    voice: Local<CinematicVoice>,
    out: NonSendMut<SoundOutput>,
    kits: ResMut<SoundKits>,
    assets: Option<Res<WorldAssets>>,
    config: Res<SoundConfig>,
) {
    let (mut voice, mut out, mut kits) = (voice, out, kits);
    narrate(&cine, &mut voice, &mut out, &mut kits, &assets, &config);
    let amp = voice.amp(&config, &out.advanced);
    let moves = voice.level.1.is_some();
    if let Some(h) = voice.handle.as_mut().filter(|_| moves) {
        h.set_volume(mixer::amp_to_db(amp), mixer::glide());
    }
    out.cinematic_streams = usize::from(voice.is_live());
}

fn narrate(
    cine: &Option<Res<Cinematic>>,
    voice: &mut CinematicVoice,
    out: &mut SoundOutput,
    kits: &mut SoundKits,
    assets: &Option<Res<WorldAssets>>,
    config: &SoundConfig,
) {
    let playing = cine.as_deref().and_then(Cinematic::playing_shot);
    let Some((run, index, sound_id)) = playing else {
        // No cinematic, or it just ended or was skipped: cut whatever was narrating.
        voice.stop();
        return;
    };
    if voice.shot == Some((run, index)) {
        return;
    }
    voice.stop();
    voice.shot = Some((run, index));
    if sound_id == 0 {
        return;
    }
    let Some(assets) = assets else { return };
    let Some(mixer_ref) = out.mixer.as_mut() else {
        return;
    };
    let Some((path, kit_vol)) = kits.pick_stream(sound_id) else {
        warn!("cinematic voice: sound {sound_id} has no file");
        return;
    };
    let bytes = {
        let chain = assets.chain.lock_recover();
        chain.read(&path)
    };
    let data = match bytes.and_then(mixer::stream_from_bytes) {
        Ok(d) => d,
        Err(e) => {
            warn!("cinematic voice: {path} — {e:#}");
            return;
        }
    };
    // "Enable Sound" silences it on the master track, which re-reads `SoundConfig::enabled` every
    // frame, never on this starting amp.
    voice.level = (kit_vol, kits.row(sound_id).map(advanced::category));
    let amp = voice.amp(config, &out.advanced);
    match mixer_ref.play_stream(data.volume(mixer::amp_to_db(amp))) {
        Ok(h) => {
            info!("cinematic voice: {path}");
            voice.handle = Some(h);
        }
        Err(e) => warn!("cinematic voice: {path} — {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain narration has no slider; one whose advanced row names one follows it.
    #[test]
    fn a_narration_with_an_advanced_row_takes_its_slider() {
        let config = SoundConfig {
            ambience: 0.25,
            ..default()
        };
        let amp = |slider| {
            let voice = CinematicVoice {
                level: (0.8, slider),
                ..default()
            };
            voice.amp(&config, &AdvancedSounds::default())
        };
        assert_eq!(amp(None), 0.8);
        assert_eq!(amp(Some(SoundCategory::Ambience)), 0.2);
    }

    /// The ducking of a narration's slider lowers it, and one without a slider stays whole
    /// (`0x4cb2a9`, `0x4cb2a3`).
    #[test]
    fn a_ducking_sound_lowers_a_narration_on_its_slider() {
        use super::super::test_rig::{kit, Rig};
        let ducker = benilla_formats::SoundKit {
            advanced_id: 1,
            ..kit(1, 50.0)
        };
        let row = benilla_formats::SoundAdvancedRow {
            id: 1,
            usage: advanced::USAGE_ONCE,
            duck: [0.0, 0.0, 0.25],
            ..Default::default()
        };
        let mut rig = Rig::with([ducker], [row]);
        rig.play(1, None, Default::default());
        rig.frame(0.1);
        for (slider, level) in [(None, 1.0), (Some(SoundCategory::Ambience), 0.25)] {
            let voice = CinematicVoice {
                level: (1.0, slider),
                ..default()
            };
            let config = SoundConfig {
                ambience: 1.0,
                ..default()
            };
            assert_eq!(voice.amp(&config, &rig.out().advanced), level);
        }
    }

    /// A narration's advanced row is a one-shot in 2D that ducks nothing, so the stream is the whole
    /// of it.
    #[test]
    fn the_installs_narrations_need_nothing_else_of_their_rows() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let kits = benilla_formats::load_sound_kit_catalog(&mut chain).expect("SoundEntries");
        let rows = benilla_formats::load_sound_advanced(&mut chain).expect("the rows");
        let mut named = 0;
        // 31 is a narration.
        for kit in kits
            .iter()
            .filter(|k| k.sound_type == 31 && k.advanced_id != 0)
        {
            let row = rows.get(kit.advanced_id).expect("a row");
            named += 1;
            assert_eq!(row.usage, advanced::USAGE_ONCE, "{}", kit.id);
            assert_eq!((row.duck, row.times), ([1.0; 3], [0; 4]), "{}", kit.id);
        }
        assert!(named > 0);
    }
}
