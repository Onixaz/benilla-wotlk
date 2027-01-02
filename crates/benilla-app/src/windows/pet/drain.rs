//! The bar's click intents onto the wire, and the state a press latches locally: vmangos answers
//! no command or reaction press (`PetHandler.cpp:81-99`) and no autocast toggle
//! (`PetHandler.cpp:203-300`), and sends `SMSG_PET_MODE` only from `Pet::SetEnabled`
//! (`Pet.cpp:2362-2377`), so the client applies them itself until the next `SMSG_PET_SPELLS`.

use std::time::Instant;

use bevy::prelude::*;

use benilla_protocol::messages::{
    PetActionEntry, PET_COMMAND_ATTACK, PET_COMMAND_FOLLOW, PET_COMMAND_STAY,
};

use crate::target::{is_possessed_by, Selection};
use crate::windows::action::Spells;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore};

use super::bar::active_aura_press;
use super::{PetBar, PetUnit};

/// What a pet bar press reads and writes: `CastPetAction`, `PetAttack` and the other orders, and
/// the pet book's `CastSpell(id, "pet")`.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PetPress<'w, 's> {
    pub(crate) selection: ResMut<'w, Selection>,
    pub(crate) commands: Res<'w, NetCommands>,
    pub(crate) pet: PetUnit<'w, 's>,
    pub(crate) spells: Option<Res<'w, Spells>>,
    /// The talent modifiers the pet GCD's op 21 goes through: the player's tables, which gate on
    /// the spell's family and never on the caster.
    spell_mods: Res<'w, crate::spell::SpellModifiers>,
    pick: crate::target::AttackPick<'w, 's>,
    /// The attack seams, the bar with them: the pick's clear may call the pet off.
    seam: crate::units::creature_anim::AttackSeam<'w, 's>,
    /// `secureAbilityToggle`, the recently-used guard on an aura cancel.
    cvars: Option<Res<'w, crate::host::cvars::Cvars>>,
    /// The creature records, whose type flags exempt a mounted fighter (`0x715f70`).
    names: Option<Res<'w, crate::units::names::NameCache>>,
    /// A press armed an on-hold start whose usable update has not run yet.
    on_hold_start: Local<'s, bool>,
}

/// The pet's control state against a spell (`0x5d437f`-`0x5d43dc`): stunned unless
/// `AttributesEx5 & 0x8`, else fleeing unless `& 0x20000`, else confused unless `& 0x40000`.
fn pet_cannot_cast(unit_flags: u32, spell: &benilla_formats::SpellDisplay) -> bool {
    const STUNNED: u32 = 0x0004_0000;
    const FLEEING: u32 = 0x0080_0000;
    const CONFUSED: u32 = 0x0040_0000;
    let ex5 = spell.attributes_ex5;
    (ex5 & 0x8 == 0 && unit_flags & STUNNED != 0)
        || (ex5 & 0x2_0000 == 0 && unit_flags & FLEEING != 0)
        || (ex5 & 0x4_0000 == 0 && unit_flags & CONFUSED != 0)
}

/// The unit a press goes at: the pet-action send's guid and its passed flag (`0x5d4235`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PressAt {
    /// No guid: the selection (`0x5d4240`).
    Selection,
    /// `CastPetAction`'s unit, sent with the flag at 0 (`0x5d68d6`): Attack selects it first (`0x72c183`).
    Unit(u64),
    /// A guid with the flag set, taken as it is, even 0.
    Passed(u64),
}

/// Where a press went: [`PetCast::CastAsPet`] leaves the spell to the cast ladder with the pet as
/// caster (the cast ladder's entry, `0x80cce0`), which [`crate::ui_host::script_calls`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PetCast {
    Done,
    /// `CMSG_PET_ACTION` with this word at this target, sent after the press's signals' listeners (`0x5d4530`, `0x5d4427` before `0x5d4556`).
    Send {
        packed: u32,
        target_guid: u64,
    },
    CastAsPet {
        pet_guid: u64,
        spell_id: u32,
        target_guid: u64,
    },
}

