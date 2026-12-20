//! Zone reverb: the area's EAX preset on the mixer's reverb send.
//!
//! The sound state the zone step resolved (`0x78e9a0` at `0x78f15b`: the effective
//! `SoundProviderPreferences` dry and underwater ids of the group, whole-WMO or area rows) →
//! `SoundProviderPreferences.dbc`, whose EAX listener properties are used raw →
//! `Mixer::set_reverb`, applied instantly on change. Submerged, the underwater column wins.
//!
//! Only 3D-open channels (flag bit 27) whose kit has a nonzero `SoundEntries.EAXDef` reach the send
//! (the gate is `Mixer::play_3d`); 2D, UI, music and ambience stay dry. The chain is gated on the
//! `SoundReverb` CVar, off by default ([`SoundConfig::reverb`] says why).

use bevy::prelude::*;

use benilla_formats::SoundProviderCatalog;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_world::schedule::WorldStage;

use super::{SoundConfig, SoundOutput};

/// The reverb-preset catalog.
#[derive(Resource)]
pub(crate) struct SoundProviders(pub(crate) SoundProviderCatalog);

fn load_providers(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_sound_provider_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} reverb presets", cat.len());
            commands.insert_resource(SoundProviders(cat));
        }
        Err(e) => warn!("sound: reverb presets failed to load: {e:#}"),
    }
}

/// The applied preset, so the send is retuned only on change: 0 is none, `None` re-applies
/// whatever resolves next.
#[derive(Resource, Default)]
struct AppliedPreset(Option<u32>);

/// The provider id for the submersion column: the zone step's effective `sound_provider`
/// (`0x78e9a0` writes the dry id at `0x4c86b0` and the underwater id at `0x4c86d0`), 0 for none.
fn step_provider(state: Option<&crate::area::ZoneSoundState>, submerged: bool) -> u32 {
    state.map_or(0, |s| s.sound_provider[usize::from(submerged)])
}

/// Resolve the preset for the zone step's provider and submersion, and hand the row to the mixer.
fn zone_reverb(
    mut applied: ResMut<AppliedPreset>,
    mut out: NonSendMut<SoundOutput>,
    world: benilla_world::world_point::WorldPoint,
    providers: Option<Res<SoundProviders>>,
    config: Res<SoundConfig>,
    state: Option<Res<crate::area::ZoneSoundState>>,
) {
    let Some(providers) = providers else {
        return;
    };
    // With `SoundReverb` off no preset reaches the backend. Flipping the CVar re-applies here, like
    // the callback.
    let pref = if config.enabled && config.reverb {
        step_provider(state.as_deref(), world.submersion().is_water())
    } else {
        0
    };
    if applied.0 == Some(pref) {
        return;
    }
    let Some(mixer) = out.mixer.as_mut() else {
        return;
    };
    let preset = (pref != 0).then(|| providers.0.get(pref)).flatten();
    if pref != 0 && preset.is_none() {
        warn!("reverb: unknown preset {pref}");
    }
    if let Some(p) = preset {
        info!("reverb: {} (decay {:.2}s)", p.name, p.decay_time);
    } else if applied.0.map(|p| p != 0).unwrap_or(false) {
        info!("reverb: off");
    }
    mixer.set_reverb(preset);
    applied.0 = Some(pref);
}

/// `OnExit(InWorld)`: dry the send and forget the latch, so the next login re-applies.
fn leave_world(mut applied: ResMut<AppliedPreset>, mut out: NonSendMut<SoundOutput>) {
    if applied.0.take().is_some_and(|p| p != 0) {
        info!("reverb: off (left world)");
        if let Some(mixer) = out.mixer.as_mut() {
            mixer.set_reverb(None);
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.init_resource::<AppliedPreset>()
        .add_systems(Startup, load_providers.after(AssetSet::Open))
        .add_systems(
            PostUpdate,
            zone_reverb
                .run_if(super::world_audio_live)
                .in_set(WorldStage::Present),
        )
        .add_systems(
            OnExit(crate::char_select::ClientState::InWorld),
            leave_world,
        );
}

#[cfg(test)]
mod tests {
    use super::step_provider;
    use crate::area::ZoneSoundState;

    /// `0x78e9a0` writes the dry provider id at `0x4c86b0` and the underwater id at `0x4c86d0`:
    /// the reverb picks the submersion column of that zone-step state and nothing per frame.
    #[test]
    fn the_reverb_preset_is_the_zone_steps_provider_for_the_submersion_column() {
        let state = ZoneSoundState {
            sound_provider: [75, 11],
            ..ZoneSoundState::default()
        };
        assert_eq!(step_provider(Some(&state), false), 75, "dry");
        assert_eq!(step_provider(Some(&state), true), 11, "submerged");
        assert_eq!(step_provider(None, false), 0);
        assert_eq!(step_provider(None, true), 0);
    }
}
