//! The identity harness of the shared item readers: each caller's old read, kept here as it was
//! before it moved onto [`super::EntryUse`], [`super::history_read`],
//! [`crate::items::charges_spent`] and [`crate::spell::usable::item_on_hold`], against the new
//! one, over every template, worn state, enchant table, player and history case below. A case
//! whose answers differ fails with its name.

use std::time::{Duration, Instant};

use benilla_formats::{EnchantCatalog, EnchantEffect, SpellCatalog, SpellDisplay};
use benilla_protocol::field::{
    FIELD_ITEM_DURABILITY, FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_FLAGS, FIELD_ITEM_MAXDURABILITY,
    FIELD_ITEM_SPELL_CHARGES, FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD,
    FIELD_PLAYER_PACK_SLOT_1,
};
use benilla_protocol::messages::{ItemInfo, ItemSpellEntry, ItemUseSpell};
use benilla_protocol::ObjectFields;

use super::{history_read, EntryUse};
use crate::items::{ChargeGate, Enchants, Items};
use crate::net::Objects;
use crate::spell::Cooldowns;
use crate::ui_items::TestObjects;

const ENTRY: u32 = 7_000;
const USE: u32 = 100;
const SECOND_USE: u32 = 300;
const EQUIP: u32 = 200;
const ENCHANT: u32 = 3_603;
const ENCHANT_SPELL: u32 = 54_757;
const NO_ROW_ENCHANT: u32 = 3_999;
const SECOND_ENCHANT: u32 = 3_604;
const SECOND_ENCHANT_SPELL: u32 = 55_002;
/// `Attributes` bit 25: the cooldown starts on the event, so the record is held.
const ON_EVENT: u32 = 0x0200_0000;

// ---- The old reads, as they stood before the sharing change ----

/// `IsUsableItem`'s spell and worn copy (the live view's `item_usable_now`).
fn old_usable_item<'o>(
    store: Option<&ObjectFields>,
    objects: &'o Objects,
    items: &Items,
    enchants: Option<&Enchants>,
    template: Option<&ItemInfo>,
) -> (Option<&'o ObjectFields>, u32) {
    let use_spell = template.and_then(|t| t.use_spell);
    let worn = store.and_then(|s| super::super::worn_use_copy(s, objects, items, enchants, ENTRY));
    let spell = match use_spell {
        Some(u) => u.spell_id,
        None => worn.map_or(0, |f| {
            crate::items::object_use_spell(f, items.template_cached(ENTRY), enchants)
        }),
    };
    (worn, spell)
}

/// The old `worn_use_spell`.
fn old_worn_use_spell(
    store: Option<&ObjectFields>,
    objects: &Objects,
    items: &Items,
    enchants: Option<&Enchants>,
) -> Option<u32> {
    let worn = super::super::worn_use_copy(store?, objects, items, enchants, ENTRY)?;
    Some(crate::items::object_use_spell(
        worn,
        items.template_cached(ENTRY),
        enchants,
    ))
}

/// The bar's item spell (the old `item_use_spell`, every bar verb's item and macro spell).
fn old_item_use_spell(
    store: Option<&ObjectFields>,
    objects: &Objects,
    items: &Items,
    enchants: Option<&Enchants>,
    template: Option<&ItemInfo>,
) -> u32 {
    match template.and_then(|t| t.use_spell) {
        Some(u) => u.spell_id,
        None => old_worn_use_spell(store, objects, items, enchants).unwrap_or(0),
    }
}

/// The action slot's item spell as the slot signals and the bar's power pass read it (the old
/// `slot_use_spell`: the template read from the cache, with no ask).
fn old_slot_use_spell(
    me: Option<&ObjectFields>,
    objects: &Objects,
    items: &Items,
    enchants: Option<&Enchants>,
    entry: u32,
) -> u32 {
    let template = items.template_cached(entry);
    if let Some(u) = template.and_then(|t| t.use_spell) {
        return u.spell_id;
    }
    me.and_then(|me| super::super::worn_use_copy(me, objects, items, enchants, entry))
        .map_or(0, |f| crate::items::object_use_spell(f, template, enchants))
}

/// `GetActionCooldown`'s item spell (the old `item_history_spell`).
fn old_item_history_spell(
    store: Option<&ObjectFields>,
    objects: &Objects,
    items: &Items,
    enchants: Option<&Enchants>,
) -> Option<u32> {
    let t = items.template_cached(ENTRY)?;
    if t.spells.iter().any(|s| s.trigger == 0 && s.spell_id != 0) {
        return t
            .spells
            .iter()
            .find(|s| s.trigger == 0 && i32::try_from(s.spell_id).is_ok_and(|id| id > 0))
            .map(|s| s.spell_id);
    }
    old_worn_use_spell(store, objects, items, enchants)
}

