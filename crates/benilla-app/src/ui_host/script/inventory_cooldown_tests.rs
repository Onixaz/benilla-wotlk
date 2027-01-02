//! `GetInventoryItemCooldown` (`0x5e7e60`) through the stock verb with the world lent: the slot's
//! item object, its use spell, its charges and the history read, for our player and the inspect
//! target.

use std::collections::HashMap;
use std::time::Instant;

use bevy::prelude::*;

use benilla_formats::{EnchantCatalog, EnchantEffect, GemPropertiesCatalog, SpellCatalog};
use benilla_protocol::field::{
    FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_SPELL_CHARGES, FIELD_OBJECT_ENTRY,
    FIELD_PLAYER_INV_SLOT_HEAD,
};
use benilla_protocol::messages::{ItemSpellEntry, ItemUseSpell, ObjectType};
use benilla_protocol::{ItemInfo, ObjectFields};
use benilla_ui::script::UiScript;

use crate::frames::action::Spells;
use crate::items::{Enchants, Items};
use crate::spell::Cooldowns;
use benilla_session::net::{Guid, GuidIndex, NetCommands, ObjectStore, SelfGuid, SelfPlayer};

/// Our player.
pub(super) const ME: u64 = 0x10;
/// Another player, the target.
const OTHER: u64 = 0x20;
/// The first trinket slot, 0-based (Lua 13).
const TRINKET_SLOT: u8 = 12;
/// The first bank slot, 0-based (Lua 40).
const BANK_SLOT: u8 = 0x27;
pub(super) const ITEM: u64 = 0x4000_0000_0000_0001;
const ENTRY: u32 = 23_207;
pub(super) const SPELL: u32 = 29_601;
pub(super) const ENCHANT: u32 = 3_000;
pub(super) const ENCHANT_SPELL: u32 = 55_016;

/// A use effect (`ITEM_ENCHANTMENT_TYPE_USE_SPELL`) casting `spell`.
fn use_effect(spell: u32) -> EnchantEffect {
    EnchantEffect {
        kind: 7,
        arg: spell,
        ..Default::default()
    }
}

/// An item's live fields: its entry, `ITEM_FIELD_SPELL_CHARGES[i]` and enchant slots as
/// `(slot, id, charges)`.
pub(super) fn item_fields(charges: &[(u16, i32)], enchants: &[(u16, u32, u32)]) -> ObjectFields {
    let mut pairs = vec![(FIELD_OBJECT_ENTRY, ENTRY)];
    pairs.extend(
        charges
            .iter()
            .map(|&(i, n)| (FIELD_ITEM_SPELL_CHARGES + i, n as u32)),
    );
    for &(slot, id, n) in enchants {
        pairs.push((FIELD_ITEM_ENCHANTMENT_1_1 + 3 * slot, id));
        pairs.push((FIELD_ITEM_ENCHANTMENT_1_1 + 3 * slot + 2, n));
    }
    ObjectFields::from_pairs(&pairs)
}

/// A template whose block `index` is an on-use `spell` with `charges`, or none with `spell` 0.
pub(super) fn template(index: u8, spell: u32, charges: i32, flags: u32) -> ItemInfo {
    let spells = (spell != 0)
        .then_some(ItemSpellEntry {
            index,
            spell_id: spell,
            trigger: 0,
            charges,
            cooldown_ms: -1,
            category: 0,
            category_cooldown_ms: -1,
        })
        .into_iter()
        .collect();
    ItemInfo {
        flags,
        spells,
        use_spell: (spell != 0).then_some(ItemUseSpell {
            spell_id: spell,
            cooldown_ms: -1,
            category: 0,
            category_cooldown_ms: -1,
        }),
        ..crate::items::test_template("Trinket")
    }
}

