//! Zone reverb: the area's EAX preset on the mixer's reverb send.
//!
//! The zone sound slots' reverb ids (`0x4c86b0` writes slot 0 and `0x4c86d0` slot 9; `0x4cbe70`
//! writes slot 1) → the selector `0x4c8590` walks slots 10 down to 0, slot 9 only while underwater
//! and slot 8 only outdoors → `SoundProviderPreferences.dbc`, whose EAX listener properties are
//! used raw → `Mixer::set_reverb`, applied instantly on change.
//!
//! Only 3D-open channels (flag bit 27) whose kit has a nonzero `SoundEntries.EAXDef` reach the send
//! (the gate is `Mixer::play_3d`); 2D, UI, music and ambience stay dry. The chain is gated on the
//! `SoundReverb` CVar, off by default ([`SoundConfig::reverb`] says why).

use bevy::prelude::*;

use benilla_formats::SoundProviderCatalog;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_world::schedule::WorldStage;

use super::zone_slots::ZoneSoundSlots;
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

/// The reverb selector (`0x4c8590`): the selected `SoundProviderPreferences` id, 0 when none.
fn selected_provider(slots: Option<&ZoneSoundSlots>, underwater: bool) -> i32 {
    slots.map_or(0, |s| s.desired_reverb(underwater))
}

/// Resolve the preset for the selected reverb slot, and hand the row to the mixer.
fn zone_reverb(
    mut applied: ResMut<AppliedPreset>,
    mut out: NonSendMut<SoundOutput>,
    world: benilla_world::world_point::WorldPoint,
    providers: Option<Res<SoundProviders>>,
    config: Res<SoundConfig>,
    slots: Option<Res<ZoneSoundSlots>>,
) {
    let Some(providers) = providers else {
        return;
    };
    // With `SoundReverb` off no preset reaches the backend. Flipping the CVar re-applies here, like
    // the callback.
    let pref = if config.enabled && config.reverb {
        u32::try_from(selected_provider(
            slots.as_deref(),
            world.submersion().is_water(),
        ))
        .unwrap_or(0)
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
                .in_set(WorldStage::Present)
                .after(super::weather::track_weather_kit),
        )
        .add_systems(
            OnExit(crate::char_select::ClientState::InWorld),
            leave_world,
        );
}

#[cfg(test)]
mod tests {
    use super::selected_provider;
    use crate::sound::zone_slots::{ZoneSoundSlots, SLOT_AREA, SLOT_WEATHER, SLOT_WORLD_STATE};

    /// `0x78e9a0` writes the dry provider into slot 0 at `0x4c86b0` and the underwater one into
    /// slot 9 at `0x4c86d0`; the selector `0x4c8590` takes the highest set slot, slot 9 only
    /// underwater and slot 8 only outdoors.
    #[test]
    fn the_reverb_preset_is_the_highest_selected_slot() {
        let mut slots = ZoneSoundSlots::default();
        assert_eq!(selected_provider(Some(&slots), false), 0);
        assert_eq!(selected_provider(None, false), 0);
        slots.set_reverb(SLOT_AREA, 75);
        slots.set_underwater_reverb(11);
        assert_eq!(selected_provider(Some(&slots), false), 75, "dry");
        assert_eq!(selected_provider(Some(&slots), true), 11, "submerged");
        slots.set_reverb(SLOT_WORLD_STATE, 84);
        assert_eq!(
            selected_provider(Some(&slots), false),
            84,
            "slot 1 outranks slot 0"
        );
        slots.set_reverb(SLOT_WEATHER, 5);
        assert_eq!(
            selected_provider(Some(&slots), false),
            5,
            "slot 8 outranks slot 1"
        );
        slots.set_player_inside(true);
        assert_eq!(
            selected_provider(Some(&slots), false),
            84,
            "slot 8 is skipped indoors"
        );
        slots.set_reverb(SLOT_WEATHER, -1);
        slots.set_reverb(SLOT_WORLD_STATE, -1);
        slots.set_underwater_reverb(-1);
        assert_eq!(selected_provider(Some(&slots), true), 75);
    }

    /// The reverb selector returns 0 for no preset; the catalog has no row 0, so 0 is dry.
    #[test]
    fn the_install_has_no_preset_row_zero() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let providers =
            benilla_formats::load_sound_provider_catalog(&mut chain).expect("providers");
        assert!(
            providers.get(0).is_none(),
            "id 0 is the selector's no-reverb value, not a preset"
        );
    }
}
