//! The `0x7ff180` cast-time getter and its caster facts, step by step.

use super::Spells;
use crate::items::{test_template, Items};
use crate::spell::{
    haste_cast_speed, pet_spell_level, player_spell_level, ranged_cast_facts, unit_cast_facts,
    CastTimeCaster, SpellModifiers, OP_CAST_TIME,
};
use benilla_formats::{SkillLineCatalog, SpellCastTime, SpellCastTimeCatalog, SpellDisplay};
use benilla_protocol::field as f;
use benilla_protocol::messages::FIELD_PLAYER_SKILL_INFO_1_1;
use benilla_protocol::ObjectFields;

const ROW: u32 = 7;
const SPELL: u32 = 900_001;
const LINE: u32 = 200;
const ITEM: u64 = 0x4000_0000_0000_0042;
const ITEM_ENTRY: u32 = 3000;
const CHARM: u64 = 0xF140_0000_0000_0010;
const SUMMON: u64 = 0xF140_0000_0000_0020;

fn row(base_ms: i32, per_level_ms: i32, minimum_ms: i32) -> SpellCastTime {
    SpellCastTime {
        base_ms,
        per_level_ms,
        minimum_ms,
    }
}

fn spells_with(row: SpellCastTime) -> Spells {
    let mut spells = Spells::empty_for_tests();
    spells.cast_times = SpellCastTimeCatalog::from_rows([(ROW, row)]);
    spells
}

fn spell(attributes: u32, attributes_ex3: u32) -> SpellDisplay {
    SpellDisplay {
        casting_time_index: ROW,
        attributes,
        attributes_ex3,
        ..Default::default()
    }
}

fn facts(level: u32, cast_speed: f32) -> CastTimeCaster {
    CastTimeCaster {
        level,
        cast_speed,
        ranged_attack_time: 0,
        ranged_item_delay: 0,
        is_pet: false,
    }
}

fn guid_pair(index: u16, guid: u64) -> [(u16, u32); 2] {
    [(index, guid as u32), (index + 1, (guid >> 32) as u32)]
}

#[test]
fn no_row_reads_zero_before_everything() {
    let spells = spells_with(row(1500, 0, 0));
    let mods = SpellModifiers::default();
    let missing = SpellDisplay {
        casting_time_index: 99,
        attributes: 0x2,
        attributes_ex3: 0,
        ..Default::default()
    };
    let mut caster = facts(80, 0.5);
    caster.ranged_attack_time = 2000;
    caster.ranged_item_delay = 1000;
    for allow_negative in [false, true] {
        assert_eq!(
            spells.cast_time(&missing, &mods, &caster, allow_negative),
            0
        );
    }
}

#[test]
fn the_level_scales_the_row_and_the_minimum_floors_it() {
    let spells = spells_with(row(1000, 100, 1050));
    let mods = SpellModifiers::default();
    let mut def = spell(0, 0);
    def.base_level = 10;
    let at = |level| spells.cast_time(&def, &mods, &facts(level, 1.0), false);
    assert_eq!(at(10), 1050, "base 1000 is raised to the row minimum");
    assert_eq!(at(12), 1200, "100 per level above baseLevel");
    assert_eq!(at(20), 2000);

    let falling = spells_with(row(2000, -100, 500));
    let at = |level| falling.cast_time(&def, &mods, &facts(level, 1.0), false);
    assert_eq!(at(20), 1000, "a negative per-level row");
    assert_eq!(at(30), 500, "floored at the minimum");
}

#[test]
fn op_10_modifies_the_scaled_time_before_the_haste() {
    let spells = spells_with(row(1500, 0, 0));
    let def = SpellDisplay {
        spell_family: 3,
        spell_family_flags: 1 << 5,
        casting_time_index: ROW,
        ..Default::default()
    };
    let mut mods = SpellModifiers::default();
    mods.set_class_family(3);
    mods.set(true, 5, OP_CAST_TIME, -500);
    mods.set(false, 5, OP_CAST_TIME, -10);
    // (1500 - 500) * (100 - 10) / 100 = 900, then 0.7: 630.
    assert_eq!(spells.cast_time(&def, &mods, &facts(80, 0.7), false), 630);
    // AttributesEx3 bit 29 clears both the modifier and the haste multiply (`0x7fd992`, `0x7ff21b`).
    let immune = SpellDisplay {
        spell_family: 3,
        spell_family_flags: 1 << 5,
        casting_time_index: ROW,
        attributes_ex3: 0x2000_0000,
        ..Default::default()
    };
    assert_eq!(
        spells.cast_time(&immune, &mods, &facts(80, 0.7), false),
        1500
    );
}