/// A player's fields with `item` in player slot `slot`.
fn player_fields(guid: u64, slot: u8, item: Option<u64>) -> ObjectFields {
    let mut pairs = vec![(0, guid as u32), (1, (guid >> 32) as u32), (2, 0x19)];
    if let Some(g) = item {
        let f = FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(slot);
        pairs.push((f, g as u32));
        pairs.push((f + 1, (g >> 32) as u32));
    }
    ObjectFields::from_pairs(&pairs).into_created(ObjectType::Player)
}

/// The rig: our player and another, the item in `owner`'s `slot`, with `template` and `fields`, a
/// named use-enchant row `ENCHANT` (charges 2, its use effect at index `effect`), the two spells'
/// rows, and no cooldown running.
pub(super) struct Rig {
    app: App,
}

impl Rig {
    pub(super) fn new(
        owner: u64,
        slot: u8,
        template: Option<ItemInfo>,
        fields: ObjectFields,
    ) -> Self {
        Self::with_enchant_effect(owner, slot, template, fields, 0)
    }

    fn with_enchant_effect(
        owner: u64,
        slot: u8,
        template: Option<ItemInfo>,
        fields: ObjectFields,
        effect: usize,
    ) -> Self {
        let mut effects = [EnchantEffect::default(); 3];
        effects[effect] = use_effect(ENCHANT_SPELL);
        // Named, as every stock row with a use effect is: the doll slot's view, which
        // `GetItemCooldown` reads a worn copy through, lists only named rows.
        let names = HashMap::from([(ENCHANT, "Use Enchant".to_string())]);
        let enchants = EnchantCatalog::from_rows(HashMap::new(), names, HashMap::new())
            .with_row(ENCHANT, 2, effects);
        Self::with_enchants(owner, slot, template, fields, enchants)
    }

    /// The rig with its own `SpellItemEnchantment` rows in place of `ENCHANT`'s.
    fn with_enchants(
        owner: u64,
        slot: u8,
        template: Option<ItemInfo>,
        fields: ObjectFields,
        enchants: EnchantCatalog,
    ) -> Self {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(HashMap::from([
            (SPELL, Default::default()),
            (ENCHANT_SPELL, Default::default()),
        ]));
        app.init_resource::<Items>()
            .init_resource::<GuidIndex>()
            .init_resource::<crate::units::names::NameCache>()
            .init_resource::<Cooldowns>()
            .init_resource::<crate::frames::inspect::InspectGuid>()
            .init_resource::<crate::target::Selection>()
            .insert_resource(spells)
            .insert_resource(Enchants(enchants, GemPropertiesCatalog::default()))
            .insert_resource(SelfGuid(Some(ME)))
            .insert_resource(NetCommands(tx));
        let world = app.world_mut();
        for guid in [ME, OTHER] {
            let item = (guid == owner).then_some(ITEM);
            let mut e = world.spawn((Guid(guid), ObjectStore(player_fields(guid, slot, item))));
            if guid == ME {
                e.insert(SelfPlayer);
            }
            let e = e.id();
            world.resource_mut::<GuidIndex>().0.insert(guid, e);
        }
        crate::items::test_spawn_item(world, ITEM, fields, false);
        if let Some(t) = template {
            world
                .resource_mut::<Items>()
                .insert_template(ENTRY, Some(t));
        }
        app.insert_non_send_resource(UiScript::new().unwrap());
        Rig { app }
    }

    /// A 30 s cooldown on `spell` used by the item, as `SMSG_ITEM_COOLDOWN` arms it.
    pub(super) fn arm(&mut self, spell: u32) {
        self.app
            .world_mut()
            .resource_mut::<Cooldowns>()
            .apply_wire_item_cooldown(ENTRY, spell, Instant::now());
    }

    /// Our player with `item` in player slot `slot` in place of the rig's.
    pub(super) fn hold(&mut self, slot: u8, item: Option<u64>) {
        let world = self.app.world_mut();
        let me = world.resource::<GuidIndex>().0[&ME];
        world
            .entity_mut(me)
            .insert(ObjectStore(player_fields(ME, slot, item)));
    }

