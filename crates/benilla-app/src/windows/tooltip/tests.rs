//! The spell-view cell tests, against the real data.

use super::spell_view::{build_view, ViewCaster, ViewCtx};
use super::*;
use crate::items::Items;
use crate::net::Objects;
use crate::windows::action::{real_spells, PlayerActions, Spells};
use benilla_session::net::{NetCommands, ObjectStore, SelfPlayer};

/// No known spells, for views that read none.
static NO_SPELLS: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();

/// The view, for the cell tests.
fn spell_tooltip_view(
    spell_id: u32,
    spells: &Spells,
    vctx: &mut ViewCtx,
) -> Option<benilla_ui::script::SpellTooltipView> {
    build_view(spell_id, spells, vctx)
}

/// A view context with no player state, the DBC-only half of the builder.
pub(super) struct TestCtx {
    pub(super) items: Items,
    pub(super) commands: NetCommands,
    _rx: crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
    /// The builder's lookup over the shipped `GlobalStrings.lua`: a stub would pass on wording
    /// the client never shows.
    get: Box<Getter>,
    /// Empty by default; modifier tests populate it explicitly.
    pub(super) spell_mods: crate::spell::SpellModifiers,
    /// Absent by default: every spell's skill level reads 0.
    pub(super) skill_lines: Option<benilla_formats::SkillLineCatalog>,
}

type Getter = dyn Fn(&str) -> Option<String>;

impl TestCtx {
    pub(super) fn new() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let vm = benilla_ui::script::UiScript::new().expect("VM");
        crate::ui_host::script::load_ui_for_test(&vm, "Interface\\FrameXML\\GlobalStrings.lua");
        Self {
            items: Items::default(),
            commands: NetCommands(tx),
            _rx: rx,
            get: Box::new(move |key| benilla_ui::strings::global(vm.lua(), key)),
            spell_mods: crate::spell::SpellModifiers::default(),
            skill_lines: None,
        }
    }

    fn ctx<'a, 'w, 's>(
        &'a mut self,
        objects: &'a Objects<'w, 's>,
        form: u8,
        sub_classes: Option<&'a benilla_formats::ItemSubClassCatalog>,
    ) -> ViewCtx<'a, 'w, 's> {
        self.ctx_for(objects, form, sub_classes, None)
    }

    fn ctx_engaged<'a, 'w, 's>(
        &'a mut self,
        objects: &'a Objects<'w, 's>,
        store: Option<&'a ObjectStore>,
        target_reach: f32,
    ) -> ViewCtx<'a, 'w, 's> {
        let mut ctx = self.ctx_for(objects, 0, None, store);
        ctx.attack_target = Some(benilla_formats::RangeUnit::still(target_reach));
        ctx
    }

    pub(super) fn ctx_for<'a, 'w, 's>(
        &'a mut self,
        objects: &'a Objects<'w, 's>,
        form: u8,
        sub_classes: Option<&'a benilla_formats::ItemSubClassCatalog>,
        store: Option<&'a ObjectStore>,
    ) -> ViewCtx<'a, 'w, 's> {
        ViewCtx {
            home_area: None,
            form,
            store,
            caster: ViewCaster::Player,
            range_caster: benilla_formats::RangeUnit::still(
                store.map_or(1.5, |s| s.0.unit_combat_reach()),
            ),
            attack_target: None,
            objects,
            items: &self.items,
            commands: &self.commands,
            sub_classes,
            item_dbc: None,
            skill_lines: self.skill_lines.as_ref(),
            spell_mods: &self.spell_mods,
            slots: None,
            bound: None,
            pet_bar: None,
            get: self.get.as_ref(),
            known: &NO_SPELLS,
            auras: None,
            caster_auras: None,
            operands: &crate::spell::text_caster::Operands::ZERO,
            difficulty: None,
            rune_costs: None,
            totem_categories: None,
            reputations: None,
            factions: None,
        }
    }

    /// The pet view's context: the player `store`, and `pet` the unit the selector reads.
    fn pet_ctx<'a, 'w, 's>(
        &'a mut self,
        objects: &'a Objects<'w, 's>,
        store: Option<&'a ObjectStore>,
        pet: Option<&'a benilla_protocol::ObjectFields>,
    ) -> ViewCtx<'a, 'w, 's> {
        let mut ctx = self.ctx_for(objects, 0, None, store);
        ctx.caster = ViewCaster::Pet(pet);
        ctx
    }
}

/// A unit's fields: level (34) and base mana (162).
fn unit(level: u32, base_mana: u32) -> benilla_protocol::ObjectFields {
    benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100u32),
        (benilla_protocol::field::FIELD_UNIT_LEVEL, level),
        (benilla_protocol::field::FIELD_UNIT_BASE_MANA, base_mana),
    ])
}

/// The pet bar's views scale by the pet's level (with the selector: the charm or summon's
/// `[vtbl+0xa8]`, level × 5 capped at `maxLevel × 5`): Voidwalker Sacrifice rank 1 (7812: 305, 2.3
/// a level from 16, cap 22) reads 318 at 22 and at 30, and the player's own view of it, in no line
/// of the player's, reads the floor.
#[test]
fn a_pet_view_scales_sacrifice_by_the_pets_level() {
    let Some(spells) = real_spells() else { return };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let player = ObjectStore(unit(60, 1373));
    let absorb = |v: benilla_ui::script::SpellTooltipView, n: u32| {
        assert!(
            v.description.contains(&format!("absorb {n} damage")),
            "{n}: {}",
            v.description
        );
    };
    for (level, n) in [(16, 305), (22, 318), (30, 318)] {
        let pet = unit(level, 0);
        let v = spell_tooltip_view(
            7812,
            &spells,
            &mut t.pet_ctx(&objects, Some(&player), Some(&pet)),
        )
        .expect("Sacrifice view");
        absorb(v, n);
    }
    let v = spell_tooltip_view(
        7812,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&player)),
    )
    .expect("Sacrifice view");
    absorb(v, 305);
    // No pet unit reads level 0, which floors at the rank's base.
    let v = spell_tooltip_view(7812, &spells, &mut t.pet_ctx(&objects, Some(&player), None))
        .expect("Sacrifice view");
    absorb(v, 305);
}

/// Imp Blood Pact rank 1 (6307: 0.1 a level from 4, cap 14) reads 3 on a level-14 imp's bar.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn a_pet_view_scales_blood_pact_by_the_pets_level() {
    let Some(spells) = real_spells() else { return };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let player = ObjectStore(unit(60, 1373));
    let pet = unit(14, 0);
    let v = spell_tooltip_view(
        6307,
        &spells,
        &mut t.pet_ctx(&objects, Some(&player), Some(&pet)),
    )
    .expect("Blood Pact view");
    assert!(v.description.contains("Stamina by 3."), "{}", v.description);
    let v = spell_tooltip_view(
        6307,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&player)),
    )
    .expect("Blood Pact view");
    assert!(v.description.contains("Stamina by 2."), "{}", v.description);
}

/// Seduction (6358, 24% of base mana) on the pet bar costs 24% of the succubus's
/// `UNIT_FIELD_BASE_MANA`, as the reference reads the cost basis off the pet: 449 of 1874, not 329
/// of the warlock's 1373. No pet unit is the power-cost getter's -1, no cost cell.
#[test]
fn a_pet_view_costs_seduction_from_the_pets_base_mana() {
    let Some(spells) = real_spells() else { return };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let player = ObjectStore(unit(60, 1373));
    let pet = unit(60, 1874);
    let v = spell_tooltip_view(
        6358,
        &spells,
        &mut t.pet_ctx(&objects, Some(&player), Some(&pet)),
    )
    .expect("Seduction view");
    assert_eq!(v.cost.as_deref(), Some("449 Mana"));
    let v = spell_tooltip_view(
        6358,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&player)),
    )
    .expect("Seduction view");
    assert_eq!(v.cost.as_deref(), Some("329 Mana"), "the player's own view");
    let v = spell_tooltip_view(6358, &spells, &mut t.pet_ctx(&objects, Some(&player), None))
        .expect("Seduction view");
    assert_eq!(v.cost, None);
}

/// The cast line's mana test is signed (`0x624564`): a null caster's -1 (`0x8012fd`) reads "Instant".
#[test]
fn an_instant_mana_spell_without_a_caster_reads_instant() {
    use benilla_formats::{SpellCatalog, SpellDisplay};
    let _data = benilla_formats::wow_data_or_skip!();
    const SPELL: u32 = 900_701;
    let mut spells = Spells::empty_for_tests();
    spells.catalog = SpellCatalog::from_displays(
        [(
            SPELL,
            SpellDisplay {
                id: SPELL,
                name: "Instant".into(),
                mana_cost: 100,
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
    );
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let player = ObjectStore(unit(60, 1373));
    let mut ctx = t.ctx_for(&objects, 0, None, Some(&player));
    ctx.caster = ViewCaster::Pet(None);
    let v = spell_tooltip_view(SPELL, &spells, &mut ctx).expect("the pet view");
    assert_eq!(v.cast_time.as_deref(), Some("Instant"), "no pet");
    let mut ctx = t.ctx_for(&objects, 0, None, Some(&player));
    ctx.caster = ViewCaster::Inspect(None);
    let v = spell_tooltip_view(SPELL, &spells, &mut ctx).expect("the inspect view");
    assert_eq!(v.cast_time.as_deref(), Some("Instant"), "no inspect target");
    let pet = unit(60, 0);
    let mut ctx = t.ctx_for(&objects, 0, None, Some(&player));
    ctx.caster = ViewCaster::Pet(Some(&pet));
    let v = spell_tooltip_view(SPELL, &spells, &mut ctx).expect("the pet view");
    assert_eq!(
        v.cast_time.as_deref(),
        Some("Instant cast"),
        "a pet pays the cost"
    );
}

/// A channeled spell's negative cast time still reads "Channeled": the channel arm (`0x6244ee`) precedes the negative-time arm (`0x62450d`).
#[test]
fn a_channeled_spell_with_a_negative_time_reads_channeled() {
    const VOLLEY: u32 = 58434;
    let Some(spells) = real_spells() else { return };
    let d = spells.catalog.get(VOLLEY).expect("Volley 58434");
    assert!(d.tooltip_channeled(), "AttributesEx {:#x}", d.attributes_ex);
    assert!(d.tooltip_on_next_ranged(), "Attributes {:#x}", d.attributes);
    let row = spells
        .cast_times
        .get(d.casting_time_index)
        .expect("Volley's cast-time row");
    assert!(
        row.resolved_ms(80, d.base_level) < 0,
        "the negative time the channel arm precedes"
    );
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let player = ObjectStore(unit(80, 1000));
    let v = spell_tooltip_view(
        VOLLEY,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&player)),
    )
    .expect("the Volley view");
    assert_eq!(v.cast_time.as_deref(), Some("Channeled"));
}

/// `AttributesEx6` `0x1` empties the cooldown cell (`0x62459f`-`0x6245a6`).
#[test]
fn a_hidden_cooldown_leaves_its_cell_empty() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let player = ObjectStore(unit(80, 1000));
    let mut cell = |id: u32, spells: &Spells| {
        spell_tooltip_view(id, spells, &mut t.ctx_for(&objects, 0, None, Some(&player)))
            .expect("the view")
            .cooldown
    };
    let mut spells = Spells::empty_for_tests();
    for (ex6, want) in [(0x0, Some("1 min cooldown")), (0x1, None)] {
        let d = benilla_formats::SpellDisplay {
            attributes_ex6: ex6,
            recovery_ms: 60_000,
            ..Default::default()
        };
        spells.catalog =
            benilla_formats::SpellCatalog::from_displays([(1, d)].into_iter().collect());
        assert_eq!(cell(1, &spells).as_deref(), want, "{ex6:#x}");
    }
    // Chimera Shot - Scorpid, 60 s in the shipped row.
    const SCORPID: u32 = 53359;
    let Some(shipped) = real_spells() else { return };
    let d = shipped.catalog.get(SCORPID).expect("53359");
    assert_eq!(d.recovery_ms.max(d.category_recovery_ms), 60_000);
    assert_eq!(cell(SCORPID, &shipped), None);
}

/// The `$g`/`$G` branch reads the active player's `UNIT_FIELD_BYTES_0` byte 2: the first form on 0,
/// the second on anything else. A female player's Conjure Food and Water (587, 5504) tooltips read
/// "her allies" and Hellfire (1949) "to herself".
#[test]
fn a_female_players_spell_tooltips_take_the_second_gender_form() {
    let Some(spells) = real_spells() else { return };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    // A level 60 player whose `UNIT_FIELD_BYTES_0` (36) holds `gender` in byte 2.
    let player = |gender: u32| {
        let mut fields = unit(60, 1373);
        fields.merge(benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_BYTES_0,
            gender << 16,
        )]));
        ObjectStore(fields)
    };
    let (her, him) = (player(1), player(0));
    let mut text = |id: u32, store: &ObjectStore| {
        spell_tooltip_view(id, &spells, &mut t.ctx_for(&objects, 0, None, Some(store)))
            .unwrap_or_else(|| panic!("spell {id} view"))
            .description
    };
    for id in [587u32, 5504] {
        let female = text(id, &her);
        assert!(female.contains("the mage and her allies"), "{id}: {female}");
        let male = text(id, &him);
        assert!(male.contains("the mage and his allies"), "{id}: {male}");
    }
    let hellfire = text(1949, &her);
    assert!(hellfire.contains("Fire damage to herself"), "{hellfire}");
    // The branch looks the active player up: a pet view reads the player's gender, never the pet's.
    let pet = unit(20, 0);
    let pets = spell_tooltip_view(
        587,
        &spells,
        &mut t.pet_ctx(&objects, Some(&her), Some(&pet)),
    )
    .expect("Conjure Food view")
    .description;
    assert!(pets.contains("the mage and her allies"), "{pets}");
}

/// An object index with nothing streamed: no worn item, and every reagent count 0.
fn no_objects() -> crate::windows::items::TestObjects {
    crate::windows::items::TestObjects::new()
}

fn empty_player() -> ObjectStore {
    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_UNIT_HEALTH,
        100u32,
    )]))
}

/// Battle Shout rank 1's `$s1` (14 + 1d1, 0.5 a level from 1, cap 11) scales by the player's skill
/// in its line over 5, not the character level: a class line sits at level × 5 (vmangos
/// `Player::UpdateSkillsForLevel`), so levels 1, 11 and 60 read 15, 20 and 20.
#[test]
fn battle_shout_description_scales_by_the_skill_level() {
    use benilla_protocol::messages::FIELD_PLAYER_SKILL_INFO_1_1;
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let spells = Spells {
        power_displays: Default::default(),
        difficulties: Default::default(),
        catalog: benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc"),
        forms: benilla_formats::load_shapeshift_forms(&mut chain).expect("forms"),
        ranges: benilla_formats::load_spell_ranges(&mut chain).expect("ranges"),
        cast_times: benilla_formats::load_spell_cast_times(&mut chain).expect("cast times"),
        durations: benilla_formats::load_spell_durations(&mut chain).expect("durations"),
        radii: benilla_formats::load_spell_radii(&mut chain).expect("radii"),
    };
    let skill_lines = benilla_formats::load_skill_line_catalog(&mut chain).expect("skill lines");
    let line = skill_lines
        .spell_to_line(6673, 0, 0)
        .expect("Battle Shout's line");
    let mut t = TestCtx::new();
    t.skill_lines = Some(skill_lines);
    let mut objs = no_objects();
    let objects = objs.get();
    // (character level, skill value, attack power); the last is a level 60 at skill 5.
    for (level, skill, ap) in [(1, 5, 15), (11, 55, 20), (60, 300, 20), (60, 5, 15)] {
        let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_LEVEL, level),
            (FIELD_PLAYER_SKILL_INFO_1_1, line),
            (FIELD_PLAYER_SKILL_INFO_1_1 + 1, skill | 300 << 16),
        ]));
        let view = spell_tooltip_view(
            6673,
            &spells,
            &mut t.ctx_for(&objects, 0, None, Some(&store)),
        )
        .expect("Battle Shout view");
        assert!(
            view.description.contains(&format!("by {ap}.")),
            "level {level}, skill {skill}: {}",
            view.description
        );
    }
}

/// A one-handed sword in the visible main hand (`0x6e0537`).
const SWORD: u32 = 3001;

/// Our fields at level 80: `skills` as (line, value) and, `held`, the sword in the main hand.
fn swordsman(skills: &[(u32, u32)], held: bool, unit_flags: u32) -> ObjectStore {
    use benilla_protocol::messages::FIELD_PLAYER_SKILL_INFO_1_1;
    let mut pairs = vec![
        (benilla_protocol::field::FIELD_UNIT_LEVEL, 80),
        (benilla_protocol::field::FIELD_UNIT_FLAGS, unit_flags),
    ];
    for (slot, &(line, value)) in (0u16..).zip(skills) {
        pairs.push((FIELD_PLAYER_SKILL_INFO_1_1 + 3 * slot, line));
        pairs.push((
            FIELD_PLAYER_SKILL_INFO_1_1 + 3 * slot + 1,
            value | 400 << 16,
        ));
    }
    if held {
        let field = benilla_protocol::field::player_visible_item_entry_field(15);
        pairs.push((field, SWORD));
    }
    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs))
}

