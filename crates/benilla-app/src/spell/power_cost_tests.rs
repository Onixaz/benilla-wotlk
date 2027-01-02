//! The power cost (`0x8012f0`) and its per-second twin (`0x7ff100`) through the callers that read them: `GetSpellInfo`, the tooltip, the description tokens, the usable walks and the press.

use benilla_formats::{SkillLineCatalog, SpellDisplay};
use benilla_protocol::field::{
    player_visible_item_entry_field, FIELD_OBJECT_GUID, FIELD_OBJECT_TYPE,
    FIELD_PLAYER_SKILL_INFO_1_1, FIELD_UNIT_BASE_MANA, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_LEVEL,
    FIELD_UNIT_POWER1,
};
use benilla_protocol::messages::{
    ItemSpellEntry, ItemUseSpell, ACTION_KIND_ITEM, ACTION_KIND_MACRO, ACTION_KIND_SPELL,
    PET_ACT_ENABLED,
};
use benilla_ui::script::LiveState;
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;

use super::shapeshift_waiver_tests::{cast, refused, Rig, ASKED, ME, PET};
use super::{SpellModifiers, OP_COST};
use crate::frames::action::usable_cache::{Pass, UsableRun};
use crate::frames::action::ACTION_KIND_PET;
use crate::frames::lua_api::live::with_world_view;
use crate::frames::macros::MacroBoundSpells;
use crate::frames::spellbook::SkillLines;
use crate::items::Items;
use benilla_ui::frames::macros::run::BoundSpell;

/// The cast-failure reason a press short of power is refused with.
const NO_POWER: u8 = 0x4d;
/// The effect whose misc values name a totem call's bar slots.
const CAST_BUTTON: u32 = 97;
const TOTEM_BIT: u32 = 0x20;
/// The bar slot of the first totem (`0x8015b4`).
const FIRST: u8 = 0x84;
/// A spell family and the class mask bit its spells carry here.
const SHAMAN: u32 = 11;
const MASKED: u8 = 5;
const OTHER_PLAYER: u64 = 0x77;

/// A totem spell of `mana_cost`.
fn totem(mana_cost: u32) -> SpellDisplay {
    SpellDisplay {
        name: "Totem".into(),
        mana_cost,
        attributes_ex7: TOTEM_BIT,
        ..Default::default()
    }
}

/// A call of 10 mana whose effects are `(effect, first, count)`.
fn call(effects: [(u32, i32, i32); 3]) -> SpellDisplay {
    SpellDisplay {
        id: ASKED,
        name: "Call".into(),
        mana_cost: 10,
        effects: effects.map(|e| e.0),
        effect_misc_value: effects.map(|e| e.1),
        effect_misc_value_b: effects.map(|e| e.2),
        ..Default::default()
    }
}

/// A call of 10 mana naming `count` slots from `first` by its first effect.
fn one(first: i32, count: i32) -> SpellDisplay {
    call([(CAST_BUTTON, first, count), (0, 0, 0), (0, 0, 0)])
}

struct Bar(Rig);

impl Bar {
    /// Our player with `asked` and `rows` as the spell table.
    fn new(asked: SpellDisplay, rows: Vec<(u32, SpellDisplay)>) -> Self {
        let mut all = vec![(ASKED, asked)];
        all.extend(rows);
        for (id, row) in &mut all {
            row.id = *id;
        }
        let mut rig = Rig::new(all, 0);
        rig.app
            .init_resource::<MacroBoundSpells>()
            .init_resource::<crate::frames::pet::PetBar>();
        let mut bar = Self(rig);
        bar.me(&[]);
        bar
    }

    /// Our descriptor: 1000 mana at level 80, and `fields` over it.
    fn me(&mut self, fields: &[(u16, u32)]) {
        let mut all = vec![
            (FIELD_OBJECT_GUID, ME as u32),
            (FIELD_UNIT_LEVEL, 80),
            (FIELD_UNIT_POWER1, 1000),
        ];
        all.extend_from_slice(fields);
        let me = self.0.me;
        self.0.stream(ME, me, &all);
        self.0
            .app
            .world_mut()
            .entity_mut(me)
            .insert(Transform::default());
    }

    fn mana(&mut self, mana: u32) {
        self.me(&[(FIELD_UNIT_POWER1, mana)]);
    }

    /// Another streamed unit of `object_type`.
    fn unit(&mut self, guid: u64, object_type: u32, fields: &[(u16, u32)]) {
        let entity = self.0.app.world_mut().spawn(Transform::default()).id();
        let mut all = vec![
            (FIELD_OBJECT_GUID, guid as u32),
            (FIELD_OBJECT_GUID + 1, (guid >> 32) as u32),
            (FIELD_OBJECT_TYPE, object_type),
        ];
        all.extend_from_slice(fields);
        self.0.stream(guid, entity, &all);
    }

    /// Our pet, an ordinary unit, with its bar up.
    fn pet(&mut self, fields: &[(u16, u32)]) {
        self.unit(PET, 0x9, fields);
        self.pet_bar(&[]);
    }

