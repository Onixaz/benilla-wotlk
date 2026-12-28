//! The unit-aura class-mask test (`0x7283a0`) and the cast requirements it lifts.

use benilla_formats::{SpellCatalog, SpellDisplay};

use crate::net::ObjectStore;
use crate::unit_auras::UnitAuras;

/// `SPELL_AURA_MOD_IGNORE_SHAPESHIFT` (`0x113`): the waiver the form and stealth checks ask.
pub(crate) const SPELL_AURA_MOD_IGNORE_SHAPESHIFT: u32 = 275;

/// `0x106`: waives the aura-state, combat (`0x73a185`, `0x80b8ba`) and combo-point (`0x80d56a`, `0x80b818`) legs.
pub(crate) const SPELL_AURA_ABILITY_IGNORE_AURASTATE: u32 = 262;

/// `0x7283a0`: whether an applied effect of type `aura_type` on the unit names `spell` (`0x7fdec0`).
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

/// `0x72aaf0`'s creator walk (`0x72aafc`-`0x72ab46`) up `UNIT_FIELD_CREATEDBY`, stopping at the first unit already walked (docs/DEVIATIONS.md).
pub(crate) fn created_by_owner<'a>(
    start: (&'a ObjectStore, Option<&'a UnitAuras>),
    unit: impl Fn(u64) -> Option<(&'a ObjectStore, Option<&'a UnitAuras>)>,
) -> (&'a ObjectStore, Option<&'a UnitAuras>) {
    type Spot<'a> = (&'a ObjectStore, Option<&'a UnitAuras>);
    let next = |node: Spot<'a>| -> Option<Spot<'a>> {
        let guid = node.0 .0.unit_created_by()?;
        unit(guid)
    };
    let same = |a: &Spot<'a>, b: &Spot<'a>| std::ptr::eq(a.0, b.0);
    let (mut slow, mut fast, mut cycled) = (start, start, false);
    loop {
        let Some(s) = next(slow) else { break };
        slow = s;
        let Some(f) = next(fast).and_then(next) else {
            break;
        };
        fast = f;
        if same(&slow, &fast) {
            cycled = true;
            break;
        }
    }
    if !cycled {
        let mut current = start;
        while let Some(node) = next(current) {
            current = node;
        }
        return current;
    }
    let mut entry = start;
    let mut probe = fast;
    while !same(&entry, &probe) {
        entry = next(entry).expect("the creator chain cycles");
        probe = next(probe).expect("the creator chain cycles");
    }
    let mut last = entry;
    let mut walker = next(entry).expect("the creator chain cycles");
    while !same(&walker, &entry) {
        last = walker;
        walker = next(walker).expect("the creator chain cycles");
    }
    last
}

/// `0x72aaf0`: whether `owner_auras`'s type-262 effect waives `spell`.
pub(crate) fn aura_state_waived(
    owner_auras: Option<&UnitAuras>,
    catalog: &SpellCatalog,
    spell: &SpellDisplay,
) -> bool {
    affected_by_aura(
        owner_auras,
        catalog,
        SPELL_AURA_ABILITY_IGNORE_AURASTATE,
        spell,
    )
}

/// `0x72aaf0`: the aura-262 waiver for `spell` on the last unit of `start`'s creator chain (`0x72ab53`).
pub(crate) fn waives_aura_state<'a>(
    start: (&'a ObjectStore, Option<&'a UnitAuras>),
    unit: impl Fn(u64) -> Option<(&'a ObjectStore, Option<&'a UnitAuras>)>,
    catalog: &SpellCatalog,
    spell: &SpellDisplay,
) -> bool {
    let (_, auras) = created_by_owner(start, unit);
    affected_by_aura(auras, catalog, SPELL_AURA_ABILITY_IGNORE_AURASTATE, spell)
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

    fn store(created_by: Option<u64>) -> ObjectStore {
        let mut pairs = Vec::new();
        if let Some(g) = created_by {
            pairs.push((benilla_protocol::field::FIELD_UNIT_CREATEDBY, g as u32));
            pairs.push((
                benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1,
                (g >> 32) as u32,
            ));
        }
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs))
    }

    /// `0x72aaf0`: a pet's cast asks its creator's auras up `UNIT_FIELD_CREATEDBY`, stopping at the last known unit.
    #[test]
    fn the_owner_of_a_created_unit_answers_the_262_waiver() {
        let cat = catalog(aura_spell(262, 0), asked());
        let held = UnitAuras::of(1, &[(0, AURA, 1)]);
        let owner = store(None);
        let pet = store(Some(0x10));
        let minion = store(Some(0x20));
        let units: [(u64, &ObjectStore, Option<&UnitAuras>); 2] =
            [(0x10, &owner, Some(&held)), (0x20, &pet, None)];
        let lookup = |guid: u64| -> Option<(&ObjectStore, Option<&UnitAuras>)> {
            units.iter().find(|u| u.0 == guid).map(|u| (u.1, u.2))
        };
        // A pet cast asks the owner's auras, not its own.
        assert!(waives_aura_state((&pet, None), lookup, &cat, &asked()));
        assert!(!waives_aura_state((&owner, None), lookup, &cat, &asked()));
        assert!(waives_aura_state(
            (&pet, Some(&held)),
            |_| None,
            &cat,
            &asked()
        ));
        // Two hops: the minion reaches the owner through the pet.
        assert!(waives_aura_state((&minion, None), lookup, &cat, &asked()));
        // Start's own aura is not asked when the creator chain resolves to a unit without it.
        let empty_owner = store(None);
        assert!(!waives_aura_state(
            (&pet, Some(&held)),
            |g| (g == 0x10).then_some((&empty_owner, None)),
            &cat,
            &asked()
        ));
        // A mask that does not name the spell does not waive.
        let disjoint = SpellDisplay {
            spell_family_flags: 1 << 6,
            ..asked()
        };
        assert!(!waives_aura_state((&pet, None), lookup, &cat, &disjoint));
        // An unknown creator stops the walk at the unit it was asked on.
        assert!(!waives_aura_state((&pet, None), |_| None, &cat, &asked()));
    }

    /// `0x72aaf0`: a creator loop stops at the first unit already walked, keeping the last unit found.
    #[test]
    fn a_creator_loop_stops_at_the_first_unit_already_walked() {
        let cat = catalog(aura_spell(262, 0), asked());
        let held = UnitAuras::of(1, &[(0, AURA, 1)]);
        // Self-created: the walk keeps the unit itself.
        let lonely = store(Some(0x11));
        let self_units: [(u64, &ObjectStore, Option<&UnitAuras>); 1] =
            [(0x11, &lonely, Some(&held))];
        let self_lookup = |guid: u64| self_units.iter().find(|u| u.0 == guid).map(|u| (u.1, u.2));
        assert!(waives_aura_state(
            (&lonely, Some(&held)),
            self_lookup,
            &cat,
            &asked()
        ));
        // Two units naming each other: from B the walk ends at A, from A at B.
        let a = store(Some(0x22));
        let b = store(Some(0x21));
        let two: [(u64, &ObjectStore, Option<&UnitAuras>); 2] =
            [(0x21, &a, Some(&held)), (0x22, &b, None)];
        let two_lookup = |guid: u64| two.iter().find(|u| u.0 == guid).map(|u| (u.1, u.2));
        assert!(waives_aura_state((&b, None), two_lookup, &cat, &asked()));
        assert!(!waives_aura_state((&a, None), two_lookup, &cat, &asked()));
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
