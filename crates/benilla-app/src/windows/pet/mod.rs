//! The pet system: [`PetBar`], the pet action bar's state, and the app side of
//! `benilla_ui::script::pet`. The usual three commands, four spells and three reactions are server
//! data (vmangos `CharmInfo::InitPetActionBar`), not a layout: a possessed or charmed unit fills
//! the same ten words differently, so nothing here assumes them.

use std::time::Instant;

use bevy::prelude::*;

use benilla_protocol::messages::PetSpells;

use crate::spell::Cooldowns;
use benilla_session::net::{GuidIndex, ObjectStore};

mod bar;
mod drain;
mod menu;
mod net;
pub(crate) mod possess;
mod temp_bar;
mod unit;
mod usable;

pub(crate) use bar::{action_live, bar_live, PetSlotWalk, WalkLent};
// A pet bar press, applied in call order by `crate::ui_host::script_calls`.
pub(crate) use drain::pet_stop_on_old_target_clear;
pub(crate) use drain::{
    plain_press_word, press_plain, send_pet_action, stop_pet_attack, toggle_slot_autocast, PetCast,
    PetPress,
};
#[cfg(test)]
pub(crate) use menu::PET_FLAG_ABANDON;
pub(crate) use menu::{dismiss_step, menu_predicates, run_menu_verb, summon_bars_dismiss, MenuCx};
pub(crate) use net::{set_pet_tail, tame_failure_line};
pub(crate) use temp_bar::{temp_slot_icon, update_pet_temp_bar_step};
pub(crate) use unit::{pet_combat_flag, pet_renamed};

#[cfg(test)]
mod flush_tests;
#[cfg(test)]
mod possess_tests;
#[cfg(test)]
mod press_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod usable_tests;

/// The pet action bar's state. A zero `spells.pet_guid` means no bar: the teardown packet carries
/// only that guid.
#[derive(Resource, Default)]
pub(crate) struct PetBar {
    /// The last `SMSG_PET_SPELLS`, with `SMSG_PET_MODE` and local presses folded in.
    pub(crate) spells: PetSpells,
    /// The setter's cached guid `[0xc234d0]`, read only by its change test (`0x5d6903`) and never written by `SMSG_PET_GUIDS` (`0x5d6550`).
    pub(crate) cached: u64,
    /// The pet's own cooldowns, the list. Seeded from `SMSG_PET_SPELLS`, topped up by
    /// `SMSG_SPELL_COOLDOWN` for the pet's guid, by the pet's own `SMSG_SPELL_GO` and by a press's
    /// GCD. Each mutation but the seed signals where it lands
    /// ([`crate::windows::action::signals`]).
    pub(crate) cooldowns: Cooldowns,
    /// The pet-attacking global `[0xc234dc]`: all of `IsPetAttackActive` and the only thing that lights Attack. Written by the flags field's pet arm after its event (`0x5d30ba`), a possessed Attack press (`0x5d4509`), the stop (`0x5d46c2`) and a new pet's combat test (`0x5d6a80`).
    pub(crate) attacking: bool,
    /// The `PET_BAR_UPDATE`s a press's latch raised, counted (`0x5d300c`, `0x5d3041`): its applier fires one per count as the press returns ([`bar_signals_in_turn`]). Wrapping.
    pub(crate) bar_signals: u32,
    /// The charm or possess expiry, the packet's duration past its arrival; `None` when the
    /// duration is 0, as for a hunter's or warlock's own pet.
    pub(crate) expires: Option<Instant>,
}

/// The controlled-pet list (`[0xc23500]`), which the pet verbs read at call time (`0x5d3a24`).
#[derive(Resource, Default)]
pub(crate) struct PetList(pub(crate) Vec<u64>);

impl PetList {
    /// The head the pet verbs read, `None` for an empty list (`0x5d3a2b`).
    pub(crate) fn head(&self) -> Option<u64> {
        self.0.first().copied()
    }
}

impl PetBar {
    /// A nonzero list head, which `spells.pet_guid` mirrors (`0x5d3723`-`0x5d3737`), with no alive or control check.
    pub(crate) fn has_bar(&self) -> bool {
        self.spells.pet_guid != 0
    }

    /// No pet: every field back to its default, the cooldown list emptied with its counters kept
    /// ([`Cooldowns::clear_silent`]), for the teardown packet and the session end.
    pub(crate) fn clear(&mut self) {
        let mut cooldowns = std::mem::take(&mut self.cooldowns);
        cooldowns.clear_silent();
        *self = Self {
            cooldowns,
            ..Default::default()
        };
    }
}

