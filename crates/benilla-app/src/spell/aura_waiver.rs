//! The unit-aura class-mask test (`0x7283a0`): a unit has an aura with an effect of the asked
//! aura type, that effect is applied, and the effect's class mask and the aura spell's family name
//! the asked spell (`0x7fdec0`). Aura type 275 lifts the stance, form and stealth requirements;
//! type 262 waives the aura-state legs.

use benilla_formats::{SpellCatalog, SpellDisplay};

use crate::unit_auras::UnitAuras;

/// `SPELL_AURA_MOD_IGNORE_SHAPESHIFT` (`0x113`): the waiver the form and stealth checks ask.
pub(crate) const SPELL_AURA_MOD_IGNORE_SHAPESHIFT: u32 = 275;

/// `0x7283a0`: whether `spell` is named by one of the unit's live auras with an effect of
/// `aura_type`: the aura spell's `EffectApplyAuraName[effect]` is `aura_type`, the aura's flags
/// carry bit `1 << effect`, and [`SpellDisplay::is_affected_by`] holds (`0x7fdec0`). The unit's
/// live auras are the table's slots carrying an effect bit, in slot order.
pub(crate) fn affected_by_aura(
    unit_auras: Option<&UnitAuras>,
    catalog: &SpellCatalog,
    aura_type: u32,
    spell: &SpellDisplay,
) -> bool {
    let Some(table) = unit_auras else {
        return false;
    };
    for aura in table.iter() {
        let Some(aura_spell) = catalog.get(aura.spell_id) else {
            continue;
        };
        for effect in 0..3 {
            if aura_spell.effect_apply_aura[effect] == aura_type
                && aura.flags & (1u8 << effect) != 0
                && spell.is_affected_by(aura_spell, effect)
            {
                return true;
            }
        }
    }
    false
}

/// The type-275 waiver ([`affected_by_aura`]) for `spell` on the caster's aura table.
pub(crate) fn ignores_shapeshift(
    unit_auras: Option<&UnitAuras>,
    catalog: &SpellCatalog,
    spell: &SpellDisplay,
) -> bool {
    affected_by_aura(unit_auras, catalog, SPELL_AURA_MOD_IGNORE_SHAPESHIFT, spell)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AURA: u32 = 2750;
    const ASKED: u32 = 100;

    fn catalog(aura: SpellDisplay, asked: SpellDisplay) -> SpellCatalog {
        SpellCatalog::from_displays([(AURA, aura), (ASKED, asked)].into_iter().collect())
    }

    /// The aura spell with type `aura_type` on effect `effect` and its class-mask bit naming
    /// family 7, flag 5.
    fn aura_spell(aura_type: u32, effect: usize) -> SpellDisplay {
        let mut d = SpellDisplay {
            spell_family: 7,
            ..Default::default()
        };
        d.effect_apply_aura[effect] = aura_type;
        d.effect_spell_class_mask[effect] = [1 << 5, 0, 0];
        d
    }

    /// The asked spell in family 7, flag 5.
    fn asked() -> SpellDisplay {
        SpellDisplay {
            spell_family: 7,
            spell_family_flags: 1 << 5,
            ..Default::default()
        }
    }

    /// Each of the three effect slots matches its own bit, and the effect must be applied.
    #[test]
    fn an_applied_effect_of_the_asked_type_names_the_spell() {
        let cat = catalog(aura_spell(275, 0), asked());
        let held = UnitAuras::of(1, &[(0, AURA, 1)]);
        assert!(affected_by_aura(Some(&held), &cat, 275, &asked()));

        // The effect bit must be set: type 275 at slot 0 with only bit 1 applied fails.
        let unapplied = UnitAuras::of(1, &[(0, AURA, 2)]);
        assert!(!affected_by_aura(Some(&unapplied), &cat, 275, &asked()));

        // Effect slot 1 carries the aura type and its mask word.
        let cat = catalog(aura_spell(275, 1), asked());
        let held = UnitAuras::of(1, &[(3, AURA, 2)]);
        assert!(affected_by_aura(Some(&held), &cat, 275, &asked()));
        let wrong_bit = UnitAuras::of(1, &[(3, AURA, 1)]);
        assert!(!affected_by_aura(Some(&wrong_bit), &cat, 275, &asked()));

        // Effect slot 2 likewise.
        let cat = catalog(aura_spell(275, 2), asked());
        let held = UnitAuras::of(1, &[(1, AURA, 4)]);
        assert!(affected_by_aura(Some(&held), &cat, 275, &asked()));
        let wrong_bit = UnitAuras::of(1, &[(1, AURA, 1)]);
        assert!(!affected_by_aura(Some(&wrong_bit), &cat, 275, &asked()));
    }

    /// The asked type, the spell family and the effect class mask must all match.
    #[test]
    fn another_type_family_or_mask_does_not_waive() {
        let held = UnitAuras::of(1, &[(0, AURA, 1)]);
        // Another aura type.
        let cat = catalog(aura_spell(262, 0), asked());
        assert!(!affected_by_aura(Some(&held), &cat, 275, &asked()));
        assert!(affected_by_aura(Some(&held), &cat, 262, &asked()));
        // A disjoint mask.
        let cat = catalog(aura_spell(275, 0), asked());
        let disjoint = SpellDisplay {
            spell_family_flags: 1 << 6,
            ..asked()
        };
        assert!(!affected_by_aura(Some(&held), &cat, 275, &disjoint));
        // Another spell family, even with the same bit.
        let other_family = SpellDisplay {
            spell_family: 8,
            ..asked()
        };
        assert!(!affected_by_aura(Some(&held), &cat, 275, &other_family));
        // No aura table, and an aura spell the catalog lacks.
        assert!(!affected_by_aura(None, &cat, 275, &asked()));
        let unknown = UnitAuras::of(1, &[(0, 9999, 1)]);
        assert!(!affected_by_aura(Some(&unknown), &cat, 275, &asked()));
    }
}