    /// The pet bar's words from its first slot.
    fn pet_bar(&mut self, words: &[u32]) {
        let mut bar = crate::frames::pet::PetBar::default();
        bar.spells.pet_guid = PET;
        for (cell, &word) in bar.spells.bar.iter_mut().zip(words) {
            *cell = benilla_protocol::messages::PetActionEntry::from(word);
        }
        self.0.app.insert_resource(bar);
    }

    /// Bar `slot` written through the bar's own writer; a zero `id` clears it.
    fn put(&mut self, slot: u8, kind: u8, id: u32) -> &mut Self {
        let packed = u32::from(kind) << 24 | id;
        crate::frames::action::slots::write(self.0.app.world_mut(), slot, packed);
        self
    }

    /// The totem bar's slot `i` holding `spell`.
    fn totem(&mut self, i: u8, spell: u32) -> &mut Self {
        self.put(FIRST + i, ACTION_KIND_SPELL, spell)
    }

    /// Macro `id` bound to `bound`.
    fn bind(&mut self, id: u32, bound: BoundSpell) -> &mut Self {
        let world = self.0.app.world_mut();
        world.resource_mut::<MacroBoundSpells>().0.insert(id, bound);
        self
    }

    /// An item whose use casts `spell`, cached.
    fn item(&mut self, id: u32, spell: u32) -> &mut Self {
        let mut t = crate::items::test_template("Idol");
        t.use_spell = Some(ItemUseSpell {
            spell_id: spell,
            cooldown_ms: 0,
            category: 0,
            category_cooldown_ms: 0,
        });
        self.items().insert_template(id, Some(t));
        self
    }

    fn items(&mut self) -> Mut<'_, Items> {
        self.0.app.world_mut().resource_mut::<Items>()
    }

    /// `spell`'s skill line, for each of `lines`.
    fn skills(&mut self, lines: &[(u32, u32)]) {
        self.0.app.insert_resource(SkillLines {
            catalog: std::sync::Arc::new(SkillLineCatalog::from_spell_lines(lines.to_vec())),
        });
    }

    /// Our class's spell cost modifiers for the [`MASKED`] spells.
    fn cost_mods(&mut self, flat: i32, pct: i32) {
        let mut mods = self.0.app.world_mut().resource_mut::<SpellModifiers>();
        mods.set_class_family(SHAMAN);
        mods.set(true, MASKED, OP_COST, flat);
        mods.set(false, MASKED, OP_COST, pct);
    }

    fn view<R>(&mut self, f: impl FnOnce(&mut crate::frames::lua_api::live::LiveView) -> R) -> R {
        with_world_view(self.0.app.world_mut(), f)
    }

    /// `GetSpellInfo`'s cost and funnel flag for `spell`, ours or the pet's.
    fn info_of(&mut self, spell: u32, pet: bool) -> (i64, bool) {
        let mut info = None;
        self.view(|l| l.with_spell_source(&mut |s| info = s.spell_info(spell, pet)));
        let info = info.expect("a spell row");
        (info.cost, info.funnel)
    }

    fn info(&mut self, pet: bool) -> (i64, bool) {
        self.info_of(ASKED, pet)
    }

    fn cost(&mut self) -> i64 {
        self.info(false).0
    }

    /// The tooltip's cost cell, ours, the pet's or the inspect target's.
    fn cell(&mut self, pet: bool, inspect: bool) -> Option<String> {
        let get = |key: &str| {
            let text = match key {
                "MANA_COST" => "%d Mana",
                "MANA_COST_PER_TIME" => "%d Mana, plus %d per sec",
                _ => return None,
            };
            Some(text.to_owned())
        };
        self.view(|l| l.spell_tooltip(ASKED, pet, inspect, &get))
            .expect("the view")
            .cost
    }

    /// The usable walk of the call (`0x541680`): usable, and short of power.
    fn usable(&mut self, pet: bool) -> (bool, bool) {
        use crate::frames::spell_info::CallReads;
        self.view(|l| l.spell_usable(ASKED, pet))
            .expect("the walk's inputs")
    }

    /// `pass` over the bar's usable bytes, then the bytes of the 1-based `action`.
    fn action_usable(&mut self, pass: Pass, action: u32) -> (bool, bool) {
        let world = self.0.app.world_mut();
        if world
            .get_non_send_resource::<benilla_ui::script::UiScript>()
            .is_none()
        {
            world.insert_non_send_resource(benilla_ui::script::UiScript::new().expect("a VM"));
        }
        world
            .run_system_once(
                move |mut run: UsableRun, mut script: NonSendMut<benilla_ui::script::UiScript>| {
                    run.fire(&mut script, pass);
                },
            )
            .expect("the pass runs");
        self.view(|l| l.action_usable(action)).expect("the cache")
    }
}

/// A player's skill slot `i`: `line` at `value`.
fn skill(i: u16, line: u32, value: u32) -> [(u16, u32); 2] {
    let at = FIELD_PLAYER_SKILL_INFO_1_1 + 3 * i;
    [(at, line), (at + 1, value | 450 << 16)]
}

/// A spell of [`SHAMAN`] the cost modifiers of [`Bar::cost_mods`] name.
fn masked(d: SpellDisplay) -> SpellDisplay {
    SpellDisplay {
        spell_family: SHAMAN,
        spell_family_flags: 1 << MASKED,
        ..d
    }
}