    /// The pending-bind tables that a move or an equip step reads, for the tests that place items.
    pub(super) fn ready_moves(&mut self) {
        self.app
            .init_resource::<crate::frames::bind_confirm::PendingEquips>()
            .init_resource::<crate::frames::bind_confirm::PendingBindOnUse>();
    }

    /// A banker set, as the bank window's open sets it (`0xbeb9a0`).
    pub(super) fn open_bank(&mut self) {
        self.app
            .insert_non_send_resource(crate::frames::bank::BankOpen { banker: Some(0x30) });
    }

    fn target(&mut self, guid: u64) {
        let entity = self
            .app
            .world()
            .resource::<GuidIndex>()
            .0
            .get(&guid)
            .copied();
        *self
            .app
            .world_mut()
            .resource_mut::<crate::target::Selection>() = crate::target::Selection {
            target: entity,
            guid: Some(guid),
            last: None,
        };
    }

    fn inspect(&mut self, guid: u64) {
        self.app
            .world_mut()
            .resource_mut::<crate::frames::inspect::InspectGuid>()
            .set(guid);
    }

    /// The verb's answer: its values' count, then the duration and enable (-1 where absent).
    fn read(&mut self, args: &str) -> (i64, f64, i64) {
        self.values(&format!("GetInventoryItemCooldown({args})"))
    }

    /// `call`'s answer with the world lent: its values' count, then the second and third values
    /// (-1 where absent).
    pub(super) fn values(&mut self, call: &str) -> (i64, f64, i64) {
        let values = crate::ui_host::script::live::with_live_world(self.app.world_mut(), |s| {
            s.eval::<mlua::Variadic<mlua::Value>>(&format!("return {call}"))
                .unwrap()
        })
        .expect("the VM");
        let num = |v: Option<&mlua::Value>| match v {
            Some(mlua::Value::Number(n)) => *n,
            Some(mlua::Value::Integer(n)) => *n as f64,
            _ => -1.0,
        };
        (
            values.len() as i64,
            num(values.get(1)),
            num(values.get(2)) as i64,
        )
    }

    /// Our trinket slot's answer, `(duration, enable)`.
    fn trinket(&mut self) -> (f64, i64) {
        let (n, d, e) = self.read("'player', 13");
        assert_eq!(n, 3, "three values");
        (d, e)
    }
}

/// The template's on-use spell is the history key with the item's entry (`0x707c60`,
/// `0x8090c0`): a running cooldown sweeps, and with none the read answers `0, 0, 1`.
#[test]
fn a_worn_trinket_reads_its_use_spells_cooldown_and_cold_reads_enabled() {
    let mut rig = Rig::new(
        ME,
        TRINKET_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    assert_eq!(rig.trinket(), (0.0, 1), "nothing running: 0, 0, 1");
    rig.arm(SPELL);
    assert_eq!(rig.trinket(), (30.0, 1), "the item's cooldown");
    let start = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<(f64, f64)>("return GetInventoryItemCooldown('player', 13), GetTime()")
            .unwrap()
    })
    .unwrap();
    assert!(start.0 <= start.1, "started on GetTime's clock: {start:?}");
}