fn sword_items() -> Items {
    let mut sword = crate::items::test_template("Sword");
    sword.class = 2;
    sword.subclass = 7;
    let mut items = Items::default();
    items.insert_template(SWORD, Some(sword));
    items
}

fn install_spells(chain: &mut benilla_formats::Chain) -> Spells {
    Spells {
        power_displays: Default::default(),
        difficulties: Default::default(),
        catalog: benilla_formats::load_spell_catalog(chain).expect("Spell.dbc"),
        forms: benilla_formats::load_shapeshift_forms(chain).expect("forms"),
        ranges: benilla_formats::load_spell_ranges(chain).expect("ranges"),
        cast_times: benilla_formats::load_spell_cast_times(chain).expect("cast times"),
        durations: benilla_formats::load_spell_durations(chain).expect("durations"),
        radii: benilla_formats::load_spell_radii(chain).expect("radii"),
    }
}

/// `0x57abdf`, `0x7ff7c3`, `0x6dc34f`: Strike 12057 (weapon damage plus `$s1`: base points 7 + 1
/// side, 2.25 a level from 1) is in no skill line of ours, so its level is the worn sword's skill.
/// At Swords 205 that is 205 / 5 = 41, 40 levels over base: 8 + 40 x 2.25 = 98. With no sword to
/// read, or a disarmed one, its own line gives level 0 and the flat 8.
#[test]
fn a_weapon_spells_text_scales_by_the_worn_weapons_skill() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let spells = install_spells(&mut chain);
    let skill_lines = benilla_formats::load_skill_line_catalog(&mut chain).expect("skill lines");
    let swords = skill_lines
        .spell_to_line(201, 0, 0)
        .expect("One-Handed Swords' line");
    let mut t = TestCtx::new();
    t.skill_lines = Some(skill_lines);
    t.items = sword_items();
    let mut objs = no_objects();
    let objects = objs.get();
    let disarmed = crate::units::creature_anim::UNIT_FLAG_DISARMED;
    for (held, flags, points) in [(true, 0, 98), (false, 0, 8), (true, disarmed, 8)] {
        let store = swordsman(&[(swords, 205)], held, flags);
        let mut ctx = t.ctx_for(&objects, 0, None, Some(&store));
        let view = spell_tooltip_view(12057, &spells, &mut ctx).expect("Strike view");
        assert!(
            view.description.ends_with(&format!("plus {points}.")),
            "held {held}, flags {flags:#x}: {}",
            view.description
        );
    }
}

/// `0x800abc` and `0x7ff7c3` read one level (`0x7ff070`): the worn sword's skill for a sword
/// spell, capped by the proficiency row's `maxLevel` (`0x6dc3b6`), the spell's own line for one
/// that needs no weapon, and the pet's level with no swap. Duration row 427 is -10 min and 1 min
/// a level up to 10 min.
#[test]
fn a_text_reads_points_and_duration_at_one_swapped_level() {
    const STRIKE: u32 = 900_001;
    const PLAIN: u32 = 900_002;
    const SWORDS: u32 = 201;
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let mut spells = install_spells(&mut chain);
    let spell = |id: u32, mask: u32| benilla_formats::SpellDisplay {
        id,
        description: Some("$s1 for $d.".into()),
        equipped_item_class: 2,
        equipped_item_subclass_mask: mask,
        duration_index: 427,
        base_level: 1,
        effects: [2, 0, 0],
        effect_die_sides: [1, 0, 0],
        effect_real_points_per_level: [1.0, 0.0, 0.0],
        ..Default::default()
    };
    let catalog = |weapon_max_level: u32| {
        let swords = benilla_formats::SpellDisplay {
            id: SWORDS,
            attributes: 0x40,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 7,
            max_level: weapon_max_level,
            ..Default::default()
        };
        benilla_formats::SpellCatalog::from_displays(
            [
                (SWORDS, swords),
                (STRIKE, spell(STRIKE, 1 << 7)),
                (PLAIN, spell(PLAIN, 0)),
            ]
            .into_iter()
            .collect(),
        )
    };
    let mut t = TestCtx::new();
    t.skill_lines = Some(benilla_formats::SkillLineCatalog::from_spell_lines([
        (SWORDS, 43),
        (STRIKE, 26),
        (PLAIN, 26),
    ]));
    t.items = sword_items();
    let mut objs = no_objects();
    let objects = objs.get();
    // Own line 75 is level 15, Swords 105 level 21.
    let skills = [(26, 75), (43, 105)];
    for (id, held, weapon_max_level, want) in [
        (STRIKE, true, 0, "21 for 10 min."),
        (STRIKE, false, 0, "15 for 4 min."),
        (STRIKE, true, 18, "18 for 7 min."),
        (PLAIN, true, 0, "15 for 4 min."),
    ] {
        spells.catalog = catalog(weapon_max_level);
        let store = swordsman(&skills, held, 0);
        let mut ctx = t.ctx_for(&objects, 0, None, Some(&store));
        let view = spell_tooltip_view(id, &spells, &mut ctx).expect("view");
        assert_eq!(
            view.description, want,
            "{id}, held {held}, cap {weapon_max_level}"
        );
    }
    spells.catalog = catalog(0);
    let store = swordsman(&skills, true, 0);
    let pet = unit(13, 0);
    let mut ctx = t.pet_ctx(&objects, Some(&store), Some(&pet));
    let view = spell_tooltip_view(STRIKE, &spells, &mut ctx).expect("pet view");
    assert_eq!(view.description, "13 for 2 min.");
}

/// Fireball rank 1 (133) end to end: description 138, cast index 18 (1500 ms), duration 30.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn fireball_view_on_real_data() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let spells = Spells {
        power_displays: Default::default(),
        difficulties: Default::default(),
        catalog: benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc"),
        forms: benilla_formats::load_shapeshift_forms(&mut chain).expect("SpellShapeshiftForm.dbc"),
        ranges: benilla_formats::load_spell_ranges(&mut chain).expect("SpellRange.dbc"),
        cast_times: benilla_formats::load_spell_cast_times(&mut chain).expect("SpellCastTimes.dbc"),
        durations: benilla_formats::load_spell_durations(&mut chain).expect("SpellDuration.dbc"),
        radii: benilla_formats::load_spell_radii(&mut chain).expect("SpellRadius.dbc"),
    };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let v = spell_tooltip_view(133, &spells, &mut t.ctx(&objects, 0, None)).expect("Fireball view");
    assert_eq!(v.name, "Fireball");
    assert_eq!(v.rank.as_deref(), Some("Rank 1"));
    assert_eq!(v.cost.as_deref(), Some("30 Mana"));
    assert_eq!(v.range.as_deref(), Some("35 yd range"));
    assert_eq!(v.cast_time.as_deref(), Some("1.5 sec cast"));
    assert_eq!(
        v.cooldown, None,
        "Fireball has no recovery in either column"
    );
    assert_eq!(v.requires_form, None);
    assert!(
        v.description.starts_with("Hurls a fiery ball that causes"),
        "got: {}",
        v.description
    );
    assert!(
        v.description.contains(" to ") && v.description.contains("Fire damage"),
        "the $s range substituted: {}",
        v.description
    );
    assert!(
        !v.description.contains('$'),
        "no unsubstituted tokens: {}",
        v.description
    );

    // Charge rank 1 (100): range row 95 = {8, 25}, a cooldown only in the category column
    // (15000), and the Stances form line (0x10000 is form 17).
    let v = spell_tooltip_view(100, &spells, &mut t.ctx(&objects, 0, None)).expect("Charge view");
    assert_eq!(v.name, "Charge");
    assert_eq!(v.rank.as_deref(), Some("Rank 1"));
    assert_eq!(v.cost, None, "Charge costs nothing (it generates rage)");
    assert_eq!(v.range.as_deref(), Some("8-25 yd range"));
    assert_eq!(v.cast_time.as_deref(), Some("Instant"));
    assert_eq!(v.cooldown.as_deref(), Some("15 sec cooldown"));
    assert_eq!(v.requires_form.as_deref(), Some("Requires Battle Stance"));
    assert!(!v.form_met, "form 0 (unshifted) does not satisfy the mask");
    assert_eq!(
        v.description,
        "Charge an enemy, generate 9 rage, and stun it for 1 sec.  Cannot be used in combat."
    );
    let v = spell_tooltip_view(100, &spells, &mut t.ctx(&objects, 17, None)).expect("Charge view");
    assert!(v.form_met, "form 17 = Battle Stance satisfies the mask");

    // A permissive Stances mask (`AttributesEx2` bit 19) prints no line, though its forms have
    // names: bit 27 is form 28, bit 31 form 32.
    for (id, name, mask) in [
        (588u32, "Inner Fire", 0x0800_0000u32),
        (8122, "Psychic Scream", 0x0800_0000),
        (2061, "Flash Heal", 0x8000_0000),
        (5176, "Wrath", 0x4000_0000),
    ] {
        let d = spells.catalog.get(id).expect(name);
        assert_eq!(d.stances, mask, "{name} carries the permissive mask");
        assert!(
            d.form_mask_is_permissive(),
            "{name} carries AttributesEx2 b19"
        );
        let v = spell_tooltip_view(id, &spells, &mut t.ctx(&objects, 0, None)).expect(name);
        assert_eq!(v.requires_form, None, "{name} demands no form");
    }
}

/// The form line's colour passes when the caster's auras hold a type-275 aura naming the spell
/// (`0x7283a0`), and not on a mask that misses it, another spell family or an unapplied effect.
#[test]
fn a_275_aura_marks_the_form_line_met() {
    benilla_formats::wow_data_or_skip!();
    use crate::units::unit_auras::UnitAuras;
    use benilla_formats::SpellDisplay;
    const SPELL: u32 = 100;
    const AURA: u32 = 57499;

    // The asked spell needs form 17 (Battle Stance) and sits in family 7, flag 5.
    let spells_with = |aura_family: u32, mask: u32| {
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    SPELL,
                    SpellDisplay {
                        stances: 1 << 16,
                        spell_family: 7,
                        spell_family_flags: 1 << 5,
                        ..Default::default()
                    },
                ),
                (
                    AURA,
                    SpellDisplay {
                        spell_family: aura_family,
                        effect_apply_aura: [275, 0, 0],
                        effect_spell_class_mask: [[mask, 0, 0], [0; 3], [0; 3]],
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        spells
    };

    let held = UnitAuras::of(1, &[(0, AURA, 1)]);
    let unapplied = UnitAuras::of(1, &[(0, AURA, 2)]);
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let mut ctx = t.ctx(&objects, 0, None);
    let spells = spells_with(7, 1 << 5);
    let form_met = |ctx: &mut ViewCtx, spells: &Spells| {
        spell_tooltip_view(SPELL, spells, ctx)
            .expect("the synthetic spell's view")
            .form_met
    };
    assert!(!form_met(&mut ctx, &spells), "unshifted and no aura");
    ctx.caster_auras = Some(&held);
    assert!(form_met(&mut ctx, &spells), "the matching aura passes");
    ctx.caster_auras = Some(&unapplied);
    assert!(!form_met(&mut ctx, &spells), "the effect bit is clear");
    ctx.caster_auras = Some(&held);
    let missed = spells_with(7, 1 << 6);
    assert!(!form_met(&mut ctx, &missed), "the mask misses the spell");
    let other_family = spells_with(8, 1 << 5);
    assert!(
        !form_met(&mut ctx, &other_family),
        "another spell family does not name it"
    );
}

/// Improved Devotion Aura's +25% on op 8 reaches the spell's description, 55 armor to 68; the aura
/// text expands as the aura tooltip expands it, with the points' modifiers off, so it keeps 55.
#[test]
fn improved_devotion_aura_updates_the_description_but_not_the_aura_text() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let mut spells = Spells::empty_for_tests();
    spells.catalog = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
    spells.ranges = benilla_formats::load_spell_ranges(&mut chain).expect("SpellRange.dbc");
    spells.durations =
        benilla_formats::load_spell_durations(&mut chain).expect("SpellDuration.dbc");
    spells.radii = benilla_formats::load_spell_radii(&mut chain).expect("SpellRadius.dbc");
    let devotion = spells.catalog.get(465).expect("Devotion Aura rank 1");
    let bit = devotion.spell_family_flags.trailing_zeros() as u8;
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let base = spell_tooltip_view(465, &spells, &mut t.ctx(&objects, 0, None)).unwrap();
    assert!(base.description.contains("55 additional armor"));
    assert!(base.aura_description.contains("55"));

    t.spell_mods.set_class_family(devotion.spell_family);
    t.spell_mods.set(false, bit, 8, 25);
    let improved = spell_tooltip_view(465, &spells, &mut t.ctx(&objects, 0, None)).unwrap();
    assert!(improved.description.contains("68 additional armor"));
    assert_eq!(improved.aura_description, base.aura_description);
}

/// Fire Blast rank 1's 8 s is its category recovery, its own recovery 0; Improved Fire Blast's flat
/// op 11 shortens the category value, and the cell shows the larger column.
#[test]
fn improved_fire_blast_shortens_the_cooldown_cell() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let mut spells = Spells::empty_for_tests();
    spells.catalog = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
    let fire_blast = spells.catalog.get(2136).expect("Fire Blast rank 1");
    assert_eq!(
        (fire_blast.recovery_ms, fire_blast.category_recovery_ms),
        (0, 8_000)
    );
    let bit = fire_blast.spell_family_flags.trailing_zeros() as u8;
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let base = spell_tooltip_view(2136, &spells, &mut t.ctx(&objects, 0, None)).unwrap();
    assert_eq!(base.cooldown.as_deref(), Some("8 sec cooldown"));

    t.spell_mods.set_class_family(fire_blast.spell_family);
    t.spell_mods
        .set(true, bit, crate::spell::OP_COOLDOWN, -1_500);
    let improved = spell_tooltip_view(2136, &spells, &mut t.ctx(&objects, 0, None)).unwrap();
    assert_eq!(improved.cooldown.as_deref(), Some("6.5 sec cooldown"));
}

/// The cast cell reads the cast-time getter with selector 1: op 10 applies and nothing clamps, so a
/// modifier past the whole cast time reaches the negative "Instant cast" arm, where a clamped zero
/// would take the no-mana "Instant".
#[test]
fn the_cast_cell_takes_op_10_unclamped() {
    // The cells fill the install's `GlobalStrings.lua`.
    let _data = benilla_formats::wow_data_or_skip!();
    let mut spells = Spells::empty_for_tests();
    let rage_cast = benilla_formats::SpellDisplay {
        name: "Rage Cast".into(),
        casting_time_index: 5,
        power_type: 1,
        spell_family: 4,
        spell_family_flags: 1,
        ..Default::default()
    };
    spells.catalog =
        benilla_formats::SpellCatalog::from_displays([(900_001, rage_cast)].into_iter().collect());
    spells.cast_times = benilla_formats::SpellCastTimeCatalog::from_rows([(
        5,
        benilla_formats::SpellCastTime {
            base_ms: 1500,
            per_level_ms: 0,
            minimum_ms: 1500,
        },
    )]);
    let mut objs = no_objects();
    let objects = objs.get();
    let cell = |flat: i32| {
        let mut t = TestCtx::new();
        t.spell_mods.set_class_family(4);
        t.spell_mods.set(true, 0, crate::spell::OP_CAST_TIME, flat);
        spell_tooltip_view(900_001, &spells, &mut t.ctx(&objects, 0, None))
            .unwrap()
            .cast_time
    };
    assert_eq!(cell(0).as_deref(), Some("1.5 sec cast"));
    assert_eq!(cell(-500).as_deref(), Some("1 sec cast"));
    assert_eq!(cell(-1500).as_deref(), Some("Instant"), "exactly zero");
    assert_eq!(cell(-2000).as_deref(), Some("Instant cast"), "below zero");
}