/// A call costs its own mana and each totem's in the slots it names, `0x84` on (`0x8015b4`), for every reader, and a totem swapped or cleared shows in the next read of each.
#[test]
fn a_call_costs_the_totems_in_its_own_bar_slots_for_every_reader() {
    let rows = vec![
        (1, totem(30)),
        (2, totem(20)),
        (3, totem(60)),
        (4, totem(500)),
    ];
    let mut bar = Bar::new(one(4, 2), rows);
    // The slots either side of the named two hold totems of other calls.
    bar.totem(3, 4).totem(4, 1).totem(5, 2).totem(6, 4);
    bar.put(0, ACTION_KIND_SPELL, ASKED);
    let assert_cost = |bar: &mut Bar, cost: u32, why: &str| {
        assert_eq!(bar.info(false), (i64::from(cost), false), "{why}: info");
        let text = format!("{cost} Mana");
        assert_eq!(bar.cell(false, false), Some(text), "{why}: the tooltip");
        bar.mana(cost);
        assert_eq!(bar.usable(false), (true, false), "{why}: paid");
        assert_eq!(bar.action_usable(Pass::Full, 1), (true, false), "{why}");
        assert_eq!(bar.0.press(ASKED, false), cast(), "{why}: pressed");
        bar.mana(cost - 1);
        assert_eq!(bar.usable(false), (false, true), "{why}: one short");
        assert_eq!(bar.action_usable(Pass::Full, 1), (false, true), "{why}");
        assert_eq!(bar.0.press(ASKED, false), refused(NO_POWER), "{why}");
    };
    assert_cost(&mut bar, 60, "10 + 30 + 20");
    bar.totem(5, 3);
    assert_cost(&mut bar, 100, "the second totem swapped");
    bar.put(FIRST + 4, ACTION_KIND_SPELL, 0);
    assert_cost(&mut bar, 70, "the first cleared");
}

/// The bar's power pass (`0x5a8d30`) tests the summed cost when our mana moves.
#[test]
fn the_power_pass_greys_a_call_short_of_its_totems() {
    let mut bar = Bar::new(one(0, 1), vec![(1, totem(30))]);
    bar.totem(0, 1).put(0, ACTION_KIND_SPELL, ASKED);
    assert_eq!(bar.action_usable(Pass::Full, 1), (true, false));
    bar.mana(39);
    assert!(bar.action_usable(Pass::Power, 1).1, "39 mana, 40 to pay");
    bar.mana(40);
    assert!(!bar.action_usable(Pass::Power, 1).1, "40 mana");
}

/// Only a player sums the bar (`0x801553`): the pet's cast of the same spell pays its own cost.
#[test]
fn a_pet_s_call_costs_no_totems() {
    let mut bar = Bar::new(one(0, 1), vec![(1, totem(30))]);
    bar.totem(0, 1);
    bar.pet(&[(FIELD_UNIT_LEVEL, 80), (FIELD_UNIT_POWER1, 10)]);
    assert_eq!(bar.info(true), (10, false));
    assert_eq!(bar.cell(true, false).as_deref(), Some("10 Mana"));
    assert_eq!(bar.usable(true), (true, false), "the pet's 10 mana pays");
    assert_eq!(bar.info(false), (40, false), "the player's own");
}

/// The gate asks for a player object (`0x801553`), not the active one: another player in the pet slot sums our bar, at rank 0 (`0x6dc1e9`).
#[test]
fn a_pet_that_is_a_player_object_s_call_sums_our_bar_in_its_slot_walk() {
    let asked = SpellDisplay {
        effects: [CAST_BUTTON, 0, 0],
        effect_misc_value: [0, 0, 0],
        effect_misc_value_b: [1, 0, 0],
        ..per_level(0)
    };
    let mut bar = Bar::new(asked, vec![(1, totem(30))]);
    bar.skills(&[(ASKED, 374)]);
    bar.me(&skill(0, 374, 200));
    bar.totem(0, 1);
    let word = ASKED | (u32::from(PET_ACT_ENABLED) << 24);
    let pet = |bar: &mut Bar, mana: u32| {
        bar.unit(
            PET,
            0x19,
            &[
                (FIELD_UNIT_CHARMEDBY, ME as u32),
                (FIELD_UNIT_CHARMEDBY + 1, 0),
                (FIELD_UNIT_LEVEL, 80),
                (FIELD_UNIT_POWER1, mana),
            ],
        );
        bar.pet_bar(&[word]);
    };
    let slot_usable = |bar: &mut Bar, mana: u32| {
        pet(bar, mana);
        bar.view(|l| l.pet_action(0, std::time::Instant::now(), 0.0))
            .expect("the pet bar")
            .slot_usable
    };
    // Rank 0 at the pet's 80: 100 + 3 * (0 - 10) = 70, plus the 30 totem.
    pet(&mut bar, 100);
    assert_eq!(bar.info(true), (100, false), "GetSpellInfo");
    assert_eq!(
        bar.cell(true, false).as_deref(),
        Some("100 Mana"),
        "the tooltip"
    );
    assert!(!slot_usable(&mut bar, 99), "70 + 30 to pay, 99 to pay it");
    assert!(slot_usable(&mut bar, 100));
}