/// No item, no template cached (read with no callback), or neither an on-use spell nor a use
/// enchant: `0, 0, 0` (`0x5e7ec6`, `0x707ca0`, `0x5e7ed6`).
#[test]
fn no_item_no_template_or_no_use_spell_reads_off() {
    let mut rig = Rig::new(ME, 0, Some(template(0, SPELL, 0, 0)), item_fields(&[], &[]));
    rig.arm(SPELL);
    assert_eq!(rig.trinket(), (0.0, 0), "an empty slot");

    let mut rig = Rig::new(ME, TRINKET_SLOT, None, item_fields(&[], &[]));
    rig.arm(SPELL);
    assert_eq!(rig.trinket(), (0.0, 0), "no template cached");

    // A use enchant does not stand in for a template not cached (`0x707c60` returns 0 first).
    let mut rig = Rig::new(ME, TRINKET_SLOT, None, item_fields(&[], &[(0, ENCHANT, 1)]));
    rig.arm(ENCHANT_SPELL);
    assert_eq!(rig.trinket(), (0.0, 0), "no template cached, a use enchant");

    let mut rig = Rig::new(
        ME,
        TRINKET_SLOT,
        Some(template(0, 0, 0, 0)),
        item_fields(&[], &[]),
    );
    rig.arm(0);
    assert_eq!(rig.trinket(), (0.0, 0), "no use spell");
}

/// With no on-use spell, the first enchant slot whose row has a use effect names the spell
/// (`0x707d1f`-`0x707d72`).
#[test]
fn a_use_enchant_stands_in_for_a_missing_use_spell() {
    // The row has charges (2), so the slot holds one left.
    let fields = item_fields(&[], &[(0, ENCHANT, 1)]);
    let mut rig = Rig::new(ME, TRINKET_SLOT, Some(template(0, 0, 0, 0)), fields);
    assert_eq!(rig.trinket(), (0.0, 1), "the enchant's spell, cold");
    rig.arm(ENCHANT_SPELL);
    assert_eq!(rig.trinket(), (30.0, 1), "the enchant's spell's cooldown");
}

/// A charged item with no charge left reads `0, 0, 0`, a running cooldown or not; negative base
/// charges count as charged (`0x5e7ee5`, `jz`, unlike the bag verb's `> 0`).
#[test]
fn a_charged_item_with_none_left_reads_off() {
    for base in [1, -1] {
        let mut rig = Rig::new(
            ME,
            TRINKET_SLOT,
            Some(template(2, SPELL, base, 0)),
            item_fields(&[(2, 0)], &[]),
        );
        rig.arm(SPELL);
        assert_eq!(rig.trinket(), (0.0, 0), "base {base}, none left");
        // The charges at the use block's own ordinal, not block 0's.
        let mut rig = Rig::new(
            ME,
            TRINKET_SLOT,
            Some(template(2, SPELL, base, 0)),
            item_fields(&[(0, 0), (2, base)], &[]),
        );
        rig.arm(SPELL);
        assert_eq!(rig.trinket(), (30.0, 1), "base {base}, one left");
    }
}

/// A use enchant's charges: the row's `Charges` (`0x706f99`), against the charges of the enchant
/// slot whose index is the use effect's (`0x707e4d`), 0 when the template carries flag `0x2000`.
#[test]
fn a_use_enchants_charges_read_the_slot_at_its_effects_index() {
    // The use effect at index 1, the enchant in slot 0 with charges, slot 1 with none: off.
    let fields = item_fields(&[], &[(0, ENCHANT, 3)]);
    let mut rig = Rig::with_enchant_effect(ME, TRINKET_SLOT, Some(template(0, 0, 0, 0)), fields, 1);
    rig.arm(ENCHANT_SPELL);
    assert_eq!(rig.trinket(), (0.0, 0), "slot 1's charges are 0");

    // Slot 1 holds charges (its own id names no row): read.
    let fields = item_fields(&[], &[(0, ENCHANT, 0), (1, 99, 1)]);
    let mut rig = Rig::with_enchant_effect(ME, TRINKET_SLOT, Some(template(0, 0, 0, 0)), fields, 1);
    rig.arm(ENCHANT_SPELL);
    assert_eq!(rig.trinket(), (30.0, 1), "slot 1's charges are 1");

    // Flag 0x2000 reads no charges left.
    let fields = item_fields(&[], &[(0, ENCHANT, 1)]);
    let mut rig = Rig::new(ME, TRINKET_SLOT, Some(template(0, 0, 0, 0x2000)), fields);
    rig.arm(ENCHANT_SPELL);
    assert_eq!(rig.trinket(), (0.0, 0), "flag 0x2000");
}