#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn cost_and_cast_cells_on_real_data() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let spells = Spells {
        power_displays: Default::default(),
        difficulties: Default::default(),
        catalog: benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc"),
        forms: benilla_formats::load_shapeshift_forms(&mut chain).expect("SpellShapeshiftForm.dbc"),
        ranges: benilla_formats::load_spell_ranges(&mut chain).expect("SpellRange.dbc"),
        cast_times: benilla_formats::load_spell_cast_times(&mut chain).expect("SpellCastTimes.dbc"),
        durations: benilla_formats::load_spell_durations(&mut chain).expect("SpellDuration.dbc"),
        radii: benilla_formats::load_spell_radii(&mut chain).expect("SpellRadius.dbc"),
    };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    // A level-60 store: max health 4000, base mana 1000 and base health 1689 (fields: health 22,
    // max health 28, level 34, base mana 162, base health 163).
    let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 3500u32),
        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 4000),
        (benilla_protocol::field::FIELD_UNIT_LEVEL, 60),
        (benilla_protocol::field::FIELD_UNIT_BASE_MANA, 1000),
        (benilla_protocol::field::FIELD_UNIT_BASE_HEALTH, 1689),
    ]));

    // Bloodrage (2687): 20% of base health; bare "Instant" on a non-mana type.
    let v = spell_tooltip_view(
        2687,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Bloodrage view");
    assert_eq!(v.cost.as_deref(), Some("337 Health"), "20% of 1689");
    assert_eq!(v.cast_time.as_deref(), Some("Instant"));

    // Life Tap (1454): the 5875 data has no cost columns for any rank, so the cell is empty.
    let v = spell_tooltip_view(
        1454,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Life Tap view");
    assert_eq!(v.cost, None, "1.12 Life Tap has no cost cell");
    assert_eq!(
        v.cast_time.as_deref(),
        Some("Instant"),
        "health type, not mana"
    );

    // Health Funnel (755): the `_PER_TIME` form in health, and a channeled cast cell.
    let v = spell_tooltip_view(
        755,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Health Funnel view");
    assert_eq!(v.cost.as_deref(), Some("11 Health, plus 5 per sec"));
    assert_eq!(v.cast_time.as_deref(), Some("Channeled"));

    // Judgement (20271): 6% of base mana resolves to a flat number; a DBC-only view has only
    // the flat cost, none here.
    let v = spell_tooltip_view(
        20271,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Judgement view");
    assert_eq!(v.cost.as_deref(), Some("60 Mana"), "6% of base mana 1000");
    let v =
        spell_tooltip_view(20271, &spells, &mut t.ctx(&objects, 0, None)).expect("Judgement view");
    assert_eq!(v.cost, None, "a DBC-only view cannot resolve a pct cost");

    // Heroic Strike (78): rage is wire 150 ÷ 10, and "Next melee" is the cast cell.
    let v = spell_tooltip_view(78, &spells, &mut t.ctx_for(&objects, 0, None, Some(&store)))
        .expect("Heroic Strike view");
    assert_eq!(v.cost.as_deref(), Some("15 Rage"));
    assert_eq!(v.cast_time.as_deref(), Some("Next melee"));

    // Throw (2764) and Auto Shot (75) read "Attack speed" off `Attributes & 0x2` alone; Attack
    // (6603), `Effect[0]` ATTACK, omits the line.
    let v = spell_tooltip_view(
        2764,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Throw view");
    assert_eq!(v.cast_time.as_deref(), Some("Attack speed"));
    let v = spell_tooltip_view(75, &spells, &mut t.ctx_for(&objects, 0, None, Some(&store)))
        .expect("Auto Shot view");
    assert_eq!(v.cast_time.as_deref(), Some("Attack speed"));
    let v = spell_tooltip_view(
        6603,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Attack view");
    assert_eq!(v.cast_time, None, "ATTACK Effect[0] omits the line");

    // Mind Flay (15407): a channeled mana spell.
    let v = spell_tooltip_view(
        15407,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Mind Flay view");
    assert_eq!(v.cost.as_deref(), Some("45 Mana"));
    assert_eq!(v.cast_time.as_deref(), Some("Channeled"));
}

/// The range cell: the melee row prints a number off the reaches, an authored row its own, and the
/// on-next-swing and self rows nothing.
#[test]
fn range_cell_on_real_data() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let spells = Spells {
        power_displays: Default::default(),
        difficulties: Default::default(),
        catalog: benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc"),
        forms: benilla_formats::load_shapeshift_forms(&mut chain).expect("SpellShapeshiftForm.dbc"),
        ranges: benilla_formats::load_spell_ranges(&mut chain).expect("SpellRange.dbc"),
        cast_times: benilla_formats::load_spell_cast_times(&mut chain).expect("SpellCastTimes.dbc"),
        durations: benilla_formats::load_spell_durations(&mut chain).expect("SpellDuration.dbc"),
        radii: benilla_formats::load_spell_radii(&mut chain).expect("SpellRadius.dbc"),
    };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    // A default-reach player: `UNIT_FIELD_COMBATREACH` (130) unset reads the descriptor's 1.5.
    let store = empty_player();

    // Sinister Strike (1752) is on row 2 "Combat Range", the one row with flags bit 0:
    // 1.5 + 1.5 + 1.3333334 = 4.333 is under the 5.0 floor.
    let d = spells.catalog.get(1752).expect("Sinister Strike 1752");
    assert_eq!(d.range_index, 2, "the melee row");
    assert!(spells.ranges.get(2).expect("row 2").is_melee());
    let v = spell_tooltip_view(
        1752,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Sinister Strike view");
    assert_eq!(v.range.as_deref(), Some("Melee Range"));

    // With a range modifier (op 5) on the spell the melee row prints its number (`0x623f33`); a
    // percentage alone leaves the melee arm's numbers as they are.
    t.spell_mods.set_class_family(d.spell_family);
    let bit = d.spell_family_flags.trailing_zeros() as u8;
    t.spell_mods.set(false, bit, crate::spell::OP_RANGE, 10);
    let v = spell_tooltip_view(
        1752,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Sinister Strike view");
    assert_eq!(v.range.as_deref(), Some("5 yd range"));

    // A 4.0 reach: 4.0 + 4.0 + 1.3333334 = 9.333, rounded to 9.
    let big = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_UNIT_COMBATREACH,
        4.0f32.to_bits(),
    )]));
    let v = spell_tooltip_view(1752, &spells, &mut t.ctx_for(&objects, 0, None, Some(&big)))
        .expect("Sinister Strike view");
    assert_eq!(v.range.as_deref(), Some("9 yd range"));

    // The second reach is the auto-attack target's: 1.5 + 4.0 + 1.3333334 = 6.833, rounded to 7.
    let v = spell_tooltip_view(
        1752,
        &spells,
        &mut t.ctx_engaged(&objects, Some(&store), 4.0),
    )
    .expect("Sinister Strike view");
    assert_eq!(v.range.as_deref(), Some("7 yd range"));

    // Both units running: the moving bonus goes on the floor, 5.0 + 2.6667 = 7.667, rounded to 8.
    let running = benilla_formats::UnitMotion {
        flags: 1,
        speed: 7.0,
        walk_speed: 2.5,
    };
    let runner = benilla_formats::RangeUnit {
        motion: running,
        ..benilla_formats::RangeUnit::still(1.5)
    };
    let mut ctx = t.ctx_for(&objects, 0, None, Some(&store));
    ctx.range_caster = runner;
    ctx.attack_target = Some(runner);
    let v = spell_tooltip_view(1752, &spells, &mut ctx).expect("Sinister Strike view");
    assert_eq!(v.range.as_deref(), Some("8 yd range"));
    // One of them standing, or no auto-attack target to read: the floor.
    ctx.attack_target = Some(benilla_formats::RangeUnit::still(1.5));
    let v = spell_tooltip_view(1752, &spells, &mut ctx).expect("Sinister Strike view");
    assert_eq!(v.range.as_deref(), Some("5 yd range"));
    ctx.attack_target = None;
    let v = spell_tooltip_view(1752, &spells, &mut ctx).expect("Sinister Strike view");
    assert_eq!(v.range.as_deref(), Some("5 yd range"));
    // The ranged arm passes no target, so the bonus never reaches an authored row: Fireball's 35.
    ctx.attack_target = Some(runner);
    let v = spell_tooltip_view(133, &spells, &mut ctx).expect("Fireball view");
    assert_eq!(v.range.as_deref(), Some("35 yd range"));

    // An authored row: Fireball's 0-35.
    let v = spell_tooltip_view(
        133,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Fireball view");
    assert_eq!(v.range.as_deref(), Some("35 yd range"));

    // The tooltip passes a null target, so the auto-attack target pads no ranged row: Fireball
    // still reads its 35 while you swing at a 1.5-reach unit, and Charge its 8-25.
    let v = spell_tooltip_view(
        133,
        &spells,
        &mut t.ctx_engaged(&objects, Some(&store), 1.5),
    )
    .expect("Fireball view");
    assert_eq!(v.range.as_deref(), Some("35 yd range"));
    let v = spell_tooltip_view(
        100,
        &spells,
        &mut t.ctx_engaged(&objects, Some(&store), 1.5),
    )
    .expect("Charge view");
    assert_eq!(v.range.as_deref(), Some("8-25 yd range"));

    // An authored pair, `"%d-%d"`: Charge's 8-25, which the reach does not change.
    let v = spell_tooltip_view(100, &spells, &mut t.ctx_for(&objects, 0, None, Some(&big)))
        .expect("Charge view");
    assert_eq!(v.range.as_deref(), Some("8-25 yd range"));

    // No cell: Heroic Strike (78)'s on-next-swing attributes skip it before the resolver, and
    // Bloodrage (2687)'s self row resolves max 0.
    let v = spell_tooltip_view(78, &spells, &mut t.ctx_for(&objects, 0, None, Some(&store)))
        .expect("Heroic Strike view");
    assert_eq!(v.range, None, "Attributes & 0x404 → no range cell");
    let v = spell_tooltip_view(
        2687,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Bloodrage view");
    assert_eq!(v.range, None, "the self row resolves max 0");
}

/// The required-item, chance-to-X and reagents lines on the real data.
#[test]
fn the_required_item_chance_and_reagent_lines_on_real_data() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let spells = Spells {
        power_displays: Default::default(),
        difficulties: Default::default(),
        catalog: benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc"),
        forms: benilla_formats::load_shapeshift_forms(&mut chain).expect("SpellShapeshiftForm.dbc"),
        ranges: benilla_formats::load_spell_ranges(&mut chain).expect("SpellRange.dbc"),
        cast_times: benilla_formats::load_spell_cast_times(&mut chain).expect("SpellCastTimes.dbc"),
        durations: benilla_formats::load_spell_durations(&mut chain).expect("SpellDuration.dbc"),
        radii: benilla_formats::load_spell_radii(&mut chain).expect("SpellRadius.dbc"),
    };
    let subs = benilla_formats::load_item_sub_classes(&mut chain).expect("ItemSubClass.dbc");
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let store = empty_player();

    // 1. The wand Shoot (5019, class 2, subclass bit 19): "Requires Wands", red with no wand
    // worn; the same row gives the cast-fail line its singular "Wand".
    assert_eq!(subs.name(2, 19), Some("Wands"), "the verbose plural");
    assert_eq!(subs.display_name(2, 19), Some("Wand"), "the singular");
    let v = spell_tooltip_view(
        5019,
        &spells,
        &mut t.ctx_for(&objects, 0, Some(&subs), Some(&store)),
    )
    .expect("Shoot view");
    assert_eq!(v.requires_item.as_deref(), Some("Requires Wands"));
    assert!(!v.item_met, "nothing worn satisfies class 2 / bit 19 → red");
    // A multi-bit mask is named by `ItemSubClassMask.dbc`: Parry's 0x2a5f3 is the eleven melee
    // subclasses, one name.
    let parry = spells.catalog.get(3127).expect("Parry 3127");
    assert!(parry.equipped_item_subclass_mask.count_ones() > 1);
    let v = spell_tooltip_view(
        3127,
        &spells,
        &mut t.ctx_for(&objects, 0, Some(&subs), Some(&store)),
    )
    .expect("Parry view");
    assert_eq!(v.requires_item.as_deref(), Some("Requires Melee Weapon"));

    // 2. Attack (6603): `Effect[0] == 78` omits the cast line, though
    // `Attributes & 0x40` is clear.
    let d = spells.catalog.get(6603).expect("Attack 6603");
    assert_eq!(d.effects[0], 78, "SPELL_EFFECT_ATTACK");
    assert!(!d.passive, "6603 carries Attributes 0x10, not 0x40");
    let v = spell_tooltip_view(6603, &spells, &mut t.ctx(&objects, 0, None)).expect("Attack view");
    assert_eq!(v.cast_time, None, "the law's Effect[0] gate");
    // The chance line `Effect[0]` selects: ATTACK skips the passive gate. No descriptor, no line;
    // the wire's values are already percents.
    assert_eq!(v.chance, None, "no player streamed yet");
    let rated = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100u32),
        (
            benilla_protocol::field::FIELD_PLAYER_CRIT_PERCENTAGE,
            2.62f32.to_bits(),
        ), // PLAYER_CRIT_PERCENTAGE
        (
            benilla_protocol::field::FIELD_PLAYER_DODGE_PERCENTAGE,
            5.5f32.to_bits(),
        ), // PLAYER_DODGE_PERCENTAGE
    ]));
    let v = spell_tooltip_view(
        6603,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&rated)),
    )
    .expect("Attack view");
    assert_eq!(v.chance.as_deref(), Some("2.62% chance to crit"));
    // Dodge (81) is passive and reads its own field.
    let dodge = spells.catalog.get(81).expect("Dodge 81");
    assert_eq!(dodge.effects[0], 20, "SPELL_EFFECT_DODGE");
    assert!(dodge.passive, "81 carries Attributes 0x40");
    let v = spell_tooltip_view(81, &spells, &mut t.ctx_for(&objects, 0, None, Some(&rated)))
        .expect("Dodge view");
    assert_eq!(v.chance.as_deref(), Some("5.50% chance to dodge"));
    // None of the four effects: no line.
    let v = spell_tooltip_view(
        133,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&rated)),
    )
    .expect("Fireball view");
    assert_eq!(v.chance, None);

    // 3. Slow Fall (130): "Reagents: Light Feather", red while unowned; the name comes from the
    // item cache, seeded here as the server would.
    let d = spells.catalog.get(130).expect("Slow Fall 130");
    assert_eq!(d.reagents[0], (17056, 1), "Light Feather ×1");
    let v = spell_tooltip_view(
        130,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Slow Fall view");
    assert_eq!(
        v.reagents, None,
        "the template hasn't landed: the line waits rather than printing an id"
    );
    t.items
        .insert_template(17056, Some(crate::items::test_template("Light Feather")));
    let v = spell_tooltip_view(
        130,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("Slow Fall view");
    assert_eq!(
        v.reagents.as_deref(),
        Some("Reagents: |n|cffff2020Light Feather|r"),
        "count 1 prints no (N); unowned wraps in the builder's inline red"
    );

    // 4. `0x624e36` leaves the line out while the no-reagent-cost waiver (`0x800d60`) holds: the
    // class mask on the spell's own family and a set family bit, then preparation.
    let slow = spells.catalog.get(130).expect("Slow Fall 130");
    let bit = slow.spell_family_flags.trailing_zeros();
    assert!(
        bit < 96 && slow.spell_family != 0,
        "Slow Fall's family mask"
    );
    let word = (bit / 32) as u16;
    let masked = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_PLAYER_NO_REAGENT_COST_1 + word,
        1 << (bit % 32),
    )]));
    let mut mods = crate::spell::SpellModifiers::default();
    mods.set_class_family(slow.spell_family);
    t.spell_mods = mods;
    let v = spell_tooltip_view(
        130,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&masked)),
    )
    .expect("Slow Fall view");
    assert_eq!(v.reagents, None, "the class mask drops the reagents line");
    t.spell_mods.set_class_family(0);
    let v = spell_tooltip_view(
        130,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&masked)),
    )
    .expect("Slow Fall view");
    assert!(v.reagents.is_some(), "another class keeps the line");
    let reagents = slow.reagents;
    let prepared = benilla_formats::SpellDisplay {
        name: "Slow Fall".into(),
        reagents,
        attributes_ex5: 0x2,
        ..Default::default()
    };
    let spells_prep = Spells {
        catalog: benilla_formats::SpellCatalog::from_displays(
            [(130u32, prepared)].into_iter().collect(),
        ),
        ..Spells::empty_for_tests()
    };
    let v = spell_tooltip_view(
        130,
        &spells_prep,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("unprepared Slow Fall view");
    assert!(v.reagents.is_some(), "without the flag the line stays");
    let with_flag = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_UNIT_FLAGS,
        0x20,
    )]));
    let v = spell_tooltip_view(
        130,
        &spells_prep,
        &mut t.ctx_for(&objects, 0, None, Some(&with_flag)),
    )
    .expect("prepared Slow Fall view");
    assert_eq!(
        v.reagents, None,
        "preparation with the spell's AttributesEx5 bit 2 drops the line"
    );
}

/// Red only when the resolver finds no opener; a key, no requirement and no `Lock.dbc` row read
/// the ramp's green, and a known skill opener its margin's rung.
#[test]
fn the_locked_line_greens_when_the_lock_can_be_opened() {
    use crate::target::lock::{LockMatch, LockOutcome};
    let green = TooltipTint::Skill(1);
    let mining = |value| LockMatch {
        spell: 2575,
        value,
        required: 50,
    };

    // The Scarlet Key in hand at the Armory Door.
    assert_eq!(
        locked_line_tint(Some(LockOutcome::OpenByKey(7146)), None),
        green,
        "holding the key must read green"
    );
    // The same door without the key.
    assert_eq!(
        locked_line_tint(Some(LockOutcome::Unmet), None),
        TooltipTint::Red,
        "no key still reads red"
    );
    // A known skill opener ramps by its margin.
    assert_eq!(
        locked_line_tint(Some(LockOutcome::OpenBySpell(2575)), Some(mining(75))),
        TooltipTint::Skill(2)
    );
    // A lock row that imposes nothing, and a flag-locked object with no row at all.
    assert_eq!(locked_line_tint(Some(LockOutcome::Unlocked), None), green);
    assert_eq!(locked_line_tint(None, None), green);
}

