use std::collections::HashMap;

use benilla_formats::{SpellCatalog, SpellDisplay};
use benilla_protocol::field::{
    FIELD_OBJECT_GUID, FIELD_OBJECT_TYPE, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_FLAGS,
};
use benilla_protocol::messages::wotlk_cast_fail_shared as shared;
use benilla_protocol::ObjectFields;

use super::*;
use crate::spell::validator::cast_target_refusal;

const HARMFUL: u8 = benilla_protocol::messages::AURA_UPDATE_FLAG_HARMFUL;
/// The auras the units hold, by what sets each apart.
const BUFF: u32 = 1;
const PASSIVE: u32 = 2;
const AREA: u32 = 3;
const CHANNEL: u32 = 4;
const KEPT: u32 = 5;
const CURSE: u32 = 6;
const STUN: u32 = 7;
const SNARE_EFFECT: u32 = 8;
const DUMMY: u32 = 9;

/// A magic aura applying one effect.
fn magic() -> SpellDisplay {
    SpellDisplay {
        dispel: 1,
        effects: [6, 0, 0],
        ..Default::default()
    }
}

fn catalog() -> SpellCatalog {
    let auras = [
        (BUFF, magic()),
        (
            PASSIVE,
            SpellDisplay {
                attributes: ATTR_PASSIVE,
                ..magic()
            },
        ),
        (
            AREA,
            SpellDisplay {
                effects: [35, 0, 0],
                ..magic()
            },
        ),
        (
            CHANNEL,
            SpellDisplay {
                attributes_ex: 0x40,
                ..magic()
            },
        ),
        (
            KEPT,
            SpellDisplay {
                attributes_ex4: ATTR_EX4_NOT_STEALABLE,
                ..magic()
            },
        ),
        (
            CURSE,
            SpellDisplay {
                dispel: 2,
                ..magic()
            },
        ),
        (
            STUN,
            SpellDisplay {
                dispel: 0,
                mechanic: 12,
                ..magic()
            },
        ),
        (
            SNARE_EFFECT,
            SpellDisplay {
                dispel: 0,
                effect_mechanic: [11, 0, 0],
                ..magic()
            },
        ),
        (
            DUMMY,
            SpellDisplay {
                effects: [3, 0, 0],
                ..magic()
            },
        ),
    ];
    SpellCatalog::from_displays(HashMap::from(auras))
}

fn spell(effects: [u32; 3], misc: i32) -> SpellDisplay {
    SpellDisplay {
        effects,
        effect_misc_value: [misc; 3],
        spell_family: 7,
        spell_family_flags: 1 << 5,
        ..Default::default()
    }
}

fn purge() -> SpellDisplay {
    spell([38, 0, 0], 1)
}

fn steal() -> SpellDisplay {
    spell([126, 0, 0], 1)
}

fn unit(pairs: &[(u16, u32)]) -> ObjectStore {
    let mut all = vec![(FIELD_OBJECT_TYPE, 0x19)];
    all.extend_from_slice(pairs);
    ObjectStore(ObjectFields::from_pairs(&all))
}

/// Auras as `(spell, wire flags)`.
fn holding(auras: &[(u32, u8)]) -> UnitAuras {
    let rows: Vec<_> = (0u8..).zip(auras).map(|(i, &(s, f))| (i, s, f)).collect();
    UnitAuras::of(1, &rows)
}

/// `d` cast at a unit with `auras`, in `stance`.
fn at_unit(
    d: &SpellDisplay,
    store: &ObjectStore,
    auras: &[(u32, u8)],
    stance: Stance,
) -> Option<u8> {
    let t = holding(auras);
    let units = [Some(((store, Some(&t)), false))];
    dispel_refusal(d, &catalog(), &units, |_, _| stance)
}

fn run(d: &SpellDisplay, auras: &[(u32, u8)], stance: Stance) -> Option<u8> {
    at_unit(d, &unit(&[]), auras, stance)
}

const NOTHING_TO_DISPEL: Option<u8> = Some(REASON_NOTHING_TO_DISPEL);
const NOTHING_TO_STEAL: Option<u8> = Some(REASON_NOTHING_TO_STEAL);