/// The two pickers differ. The spell is the first slot's whose row's FIRST use effect names one
/// (`0x707d1f`-`0x707d72`); the charges are the first slot's whose row has ANY use effect naming a
/// spell (`0x706f01`-`0x706f0a`), read at that effect's index (`0x707e4d`). A row whose first use
/// effect names none but its second does is skipped for the spell and taken for the charges.
#[test]
fn the_spell_takes_the_first_use_effect_the_charges_any() {
    /// The row whose first use effect names no spell and whose second names one.
    const SPLIT: u32 = 3_001;
    /// The spell the split row's second use effect names; never armed.
    const SPLIT_SPELL: u32 = 55_017;
    let enchants = |split_charges| {
        EnchantCatalog::from_rows(HashMap::new(), HashMap::new(), HashMap::new())
            .with_row(
                SPLIT,
                split_charges,
                [
                    use_effect(0),
                    use_effect(SPLIT_SPELL),
                    EnchantEffect::default(),
                ],
            )
            .with_row(
                ENCHANT,
                2,
                [
                    use_effect(ENCHANT_SPELL),
                    EnchantEffect::default(),
                    EnchantEffect::default(),
                ],
            )
    };

    // The split row in slot 0 with no Charges, ENCHANT in slot 1: the spell is ENCHANT's, the
    // charges the split row's (none, no gate), so the history reads. A charge picker that took the
    // first use effect too would take ENCHANT (Charges 2) with slot 0's 0 left: off.
    let fields = item_fields(&[], &[(0, SPLIT, 0), (1, ENCHANT, 1)]);
    let mut rig = Rig::with_enchants(
        ME,
        TRINKET_SLOT,
        Some(template(0, 0, 0, 0)),
        fields,
        enchants(0),
    );
    rig.arm(ENCHANT_SPELL);
    assert_eq!(
        rig.trinket(),
        (30.0, 1),
        "ENCHANT's spell, the split row's charges"
    );

    // The split row with Charges 2: left are slot 1's (its use effect's index), 0: off. The other
    // picker would read slot 0's, 1.
    let fields = item_fields(&[], &[(0, SPLIT, 1), (1, ENCHANT, 0)]);
    let mut rig = Rig::with_enchants(
        ME,
        TRINKET_SLOT,
        Some(template(0, 0, 0, 0)),
        fields,
        enchants(2),
    );
    rig.arm(ENCHANT_SPELL);
    assert_eq!(
        rig.trinket(),
        (0.0, 0),
        "the split row's index 1: none left"
    );
}

/// The shipped table's `Charges` as the loader reads it gate the verb (`0x706f99`, `0x5e7edc`):
/// 3604 "Hyperspeed Accelerators" carries none, so its slot's 0 left reads; 3291 "Test On Use
/// Charges" carries 2, so 0 left reads off and 1 left reads.
#[test]
fn the_shipped_enchants_charges_gate_the_verb() {
    /// The rows and their use spells.
    const ACCELERATORS: (u32, u32) = (3_604, 54_758);
    const TEST_CHARGES: (u32, u32) = (3_291, 47_181);
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let mut rig_for = |(id, spell): (u32, u32), left: u32| {
        let enchants = benilla_formats::load_enchant_catalog(&mut chain).expect("load");
        let fields = item_fields(&[], &[(0, id, left)]);
        let mut rig = Rig::with_enchants(
            ME,
            TRINKET_SLOT,
            Some(template(0, 0, 0, 0)),
            fields,
            enchants,
        );
        rig.app.world_mut().resource_mut::<Spells>().catalog =
            SpellCatalog::from_displays(HashMap::from([(spell, Default::default())]));
        rig.arm(spell);
        rig
    };
    assert_eq!(
        rig_for(ACCELERATORS, 0).trinket(),
        (30.0, 1),
        "no charges: no gate"
    );
    assert_eq!(
        rig_for(TEST_CHARGES, 0).trinket(),
        (0.0, 0),
        "2 charges, none left"
    );
    assert_eq!(
        rig_for(TEST_CHARGES, 1).trinket(),
        (30.0, 1),
        "2 charges, one left"
    );
}