/// The `PET_BAR_UPDATE`s a press raised since `before`, the bar's signal count then, in turn on `ui`.
pub(crate) fn bar_signals_in_turn(
    ui: &mut crate::ui_host::script::live::UiEvents,
    before: u32,
    now: u32,
) {
    for _ in 0..now.wrapping_sub(before) {
        ui.fire("PET_BAR_UPDATE", Vec::new());
    }
}

pub(crate) struct UiPetPlugin;

impl Plugin for UiPetPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.init_resource::<PetBar>()
            .init_resource::<PetList>()
            .init_resource::<possess::PossessSpell>()
            .init_resource::<possess::WorldEntryPetStep>()
            .add_systems(
                Update,
                // The old-target clear after the press pass whose selects move the target, in the input pass.
                pet_stop_on_old_target_clear
                    .in_set(crate::game_loop::GameLoop::Input)
                    .after(crate::ui_host::script::UiPress),
            );
    }
}

/// The unit behind [`PetBar`]'s cached guid, plus our own guid for the ownership tests the
/// reference makes before trusting the pet's fields, and the usability predicate every pet-bar verb
/// the reference guards asks of them ([`PetUnit::usable_pet`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PetUnit<'w, 's> {
    index: Res<'w, GuidIndex>,
    stores: Query<'w, 's, &'static ObjectStore>,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
    self_guid: Res<'w, benilla_session::net::SelfGuid>,
    /// Our seat, whose vehicle is the transport the predicate asks after.
    seat: Query<
        'w,
        's,
        &'static crate::units::vehicle::Passenger,
        With<benilla_session::net::SelfPlayer>,
    >,
    /// The pet's own seat and `SummonProperties.dbc`, the active test's reads (`0x802ce8`, `0x802d6e`).
    seats: Query<'w, 's, &'static crate::units::vehicle::Passenger>,
    summons: Option<Res<'w, crate::spell::SummonSlots>>,
}

impl PetUnit<'_, '_> {
    /// The pet's descriptor, `None` while its object is not streamed: the reference's "no pet".
    pub(crate) fn store(&self, pet_guid: u64) -> Option<&ObjectStore> {
        let e = *self.index.0.get(&pet_guid)?;
        self.stores.get(e).ok()
    }

    /// The pet's aura table, `None` while its object is not streamed or holds no aura yet.
    pub(crate) fn auras(&self, pet_guid: u64) -> Option<&crate::units::unit_auras::UnitAuras> {
        let e = *self.index.0.get(&pet_guid)?;
        self.auras.get(e).ok()
    }

    /// The active test on the pet unit (`0x5d42fa`, `0x5d4ff0` -> `0x802cb0`): false while its object is not streamed (`0x802cbf`), and never the early form cancel, the active player's alone (`0x802e0e`).
    pub(crate) fn spell_active(
        &self,
        pet_guid: u64,
        spell_id: u32,
        d: &benilla_formats::SpellDisplay,
        catalog: &benilla_formats::SpellCatalog,
    ) -> bool {
        use crate::windows::action::toggle::{is_active_spell, own_vehicle, ActiveUnit};
        let Some(&e) = self.index.0.get(&pet_guid) else {
            return false;
        };
        let Ok(store) = self.stores.get(e) else {
            return false;
        };
        let vehicle = self.seats.get(e).ok().and_then(|p| self.store(p.vehicle));
        let vehicle = own_vehicle(vehicle.map(|v| &v.0), self.self_guid.0);
        let unit = ActiveUnit::other(&store.0, self.auras.get(e).ok(), vehicle);
        let summons = self
            .summons
            .as_deref()
            .map_or(&*crate::windows::companion::EMPTY_SUMMONS, |s| &s.0);
        is_active_spell(spell_id, d, unit, catalog, summons)
    }

    /// The active player's descriptor, `None` while its object is not streamed: the lookup the
    /// usability predicate makes on the client's player guid (typemask `0x10`).
    pub(crate) fn player_store(&self) -> Option<&ObjectStore> {
        self.store(self.self_guid.0?)
    }

    /// The pet's entity under [`Self::store`]'s contract, for the pet paper doll's model.
    pub(crate) fn entity(&self, pet_guid: u64) -> Option<Entity> {
        let e = *self.index.0.get(&pet_guid)?;
        self.stores.contains(e).then_some(e)
    }
}