#[test]
fn the_cast_speed_multiplies_and_its_attribute_gates_skip_it() {
    let spells = spells_with(row(1500, 0, 0));
    let mods = SpellModifiers::default();
    assert_eq!(
        spells.cast_time(&spell(0, 0), &mods, &facts(80, 0.7), false),
        1050
    );
    for attributes in [0x10, 0x20] {
        assert_eq!(
            spells.cast_time(&spell(attributes, 0), &mods, &facts(80, 0.7), false),
            1500,
            "Attributes {attributes:#x} skips the cast-speed multiply"
        );
    }
    assert_eq!(
        spells.cast_time(&spell(0, 0x2000_0000), &mods, &facts(80, 0.7), false),
        1500,
        "AttributesEx3 bit 29 skips the cast-speed multiply"
    );
    // Speed 1.0, or within 0x482900's 2^-22 tolerance of it, is no speed at all.
    let wide = spells_with(row(4_000_000, 0, 0));
    assert_eq!(
        wide.cast_time(&spell(0, 0), &mods, &facts(80, 1.0), false),
        4_000_000
    );
    let inside = 1.0 + f32::EPSILON;
    assert_eq!(
        wide.cast_time(&spell(0, 0), &mods, &facts(80, inside), false),
        4_000_000
    );
    let outside = 1.0 + f32::EPSILON * 4.0;
    assert_eq!(
        wide.cast_time(&spell(0, 0), &mods, &facts(80, outside), false),
        4_000_002
    );
}

#[test]
fn the_haste_rounds_the_f32_product_to_nearest_even() {
    let mods = SpellModifiers::default();
    let at = |base: i32, speed: f32| {
        spells_with(row(base, 0, 0)).cast_time(&spell(0, 0), &mods, &facts(80, speed), false)
    };
    assert_eq!(at(1501, 0.5), 750, "750.5 rounds down to the even 750");
    assert_eq!(at(1503, 0.5), 752, "751.5 rounds up to the even 752");
    assert_eq!(at(1500, 0.7), 1050);
}

#[test]
fn a_nonpositive_time_is_not_multiplied_and_the_clamp_reads_zero() {
    let spells = spells_with(row(-500, 0, -1000));
    let mods = SpellModifiers::default();
    assert_eq!(
        spells.cast_time(&spell(0, 0), &mods, &facts(80, 0.5), true),
        -500,
        "a negative time stays as it is, unclamped"
    );
    assert_eq!(
        spells.cast_time(&spell(0, 0), &mods, &facts(80, 0.5), false),
        0,
        "the clamped getter reads a negative time as zero"
    );
    let zero = spells_with(row(0, 0, 0));
    assert_eq!(
        zero.cast_time(&spell(0, 0), &mods, &facts(80, 0.5), true),
        0
    );
    let modified = spells_with(row(1500, 0, 0));
    let mut mods = SpellModifiers::default();
    mods.set_class_family(3);
    mods.set(true, 5, OP_CAST_TIME, -2000);
    let def = SpellDisplay {
        spell_family: 3,
        spell_family_flags: 1 << 5,
        casting_time_index: ROW,
        ..Default::default()
    };
    assert_eq!(modified.cast_time(&def, &mods, &facts(80, 1.0), true), -500);
    assert_eq!(modified.cast_time(&def, &mods, &facts(80, 1.0), false), 0);
}