/// The SKILL line (`0x626910`): no opener is pure red `LOCKED_WITH_SPELL`, silent when flag-locked;
/// a known opener is `LOCKED_WITH_SPELL_KNOWN` in its rung, red below the requirement, with the
/// colourblind prefix when the CVar is on.
#[test]
fn the_skill_lock_line_ramps_a_known_opener_by_its_margin() {
    use crate::target::lock::LockMatch;
    let at = |value| {
        Some(LockMatch {
            spell: 2575,
            value,
            required: 100,
        })
    };
    assert_eq!(
        skill_lock_line(None, false, false),
        Some(("LOCKED_WITH_SPELL", TooltipTint::PureRed, ""))
    );
    assert_eq!(skill_lock_line(None, true, false), None);
    let rung = |value| skill_lock_line(at(value), false, false).map(|(_, t, _)| t);
    assert_eq!(rung(99), Some(TooltipTint::Skill(4)), "short of it: red");
    assert_eq!(rung(100), Some(TooltipTint::Skill(3)), "+0: orange");
    assert_eq!(rung(125), Some(TooltipTint::Skill(2)), "+25: yellow");
    assert_eq!(rung(150), Some(TooltipTint::Skill(1)), "+50: green");
    assert_eq!(rung(200), Some(TooltipTint::Skill(0)), "+100: grey");
    assert_eq!(
        skill_lock_line(at(99), true, true),
        Some(("LOCKED_WITH_SPELL_KNOWN", TooltipTint::Skill(4), "[-] ")),
        "a flag-locked object still names a known opener"
    );
}

const ME: u64 = 0x77;
const WOLF: u64 = 0xF130_0000_4500_0001;
const BOAR: u64 = 0xF130_0000_4600_0002;

/// The world-hover driver over a bare VM holding `"player"` (us) and `"target"` (the wolf), each
/// with its guid, as the unit feed pushes them; returns the app, the wolf and the boar.
fn mouseover_app() -> (App, Entity, Entity) {
    let mut app = App::new();
    let (tx, _rx) = crossbeam_channel::unbounded();
    app.insert_resource(NetCommands(tx))
        .insert_resource(crate::ui_host::script::UiScaleCvar(1.0))
        .init_resource::<Hovered>()
        .init_resource::<HoveredObject>()
        .init_resource::<NameCache>()
        .init_resource::<crate::units::names::NameWaits>()
        .init_resource::<benilla_session::net::Reputations>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<crate::game_world::go_templates::GameObjectTemplates>()
        .init_resource::<Items>()
        .init_resource::<PlayerActions>()
        .init_resource::<MouseoverTrack>()
        .init_resource::<crate::target::MouseoverGuid>()
        .init_resource::<crate::ui_host::script::live::UiEvents>()
        .add_systems(Update, drive_mouseover_tooltip);
    // Us (a player, type mask `0x19`) targeting the wolf; the wolf and the boar are units (`0x9`).
    let me = spawn_unit(&mut app, ME, 0x19);
    app.world_mut().entity_mut(me).insert(SelfPlayer);
    let (wolf, boar) = (
        spawn_unit(&mut app, WOLF, 0x9),
        spawn_unit(&mut app, BOAR, 0x9),
    );
    app.insert_resource(benilla_session::net::SelfGuid(Some(ME)))
        .insert_resource(crate::target::Selection {
            target: Some(wolf),
            guid: Some(WOLF),
            ..Default::default()
        });
    app.insert_non_send_resource(UiScript::new().unwrap());
    (app, wolf, boar)
}

/// A held object of type mask `kind` under `guid`, in the object manager's index.
fn spawn_unit(app: &mut App, guid: u64, kind: u32) -> Entity {
    use benilla_protocol::ObjectFields;
    let entity = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(guid),
            ObjectStore(ObjectFields::from_pairs(&[(2, kind)])),
        ))
        .id();
    app.world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(guid, entity);
    entity
}

/// Set this frame's pick and run the driver.
fn hover(app: &mut App, pick: Hovered, object: HoveredObject) {
    *app.world_mut().resource_mut::<Hovered>() = pick;
    *app.world_mut().resource_mut::<HoveredObject>() = object;
    app.update();
}

fn hover_unit(app: &mut App, entity: Entity, guid: u64) {
    let pick = Hovered {
        target: Some(entity),
        guid: Some(guid),
        distance: 10.0,
        ..Default::default()
    };
    hover(app, pick, HoveredObject::default());
}

/// `lua` with the `World` lent, as every call into Lua runs: the tokens resolve at the call.
fn eval(app: &mut App, lua: &str) -> Option<i64> {
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.eval::<Option<i64>>(lua).unwrap()
    })
    .expect("a VM")
}

/// `"mouseover"` names the hovered guid, the pair the mouseover publisher writes (`0x60aefa`):
/// `UnitIsUnit` resolves both tokens at the call and compares guids, so hovering the target
/// answers 1 and hovering anyone else nil.
#[test]
fn the_mouseover_token_carries_the_hovered_guid() {
    let (mut app, wolf, boar) = mouseover_app();
    let is_unit = |app: &mut App, other: &str| {
        eval(
            app,
            &format!(r#"return UnitIsUnit("mouseover", "{other}")"#),
        )
    };

    hover_unit(&mut app, wolf, WOLF);
    assert_eq!(is_unit(&mut app, "target"), Some(1), "hovering the target");
    assert_eq!(is_unit(&mut app, "player"), None, "the target is not us");

    hover_unit(&mut app, boar, BOAR);
    assert_eq!(
        is_unit(&mut app, "target"),
        None,
        "another unit is not the target"
    );
    assert_eq!(
        is_unit(&mut app, "mouseover"),
        Some(1),
        "the token is itself"
    );
}

/// `UnitCreatureType("mouseover")` goes through the resolver for a hovered player as for a
/// creature: a druid in Cat Form is a Beast, and out of form a Humanoid by race. The plate itself
/// is built for a player from its race and class, whatever type the snapshot carries.
#[test]
fn the_mouseover_token_names_the_hovered_units_creature_type() {
    use benilla_protocol::ObjectFields;

    /// `UNIT_FIELD_BYTES_0` and `UNIT_FIELD_BYTES_1`, absolute descriptor indices.
    const BYTES_0: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_0;
    const BYTES_2: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_2;
    const NIGHT_ELF: u32 = 4;
    const CAT_FORM: u32 = 1;
    const DRUID: u64 = 0x99;

    let (mut app, _, _) = mouseover_app();
    let mut spells = crate::windows::action::Spells::empty_for_tests();
    spells.forms.insert(
        CAT_FORM,
        benilla_formats::ShapeshiftForm {
            creature_type: 1,
            ..Default::default()
        },
    );
    app.insert_resource(spells);
    let druid = spawn_unit(&mut app, DRUID, 0x19);
    app.world_mut()
        .entity_mut(druid)
        .get_mut::<ObjectStore>()
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[
            (BYTES_0, NIGHT_ELF),
            (BYTES_2, CAT_FORM << 24),
        ]));
    let creature_type = |app: &mut App| {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<Option<String>>(r#"return UnitCreatureType("mouseover")"#)
                .unwrap()
        })
        .expect("a VM")
    };

    hover_unit(&mut app, druid, DRUID);
    assert_eq!(creature_type(&mut app).as_deref(), Some("Beast"));
    app.world_mut()
        .entity_mut(druid)
        .get_mut::<ObjectStore>()
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[(BYTES_2, 0)]));
    hover_unit(&mut app, druid, DRUID);
    assert_eq!(creature_type(&mut app).as_deref(), Some("Humanoid"));
}

/// Once no unit wins the pick, `"mouseover"` names nobody: the publisher zeroes the pair and writes
/// a null, corpse or GameObject guid, which the resolver rejects as a unit. Empty ground, a corpse
/// and a nearer GameObject each clear it, in the frame the hover leaves the unit.
#[test]
fn the_mouseover_token_clears_when_no_unit_is_hovered() {
    use benilla_protocol::ObjectFields;

    let (mut app, wolf, _) = mouseover_app();
    let corpse = app
        .world_mut()
        .spawn(ObjectStore(ObjectFields::default()))
        .id();
    let chest = app
        .world_mut()
        .spawn(ObjectStore(ObjectFields::default()))
        .id();
    let named = |app: &mut App| {
        (
            eval(app, r#"return UnitExists("mouseover")"#),
            eval(app, r#"return UnitIsUnit("mouseover", "target")"#),
        )
    };
    let empty = Hovered::default();
    let on_corpse = Hovered {
        corpse: Some(corpse),
        corpse_guid: Some(0xF100_0000_0000_0003),
        distance: 10.0,
        ..Default::default()
    };
    let under_chest = Hovered {
        target: Some(wolf),
        guid: Some(WOLF),
        distance: 10.0,
        ..Default::default()
    };
    let chest_nearer = HoveredObject {
        target: Some(chest),
        guid: Some(0xF110_0000_0000_0004),
        distance: 5.0,
    };
    for (leave, object, what) in [
        (empty, HoveredObject::default(), "empty ground"),
        (on_corpse, HoveredObject::default(), "a corpse"),
        (under_chest, chest_nearer, "a nearer GameObject"),
    ] {
        hover_unit(&mut app, wolf, WOLF);
        assert_eq!(
            named(&mut app),
            (Some(1), Some(1)),
            "over the wolf, before {what}"
        );
        hover(&mut app, leave, object);
        assert_eq!(named(&mut app), (None, None), "after {what}");
    }
}

/// The hover's tooltip builder runs Lua (`OnTooltipSetDefaultAnchor`, the unit render) inside the
/// object track's pass (`0x51f8bb`), with the `World` lent: the driver is exclusive and holds no
/// borrow across it.
#[test]
fn the_hover_builds_the_unit_plate_in_its_pass() {
    let (mut app, wolf, _) = mouseover_app();
    app.init_resource::<crate::ui_host::script::live::UiEvents>();
    app.world_mut()
        .non_send_resource_mut::<UiScript>()
        .run(
            r#"Anchored = 0
               local t = CreateFrame("GameTooltip", "GameTooltip")
               t:SetScript("OnTooltipSetDefaultAnchor", function() Anchored = Anchored + 1 end)"#,
        )
        .unwrap();
    hover_unit(&mut app, wolf, WOLF);
    assert_eq!(eval(&mut app, "return Anchored"), Some(1));
    hover_unit(&mut app, wolf, WOLF);
    assert_eq!(
        eval(&mut app, "return Anchored"),
        Some(1),
        "an unchanged hover makes no call"
    );
}

/// The stock world tooltip's hooks counted: `Anchored` per plate set, `Built` per unit build,
/// `Moused` per `UPDATE_MOUSEOVER_UNIT`.
fn count_plates(app: &mut App) {
    app.world_mut()
        .non_send_resource_mut::<UiScript>()
        .run(
            r#"Anchored, Built, Moused = 0, 0, 0
               UIParent = CreateFrame("Frame", "UIParent") UIParent:SetAllPoints()
               local t = CreateFrame("GameTooltip", "GameTooltip")
               t:Hide()
               t:SetScript("OnTooltipSetDefaultAnchor", function()
                   Anchored = Anchored + 1
                   GameTooltip:SetOwner(UIParent, "ANCHOR_NONE")
               end)
               t:SetScript("OnTooltipSetUnit", function() Built = Built + 1 end)
               local f = CreateFrame("Frame")
               f:RegisterEvent("UPDATE_MOUSEOVER_UNIT")
               f:SetScript("OnEvent", function() Moused = Moused + 1 end)"#,
        )
        .unwrap();
}

fn plates(app: &mut App) -> (Option<i64>, Option<i64>, Option<i64>) {
    (
        eval(app, "return Anchored"),
        eval(app, "return Built"),
        eval(app, "return Moused"),
    )
}

/// A held player named in the cache, so its plate has lines and shows.
const PAL: u64 = 0x55;

/// `"mouseover"` names what the track published (`0x51f82d`), not the raw pick: between a new
/// pick and the track's step, a packet's event still reads the old unit; the track publishes the
/// new one with its plate and `UPDATE_MOUSEOVER_UNIT` (`0x51f8bb`, `0x51f8c6`) in one step.
#[test]
fn the_mouseover_token_follows_the_track_not_the_pick() {
    let (mut app, pal) = named_hover_app();
    hover_unit(&mut app, pal, PAL);
    let guid = |app: &mut App| {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<Option<String>>(r#"return UnitGUID("mouseover")"#)
                .unwrap()
        })
        .expect("a VM")
    };
    let pal_guid = Some(format!("0x{PAL:016X}"));
    assert_eq!(guid(&mut app), pal_guid);
    let other = spawn_unit(&mut app, 0x57, 0x19);
    *app.world_mut().resource_mut::<Hovered>() = Hovered {
        target: Some(other),
        guid: Some(0x57),
        distance: 10.0,
        ..Default::default()
    };
    assert_eq!(guid(&mut app), pal_guid, "the pick alone publishes nothing");
    app.update();
    assert_eq!(guid(&mut app), Some(format!("0x{:016X}", 0x57)));
}

/// The pointer leaving a unit in the world for a frame that names the same unit. The focus change
/// runs the world frame's exit behind its `OnLeave` and ahead of the new focus's `OnEnter`
/// (`0x494704`, `0x4f5c23`, `0x494719`): the track runs with nothing (`0x4f5c28`-`0x4f5c4d`), so
/// that `OnEnter` reads no mouseover (`0x51f82d`) and the plate fades (`0x51f807`). The frame's
/// track then sees a change (`0x4f5c55`, `0x4f599d`): no plate is built (`0x51f891`) and
/// `UPDATE_MOUSEOVER_UNIT` fires a second time (`0x51f8c6`). A held frame fires no more.
#[test]
fn a_frame_naming_the_worlds_pick_is_a_new_track() {
    let (mut app, pal) = named_hover_app();
    // Cursor-anchored, so the fade hides the plate at once.
    app.world_mut()
        .non_send_resource_mut::<UiScript>()
        .run(
            r#"GameTooltip:SetScript("OnTooltipSetDefaultAnchor", function()
                   Anchored = Anchored + 1
                   GameTooltip:SetOwner(UIParent, "ANCHOR_CURSOR")
               end)
               local w = CreateFrame("WorldFrame", "WorldFrame") w:SetAllPoints() w:EnableMouse(true)
               w:SetScript("OnLeave", function() Left = UnitExists("mouseover") end)
               local p = CreateFrame("Frame", "Pin", UIParent)
               p:SetFrameStrata("DIALOG") p:SetPoint("BOTTOMLEFT") p:SetWidth(50) p:SetHeight(50)
               p:EnableMouse(true)
               p:SetScript("OnEnter", function() Entered = UnitExists("mouseover") or 0 end)"#,
        )
        .unwrap();
    let walk = |app: &mut App, x: f32, y: f32| {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.set_screen_size(1024.0, 768.0);
            s.resolve();
            s.mouse_move(x, y);
        })
        .expect("a VM");
    };
    walk(&mut app, 500.0, 400.0);
    hover_unit(&mut app, pal, PAL);
    assert_eq!(plates(&mut app), (Some(1), Some(1), Some(1)));
    let up = |app: &mut App| {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.world_tooltip_up())
            .expect("a VM")
    };
    assert!(up(&mut app), "the world plate is up");

    // The pointer crosses onto the frame: the exit runs inside the walk.
    walk(&mut app, 10.0, 10.0);
    assert_eq!(
        eval(&mut app, "return Left"),
        Some(1),
        "the world frame's OnLeave runs ahead of its exit's track (0x4f5c23)"
    );
    assert_eq!(
        eval(&mut app, "return Entered"),
        Some(0),
        "the new focus's OnEnter reads no mouseover (0x494719 behind 0x4f5c4d)"
    );
    assert!(!up(&mut app), "the world plate faded in the focus change");
    assert_eq!(plates(&mut app), (Some(1), Some(1), Some(1)), "no event");

    // The layer update: the frame names the same unit, a hit at distance 0.
    app.insert_resource(crate::target::FocusFrameUnit(Some(Some(PAL))))
        .insert_resource(crate::ui_host::script::PointerOverUi(true));
    let on_frame = Hovered {
        target: Some(pal),
        guid: Some(PAL),
        distance: 0.0,
        ..Default::default()
    };
    hover(&mut app, on_frame, HoveredObject::default());
    assert_eq!(
        plates(&mut app),
        (Some(1), Some(1), Some(2)),
        "the event fires again and no plate is built"
    );
    assert_eq!(eval(&mut app, r#"return UnitExists("mouseover")"#), Some(1));
    hover(&mut app, on_frame, HoveredObject::default());
    assert_eq!(
        plates(&mut app),
        (Some(1), Some(1), Some(2)),
        "held: no track"
    );
}

/// [`named_hover_app`] with a mouse-enabled `WorldFrame`, a frame `Pin` in the bottom-left corner
/// that records what its `OnEnter` reads, and a cursor-anchored plate, which a fade hides at once.
fn crossing_app() -> (App, Entity) {
    let (mut app, pal) = named_hover_app();
    app.world_mut()
        .non_send_resource_mut::<UiScript>()
        .run(
            r#"GameTooltip:SetScript("OnTooltipSetDefaultAnchor", function()
                   Anchored = Anchored + 1
                   GameTooltip:SetOwner(UIParent, "ANCHOR_CURSOR")
               end)
               local w = CreateFrame("WorldFrame", "WorldFrame") w:SetAllPoints() w:EnableMouse(true)
               WorldLeaves = 0
               w:SetScript("OnLeave", function() WorldLeaves = WorldLeaves + 1 end)
               local p = CreateFrame("Frame", "Pin", UIParent)
               p:SetFrameStrata("DIALOG") p:SetPoint("BOTTOMLEFT") p:SetWidth(50) p:SetHeight(50)
               p:EnableMouse(true)
               p:SetScript("OnEnter", function() Entered = UnitExists("mouseover") or 0 end)"#,
        )
        .unwrap();
    (app, pal)
}