/// Each effect is tested on its own (`0x801580`): another effect's misc values name no slot, and the cast-button effect counts in any of the three places (`0x80155f`).
#[test]
fn only_a_cast_button_effect_names_slots_in_whichever_place() {
    let rows = || vec![(1, totem(1)), (2, totem(2)), (3, totem(4))];
    for place in 0..3usize {
        let mut effects = [(2, 0, 1), (6, 1, 1), (96, 2, 1)];
        effects[place].0 = CAST_BUTTON;
        let mut bar = Bar::new(call(effects), rows());
        bar.totem(0, 1).totem(1, 2).totem(2, 3);
        assert_eq!(bar.cost(), 10 + (1 << place), "effect {place}");
    }
    let mut bar = Bar::new(call([(2, 0, 1), (6, 1, 1), (96, 2, 1)]), rows());
    bar.totem(0, 1).totem(1, 2).totem(2, 3);
    assert_eq!(bar.cost(), 10, "no cast-button effect");
}

/// The slots an effect may name: first below 12 (`0x80158f`) and first plus count at most 12 (`0x8015a1`), both unsigned, and a count above 0 (`0x8015ac`).
#[test]
fn an_effect_outside_the_twelve_totem_slots_names_none() {
    for (first, count, sum) in [
        (0, 12, 0xfff),
        (11, 1, 0x800),
        (8, 4, 0xf00),
        (8, 5, 0),
        (11, 2, 0),
        (12, 1, 0),
        (12, 0, 0),
        (0, 13, 0),
        (3, 0, 0),
        // Sums that wrap to a small number pass the second test, so the others must refuse them.
        (-1, 2, 0),
        (-2, 3, 0),
        (6, -3, 0),
        (2, i32::MIN, 0),
    ] {
        // Totem `i` costs `1 << i`, and the slots past either end would cost far more.
        let mut rows: Vec<_> = (0..12).map(|i| (i + 1, totem(1 << i))).collect();
        rows.push((50, totem(100_000)));
        let mut bar = Bar::new(one(first, count), rows);
        for i in 0..12 {
            bar.totem(i, u32::from(i) + 1);
        }
        for slot in [FIRST - 2, FIRST - 1] {
            bar.put(slot, ACTION_KIND_SPELL, 50);
        }
        assert_eq!(bar.cost(), 10 + sum, "first {first}, count {count}");
    }
}

/// A slot counts only with a spell (`0x8015c6`) under the high nibble (`0x8015ca`) whose row is there (`0x8015ef`) with the totem bit (`0x8015f3`), and the walk goes on past one that does not.
#[test]
fn a_slot_without_a_totem_is_passed_over() {
    const LATER: u32 = 2;
    const PLAIN: u32 = 3;
    const WIDE: u32 = 0x1000_0000;
    let rows = || {
        let plain = SpellDisplay {
            attributes_ex7: !TOTEM_BIT,
            ..totem(200)
        };
        // Rows a missing test would find: id 0, an unresolved macro's -1 and a high nibble.
        let traps = [0, WIDE, u32::MAX].map(|id| (id, totem(1000)));
        let mut rows = vec![(LATER, totem(7)), (PLAIN, plain)];
        rows.extend(traps);
        rows
    };
    let mut bar = Bar::new(one(0, 2), rows());
    bar.totem(1, LATER);
    assert_eq!(bar.cost(), 17, "an empty first slot");
    bar.totem(0, PLAIN);
    assert_eq!(bar.cost(), 17, "a spell without the totem bit");
    bar.totem(0, 999);
    assert_eq!(bar.cost(), 17, "no row");
    bar.bind(5, BoundSpell::Unresolved)
        .bind(6, BoundSpell::None);
    bar.bind(7, BoundSpell::Spell(WIDE));
    for (id, why) in [
        (5, "unresolved"),
        (6, "no spell"),
        (7, "a high nibble"),
        (8, "gone"),
    ] {
        bar.put(FIRST, ACTION_KIND_MACRO, id);
        assert_eq!(bar.cost(), 17, "a macro: {why}");
    }
    bar.put(FIRST, ACTION_KIND_ITEM, 40);
    assert_eq!(bar.cost(), 17, "an item not cached");
}

