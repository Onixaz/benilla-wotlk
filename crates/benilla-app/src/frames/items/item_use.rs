//! The one rule the item readers share for an item named by its entry: the template's on-use
//! spell, else the use enchant of a worn copy (`0x5a86b0`); the spell its history is read by; the
//! base charges; and the history read itself, with the caller's clock.

use benilla_protocol::messages::ItemInfo;
use benilla_protocol::ObjectFields;

use crate::items::{Enchants, Items};
use crate::net::Objects;

/// What an item entry is read through: its template, as the caller looked it up (with an ask or
/// without), and the worn copy a template with no on-use spell is read through
/// ([`super::worn_use_copy`], `0x5a86b0`).
pub(crate) struct EntryUse<'a> {
    /// The template the caller read: a miss reads none.
    pub(crate) template: Option<&'a ItemInfo>,
    /// The worn copy, `None` with none worn, with no player, or for a template that names an
    /// on-use spell (no copy is searched then, `0x5a86c4`).
    pub(crate) worn: Option<&'a ObjectFields>,
    enchants: Option<&'a Enchants>,
}

impl<'a> EntryUse<'a> {
    /// `entry` through `template`, the caller's read of its template: `items.template` where the
    /// reader asks on a miss, `items.template_cached` where it does not. The worn search reads
    /// the cache with no ask either way, which after either read holds the same template. With
    /// no player (`store` `None`) no copy is searched.
    pub(crate) fn of(
        store: Option<&ObjectFields>,
        objects: &'a Objects,
        items: &Items,
        enchants: Option<&'a Enchants>,
        entry: u32,
        template: Option<&'a ItemInfo>,
    ) -> Self {
        let worn = store.and_then(|s| super::worn_use_copy(s, objects, items, enchants, entry));
        Self {
            template,
            worn,
            enchants,
        }
    }

    /// The worn copy's use spell (`0x707c60` on the copy): its use enchant's, 0 with no template
    /// or none; 0 with no copy worn.
    pub(crate) fn worn_spell(&self) -> u32 {
        self.worn.map_or(0, |f| {
            crate::items::object_use_spell(f, self.template, self.enchants)
        })
    }

    /// The item's use spell (`0x5a89b0`, `0x510ef0`): the template's first on-use spell, else
    /// [`Self::worn_spell`].
    pub(crate) fn spell(&self) -> u32 {
        match self.template.and_then(|t| t.use_spell) {
            Some(u) => u.spell_id,
            None => self.worn_spell(),
        }
    }

    /// The spell the item's history read takes (`0x5a8e40`), `None` when nothing is read. No
    /// template reads nothing (`0x5a8e9d`). One whose blocks name an on-use spell (`0x706b90`:
    /// trigger 0, any id but 0) reads its first such block with an id above 0, read signed
    /// (`0x809074`), and nothing when each is `-1` (`0x809086`). Otherwise a worn copy reads by
    /// its own use spell (`0x8090c0`), [`Self::worn_spell`]; with none worn nothing is read
    /// (`0x809030`).
    pub(crate) fn history_spell(&self) -> Option<u32> {
        let t = self.template?;
        if t.spells.iter().any(|s| s.trigger == 0 && s.spell_id != 0) {
            return t
                .spells
                .iter()
                .find(|s| s.trigger == 0 && i32::try_from(s.spell_id).is_ok_and(|id| id > 0))
                .map(|s| s.spell_id);
        }
        self.worn.map(|_| self.worn_spell())
    }

    /// The base charges (`0x706f40` on the worn copy, else `0x706bf0`): the worn copy's use
    /// enchant's row `Charges` first, else the template's first on-use block's; 0 with neither.
    pub(crate) fn base_charges(&self) -> i32 {
        match self.worn {
            Some(f) => crate::items::object_base_charges(f, self.template, self.enchants),
            None => self.template.map_or(0, crate::items::template_use_charges),
        }
    }
}

/// The history read of `spell` as item `entry` uses it (`0x807980`), at `now`, as the UI's
/// `(start_ms, duration_ms, enabled)` on the caller's frame clock (`anchor`, `ui_now`); `None`
/// cold. Each reader passes its own clock.
pub(crate) fn history_read(
    cooldowns: &crate::spell::Cooldowns,
    catalog: Option<&benilla_formats::SpellCatalog>,
    spell: u32,
    entry: u32,
    now: std::time::Instant,
    anchor: std::time::Instant,
    ui_now: f64,
) -> Option<(i64, u32, bool)> {
    cooldowns
        .info(spell, entry, catalog.and_then(|c| c.get(spell)), now)
        .ui_triple(anchor, ui_now)
}

#[cfg(test)]
#[path = "item_use_tests.rs"]
mod tests;
