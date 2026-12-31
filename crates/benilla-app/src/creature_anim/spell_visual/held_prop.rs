//! Held props: the state kits of `SpellVisual` flag-0x8 rows, which show only while the unit's
//! weapons are stowed, no cast is held and the playing clip allows it (`0x720400`).

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use benilla_formats::SpellVisualCatalog;

use super::super::sheath::VisualSheath;
use super::super::{AnimDriver, CastHold};
use super::{
    clear_spell_effects, resolve_stages, SpellEffectClear, SpellKitFx, SpellKitSound, SpellVisuals,
};
use crate::aura_visual::AuraProc;
use crate::net::ObjectStore;
use crate::unit_auras::UnitAuras;

/// The props [`gate_held_props`] has cleared, and the plays it asks [`super::arm_aura_state_fx`] for.
#[derive(Resource, Default)]
pub(crate) struct HandProps {
    cleared: EntityHashMap<Vec<u32>>,
    replays: Vec<(Entity, u32)>,
}

impl HandProps {
    /// A state kit played: its models are up until the gate clears them.
    pub(super) fn played(&mut self, entity: Entity, spell_id: u32) {
        if let Some(cleared) = self.cleared.get_mut(&entity) {
            cleared.retain(|&s| s != spell_id);
        }
    }

    pub(super) fn take_replays(&mut self) -> Vec<(Entity, u32)> {
        std::mem::take(&mut self.replays)
    }
}

/// The unit's aura spells whose state kit is a held prop, in slot order (`0x720490`-`0x720541`).
fn prop_spells(
    auras: &UnitAuras,
    spells: &crate::ui_action::Spells,
    visuals: &SpellVisualCatalog,
) -> Vec<u32> {
    let mut slots: Vec<(u8, u32)> = auras
        .iter()
        .map(|a| (a.slot, a.spell_id))
        .chain(auras.inactive().map(|(slot, spell_id, _)| (slot, spell_id)))
        .filter(|&(_, spell_id)| {
            resolve_stages(spells, visuals, spell_id, || None)
                .is_some_and(|s| s.state_kit_needs_stowed() && visuals.kit(s.state).is_some())
        })
        .collect();
    slots.sort_unstable();
    slots.into_iter().map(|(_, spell_id)| spell_id).collect()
}

/// Clear a unit's props with every effect of their spells while a condition fails (`0x743b40` at
/// `0x720667`), and play the first slot's kit again once all three hold (`0x720579`).
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn gate_held_props(
    units: Query<(
        Entity,
        &UnitAuras,
        &AnimDriver,
        Option<&ObjectStore>,
        Option<&CastHold>,
        Option<&VisualSheath>,
    )>,
    visuals: Option<Res<SpellVisuals>>,
    spells: Option<Res<crate::ui_action::Spells>>,
    mut props: ResMut<HandProps>,
    mut fx: MessageWriter<SpellKitFx>,
    mut procs: MessageWriter<AuraProc>,
    mut sounds: MessageWriter<SpellKitSound>,
    mut clears: MessageWriter<SpellEffectClear>,
) {
    let (Some(visuals), Some(spells)) = (visuals.as_deref(), spells.as_deref()) else {
        return;
    };
    let HandProps { cleared, replays } = &mut *props;
    cleared.retain(|&e, _| units.contains(e));
    for (entity, auras, driver, store, cast, visual_sheath) in &units {
        // A driver that has not committed a sheath state yet has nothing to judge.
        let Some(sheath) = driver.sheath_state() else {
            continue;
        };
        // A stow asks as the weapon reaches the body (`0x7311d7`, `0x72baa2`), not at the press.
        let in_hand = sheath != 0 || visual_sheath.is_some_and(|v| v.0 != [0, 0]);
        // A channel's hold is not a held cast (`[unit+0xa60]`).
        let channel = store.map_or(0, |s| s.0.unit_channel_spell());
        let casting = cast.is_some_and(|h| h.spell_id != channel);
        let hide = in_hand || casting || !driver.clip_allows_props;
        // Allowed and nothing down is most units on most frames: no aura needs a look.
        if !hide && !cleared.contains_key(&entity) {
            continue;
        }
        let held = prop_spells(auras, spells, &visuals.0);
        if held.is_empty() {
            cleared.remove(&entity);
            continue;
        }
        if hide {
            let down = cleared.entry(entity).or_default();
            for spell_id in held {
                if down.contains(&spell_id) {
                    continue;
                }
                down.push(spell_id);
                clear_spell_effects(
                    &mut fx,
                    &mut procs,
                    &mut sounds,
                    &mut clears,
                    entity,
                    spell_id,
                );
            }
        } else if cleared.remove(&entity).is_some_and(|down| !down.is_empty()) {
            // One kit only: the flag that says a prop is up is set by the first (`0x72057e`).
            replays.push((entity, held[0]));
        }
    }
}