/// The bar's usable item arm: the template's use spell, the worn copy and its spell.
fn old_bar_arm<'o>(
    store: &ObjectFields,
    objects: &'o Objects,
    items: &Items,
    enchants: Option<&Enchants>,
    template: Option<&ItemInfo>,
) -> (Option<ItemUseSpell>, Option<&'o ObjectFields>, u32) {
    let use_spell = template.and_then(|t| t.use_spell);
    let worn_copy = super::super::worn_use_copy(store, objects, items, enchants, ENTRY);
    let worn_spell = worn_copy.map_or(0, |f| {
        crate::items::object_use_spell(f, items.template_cached(ENTRY), enchants)
    });
    (use_spell, worn_copy, worn_spell)
}

/// The bar count's base charges and spell (the old `base_charges_and_spell`).
fn old_base_charges_and_spell(
    store: &ObjectFields,
    objects: &Objects,
    items: &Items,
    enchants: Option<&Enchants>,
    template: &ItemInfo,
) -> (i32, u32) {
    match super::super::worn_use_copy(store, objects, items, enchants, ENTRY) {
        Some(f) => (
            crate::items::object_base_charges(f, Some(template), enchants),
            crate::items::object_use_spell(f, Some(template), enchants),
        ),
        None => (
            crate::items::template_use_charges(template),
            template.use_spell.map_or(0, |u| u.spell_id),
        ),
    }
}

/// The old on-hold test, as `IsUsableItem` and the bar's item arm each wrote it.
fn old_on_hold(
    cooldowns: &Cooldowns,
    catalog: Option<&SpellCatalog>,
    entry: u32,
    u: &ItemUseSpell,
) -> bool {
    let category = match u.category {
        0 => catalog
            .and_then(|s| s.get(u.spell_id))
            .map_or(0, |d| d.category),
        c => c,
    };
    cooldowns.has_on_hold_record(u.spell_id, entry, category)
}

// ---- The cases ----

fn block(index: u8, spell_id: u32, trigger: u32, charges: i32) -> ItemSpellEntry {
    ItemSpellEntry {
        index,
        spell_id,
        trigger,
        charges,
        cooldown_ms: 1_500,
        category: 0,
        category_cooldown_ms: 0,
    }
}

/// A template with `blocks` (spell 0 blocks dropped, as the wire's reader drops them), its use
/// spell the first on-use block's, as the reader sets it.
fn template(blocks: &[ItemSpellEntry], flags: u32) -> ItemInfo {
    let mut t = crate::items::test_template("Case");
    t.flags = flags;
    t.spells = blocks.iter().copied().filter(|b| b.spell_id != 0).collect();
    t.use_spell = t
        .spells
        .iter()
        .find(|b| b.trigger == 0)
        .map(|b| ItemUseSpell {
            spell_id: b.spell_id,
            cooldown_ms: b.cooldown_ms,
            category: b.category,
            category_cooldown_ms: b.category_cooldown_ms,
        });
    t.stackable = 1;
    t
}

/// Every template case: `None` is a template not cached.
fn templates() -> Vec<(&'static str, Option<ItemInfo>)> {
    let mut fixture_only = template(&[], 0);
    // A test fixture's shape: a use spell with no blocks behind it.
    fixture_only.use_spell = Some(ItemUseSpell {
        spell_id: USE,
        cooldown_ms: 0,
        category: 0,
        category_cooldown_ms: 0,
    });
    let mut category = template(&[block(0, USE, 0, 0)], 0);
    category.spells[0].category = 4;
    category.use_spell.as_mut().unwrap().category = 4;
    vec![
        ("uncached", None),
        ("no blocks", Some(template(&[], 0))),
        ("on-use", Some(template(&[block(0, USE, 0, 0)], 0))),
        ("on-use charged", Some(template(&[block(0, USE, 0, 3)], 0))),
        (
            "on-use spent-up",
            Some(template(&[block(0, USE, 0, -1)], 0)),
        ),
        (
            "on-use in block 2",
            Some(template(&[block(0, EQUIP, 1, 5), block(2, USE, 0, 2)], 0)),
        ),
        ("equip only", Some(template(&[block(0, EQUIP, 1, 0)], 0))),
        (
            "equip only 0x2000",
            Some(template(&[block(0, EQUIP, 1, 0)], 0x2000)),
        ),
        (
            "on-use -1 then 300",
            Some(template(
                &[block(0, u32::MAX, 0, 0), block(1, SECOND_USE, 0, 0)],
                0,
            )),
        ),
        (
            "on-use -1 only",
            Some(template(&[block(0, u32::MAX, 0, 0)], 0)),
        ),
        ("fixture use spell only", Some(fixture_only)),
        ("own category", Some(category)),
    ]
}