/// The slot is read through the bar's own resolve (`0x5a8c30`): a macro's spell or item, an item's use spell and a pet word's spell count as a spell word does.
#[test]
fn a_totem_behind_a_macro_an_item_or_a_pet_word_counts() {
    let mut bar = Bar::new(one(0, 1), vec![(1, totem(30))]);
    bar.item(40, 1)
        .bind(5, BoundSpell::Spell(1))
        .bind(6, BoundSpell::PetSpell(1))
        .bind(7, BoundSpell::Item(40));
    for (kind, id, why) in [
        (ACTION_KIND_MACRO, 5, "a macro's spell"),
        (ACTION_KIND_MACRO, 6, "a macro's pet spell"),
        (ACTION_KIND_MACRO, 7, "a macro's item"),
        (ACTION_KIND_ITEM, 40, "an item"),
    ] {
        bar.put(FIRST, kind, id);
        assert_eq!(bar.cost(), 40, "{why}");
    }
    // Pet words: kind 1 and 8 to 17 hold a spell, an order (7) none (`0x5a8133`-`0x5a8144`).
    bar.pet(&[]);
    bar.put(FIRST, ACTION_KIND_PET, 2);
    for (word, cost, why) in [
        (1 << 24 | 1, 40, "a spell"),
        (0xc1 << 24 | 1, 40, "a spell under its autocast bits"),
        (17 << 24 | 1, 40, "the last spell kind"),
        (7 << 24 | 1, 10, "an order"),
        (0, 10, "an empty word"),
    ] {
        bar.pet_bar(&[0, 0, word]);
        assert_eq!(bar.cost(), cost, "a pet word: {why}");
    }
    bar.pet_bar(&[0, 0, 1 << 24 | 1]);
    bar.put(FIRST, ACTION_KIND_PET, 10);
    assert_eq!(bar.cost(), 10, "past the ten pet words (`0x5a811b`)");
    bar.put(FIRST, ACTION_KIND_PET, 2);
    assert_eq!(bar.cost(), 40, "the pet's third word again");
    let world = bar.0.app.world_mut();
    world
        .resource_mut::<crate::frames::pet::PetBar>()
        .spells
        .pet_guid = 0;
    assert_eq!(bar.cost(), 10, "the words without a pet (`0x5a8117`)");
}

/// The three effects add up (`0x801628`-`0x801632`), and nothing tells a slot named twice or a totem held twice from two totems.
#[test]
fn every_effect_adds_its_slots_even_the_same_ones_again() {
    let effects = [
        (CAST_BUTTON, 0, 2),
        (CAST_BUTTON, 1, 2),
        (CAST_BUTTON, 1, 1),
    ];
    let mut bar = Bar::new(call(effects), vec![(1, totem(100)), (2, totem(1000))]);
    bar.totem(0, 1).totem(1, 2).totem(2, 1);
    assert_eq!(bar.cost(), 10 + (100 + 1000) + (1000 + 100) + 1000);
}

/// A totem's part is the whole cost again on the same caster (`0x801607`): its own base-mana percentage, per-level term at its own rank and cost modifiers, none of them the call's; and the sum joins after the call's own modifiers (`0x80160f`).
#[test]
fn a_totem_pays_its_own_cost_and_the_call_s_modifiers_miss_it() {
    let scaled = || SpellDisplay {
        mana_cost_pct: 10,
        mana_cost_per_level: 2,
        base_level: 5,
        ..totem(100)
    };
    let mut bar = Bar::new(one(0, 2), vec![(1, masked(scaled())), (2, totem(40))]);
    bar.skills(&[(1, 374)]);
    let mut fields = vec![(FIELD_UNIT_BASE_MANA, 2000)];
    fields.extend(skill(0, 374, 125));
    bar.me(&fields);
    bar.totem(0, 1).totem(1, 2);
    // 100 + 2000 / 10 + 2 * (125 / 5 - 5) = 340.
    assert_eq!(bar.cost(), 10 + 340 + 40);
    bar.cost_mods(-40, -50);
    assert_eq!(bar.cost(), 10 + 150 + 40, "(340 - 40) halved");

    // The modifiers naming the call alone scale its 10 and leave the totems.
    let mut bar = Bar::new(masked(one(0, 2)), vec![(1, scaled()), (2, totem(40))]);
    bar.skills(&[(1, 374)]);
    bar.me(&fields);
    bar.totem(0, 1).totem(1, 2);
    bar.cost_mods(10, -50);
    assert_eq!(bar.cost(), 10 + 340 + 40, "(10 + 10) halved, then the sum");
}

/// The call's total is clamped at 0 last (`0x801638`), so its own cost below 0 eats into the sum; a totem's cost is clamped in its own run, so one below 0 takes nothing away.
#[test]
fn the_clamp_at_zero_ends_each_cost_after_its_sum() {
    let mut bar = Bar::new(masked(one(0, 2)), vec![(1, totem(30)), (2, totem(50))]);
    bar.totem(0, 1).totem(1, 2);
    bar.cost_mods(-40, 0);
    assert_eq!(bar.cost(), 50, "-30 + 30 + 50");
    bar.cost_mods(-90, 0);
    assert_eq!(bar.cost(), 0, "-80 + 30 + 50 is 0");
    bar.cost_mods(-95, 0);
    assert_eq!(bar.cost(), 0, "-85 + 30 + 50 is under 0");

    let mut bar = Bar::new(one(0, 2), vec![(1, masked(totem(30))), (2, totem(50))]);
    bar.totem(0, 1).totem(1, 2);
    bar.cost_mods(-40, 0);
    assert_eq!(bar.cost(), 60, "the first totem's -10 counts 0");
}

/// A totem slot holding another call sums that call's own slots, as the cost runs whole (`0x801607`).
#[test]
fn a_call_in_a_totem_slot_brings_its_own_totems() {
    let inner = SpellDisplay {
        attributes_ex7: TOTEM_BIT,
        mana_cost: 5,
        ..one(4, 2)
    };
    let mut bar = Bar::new(one(0, 1), vec![(1, inner), (2, totem(20)), (3, totem(70))]);
    bar.totem(0, 1).totem(4, 2).totem(5, 3);
    assert_eq!(bar.cost(), 10 + (5 + 20 + 70));
}