#[test]
fn the_ranged_500_follows_the_haste_and_the_weapon_scale_truncates() {
    let spells = spells_with(row(1000, 0, 0));
    let mods = SpellModifiers::default();
    let mut caster = facts(80, 0.7);
    caster.ranged_attack_time = 2000;
    caster.ranged_item_delay = 3000;
    // 1000 * 0.7 = 700; + 500 = 1200; * 2000 / 3000 = 800 (500 before the haste would give 700).
    assert_eq!(spells.cast_time(&spell(0x2, 0), &mods, &caster, false), 800);

    let truncating = spells_with(row(1500, 0, 0));
    let mut caster = facts(80, 1.0);
    caster.ranged_attack_time = 2000;
    caster.ranged_item_delay = 2700;
    // 1500 + 500 = 2000; 2000 / 2700 * 2000 = 1481.48, truncated.
    assert_eq!(
        truncating.cast_time(&spell(0x2, 0), &mods, &caster, false),
        1481
    );
    // Without Attributes & 0x2 neither the 500 nor the weapon scale applies.
    assert_eq!(
        truncating.cast_time(&spell(0, 0), &mods, &caster, false),
        1500
    );
}

#[test]
fn each_missing_ranged_fact_leaves_the_time_unscaled() {
    let spells = spells_with(row(1500, 0, 0));
    let mods = SpellModifiers::default();
    let def = spell(0x2, 0);
    let scaled = |attack, delay, is_pet| {
        let mut caster = facts(80, 1.0);
        caster.ranged_attack_time = attack;
        caster.ranged_item_delay = delay;
        caster.is_pet = is_pet;
        spells.cast_time(&def, &mods, &caster, false)
    };
    assert_eq!(
        scaled(2000, 3000, false),
        1333,
        "the control: 2000 * 2000 / 3000"
    );
    assert_eq!(scaled(0, 3000, false), 2000, "no attack time");
    assert_eq!(
        scaled(2000, 0, false),
        2000,
        "no ranged item or a zero delay"
    );
    assert_eq!(
        scaled(2000, 3000, true),
        2000,
        "a pet never takes the weapon scale"
    );
}

#[test]
fn the_haste_unit_is_the_player_or_for_a_pet_the_charm_else_summon() {
    let charm = guid_pair(f::FIELD_UNIT_CHARM, CHARM);
    let summon = guid_pair(f::FIELD_UNIT_SUMMON, SUMMON);
    let with_charm = ObjectFields::from_pairs(&[
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.7f32.to_bits()),
        charm[0],
        charm[1],
        summon[0],
        summon[1],
    ]);
    let pet = ObjectFields::from_pairs(&[
        (f::FIELD_OBJECT_TYPE, 0x9),
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.5f32.to_bits()),
    ]);
    let summon_unit = ObjectFields::from_pairs(&[
        (f::FIELD_OBJECT_TYPE, 0x9),
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.25f32.to_bits()),
    ]);
    let lookup = |g: u64| match g {
        CHARM => Some(&pet),
        SUMMON => Some(&summon_unit),
        _ => None,
    };
    assert_eq!(haste_cast_speed(Some(&with_charm), &lookup, false), 0.7);
    assert_eq!(
        haste_cast_speed(Some(&with_charm), &lookup, true),
        0.5,
        "a pet uses the charm unit's speed"
    );
    // With the charm field clear, the summon guid serves (`0x7ff237`).
    let charm_clear = guid_pair(f::FIELD_UNIT_CHARM, 0);
    let with_summon = ObjectFields::from_pairs(&[
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.7f32.to_bits()),
        charm_clear[0],
        charm_clear[1],
        summon[0],
        summon[1],
    ]);
    assert_eq!(haste_cast_speed(Some(&with_summon), &lookup, true), 0.25);
    let no_pet = ObjectFields::from_pairs(&[(f::FIELD_UNIT_MOD_CAST_SPEED, 0.7f32.to_bits())]);
    assert_eq!(haste_cast_speed(Some(&no_pet), &lookup, true), 1.0);
    assert_eq!(haste_cast_speed(None, &lookup, false), 1.0);
    // A guid naming a non-unit object is no unit (`0x4d4db0`, type mask 8).
    let item_like = ObjectFields::from_pairs(&[(f::FIELD_OBJECT_TYPE, 0x2)]);
    let non_unit = |g: u64| (g == CHARM).then_some(&item_like);
    assert_eq!(haste_cast_speed(Some(&with_charm), &non_unit, true), 1.0);
}