/// An item copy of `ENTRY` with the given fields.
fn copy(extra: &[(u16, u32)]) -> ObjectFields {
    let mut pairs = vec![(FIELD_OBJECT_ENTRY, ENTRY)];
    pairs.extend_from_slice(extra);
    ObjectFields::from_pairs(&pairs)
}

fn enchant_slot(slot: u16, id: u32, charges: u32) -> [(u16, u32); 2] {
    [
        (FIELD_ITEM_ENCHANTMENT_1_1 + 3 * slot, id),
        (FIELD_ITEM_ENCHANTMENT_1_1 + 3 * slot + 2, charges),
    ]
}

/// Every placement: `(name, [(player slot, fields)])`; slots 0-18 worn, 23.. the backpack.
fn placements() -> Vec<(&'static str, Vec<(u16, ObjectFields)>)> {
    let enchanted = |charges| copy(&enchant_slot(0, ENCHANT, charges));
    let charged = |n: u32| {
        copy(&[
            (FIELD_ITEM_SPELL_CHARGES, n),
            (FIELD_ITEM_SPELL_CHARGES + 2, n),
        ])
    };
    let broken = {
        let mut p = enchant_slot(0, ENCHANT, 1).to_vec();
        p.extend([(FIELD_ITEM_DURABILITY, 0), (FIELD_ITEM_MAXDURABILITY, 50)]);
        copy(&p)
    };
    let mut second = enchant_slot(1, SECOND_ENCHANT, 0).to_vec();
    second.extend(enchant_slot(0, NO_ROW_ENCHANT, 0));
    vec![
        ("none", vec![]),
        ("carried only", vec![(23, enchanted(1))]),
        ("worn plain", vec![(9, copy(&[]))]),
        ("worn enchant 0 left", vec![(9, enchanted(0))]),
        ("worn enchant 1 left", vec![(9, enchanted(1))]),
        (
            "worn enchant in slot 1",
            vec![(9, copy(&enchant_slot(1, ENCHANT, 1)))],
        ),
        ("worn two enchants, first no row", vec![(9, copy(&second))]),
        (
            "worn enchant no row",
            vec![(9, copy(&enchant_slot(0, NO_ROW_ENCHANT, 1)))],
        ),
        (
            "worn enchant negative id",
            vec![(9, copy(&enchant_slot(0, ENCHANT | 0x8000_0000, 1)))],
        ),
        ("worn broken enchant", vec![(9, broken)]),
        (
            "worn flagged 0x10",
            vec![(9, copy(&[(FIELD_ITEM_FLAGS, 0x10)]))],
        ),
        ("worn block charges 0", vec![(9, charged(0))]),
        ("worn block charges 4", vec![(9, charged(4))]),
        (
            "plain then enchanted",
            vec![(10, copy(&[])), (11, enchanted(1))],
        ),
        (
            "spent then live",
            vec![(10, enchanted(0)), (12, enchanted(2))],
        ),
        (
            "worn and carried",
            vec![(9, enchanted(1)), (24, enchanted(1))],
        ),
    ]
}

fn player(slots: &[(u16, u64)]) -> ObjectFields {
    let mut pairs = Vec::new();
    for &(slot, guid) in slots {
        let base = match slot {
            0..=22 => FIELD_PLAYER_INV_SLOT_HEAD + 2 * slot,
            _ => FIELD_PLAYER_PACK_SLOT_1 + 2 * (slot - 23),
        };
        pairs.push((base, guid as u32));
        pairs.push((base + 1, (guid >> 32) as u32));
    }
    ObjectFields::from_pairs(&pairs)
}

fn use_effect(arg: u32) -> [EnchantEffect; 3] {
    let mut e = [EnchantEffect::default(); 3];
    e[1].kind = 7;
    e[1].arg = arg;
    e
}

/// The enchant tables: none loaded, and rows with charges 0 and 2.
fn enchant_tables() -> Vec<(&'static str, Option<Enchants>)> {
    let table = |charges: u32| {
        let rows =
            EnchantCatalog::from_rows(Default::default(), Default::default(), Default::default())
                .with_row(ENCHANT, charges, use_effect(ENCHANT_SPELL))
                .with_row(SECOND_ENCHANT, charges, use_effect(SECOND_ENCHANT_SPELL));
        Some(Enchants(rows, Default::default()))
    };
    vec![
        ("no table", None),
        ("rows charges 0", table(0)),
        ("rows charges 2", table(2)),
    ]
}

