//! The pet spellbook, the spellbook window's second tab, built from the packed words
//! `SMSG_PET_SPELLS` carries after the ten bar slots
//! ([`benilla_protocol::messages::PetSpells::spells`]).
//!
//! Unlike the player book, its add-gate refuses only `Attributes & 0x80` (`DO_NOT_DISPLAY`); it has
//! no tabs, so a button's 1..12 id is the book id; and each slot carries the raw word's autocast
//! bits (31, 30) and the word itself, which `PickupSpell` puts on the cursor. The order is shared:
//! the reference sorts it with the player book's comparator.
//!
//! A book cooldown is the pet's own store, the one `GetPetActionCooldown` reads (with `isPet`), so
//! bar and book share one timer. `CastSpell(id, "pet")` sends `CMSG_PET_ACTION` with a word built
//! for the send, so the book casts spells not on the bar. The autocast verbs set the word inside
//! their call ([`set_autocast`]).

use std::time::Instant;

use bevy::prelude::*;

use benilla_formats::SpellDisplay;
use benilla_protocol::messages::PetActionEntry;
use benilla_ui::script::{PetBookState, SpellSlotView};

use crate::windows::action::Spells;
use crate::windows::pet::{PetBar, PetUnit};

/// The pet's book as its verbs read it at the call (`[0xbe7d98]`): every word with a `Spell.dbc` record not `DO_NOT_DISPLAY`, re-sorted as each `SMSG_PET_SPELLS` sorts it (`0x53cad4`).
pub(crate) fn book_live(
    bar: &PetBar,
    spells: &Spells,
    classes: Option<&crate::host::chr_classes::ChrClassTable>,
    pet: &PetUnit,
    (anchor, ui_now): (Instant, f64),
) -> PetBookState {
    let now = Instant::now();
    let mut book = PetBookState {
        // `HasPetSpells`'s token is the player's class, not the pet's (`player.fields + 0x79`), named by `ChrClasses.dbc` field 4.
        token: pet.player_store().and_then(|s| {
            let class = u32::from(s.0.unit_class()?);
            classes.map(|t| t.0.pet_name_token(class).to_string())
        }),
        slots: Vec::new(),
        unlisted: bar_names(bar, spells),
    };
    // The book verbs never look at the pet list (`0x53dd34` reads the count alone): the words stand until the next `SMSG_PET_SPELLS` clears or refills them (`0x5d6c96`, `0x5d6d88`, `0x5d6cc0`).
    for &entry in &bar.spells.spells {
        // The reference's first gate: no `Spell.dbc` record, no book slot.
        let Some(d) = spells.catalog.get(entry.action()) else {
            continue;
        };
        if d.in_pet_book() {
            book.slots
                .push(slot_view(entry, d, bar, now, anchor, ui_now));
        }
    }
    book.slots
        .sort_by_key(|s| crate::windows::spellbook::spell_sort_key_of(&s.name, s.rank.as_deref()));
    book
}

/// The pet book's named slots (`0x53cad4`, `0x541f50`), for name-based macro resolution
/// (`0x540200`) without needing cooldowns or the player's class token.
pub(crate) fn named_slots(bar: &PetBar, spells: &Spells) -> PetBookState {
    let mut slots: Vec<SpellSlotView> = bar
        .spells
        .spells
        .iter()
        .filter_map(|&entry| {
            let d = spells.catalog.get(entry.action())?;
            d.in_pet_book().then(|| named_view(entry, d))
        })
        .collect();
    slots.sort_by_key(|s| crate::windows::spellbook::spell_sort_key_of(&s.name, s.rank.as_deref()));
    PetBookState {
        token: None,
        slots,
        unlisted: bar_names(bar, spells),
    }
}

/// The bar's type 8-17 spell words by name (`0x5d6c6c`): a possessed or vehicle unit's spells,
/// which its book does not list.
fn bar_names(bar: &PetBar, spells: &Spells) -> Vec<SpellSlotView> {
    bar.spells
        .bar
        .iter()
        .filter(|w| w.is_spell() && w.kind() != benilla_protocol::messages::PET_TYPE_SPELL)
        .filter_map(|&w| {
            let d = spells.catalog.get(w.action())?;
            Some(named_view(w, d))
        })
        .collect()
}