/// The unit must be our player or the inspect target (`0x5e7a00`), whose own inventory is read
/// (`0x5e7eb5`); another player reads `0, 0, 0`.
#[test]
fn another_player_answers_only_as_the_inspect_target() {
    let mut rig = Rig::new(
        OTHER,
        TRINKET_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    rig.arm(SPELL);
    rig.target(OTHER);
    assert_eq!(rig.read("'target', 13"), (3, 0.0, 0), "not inspected");
    rig.inspect(OTHER);
    assert_eq!(
        rig.read("'target', 13"),
        (3, 30.0, 1),
        "inspected: its item, our history"
    );
    assert_eq!(
        rig.read("'player', 13"),
        (3, 0.0, 0),
        "our own slot is empty"
    );
}

/// The argument checks (`0x5e7cf0`): arg 1 neither string nor number raises the usage line, a
/// slot the reader refuses answers nothing, and the ammo slot `0, 0, 0` (`0x5e7e8e`).
#[test]
fn the_arguments_raise_refuse_or_read_the_ammo_slot_off() {
    let mut rig = Rig::new(
        ME,
        TRINKET_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    rig.arm(SPELL);
    assert_eq!(
        rig.read("'player', 24"),
        (0, -1.0, -1),
        "a backpack slot: nothing"
    );
    assert_eq!(rig.read("'player', 0"), (3, 0.0, 0), "the ammo slot");
    let err = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<()>("GetInventoryItemCooldown(nil, 13)")
            .unwrap_err()
            .to_string()
    })
    .unwrap();
    assert!(
        err.contains("Usage: GetInventoryItemCooldown(unit, slot)"),
        "{err}"
    );
}

/// Our bank bands resolve only while a banker is set (`0x75439c`-`0x7543ba`).
#[test]
fn a_bank_slot_reads_only_with_the_bank_open() {
    let mut rig = Rig::new(
        ME,
        BANK_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    rig.arm(SPELL);
    assert_eq!(rig.read("'player', 40"), (3, 0.0, 0), "bank closed");
    rig.app
        .insert_non_send_resource(crate::frames::bank::BankOpen { banker: Some(0x30) });
    assert_eq!(rig.read("'player', 40"), (3, 30.0, 1), "bank open");
}

/// `GetItemCooldown(ENTRY)` (`0x510fc0`) with the world lent and the slot reader's tables in place:
/// `(duration, enable)`.
fn item_cooldown(rig: &mut Rig) -> (f64, i64) {
    rig.app
        .init_resource::<crate::items::pending_item_ops::PendingItemOps>();
    crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<(f64, f64, i64)>(&format!("return GetItemCooldown({ENTRY})"))
            .unwrap()
    })
    .map(|(_, d, e)| (d, e))
    .expect("the VM")
}

