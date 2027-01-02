//! The spellbook's cooldown signals (`0x53bac0`): `ACTIONBAR_UPDATE_COOLDOWN` (`0x5a7cc0`),
//! `UPDATE_SHAPESHIFT_COOLDOWN` while the stance bar lists a form (`0x53bac5`), then
//! `SPELL_UPDATE_COOLDOWN`. Every site that writes a cooldown list runs them, then the usable
//! update when the write was on hold, then its list's own signal: the bags' `BAG_UPDATE_COOLDOWN`
//! (`0x5d6f10`) after the player's list, the pet bar's `PET_BAR_UPDATE_COOLDOWN` (`0x5d3090`)
//! after the pet's.
//!
//! The selection update (`0x53b480`) is the bar's `ACTIONBAR_UPDATE_STATE` (`0x5a7cb0`), then
//! `CURRENT_SPELL_CAST_CHANGED`: our cast's start visuals (`0x80b573`, `0x806961`) and its finish
//! (`0x8054f0`), the targeting cursor's arm (`0x80d806`), and the form, override-spell and init
//! sites (`0x6da389`, `0x6d1c58`, `0x6e805e`) run it.

use bevy::prelude::*;

use benilla_ui::script::{ScriptValue, UiScript};

use crate::ui_host::script::live::UiEvents;

use super::usable_cache::{self, Pass, UsableCaches};
use benilla_ui::frames::action::errors::UiError;

/// The caller's ordered stream: a signal or line fires in turn with the write or refusal that raised it, as the display (`0x5216f0`) runs inside the refusing code; a press's edges fire at their step with the `World` lent.
pub(crate) trait SignalSink {
    fn signal(&mut self, event: &'static str);

    /// Raise `event` with `args` here, in turn with the rest.
    fn fire(&mut self, event: &'static str, args: Vec<ScriptValue>);

    /// Unlock the held item `guid` here, in turn with the rest (`0x513770`).
    fn unlock_item(&mut self, guid: u64);

    /// Set the looted game object `guid` ready here, in turn with the rest (`0x70f7d0` at
    /// `0x58971c`).
    fn ready_game_object(&mut self, guid: u64);

    /// Our loot's play or re-pick of our base here, in turn with the rest (`0x6cede1`); a sink with
    /// no body to pose drops it.
    fn loot_repicks(&mut self) {}

    /// Play `kit` here, in turn with the rest; a sink no passed attack pick runs on drops it.
    fn sound(&mut self, kit: &'static str) {
        let _ = kit;
    }

    /// Play the pickup kit of the item display `display_id` here, in turn with the rest
    /// (`0x4d0090`); a sink no loot is taken on drops it.
    fn item_pickup(&mut self, display_id: u32) {
        let _ = display_id;
    }

    /// Show `line` here: its sound, then its event or its chat line.
    fn line(&mut self, line: UiError);

    /// Queue the bind-confirm stash after `LOOT_BIND_CONFIRM` runs (`0x588f90`); returns `true`
    /// when deferred onto an async event queue so the caller skips an immediate write.
    fn post_bind_confirm(&mut self, index: u32) -> bool {
        let _ = index;
        false
    }

    /// Cancel every pending record of `spell_id` but `except` here, in turn (`0x806440`), and
    /// queue the cancel's tail after its events (`0x8075ea`-`0x80763c`); false when the sink
    /// cannot, and the caller queues it on its commands.
    fn cancel_auto_repeat_records(&mut self, spell_id: u32, except: Option<(u32, u8)>) -> bool {
        let _ = (spell_id, except);
        false
    }
}

impl SignalSink for UiEvents {
    fn signal(&mut self, event: &'static str) {
        UiEvents::fire(self, event, Vec::new());
    }

    fn fire(&mut self, event: &'static str, args: Vec<ScriptValue>) {
        UiEvents::fire(self, event, args);
    }

    fn unlock_item(&mut self, guid: u64) {
        self.world(move |world| crate::windows::loot::unlock_item_now(world, guid));
    }

    fn ready_game_object(&mut self, guid: u64) {
        self.world(move |world| crate::game_world::go_anim::ready_looted_go(world, guid));
    }

    fn loot_repicks(&mut self) {
        self.world(crate::units::creature_anim::repick_ours);
    }

    fn sound(&mut self, kit: &'static str) {
        self.write(move |script| script.play_sound_kit(kit));
    }

    fn item_pickup(&mut self, display_id: u32) {
        self.world(move |world| crate::sound::play_item_pickup(world, display_id));
    }

    fn line(&mut self, line: UiError) {
        super::show_in_turn(self, "ui_lines", line);
    }

    fn cancel_auto_repeat_records(&mut self, spell_id: u32, except: Option<(u32, u8)>) -> bool {
        self.world(move |world| {
            crate::spell::cancel_auto_repeat_records_and_tail(world, spell_id, except);
        });
        true
    }

    fn post_bind_confirm(&mut self, index: u32) -> bool {
        self.world(move |world| {
            if let Some(mut loot) = world.get_resource_mut::<crate::windows::loot::LootState>() {
                loot.stash_bind_confirm(index);
            }
        });
        true
    }
}

impl SignalSink for UiScript {
    fn signal(&mut self, event: &'static str) {
        self.fire_event(event, Vec::new());
    }

    fn fire(&mut self, event: &'static str, args: Vec<ScriptValue>) {
        self.fire_event(event, args);
    }

    /// The unlock, its edge and usable update raised into the VM here.
    fn unlock_item(&mut self, guid: u64) {
        let moved = crate::ui_host::script::safe_world::with_world(|world| {
            crate::windows::loot::unlock_item_args(world, guid)
        })
        .flatten();
        crate::windows::items::watch::lock_moved_now(self, false, moved);
    }

    fn ready_game_object(&mut self, guid: u64) {
        crate::ui_host::script::safe_world::with_world(|world| {
            crate::game_world::go_anim::ready_looted_go(world, guid)
        });
    }

    fn loot_repicks(&mut self) {
        crate::ui_host::script::safe_world::with_world(crate::units::creature_anim::repick_ours);
    }

    fn sound(&mut self, kit: &'static str) {
        self.play_sound_kit(kit);
    }

    fn item_pickup(&mut self, display_id: u32) {
        crate::ui_host::script::safe_world::with_world(|world| {
            crate::sound::play_item_pickup(world, display_id)
        });
    }

    fn line(&mut self, line: UiError) {
        // The sound goes first whatever the text (`0x52172d`), so an unresolved line still sounds.
        let text = super::ui_error_text(&line, &|key| self.lua().globals().get::<String>(key).ok())
            .unwrap_or_default();
        self.show_text(line.key, text);
    }

    fn cancel_auto_repeat_records(&mut self, spell_id: u32, except: Option<(u32, u8)>) -> bool {
        crate::ui_host::script::safe_world::with_world(|world| {
            crate::spell::cancel_auto_repeat_records_and_tail(world, spell_id, except);
        })
        .is_some()
    }
}

/// The sink of a system that holds no VM: its signals join the handler queue in order and fire once
/// the system's commands apply ([`Self::flush`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct QueuedSignals<'w> {
    ui: Option<ResMut<'w, UiEvents>>,
}

impl SignalSink for QueuedSignals<'_> {
    fn signal(&mut self, event: &'static str) {
        if let Some(ui) = self.ui.as_mut() {
            ui.fire(event, Vec::new());
        }
    }