/// The hover walk at `(x, y)` with the `World` lent, as the input pass runs it.
fn walk_to(app: &mut App, x: f32, y: f32) {
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.set_screen_size(1024.0, 768.0);
        s.resolve();
        s.mouse_move(x, y);
    })
    .expect("a VM");
}

fn world_plate_up(app: &mut App) -> bool {
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.world_tooltip_up())
        .expect("a VM")
}

/// A nameplate is picked while the world frame holds the mouse focus (`0x4fa094`, `0x4fa0ee`): the
/// plate takes no mouse (`0x98ffb9`), so the pointer moving from the world onto a plate runs no
/// exit, and from the plate onto a frame runs the world frame's (`0x494704` -> `0x4f5c4d`). Off
/// the world frame no plate is picked (`0x4fa094` -> `0x4fa147`), so the plate focus
/// (`[0xca1204]`) stands with no kind-2 hit, and a frame naming no unit runs no track
/// (`0x4fa270`): the plate's unit is not published again and `UPDATE_MOUSEOVER_UNIT`
/// (`0x51f8c6`) does not fire.
#[test]
fn leaving_a_nameplate_for_a_frame_drops_its_unit() {
    let (mut app, pal) = crossing_app();
    app.init_resource::<crate::units::vplates::PlateHover>()
        .init_resource::<crate::target::WorldFrameFocus>();
    // The layer update's focus test, as its first step reads it.
    let world_focus = |app: &mut App| {
        crate::target::hover::pick_focus_frame_unit(app.world_mut());
        app.world().resource::<crate::target::WorldFrameFocus>().0
    };
    sync_pal_plate(&mut app);
    let plate_focus = |app: &mut App| {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.nameplate_focus())
            .expect("a VM")
    };
    let plate_hover = |app: &mut App| {
        app.world()
            .resource::<crate::units::vplates::PlateHover>()
            .0
    };
    walk_to(&mut app, 800.0, 600.0);
    assert!(world_focus(&mut app), "on the world");
    hover_unit(&mut app, pal, PAL);
    assert_eq!(plates(&mut app), (Some(1), Some(1), Some(1)));

    // World -> plate: the world frame still holds the focus, so no exit's track runs.
    walk_to(&mut app, 500.0, 384.0);
    assert!(
        world_focus(&mut app),
        "the plate takes no mouse: the world frame holds the focus (0x4fa094)"
    );
    assert_eq!(
        plate_focus(&mut app),
        Some(PAL),
        "the pick focused the plate"
    );
    assert_eq!(
        plate_hover(&mut app),
        Some(pal),
        "the kind-2 hit (0x4fa0ff)"
    );
    assert_eq!(eval(&mut app, r#"return UnitExists("mouseover")"#), Some(1));
    assert!(world_plate_up(&mut app), "no exit: the plate stands");

    // Plate -> frame: the world frame's exit.
    walk_to(&mut app, 10.0, 10.0);
    assert!(!world_focus(&mut app), "the frame holds it (0x4fa147)");
    assert_eq!(
        plate_focus(&mut app),
        Some(PAL),
        "no pick runs off the world frame, so the plate focus stands"
    );
    assert_eq!(
        eval(&mut app, "return Entered"),
        Some(0),
        "the new focus's OnEnter reads no mouseover (0x494719 behind 0x4f5c4d)"
    );
    assert!(!world_plate_up(&mut app), "the plate faded (0x51f807)");
    assert_eq!(
        app.world()
            .resource::<crate::units::vplates::PlateHover>()
            .0,
        None,
        "no plate is picked off the world frame (0x4fa147)"
    );
    // The layer update over the frame, which names no unit: no track.
    app.insert_resource(crate::target::FocusFrameUnit(None))
        .insert_resource(crate::ui_host::script::PointerOverUi(true));
    hover(&mut app, Hovered::default(), HoveredObject::default());
    hover(&mut app, Hovered::default(), HoveredObject::default());
    assert_eq!(
        plates(&mut app),
        (Some(1), Some(1), Some(1)),
        "no second plate, no second event"
    );
    assert_eq!(eval(&mut app, r#"return UnitExists("mouseover")"#), None);
}

/// Pal's plate, its top centre at (500, 400) on a 1024x768 screen: the pointer at (500, 384) is on
/// it.
fn sync_pal_plate(app: &mut App) {
    use benilla_ui::script::{PlateGeometry, PlateState, PlateVisit};
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.set_screen_size(1024.0, 768.0);
        s.sync_nameplates(
            PlateGeometry {
                width: 128.0,
                height: 32.0,
                bar_off_x: 4.0,
                bar_off_y: 4.0,
                bar_width: 103.0,
                bar_height: 9.0,
                level_off_x: 11.8,
                level_off_y: 9.1,
                skull_size: 12.8,
                raid_size: 25.6,
                flash_width: 140.8,
                flash_height: 37.1,
                flash_off_x: -1.3,
                flash_off_y: -8.3,
                elite_width: 37.6,
                elite_height: 27.5,
                elite_off_x: 3.8,
                elite_off_y: -1.3,
                cast_off: 4.0,
                cast_icon_size: 12.8,
                name_height: 12.8,
                level_height: 11.0,
                shadow_offset: 1.0,
            },
            &[PlateVisit {
                key: PAL,
                state: Some(0),
            }],
            &[PlateState {
                key: PAL,
                top_centre: (500.0, 400.0),
                health: 1.0,
                max_health: 1.0,
                bar_colour: [1.0, 0.0, 0.0],
                name: "Pal".to_string(),
                level: Some(12),
                skull: false,
                level_colour: [1.0, 1.0, 0.0],
                elite: false,
                raid_icon: None,
                alpha: 1.0,
                lit: false,
                target: false,
                depth: 10.0,
                cast: None,
                threat: 0,
            }],
        );
    })
    .expect("a VM");
}

/// The app's gate inputs reach the pick (`0x4fa0c8`-`0x4fa0ee`): the target's plate is passed over
/// (`[0xbd07b0]`, `0x72720e`), and a targeting spell that takes terrain and no unit clears the
/// focus with the lose step (`0x715c40` -> `0x98e980`).
#[test]
fn the_app_gates_reach_the_plate_pick() {
    let (mut app, pal) = crossing_app();
    app.init_resource::<crate::units::vplates::PlateHover>()
        .init_resource::<crate::target::WorldFrameFocus>()
        .init_resource::<crate::target::Selection>()
        .init_resource::<crate::spell::SpellTargeting>();
    sync_pal_plate(&mut app);
    let pick = |app: &mut App| {
        crate::target::hover::pick_focus_frame_unit(app.world_mut());
        let focus =
            crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.nameplate_focus())
                .expect("a VM");
        (
            focus,
            app.world()
                .resource::<crate::units::vplates::PlateHover>()
                .0,
        )
    };
    let glow = |app: &mut App| {
        eval(
            app,
            "local p = WorldFrame:GetChildren() \
             return (select(6, p:GetRegions())):IsShown()",
        )
    };
    walk_to(&mut app, 500.0, 384.0);

    // The target's plate is never picked.
    app.world_mut()
        .resource_mut::<crate::target::Selection>()
        .guid = Some(PAL);
    assert_eq!(
        pick(&mut app),
        (None, None),
        "the target's plate is skipped"
    );
    assert_eq!(glow(&mut app), None, "never gained");

    // Off the target, the plate is picked and gained.
    app.world_mut()
        .resource_mut::<crate::target::Selection>()
        .guid = None;
    assert_eq!(pick(&mut app), (Some(PAL), Some(pal)));
    assert_eq!(glow(&mut app), Some(1), "the gain shows the glow");

    // A terrain-only targeting spell clears the focus with the lose step.
    app.world_mut()
        .resource_mut::<crate::spell::SpellTargeting>()
        .enter(2120, crate::spell::CastCommit::Spell, 0x40);
    assert_eq!(pick(&mut app), (None, None), "the terrain leg clears it");
    assert_eq!(glow(&mut app), None, "the lose step hides the glow");
}

/// The mouse focus leaving the mouse index runs its exit at once (`0x4959ba`-`0x4959e0`): hiding
/// the world frame under the pointer, or disabling its mouse, runs its track with nothing behind
/// its `OnLeave` (`0x4f5c23`, `0x4f5c4d`), so `"mouseover"` names nobody (`0x51f82d`) and the plate
/// fades (`0x51f807`).
#[test]
fn the_world_frame_leaving_the_mouse_index_runs_its_exit() {
    for leave in ["WorldFrame:Hide()", "WorldFrame:EnableMouse(false)"] {
        let (mut app, pal) = crossing_app();
        walk_to(&mut app, 800.0, 600.0);
        hover_unit(&mut app, pal, PAL);
        assert!(world_plate_up(&mut app), "{leave}: the world plate is up");
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.run(leave).unwrap())
            .expect("a VM");
        assert_eq!(eval(&mut app, "return WorldLeaves"), Some(1), "{leave}");
        assert_eq!(
            eval(&mut app, r#"return UnitExists("mouseover")"#),
            None,
            "{leave}: the exit's track with nothing"
        );
        assert!(!world_plate_up(&mut app), "{leave}: the plate faded");
        assert_eq!(plates(&mut app), (Some(1), Some(1), Some(1)), "{leave}");
    }
}

/// The world frame's exit ends on the cursor's reset to the base mode, tracked object or not
/// (`0x4f5c62` -> `0x616920`), inside the focus change (`0x494704`) and ahead of the new focus's
/// `OnEnter` (`0x494719`): a script's cursor does not outlive the crossing, and the entered
/// frame's own write stands.
#[test]
fn the_world_frames_exit_resets_the_cursor_ahead_of_the_enter() {
    use crate::target::CursorKind;
    let shown = |app: &App| {
        app.world()
            .resource::<crate::ui_host::cursor::DisplayedCursor>()
            .0
            .kind
    };
    for (enter, after) in [
        ("", CursorKind::Point),
        (
            r#"Pin:SetScript("OnEnter", function() SetCursor("INSPECT_CURSOR") end)"#,
            CursorKind::Inspect,
        ),
    ] {
        let (mut app, _) = crossing_app();
        app.init_resource::<crate::ui_host::cursor::DisplayedCursor>()
            .init_resource::<crate::ui_host::cursor::CursorRestore>();
        walk_to(&mut app, 800.0, 600.0);
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.run(enter).unwrap();
            s.run(r#"SetCursor("BUY_CURSOR")"#).unwrap();
        })
        .expect("a VM");
        assert_eq!(shown(&app), CursorKind::Buy, "the verb's write (0x616800)");
        // World -> frame, nothing tracked: the exit still resets.
        walk_to(&mut app, 10.0, 10.0);
        assert_eq!(eval(&mut app, "return WorldLeaves"), Some(1));
        assert_eq!(shown(&app), after, "{enter}");
    }
}

/// The world frame's exit ends on its store of 3 into the ground reticle's cell (`0x4f5c67`),
/// behind the cursor reset (`0x4f5c62`). The layer update that lowered the cell ran earlier in the
/// frame (`0x4fa283`), the focus change runs the exit (`0x494704`), and the draw that follows
/// reads the cell (`0x4f9122`): no reticle is drawn in the frame the pointer leaves the world,
/// by the hover walk or by the world frame leaving the mouse index (`0x4959ba`-`0x4959e0`).
#[test]
fn the_world_frames_exit_stores_not_drawn_into_the_reticles_cell() {
    use crate::target::ReticleCell;
    for leave in ["", "WorldFrame:Hide()", "WorldFrame:EnableMouse(false)"] {
        let (mut app, _) = crossing_app();
        app.init_resource::<ReticleCell>();
        walk_to(&mut app, 800.0, 600.0);
        // The layer update's terrain track, in range (`0x4f67e7`).
        *app.world_mut().resource_mut::<ReticleCell>() = ReticleCell::InRange;
        if leave.is_empty() {
            walk_to(&mut app, 10.0, 10.0);
        } else {
            crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
                s.run(leave).unwrap()
            })
            .expect("a VM");
        }
        assert_eq!(eval(&mut app, "return WorldLeaves"), Some(1), "{leave}");
        assert_eq!(
            *app.world().resource::<ReticleCell>(),
            ReticleCell::NotDrawn,
            "{leave}"
        );
    }
}

/// [`mouseover_app`] with `PAL` held and named; returns the app and `PAL`'s entity.
fn named_hover_app() -> (App, Entity) {
    let (mut app, _, _) = mouseover_app();
    let pal = spawn_unit(&mut app, PAL, 0x19);
    app.world_mut()
        .resource_mut::<NameCache>()
        .insert_player(PAL, "Pal".to_string(), None);
    count_plates(&mut app);
    (app, pal)
}

/// The track returns early on an unchanged guid (`0x4f599d`-`0x4f59ad`): a hovered unit whose
/// level and flags move under the cursor gets no second plate and no second
/// `UPDATE_MOUSEOVER_UNIT`; its own name callback rebuilds the plate on its guid (`0x728cd7` ->
/// `0x512b2a`), with no anchor and no event.
#[test]
fn a_held_hover_is_rebuilt_by_its_callbacks_not_the_track() {
    use benilla_protocol::field::{FIELD_UNIT_FLAGS, FIELD_UNIT_LEVEL};
    use benilla_protocol::ObjectFields;

    let (mut app, pal) = named_hover_app();
    hover_unit(&mut app, pal, PAL);
    assert_eq!(plates(&mut app), (Some(1), Some(1), Some(1)));
    app.world_mut()
        .entity_mut(pal)
        .get_mut::<ObjectStore>()
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[
            (FIELD_UNIT_LEVEL, 12),
            (FIELD_UNIT_FLAGS, 0x0008_0000),
        ]));
    hover_unit(&mut app, pal, PAL);
    assert_eq!(
        plates(&mut app),
        (Some(1), Some(1), Some(1)),
        "no track call"
    );
    unit_name_landed(app.world_mut(), PAL);
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    assert_eq!(
        plates(&mut app),
        (Some(1), Some(2), Some(1)),
        "the callback"
    );
    // Another unit's callback leaves the plate alone (`0x512acc`).
    unit_name_landed(app.world_mut(), WOLF);
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    assert_eq!(plates(&mut app), (Some(1), Some(2), Some(1)));
}

/// The creature record's callback rebuilds the plate of a held unit of its entry (`0x72ce26`,
/// `0x72ce5c`), and the flags watch's skinnable leg rebuilds the plate on its guid (`0x73c55f`).
#[test]
fn the_creature_and_skinnable_callbacks_rebuild_the_held_plate() {
    use benilla_protocol::ObjectFields;

    let (mut app, pal) = named_hover_app();
    app.world_mut()
        .entity_mut(pal)
        .get_mut::<ObjectStore>()
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[(3, 7)]));
    hover_unit(&mut app, pal, PAL);
    creature_landed(app.world_mut(), 8);
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    assert_eq!(plates(&mut app), (Some(1), Some(1), Some(1)), "other entry");
    creature_landed(app.world_mut(), 7);
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    assert_eq!(plates(&mut app), (Some(1), Some(2), Some(1)));
    skinnable_watch(
        &mut app
            .world_mut()
            .resource_mut::<crate::ui_host::script::live::UiEvents>(),
        PAL,
    );
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    assert_eq!(plates(&mut app), (Some(1), Some(3), Some(1)));
}