#[test]
fn nothing_to_remove_refuses_with_the_effects_reason() {
    use Stance::Attack;
    assert_eq!(run(&purge(), &[], Attack), NOTHING_TO_DISPEL);
    assert_eq!(run(&spell([108, 0, 0], 12), &[], Attack), NOTHING_TO_DISPEL);
    assert_eq!(run(&steal(), &[], Attack), NOTHING_TO_STEAL);
    assert_eq!(run(&spell([126, 38, 0], 1), &[], Attack), NOTHING_TO_DISPEL);
    // No aura table at all is a unit with no auras.
    let store = unit(&[]);
    let units = [Some(((&store, None), false))];
    assert_eq!(
        dispel_refusal(&purge(), &catalog(), &units, |_, _| Attack),
        NOTHING_TO_DISPEL
    );
    // A spell with no removal effect is not asked, nor is one with no bound unit.
    assert_eq!(run(&spell([2, 0, 0], 1), &[], Attack), None);
    assert_eq!(
        dispel_refusal(&purge(), &catalog(), &[None, None], |_, _| Attack),
        None
    );
}

#[test]
fn a_removable_aura_sends_the_cast_by_stance() {
    use Stance::*;
    let buff = [(BUFF, 1)];
    let debuff = [(BUFF, 1 | HARMFUL)];
    assert_eq!(run(&purge(), &buff, Attack), None);
    assert_eq!(run(&steal(), &buff, Attack), None);
    assert_eq!(run(&purge(), &debuff, Attack), NOTHING_TO_DISPEL);
    assert_eq!(run(&purge(), &debuff, Assist), None);
    assert_eq!(run(&purge(), &buff, Assist), None);
    assert_eq!(run(&purge(), &buff, Neither), NOTHING_TO_DISPEL);
    assert_eq!(run(&purge(), &[], Unknown), None, "the server judges");
    // `AttributesEx & 0x10000` asks no stance.
    let any = SpellDisplay {
        attributes_ex: ATTR_EX_ANY_AURA,
        ..purge()
    };
    assert_eq!(run(&any, &debuff, Unknown), None);
    assert_eq!(run(&any, &[], Neither), NOTHING_TO_DISPEL);
}

#[test]
fn which_auras_count() {
    use Stance::Attack;
    assert_eq!(run(&purge(), &[(PASSIVE, 1)], Attack), NOTHING_TO_DISPEL);
    // An area aura is skipped for an effect the unit has applied, not for another.
    assert_eq!(run(&purge(), &[(AREA, 1)], Attack), NOTHING_TO_DISPEL);
    assert_eq!(run(&purge(), &[(AREA, 2)], Attack), None);
    // A slot with no applied effect still holds its spell.
    assert_eq!(run(&purge(), &[(BUFF, 0)], Attack), None);
    // The dispel class must be the effect's.
    assert_eq!(run(&purge(), &[(CURSE, 1)], Attack), NOTHING_TO_DISPEL);
    assert_eq!(run(&spell([38, 0, 0], 2), &[(CURSE, 1)], Attack), None);
    assert_eq!(
        run(&purge(), &[(999, 1)], Attack),
        NOTHING_TO_DISPEL,
        "no such spell"
    );
    // Only a steal leaves the channeled and the unstealable.
    for kept in [CHANNEL, KEPT] {
        assert_eq!(run(&steal(), &[(kept, 1)], Attack), NOTHING_TO_STEAL);
        assert_eq!(run(&purge(), &[(kept, 1)], Attack), None);
    }
    // A mechanic dispel reads the spell's mechanic and each effect's, not the dispel class.
    assert_eq!(run(&spell([108, 0, 0], 12), &[(STUN, 1)], Attack), None);
    assert_eq!(
        run(&spell([108, 0, 0], 11), &[(SNARE_EFFECT, 1)], Attack),
        None
    );
    assert_eq!(
        run(&spell([108, 0, 0], 11), &[(STUN, 1)], Attack),
        NOTHING_TO_DISPEL
    );
}

