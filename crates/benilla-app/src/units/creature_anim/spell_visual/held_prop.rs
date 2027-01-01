//! Held props: the state kits of `SpellVisual` flag-0x8 rows, which show only while the unit's
//! weapons are stowed, no cast is held and the playing clip allows it (`0x720400`).

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use benilla_formats::SpellVisualCatalog;

use super::super::sheath::VisualSheath;
use super::super::{AnimDriver, CastHold};
use super::{
    clear_spell_effects, resolve_kit, resolve_kit_effects, resolve_stages, state_stage, FxClass,
    SpellEffectClear, SpellKitFx, SpellKitSound, SpellVisuals,
};
use crate::spell::aura_visual::AuraProc;
use crate::units::unit_auras::UnitAuras;
use benilla_session::net::ObjectStore;

/// The units whose props [`gate_held_props`] hides.
#[derive(Resource, Default)]
pub(crate) struct HandProps {
    hidden: EntityHashMap<Hidden>,
}

/// One hidden unit's cleared prop spells; `settled` until another state kit plays on it.
#[derive(Default)]
struct Hidden {
    cleared: Vec<u32>,
    settled: bool,
}

impl HandProps {
    /// A state kit played: its models are up until the gate clears them.
    pub(super) fn played(&mut self, entity: Entity, spell_id: u32) {
        if let Some(hidden) = self.hidden.get_mut(&entity) {
            hidden.cleared.retain(|&s| s != spell_id);
            hidden.settled = false;
        }
    }
}

/// The unit's aura spells whose state kit is a held prop, in slot order (`0x720490`-`0x720541`).
fn prop_spells(
    auras: &UnitAuras,
    spells: &crate::windows::action::Spells,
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
/// `0x720667`), and play the first slot's kit again once all three hold (`0x720579`), without its
/// anim (`0x720572`); these rows' kits carry models alone.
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
    spells: Option<Res<crate::windows::action::Spells>>,
    mut props: ResMut<HandProps>,
    mut fx: MessageWriter<SpellKitFx>,
    mut procs: MessageWriter<AuraProc>,
    mut sounds: MessageWriter<SpellKitSound>,
    mut clears: MessageWriter<SpellEffectClear>,
) {
    let (Some(visuals), Some(spells)) = (visuals.as_deref(), spells.as_deref()) else {
        return;
    };
    let hidden = &mut props.hidden;
    hidden.retain(|&e, _| units.contains(e));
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
        if hide {
            let down = hidden.entry(entity).or_default();
            if std::mem::replace(&mut down.settled, true) {
                continue;
            }
            for spell_id in prop_spells(auras, spells, &visuals.0) {
                if down.cleared.contains(&spell_id) {
                    continue;
                }
                down.cleared.push(spell_id);
                clear_spell_effects(
                    &mut fx,
                    &mut procs,
                    &mut sounds,
                    &mut clears,
                    entity,
                    spell_id,
                );
            }
            continue;
        }
        if hidden.remove(&entity).is_none_or(|d| d.cleared.is_empty()) {
            continue;
        }
        // One kit only: the flag that says a prop is up is set by the first (`0x72057e`).
        let Some(&spell_id) = prop_spells(auras, spells, &visuals.0).first() else {
            continue;
        };
        let Some(kit) = resolve_kit(spells, &visuals.0, spell_id, |s| s.state, || None) else {
            continue;
        };
        let effects = resolve_kit_effects(&visuals.0, &kit);
        if !effects.is_empty() {
            fx.write(SpellKitFx::Begin {
                entity,
                spell_id,
                persistent: true,
                class: FxClass::AuraState,
                stage: state_stage(&kit),
                effects,
            });
        }
    }
}