/// The target break's track drop (`0x5243d8`-`0x5243f4`) zeroes `"mouseover"` (`0x51f7eb`) and
/// fades the plate (`0x51f807`); the next update's pick, now a change, sets the plate again with
/// its `UPDATE_MOUSEOVER_UNIT`. A drop naming another guid does nothing.
#[test]
fn a_dropped_track_sets_the_plate_again_on_the_next_pick() {
    let (mut app, pal) = named_hover_app();
    hover_unit(&mut app, pal, PAL);
    assert!(app
        .world()
        .non_send_resource::<UiScript>()
        .world_tooltip_up());
    drop_track(app.world_mut(), BOAR);
    assert_eq!(
        eval(&mut app, r#"return UnitExists("mouseover")"#),
        Some(1),
        "another guid"
    );
    drop_track(app.world_mut(), PAL);
    assert_eq!(eval(&mut app, r#"return UnitExists("mouseover")"#), None);
    hover_unit(&mut app, pal, PAL);
    assert_eq!(plates(&mut app), (Some(2), Some(2), Some(2)));
}

/// The break's track leg compares only the published guid (`0x5243d8`): with `PAL` published and
/// the pick already on another unit, a break on `PAL` leaves that pick standing, so this update's
/// track publishes it with its plate and `UPDATE_MOUSEOVER_UNIT`.
#[test]
fn a_dropped_track_leaves_a_newer_pick_standing() {
    let (mut app, pal) = named_hover_app();
    hover_unit(&mut app, pal, PAL);
    let other = spawn_unit(&mut app, 0x57, 0x19);
    *app.world_mut().resource_mut::<Hovered>() = Hovered {
        target: Some(other),
        guid: Some(0x57),
        distance: 10.0,
        ..Default::default()
    };
    drop_track(app.world_mut(), PAL);
    assert_eq!(app.world().resource::<Hovered>().guid, Some(0x57));
    app.update();
    assert_eq!(
        plates(&mut app).2,
        Some(2),
        "the new pick's event this update"
    );
    assert_eq!(eval(&mut app, r#"return UnitExists("mouseover")"#), Some(1));
    assert_eq!(
        app.world().resource::<crate::target::MouseoverGuid>().0,
        Some(0x57)
    );
}

/// The track publishes an object of any type (`0x51f82d`, ahead of the type switch at `0x51f882`):
/// `InteractUnit("mouseover")` takes a hovered GameObject and corpse as they are (`0x527f4d`), the
/// token names units only (`0x60aefa`), and `UPDATE_MOUSEOVER_UNIT` is the unit arm's alone
/// (`0x51f8c6`). A bone pile with nothing to take fails its highlight test (`0x706590`), so nothing
/// is published (`0x4f836f`).
#[test]
fn the_track_publishes_a_gameobject_and_a_corpse() {
    use benilla_protocol::field::FIELD_CORPSE_FLAGS;
    use benilla_protocol::ObjectFields;

    const CHEST: u64 = 0xF110_0000_0000_0004;
    const CORPSE: u64 = 0xF101_0000_0000_0003;
    const BONES: u64 = 0xF101_0000_0000_0005;
    let (mut app, pal) = named_hover_app();
    app.init_resource::<crate::windows::party::GroupState>();
    let chest = spawn_unit(&mut app, CHEST, 0x21);
    let corpse = spawn_unit(&mut app, CORPSE, 0x81);
    let bones = spawn_unit(&mut app, BONES, 0x81);
    app.world_mut()
        .entity_mut(bones)
        .get_mut::<ObjectStore>()
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[(FIELD_CORPSE_FLAGS, 0x1)]));
    let on_corpse = |entity: Entity, guid: u64| Hovered {
        corpse: Some(entity),
        corpse_guid: Some(guid),
        distance: 10.0,
        ..Default::default()
    };
    let on_chest = HoveredObject {
        target: Some(chest),
        guid: Some(CHEST),
        distance: 5.0,
    };
    let none = HoveredObject::default();
    // The published guid, `InteractUnit`'s object, the token's unit and the events so far.
    let seen = |app: &mut App| {
        let published = app.world().resource::<crate::target::MouseoverGuid>().0;
        let vm = app.world().non_send_resource::<UiScript>().share();
        let used =
            crate::target::resolve_interact_unit(app.world_mut(), vm, "mouseover".into(), false);
        let crate::target::InteractResolve::Target(used) = used else {
            panic!("our object is held");
        };
        (
            published,
            used,
            eval(app, r#"return UnitExists("mouseover")"#),
            plates(app).2,
        )
    };

    hover(&mut app, Hovered::default(), on_chest);
    assert_eq!(seen(&mut app), (Some(CHEST), Some(chest), None, Some(0)));
    hover_unit(&mut app, pal, PAL);
    assert_eq!(seen(&mut app), (Some(PAL), Some(pal), Some(1), Some(1)));
    hover(&mut app, Hovered::default(), on_chest);
    assert_eq!(seen(&mut app), (Some(CHEST), Some(chest), None, Some(1)));
    hover(&mut app, on_corpse(corpse, CORPSE), none);
    assert_eq!(seen(&mut app), (Some(CORPSE), Some(corpse), None, Some(1)));
    hover(&mut app, on_corpse(bones, BONES), none);
    assert_eq!(seen(&mut app), (None, None, None, Some(1)));
    hover(&mut app, on_corpse(corpse, CORPSE), none);
    hover(&mut app, Hovered::default(), none);
    assert_eq!(seen(&mut app), (None, None, None, Some(1)));
}

/// A GameObject whose template is in flight still gets its plate at the pick (`0x51f97b` ->
/// `0x626720`), named "" (`0x70cdf0`) and cleared of `PAL`, so `PAL`'s name callback no longer
/// rebuilds anything (`0x512acc`); back on `PAL` the plate is set and `UPDATE_MOUSEOVER_UNIT` fires
/// again (`0x51f8bb`, `0x51f8c6`).
#[test]
fn an_uncached_gameobject_gets_a_nameless_plate() {
    use benilla_protocol::ObjectFields;

    let (mut app, pal) = named_hover_app();
    hover_unit(&mut app, pal, PAL);
    assert_eq!(plates(&mut app), (Some(1), Some(1), Some(1)));
    let chest = app
        .world_mut()
        .spawn(ObjectStore(ObjectFields::default()))
        .id();
    let uncached = HoveredObject {
        target: Some(chest),
        guid: Some(0xF110_0000_0000_0004),
        distance: 5.0,
    };
    hover(&mut app, Hovered::default(), uncached);
    hover(&mut app, Hovered::default(), uncached);
    assert_eq!(
        plates(&mut app),
        (Some(2), Some(1), Some(1)),
        "the plate is set once, no template asked of it"
    );
    assert_eq!(
        eval(&mut app, "return GameTooltip:NumLines()"),
        Some(1),
        "the one line, named by the absent template"
    );
    unit_name_landed(app.world_mut(), PAL);
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    assert_eq!(plates(&mut app), (Some(2), Some(1), Some(1)), "no rebuild");
    hover_unit(&mut app, pal, PAL);
    assert_eq!(plates(&mut app), (Some(3), Some(2), Some(2)));
}

/// The corpse plate is set at the pick (`0x51f9a7` -> `0x622410`) with its owner's name asked with
/// the callback; uncached, the plate is held empty, and the record landing builds it from the
/// callback (`0x61dd20` -> `0x622410`), in white (`0xad2d30`), with no anchor and no frame between.
/// A refused record runs no build, and an ask repeated while the record is pending runs one build.
#[test]
fn the_corpse_plate_is_built_by_its_owners_name_callback() {
    use benilla_protocol::field::FIELD_CORPSE_OWNER;
    use benilla_protocol::ObjectFields;

    const CORPSE: u64 = 0xF100_0000_0000_0003;
    const OWNER: u64 = 0x66;
    let (mut app, _) = named_hover_app();
    eval(&mut app, r#"CORPSE_TOOLTIP = "Corpse of %s" return 0"#);
    let corpse = spawn_unit(&mut app, CORPSE, 0x81);
    app.world_mut()
        .entity_mut(corpse)
        .get_mut::<ObjectStore>()
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[(
            FIELD_CORPSE_OWNER,
            OWNER as u32,
        )]));
    let on_corpse = Hovered {
        corpse: Some(corpse),
        corpse_guid: Some(CORPSE),
        distance: 10.0,
        ..Default::default()
    };
    let line = |app: &mut App| {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<(Option<String>, bool, f32)>(
                r#"local r = GameTooltipTextLeft1 and GameTooltipTextLeft1:GetText()
                   local _, g = 0, 0
                   if r then _, g = GameTooltipTextLeft1:GetTextColor() end
                   return r, GameTooltip:IsShown(), g"#,
            )
            .unwrap()
        })
        .expect("a VM")
    };
    hover(&mut app, on_corpse, HoveredObject::default());
    hover(&mut app, on_corpse, HoveredObject::default());
    assert_eq!(plates(&mut app), (Some(1), Some(0), Some(0)), "set once");
    let corpse_waits = |app: &App| {
        app.world()
            .resource::<crate::units::names::NameWaits>()
            .waiting()
            .to_vec()
    };
    let one_ask = [(
        crate::units::names::NameKey::Player(OWNER),
        crate::units::names::NameWait::Corpse,
    )];
    assert_eq!(corpse_waits(&app), one_ask);
    assert_ne!(line(&mut app).0.as_deref(), Some("Corpse of Mort"));
    // A refused record tells the callback failure: no build, the ask gone.
    crate::units::names::run_waits_now(
        app.world_mut(),
        crate::units::names::NameKey::Player(OWNER),
    );
    assert!(corpse_waits(&app).is_empty());
    assert_ne!(line(&mut app).0.as_deref(), Some("Corpse of Mort"));
    // Hovered again from elsewhere, twice before the record lands: the ask is unique
    // (`0x62246f`), so the pending record queues its callback once (`0x67d84a`-`0x67d876`).
    hover(&mut app, Hovered::default(), HoveredObject::default());
    hover(&mut app, on_corpse, HoveredObject::default());
    hover(&mut app, Hovered::default(), HoveredObject::default());
    hover(&mut app, on_corpse, HoveredObject::default());
    assert_eq!(corpse_waits(&app), one_ask, "one ask");
    app.world_mut()
        .resource_mut::<NameCache>()
        .insert_player(OWNER, "Mort".to_string(), None);
    eval(
        &mut app,
        r#"Cleared = 0
           GameTooltip:SetScript("OnTooltipCleared", function() Cleared = Cleared + 1 end)
           return 0"#,
    );
    // The build's clear finds the held plate empty (`0x61c887`), so only a second build, clearing
    // the line the first added, would run `OnTooltipCleared`.
    crate::units::names::run_waits_now(
        app.world_mut(),
        crate::units::names::NameKey::Player(OWNER),
    );
    assert_eq!(eval(&mut app, "return Cleared"), Some(0), "one build");
    let (text, shown, green) = line(&mut app);
    assert_eq!(text.as_deref(), Some("Corpse of Mort"));
    assert!(shown, "the callback's build shows the plate");
    assert_eq!(green, 1.0, "the text colour, white");
    assert_eq!(plates(&mut app), (Some(3), Some(0), Some(0)), "no anchor");
    // Its one ask is spent: another landing builds nothing more.
    crate::units::names::run_waits_now(
        app.world_mut(),
        crate::units::names::NameKey::Player(OWNER),
    );
    assert_eq!(eval(&mut app, "return Cleared"), Some(0), "no second build");
}

/// A building's health byte fills the bar as `byte / 255` (`0x61bf80`).
#[test]
fn a_building_health_byte_fills_the_bar_over_255() {
    assert_eq!(super::health_fraction(255), 1.0);
    assert_eq!(super::health_fraction(0), 0.0);
    assert!((super::health_fraction(51) - 0.2).abs() < 1e-6);
}

/// `GetUnit` takes its token from `0x60b0b0`, whose last leg is the mouseover track (`0x60b3ec`):
/// a stranger only `"mouseover"` names answers its name and `"mouseover"`; with the track dropped
/// and no token naming it, the object's name and nil (`0x61db79`, `0x61db8b`).
#[test]
fn get_unit_names_the_mouseover_and_else_the_object() {
    let (mut app, pal) = named_hover_app();
    hover_unit(&mut app, pal, PAL);
    let get_unit = |app: &mut App| {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<(Option<String>, Option<String>)>("return GameTooltip:GetUnit()")
                .unwrap()
        })
        .expect("a VM")
    };
    assert_eq!(
        get_unit(&mut app),
        (Some("Pal".to_string()), Some("mouseover".to_string()))
    );
    drop_track(app.world_mut(), PAL);
    assert_eq!(get_unit(&mut app), (Some("Pal".to_string()), None));

    // A stranger whose name is not cached yet: the token's name read still succeeds
    // (`0x60a3cc`-`0x60a3d7`), so the plate answers the object's UNKNOWNOBJECT and `"mouseover"`.
    let stranger = spawn_unit(&mut app, 0x56, 0x19);
    hover_unit(&mut app, stranger, 0x56);
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.run(r#"UNKNOWNOBJECT = "Unknown""#).unwrap()
    })
    .expect("a VM");
    assert_eq!(
        get_unit(&mut app),
        (Some("Unknown".to_string()), Some("mouseover".to_string()))
    );
}

const CHEST: u64 = 0xF110_0000_0800_0004;

/// [`mouseover_app`] with the wolf of entry 69 (kill credit 70; quest items 500, 501 and, past an
/// empty one, 502), a chest of entry 8 (quest item 600) and `quests` in the log in slot order, each
/// with its slot's four counters.
fn quest_app(
    quests: Vec<(benilla_protocol::messages::QuestTemplate, [u16; 4])>,
) -> (App, Entity, Entity) {
    use benilla_protocol::messages::field::FIELD_PLAYER_QUEST_LOG_1_1;
    use benilla_protocol::messages::{ObjectType, QUEST_LOG_SLOT_FIELDS};
    use benilla_protocol::ObjectFields;

    let (mut app, wolf, _) = mouseover_app();
    merge_fields(&mut app, WOLF, &[(3, 69)]);
    let chest = spawn_unit(&mut app, CHEST, 0x21);
    app.world_mut().entity_mut(chest).insert(ObjectStore(
        ObjectFields::from_pairs(&[(3, 8)]).into_created(ObjectType::GameObject),
    ));
    app.world_mut().resource_mut::<NameCache>().insert_creature(
        69,
        Some(crate::units::names::CreatureRecord {
            name: "Wolf".into(),
            kill_credits: [70, 0],
            quest_items: [500, 501, 0, 502, 0, 0],
            ..Default::default()
        }),
    );
    app.world_mut()
        .resource_mut::<crate::game_world::go_templates::GameObjectTemplates>()
        .insert_with_texts(
            8,
            3,
            0,
            "Chest".into(),
            String::new(),
            String::new(),
            &[0; 24],
            1.0,
            [600, 0, 0, 0, 0, 0],
        );
    let mut log = crate::windows::quest_log::QuestLog::default();
    let mut rows = Vec::new();
    for (slot, (quest, counters)) in (0u8..).zip(quests) {
        let at = FIELD_PLAYER_QUEST_LOG_1_1 + QUEST_LOG_SLOT_FIELDS * u16::from(slot);
        let [a, b, c, d] = counters.map(u32::from);
        merge_fields(
            &mut app,
            ME,
            &[
                (at, quest.quest_id),
                (at + 2, a | b << 16),
                (at + 3, c | d << 16),
            ],
        );
        rows.push(benilla_ui::script::QuestLogRow {
            quest_id: quest.quest_id,
            slot,
            ..Default::default()
        });
        log.insert_template(quest);
    }
    app.insert_resource(log)
        .init_non_send_resource::<crate::items::RecordWaits>();
    let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
    script.register_cvars([("showQuestTrackingTooltips", "1")]);
    script.set_quest_log_rows(rows);
    script
        .run(
            r#"
            QUEST_MONSTERS_KILLED = "%s slain: %d/%d"
            QUEST_OBJECTS_FOUND = "%s: %d/%d"
            QUEST_ITEMS_NEEDED = "%s needed: %d/%d"
            CreateFrame("Frame", "UIParent")
            anchored = 0
            CreateFrame("GameTooltip", "GameTooltip", UIParent)
            GameTooltip:SetScript("OnTooltipSetDefaultAnchor", function(self)
                anchored = anchored + 1
                self:SetOwner(UIParent, "ANCHOR_NONE")
            end)
            "#,
        )
        .unwrap();
    (app, wolf, chest)
}

/// Merge `pairs` into the held object `guid`'s fields.
fn merge_fields(app: &mut App, guid: u64, pairs: &[(u16, u32)]) {
    let entity = app.world().resource::<benilla_session::net::GuidIndex>().0[&guid];
    let mut store = app.world_mut().get_mut::<ObjectStore>(entity).unwrap();
    store
        .0
        .merge(benilla_protocol::ObjectFields::from_pairs(pairs));
}

/// Quest `id`, titled "Quest <id>", its first objectives the `(creature or GameObject, count)` pairs.
fn a_quest(id: u32, objectives: &[(u32, u32)]) -> benilla_protocol::messages::QuestTemplate {
    let mut t = benilla_protocol::messages::QuestTemplate {
        quest_id: id,
        title: format!("Quest {id}"),
        ..Default::default()
    };
    for (row, &(target, count)) in t.objectives.iter_mut().zip(objectives) {
        (row.creature_or_go, row.required_count) = (target, count);
    }
    t
}

/// Item `id`'s record lands as `name`, and the callbacks waiting on it run.
fn item_lands(app: &mut App, id: u32, name: &str) {
    app.world_mut()
        .resource_mut::<Items>()
        .insert_template(id, Some(crate::items::test_template(name)));
    let waits = app
        .world_mut()
        .non_send_resource_mut::<crate::items::RecordWaits>()
        .take(id);
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        for wait in waits {
            if let crate::items::RecordWait::Ui(wait) = wait {
                s.item_record_callback(id, true, wait);
            }
        }
    });
}

/// The plate's lines past its name.
fn quest_lines(app: &App) -> Vec<String> {
    let script = app.world().non_send_resource::<UiScript>();
    let count = script.eval::<i64>("return GameTooltip:NumLines()").unwrap();
    (2..=count)
        .map(|i| {
            let line = format!("return GameTooltipTextLeft{i}:GetText()");
            script.eval(&line).unwrap()
        })
        .collect()
}