fn catalog() -> SpellCatalog {
    let d = |category, attributes| SpellDisplay {
        category,
        recovery_ms: 30_000,
        category_recovery_ms: 0,
        attributes,
        ..Default::default()
    };
    SpellCatalog::from_displays(
        [
            (USE, d(4, 0)),
            (SECOND_USE, d(0, ON_EVENT)),
            (ENCHANT_SPELL, d(0, 0)),
            (EQUIP, d(0, 0)),
        ]
        .into(),
    )
}

/// The history cases: empty, the item used, its use held on the event, and another item of
/// category 4 used.
fn histories(t0: Instant, spells: &SpellCatalog) -> Vec<(&'static str, Cooldowns)> {
    let arm = |entry, spell_id, category| {
        let mut c = Cooldowns::default();
        let u = ItemUseSpell {
            spell_id,
            cooldown_ms: 30_000,
            category,
            category_cooldown_ms: 60_000,
        };
        c.start_item(entry, &u, spells.get(spell_id), t0);
        c
    };
    vec![
        ("empty", Cooldowns::default()),
        ("used", arm(ENTRY, USE, 0)),
        ("held", arm(ENTRY, SECOND_USE, 0)),
        ("enchant used", arm(ENTRY, ENCHANT_SPELL, 0)),
        ("other item category 4", arm(ENTRY + 1, USE + 1, 4)),
        ("other item held, category 4", arm(ENTRY + 1, SECOND_USE, 4)),
    ]
}

fn same_copy(a: Option<&ObjectFields>, b: Option<&ObjectFields>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => std::ptr::eq(a, b),
        _ => false,
    }
}

