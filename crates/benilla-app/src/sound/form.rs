//! The druid form-leave sound, a leg of our form byte's watch (`0x6da130`).

use bevy::prelude::*;

use benilla_assets::WorldAssets;
use benilla_session::net::SelfPlayer;

use super::kit::{self, KitRef, Priority, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

/// `DruidMorph_Impact_Base` (`0x6da377`).
const LEAVE_KIT: u32 = 10063;

/// The forms whose leaving sounds (`0x6da29f`-`0x6da2bd`): cat, tree, travel, aquatic, bear, dire
/// bear, flight and moonkin. Swift flight (27) is not one.
const SOUNDING_FORMS: [u8; 8] = [1, 2, 3, 4, 5, 8, 29, 31];

/// Our form byte moved from `old` to `new`: the watch's sound, ahead of its updates.
pub(crate) fn form_moved(world: &mut World, old: u8, new: u8) {
    if let Err(e) = world.run_system_cached_with(play_left, (old, new)) {
        warn!("sound(form): {old} -> {new} was not played: {e}");
    }
}

/// Plays where `new` is not shapeshifted (`0x721ca0`: no form or a stance, which Tree of Life and
/// Moonkin are) and `old` is a sounding form. Our own unit's sound (`0x6da2f5`-`0x6da35a`).
#[allow(clippy::too_many_arguments)] // the kit player's state and the form rows
fn play_left(
    In((old, new)): In<(u8, u8)>,
    spells: Option<Res<crate::windows::action::Spells>>,
    self_q: Query<&Transform, With<SelfPlayer>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    out: Option<NonSendMut<SoundOutput>>,
    config: Option<Res<SoundConfig>>,
    listener: Option<Res<AudioListener>>,
) {
    let flags = spells
        .and_then(|s| s.forms.get(&u32::from(new)).map(|f| f.flags))
        .unwrap_or(0);
    if crate::spell::validator::is_shapeshifted(new, flags) || !SOUNDING_FORMS.contains(&old) {
        return;
    }
    #[cfg(test)]
    super::ui::played::note(format!("FormLeft({old})"));
    let (Some(mut kits), Some(assets), Some(mut out), Some(config), Some(listener)) =
        (kits, assets, out, config, listener)
    else {
        return;
    };
    let extras = kit::PlayExtras {
        own: true,
        priority: Priority::OWN,
        ..default()
    };
    if let Err(e) = kit::play_kit_ext(
        &mut kits,
        &assets,
        &mut out,
        &config,
        listener.pos,
        KitRef::Id(LEAVE_KIT),
        self_q.single().ok().map(|t| t.translation),
        SoundCategory::Sfx,
        extras,
    ) {
        debug!("sound(form): {e:#}");
    }
}

#[cfg(test)]
mod tests;