fn hover_chest(app: &mut App, chest: Entity) {
    let object = HoveredObject {
        target: Some(chest),
        guid: Some(CHEST),
        distance: 5.0,
    };
    hover(app, Hovered::default(), object);
}

/// A creature's quest lines (`0x621f30`-`0x622203`): its entry, its kill credit, then per quest item
/// the required row and the drop rows; one title a quest however many hits, a finished objective
/// still listed, a quest with no hit left out, an item past an empty one never looked up.
#[test]
fn a_hovered_creature_lists_every_quest_it_counts_for() {
    let mut kills = a_quest(1, &[(0, 0), (69, 8), (70, 5)]);
    kills.objectives[2].text = "Beasts culled".into();
    let mut other = a_quest(2, &[(71, 1)]);
    other.required_items[0] = (502, 1);
    let mut items = a_quest(3, &[]);
    items.required_items[4] = (500, 6);
    items.objectives[3].item_drop = 501;
    let (mut app, wolf, _) = quest_app(vec![
        (kills, [0, 8, 2, 0]),
        (other, [0; 4]),
        (items, [0; 4]),
    ]);
    item_lands(&mut app, 500, "Pelt");
    item_lands(&mut app, 501, "Fang");
    hover_unit(&mut app, wolf, WOLF);
    assert_eq!(
        quest_lines(&app),
        [
            "Quest 1",
            " - Wolf slain: 8/8",
            " - Beasts culled: 2/5",
            "Quest 3",
            " - Pelt needed: 0/6",
            " - Fang",
        ]
    );
}

/// The quest's own starting item is a hit only when more than one is asked for
/// (`0x5e2716`-`0x5e271f`).
#[test]
fn a_lone_starting_item_is_no_required_item() {
    let quest = |id, count| {
        let mut t = a_quest(id, &[]);
        t.src_item_id = 500;
        t.required_items[0] = (500, count);
        t
    };
    let (mut app, wolf, _) = quest_app(vec![(quest(1, 1), [0; 4]), (quest(2, 2), [0; 4])]);
    item_lands(&mut app, 500, "Pelt");
    hover_unit(&mut app, wolf, WOLF);
    assert_eq!(quest_lines(&app), ["Quest 2", " - Pelt needed: 0/2"]);
}

/// The drop items leave with the quest's completion (`0x62211f`), its other hits stay.
#[test]
fn a_drop_item_hides_once_the_quest_is_complete() {
    let quest = |id| {
        let mut t = a_quest(id, &[(69, 1)]);
        t.objectives[0].item_drop = 501;
        t
    };
    let (mut app, wolf, _) = quest_app(vec![(quest(1), [0; 4]), (quest(2), [1, 0, 0, 0])]);
    item_lands(&mut app, 501, "Fang");
    hover_unit(&mut app, wolf, WOLF);
    let kills = [" - Wolf slain: 0/1", " - Wolf slain: 1/1"];
    assert_eq!(
        quest_lines(&app),
        ["Quest 1", kills[0], " - Fang", "Quest 2", kills[1]]
    );
}

/// A player's summon lists no quest, a creature's does (`0x621e88`-`0x621eac`).
#[test]
fn a_players_summon_lists_no_quest() {
    use benilla_protocol::messages::field::FIELD_UNIT_SUMMONEDBY;
    let (mut app, wolf, chest) = quest_app(vec![(a_quest(1, &[(69, 1)]), [0; 4])]);
    for (by, lines) in [(ME, 0), (BOAR, 2)] {
        let summoner = [
            (FIELD_UNIT_SUMMONEDBY, by as u32),
            (FIELD_UNIT_SUMMONEDBY + 1, (by >> 32) as u32),
        ];
        merge_fields(&mut app, WOLF, &summoner);
        hover_chest(&mut app, chest);
        hover_unit(&mut app, wolf, WOLF);
        assert_eq!(quest_lines(&app).len(), lines, "summoned by {by:#x}");
    }
}

/// A GameObject's quest lines (`0x626aa5`-`0x626d4a`): its entry under the high bit, so a creature
/// row of the same number is no hit, and its template's quest items; none with
/// `showQuestTrackingTooltips` 0 at the next hover.
#[test]
fn a_hovered_gameobject_lists_every_quest_it_counts_for() {
    let mut items = a_quest(3, &[]);
    items.required_items[0] = (600, 1);
    let (mut app, wolf, chest) = quest_app(vec![
        (a_quest(1, &[(0x8000_0008, 2)]), [2, 0, 0, 0]),
        (a_quest(2, &[(8, 1)]), [0; 4]),
        (items, [0; 4]),
    ]);
    item_lands(&mut app, 600, "Egg");
    hover_chest(&mut app, chest);
    assert_eq!(
        quest_lines(&app),
        ["Quest 1", " - Chest: 2/2", "Quest 3", " - Egg needed: 0/1"]
    );
    eval(&mut app, r#"SetCVar("showQuestTrackingTooltips", 0)"#);
    hover_unit(&mut app, wolf, WOLF);
    hover_chest(&mut app, chest);
    assert!(quest_lines(&app).is_empty());
}

/// A record the lines missed builds the held plate again when it lands, a unit's (`0x61ddd0`) and a
/// GameObject's (`0x61dce0`), with no new anchor; a counter moving alone rebuilds nothing.
#[test]
fn a_late_item_record_rebuilds_the_held_plate_in_place() {
    use benilla_protocol::messages::field::FIELD_PLAYER_QUEST_LOG_1_1;
    let mut t = a_quest(1, &[(69, 3)]);
    t.required_items[0] = (500, 6);
    t.required_items[1] = (600, 1);
    let (mut app, wolf, chest) = quest_app(vec![(t, [0; 4])]);
    hover_unit(&mut app, wolf, WOLF);
    merge_fields(&mut app, ME, &[(FIELD_PLAYER_QUEST_LOG_1_1 + 2, 2)]);
    hover_unit(&mut app, wolf, WOLF);
    let (none, two) = (" - Wolf slain: 0/3", " - Wolf slain: 2/3");
    assert_eq!(quest_lines(&app), ["Quest 1", none, " - ... needed: 0/6"]);
    item_lands(&mut app, 500, "Pelt");
    assert_eq!(quest_lines(&app), ["Quest 1", two, " - Pelt needed: 0/6"]);
    hover_chest(&mut app, chest);
    assert_eq!(quest_lines(&app), ["Quest 1", " - ... needed: 0/1"]);
    let anchored = eval(&mut app, "return anchored");
    item_lands(&mut app, 600, "Egg");
    hover_chest(&mut app, chest);
    assert_eq!(quest_lines(&app), ["Quest 1", " - Egg needed: 0/1"]);
    assert_eq!(eval(&mut app, "return anchored"), anchored);
}

/// The cast cell reads `0x7ff180`: the cast-speed multiply on the active player, the pet's own
/// unit for a pet view (`0x7ff22c`-`0x7ff24f`), and the player's spell skill for its level term
/// (`0x7ff070`, `0x6dc330`).
#[test]
fn the_cast_cell_reads_the_cast_time_getter_of_its_caster() {
    use benilla_formats::{
        SkillLineCatalog, SpellCastTime, SpellCastTimeCatalog, SpellCatalog, SpellDisplay,
    };
    use benilla_protocol::field as f;
    let _data = benilla_formats::wow_data_or_skip!();
    const HASTED: u32 = 900_101;
    const LEVELED: u32 = 900_102;
    const ROW_1500: u32 = 7;
    const ROW_LEVELED: u32 = 8;
    const LINE: u32 = 200;
    const PET: u64 = 0xF140_0000_0000_0020;

    let mut spells = Spells::empty_for_tests();
    spells.catalog = SpellCatalog::from_displays(
        [
            (
                HASTED,
                SpellDisplay {
                    name: "Hasted".into(),
                    casting_time_index: ROW_1500,
                    ..Default::default()
                },
            ),
            (
                LEVELED,
                SpellDisplay {
                    name: "Leveled".into(),
                    base_level: 10,
                    casting_time_index: ROW_LEVELED,
                    ..Default::default()
                },
            ),
        ]
        .into_iter()
        .collect(),
    );
    spells.cast_times = SpellCastTimeCatalog::from_rows([
        (
            ROW_1500,
            SpellCastTime {
                base_ms: 1500,
                per_level_ms: 0,
                minimum_ms: 0,
            },
        ),
        (
            ROW_LEVELED,
            SpellCastTime {
                base_ms: 1000,
                per_level_ms: 100,
                minimum_ms: 0,
            },
        ),
    ]);
    let mut t = TestCtx::new();
    t.skill_lines = Some(SkillLineCatalog::from_spell_lines([
        (HASTED, LINE),
        (LEVELED, LINE),
    ]));
    let mut objs = no_objects();
    let pet_fields = benilla_protocol::ObjectFields::from_pairs(&[
        (f::FIELD_OBJECT_TYPE, 0x9),
        (f::FIELD_UNIT_LEVEL, 50),
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.7f32.to_bits()),
    ]);
    objs.spawn_unit(PET, pet_fields.clone());
    let player = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
        (f::FIELD_UNIT_LEVEL, 80),
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.5f32.to_bits()),
        (f::FIELD_PLAYER_SKILL_INFO_1_1, LINE),
        (f::FIELD_PLAYER_SKILL_INFO_1_1 + 1, 350 | 300 << 16),
        (f::FIELD_UNIT_CHARM, PET as u32),
        (f::FIELD_UNIT_CHARM + 1, (PET >> 32) as u32),
    ]));
    let objects = objs.get();
    let player_cell = |t: &mut TestCtx, id: u32| {
        spell_tooltip_view(
            id,
            &spells,
            &mut t.ctx_for(&objects, 0, None, Some(&player)),
        )
        .expect("the player's view")
        .cast_time
    };
    let pet_cell = |t: &mut TestCtx, id: u32| {
        spell_tooltip_view(
            id,
            &spells,
            &mut t.pet_ctx(&objects, Some(&player), Some(&pet_fields)),
        )
        .expect("the pet's view")
        .cast_time
    };
    // The player's 0.5 halves 1500; the pet view takes the pet unit's 0.7, not the player's speed.
    assert_eq!(
        player_cell(&mut t, HASTED).as_deref(),
        Some("0.75 sec cast")
    );
    assert_eq!(pet_cell(&mut t, HASTED).as_deref(), Some("1.05 sec cast"));
    // The level is the skill rank over five: skill 350 is level 70, 1000 + 100 * (70 - 10) = 7000,
    // halved by the player's 0.5 speed to 3500.
    assert_eq!(
        player_cell(&mut t, LEVELED).as_deref(),
        Some("3.5 sec cast")
    );
    // Without the skill line the level reads 0, so the per-level term takes the time to zero.
    let mut no_skill = TestCtx::new();
    let objects = objs.get();
    let view = spell_tooltip_view(
        LEVELED,
        &spells,
        &mut no_skill.ctx_for(&objects, 0, None, Some(&player)),
    )
    .expect("the level-0 view");
    assert_eq!(view.cast_time.as_deref(), Some("Instant"));
}

/// `GameTooltip:SetSpellByID` through the VM with the live view lent: its cast line is the hasted
/// `0x7ff180` time (`0x624471`).
#[test]
fn the_tooltip_verb_shows_the_hasted_cast_time() {
    use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellCatalog, SpellDisplay};
    use benilla_protocol::field as f;
    use benilla_ui::script::{SpellBookState, SpellSlotView};
    use bevy::prelude::{Transform, World};
    let _data = benilla_formats::wow_data_or_skip!();
    const ID: u32 = 900_101;
    const CRAFT: u32 = 900_102;
    const ROW: u32 = 7;
    const ME: u64 = 0x10;
    let mut spells = Spells::empty_for_tests();
    spells.catalog = SpellCatalog::from_displays(
        [
            (
                ID,
                SpellDisplay {
                    name: "Hasted".into(),
                    casting_time_index: ROW,
                    recovery_ms: 120_000,
                    ..Default::default()
                },
            ),
            (
                CRAFT,
                SpellDisplay {
                    name: "Recipe".into(),
                    casting_time_index: ROW,
                    recovery_ms: 120_000,
                    attributes: 0x20,
                    effects: [24, 0, 0],
                    ..Default::default()
                },
            ),
        ]
        .into_iter()
        .collect(),
    );
    spells.cast_times = SpellCastTimeCatalog::from_rows([(
        ROW,
        SpellCastTime {
            base_ms: 1500,
            per_level_ms: 0,
            minimum_ms: 0,
        },
    )]);
    let mut world = World::new();
    world.insert_resource(spells);
    world.insert_resource(crate::spell::SpellModifiers::default());
    world.insert_resource(crate::items::Items::default());
    let (tx, _rx) = crossbeam_channel::unbounded();
    world.insert_resource(benilla_session::net::NetCommands(tx));
    world.init_resource::<crate::units::names::NameCache>();
    world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
    world.init_resource::<benilla_session::net::GuidIndex>();
    let fields = benilla_protocol::ObjectFields::from_pairs(&[
        (f::FIELD_OBJECT_TYPE, 0x19),
        (f::FIELD_OBJECT_GUID, ME as u32),
        (f::FIELD_OBJECT_GUID + 1, (ME >> 32) as u32),
        (f::FIELD_UNIT_HEALTH, 100),
        (f::FIELD_UNIT_MAXHEALTH, 100),
        (f::FIELD_UNIT_LEVEL, 80),
        (f::FIELD_UNIT_MOD_CAST_SPEED, 0.7f32.to_bits()),
    ]);
    let entity = world
        .spawn((
            benilla_session::net::SelfPlayer,
            benilla_session::net::ObjectStore(fields),
            Transform::default(),
        ))
        .id();
    world
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(ME, entity);
    let mut script = benilla_ui::script::UiScript::new().expect("VM");
    crate::ui_host::script::load_ui_for_test(&script, "Interface\\FrameXML\\GlobalStrings.lua");
    script.set_spellbook(SpellBookState {
        tabs: Vec::new(),
        slots: vec![
            SpellSlotView {
                spell_id: ID,
                name: "Hasted".into(),
                ..Default::default()
            },
            SpellSlotView {
                spell_id: CRAFT,
                name: "Recipe".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    world.insert_non_send_resource(script);
    let lines = crate::ui_host::script::live::with_live_world(&mut world, |s| {
        s.eval::<String>(
            r#"
            local a = CreateFrame("Button", "SB1")
            a:SetPoint("CENTER", 0, 0)
            a:SetWidth(10)
            a:SetHeight(10)
            local tt = CreateFrame("GameTooltip", "TT")
            tt:SetOwner(a, "ANCHOR_RIGHT")
            tt:SetSpellByID(900101)
            local hasted = {}
            for i = 1, tt:NumLines() do
                hasted[#hasted + 1] = (_G["TTTextLeft" .. i]:GetText() or "") .. "/" .. (_G["TTTextRight" .. i]:GetText() or "")
            end
            tt:SetSpellByID(900102)
            local craft = {}
            for i = 1, tt:NumLines() do
                craft[#craft + 1] = (_G["TTTextLeft" .. i]:GetText() or "") .. "/" .. (_G["TTTextRight" .. i]:GetText() or "")
            end
            return table.concat(hasted, "|") .. "||" .. table.concat(craft, "|")
            "#,
        )
        .expect("the tooltip verb")
    })
    .expect("a VM");
    let (hasted, craft) = lines.split_once("||").expect("both tooltips");
    assert!(
        hasted.contains("1.05 sec cast") && hasted.contains("cooldown"),
        "the hasted cast line: {hasted}"
    );
    assert!(
        ["sec cast", "Instant", "Channeled", "cooldown"]
            .iter()
            .all(|cell| !craft.contains(cell)),
        "the craft flag omits the cast and cooldown line: {craft}"
    );
}

/// The unit tooltip's owner line (`0x61e97f` -> `0x74d750`) names a creature owner under an image
/// aura by its caster (`0x74d8b1` -> `0x72a000`), and a caster out of view by guid (`0x72a18a` ->
/// `0x74d750`): a player's name joined with its realm (`0x4fd220`).
#[test]
fn the_owner_line_names_an_owners_out_of_view_image_caster_with_its_realm() {
    use benilla_protocol::field::FIELD_UNIT_CREATEDBY;
    const MAGE: u64 = 0x0000_0000_0000_0B4E;
    const IMAGE_SPELL: u32 = 58836;
    let (mut app, wolf, boar) = mouseover_app();
    merge_fields(
        &mut app,
        WOLF,
        &[
            (FIELD_UNIT_CREATEDBY, BOAR as u32),
            (FIELD_UNIT_CREATEDBY + 1, (BOAR >> 32) as u32),
        ],
    );
    {
        let world = app.world_mut();
        {
            let mut names = world.resource_mut::<NameCache>();
            names.insert_player(MAGE, "Jaina".into(), None);
            names.set_player_realm(MAGE, "Dalaran".into());
        }
        world
            .entity_mut(boar)
            .insert(crate::units::unit_auras::UnitAuras::of(
                MAGE,
                &[(0, IMAGE_SPELL, 0x1)],
            ));
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(
                    IMAGE_SPELL,
                    benilla_formats::SpellDisplay {
                        effect_apply_aura: [279, 0, 0],
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
    }
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.run(
            "CreateFrame('Frame', 'UIParent') \
             CreateFrame('GameTooltip', 'GameTooltip', UIParent) \
             GameTooltip:SetScript('OnTooltipSetDefaultAnchor', function(self) \
             self:SetOwner(UIParent, 'ANCHOR_NONE') end) \
             UNITNAME_SUMMON_TITLE3 = \"%s's Minion\" UNKNOWNOBJECT = 'Unknown'",
        )
        .unwrap()
    })
    .expect("a VM");
    hover_unit(&mut app, wolf, WOLF);
    assert!(
        quest_lines(&app)
            .iter()
            .any(|l| l == "Jaina-Dalaran's Minion"),
        "{:?}",
        quest_lines(&app)
    );
}

/// The unit tooltip's owner line names the owner by guid (`0x61e97f` -> `0x74d750`): an owner it
/// cannot name reads the string lookup of `UNKNOWNOBJECT`, its plural twin first, else
/// "UKNOWNOBJECT" when that is empty (`0x74d8ef`-`0x74d90b`).
#[test]
fn the_owner_line_names_an_uncached_owner_as_the_by_guid_name_does() {
    use benilla_protocol::field::FIELD_UNIT_CREATEDBY;
    const OWNER: u64 = 0x77;
    for (globals, line) in [
        ("UNKNOWNOBJECT = ''", "UKNOWNOBJECT's Minion"),
        ("UNKNOWNOBJECT_P1 = 'Someone'", "Someone's Minion"),
    ] {
        let (mut app, wolf, _) = mouseover_app();
        merge_fields(
            &mut app,
            WOLF,
            &[
                (FIELD_UNIT_CREATEDBY, OWNER as u32),
                (FIELD_UNIT_CREATEDBY + 1, 0),
            ],
        );
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.run(&format!(
                "CreateFrame('Frame', 'UIParent') \
                 CreateFrame('GameTooltip', 'GameTooltip', UIParent) \
                 GameTooltip:SetScript('OnTooltipSetDefaultAnchor', function(self) \
                 self:SetOwner(UIParent, 'ANCHOR_NONE') end) \
                 UNITNAME_SUMMON_TITLE3 = \"%s's Minion\" UNKNOWNOBJECT = 'Unknown' {globals}"
            ))
            .unwrap()
        })
        .expect("a VM");
        hover_unit(&mut app, wolf, WOLF);
        assert!(
            quest_lines(&app).iter().any(|l| l == line),
            "{globals}: {:?}",
            quest_lines(&app)
        );
    }
}

/// The cost cell's per-second part and `$p` read `0x7ff100`: the skill rank over five, op 14, and 0 with no caster unit.
#[test]
fn the_per_second_cost_follows_the_rank_and_op_14() {
    use benilla_formats::{SkillLineCatalog, SpellCatalog, SpellDisplay};
    use benilla_protocol::field as f;
    const SPELL: u32 = 900_501;
    const LINE: u32 = 65;
    const ME: u64 = 0x10;
    let _data = benilla_formats::wow_data_or_skip!();
    let mut spells = Spells::empty_for_tests();
    spells.catalog = SpellCatalog::from_displays(
        [(
            SPELL,
            SpellDisplay {
                id: SPELL,
                name: "Funnel".into(),
                description: Some("Drains $p per sec.".into()),
                mana_cost: 10,
                mana_per_second: 10,
                mana_per_second_per_level: 3,
                base_level: 10,
                spell_family: 3,
                spell_family_flags: 1 << 5,
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
    );
    let mut t = TestCtx::new();
    t.skill_lines = Some(SkillLineCatalog::from_spell_lines([(SPELL, LINE)]));
    t.spell_mods.set_class_family(3);
    t.spell_mods.set(true, 5, crate::spell::OP_COST, 100);
    t.spell_mods.set(false, 5, crate::spell::OP_COST, -50);
    let base = f::FIELD_PLAYER_SKILL_INFO_1_1;
    let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
        (f::FIELD_OBJECT_TYPE, 0x19),
        (f::FIELD_OBJECT_GUID, ME as u32),
        (f::FIELD_OBJECT_GUID + 1, (ME >> 32) as u32),
        (f::FIELD_UNIT_HEALTH, 100),
        (f::FIELD_UNIT_LEVEL, 60),
        (f::FIELD_UNIT_BASE_MANA, 1000),
        (base, LINE),
        (base + 1, 100u32 | 375 << 16),
    ]));
    let mut objs = no_objects();
    let objects = objs.get();
    let v = spell_tooltip_view(
        SPELL,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("view");
    // Per second: (10 + 3 * (20 - 10)) * 50% = 20; flat: (10 + 100) * 50% = 55.
    assert_eq!(v.cost.as_deref(), Some("55 Mana, plus 20 per sec"));
    assert!(
        v.description.contains("Drains 20 per sec."),
        "{}",
        v.description
    );
    // No caster: cost -1 (`0x8012fd`) leaves the cell empty, and `$p` reads 0 (`0x7ff107`).
    let v =
        spell_tooltip_view(SPELL, &spells, &mut t.ctx_for(&objects, 0, None, None)).expect("view");
    assert_eq!(v.cost, None);
    assert!(
        v.description.contains("Drains 0 per sec."),
        "{}",
        v.description
    );
}

/// The cost cell divides both columns by the power's display scale before its tests (`0x623bfe`, `0x623c15`, `0x623d8a`-`0x623d9a`).
#[test]
fn the_cost_cell_divides_before_it_tests_its_columns() {
    use benilla_formats::{SpellCatalog, SpellDisplay};
    let _data = benilla_formats::wow_data_or_skip!();
    let spell = |id: u32, mana_cost: u32, per_second: u32| {
        (
            id,
            SpellDisplay {
                id,
                name: "Rage".into(),
                power_type: 1,
                mana_cost,
                mana_per_second: per_second,
                ..Default::default()
            },
        )
    };
    let mut spells = Spells::empty_for_tests();
    spells.catalog = SpellCatalog::from_displays(
        [spell(900_601, 5, 0), spell(900_602, 100, 5)]
            .into_iter()
            .collect(),
    );
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_LEVEL, 60),
    ]));
    let v = spell_tooltip_view(
        900_601,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("view");
    assert_eq!(v.cost, None, "5 / 10 is 0");
    let v = spell_tooltip_view(
        900_602,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&store)),
    )
    .expect("view");
    assert_eq!(v.cost.as_deref(), Some("10 Rage"), "5 / 10 per second is 0");
}