/// A spell of 100 mana, 3 more a level past 10.
fn per_level(max_level: u32) -> SpellDisplay {
    SpellDisplay {
        name: "Ranked".into(),
        mana_cost: 100,
        mana_cost_per_level: 3,
        base_level: 10,
        max_level,
        ..Default::default()
    }
}

/// The player's per-level term counts the spell's skill over five (`0x801319`-`0x801334`), capped at `maxLevel` (`0x6dc3b6`), for every reader; our level 80 plays no part.
#[test]
fn the_per_level_cost_follows_the_spell_s_skill_for_every_reader() {
    for (max_level, value, cost) in [
        (0, 149, 157),
        (20, 149, 130),
        (40, 149, 157),
        // No skill slot of the line: rank 0, below the base level.
        (0, 0, 70),
    ] {
        let why = format!("maxLevel {max_level}, skill {value}");
        let mut bar = Bar::new(per_level(max_level), vec![]);
        bar.skills(&[(ASKED, 374)]);
        let with = |mana: u32| {
            let mut fields = vec![(FIELD_UNIT_POWER1, mana)];
            if value != 0 {
                fields.extend(skill(3, 374, value));
            }
            fields
        };
        bar.put(0, ACTION_KIND_SPELL, ASKED);
        bar.me(&with(cost));
        assert_eq!(bar.cost(), i64::from(cost), "{why}");
        let text = format!("{cost} Mana");
        assert_eq!(bar.cell(false, false), Some(text), "{why}");
        assert_eq!(bar.usable(false), (true, false), "{why}");
        assert_eq!(bar.action_usable(Pass::Full, 1), (true, false), "{why}");
        assert_eq!(bar.0.press(ASKED, false), cast(), "{why}");
        bar.me(&with(cost - 1));
        assert_eq!(bar.usable(false), (false, true), "{why}: one short");
        assert_eq!(bar.action_usable(Pass::Full, 1), (false, true), "{why}");
        assert_eq!(bar.0.press(ASKED, false), refused(NO_POWER), "{why}");
    }
}

/// A weapon spell's per-level term counts the worn weapon's skill, its own line with the weapon off (`0x6dc34f` -> `0x6d4920`), in `GetSpellInfo` and the tooltip.
#[test]
fn the_per_level_cost_of_a_weapon_spell_follows_the_worn_weapon_s_skill() {
    const PROFICIENCY: u32 = 1;
    const STAFF: u32 = 500;
    const STAVES: u32 = 10;
    let strike = SpellDisplay {
        equipped_item_class: 2,
        equipped_item_subclass_mask: 1 << STAVES,
        ..per_level(0)
    };
    let proficiency = SpellDisplay {
        attributes: 0x40,
        equipped_item_class: 2,
        equipped_item_subclass_mask: 1 << STAVES,
        ..Default::default()
    };
    let mut bar = Bar::new(strike, vec![(PROFICIENCY, proficiency)]);
    bar.skills(&[(ASKED, 26), (PROFICIENCY, 136)]);
    let mut staff = crate::items::test_template("Staff");
    staff.class = 2;
    staff.subclass = STAVES;
    bar.items().insert_template(STAFF, Some(staff));
    for (worn, cost) in [(STAFF, 250), (0, 130)] {
        let mut fields = vec![(player_visible_item_entry_field(15), worn)];
        fields.extend(skill(0, 26, 100));
        fields.extend(skill(1, 136, 300));
        bar.me(&fields);
        assert_eq!(bar.cost(), cost, "worn {worn}");
        let text = format!("{cost} Mana");
        assert_eq!(bar.cell(false, false), Some(text), "worn {worn}");
    }
}

/// A pet's per-level term counts its own level capped at `maxLevel` (`0x71aa70`), neither our level nor our skill, in its `GetSpellInfo`, tooltip, usable walk and press.
#[test]
fn the_pet_s_per_level_cost_follows_the_pet_s_level() {
    for (max_level, cost) in [(0, 190), (25, 145)] {
        let mut bar = Bar::new(per_level(max_level), vec![]);
        bar.skills(&[(ASKED, 374)]);
        bar.me(&skill(0, 374, 60));
        bar.pet(&[(FIELD_UNIT_LEVEL, 40), (FIELD_UNIT_POWER1, cost)]);
        let text = format!("{cost} Mana");
        assert_eq!(bar.info(true), (i64::from(cost), false));
        assert_eq!(bar.cell(true, false), Some(text));
        assert_eq!(bar.usable(true), (true, false), "the pet pays {cost}");
        assert_eq!(bar.0.press(ASKED, true), cast());
        bar.unit(
            PET,
            0x9,
            &[(FIELD_UNIT_LEVEL, 40), (FIELD_UNIT_POWER1, cost - 1)],
        );
        assert_eq!(bar.usable(true), (false, true), "the pet is one short");
        assert_eq!(bar.0.press(ASKED, true), refused(NO_POWER));
    }
}