    fn fire(&mut self, event: &'static str, args: Vec<ScriptValue>) {
        if let Some(ui) = self.ui.as_mut() {
            ui.fire(event, args);
        }
    }

    fn unlock_item(&mut self, guid: u64) {
        if let Some(ui) = self.ui.as_mut() {
            SignalSink::unlock_item(&mut **ui, guid);
        }
    }

    fn ready_game_object(&mut self, guid: u64) {
        if let Some(ui) = self.ui.as_mut() {
            SignalSink::ready_game_object(&mut **ui, guid);
        }
    }

    fn loot_repicks(&mut self) {
        if let Some(ui) = self.ui.as_mut() {
            SignalSink::loot_repicks(&mut **ui);
        }
    }

    fn item_pickup(&mut self, display_id: u32) {
        if let Some(ui) = self.ui.as_mut() {
            SignalSink::item_pickup(&mut **ui, display_id);
        }
    }

    fn post_bind_confirm(&mut self, index: u32) -> bool {
        self.ui
            .as_mut()
            .is_some_and(|ui| SignalSink::post_bind_confirm(&mut **ui, index))
    }

    fn line(&mut self, line: UiError) {
        if let Some(ui) = self.ui.as_mut() {
            ui.line(line);
        }
    }

    fn cancel_auto_repeat_records(&mut self, spell_id: u32, except: Option<(u32, u8)>) -> bool {
        self.ui
            .as_mut()
            .is_some_and(|ui| ui.cancel_auto_repeat_records(spell_id, except))
    }
}

impl QueuedSignals<'_> {
    /// Fire what the system signalled once its commands apply.
    pub(crate) fn flush(&self, ecs: &mut Commands) {
        if self.ui.as_ref().is_some_and(|ui| !ui.is_empty()) {
            ecs.queue(crate::ui_host::script::live::fire_handler_events);
        }
    }
}

/// A test's record of what fired, in order: a line by its key.
impl SignalSink for Vec<&'static str> {
    fn signal(&mut self, event: &'static str) {
        self.push(event);
    }

    fn fire(&mut self, event: &'static str, _: Vec<ScriptValue>) {
        self.push(event);
    }

    fn unlock_item(&mut self, _: u64) {
        self.push("<unlock>");
    }

    fn ready_game_object(&mut self, _: u64) {
        self.push("<go ready>");
    }

    fn line(&mut self, line: UiError) {
        self.push(line.key);
    }
}