/// `GetItemCooldown` of an item with no on-use spell reads the worn copy by its own use spell
/// (`0x5a86b0`, `0x8090c0`): with no use enchant, or no template cached (`0x707ca0`), that is 0,
/// which has no Spell row, so the history answers 0, 0, 1 at once (`0x8079bf`), a running GCD of
/// category 0 not read. Its use enchant's spell reads that spell's cooldown; not worn, 0, 0, 0.
#[test]
fn get_item_cooldown_reads_a_worn_copy_with_no_use_spell_cold() {
    use benilla_formats::SpellDisplay;
    // A use spell with `startRecoveryCategory` 0 and a GCD, as the Commendation Badges' are.
    const BADGE: u32 = 9_159;
    let gcd = |rig: &mut Rig| {
        let badge = SpellDisplay {
            start_recovery_ms: 1500,
            ..Default::default()
        };
        assert!(rig.app.world_mut().resource_mut::<Cooldowns>().start_gcd(
            BADGE,
            &badge,
            Instant::now(),
            &crate::spell::SpellModifiers::default(),
            1.0
        ));
    };

    let mut rig = Rig::new(
        ME,
        TRINKET_SLOT,
        Some(template(0, 0, 0, 0)),
        item_fields(&[], &[]),
    );
    gcd(&mut rig);
    assert_eq!(item_cooldown(&mut rig), (0.0, 1), "worn, no use enchant");

    let mut rig = Rig::new(ME, TRINKET_SLOT, None, item_fields(&[], &[(0, ENCHANT, 1)]));
    gcd(&mut rig);
    rig.arm(ENCHANT_SPELL);
    assert_eq!(
        item_cooldown(&mut rig),
        (0.0, 1),
        "worn, no template cached: not the use enchant's"
    );

    let fields = item_fields(&[], &[(0, ENCHANT, 1)]);
    let mut rig = Rig::new(ME, TRINKET_SLOT, Some(template(0, 0, 0, 0)), fields);
    assert_eq!(item_cooldown(&mut rig), (0.0, 1), "the use enchant's, cold");
    rig.arm(ENCHANT_SPELL);
    assert_eq!(
        item_cooldown(&mut rig),
        (30.0, 1),
        "the use enchant's cooldown"
    );

    let mut rig = Rig::new(
        OTHER,
        TRINKET_SLOT,
        Some(template(0, 0, 0, 0)),
        item_fields(&[], &[]),
    );
    gcd(&mut rig);
    assert_eq!(item_cooldown(&mut rig), (0.0, 0), "not worn");
}

/// `call`'s answer with the world lent, as [`Rig::values`] gives it, and the live views the call
/// built.
fn views(rig: &mut Rig, call: &str) -> ((i64, f64, i64), u32) {
    use crate::frames::lua_api::live::VIEW_BUILDS;
    rig.app
        .init_resource::<crate::items::pending_item_ops::PendingItemOps>();
    let (values, built) = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        VIEW_BUILDS.with(|n| n.set(0));
        let values = s
            .eval::<mlua::Variadic<mlua::Value>>(&format!("return {call}"))
            .unwrap();
        (values, VIEW_BUILDS.with(std::cell::Cell::get))
    })
    .expect("the VM");
    let num = |v: Option<&mlua::Value>| match v {
        Some(mlua::Value::Number(n)) => *n,
        Some(mlua::Value::Integer(n)) => *n as f64,
        _ => -1.0,
    };
    let answer = (
        values.len() as i64,
        num(values.get(1)),
        num(values.get(2)) as i64,
    );
    (answer, built)
}

