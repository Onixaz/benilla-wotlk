//! Draw and stow sounds, as 12340's sheathe-sound play (`0x4d07b0`) picks them: the moved
//! item's `Material.dbc` row names the kit, `SheatheSoundID` to stow and `UnsheatheSoundID` to draw,
//! played 2 yd above the unit. The material rides `SMSG_ITEM_QUERY_SINGLE_RESPONSE` into
//! `Wielded` for players; a creature's reads 0.
//!
//! The trigger is [`SheathSwapMessage`], fired once per arm as that arm's sheath one-shot crosses
//! its swap point. Snap transitions (attack auto-draw, reactive stows, remote units) are silent,
//! as the reference's instant paths play no clip. It is not the `$SHL`/`$SHR` anim tags: HipSheath
//! (90, every one-hand draw) carries no sound events.

use bevy::prelude::*;

use crate::units::creature_anim::{SheathSwapMessage, Wielded};
use benilla_assets::WorldAssets;
use benilla_session::net::{ActiveMover, NetEntity};
use benilla_world::schedule::WorldStage;

use super::kit::{play_kit_ext, KitRef, PlayExtras, Priority, SoundCategory, SoundKits};
use super::{AudioListener, Materials, SoundConfig, SoundOutput};

/// The lift over the unit's position the sound plays at (yd, `[0xa4040c]` at `0x4d07ff`).
const SOUND_LIFT: f32 = 2.0;

fn sheathe_sounds(
    mut swaps: MessageReader<SheathSwapMessage>,
    units: Query<(&Transform, &Wielded, Has<ActiveMover>), With<NetEntity>>,
    materials: Option<Res<Materials>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if swaps.is_empty() {
        return;
    }
    let (Some(materials), Some(mut kits), Some(assets)) = (materials, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for swap in swaps.read() {
        let Ok((transform, wielded, moved)) = units.get(swap.entity) else {
            continue;
        };
        // One message per arm, naming the slot that moved: a sword-and-board draw is two sounds,
        // and a melee → ranged toggle's second movement rings the bow.
        // The weapon getter with the disarm on (`0x732500`): a hidden hand is silent.
        let item = match swap.slot {
            0 => wielded.armed_main(),
            1 => wielded.armed_off(),
            _ => wielded.armed_ranged(),
        };
        if item.is_none() {
            continue; // an empty slot is silent
        }
        let material = u32::from(wielded.materials[usize::from(swap.slot).min(2)]);
        let Some(kit) = materials.0.sheathe_kit(material, !swap.drawing) else {
            continue;
        };
        debug!(
            "sheathe: slot {} material {material} drawing {} kit {kit}",
            swap.slot, swap.drawing
        );
        if let Err(e) = play_kit_ext(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Id(kit),
            Some(transform.translation + Vec3::Y * SOUND_LIFT),
            SoundCategory::Sfx,
            PlayExtras {
                priority: Priority::of_own(moved), // `0x732604`, `0x4d0823`
                ..default()
            },
        ) {
            warn!("sheathe (kit {kit}): {e:#}");
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(
        PostUpdate,
        sheathe_sounds
            .in_set(super::SoundPlays)
            .in_set(WorldStage::Present),
    );
}