#[test]
fn a_charmed_units_auras_follow_the_charm_rules() {
    use Stance::*;
    let charmed = unit(&[(FIELD_UNIT_CHARMEDBY, 9)]);
    // Nothing on a charmed unit we may assist.
    assert_eq!(
        at_unit(&purge(), &charmed, &[(BUFF, 1)], Assist),
        NOTHING_TO_DISPEL
    );
    // On one we may attack, harmful auras too, but only with one of the three effects.
    assert_eq!(
        at_unit(&purge(), &charmed, &[(BUFF, 1 | HARMFUL)], Attack),
        None
    );
    assert_eq!(
        at_unit(&purge(), &charmed, &[(DUMMY, 1)], Attack),
        NOTHING_TO_DISPEL
    );
    // A charmed vehicle reads as any unit.
    let vehicle = unit(&[
        (FIELD_UNIT_CHARMEDBY, 9),
        (FIELD_OBJECT_GUID, 1),
        (FIELD_OBJECT_GUID + 1, 0xF150_0001),
    ]);
    assert_eq!(at_unit(&purge(), &vehicle, &[(BUFF, 1)], Assist), None);
}

#[test]
fn another_kind_of_effect_sends_unless_an_effect_is_marked() {
    use Stance::Attack;
    let slam = spell([38, 2, 0], 1);
    assert_eq!(run(&slam, &[], Attack), None);
    for (effects, i) in [([38, 2, 0], 0), ([2, 38, 0], 1), ([2, 0, 38], 2)] {
        let marked = SpellDisplay {
            attributes_ex4: ATTR_EX4_EFFECT_MUST_REMOVE << i,
            ..spell(effects, 1)
        };
        assert_eq!(run(&marked, &[], Attack), NOTHING_TO_DISPEL, "effect {i}");
        assert_eq!(run(&marked, &[(BUFF, 1)], Attack), None, "it found one");
        // The mark of another effect leaves the escape.
        let other = SpellDisplay {
            attributes_ex4: ATTR_EX4_EFFECT_MUST_REMOVE << ((i + 1) % 3),
            ..spell(effects, 1)
        };
        assert_eq!(run(&other, &[], Attack), None);
    }
}

#[test]
fn any_bound_unit_with_a_removable_aura_passes() {
    let (target, me) = (unit(&[]), unit(&[]));
    let buffed = holding(&[(BUFF, 1)]);
    let units = [
        Some(((&target, None), false)),
        Some(((&me, Some(&buffed)), true)),
    ];
    let stance = |_: &ObjectStore, _: bool| Stance::Assist;
    assert_eq!(dispel_refusal(&purge(), &catalog(), &units, stance), None);
}

/// The leg comes after the aura-state and combat legs, and a bound object that is no unit here is
/// left to the server.
#[test]
fn the_dispel_leg_runs_last() {
    let spells = crate::windows::action::Spells {
        catalog: catalog(),
        ..crate::windows::action::Spells::empty_for_tests()
    };
    let fighting = unit(&[(FIELD_UNIT_FLAGS, crate::player::UNIT_FLAG_IN_COMBAT)]);
    let calm = unit(&[]);
    let check = |d: &SpellDisplay, target: Option<&ObjectStore>| {
        cast_target_refusal(
            d,
            spells.at(None),
            true,
            target.map(|t| (t, None)),
            None,
            || false,
            |_, _| Stance::Attack,
        )
    };
    let all = SpellDisplay {
        target_aura_state: 1,
        attributes_ex: 0x100,
        ..purge()
    };
    assert_eq!(check(&all, Some(&fighting)), Some(shared(0x6f)));
    let combat = SpellDisplay {
        attributes_ex: 0x100,
        ..purge()
    };
    assert_eq!(check(&combat, Some(&fighting)), Some(shared(0x6e)));
    assert_eq!(check(&combat, Some(&calm)), Some(shared(0x56)));
    assert_eq!(check(&steal(), Some(&calm)), Some(shared(0x57)));
    assert_eq!(check(&purge(), None), None);
}