impl PetPress<'_, '_> {
    /// The bar the press runs on.
    pub(crate) fn bar(&self) -> &PetBar {
        self.seam.pet.bar()
    }

    /// The press's cooldown start, in turn on `ui`: the spellbook's signals, the usable update
    /// when on hold, then the pet bar's (`0x805ec3`-`0x805eda`).
    pub(crate) fn cooldown_start_in_turn(
        &mut self,
        ui: &mut crate::ui_host::script::live::UiEvents,
    ) {
        let on_hold = std::mem::take(&mut *self.on_hold_start);
        crate::windows::action::signals::cooldown_site(
            ui,
            on_hold,
            crate::windows::action::signals::Tail::Pet,
        );
    }

    /// `CastPetAction(slot [, unit])`, a 1-based bar slot, `at` the unit's guid.
    pub(crate) fn press_slot(
        &mut self,
        slot: u32,
        at: Option<u64>,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> PetCast {
        let entry = slot_entry(self.bar(), slot);
        match entry {
            Some(entry) => self.press(
                slot,
                entry,
                at.map_or(PressAt::Selection, PressAt::Unit),
                sink,
            ),
            None => PetCast::Done,
        }
    }

    /// `PetAttack` and the other one-shot orders, as their slot's packed word. A slot press, an
    /// order and a pet book cast are one press: each reaches the pet-action send (`0x5d4210`). The
    /// slot number only labels logs.
    pub(crate) fn order(
        &mut self,
        packed: u32,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> PetCast {
        self.press(0, PetActionEntry::from(packed), PressAt::Selection, sink)
    }

    /// `PetAttack` with a unit or a name: the Attack order at `guid`, what it resolved to. The send takes it as it is, never the selection (`0x5d4235`).
    pub(crate) fn attack_at(
        &mut self,
        guid: u64,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> PetCast {
        let word = u32::from(benilla_protocol::messages::PET_ACT_COMMAND) << 24;
        let entry = PetActionEntry::from(word | PET_COMMAND_ATTACK);
        self.press(0, entry, PressAt::Passed(guid), sink)
    }

    /// The pet book's dispatcher (`0x53bc40`): the spell's word through the bar's, at `target` if
    /// one is passed; no guid, or a zero one, is the selection (`0x5d4239`).
    pub(crate) fn cast_book_spell(
        &mut self,
        word: PetActionEntry,
        target: Option<u64>,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> PetCast {
        let at = target.filter(|&g| g != 0);
        self.press(
            0,
            word,
            at.map_or(PressAt::Selection, PressAt::Passed),
            sink,
        )
    }

    /// `CastSpellByName("!name")` on a pet spell (`0x5403bc`): past the dispatcher, so no aura
    /// cancel and no stun, flee or confusion test. The control check (`0x5403dd`, which unlike the
    /// dispatcher's does not ignore control), then the cast as the pet or the word at the guid the
    /// unit named, nobody's own included (`0x5404cb`).
    pub(crate) fn cast_past_book(
        &mut self,
        word: PetActionEntry,
        aim: crate::spell::cast_target::Aim,
    ) -> PetCast {
        let Some(pet_store) = self.pet.usable_pet_with(self.seam.pet.bar(), false) else {
            debug!("ui_pet: !cast refused, the pet's actions are not usable — no packet");
            return PetCast::Done;
        };
        let spell_id = word.action();
        let Some(spell) = self.spells.as_ref().and_then(|s| s.catalog.get(spell_id)) else {
            return PetCast::Done;
        };
        let target_guid = match aim {
            crate::spell::cast_target::Aim::Selection => self.selection.guid.unwrap_or(0),
            crate::spell::cast_target::Aim::Unit(guid) => guid,
        };
        let possessing = possessing(Some(pet_store), self.pet.self_guid.0);
        // `AttributesEx4 & 0x20` (`0x54046a`) or a possessed pet (`0x54047a`).
        if spell.allows_client_targeting() || possessing {
            return PetCast::CastAsPet {
                pet_guid: self.seam.pet.bar().spells.pet_guid,
                spell_id,
                target_guid,
            };
        }
        // `0x805d70` (`0x54048f`), then the send.
        *self.on_hold_start |= arm_pet_gcd(
            self.seam.pet.bar_mut(),
            spell_id,
            spell,
            possessing,
            &self.spell_mods,
            crate::spell::cast_speed(Some(&pet_store.0)),
            Instant::now(),
        );
        debug!(
            "ui_pet: !cast (word {:#010x}) at {target_guid:#x}",
            word.packed
        );
        PetCast::Send {
            packed: word.packed,
            target_guid,
        }
    }

    /// The pet-action send (`0x5d4210`), under [`PetBar`]'s pet guid, never one from the VM, so a
    /// press queued as the pet leaves dies here. `CMSG_PET_ACTION` echoes the slot's word, which
    /// the server dispatches on its type, with the unit `at` names as the target. The
    /// usability predicate comes first (`0x5d4285`), and a refusal sends nothing.
    fn press(
        &mut self,
        slot: u32,
        entry: PetActionEntry,
        at: PressAt,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> PetCast {
        let Self {
            selection,
            commands,
            pet,
            spells,
            spell_mods,
            pick,
            seam,
            cvars,
            names,
            on_hold_start,
            ..
        } = self;
        // The spell arm asks with `ignoreControl` set (`0x5d4283 push 1`), the others without.
        let Some(pet_store) = pet.usable_pet_with(seam.pet.bar(), entry.is_spell()) else {
            debug!("ui_pet: slot {slot} refused, the pet's actions are not usable — no packet");
            return PetCast::Done;
        };
        let pet_guid = seam.pet.bar().spells.pet_guid;
        let possessing = possessing(Some(pet_store), pet.self_guid.0);
        // A press on a running spell cancels its aura (`0x5d4325`), kept if cast under 1.5 s ago.
        let display = entry
            .is_spell()
            .then(|| spells.as_ref().and_then(|s| s.catalog.get(entry.action())))
            .flatten();
        let active = |id: u32, d: &benilla_formats::SpellDisplay| {
            spells
                .as_ref()
                .is_some_and(|s| pet.spell_active(pet_guid, id, d, &s.catalog))
        };
        if let Some(spell_id) = active_aura_press(entry, display, active) {
            let secure = cvars
                .as_ref()
                .and_then(|c| c.num("secureAbilityToggle"))
                .is_some_and(|v| v != 0.0);
            if secure
                && seam
                    .pet
                    .bar()
                    .cooldowns
                    .recently_cast(spell_id, 0, Instant::now())
            {
                debug!("ui_pet: slot {slot} (spell {spell_id}) was just cast — the aura stays");
                return PetCast::Done;
            }
            // The cancel's arm for a unit that is not the active player sends only for an effect id that puts an aura on a unit (`0x803489`, `0x803493`), and the press ends either way (`0x5d432d`).
            if display.is_some_and(benilla_formats::SpellDisplay::has_unit_aura_effect) {
                debug!(
                    "ui_pet: slot {slot} cancels its own aura (spell {spell_id}) — no PetAction"
                );
                let _ = commands
                    .0
                    .send(ClientCommand::PetCancelAura { pet_guid, spell_id });
            }
            return PetCast::Done;
        }
        // The spell arm leaves without a `Spell.dbc` record (`0x5d42b4`).
        let spell = if entry.is_spell() {
            let Some(spell) = display else {
                debug!(
                    "ui_pet: slot {slot} (spell {}) has no record — no packet",
                    entry.action()
                );
                return PetCast::Done;
            };
            Some(spell)
        } else {
            None
        };
        let mut target_guid = match at {
            PressAt::Selection => selection.guid.unwrap_or(0),
            PressAt::Unit(guid) | PressAt::Passed(guid) => guid,
        };
        // `AttributesEx4 & 0x20` (`0x5d4407`) or a possessed pet casts as the pet (`0x5d445a`).
        if let Some(spell) = spell {
            if pet_cannot_cast(pet_store.0.unit_flags(), spell) {
                debug!(
                    "ui_pet: slot {slot} (spell {}) refused, the pet is stunned, fleeing or \
                     confused — no packet",
                    entry.action()
                );
                return PetCast::Done;
            }
            if spell.allows_client_targeting() || possessing {
                debug!(
                    "ui_pet: slot {slot} (spell {}) casts as the pet at {target_guid:#x}",
                    entry.action()
                );
                return PetCast::CastAsPet {
                    pet_guid,
                    spell_id: entry.action(),
                    target_guid,
                };
            }
        }
        // Only Attack runs the attack validator, whose pick can move the selection (`0x5d4500`).
        let refused = if is_attack_order(entry) {
            let mounted =
                crate::spell::validator::MountedGate::creature(pet_store, names.as_deref());
            // The send runs the validator with its message switch off (`0x5d44f4`), so no refusal of the pet's shows a line.
            crate::windows::action::attack_actor_blocked(Some(pet_store), pet.self_guid.0, mounted)
                .is_some()
                || match at {
                    // A passed unit is validated as it is, with no pick (`0x72c0d6`) and no change of target (`0x72c18c`).
                    PressAt::Passed(guid) => !pick.takes(guid),
                    // No range leg: a mounted pet that got this far fights mounted (`0x72bdb0`).
                    PressAt::Selection | PressAt::Unit(_) => {
                        let unit = match at {
                            PressAt::Unit(guid) => Some(guid),
                            _ => None,
                        };
                        let picked =
                            pick.target(unit, selection.as_mut(), seam, false, false, sink);
                        // The send takes the guid the pick left, refused or not (`0x72c13e`).
                        target_guid = selection.guid.unwrap_or(0);
                        picked.is_none()
                    }
                }
        } else {
            false
        };
        if !commit_press(seam.pet.bar_mut(), entry, refused) {
            debug!("ui_pet: slot {slot} refused by the attack validator — no packet");
            return PetCast::Done;
        }
        if let Some(spell) = spell {
            **on_hold_start |= arm_pet_gcd(
                seam.pet.bar_mut(),
                entry.action(),
                spell,
                possessing,
                spell_mods,
                crate::spell::cast_speed(Some(&pet_store.0)),
                Instant::now(),
            );
        }
        debug!(
            "ui_pet: press slot {slot} (action {} kind {:#04x}) at {target_guid:#x}",
            entry.action(),
            entry.kind()
        );
        PetCast::Send {
            packed: entry.packed,
            target_guid,
        }
    }
}

/// The spell arm's tail for a press that sends `CMSG_PET_ACTION`: the spell cooldown start
/// (`0x5d4427`) before the send, the spell's own `StartRecovery*` pair into the pet's list. Answers
/// whether the start was on hold and armed, which runs the usable update (`0x805ed1`) before the
/// pet's cooldown flush (`0x805eda`), both as the press returns
/// ([`crate::ui_host::script_calls::pet_press`]). The client-targeted and possessed presses start
/// it at their cast's send instead (the pending cast's send, `0x80ac90`).
pub(super) fn arm_pet_gcd(
    bar: &mut PetBar,
    spell_id: u32,
    spell: &benilla_formats::SpellDisplay,
    possessing: bool,
    mods: &crate::spell::SpellModifiers,
    cast_speed: f32,
    now: Instant,
) -> bool {
    !possessing
        && !spell.allows_client_targeting()
        && bar
            .cooldowns
            .start_gcd(spell_id, spell, now, mods, cast_speed)
        && spell.cooldown_on_event()
}

/// The word a press sends when it writes only the bar (a reaction or a command other than Attack, `0x5d4474`, `0x5d449b`); `None` for a spell or Attack, which keep their script call turn.
pub(crate) fn plain_press_word(
    bar: &PetBar,
    slot: u32,
    order: Option<u32>,
) -> Option<PetActionEntry> {
    let entry = match order {
        Some(packed) => PetActionEntry::from(packed),
        None => slot_entry(bar, slot)?,
    };
    (!entry.is_spell() && !is_attack_order(entry)).then_some(entry)
}

/// [`plain_press_word`]'s press inside the verb's call: the usability gate (`0x5d447f`) and the latch with its signal (`0x5d448e`, `0x5d453b`); the send at the selection read here (`0x5d4240`) waits for the signal's listeners (`0x5d4556`).
pub(crate) fn press_plain(
    bar: &mut PetBar,
    pet: &PetUnit,
    entry: PetActionEntry,
    selected: Option<u64>,
) -> benilla_ui::script::PetLatch {
    if pet.usable_pet_with(bar, false).is_none() {
        return benilla_ui::script::PetLatch {
            signalled: false,
            send: None,
        };
    }
    let before = bar.bar_signals;
    latch_press(bar, entry);
    benilla_ui::script::PetLatch {
        signalled: bar.bar_signals != before,
        send: Some((entry.packed, selected.unwrap_or(0))),
    }
}

/// `CMSG_PET_ACTION` with `word` at `target`, under the pet the bar holds at the send (`0x5d4585`).
pub(crate) fn send_pet_action(bar: &PetBar, commands: &NetCommands, word: u32, target: u64) {
    let _ = commands.0.send(ClientCommand::PetAction {
        pet_guid: bar.spells.pet_guid,
        packed: word,
        target_guid: target,
    });
}

/// `TogglePetAutocast`'s local half: flip bit 30 in place and return the whole word to send, or
/// `None` for a slot out of range or without bit 31. The reference then runs a spellbook sync,
/// which copies a spell slot's word over the last spellbook entry equal to it under `& 0x3FFFFFFF`.
pub(crate) fn toggle_slot_autocast(bar: &mut PetBar, slot: u32) -> Option<PetActionEntry> {
    let entry = slot_entry(bar, slot).filter(|e| e.autocast_allowed())?;
    let flipped = entry.with_autocast(!entry.autocast_on());
    *slot_entry_mut(bar, slot)? = flipped;
    if flipped.kind() == 1 {
        let key = flipped.packed & 0x3FFF_FFFF;
        if let Some(book) = bar
            .spells
            .spells
            .iter_mut()
            .rev()
            .find(|w| w.packed & 0x3FFF_FFFF == key)
        {
            *book = flipped;
        }
    }
    Some(flipped)
}

/// `PetStopAttack`'s core: send `CMSG_PET_STOP_ATTACK` and lower the latch, or do nothing when it
/// is already down. Returns whether it sent.
pub(crate) fn stop_pet_attack(bar: &mut PetBar, commands: &NetCommands) -> bool {
    let pet_guid = bar.spells.pet_guid;
    if !bar.attacking || pet_guid == 0 {
        return false;
    }
    let _ = commands.0.send(ClientCommand::PetStopAttack { pet_guid });
    bar.attacking = false;
    true
}

/// What the old-target clear's pet stop reads and writes, for the clear's own params
/// ([`crate::units::creature_anim::AttackSeam`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ClearedPet<'w, 's> {
    /// Absent without the pet plugin, where nothing is called off.
    bar: Option<ResMut<'w, PetBar>>,
    self_guid: Option<Res<'w, benilla_session::net::SelfGuid>>,
    movers: Query<
        'w,
        's,
        &'static ObjectStore,
        (
            With<benilla_session::net::ActiveMover>,
            Without<benilla_session::net::SelfPlayer>,
        ),
    >,
}

impl ClearedPet<'_, '_> {
    /// The old-target clear's `PetStopAttack`, run only while we possess a unit (`0x5242bb`, skipped at `0x5242c2`, `0x5242c4`).
    pub(crate) fn stop(&mut self, commands: &NetCommands) {
        let me = self.self_guid.as_deref().and_then(|g| g.0);
        if !possessed_unit(self.movers.iter(), me) {
            return;
        }
        if let Some(bar) = self.bar.as_deref_mut() {
            if stop_pet_attack(bar, commands) {
                debug!("ui_pet: the old-target clear called the possessed unit off");
            }
        }
    }

    /// The bar a press runs on.
    fn bar(&self) -> &PetBar {
        self.bar.as_deref().expect("a press runs with the pet bar")
    }

    fn bar_mut(&mut self) -> &mut PetBar {
        self.bar
            .as_deref_mut()
            .expect("a press runs with the pet bar")
    }
}

/// The possessed-unit lookup (`0x6dd060`): the body we move, when it is a unit we possess (`0x6dd0d6`).
pub(super) fn possessed_unit<'a>(
    mut movers: impl Iterator<Item = &'a ObjectStore>,
    self_guid: Option<u64>,
) -> bool {
    movers.any(|s| is_possessed_by(Some(s), self_guid))
}

/// Whether we possess the bar's unit, the spell arm's fork to a cast as the pet (`0x5d4413`): `UNIT_FLAG_POSSESSED` and charmed-by, else created-by, us ([`is_possessed_by`]).
pub(super) fn possessing(store: Option<&ObjectStore>, self_guid: Option<u64>) -> bool {
    is_possessed_by(store, self_guid)
}

/// The Attack order, the one press validated before it sends: the type-7 arm branches only on `action <= 1` and `action == 2`, so every other command sends as it is.
pub(super) fn is_attack_order(entry: PetActionEntry) -> bool {
    entry.kind() == benilla_protocol::messages::PET_ACT_COMMAND
        && entry.action() == PET_COMMAND_ATTACK
}

/// Apply a press and answer whether it is sent. Attack's validator pass raises the attacking global for any pet (`0x5d4509`); the press then goes on only while it is up (`0x5d4524`), signalling the bar first (`0x5d4530`).
pub(super) fn commit_press(bar: &mut PetBar, entry: PetActionEntry, refused: bool) -> bool {
    if is_attack_order(entry) {
        bar.attacking |= !refused;
        if !bar.attacking {
            return false;
        }
        bar.bar_signals = bar.bar_signals.wrapping_add(1);
        return true;
    }
    latch_press(bar, entry);
    true
}

/// Latch a reaction or a Stay or Follow press, the half the server never confirms, with the client's masks: a reaction writes byte 0 (`0x5d448e`); Stay and Follow (`action <= 1`) set bits 8-15 and keep byte 0 and bit 27, which only the server writes (`0x5d453b`).
pub(super) fn latch_press(bar: &mut PetBar, entry: PetActionEntry) {
    let action = entry.action();
    match entry.kind() {
        benilla_protocol::messages::PET_ACT_COMMAND
            if action == PET_COMMAND_STAY || action == PET_COMMAND_FOLLOW =>
        {
            // The reference's latch signals `PET_BAR_UPDATE` even when the command is unchanged.
            bar.spells.state = (bar.spells.state & 0x0800_00FF) | (action << 8);
            bar.bar_signals = bar.bar_signals.wrapping_add(1);
        }
        benilla_protocol::messages::PET_ACT_REACTION => {
            // The same, on byte 0.
            bar.spells.state = (bar.spells.state & 0xFFFF_FF00) | action;
            bar.bar_signals = bar.bar_signals.wrapping_add(1);
        }
        // Dismiss, Attack, spells and unknown types reach the send without this latch.
        _ => {}
    }
}

/// The word held for a 1-based Lua slot.
pub(super) fn slot_entry(bar: &PetBar, slot: u32) -> Option<PetActionEntry> {
    let index = usize::try_from(slot.checked_sub(1)?).ok()?;
    bar.spells.bar.get(index).copied()
}

pub(super) fn slot_entry_mut(bar: &mut PetBar, slot: u32) -> Option<&mut PetActionEntry> {
    let index = usize::try_from(slot.checked_sub(1)?).ok()?;
    bar.spells.bar.get_mut(index)
}