/// A slot as the name lookup reads it: no cooldown or autocast.
fn named_view(entry: PetActionEntry, d: &SpellDisplay) -> SpellSlotView {
    SpellSlotView {
        spell_id: entry.action(),
        name: d.name.clone(),
        rank: d.rank.clone(),
        texture: d.icon.clone(),
        passive: d.passive,
        current: false,
        cooldown: None,
        autocast: None,
        packed: entry.packed,
    }
}

/// One book slot, fully resolved.
fn slot_view(
    entry: PetActionEntry,
    d: &SpellDisplay,
    bar: &PetBar,
    now: Instant,
    anchor: Instant,
    ui_now: f64,
) -> SpellSlotView {
    let spell_id = entry.action();
    SpellSlotView {
        spell_id,
        name: d.name.clone(),
        rank: d.rank.clone(),
        texture: d.icon.clone(),
        passive: d.passive,
        // `IsSelectedSpell` reads the selected test at the call for either book (`0x53d350`).
        current: false,
        // The pet's own cooldown store, the one `GetPetActionCooldown` reads.
        cooldown: bar
            .cooldowns
            .info(spell_id, 0, Some(d), now)
            .ui_triple(anchor, ui_now),
        // Off the raw word; the reference also requires a `Spell.dbc` record, which every slot has.
        autocast: Some((entry.autocast_allowed(), entry.autocast_on())),
        packed: entry.packed,
    }
}

/// A pet spell cast by book slot or by name, at `aim`. `via_book` (`0x53bc40`): the book's word,
/// or the bar's for a spell the book does not list (`0x540566`), through the pet-action dispatcher.
/// `!name` (`0x5403bc`): the bar's word, else the book's, through its own send.
pub(crate) fn cast_pet_spell(
    p: &mut crate::windows::pet::PetPress,
    spell_id: u32,
    aim: crate::spell::cast_target::Aim,
    via_book: bool,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) -> crate::windows::pet::PetCast {
    if p.bar().spells.pet_guid == 0 {
        debug!("ui_pet_book: dropping a queued pet book cast — the bar is gone");
        return crate::windows::pet::PetCast::Done;
    }
    let listed = p.bar().spells.spells.iter().any(|w| w.action() == spell_id)
        && p.spells
            .as_ref()
            .and_then(|s| s.catalog.get(spell_id))
            .is_some_and(SpellDisplay::in_pet_book);
    let book_word = listed.then(|| PetActionEntry::from(0x0100_0000 | spell_id));
    let bar_word = p
        .bar()
        .spells
        .bar
        .iter()
        .copied()
        .find(|w| w.is_spell() && w.action() == spell_id);
    let word = if via_book {
        book_word.or(bar_word)
    } else {
        bar_word.or(book_word)
    };
    let Some(word) = word else {
        debug!("ui_pet_book: dropping {spell_id} — neither the book nor the bar holds it");
        return crate::windows::pet::PetCast::Done;
    };
    debug!("ui_pet_book: cast {spell_id} at {aim:?}");
    if via_book {
        p.cast_book_spell(word, aim.passed(), sink)
    } else {
        p.cast_past_book(word, aim)
    }
}

