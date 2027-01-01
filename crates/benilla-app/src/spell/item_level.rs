//! The cast send's level tests on a bound item (`0x7ffb60` over `0x7ffac0`).

use benilla_formats::{
    SpellDisplay, SPELL_EFFECT_ENCHANT_ITEM, SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY,
};
use benilla_protocol::messages::wotlk_cast_fail_shared;

use crate::items::Items;
use crate::net::Objects;

/// `SPELL_EFFECT_ENCHANT_ITEM_PRISMATIC` (`0x7ffbef`).
const SPELL_EFFECT_ENCHANT_ITEM_PRISMATIC: u32 = 156;
/// `AttributesExB & 0x8`: an item under `BaseLevel` passes (`0x7ffb32`).
const ATTR_EX2_ALLOW_LOW_LEVEL_ITEM: u32 = 0x8;

/// Why the send refuses `d` on the bound item `item`; `from_item` is a cast an item makes.
pub(super) fn refusal(
    d: Option<&SpellDisplay>,
    item: u64,
    from_item: bool,
    objects: &Objects,
    items: &Items,
) -> Option<u8> {
    let d = d?;
    // No item object refuses, whatever the effects (`0x7ffb9f`).
    let Some(object) = objects.object(item) else {
        return Some(wotlk_cast_fail_shared(0xb2));
    };
    // An uncached item record passes, unasked (`0x7ffbcf`).
    let record = items.template_cached(object.object_entry()?)?;
    let enchants = d.effects.iter().any(|&effect| {
        matches!(
            effect,
            SPELL_EFFECT_ENCHANT_ITEM
                | SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY
                | SPELL_EFFECT_ENCHANT_ITEM_PRISMATIC
        )
    });
    if !enchants {
        return None;
    }
    // Signed compares; the required level stands in for the item level when set (`0x7ffb1e`).
    let item_level = record.item_level as i32;
    let level = match record.required_level as i32 {
        0 => item_level,
        required => required,
    };
    if level < d.base_level as i32 {
        // The attribute skips the `MaxLevel` test too (`0x7ffb36`).
        return (d.attributes_ex2 & ATTR_EX2_ALLOW_LOW_LEVEL_ITEM == 0)
            .then(|| wotlk_cast_fail_shared(0x30));
    }
    // `MaxLevel` binds an item's cast alone, against the item level (`0x7ffb45`-`0x7ffb4c`).
    let max = d.max_level as i32;
    (from_item && max > 0 && item_level > max).then(|| wotlk_cast_fail_shared(0x24))
}
