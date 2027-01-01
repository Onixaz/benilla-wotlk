//! The cast time (`0x7ff180`) as `GetSpellInfo` (`0x540c6a`) and the spell tooltip (`0x624471`) answer it, through the verbs on a live world.

use super::Spells;
use crate::spell::{SpellModifiers, OP_CAST_TIME};
use benilla_formats::{
    SkillLineCatalog, SpellCastTime, SpellCastTimeCatalog, SpellCatalog, SpellDisplay,
};
use benilla_protocol::field as f;
use benilla_protocol::ObjectFields;
use benilla_session::net::{GuidIndex, ObjectStore, SelfGuid, SelfPlayer};
use bevy::prelude::{Transform, World};

const SPELL: u32 = 900_201;
const ROW: u32 = 7;
const LINE: u32 = 200;
const ME: u64 = 0x10;
const CHARM: u64 = 0xF140_0000_0000_0010;
const SUMMON: u64 = 0xF140_0000_0000_0020;
const BOW: u64 = 0x4000_0000_0000_0042;
const BOW_ENTRY: u32 = 3000;

fn row(base_ms: i32, per_level_ms: i32, minimum_ms: i32) -> SpellCastTime {
    SpellCastTime {
        base_ms,
        per_level_ms,
        minimum_ms,
    }
}

fn guid(index: u16, guid: u64) -> [(u16, u32); 2] {
    [(index, guid as u32), (index + 1, (guid >> 32) as u32)]
}

fn speed(value: f32) -> (u16, u32) {
    (f::FIELD_UNIT_MOD_CAST_SPEED, value.to_bits())
}

/// The ranged slot naming the bow, with a ranged attack time.
fn bow_worn(attack_ms: u32) -> Vec<(u16, u32)> {
    let slot = f::FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(crate::items::EQUIPMENT_SLOT_RANGED);
    let mut pairs = guid(slot, BOW).to_vec();
    pairs.push((f::FIELD_UNIT_RANGEDATTACKTIME, attack_ms));
    pairs
}

fn stream(world: &mut World, id: u64, type_mask: u32, own: &[(u16, u32)]) -> bevy::prelude::Entity {
    let mut pairs = vec![(f::FIELD_OBJECT_TYPE, type_mask)];
    pairs.extend(guid(f::FIELD_OBJECT_GUID, id));
    pairs.extend(own);
    let entity = world
        .spawn((
            benilla_session::net::Guid(id),
            ObjectStore(ObjectFields::from_pairs(&pairs)),
            Transform::default(),
        ))
        .id();
    world.resource_mut::<GuidIndex>().0.insert(id, entity);
    entity
}

/// A unit of ours at `level` and cast speed `value`.
fn stream_unit(world: &mut World, id: u64, level: u32, value: f32) {
    stream(
        world,
        id,
        0x9,
        &[
            (f::FIELD_UNIT_HEALTH, 100),
            (f::FIELD_UNIT_LEVEL, level),
            speed(value),
        ],
    );
}

/// The bow's item object, and its item record with `delay_ms` where one is cached.
fn stream_bow(world: &mut World, delay_ms: Option<u32>) {
    stream(world, BOW, 0x3, &[(f::FIELD_OBJECT_ENTRY, BOW_ENTRY)]);
    if let Some(delay_ms) = delay_ms {
        let mut record = crate::items::test_template("Bow");
        record.delay_ms = delay_ms;
        world
            .resource_mut::<crate::items::Items>()
            .insert_template(BOW_ENTRY, Some(record));
    }
}