/// `GetItemCooldown` chooses what it reads in one live view (the template, then the worn copy
/// through all of doll ids 1..=19) and reads the history in one more: two views where it built
/// one per slot and per record, up to 23 with the copy in the last doll id. An uncached template
/// with no worn copy asks in the second; nothing to read builds only the one. `GetItemSpell`'s
/// worn copy, the use enchant's stand-in, takes one view for the whole search too. The answers
/// are 12340's (`0x510fc0`, `0x5a86b0`, `0x8090c0`): the tabard's doll id is searched, the first
/// equipped bag's is not.
#[test]
fn get_item_cooldown_chooses_in_one_view() {
    let cooldown = format!("GetItemCooldown({ENTRY})");
    const ON: (i64, f64, i64) = (3, 30.0, 1);
    const COLD: (i64, f64, i64) = (3, 0.0, 1);
    const OFF: (i64, f64, i64) = (3, 0.0, 0);

    // The template's on-use spell, armed.
    let mut rig = Rig::new(
        ME,
        TRINKET_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    rig.arm(SPELL);
    assert_eq!(
        views(&mut rig, &cooldown),
        (ON, 2),
        "the on-use spell's history"
    );

    // No on-use spell: the worn copy's use enchant, cold, then armed.
    let fields = || item_fields(&[], &[(0, ENCHANT, 1)]);
    let mut rig = Rig::new(ME, TRINKET_SLOT, Some(template(0, 0, 0, 0)), fields());
    assert_eq!(
        views(&mut rig, &cooldown),
        (COLD, 2),
        "the use enchant's, cold"
    );
    rig.arm(ENCHANT_SPELL);
    assert_eq!(
        views(&mut rig, &cooldown),
        (ON, 2),
        "the use enchant's cooldown"
    );

    // The copy in the tabard's slot (doll id 19) is found; in the first bag slot (20) it is not.
    let mut rig = Rig::new(ME, 18, Some(template(0, 0, 0, 0)), fields());
    rig.arm(ENCHANT_SPELL);
    assert_eq!(
        views(&mut rig, &cooldown),
        (ON, 2),
        "worn in the last doll id searched"
    );
    let mut rig = Rig::new(ME, 19, Some(template(0, 0, 0, 0)), fields());
    rig.arm(ENCHANT_SPELL);
    assert_eq!(
        views(&mut rig, &cooldown),
        (OFF, 1),
        "an equipped bag's slot is not searched"
    );

    // Not worn: nothing read; with no template cached, the record is asked for.
    let mut rig = Rig::new(OTHER, TRINKET_SLOT, Some(template(0, 0, 0, 0)), fields());
    assert_eq!(views(&mut rig, &cooldown), (OFF, 1), "not worn, cached");
    let mut rig = Rig::new(OTHER, TRINKET_SLOT, None, fields());
    assert_eq!(
        views(&mut rig, &cooldown),
        (OFF, 2),
        "not worn, uncached: the ask"
    );

    // Id 0 reads nothing.
    let mut rig = Rig::new(ME, TRINKET_SLOT, Some(template(0, 0, 0, 0)), fields());
    assert_eq!(views(&mut rig, "GetItemCooldown(0)"), (OFF, 1), "id 0");

    // `GetItemSpell`: the template's record, then the worn copy's search in one view.
    let (_, built) = views(&mut rig, &format!("GetItemSpell({ENTRY})"));
    assert_eq!(built, 2, "GetItemSpell's record and worn copy");
}

/// The worn-copy search in its one view still reads every doll id 1..=19 in order, as the walk it
/// replaced did, so the slot reads ask for each uncached worn item's template as before: one worn
/// before the copy and one after it, in doll order, and nothing else.
#[test]
fn the_worn_copy_search_asks_as_before() {
    let mut rig = Rig::new(
        ME,
        TRINKET_SLOT,
        Some(template(0, 0, 0, 0)),
        item_fields(&[], &[(0, ENCHANT, 1)]),
    );
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app.insert_resource(NetCommands(tx));
    let world = rig.app.world_mut();
    let me = world.resource::<GuidIndex>().0[&ME];
    for (slot, entry) in [(2u8, 30_002u32), (15, 30_015)] {
        let guid = ITEM + 0x100 + u64::from(slot);
        crate::items::test_spawn_item(
            world,
            guid,
            ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, entry)]),
            false,
        );
        let f = FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(slot);
        world
            .get_mut::<ObjectStore>(me)
            .expect("our player")
            .0
            .merge(ObjectFields::from_pairs(&[
                (f, guid as u32),
                (f + 1, (guid >> 32) as u32),
            ]));
    }
    rig.arm(ENCHANT_SPELL);
    assert_eq!(
        item_cooldown(&mut rig),
        (30.0, 1),
        "the use enchant's cooldown"
    );
    let asked: Vec<u32> = rx
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::ItemQuery { entry, .. } => Some(entry),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        vec![30_002, 30_015],
        "each uncached worn item, in doll order"
    );
}