/// Every entry-named reader over every template, placement, enchant table and player: the
/// spell, the worn copy, the history spell and the base charges, old against new.
#[test]
fn the_entry_readers_answer_as_before_in_every_case() {
    let mut cases = 0;
    for (tname, template) in templates() {
        for (pname, placed) in placements() {
            let mut objs = TestObjects::new();
            let mut slots = Vec::new();
            for (i, (slot, fields)) in placed.iter().enumerate() {
                let guid = 0x4000_0000_0000_0000 | (i as u64 + 1);
                objs.spawn(guid, fields.clone());
                slots.push((*slot, guid));
            }
            let me = player(&slots);
            let mut items = Items::default();
            if let Some(t) = &template {
                items.insert_template(ENTRY, Some(t.clone()));
            }
            let objects = objs.get();
            for (ename, enchants) in enchant_tables() {
                let enchants = enchants.as_ref();
                for store in [Some(&me), None] {
                    let name = format!("{tname} / {pname} / {ename} / player {}", store.is_some());
                    let cached = items.template_cached(ENTRY);
                    let new = EntryUse::of(store, &objects, &items, enchants, ENTRY, cached);

                    let (worn, spell) = old_usable_item(store, &objects, &items, enchants, cached);
                    assert!(same_copy(worn, new.worn), "IsUsableItem's copy: {name}");
                    assert_eq!(spell, new.spell(), "IsUsableItem's spell: {name}");
                    assert_eq!(
                        old_item_use_spell(store, &objects, &items, enchants, cached),
                        new.spell(),
                        "the bar's item spell: {name}"
                    );
                    assert_eq!(
                        old_slot_use_spell(store, &objects, &items, enchants, ENTRY),
                        EntryUse::of(
                            store,
                            &objects,
                            &items,
                            enchants,
                            ENTRY,
                            items.template_cached(ENTRY),
                        )
                        .spell(),
                        "the slot signals' and the power pass's item spell: {name}"
                    );
                    assert_eq!(
                        old_item_history_spell(store, &objects, &items, enchants),
                        new.history_spell(),
                        "GetActionCooldown's item spell: {name}"
                    );
                    if let Some(me) = store {
                        let (use_spell, worn, worn_spell) =
                            old_bar_arm(me, &objects, &items, enchants, cached);
                        assert_eq!(
                            use_spell.map(|u| u.spell_id),
                            cached.and_then(|t| t.use_spell).map(|u| u.spell_id),
                            "the bar arm's use spell: {name}"
                        );
                        assert!(same_copy(worn, new.worn), "the bar arm's copy: {name}");
                        assert_eq!(
                            worn_spell,
                            new.worn_spell(),
                            "the bar arm's worn spell: {name}"
                        );
                        if let Some(t) = cached {
                            let read =
                                EntryUse::of(Some(me), &objects, &items, enchants, ENTRY, Some(t));
                            assert_eq!(
                                old_base_charges_and_spell(me, &objects, &items, enchants, t),
                                (read.base_charges(), read.spell()),
                                "the bar count's charges and spell: {name}"
                            );
                        }
                    }
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 12 * 16 * 3 * 2);
}

/// The charge gates of `GetInventoryItemCooldown` (any base but 0) and `GetContainerItemCooldown`
/// (a base above 0) over every copy, template and enchant table, old against new.
#[test]
fn the_charge_gates_answer_as_before_in_every_case() {
    let mut cases = 0;
    for (tname, template) in templates() {
        for (pname, placed) in placements() {
            for (ename, enchants) in enchant_tables() {
                let enchants = enchants.as_ref();
                for (_, fields) in &placed {
                    let t = template.as_ref();
                    let base = crate::items::object_base_charges(fields, t, enchants);
                    let left = crate::items::object_charges_left(fields, t, enchants);
                    let name = format!("{tname} / {pname} / {ename}");
                    assert_eq!(
                        base != 0 && left == 0,
                        crate::items::charges_spent(fields, t, enchants, ChargeGate::AnyBase),
                        "the sheet's gate: {name}"
                    );
                    assert_eq!(
                        base > 0 && left == 0,
                        crate::items::charges_spent(fields, t, enchants, ChargeGate::PositiveBase),
                        "the bag's gate: {name}"
                    );
                    cases += 1;
                }
            }
        }
    }
    assert!(cases > 500, "{cases}");
}

/// The history read and the on-hold test over every history, spell, entry and clock, old against
/// new: the live read's clock and the bag feed's frame clock each.
#[test]
fn the_history_read_and_the_on_hold_test_answer_as_before() {
    let t0 = Instant::now();
    let spells = catalog();
    let mut cases = 0;
    for (hname, cds) in histories(t0, &spells) {
        for catalog in [Some(&spells), None] {
            for spell in [0, USE, USE + 1, SECOND_USE, ENCHANT_SPELL, EQUIP, u32::MAX] {
                for entry in [0, ENTRY, ENTRY + 1] {
                    for (at, ui_now) in
                        [(0, 10.0), (15_000, 25.0), (45_000, 55.5), (90_000, 100.25)]
                    {
                        let now = t0 + Duration::from_millis(at);
                        for anchor in [now, now + Duration::from_millis(7), t0] {
                            let old = cds
                                .info(spell, entry, catalog.and_then(|c| c.get(spell)), now)
                                .ui_triple(anchor, ui_now);
                            let new =
                                history_read(&cds, catalog, spell, entry, now, anchor, ui_now);
                            assert_eq!(old, new, "{hname} {spell} {entry} {at}");
                            cases += 1;
                        }
                    }
                    for category in [0, 4] {
                        let u = ItemUseSpell {
                            spell_id: spell,
                            cooldown_ms: 0,
                            category,
                            category_cooldown_ms: 0,
                        };
                        assert_eq!(
                            old_on_hold(&cds, catalog, entry, &u),
                            crate::spell::usable::item_on_hold(&cds, catalog, entry, &u),
                            "on hold: {hname} {spell} {entry} {category}"
                        );
                    }
                }
            }
        }
    }
    assert_eq!(cases, 6 * 2 * 7 * 3 * 4 * 3);
    // The grid holds answers of each kind: a held record, a running one and a cold read.
    let held = &histories(t0, &spells)[2].1;
    let u = ItemUseSpell {
        spell_id: SECOND_USE,
        cooldown_ms: 0,
        category: 0,
        category_cooldown_ms: 0,
    };
    assert!(crate::spell::usable::item_on_hold(
        held,
        Some(&spells),
        ENTRY,
        &u
    ));
    // A use spell with no category of its own takes its Spell row's (4), which another item's
    // held record of category 4 holds; with no Spell table it has none.
    let shared = &histories(t0, &spells)[5].1;
    let own = ItemUseSpell {
        spell_id: USE,
        cooldown_ms: 0,
        category: 0,
        category_cooldown_ms: 0,
    };
    assert!(crate::spell::usable::item_on_hold(
        shared,
        Some(&spells),
        ENTRY,
        &own
    ));
    assert!(!crate::spell::usable::item_on_hold(
        shared, None, ENTRY, &own
    ));
    let used = &histories(t0, &spells)[1].1;
    let later = t0 + Duration::from_secs(15);
    assert!(history_read(used, Some(&spells), USE, ENTRY, later, later, 25.0).is_some());
    assert!(history_read(
        used,
        Some(&spells),
        USE,
        ENTRY,
        t0 + Duration::from_secs(90),
        later,
        100.0
    )
    .is_none());
}