/// A level-60 death knight's or caster's store: level, reach default, base mana.
fn level_player(level: u32) -> ObjectStore {
    ObjectStore(unit(level, 1000))
}

/// `SpellRuneCost.dbc` rows, and the cost keys by power type (`0x623c35`, `0x623d8a`).
#[test]
fn the_rune_and_power_cost_cells_on_real_data() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let runes = benilla_formats::load_spell_rune_costs(&mut chain).expect("SpellRuneCost.dbc");
    let spells = Spells::load(&mut chain).expect("the spell tables");
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let player = level_player(80);
    let mut cost = |id, caster: Option<&benilla_protocol::ObjectFields>| {
        let mut ctx = t.ctx_for(&objects, 0, None, Some(&player));
        ctx.rune_costs = Some(&runes);
        if let Some(pet) = caster {
            ctx.caster = ViewCaster::Pet(Some(pet));
        }
        spell_tooltip_view(id, &spells, &mut ctx)
            .expect("view")
            .cost
    };
    // Icy Touch spends a frost rune, Plague Strike an unholy one, Obliterate one of each of the
    // two, in the builder's order (blood, unholy, frost), and Death and Decay one of all three.
    assert_eq!(cost(45477, None).as_deref(), Some("1 Frost"));
    assert_eq!(cost(45462, None).as_deref(), Some("1 Unholy"));
    assert_eq!(cost(49020, None).as_deref(), Some("1 Unholy 1 Frost"));
    assert_eq!(
        cost(43265, None).as_deref(),
        Some("1 Blood 1 Unholy 1 Frost")
    );
    // A pet view prints it too.
    let pet = unit(80, 0);
    assert_eq!(cost(45477, Some(&pet)).as_deref(), Some("1 Frost"));
    // Not a rune spell: its own power key. Runic power and health past the table.
    assert_eq!(cost(47541, None).as_deref(), Some("40 Runic Power"));
    assert_eq!(cost(1752, None).as_deref(), Some("45 Energy"));
    assert_eq!(cost(78, None).as_deref(), Some("15 Rage"));
    assert_eq!(
        cost(755, None).as_deref(),
        Some("11 Health, plus 5 per sec")
    );
    // No rune table, no rune cost.
    let v = spell_tooltip_view(
        45477,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&player)),
    )
    .expect("Icy Touch view");
    assert_eq!(v.cost, None);
}

/// Unlimited, dual and min-on-reach rows (`0x624047`, `0x6240fd`, `0x7ff400`).
#[test]
fn the_unlimited_and_dual_range_cells_on_real_data() {
    let Some(spells) = real_spells() else { return };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let player = level_player(80);
    let mut view = |id| {
        spell_tooltip_view(
            id,
            &spells,
            &mut t.ctx_for(&objects, 0, None, Some(&player)),
        )
        .expect("view")
    };
    // Eye of Kilrogg's row reaches 50000.
    let v = view(126);
    assert_eq!(v.range.as_deref(), Some("Unlimited range"));
    assert!(!v.dual_range);
    // Holy Shock reaches 20 yards on an enemy and 40 on a friend.
    let v = view(20473);
    assert!(v.dual_range);
    assert_eq!(v.range.as_deref(), Some("Enemy: 20 yd range"));
    assert_eq!(v.friendly_range.as_deref(), Some("Friendly: 40 yd range"));
    // Shoot's row has an enemy minimum of 40 and no friendly one: the friendly line writes its 0,
    // as the enemy minimum decides (`0x62429b`).
    let v = view(53332);
    assert_eq!(v.range.as_deref(), Some("Enemy: 40-150 yd range"));
    assert_eq!(
        v.friendly_range.as_deref(),
        Some("Friendly: 0-150 yd range")
    );
    // A row with one range is not split.
    let v = view(133);
    assert!(!v.dual_range);
    assert_eq!(v.friendly_range, None);
    // Auto Shot's row puts its minimum on the reach sum: the tooltip shows 5 yards and the row's
    // minimum, whatever the reach.
    let big = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_UNIT_COMBATREACH,
        4.0f32.to_bits(),
    )]));
    let v = spell_tooltip_view(75, &spells, &mut t.ctx_for(&objects, 0, None, Some(&big)))
        .expect("Auto Shot view");
    assert_eq!(v.range.as_deref(), Some("5-35 yd range"));
}

/// A player carrying one item of `entry` in the first backpack slot.
fn carrying(entry: u32, objs: &mut crate::windows::items::TestObjects) -> ObjectStore {
    const GUID: u64 = 0x42;
    objs.spawn(
        GUID,
        benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_OBJECT_ENTRY,
            entry,
        )]),
    );
    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100u32),
        (
            benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1,
            GUID as u32,
        ),
    ]))
}

/// The tools line: `TotemCategory` tools and `Totem` items, red when not carried, dropped for a pet
/// view (`0x624646`-`0x62489e`).
#[test]
fn the_totem_line_on_real_data() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let categories = benilla_formats::load_totem_categories(&mut chain).expect("TotemCategory.dbc");
    let spells = Spells::load(&mut chain).expect("the spell tables");
    let mut t = TestCtx::new();
    let fire = categories
        .get(4)
        .expect("Searing Totem's category")
        .name
        .clone();
    let mut tool = crate::items::test_template("A Fire Totem");
    tool.totem_category = 4;
    t.items.insert_template(5176, Some(tool));
    let mut objs = no_objects();
    let bare = empty_player();
    let mut none = no_objects();
    let holding = carrying(5176, &mut objs);

    let mut line = |id, store, objs: &mut crate::windows::items::TestObjects, pet: bool| {
        let objects = objs.get();
        let mut ctx = t.ctx_for(&objects, 0, None, Some(store));
        ctx.totem_categories = Some(&categories);
        if pet {
            ctx.caster = ViewCaster::Pet(None);
        }
        let v = spell_tooltip_view(id, &spells, &mut ctx).expect("view");
        (v.totems, v.totems_met)
    };
    let (text, met) = line(3599, &bare, &mut none, false);
    assert_eq!(text, Some(format!("Tools: |cffff2020{fire}|r")));
    assert!(!met);
    let (text, met) = line(3599, &holding, &mut objs, false);
    assert_eq!(text, Some(format!("Tools: {fire}")));
    assert!(met);
    // A pet view has none, and a spell that needs nothing has none.
    assert_eq!(line(3599, &bare, &mut none, true), (None, true));
    assert_eq!(line(133, &bare, &mut none, false), (None, true));
}

/// A `Totem` item is named from the item cache, absent until it lands, and red unless carried.
#[test]
fn a_totem_item_is_named_on_the_tools_line() {
    let Some(spells) = real_spells() else { return };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let mut none = no_objects();
    let holding = carrying(5107, &mut objs);
    let bare = empty_player();
    // South Seas Pirate Disguise needs item 5107.
    assert_eq!(spells.catalog.get(5264).expect("5264").totems[0], 5107);
    {
        let objects = none.get();
        let v = spell_tooltip_view(
            5264,
            &spells,
            &mut t.ctx_for(&objects, 0, None, Some(&bare)),
        )
        .expect("view");
        assert_eq!(v.totems, None);
    }
    t.items
        .insert_template(5107, Some(crate::items::test_template("Disguise Kit")));
    let objects = none.get();
    let v = spell_tooltip_view(
        5264,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&bare)),
    )
    .expect("view");
    assert_eq!(v.totems.as_deref(), Some("Tools: |cffff2020Disguise Kit|r"));
    let objects = objs.get();
    let v = spell_tooltip_view(
        5264,
        &spells,
        &mut t.ctx_for(&objects, 0, None, Some(&holding)),
    )
    .expect("view");
    assert_eq!(v.totems.as_deref(), Some("Tools: Disguise Kit"));
}

/// `ITEM_REQ_REPUTATION` from the spell's `MinFactionID` and `MinReputation` (`0x624ca9`).
#[test]
fn the_reputation_line_on_real_data() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let factions = benilla_formats::load_faction_catalog(&mut chain).expect("Faction.dbc");
    let spells = Spells::load(&mut chain).expect("the spell tables");
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    // Summon Goregek wants Frenzyheart Tribe (1104) at rank 3, Neutral.
    let d = spells.catalog.get(51186).expect("51186");
    assert_eq!((d.min_faction_id, d.min_reputation), (1104, 3));
    let slot = factions.faction_row(1104).expect("row").rep_index;
    let name = factions.faction_name(1104).expect("name").to_string();
    let standing = |wire: i32| {
        let mut rows = vec![(0u8, 0i32); slot as usize + 1];
        rows[slot as usize].1 = wire;
        benilla_session::net::Reputations(rows, Vec::new(), Default::default())
    };
    let mut line = |id, wire, female: bool| {
        let reps = standing(wire);
        let player = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_BYTES_0,
            u32::from(female) << 16,
        )]));
        let mut ctx = t.ctx_for(&objects, 0, None, Some(&player));
        ctx.factions = Some(&factions);
        ctx.reputations = Some(&reps);
        let v = spell_tooltip_view(id, &spells, &mut ctx).expect("view");
        (v.reputation, v.reputation_met)
    };
    let (text, met) = line(51186, -1, false);
    assert_eq!(text, Some(format!("Requires {name} - Neutral")));
    assert!(!met, "unfriendly is under the rank");
    assert!(line(51186, 0, false).1);
    assert_eq!(
        line(51186, 0, true).0,
        Some(format!("Requires {name} - Neutral"))
    );
    assert_eq!(line(133, 0, false), (None, true), "no faction named");
}

/// The red `ITEM_MIN_LEVEL` line of a passive or trade-skill opener (`0x62463f`, `0x624d97`).
#[test]
fn the_minimum_level_line_on_real_data() {
    let Some(spells) = real_spells() else { return };
    let mut t = TestCtx::new();
    let mut objs = no_objects();
    let objects = objs.get();
    let mut line = |id, level: u32, pet: Option<u32>| {
        let player = level_player(level);
        let pet = pet.map(|l| unit(l, 0));
        let mut ctx = t.ctx_for(&objects, 0, None, Some(&player));
        if pet.is_some() {
            ctx.caster = ViewCaster::Pet(pet.as_ref());
        }
        spell_tooltip_view(id, &spells, &mut ctx)
            .expect("view")
            .min_level
    };
    // Safe Fall (passive, level 40) and Beast Training (an opener, level 10).
    assert_eq!(line(1860, 39, None).as_deref(), Some("Requires Level 40"));
    assert_eq!(line(1860, 40, None), None);
    assert_eq!(line(5149, 9, None).as_deref(), Some("Requires Level 10"));
    // The pet view reads the pet's level.
    assert_eq!(
        line(1860, 80, Some(39)).as_deref(),
        Some("Requires Level 40")
    );
    assert_eq!(line(1860, 1, Some(40)), None);
    // A cast spell has none, whatever the level (Fireball is level 1, Charge 4), nor does a recipe.
    assert_eq!(line(100, 1, None), None);
    assert_eq!(line(7418, 1, None), None);
}