#[test]
fn the_ranged_facts_come_from_the_slot_17_item_object_and_its_template() {
    let mut objs = crate::ui_items::TestObjects::new();
    let mut items = Items::default();
    let mut template = test_template("Bow");
    template.delay_ms = 1800;
    items.insert_template(ITEM_ENTRY, Some(template));
    objs.spawn(
        ITEM,
        ObjectFields::from_pairs(&[
            (f::FIELD_OBJECT_TYPE, 0x2),
            (f::FIELD_OBJECT_ENTRY, ITEM_ENTRY),
        ]),
    );
    let slot = f::FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(crate::items::EQUIPMENT_SLOT_RANGED);
    let slot_guid = guid_pair(slot, ITEM);
    let with_item = ObjectFields::from_pairs(&[
        (f::FIELD_UNIT_RANGEDATTACKTIME, 2500),
        slot_guid[0],
        slot_guid[1],
    ]);
    let objects = objs.get();
    let lookup = |g: u64| objects.object(g);
    assert_eq!(
        ranged_cast_facts(Some(&with_item), &lookup, Some(&items)),
        (2500, 1800)
    );
    // No ranged item: the slot is empty.
    let attack_only = ObjectFields::from_pairs(&[(f::FIELD_UNIT_RANGEDATTACKTIME, 2500)]);
    assert_eq!(
        ranged_cast_facts(Some(&attack_only), &lookup, Some(&items)),
        (2500, 0)
    );
    // No item object streamed for the slotted guid.
    let strewn = guid_pair(slot, 0x4000_0000_0000_0099);
    let no_object =
        ObjectFields::from_pairs(&[(f::FIELD_UNIT_RANGEDATTACKTIME, 2500), strewn[0], strewn[1]]);
    assert_eq!(
        ranged_cast_facts(Some(&no_object), &lookup, Some(&items)),
        (2500, 0)
    );
    // The item object streams, but no template is cached for its entry.
    let mut no_record = Items::default();
    assert_eq!(
        ranged_cast_facts(Some(&with_item), &lookup, Some(&no_record)),
        (2500, 0)
    );
    // A cached template whose delay is 0.
    let mut zero_delay = test_template("Wand");
    zero_delay.delay_ms = 0;
    no_record.insert_template(ITEM_ENTRY, Some(zero_delay));
    assert_eq!(
        ranged_cast_facts(Some(&with_item), &lookup, Some(&no_record)),
        (2500, 0)
    );
    // No attack time.
    let no_attack = ObjectFields::from_pairs(&[slot_guid[0], slot_guid[1]]);
    assert_eq!(
        ranged_cast_facts(Some(&no_attack), &lookup, Some(&items)),
        (0, 1800)
    );
    assert_eq!(ranged_cast_facts(None, &lookup, Some(&items)), (0, 0));
}

fn player_skill_fields(skill: u32) -> [(u16, u32); 2] {
    [
        (FIELD_PLAYER_SKILL_INFO_1_1, LINE),
        (FIELD_PLAYER_SKILL_INFO_1_1 + 1, skill | 300 << 16),
    ]
}

#[test]
fn the_spell_level_is_the_skill_rank_or_the_pet_level_over_five() {
    let catalog = SkillLineCatalog::from_spell_lines([(SPELL, LINE)]);
    let capped = SpellDisplay {
        max_level: 70,
        ..Default::default()
    };
    let store =
        |skill: u32| crate::net::ObjectStore(ObjectFields::from_pairs(&player_skill_fields(skill)));
    // The rank value is 5 per level, capped at maxLevel * 5 (`0x6dc330`, `0x71aa70`).
    assert_eq!(
        player_spell_level(&capped, SPELL, Some(&store(400)), Some(&catalog)),
        70
    );
    assert_eq!(
        player_spell_level(&capped, SPELL, Some(&store(345)), Some(&catalog)),
        69
    );
    assert_eq!(player_spell_level(&capped, SPELL, None, Some(&catalog)), 0);
    assert_eq!(
        player_spell_level(&capped, SPELL, Some(&store(400)), None),
        0
    );
    assert_eq!(pet_spell_level(&capped, Some(80)), 70);
    assert_eq!(pet_spell_level(&capped, Some(60)), 60);
    assert_eq!(pet_spell_level(&capped, None), 0);
    let uncapped = SpellDisplay::default();
    assert_eq!(pet_spell_level(&uncapped, Some(80)), 80);
}