/// A test's record of the lines shown, in order; signals are not recorded.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct LinesSeen(pub(crate) Vec<UiError>);

#[cfg(test)]
impl SignalSink for LinesSeen {
    fn signal(&mut self, _: &'static str) {}

    fn fire(&mut self, _: &'static str, _: Vec<ScriptValue>) {}

    fn unlock_item(&mut self, _: u64) {}

    fn ready_game_object(&mut self, _: u64) {}

    fn line(&mut self, line: UiError) {
        self.0.push(line);
    }
}

/// The list signal that ends a cooldown site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tail {
    /// None: the start cooldown's clear (`0x80476d`), the ranged reset (`0x807364`), the player's
    /// own start (`0x805ed6`).
    None,
    /// The player's list: `BAG_UPDATE_COOLDOWN`.
    Bags,
    /// The pet's list: `PET_BAR_UPDATE_COOLDOWN`.
    Pet,
}

impl Tail {
    /// The tail of a site that names its list by index: the pet's for 1, else the bags'.
    pub(crate) fn of_list(pet: bool) -> Self {
        if pet {
            Tail::Pet
        } else {
            Tail::Bags
        }
    }

    fn event(self) -> Option<&'static str> {
        match self {
            Tail::None => None,
            Tail::Bags => Some("BAG_UPDATE_COOLDOWN"),
            Tail::Pet => Some("PET_BAR_UPDATE_COOLDOWN"),
        }
    }
}

/// The selection update's events (`0x53b480`).
pub(crate) const SELECTION: [&str; 2] = ["ACTIONBAR_UPDATE_STATE", "CURRENT_SPELL_CAST_CHANGED"];

/// The selection update in a handler's turn.
pub(crate) fn selection(ui: &mut UiEvents) {
    for event in SELECTION {
        ui.fire(event, Vec::new());
    }
}

/// `0x53bac0`'s events, `stances` whether the stance bar lists a form (`[0xbe8e28]`).
pub(crate) fn spellbook_events(stances: bool) -> impl Iterator<Item = &'static str> {
    [
        Some("ACTIONBAR_UPDATE_COOLDOWN"),
        stances.then_some("UPDATE_SHAPESHIFT_COOLDOWN"),
        Some("SPELL_UPDATE_COOLDOWN"),
    ]
    .into_iter()
    .flatten()
}

/// Whether the stance bar lists a form, as the cooldown signals read it.
fn stances_listed(world: &World) -> bool {
    world
        .get_resource::<UsableCaches>()
        .is_some_and(UsableCaches::lists_forms)
}

/// `0x53bac0` alone, in a handler's turn.
pub(crate) fn spellbook(ui: &mut UiEvents) {
    ui.world(|world: &mut World| {
        let stances = stances_listed(world);
        if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
            for event in spellbook_events(stances) {
                ui.fire(event, Vec::new());
            }
        }
    });
}

/// One cooldown site in a handler's turn: the spellbook's signals, the usable update when
/// `usable`, then `tail`.
pub(crate) fn cooldown_site(ui: &mut UiEvents, usable: bool, tail: Tail) {
    spellbook(ui);
    if usable {
        ui.world(usable_cache::step(Pass::Full));
    }
    if let Some(event) = tail.event() {
        ui.fire(event, Vec::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The auto-repeating spell's setter (`0x800a00`): the same spell is a no-op, a new one signals
    /// the start, even over a running one; the cancel (`0x807560`) signals the stop only while one
    /// runs.
    #[test]
    fn the_auto_repeat_spell_signals_each_new_spell_and_its_clear() {
        let mut cell = crate::spell::AutoRepeatActive(None, None, None);
        let mut seen: Vec<&'static str> = Vec::new();
        cell.set(5019, &mut seen);
        cell.set(5019, &mut seen);
        cell.set(75, &mut seen);
        assert!(cell.clear(&mut seen));
        assert!(!cell.clear(&mut seen));
        assert_eq!(
            seen,
            [
                "START_AUTOREPEAT_SPELL",
                "START_AUTOREPEAT_SPELL",
                "STOP_AUTOREPEAT_SPELL"
            ]
        );
    }

    #[test]
    fn the_shapeshift_signal_sits_between_the_two_while_the_bar_lists_a_form() {
        assert_eq!(
            spellbook_events(false).collect::<Vec<_>>(),
            ["ACTIONBAR_UPDATE_COOLDOWN", "SPELL_UPDATE_COOLDOWN"]
        );
        assert_eq!(
            spellbook_events(true).collect::<Vec<_>>(),
            [
                "ACTIONBAR_UPDATE_COOLDOWN",
                "UPDATE_SHAPESHIFT_COOLDOWN",
                "SPELL_UPDATE_COOLDOWN"
            ]
        );
    }
}