/// An inspected player's call sums our bar, as the branch asks only for a player (`0x801553`) and reads the one bar there is, each totem at that player's rank, which is 0 but for our own object (`0x6dc1e9`).
#[test]
fn an_inspected_player_s_call_sums_our_bar_at_rank_zero() {
    let ranked = SpellDisplay {
        attributes_ex7: TOTEM_BIT,
        ..per_level(0)
    };
    let mut bar = Bar::new(one(0, 1), vec![(1, ranked)]);
    bar.skills(&[(1, 374)]);
    bar.me(&skill(0, 374, 200));
    bar.totem(0, 1);
    bar.unit(OTHER_PLAYER, 0x19, &[(FIELD_UNIT_LEVEL, 80)]);
    bar.0
        .app
        .init_resource::<crate::frames::inspect::InspectGuid>();
    let inspect = |bar: &mut Bar, guid: u64| {
        let world = bar.0.app.world_mut();
        world
            .resource_mut::<crate::frames::inspect::InspectGuid>()
            .set(guid);
        bar.cell(false, true)
    };
    assert_eq!(
        inspect(&mut bar, OTHER_PLAYER).as_deref(),
        Some("80 Mana"),
        "10 + 100 - 30"
    );
    assert_eq!(
        inspect(&mut bar, ME).as_deref(),
        Some("200 Mana"),
        "10 + 100 + 90"
    );
}

/// A drain of 20 a second, 4 more a level past 10, that reads its two costs in its description.
fn drain(max_level: u32) -> SpellDisplay {
    SpellDisplay {
        name: "Drain".into(),
        description: Some("$c then $p".into()),
        mana_cost: 50,
        mana_per_second: 20,
        mana_per_second_per_level: 4,
        base_level: 10,
        max_level,
        ..Default::default()
    }
}

/// The per-second cost (`0x7ff100`) adds its level column at the spell's rank over five, then op 14's percentage without its flat part (`0x7ff15d`-`0x7ff174`), the same in `GetSpellInfo`, the tooltip's cell and the description.
#[test]
fn the_per_second_cost_follows_the_rank_and_the_cost_percentage() {
    for (max_level, pct, flat_cost, per_second) in [
        (0, 0, 57, 80),
        (15, 0, 57, 40),
        // 80 * 67 / 100 is 53.6, and the flat 57 * 67 / 100 is 38.19: both drop the fraction.
        (0, -33, 38, 53),
    ] {
        let why = format!("maxLevel {max_level}, {pct}%");
        let mut bar = Bar::new(masked(drain(max_level)), vec![]);
        bar.skills(&[(ASKED, 355)]);
        bar.me(&skill(0, 355, 125));
        bar.cost_mods(7, pct);
        assert_eq!(bar.info(false), (per_second, true), "{why}");
        let cell = format!("{flat_cost} Mana, plus {per_second} per sec");
        assert_eq!(bar.cell(false, false), Some(cell), "{why}");
        let text = bar
            .view(|l| l.spell_tooltip(ASKED, false, false, &|_| None))
            .expect("the view")
            .description;
        assert_eq!(text, format!("{flat_cost} then {per_second}"), "{why}");
    }
}

/// A per-second cost its level term brings to 0 or below is no funnel: the percentage leaves it (`0x7ff144`), `GetSpellInfo` answers the flat cost and the tooltip's cell names no second part.
#[test]
fn a_per_second_cost_at_or_below_zero_shows_the_flat_cost() {
    for value in [25, 10] {
        let mut bar = Bar::new(masked(drain(0)), vec![]);
        bar.skills(&[(ASKED, 355)]);
        bar.me(&skill(0, 355, value));
        bar.cost_mods(0, -50);
        assert_eq!(bar.info(false), (25, false), "skill {value}");
        assert_eq!(bar.cell(false, false).as_deref(), Some("25 Mana"));
        let text = bar
            .view(|l| l.spell_tooltip(ASKED, false, false, &|_| None))
            .expect("the view")
            .description;
        // 20 + 4 * (rank - 10): 0 at rank 5, -12 at rank 2, never halved.
        let raw = 20 + 4 * (i64::from(value) / 5 - 10);
        assert_eq!(text, format!("25 then {raw}"), "skill {value}");
    }
}

/// The pet's per-second cost counts the pet's level (`0x71aa70`) in both readers.
#[test]
fn the_pet_s_per_second_cost_follows_the_pet_s_level() {
    let mut bar = Bar::new(drain(0), vec![]);
    bar.skills(&[(ASKED, 355)]);
    bar.me(&skill(0, 355, 300));
    bar.pet(&[(FIELD_UNIT_LEVEL, 40)]);
    assert_eq!(bar.info(true), (140, true));
    assert_eq!(
        bar.cell(true, false).as_deref(),
        Some("50 Mana, plus 140 per sec")
    );
}

/// With no caster unit the per-second cost is 0 (`0x7ff107`).
#[test]
fn a_per_second_cost_without_a_caster_is_no_funnel() {
    // No level column, so a caster at rank 0 would pay the 20 a second.
    let flat = || SpellDisplay {
        mana_per_second_per_level: 0,
        ..drain(0)
    };
    let mut bar = Bar::new(flat(), vec![]);
    assert_eq!(bar.info(false), (20, true), "ours");
    bar.0
        .app
        .insert_resource(benilla_session::net::SelfGuid(None));
    assert!(!bar.info(false).1, "no player object");
    let mut bar = Bar::new(flat(), vec![]);
    assert!(!bar.info(true).1, "no pet");
    assert_eq!(bar.cell(true, false), None, "no pet, no cost at all");
}