#[test]
fn unit_cast_facts_take_the_pet_number_and_the_active_players_slot() {
    let mut objs = crate::ui_items::TestObjects::new();
    let mut items = Items::default();
    let mut template = test_template("Bow");
    template.delay_ms = 1800;
    items.insert_template(ITEM_ENTRY, Some(template));
    objs.spawn(
        ITEM,
        ObjectFields::from_pairs(&[
            (f::FIELD_OBJECT_TYPE, 0x2),
            (f::FIELD_OBJECT_ENTRY, ITEM_ENTRY),
        ]),
    );
    let pet = ObjectFields::from_pairs(&[
        (f::FIELD_OBJECT_TYPE, 0x9),
        (f::FIELD_UNIT_LEVEL, 60),
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.5f32.to_bits()),
    ]);
    let summon_unit = ObjectFields::from_pairs(&[
        (f::FIELD_OBJECT_TYPE, 0x9),
        (f::FIELD_UNIT_LEVEL, 70),
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.25f32.to_bits()),
    ]);
    let slot = f::FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(crate::items::EQUIPMENT_SLOT_RANGED);
    let slot_guid = guid_pair(slot, ITEM);
    let charm = guid_pair(f::FIELD_UNIT_CHARM, CHARM);
    let summon = guid_pair(f::FIELD_UNIT_SUMMON, SUMMON);
    let mut pairs = vec![
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.7f32.to_bits()),
        (f::FIELD_UNIT_RANGEDATTACKTIME, 2500),
        charm[0],
        charm[1],
        summon[0],
        summon[1],
        slot_guid[0],
        slot_guid[1],
    ];
    pairs.extend(player_skill_fields(400));
    let player = crate::net::ObjectStore(ObjectFields::from_pairs(&pairs));
    let catalog = SkillLineCatalog::from_spell_lines([(SPELL, LINE)]);
    let def = spell(0x2, 0);
    let objects = objs.get();
    let lookup = |g: u64| match g {
        CHARM => Some(&pet),
        SUMMON => Some(&summon_unit),
        _ => objects.object(g),
    };

    let melee = unit_cast_facts(
        &def,
        SPELL,
        0,
        Some(&player),
        CHARM,
        Some(&catalog),
        &lookup,
        Some(&items),
    );
    assert!(!melee.is_pet);
    assert_eq!(melee.level, 80, "the player's spell skill over five");
    assert_eq!(melee.cast_speed, 0.7);
    assert_eq!(
        (melee.ranged_attack_time, melee.ranged_item_delay),
        (2500, 1800)
    );

    // `0x7ff070`'s pet arm reads the pet info's pet (here the summon), while `0x7ff180`'s haste
    // multiply takes the player's charm unit: the two sources stay apart.
    let pet_caster = unit_cast_facts(
        &def,
        SPELL,
        5,
        Some(&player),
        SUMMON,
        Some(&catalog),
        &lookup,
        Some(&items),
    );
    assert!(pet_caster.is_pet);
    assert_eq!(pet_caster.level, 70, "the pet info's pet's level");
    assert_eq!(pet_caster.cast_speed, 0.5, "the charm unit's cast speed");
    // A pet takes the ranged 500 and no weapon scale: 1000 * 0.5 = 500, + 500 = 1000.
    let spells = spells_with(row(1000, 0, 0));
    let mods = SpellModifiers::default();
    assert_eq!(spells.cast_time(&def, &mods, &pet_caster, false), 1000);
    // The same time on the player takes the weapon scale: 1000 * 0.7 = 700, + 500 = 1200,
    // * 2500 / 1800 = 1666.66.
    assert_eq!(spells.cast_time(&def, &mods, &melee, false), 1666);
}