/// The book's set (`0x5d5e10`): the last word for the spell (`0x5d3410`) must hold bit 31; set bit 30, `None` flipping, and copy it onto every bar slot equal under `& 0x3FFFFFFF` (`0x5d5e90`).
pub(crate) fn set_autocast(
    spells: &mut benilla_protocol::messages::PetSpells,
    spell_id: u32,
    state: Option<bool>,
) -> Option<bool> {
    let word = spells
        .spells
        .iter_mut()
        .rev()
        .find(|w| w.packed & 0x00FF_FFFF == spell_id)
        .filter(|w| w.autocast_allowed())?;
    let on = state.unwrap_or(!word.autocast_on());
    *word = word.with_autocast(on);
    let action = word.packed & 0x3FFF_FFFF;
    for slot in &mut spells.bar {
        if slot.packed & 0x3FFF_FFFF == action {
            *slot = slot.with_autocast(on);
        }
    }
    Some(on)
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::{
        PetSpells, PET_ACT_DISABLED, PET_ACT_ENABLED, PET_ACT_PASSIVE,
    };

    fn word(kind: u8, spell_id: u32) -> PetActionEntry {
        PetActionEntry::from((u32::from(kind) << 24) | spell_id)
    }

    #[test]
    fn the_pet_books_gate_is_do_not_display_and_not_in_spellbook() {
        let shown = |attributes: u32| SpellDisplay {
            attributes,
            ..Default::default()
        };
        let summons = benilla_formats::SummonPropertiesCatalog::default();
        assert!(shown(0).in_pet_book());
        assert!(!shown(0x80).in_pet_book(), "DO_NOT_DISPLAY hides it");
        // The one the player book also refuses.
        assert!(
            shown(0x20).in_pet_book(),
            "IS_TRADESKILL is not a pet-book gate"
        );
        assert!(!shown(0x20).in_spellbook(&summons));
        // A passive shows in both.
        assert!(shown(0x40).in_pet_book() && shown(0x40).in_spellbook(&summons));
        // `AttributesEx4 & 0x8000` keeps it out of the pet's list too (`0x542f17`).
        let ex4 = SpellDisplay {
            attributes_ex4: 0x8000,
            ..Default::default()
        };
        assert!(!ex4.in_pet_book());
    }

    #[test]
    fn the_book_toggle_mirrors_onto_the_bar() {
        const CLAW: u32 = 16827;
        let mut spells = PetSpells {
            pet_guid: 0x2A,
            spells: vec![
                word(PET_ACT_DISABLED, CLAW), // autocastable, off
                word(PET_ACT_PASSIVE, 3025),  // a passive: not autocastable
            ],
            ..Default::default()
        };
        // Claw in bar slot 4 and another spell in slot 5: the compare is by action.
        spells.bar[4] = word(PET_ACT_DISABLED, CLAW);
        spells.bar[5] = word(PET_ACT_DISABLED, 2649);

        assert_eq!(set_autocast(&mut spells, CLAW, None), Some(true));
        assert!(spells.spells[0].autocast_on(), "the book word flipped");
        assert!(spells.bar[4].autocast_on(), "…and so did the bar slot");
        assert!(
            !spells.bar[5].autocast_on(),
            "a different action is untouched"
        );

        // Flipping back reverses both.
        assert_eq!(set_autocast(&mut spells, CLAW, None), Some(false));
        assert!(!spells.spells[0].autocast_on());
        assert!(!spells.bar[4].autocast_on());

        // A word not autocast-allowed aborts before anything is written.
        assert_eq!(
            set_autocast(&mut spells, 3025, None),
            None,
            "a passive cannot be toggled"
        );
        assert_eq!(
            set_autocast(&mut spells, 99, None),
            None,
            "nor can a spell the pet lacks"
        );
    }

    /// `ACT_ENABLED` and `ACT_DISABLED` decode to one type, so only bit 30 tells them apart.
    #[test]
    fn the_flip_reads_bit_thirty_not_the_type_byte() {
        const GROWL: u32 = 2649;
        let mut spells = PetSpells {
            spells: vec![word(PET_ACT_ENABLED, GROWL)],
            ..Default::default()
        };
        assert!(
            spells.spells[0].autocast_on(),
            "ACT_ENABLED means bit 30 is set"
        );
        assert_eq!(set_autocast(&mut spells, GROWL, None), Some(false));
        assert!(!spells.spells[0].autocast_on());
        assert!(
            spells.spells[0].autocast_allowed(),
            "…and it stays ALLOWED — only bit 30 moves"
        );
    }
}