/// A call whose text reads both costs, each with its own level term.
fn told() -> SpellDisplay {
    SpellDisplay {
        description: Some("$c then $p".into()),
        mana_cost_per_level: 1,
        mana_per_second: 20,
        mana_per_second_per_level: 4,
        ..one(0, 1)
    }
}

/// The call of [`told`] with a 30-mana totem, its skill at rank 25: 10 + 25 + 30, then 20 + 100.
fn told_bar() -> Bar {
    let mut bar = Bar::new(told(), vec![(1, totem(30))]);
    bar.skills(&[(ASKED, 374)]);
    bar.me(&skill(0, 374, 125));
    bar.totem(0, 1);
    bar
}
const TOLD: &str = "65 then 120";

/// The `$`-token costs (`0x57a662`, `0x57a6e4`) in an item's use line sum the bar at the spell's rank.
#[test]
fn an_item_s_use_text_reads_the_summed_cost() {
    let mut bar = told_bar();
    let mut t = crate::items::test_template("Idol");
    t.spells = vec![ItemSpellEntry {
        index: 0,
        spell_id: ASKED,
        trigger: 0,
        charges: 0,
        cooldown_ms: 0,
        category: 0,
        category_cooldown_ms: 0,
    }];
    bar.items().insert_template(40, Some(t));
    let record = bar
        .view(|l| l.item_record(40, Some(&|_| None)))
        .flatten()
        .expect("the record");
    let lines: Vec<_> = record
        .spell_lines
        .iter()
        .map(|l| (l.trigger, l.spell, l.text.as_str()))
        .collect();
    assert_eq!(lines, [(0, ASKED, TOLD)]);
}

/// The same tokens in a trainer service's description (`0x5959d0`).
#[test]
fn a_trainer_s_description_reads_the_summed_cost() {
    let mut bar = told_bar();
    let services = vec![benilla_protocol::messages::TrainerSpell {
        spell: ASKED,
        state: 0,
        cost: 0,
        talent_cost: 0,
        profession_cost: 0,
        req_level: 0,
        req_skill: 0,
        req_skill_value: 0,
        req_spells: [0; 3],
    }];
    bar.0
        .app
        .insert_resource(crate::frames::trainer::TrainerOpen {
            services,
            ..Default::default()
        });
    let text = bar.view(|l| l.trainer_description(0, &|_| None)).flatten();
    assert_eq!(text.as_deref(), Some(TOLD));
}

/// The same tokens in a recipe's description.
#[test]
fn a_recipe_s_description_reads_the_summed_cost() {
    let mut bar = told_bar();
    let text = bar.view(|l| l.trade_skill_description(ASKED, &|_| None));
    assert_eq!(text.as_deref(), Some(TOLD));
}

/// The same tokens in an item set's bonus line.
#[test]
fn an_item_set_s_bonus_text_reads_the_summed_cost() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let sets = benilla_formats::load_item_sets(&mut chain).expect("ItemSet.dbc");
    let (set, bonus) = (1..2000)
        .find_map(|id| Some((id, sets.set(id)?.bonuses.first()?.1)))
        .expect("a set with a bonus");
    // The bonus spell's row is ours, a call that tells its costs.
    let mut bar = Bar::new(told(), vec![(bonus, told()), (1_000_001, totem(30))]);
    bar.skills(&[(bonus, 374)]);
    bar.me(&skill(0, 374, 125));
    bar.totem(0, 1_000_001);
    bar.0
        .app
        .insert_resource(crate::frames::items::ItemSets(sets))
        .init_resource::<crate::items::item_names::ItemNames>();
    let view = bar.view(|l| l.item_set(set, &|_| None)).expect("the set");
    assert_eq!(view.bonuses[0].1, TOLD);
}

/// The shipped calls of the shaman: each sums the four slots its own page of the totem bar holds.
#[test]
fn the_shipped_totem_calls_cost_their_own_page_of_totems() {
    let Some(spells) = crate::frames::action::real_spells() else {
        return;
    };
    // Stoneskin, Searing, Healing Stream and Windfury, each one element.
    const TOTEMS: [u32; 4] = [8071, 3599, 5394, 8512];
    let cost_of = |bar: &mut Bar, id: u32| bar.info_of(id, false).0;
    let mut rig = Rig::with_spells(spells, 0);
    rig.app.init_resource::<MacroBoundSpells>();
    let mut bar = Bar(rig);
    bar.me(&[(FIELD_UNIT_BASE_MANA, 4396)]);
    let each = TOTEMS.map(|id| cost_of(&mut bar, id));
    assert!(each.iter().all(|&c| c > 0), "{each:?}");
    // One more totem a page, so no two pages cost the same.
    for (page, call) in [66842, 66843, 66844].into_iter().enumerate() {
        let alone = cost_of(&mut bar, call);
        for (i, &id) in TOTEMS.iter().enumerate().take(page + 2) {
            bar.totem((page * 4 + i) as u8, id);
        }
        let sum: i64 = each.iter().take(page + 2).sum();
        assert_eq!(cost_of(&mut bar, call), alone + sum, "call {call}");
    }
}