/// A live world whose player, holding `own` past its level 80, has one spell in its book and its pet's.
fn live_world(def: SpellDisplay, time: SpellCastTime, own: &[(u16, u32)]) -> World {
    use benilla_ui::script::{SpellBookState, SpellSlotView, UiScript};
    let mut spells = Spells::empty_for_tests();
    let def = SpellDisplay {
        name: "Shot".into(),
        casting_time_index: ROW,
        ..def
    };
    spells.catalog = SpellCatalog::from_displays([(SPELL, def)].into_iter().collect());
    spells.cast_times = SpellCastTimeCatalog::from_rows([(ROW, time)]);
    let mut world = World::new();
    world.insert_resource(spells);
    world.init_resource::<SpellModifiers>();
    world.init_resource::<crate::items::Items>();
    world.init_resource::<crate::units::names::NameCache>();
    world.init_resource::<GuidIndex>();
    world.insert_resource(benilla_session::net::NetCommands(
        crossbeam_channel::unbounded().0,
    ));
    world.insert_resource(SelfGuid(Some(ME)));
    world.insert_resource(crate::windows::spellbook::SkillLines {
        catalog: std::sync::Arc::new(SkillLineCatalog::from_spell_lines([(SPELL, LINE)])),
    });
    let mut bar = crate::windows::pet::PetBar::default();
    bar.spells.spells = vec![benilla_protocol::messages::PetActionEntry { packed: SPELL }];
    world.insert_resource(bar);
    let mut pairs = vec![
        (f::FIELD_UNIT_HEALTH, 100),
        (f::FIELD_UNIT_MAXHEALTH, 100),
        (f::FIELD_UNIT_LEVEL, 80),
    ];
    pairs.extend(own);
    let me = stream(&mut world, ME, 0x19, &pairs);
    world.entity_mut(me).insert(SelfPlayer);
    let mut script = UiScript::new().expect("a VM");
    script
        .run(
            r#"SPELL_CAST_TIME_SEC = "%.6g sec"
               SPELL_CAST_TIME_INSTANT = "below zero"
               SPELL_ON_NEXT_RANGED = "next ranged"
               MANA_COST = "%d Mana"
               local owner = CreateFrame("Button", "Owner")
               owner:SetPoint("CENTER", 0, 0)
               owner:SetWidth(10)
               owner:SetHeight(10)
               local tip = CreateFrame("GameTooltip", "Tip")
               function Plate(book)
                   tip:SetOwner(owner, "ANCHOR_RIGHT")
                   tip:SetSpell(1, book)
                   local out = {}
                   for i = 1, tip:NumLines() do
                       out[#out + 1] = _G["TipTextLeft" .. i]:GetText() or ""
                   end
                   return table.concat(out, "|")
               end
               function TalentPlate(inspect, pet)
                   tip:SetOwner(owner, "ANCHOR_RIGHT")
                   tip:SetTalent(1, 1, inspect, pet)
                   local out = {}
                   for i = 1, tip:NumLines() do
                       out[#out + 1] = _G["TipTextLeft" .. i]:GetText() or ""
                   end
                   return table.concat(out, "|")
               end"#,
        )
        .expect("the plate reader");
    script.set_spellbook(SpellBookState {
        slots: vec![SpellSlotView {
            spell_id: SPELL,
            name: "Shot".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    world.insert_non_send_resource(script);
    world
}

fn pet_bar(world: &mut World, id: u64) {
    world
        .resource_mut::<crate::windows::pet::PetBar>()
        .spells
        .pet_guid = id;
}

/// `GetSpellInfo`'s cast time from `book`.
fn info_ms(world: &mut World, book: &str) -> f64 {
    crate::ui_host::script::live::with_live_world(world, |s| {
        s.eval::<f64>(&format!("return (select(7, GetSpellInfo(1, '{book}')))"))
            .expect("the verb")
    })
    .expect("a VM")
}

/// The spell plate's cast line from `book`, its last.
fn plate(world: &mut World, book: &str) -> String {
    let lines = crate::ui_host::script::live::with_live_world(world, |s| {
        s.eval::<String>(&format!("return Plate('{book}')"))
            .expect("the plate")
    })
    .expect("a VM");
    lines.rsplit('|').next().unwrap_or_default().to_string()
}

fn both(world: &mut World, book: &str) -> (f64, String) {
    (info_ms(world, book), plate(world, book))
}

/// A `SetTalent` plate's lines, `|`-joined.
fn talent_plate_lines(world: &mut World, inspect: bool, pet: bool) -> String {
    crate::ui_host::script::live::with_live_world(world, |s| {
        s.eval::<String>(&format!("return TalentPlate({inspect}, {pet})"))
            .expect("the talent plate")
    })
    .expect("a VM")
}

/// The last line of a `SetTalent` plate, which is the cast line for an exceptional talent with no
/// description.
fn talent_plate(world: &mut World, inspect: bool, pet: bool) -> String {
    let lines = talent_plate_lines(world, inspect, pet);
    lines.rsplit('|').next().unwrap_or_default().to_string()
}

/// One Fire tab with one exceptional talent whose first rank is `SPELL`.
fn talent_pages() -> benilla_ui::script::TalentPages {
    use benilla_ui::script::{TalentPages, TalentRankView, TalentTabView, TalentView};
    TalentPages {
        tabs: vec![TalentTabView {
            id: 41,
            name: "Fire".into(),
            ..Default::default()
        }],
        talents: vec![vec![TalentView {
            id: 26,
            tier: 1,
            column: 1,
            ranks: vec![TalentRankView {
                spell: SPELL,
                name: "Shot".into(),
                icon: None,
            }],
            exceptional: true,
            ..Default::default()
        }]],
    }
}

/// `0x7ff286`-`0x7ff354`: haste first, then the ranged 500 ms, then our attack time over the worn item's delay, cut to a whole millisecond.
#[test]
fn a_ranged_spell_is_hasted_then_500_ms_longer_then_scaled_by_the_worn_weapon() {
    for (attributes, ms) in [
        // 1000 * 0.8 + 500 = 1300, * 2000 / 2800 = 928.57.
        (0x2, 928),
        // `0x7ff215`: no haste, and the 500 ms and the weapon still apply: 1500 * 2000 / 2800 = 1071.4.
        (0x12, 1071),
        // `0x7ff29f`: neither for a spell off the ranged slot.
        (0x0, 800),
    ] {
        let mut own = bow_worn(2000);
        own.push(speed(0.8));
        let def = SpellDisplay {
            attributes,
            ..Default::default()
        };
        let mut world = live_world(def, row(1000, 0, 0), &own);
        stream_bow(&mut world, Some(2800));
        assert_eq!(
            both(&mut world, "spell"),
            (f64::from(ms), format!("{} sec", f64::from(ms) / 1000.0)),
            "Attributes {attributes:#x}"
        );
    }
}

/// `0x7ff2ea`, `0x7ff2f4`, `0x7ff321`, `0x7ff32e`, `0x7ff33e`: each missing ranged fact leaves the 500 ms and no weapon scale.
#[test]
fn a_ranged_spell_keeps_its_time_without_the_worn_weapon_its_record_its_delay_or_an_attack_time() {
    enum Bow {
        Unstreamed,
        Unit,
        Record(Option<u32>),
    }
    let empty_slot = vec![(f::FIELD_UNIT_RANGEDATTACKTIME, 2000)];
    for (name, own, bow, ms) in [
        ("scaled", bow_worn(2000), Bow::Record(Some(2800)), 1071.0),
        ("empty slot", empty_slot, Bow::Record(Some(2800)), 1500.0),
        ("no object", bow_worn(2000), Bow::Unstreamed, 1500.0),
        ("no item", bow_worn(2000), Bow::Unit, 1500.0),
        ("no record", bow_worn(2000), Bow::Record(None), 1500.0),
        ("no delay", bow_worn(2000), Bow::Record(Some(0)), 1500.0),
        ("no attack", bow_worn(0), Bow::Record(Some(2800)), 1500.0),
    ] {
        let def = SpellDisplay {
            attributes: 0x2,
            ..Default::default()
        };
        let mut own = own;
        own.push(speed(1.0));
        let mut world = live_world(def, row(1000, 0, 0), &own);
        match bow {
            Bow::Unstreamed => {}
            Bow::Unit => {
                stream_bow(&mut world, Some(2800));
                stream(&mut world, BOW, 0x9, &[(f::FIELD_OBJECT_ENTRY, BOW_ENTRY)]);
            }
            Bow::Record(delay) => stream_bow(&mut world, delay),
        }
        assert_eq!(
            both(&mut world, "spell"),
            (ms, format!("{} sec", ms / 1000.0)),
            "{name}"
        );
    }
}

/// `0x7ff22c`-`0x7ff257`, `0x7ff2af`: a pet's spell takes its charm's speed, else its summon's, none for a charm not held, and the 500 ms with no weapon scale.
#[test]
fn a_pets_spell_takes_the_charm_else_the_summons_speed_and_no_weapon_scale() {
    for (name, charm, held, ms) in [
        ("charm", CHARM, true, 1000.0),
        ("summon", 0, true, 750.0),
        ("a charm not held", CHARM, false, 1500.0),
    ] {
        let mut own = bow_worn(2000);
        own.push(speed(0.8));
        own.extend(guid(f::FIELD_UNIT_CHARM, charm));
        own.extend(guid(f::FIELD_UNIT_SUMMON, SUMMON));
        let def = SpellDisplay {
            attributes: 0x2,
            ..Default::default()
        };
        let mut world = live_world(def, row(1000, 0, 0), &own);
        stream_bow(&mut world, Some(2800));
        stream_unit(&mut world, SUMMON, 50, 0.25);
        if held {
            stream_unit(&mut world, CHARM, 50, 0.5);
        }
        pet_bar(&mut world, SUMMON);
        assert_eq!(
            both(&mut world, "pet"),
            (ms, format!("{} sec", ms / 1000.0)),
            "{name}"
        );
    }
}

/// `0x7ff215`, `0x7ff21b`, `0x7ff28f`-`0x7ff295`: the cast speed scales to the nearest millisecond, a half to the even one, but for the exempt rows.
#[test]
fn haste_rounds_a_half_to_the_even_millisecond_and_skips_the_exempt_rows() {
    for (base, attributes, ex3, ms) in [
        (1501, 0, 0, 750.0),
        (1503, 0, 0, 752.0),
        (1501, 0x10, 0, 1501.0),
        (1501, 0x20, 0, 1501.0),
        (1501, 0, 0x2000_0000, 1501.0),
    ] {
        let def = SpellDisplay {
            attributes,
            attributes_ex3: ex3,
            ..Default::default()
        };
        let mut world = live_world(def, row(base, 0, 0), &[speed(0.5)]);
        assert_eq!(
            both(&mut world, "spell"),
            (ms, format!("{} sec", ms / 1000.0)),
            "{base} ms, Attributes {attributes:#x}, AttributesEx3 {ex3:#x}"
        );
    }
}

/// `0x482900`: a cast speed nearer to 1 than 2^-22 scales nothing, and one 2^-22 off does.
#[test]
fn a_cast_speed_within_the_tolerance_of_one_scales_nothing() {
    for (value, ms) in [
        (1.0 + f32::EPSILON, 8_000_000.0),
        (1.0 + 2.0 * f32::EPSILON, 8_000_002.0),
    ] {
        let mut world = live_world(
            SpellDisplay::default(),
            row(8_000_000, 0, 0),
            &[speed(value)],
        );
        assert_eq!(info_ms(&mut world, "spell"), ms, "speed {value}");
    }
}

/// `0x7ff260`, `0x7ff35f`, `0x540c72`: both readers take the time unclamped, a negative one is not hasted, and its weapon scale cuts toward zero.
#[test]
fn a_negative_time_reaches_lua_signed_and_unhasted() {
    for (base, attributes, ms) in [(-700, 0x0, -700.0), (-700, 0x2, -142.0)] {
        let mut own = bow_worn(2000);
        own.push(speed(0.5));
        let def = SpellDisplay {
            attributes,
            ..Default::default()
        };
        let mut world = live_world(def, row(base, 0, -1000), &own);
        stream_bow(&mut world, Some(2800));
        assert_eq!(
            both(&mut world, "spell"),
            (ms, "below zero".to_string()),
            "Attributes {attributes:#x}"
        );
    }
}

/// `0x540c4b`: a passive spell's time reads 0 ahead of the cast-time read.
#[test]
fn a_passive_spell_with_a_cast_time_row_answers_zero() {
    let def = SpellDisplay {
        attributes: 0x40,
        ..Default::default()
    };
    let mut world = live_world(def, row(1500, 0, 0), &[speed(0.5)]);
    assert_eq!(info_ms(&mut world, "spell"), 0.0);
}

/// `0x7ff1cc`-`0x7ff1eb`: the per-level term reads our skill in the spell's line over five, capped at `maxLevel` (`0x6dc3b6`), not our level, and the row's minimum floors it.
#[test]
fn the_players_time_grows_with_the_spells_skill_and_stops_at_the_row_minimum() {
    for (skill, time, ms) in [
        (200, row(1000, 10, 0), 1300.0),
        (350, row(1000, 10, 0), 1500.0),
        (200, row(1000, -10, 900), 900.0),
    ] {
        let own = [
            speed(1.0),
            (f::FIELD_PLAYER_SKILL_INFO_1_1, LINE),
            (f::FIELD_PLAYER_SKILL_INFO_1_1 + 1, skill | 400 << 16),
        ];
        let def = SpellDisplay {
            base_level: 10,
            max_level: 60,
            ..Default::default()
        };
        let mut world = live_world(def, time, &own);
        assert_eq!(
            both(&mut world, "spell"),
            (ms, format!("{} sec", ms / 1000.0)),
            "skill {skill}"
        );
    }
}

/// `0x7ff09a`: a pet spell's level is the pet list's head's (`0x5d3390`), while its haste is the charm's (`0x7ff22c`).
#[test]
fn a_pets_time_reads_the_level_of_the_pet_the_bar_names() {
    let mut own = vec![speed(1.0)];
    own.extend(guid(f::FIELD_UNIT_CHARM, CHARM));
    let def = SpellDisplay {
        base_level: 10,
        ..Default::default()
    };
    let mut world = live_world(def, row(1000, 10, 0), &own);
    stream_unit(&mut world, CHARM, 20, 0.5);
    stream_unit(&mut world, SUMMON, 50, 0.25);
    pet_bar(&mut world, SUMMON);
    assert_eq!(info_ms(&mut world, "pet"), 700.0);
}

/// `0x624471`, `0x540c6a`: a pet spell's level is the pet's own on the plate as in the verb, not our skill.
#[test]
fn a_pets_plate_and_verb_grow_the_time_with_the_pets_level() {
    let mut own = vec![
        speed(1.0),
        (f::FIELD_PLAYER_SKILL_INFO_1_1, LINE),
        (f::FIELD_PLAYER_SKILL_INFO_1_1 + 1, 400 | 400 << 16),
    ];
    own.extend(guid(f::FIELD_UNIT_SUMMON, SUMMON));
    let def = SpellDisplay {
        base_level: 10,
        ..Default::default()
    };
    let mut world = live_world(def, row(1000, 10, 0), &own);
    stream_unit(&mut world, SUMMON, 50, 0.5);
    pet_bar(&mut world, SUMMON);
    assert_eq!(both(&mut world, "pet"), (700.0, "0.7 sec".to_string()));
}

/// `0x7ff1b8`: a spell with no cast-time row reads 0, ranged or not, ahead of the 500 ms.
#[test]
fn a_ranged_spell_without_a_cast_time_row_reads_zero() {
    let def = SpellDisplay {
        attributes: 0x2,
        ..Default::default()
    };
    let mut world = live_world(def, row(1500, 0, 0), &[speed(0.5)]);
    world.resource_mut::<Spells>().cast_times =
        SpellCastTimeCatalog::from_rows([(ROW + 1, row(1500, 0, 0))]);
    assert_eq!(both(&mut world, "spell"), (0.0, "next ranged".to_string()));
}

/// `0x7ff1f5` ahead of `0x7ff215`: the talent modifiers of op 10 change the time before the haste, for the pet's spell too.
#[test]
fn a_talents_cast_time_modifier_applies_before_the_haste_whoever_casts() {
    let mut own = vec![speed(0.8)];
    own.extend(guid(f::FIELD_UNIT_SUMMON, SUMMON));
    let def = SpellDisplay {
        spell_family: 3,
        spell_family_flags: 1 << 5,
        ..Default::default()
    };
    let mut world = live_world(def, row(1500, 0, 0), &own);
    stream_unit(&mut world, SUMMON, 50, 0.5);
    pet_bar(&mut world, SUMMON);
    let mut mods = world.resource_mut::<SpellModifiers>();
    mods.set_class_family(3);
    mods.set(true, 5, OP_CAST_TIME, -500);
    // (1500 - 500) * 0.8, and * 0.5; after the haste they would read 700 and 250.
    assert_eq!(both(&mut world, "spell"), (800.0, "0.8 sec".to_string()));
    assert_eq!(both(&mut world, "pet"), (500.0, "0.5 sec".to_string()));
}

/// `0x623984`-`0x6239a1`, `0x7ff09a`: the pet plate's caster is the pet info's pet, the same unit
/// `GetSpellInfo` reads, while its haste still takes the player's charm (`0x7ff22c`).
#[test]
fn a_pets_plate_reads_the_level_of_the_pet_the_bar_names() {
    let mut own = vec![speed(1.0)];
    own.extend(guid(f::FIELD_UNIT_CHARM, CHARM));
    let def = SpellDisplay {
        base_level: 10,
        ..Default::default()
    };
    let mut world = live_world(def, row(1000, 10, 0), &own);
    stream_unit(&mut world, CHARM, 20, 0.5);
    stream_unit(&mut world, SUMMON, 50, 0.5);
    pet_bar(&mut world, SUMMON);
    // The pet's level 50: (1000 + 10 * 40) * the charm's 0.5 speed = 700 ms; the charm's own
    // level 20 would give 550 ms and "0.55 sec".
    assert_eq!(both(&mut world, "pet"), (700.0, "0.7 sec".to_string()));
}

/// `0x6d4920`, `0x6dc34f`-`0x6dc386`, `0x7ff0b2`: the plate and `GetSpellInfo` read a weapon-using
/// player spell's level in the worn sword's proficiency line, not the spell's own line.
#[test]
fn a_weapon_spells_plate_and_verb_read_the_worn_weapons_skill_line() {
    const WEAPON_SPELL: u32 = 900_050;
    const WEAPON_LINE: u16 = 43;
    const SUBCLASS: u32 = 7;
    const SWORD_ENTRY: u32 = 3001;
    let own = [
        speed(1.0),
        (f::FIELD_PLAYER_SKILL_INFO_1_1, LINE),
        (f::FIELD_PLAYER_SKILL_INFO_1_1 + 1, 100 | 375 << 16),
        (f::FIELD_PLAYER_SKILL_INFO_1_1 + 3, u32::from(WEAPON_LINE)),
        (f::FIELD_PLAYER_SKILL_INFO_1_1 + 4, 400 | 400 << 16),
        (
            benilla_protocol::field::player_visible_item_entry_field(15),
            SWORD_ENTRY,
        ),
    ];
    let def = || SpellDisplay {
        name: "Shot".into(),
        casting_time_index: ROW,
        base_level: 10,
        max_level: 60,
        equipped_item_class: 2,
        equipped_item_subclass_mask: 1 << SUBCLASS,
        ..Default::default()
    };
    let mut world = live_world(def(), row(1000, 10, 0), &own);
    world.resource_mut::<Spells>().catalog = SpellCatalog::from_displays(
        [
            (SPELL, def()),
            (
                WEAPON_SPELL,
                SpellDisplay {
                    name: "Swords".into(),
                    attributes: 0x40,
                    equipped_item_class: 2,
                    equipped_item_subclass_mask: 1 << SUBCLASS,
                    max_level: 60,
                    ..Default::default()
                },
            ),
        ]
        .into_iter()
        .collect(),
    );
    world
        .resource_mut::<crate::windows::spellbook::SkillLines>()
        .catalog = std::sync::Arc::new(SkillLineCatalog::from_spell_lines([
        (SPELL, LINE),
        (WEAPON_SPELL, u32::from(WEAPON_LINE)),
    ]));
    let mut sword = crate::items::test_template("Sword");
    sword.class = 2;
    sword.subclass = SUBCLASS;
    world
        .resource_mut::<crate::items::Items>()
        .insert_template(SWORD_ENTRY, Some(sword));
    // The sword's line at 400 is level 60 after the row's maxLevel cap: 1000 + 10 * (60 - 10) =
    // 1500 ms. The spell's own line at 100 would read 20 and 1100 ms.
    assert_eq!(both(&mut world, "spell"), (1500.0, "1.5 sec".to_string()));
}

/// `0x62f819` -> `0x626eff`: `SetTalent`'s isPet makes the exceptional talent's plate the pet's
/// view (`0x623984`), whose level is the pet bar's pet (`0x7ff09a`): 1000 + 10 * (50 - 10) =
/// 1400 ms, not the player's skill line at 400 (level 80: 1700 ms).
#[test]
fn a_pet_talents_plate_reads_the_pets_level() {
    use benilla_ui::script::TalentInfo;
    let own = vec![
        speed(1.0),
        (f::FIELD_PLAYER_SKILL_INFO_1_1, LINE),
        (f::FIELD_PLAYER_SKILL_INFO_1_1 + 1, 400 | 400 << 16),
    ];
    let def = SpellDisplay {
        base_level: 10,
        ..Default::default()
    };
    let mut world = live_world(def, row(1000, 10, 0), &own);
    stream_unit(&mut world, SUMMON, 50, 0.5);
    pet_bar(&mut world, SUMMON);
    let mut info = TalentInfo::default();
    info.enter_world(|| Some(talent_pages()));
    info.update_pet_tabs(1, || Some(talent_pages()));
    world.insert_resource(crate::windows::talent::TalentState(info));
    assert_eq!(talent_plate(&mut world, false, true), "1.4 sec");
    assert_eq!(plate(&mut world, "spell"), "1.7 sec");
}

/// `0x62f80c` -> `0x626efc`: `SetTalent`'s isInspect makes the plate the inspect target's view
/// (`0x623951`), whose `0x7ff070` level is 0 for any player but us (`0x6dc1e9`): 1000 + 10 * (0 -
/// 10) = 900 ms, not our skill line at 400 (1700 ms); its cost (`0x623bb9`) reads the inspected
/// unit's base mana (50, not our 137).
#[test]
fn an_inspected_players_talent_plate_reads_level_zero() {
    use benilla_ui::script::TalentInfo;
    const INSPECT: u64 = 0x20;
    let own = vec![
        speed(1.0),
        (f::FIELD_UNIT_BASE_MANA, 1373),
        (f::FIELD_PLAYER_SKILL_INFO_1_1, LINE),
        (f::FIELD_PLAYER_SKILL_INFO_1_1 + 1, 400 | 400 << 16),
    ];
    let def = SpellDisplay {
        base_level: 10,
        mana_cost_pct: 10,
        ..Default::default()
    };
    let mut world = live_world(def, row(1000, 10, 0), &own);
    stream(
        &mut world,
        INSPECT,
        0x19,
        &[
            (f::FIELD_UNIT_HEALTH, 100),
            (f::FIELD_UNIT_LEVEL, 80),
            (f::FIELD_UNIT_BASE_MANA, 500),
        ],
    );
    let mut guid = crate::windows::inspect::InspectGuid::default();
    guid.set(INSPECT);
    world.insert_resource(guid);
    let mut info = TalentInfo::default();
    info.set_inspect_target(INSPECT, Some(talent_pages()));
    world.insert_resource(crate::windows::talent::TalentState(info));
    let lines = talent_plate_lines(&mut world, true, false);
    assert!(lines.contains("50 Mana"), "{lines}");
    assert!(!lines.contains("137 Mana"), "{lines}");
    assert_eq!(talent_plate(&mut world, true, false), "0.9 sec");
    assert_eq!(plate(&mut world, "spell"), "1.7 sec");
}
