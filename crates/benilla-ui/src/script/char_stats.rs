//! The paper doll's data feed: the stat and equipment-slot globals, read from the combat-stats
//! snapshots the app pushes for `"player"` and `"pet"` and from its inventory-slot snapshot.
//!
//! As in the reference, the pet sheet calls the same `PaperDollFrame_Set*` helpers with `"pet"`
//! (`PetPaperDollFrame.lua:75-81`). Any other token, or a snapshot not yet pushed, serves the
//! absent shape: zeros, `percent` 1.0. A pet has no PLAYER block, so its buff splits read 0.
//!
//! For a third unit, zeros are right for `UnitStat`: `UNIT_FIELD_STAT*` is PRIVATE + OWNER_ONLY, so
//! the reference holds zeros too. Not built: vmangos also sends a beast's `UNIT_FIELD_RESISTANCES`
//! to the caster of its Beast Lore (`Object.cpp:1065-1067`, `Player.cpp:2603-2610`), and the
//! reference's `UnitResistance` and `UnitArmor` then answer them.
//!
//! vmangos narrows the four buff-split arrays with `uint32(float)` (`Object.cpp:759-763`), so a
//! negative delta arrives as 0 from an arm64 server and intact from x86.

use crate::script::binding_abi::NumArg;
use mlua::{IntoLuaMulti, Lua, Value};

use super::binding_abi::flag;
use super::{binding_abi, Model};

/// The `SkillLine.dbc` id behind weapon subclass `0..=20` (vmangos `Item.cpp:700-707`), `None`
/// for the obsolete, exotic and misc rows; with no weapon the skill is [`SKILL_UNARMED`]
/// (`Player.cpp:20175-20186`).
pub fn weapon_subclass_skill(subclass: u32) -> Option<u32> {
    const TABLE: [u32; 21] = [
        44,  // 0 axe → SKILL_AXES
        172, // 1 two-hand axe → SKILL_2H_AXES
        45,  // 2 bow → SKILL_BOWS
        46,  // 3 gun → SKILL_GUNS
        54,  // 4 mace → SKILL_MACES
        160, // 5 two-hand mace → SKILL_2H_MACES
        229, // 6 polearm → SKILL_POLEARMS
        43,  // 7 sword → SKILL_SWORDS
        55,  // 8 two-hand sword → SKILL_2H_SWORDS
        0,   // 9 obsolete
        136, // 10 staff → SKILL_STAVES
        0,   // 11 exotic
        0,   // 12 exotic2
        162, // 13 fist weapon → SKILL_UNARMED (vmangos's own row: fists use the unarmed skill)
        0,   // 14 misc
        173, // 15 dagger → SKILL_DAGGERS
        176, // 16 thrown → SKILL_THROWN
        253, // 17 spear → SKILL_ASSASSINATION (vmangos's own row)
        226, // 18 crossbow → SKILL_CROSSBOWS
        228, // 19 wand → SKILL_WANDS
        356, // 20 fishing pole → SKILL_FISHING
    ];
    TABLE.get(subclass as usize).copied().filter(|&s| s != 0)
}

/// The melee skill with no weapon equipped (vmangos `SharedDefines.h:987`, `Player.cpp:20184`).
pub const SKILL_UNARMED: u32 = 162;

/// The `SkillLine.dbc` Defense row `UnitDefense` reports (vmangos `SharedDefines.h:961`).
pub const SKILL_DEFENSE: u32 = 95;

/// One unit's combat stats behind a paper doll, from its descriptor. Arrays are in field order:
/// stats Str/Agi/Sta/Int/Spi, schools with `[0]` armor. A pet leaves the PLAYER-block fields (buff
/// splits, damage-done mods, skill pairs) at their defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct UnitCombatStats {
    /// Effective (post-buff) primary stats (`UNIT_FIELD_STAT0..4`).
    pub stats: [i32; 5],
    /// Positive stat buff deltas (`PLAYER_FIELD_POSSTAT0..4`, ≥ 0).
    pub stat_pos: [i32; 5],
    /// Negative stat buff deltas (`PLAYER_FIELD_NEGSTAT0..4`, ≤ 0).
    pub stat_neg: [i32; 5],
    /// Effective resistances (`UNIT_FIELD_RESISTANCES`, `[0]` = armor).
    pub resistances: [i32; 7],
    /// Positive resistance buffs (`PLAYER_FIELD_RESISTANCEBUFFMODSPOSITIVE`, ≥ 0).
    pub resistance_pos: [i32; 7],
    /// Negative resistance buffs (`PLAYER_FIELD_RESISTANCEBUFFMODSNEGATIVE`, ≤ 0).
    pub resistance_neg: [i32; 7],
    /// Mainhand damage range (`UNIT_FIELD_MINDAMAGE`/`MAXDAMAGE`).
    pub min_damage: f32,
    pub max_damage: f32,
    /// Offhand damage range (`UNIT_FIELD_MINOFFHANDDAMAGE`/`MAXOFFHANDDAMAGE`).
    pub min_offhand_damage: f32,
    pub max_offhand_damage: f32,
    /// Physical damage-done bonuses (`PLAYER_FIELD_MOD_DAMAGE_DONE_POS[0]` / `_NEG[0]`, neg ≤ 0).
    pub physical_bonus_pos: i32,
    pub physical_bonus_neg: i32,
    /// The physical damage multiplier (`PLAYER_FIELD_MOD_DAMAGE_DONE_PCT[0]`), 1.0 until streamed.
    pub damage_percent: f32,
    /// Ranged damage-done bonuses and multiplier for `UnitRangedDamage` (`0x610550`): taken from
    /// the ranged weapon's first positive damage entry's school for the active player, `(0, 0, 0.0)`
    /// for another player (`0x61067d`-`0x610721`), and `(0, 0, 1.0)` for a non-player (`0x61073e`).
    pub ranged_bonus_pos: i32,
    pub ranged_bonus_neg: i32,
    pub ranged_damage_percent: f32,
    /// Attack speeds in ms (`UNIT_FIELD_BASEATTACKTIME[0..2]`).
    pub main_attack_time_ms: u32,
    pub offhand_attack_time_ms: u32,
    /// Whether an off-hand weapon is equipped, which gates `UnitAttackSpeed`'s second return.
    pub has_offhand: bool,
    /// Melee AP + its split mods (`UNIT_FIELD_ATTACK_POWER` / `_MODS`, neg ≤ 0).
    pub attack_power: i32,
    pub attack_power_pos: i32,
    pub attack_power_neg: i32,
    /// `UNIT_FIELD_ATTACK_POWER_MULTIPLIER`, the percent bonus less 1.0, which `UnitAttackPower`
    /// scales all three by (`0x610b60`).
    pub attack_power_multiplier: f32,
    /// Ranged AP + its split mods.
    pub ranged_attack_power: i32,
    pub ranged_attack_power_pos: i32,
    pub ranged_attack_power_neg: i32,
    /// `UNIT_FIELD_RANGED_ATTACK_POWER_MULTIPLIER` (`0x610ca0`).
    pub ranged_attack_power_multiplier: f32,
    /// Ranged attack speed in ms (`UNIT_FIELD_RANGEDATTACKTIME`).
    pub ranged_attack_time_ms: u32,
    /// Ranged damage range (`UNIT_FIELD_MINRANGEDDAMAGE`/`MAXRANGEDDAMAGE`).
    pub ranged_min_damage: f32,
    pub ranged_max_damage: f32,
    /// The main hand's skill line (picked by [`weapon_subclass_skill`]) as `(value + perm, temp)`,
    /// the split the reference's skill reader makes for all four skill pairs.
    pub main_weapon_skill: (i32, i32),
    /// The off hand's pair, read the same way; an empty off hand is Unarmed, a non-weapon `(0, 0)`.
    pub offhand_weapon_skill: (i32, i32),
    /// The ranged weapon's pair, the same split. Player only: `UnitRangedAttack` has no creature
    /// fallback, so a pet answers `(0, 0)` where `UnitDefense` answers level * 5.
    pub ranged_weapon_skill: (i32, i32),
    /// The [`SKILL_DEFENSE`] pair, the same split. The player's only: `UnitDefense` gives a
    /// non-player level * 5 instead (`cgunit_skill`), so the pet feed leaves it unset.
    pub defense_skill: (i32, i32),
    /// The skill line in each hand, main, off, ranged (`0x6d6660`): Unarmed when empty, 0 for a non-weapon.
    pub hand_skill_lines: [u32; 3],
    /// Whether a wand is equipped (`HasWandEquipped`).
    pub has_wand: bool,
    /// Avoidance chances, already percents on the wire (`PLAYER_DODGE_PERCENTAGE` and siblings).
    pub dodge_percent: f32,
    pub parry_percent: f32,
    pub block_percent: f32,
    /// Melee and ranged crit chance, percents (`PLAYER_CRIT_PERCENTAGE` and the ranged one).
    pub crit_percent: f32,
    pub ranged_crit_percent: f32,
    /// Spell crit chance per school, percents, `[0]` physical (`PLAYER_SPELL_CRIT_PERCENTAGE1`).
    pub spell_crit_percent: [f32; 7],
    /// Each school's damage-done bonus, the positive and negative mods summed.
    pub spell_damage_bonus: [i32; 7],
    /// `PLAYER_FIELD_MOD_HEALING_DONE_POS`.
    pub spell_healing_bonus: i32,
    /// `PLAYER_FIELD_MOD_TARGET_RESISTANCE`, which `GetSpellPenetration` negates.
    pub target_resistance_mod: i32,
    /// `PLAYER_SHIELD_BLOCK`.
    pub shield_block: u32,
    /// Main-hand and off-hand expertise (`PLAYER_EXPERTISE`, `PLAYER_OFFHAND_EXPERTISE`).
    pub expertise: [u32; 2],
    /// The 25 combat ratings (`PLAYER_FIELD_COMBAT_RATING_1`).
    pub combat_ratings: [i32; 25],
    /// Each rating's bonus percent, the player's combat-rating percent (`0x6de410`).
    pub combat_rating_bonus: [f32; 25],
    /// Mana regen per second out of casting and while casting, with no mana `None`.
    pub mana_regen: Option<[f32; 2]>,
    /// Regen per second of the unit's own power type, out of casting and while casting: the
    /// type's base (`0x4f5300`) plus its flat modifier field (`0x4f5390`).
    pub power_regen: [f32; 2],
    /// The class's `ChrClasses` damage bonus stat, `None` with no class row.
    pub damage_bonus_stat: Option<u32>,
    /// Whether the form's `SpellShapeshiftForm` flags carry `0x20`: agility adds attack power.
    pub form_agility_attack_power: bool,
    /// The player's or a pet's crit from agility and spell crit from intellect, percents
    /// (`0x71bae0`, `0x71bb70`).
    pub crit_from_agility: f32,
    pub spell_crit_from_intellect: f32,
    /// Health and mana regen from spirit (`0x71ba60`, `0x71b9f0`).
    pub health_regen_from_spirit: f32,
    pub mana_regen_from_spirit: f32,
    /// `UNIT_FIELD_MAXHEALTHMODIFIER`, the multiplier less one.
    pub max_health_modifier: f32,
    /// The unit's health and power modifiers (`0x71b8d0`, `0x71b960`): 1.0 for a hunter's pet, else
    /// the creature record's multipliers; 0.0 for the player, whose entry names no record.
    pub health_modifier: f32,
    pub power_modifier: f32,
    /// `PLAYER_PET_SPELL_POWER`, the player's only (`GetPetSpellBonusDamage` `0x60e410`).
    pub pet_spell_power: i32,
}

impl Default for UnitCombatStats {
    /// All zeros but `damage_percent` 1.0, which stock divides by (`PaperDollFrame.lua:298`).
    fn default() -> Self {
        UnitCombatStats {
            stats: [0; 5],
            stat_pos: [0; 5],
            stat_neg: [0; 5],
            resistances: [0; 7],
            resistance_pos: [0; 7],
            resistance_neg: [0; 7],
            min_damage: 0.0,
            max_damage: 0.0,
            min_offhand_damage: 0.0,
            max_offhand_damage: 0.0,
            physical_bonus_pos: 0,
            physical_bonus_neg: 0,
            damage_percent: 1.0,
            ranged_bonus_pos: 0,
            ranged_bonus_neg: 0,
            ranged_damage_percent: 1.0,
            main_attack_time_ms: 0,
            offhand_attack_time_ms: 0,
            has_offhand: false,
            attack_power: 0,
            attack_power_pos: 0,
            attack_power_neg: 0,
            attack_power_multiplier: 0.0,
            ranged_attack_power: 0,
            ranged_attack_power_pos: 0,
            ranged_attack_power_neg: 0,
            ranged_attack_power_multiplier: 0.0,
            ranged_attack_time_ms: 0,
            ranged_min_damage: 0.0,
            ranged_max_damage: 0.0,
            main_weapon_skill: (0, 0),
            offhand_weapon_skill: (0, 0),
            ranged_weapon_skill: (0, 0),
            defense_skill: (0, 0),
            hand_skill_lines: [0; 3],
            has_wand: false,
            dodge_percent: 0.0,
            parry_percent: 0.0,
            block_percent: 0.0,
            crit_percent: 0.0,
            ranged_crit_percent: 0.0,
            spell_crit_percent: [0.0; 7],
            spell_damage_bonus: [0; 7],
            spell_healing_bonus: 0,
            target_resistance_mod: 0,
            shield_block: 0,
            expertise: [0; 2],
            combat_ratings: [0; 25],
            combat_rating_bonus: [0.0; 25],
            mana_regen: None,
            power_regen: [0.0; 2],
            damage_bonus_stat: None,
            form_agility_attack_power: false,
            crit_from_agility: 0.0,
            spell_crit_from_intellect: 0.0,
            health_regen_from_spirit: 0.0,
            mana_regen_from_spirit: 0.0,
            max_health_modifier: 0.0,
            health_modifier: 0.0,
            power_modifier: 0.0,
            pet_spell_power: 0,
        }
    }
}

/// One equipment or ammo slot as the `GetInventoryItem*` family reads it, resolved by the app like
/// [`super::container::ContainerSlot`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InvSlotView {
    /// The item's template entry, the id inside `GetInventoryItemLink`'s link.
    pub item_id: u32,
    /// The item object's guid, which an equipment set records; 0 for an inspected unit's.
    pub guid: u64,
    /// The gem item in each socket enchant (slots 2..4), 0 for none.
    pub gems: [u32; 3],
    /// Whether the item may go on an action bar, by the same filter as a bag slot's.
    pub bar_placeable: bool,
    /// Icon texture path (`Interface\Icons\…`); `None` while the template answer is in flight.
    pub icon: Option<String>,
    /// `ITEM_FIELD_STACK_COUNT`, or for the ammo slot the bag-summed carried total.
    pub count: u32,
    /// For a container (`TYPEMASK_CONTAINER`), what `GetInventoryItemCount` pushes: its contents'
    /// summed stacks when its `ItemSubClass.dbc` row has `DisplayFlags & 0x4` (Soul Bag and
    /// quivers), else 0; past 0-based slot `0x16` the binding answers 0 first.
    pub contents_count: Option<u32>,
    /// Item quality 0..6 (`GetInventoryItemQuality`).
    pub quality: i32,
    /// The item's name, once known.
    pub name: Option<String>,
    /// Live durability `(current, max)`, the tooltip's "Durability X / Y" line.
    pub durability: Option<(u32, u32)>,
    /// `ITEM_FIELD_FLAGS`; the alert recompute `0x5e8fe0` reads two bits: `0x10` force-red
    /// (status 2) and `0x08` wrapped (no durability alert).
    pub flags: u32,
    /// Bound at runtime: `ITEM_FIELD_FLAGS & 1`, or an enchant whose `SpellItemEnchantment` row
    /// binds. The tooltip's bind line then says Soulbound.
    pub already_bound: bool,
    /// An `|Hitem:…|h[Name]|h` link once the name is known.
    pub link: Option<String>,
    /// Whether a pending item operation covers this slot (`IsInventoryItemLocked`).
    pub locked: bool,
    /// The item's equip-check facts: class, subclass, `InventoryType` and template flags.
    pub equip: super::EquipFacts,
    /// The resolved `ITEM_FIELD_CREATOR` name, the tooltip's "<Made by %s>" line.
    pub creator: Option<String>,
    /// The resolved enchant slots in slot order. An inspected player's record has all 7 too, but
    /// vmangos fills only PERM and TEMP (`Player.cpp:10594-10595`).
    pub enchants: Vec<super::EnchantView>,
    /// The instance's remaining lifetime in ms; `None` without a timer.
    pub duration_ms: Option<u64>,
}

/// The doll snapshot: 0 ammo, 1..=19 equipment, 20..=23 the equipped bags, as
/// `GetInventorySlotInfo` numbers them; `None` is an empty slot.
pub const INVENTORY_SLOT_COUNT: usize = 24;
pub type InventorySlots = [Option<InvSlotView>; INVENTORY_SLOT_COUNT];

/// The seven bank-bag slots in button order, live-API ids 68..=74; `None` is empty or unbought.
/// They are player-descriptor slots, present whether or not the bank window is open.
pub const BANK_BAG_SLOT_COUNT: usize = 7;
pub type BankBagSlots = [Option<InvSlotView>; BANK_BAG_SLOT_COUNT];

/// A `PaperDollItemFrame.dbc` row: the button name, the texture path and the slot number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaperDollSlotInfo {
    pub name: String,
    pub texture: String,
    pub slot: i32,
}

/// The first row whose button name matches, case-insensitive (`0x5e7dc5`).
pub(super) fn slot_info_by_name<'a>(model: &'a Model, name: &str) -> Option<&'a PaperDollSlotInfo> {
    model
        .paperdoll_item_frame
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
}

pub(super) fn slot_id_by_name(model: &Model, name: &str) -> Option<i64> {
    slot_info_by_name(model, name).map(|r| i64::from(r.slot))
}

/// The last matching row's slot number: `GetInventoryItemsForSlot`'s walk never stops (`0x5e967f`).
pub(super) fn last_slot_id_by_name(model: &Model, name: &str) -> Option<i64> {
    let mut rows = model.paperdoll_item_frame.iter().rev();
    rows.find(|r| r.name.eq_ignore_ascii_case(name))
        .map(|r| i64::from(r.slot))
}

/// The slot reader (`0x5e7c00`), 0-based: a number's `_ftol2` less one (`0x5e7c24`, `0x5e7c2c`),
/// so NaN or a number past the i32 range is `0x7fff_ffff`, off the whitelist; a slot name's row
/// number less one too, where 12340 keeps it a slot higher (`0x5e7c9e`, docs/DEVIATIONS.md),
/// anything else the callers' 0; `None` off the whitelist.
pub(super) fn inventory_slot_arg(lua: &Lua, v: &Value) -> mlua::Result<Option<i32>> {
    let slot0 = match lua.coerce_number(v.clone())? {
        Some(n) => binding_abi::ftol(n).wrapping_sub(1),
        None => match v {
            Value::String(name) => {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                slot_info_by_name(&model, &name.to_string_lossy()).map_or(0, |r| r.slot - 1)
            }
            _ => 0,
        },
    };
    Ok(inventory_slot_reader_accepts(slot0).then_some(slot0))
}

/// [`inventory_slot_arg`] as the live 1-based id, 0 the ammo leg.
pub(super) fn live_slot_arg(lua: &Lua, v: &Value) -> mlua::Result<Option<i64>> {
    Ok(inventory_slot_arg(lua, v)?.map(|slot0| i64::from(slot0) + 1))
}

/// The GlobalStrings key naming equipment slot `slot0` (0..18), the button name upper-cased
/// (`0x622dd0`'s missing lines).
pub(super) fn slot_token(slot0: usize) -> Option<&'static str> {
    const TOKENS: [&str; 19] = [
        "HEADSLOT",
        "NECKSLOT",
        "SHOULDERSLOT",
        "SHIRTSLOT",
        "CHESTSLOT",
        "WAISTSLOT",
        "LEGSSLOT",
        "FEETSLOT",
        "WRISTSLOT",
        "HANDSSLOT",
        "FINGER0SLOT",
        "FINGER1SLOT",
        "TRINKET0SLOT",
        "TRINKET1SLOT",
        "BACKSLOT",
        "MAINHANDSLOT",
        "SECONDARYHANDSLOT",
        "RANGEDSLOT",
        "TABARDSLOT",
    ];
    TOKENS.get(slot0).copied()
}

/// The client's 12 durability-alert regions (`0xa1ce4c`) as live slot ids: stock's 11
/// `INVENTORY_ALERT_STATUS_SLOTS` (`DurabilityFrame.lua:2-12`), then low ammo, which the client
/// table holds as slot -1 and we as the ammo view, slot 0.
const ALERT_SLOTS: [usize; 12] = [1, 3, 5, 6, 7, 8, 9, 10, 16, 17, 18, 0];

/// `GetInventoryAlertStatus` 1, yellow at `INVENTORY_ALERT_COLORS[1]` (`DurabilityFrame.lua:15`).
const ALERT_DAMAGED: u8 = 1;
/// `GetInventoryAlertStatus` 2, red at `INVENTORY_ALERT_COLORS[2]` (`DurabilityFrame.lua:16`).
const ALERT_BROKEN: u8 = 2;
/// The tutorials the alert recompute raises (`0x5e909c`, `0x5e90b7`), 0-based.
const TUTORIAL_BROKEN: u32 = 0x24;
const TUTORIAL_DAMAGED: u32 = 0x23;

/// `GetInventoryItemBroken` (`0x5e9d80`): durability 0 of a nonzero max, never when wrapped
/// (`0x08`); the force-red bit is the alert's alone.
fn slot_is_broken(v: &InvSlotView) -> bool {
    v.item_id != 0 && v.flags & 0x08 == 0 && matches!(v.durability, Some((0, max)) if max > 0)
}

/// One region's status and tutorial (`0x5e8fe0`): 2 when force-red (no tutorial) or broken, 1
/// with 1..=5 durability points left (an absolute count, not a percentage), else 0.
fn alert_status(slot: &Option<InvSlotView>) -> (u8, Option<u32>) {
    let Some(v) = slot.as_ref().filter(|v| v.item_id != 0) else {
        return (0, None);
    };
    if v.flags & 0x10 != 0 {
        return (ALERT_BROKEN, None);
    }
    if v.flags & 0x08 != 0 {
        return (0, None);
    }
    match v.durability {
        Some((0, max)) if max > 0 => (ALERT_BROKEN, Some(TUTORIAL_BROKEN)),
        Some((1..=5, max)) if max > 0 => (ALERT_DAMAGED, Some(TUTORIAL_DAMAGED)),
        _ => (0, None),
    }
}

/// The low-ammo region (`0x5e8fe0`'s slot -1 arm): 1 when the carried ammo is 20 or fewer, else 0.
fn ammo_alert_status(slot: &Option<InvSlotView>) -> u8 {
    match slot.as_ref().filter(|v| v.item_id != 0) {
        Some(v) if v.count <= 20 => ALERT_DAMAGED,
        _ => 0,
    }
}

impl super::UiScript {
    /// Seat `PaperDollItemFrame.dbc`'s rows, the table the slot-name verbs walk.
    pub fn set_paperdoll_item_frame(&self, rows: Vec<PaperDollSlotInfo>) {
        set_field!(self, paperdoll_item_frame, rows);
    }

    /// Whether the VM holds a slot table ([`Self::set_paperdoll_item_frame`]).
    pub fn has_paperdoll_item_frame(&self) -> bool {
        !self.model_ref().paperdoll_item_frame.is_empty()
    }

    /// Push, or clear with `None`, the player's combat-stats snapshot.
    pub fn set_player_combat_stats(&mut self, stats: Option<UnitCombatStats>) {
        set_field!(self, player_combat_stats, stats);
    }

    /// The pet's snapshot; `None` without a pet, so `Unit*("pet")` reads the absent shape.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_pet_combat_stats(&mut self, stats: Option<UnitCombatStats>) {
        set_field!(self, pet_combat_stats, stats);
    }

    /// Push the doll snapshot and run the alert recompute with its events.
    pub fn set_inventory_slots(&mut self, slots: InventorySlots) {
        let (changed, tutorials) = {
            let mut model = self.model_mut();
            model.inventory_slots = slots;
            recompute_inventory_alerts(&mut model)
        };
        for id in tutorials {
            super::tutorial::trigger(self.lua(), id);
        }
        for event in alert_events(changed) {
            self.fire_event(event, vec![]);
        }
    }

    /// The alert recompute over the slots read at the call, `UPDATE_INVENTORY_ALERTS` on a changed status then `UPDATE_INVENTORY_DURABILITY` (`0x5e90d0`).
    pub fn update_inventory_alerts(&mut self) {
        let (changed, tutorials) = recompute_inventory_alerts(&mut self.model_mut());
        for id in tutorials {
            super::tutorial::trigger(self.lua(), id);
        }
        for event in alert_events(changed) {
            self.fire_event(event, vec![]);
        }
    }

    /// Push the seven bank-bag slots. The caller fires `PLAYERBANKSLOTS_CHANGED` for a changed item:
    /// the stock bank buttons repaint only on it and `BANKFRAME_OPENED` (`BankFrame.lua:206-212`).
    pub fn set_bank_bag_slots(&mut self, slots: BankBagSlots) {
        set_field!(self, bank_bag_slots, slots);
    }

    /// Take the `UseInventoryItem` calls out of the call stream; the app sends each as
    /// `CMSG_USE_ITEM`, bag 255 and the 0-based slot.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_inventory_uses(&mut self) -> Vec<u32> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::UseInventoryItem(id) => Some(*id),
            _ => None,
        })
    }
}

/// The 12 alert statuses off the doll snapshot (`0x5e90d0`): whether any status changed, and each
/// region's tutorial in walk order, for the caller to trigger once it lets go of the model.
pub(super) fn recompute_inventory_alerts(model: &mut Model) -> (bool, Vec<u32>) {
    let mut tutorials = Vec::new();
    let mut alerts = [0u8; 12];
    for (i, &slot) in ALERT_SLOTS.iter().enumerate() {
        let view = model.worn_slot(slot);
        alerts[i] = if i == 11 {
            ammo_alert_status(&view)
        } else {
            let (status, tutorial) = alert_status(&view);
            tutorials.extend(tutorial);
            status
        };
    }
    let changed = alerts != model.inventory_alerts;
    model.inventory_alerts = alerts;
    (changed, tutorials)
}

/// The recompute's events (`0x5e90d0`): `UPDATE_INVENTORY_ALERTS` only on a changed status, then
/// `UPDATE_INVENTORY_DURABILITY` every time.
pub(super) fn alert_events(changed: bool) -> impl Iterator<Item = &'static str> {
    changed
        .then_some("UPDATE_INVENTORY_ALERTS")
        .into_iter()
        .chain(["UPDATE_INVENTORY_DURABILITY"])
}

fn with_unit_stats<T>(
    lua: &Lua,
    token: &Option<String>,
    f: impl FnOnce(&UnitCombatStats) -> T,
) -> T {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    // An unresolved token reads zeros throughout, both damage percents too (`0x610860`;
    // `0x61075e`-`0x6107b7` for `UnitRangedDamage`).
    let absent = UnitCombatStats {
        damage_percent: 0.0,
        ranged_damage_percent: 0.0,
        ..UnitCombatStats::default()
    };
    let stats = token.as_deref().and_then(|tok| {
        let guid = model.token_guid(tok);
        if let Some(live) = super::read_live(|l| l.unit_combat_stats(guid.unwrap_or(0))).flatten() {
            return live;
        }
        // No live unit store lent (a fixture test): match resolved guid or literal token.
        let player_guid = model.player_guid();
        let pet_guid = model.token_guid("pet").unwrap_or(0);
        if (player_guid != 0 && guid == Some(player_guid)) || tok.eq_ignore_ascii_case("player") {
            player_combat_stats(&model)
        } else if (pet_guid != 0 && guid == Some(pet_guid)) || tok.eq_ignore_ascii_case("pet") {
            pet_combat_stats(&model)
        } else {
            None
        }
    });
    f(stats.as_ref().unwrap_or(&absent))
}

/// The player's sheet figures read off the active player at the call (`0x610300`, `0x60ddb0`); with no view lent, a test's pushed figures.
pub(super) fn player_combat_stats(model: &Model) -> Option<UnitCombatStats> {
    match super::read_live(|l| l.player_combat_stats()) {
        Some(live) => live,
        None => model.player_combat_stats.clone(),
    }
}

/// The pet page's figures read off the `"pet"` token's unit at the call; where no view holds
/// units, a test's pushed figures.
pub(super) fn pet_combat_stats(model: &Model) -> Option<UnitCombatStats> {
    match super::read_live(|l| l.pet_combat_stats()).flatten() {
        Some(live) => live,
        #[cfg(any(test, feature = "fixtures"))]
        None => model.pet_combat_stats.clone(),
        #[cfg(not(any(test, feature = "fixtures")))]
        None => {
            let _ = model;
            None
        }
    }
}

/// The clamp `UnitDefense` and each hand of `UnitAttackBothHands` apply: a modifier below `-base`
/// becomes `-base`, so the total never reads negative.
fn skill_clamped((base, modifier): (i32, i32)) -> (i64, i64) {
    let base = i64::from(base);
    let modifier = i64::from(modifier);
    (base, if modifier + base < 0 { -base } else { modifier })
}

/// A non-player's `UnitDefense` and `UnitAttackBothHands` answer: the unit class's vtable bodies
/// return level * 5 with a 0 modifier; a creature has no skill block.
fn cgunit_skill(model: &Model, token: &str) -> i64 {
    model.unit(token).map_or(0, |u| i64::from(u.level)) * 5
}

/// The ratings the skill readers add, as 0-based `GetCombatRatingBonus` indices.
const CR_WEAPON_SKILL: usize = 0;
const CR_DEFENSE_SKILL: usize = 1;
const CR_WEAPON_SKILL_HAND: [usize; 3] = [20, 21, 22];

impl UnitCombatStats {
    /// A rating's whole skill points: its percentage less 0.5, stored by `fistp` to nearest even (`0x6de73a`).
    fn rating_skill_points(&self, rating: usize) -> i32 {
        (f64::from(self.combat_rating_bonus[rating]) - 0.5).round_ties_even() as i32
    }

    /// A hand's weapon skill rating plus its own rating, each rounded alone (`0x6e0cba`, `0x6e0db3`).
    fn hand_rating_points(&self, hand: usize) -> i32 {
        self.rating_skill_points(CR_WEAPON_SKILL)
            .saturating_add(self.rating_skill_points(CR_WEAPON_SKILL_HAND[hand]))
    }

    /// `GetSkillLineInfo`'s rank share: the points of the first hand holding `skill_id` (`0x5ce015`).
    pub(super) fn skill_line_rating_points(&self, skill_id: u32) -> i32 {
        self.hand_skill_lines
            .iter()
            .position(|&line| line == skill_id)
            .map_or(0, |hand| self.hand_rating_points(hand))
    }

    /// The defense pair with the defense rating in its modifier (`0x6de725`).
    fn rated_defense(&self) -> (i32, i32) {
        let (base, modifier) = self.defense_skill;
        let points = self.rating_skill_points(CR_DEFENSE_SKILL);
        (base, modifier.saturating_add(points))
    }

    /// A weapon pair with its hand's rating points in the modifier.
    fn rated_weapon(&self, (base, modifier): (i32, i32), hand: usize) -> (i32, i32) {
        (base, modifier.saturating_add(self.hand_rating_points(hand)))
    }
}

/// `token`'s inventory slot, unit-keyed as in the reference so the inspect doll reuses these
/// bindings: `"player"` reads our own items, the inspected unit its public
/// `PLAYER_VISIBLE_ITEM_*` entries, which carry no counts or durability.
/// The ammo record's miss leaves the inventory callback on it (`0x67ca30` with `0x5e7660`), which fires `UNIT_INVENTORY_CHANGED` once it lands.
fn wait_ammo_record(lua: &Lua, ammo: &InvSlotView) {
    if ammo.name.is_none() {
        let mut model = crate::script::model_mut_of(lua);
        super::item_stats::wait_item_record(
            &mut model,
            ammo.item_id,
            super::ItemRecordWait::Inventory,
        );
    }
}

pub(super) fn player_inv_slot(lua: &Lua, token: &Option<String>, slot: i64) -> Option<InvSlotView> {
    let token = token.as_deref()?;
    let idx = usize::try_from(slot).ok()?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    model.inv_slot(token, idx)
}

/// The bank's live-API ids, `BankButtonIDToInvSlotID`'s two bands: 28 vault slots, 7 bag slots.
const BANK_INV_SLOTS: std::ops::RangeInclusive<usize> = 40..=67;
const BANK_BAG_INV_SLOTS: std::ops::RangeInclusive<usize> = 68..=74;

/// The vault's container id; must match `ui_items::BANK_CONTAINER` in the app.
const BANK_CONTAINER: i64 = -1;

/// The keyring's inventory ids: `KeyRingButtonIDToInvSlotID` adds 86 to a 1-based button id
/// (`0x5e7739`), and the slot reader takes 0-based 86..=117 (`0x5e7cd0`).
pub(super) const KEYRING_INV_SLOTS: std::ops::RangeInclusive<usize> = 87..=118;

/// The keyring's container id (`KEYRING_CONTAINER`, `MainMenuBarBagButtons.lua:1`); must match
/// `ui_items::KEYRING_CONTAINER` in the app, which feeds the keys as that container.
const KEYRING_CONTAINER: i64 = -2;

impl Model {
    /// The item `token` exposes at live-API id `slot`, the one routing the `GetInventoryItem*`
    /// getters and `GameTooltip:SetInventoryItem` share. Stock paints the bank through this API
    /// (`BankFrame.lua:35`) and hovers a key through it (`ContainerFrame.lua:616-619`), so the
    /// bank and keyring bands are answered from the container snapshots.
    pub(super) fn inv_slot(&self, token: &str, slot: usize) -> Option<InvSlotView> {
        if token.eq_ignore_ascii_case("player") {
            if let Some(view) = self.bank_inv_slot(slot) {
                return Some(view);
            }
            if KEYRING_INV_SLOTS.contains(&slot) {
                let n = (slot - KEYRING_INV_SLOTS.start() + 1) as u32;
                let keyring = super::container::live_bag(self, KEYRING_CONTAINER)?;
                return keyring.slots.get(&n).map(InvSlotView::from_container_slot);
            }
            return self.worn_slot(slot);
        }
        // Another unit answers only as the inspect target, by guid (`0x5e7a00`), read at the call.
        let Some(target) = super::read_live(|l| l.inspect_target()).flatten() else {
            return self
                .fixture_inspect
                .as_ref()
                .filter(|v| v.unit == token)?
                .slots
                .get(slot)?
                .clone();
        };
        let guid = self.resolve_token(token).ok().flatten()?;
        if guid == 0 || guid != target {
            return None;
        }
        super::read_live(|l| l.inspect_slot(guid, slot)).flatten()?
    }

    /// The player's repair cost at live id `slot`, the vault and keyring bands by their container
    /// slots.
    pub(super) fn inv_repair_cost(&self, slot: usize) -> u32 {
        let at = if BANK_INV_SLOTS.contains(&slot) {
            let n = (slot - BANK_INV_SLOTS.start() + 1) as u32;
            super::RepairAt::Bag(BANK_CONTAINER, n)
        } else if KEYRING_INV_SLOTS.contains(&slot) {
            let n = (slot - KEYRING_INV_SLOTS.start() + 1) as u32;
            super::RepairAt::Bag(KEYRING_CONTAINER, n)
        } else {
            let Ok(slot) = u32::try_from(slot) else {
                return 0;
            };
            super::RepairAt::Worn(slot)
        };
        super::merchant::repair_cost(self, at)
    }

    /// The player's doll id `slot` (0 the ammo, 1..=23) read at the call through the slot reader (`0x5e7c00`); with no view lent, a test's snapshot.
    pub(crate) fn worn_slot(&self, slot: usize) -> Option<InvSlotView> {
        match super::read_live(|l| l.inventory_slot(slot)).flatten() {
            Some(live) => live,
            None => self.inventory_slots.get(slot)?.clone(),
        }
    }

    /// Every doll id's slot read at the call, as [`Self::worn_slot`] reads one.
    pub(crate) fn worn_slots(&self) -> InventorySlots {
        std::array::from_fn(|slot| self.worn_slot(slot))
    }

    /// The player's bank bag slot `i` (0..7) read at the call (`0x5e7c00`); with no view lent, a test's snapshot.
    pub(crate) fn bank_bag(&self, i: usize) -> Option<InvSlotView> {
        match super::read_live(|l| l.bank_bag_slot(i)).flatten() {
            Some(live) => live,
            None => self.bank_bag_slots.get(i)?.clone(),
        }
    }

    fn bank_inv_slot(&self, slot: usize) -> Option<InvSlotView> {
        if BANK_INV_SLOTS.contains(&slot) {
            let vault = super::container::live_bag(self, BANK_CONTAINER)?;
            let n = (slot - BANK_INV_SLOTS.start() + 1) as u32;
            return vault.slots.get(&n).map(InvSlotView::from_container_slot);
        }
        if BANK_BAG_INV_SLOTS.contains(&slot) {
            // A bank bag is a container, not a slot in one, so this band is its own store; stock
            // picks it up and describes it through this API.
            let i = slot - BANK_BAG_INV_SLOTS.start();
            return self.bank_bag(i);
        }
        None
    }
}

/// The inventory-slot reader's whitelist (`0x5e7c00`) on its 0-based slot (`0x5e7cb2`); outside
/// it a verb returns nothing. The backpack's item slots (23..=38) and buyback (74..=85) are
/// container-API slots, not in it.
pub(super) fn inventory_slot_reader_accepts(slot0: i32) -> bool {
    slot0 == -1                            // Lua 0      the ammo leg
        || (0x00..=0x16).contains(&slot0)  // Lua 1..=23   the doll + the four equipped bags
        || (0x27..=0x42).contains(&slot0)  // Lua 40..=67  the bank vault
        || (0x43..=0x49).contains(&slot0)  // Lua 68..=74  the bank bag slots
        || (0x56..=0x75).contains(&slot0) // Lua 87..=118 the keyring (`0x5e7cd0`)
}

fn link_item_name(link: &str) -> Option<String> {
    let (_, rest) = link.split_once("|h[")?;
    let (name, _) = rest.split_once("]|h")?;
    Some(name.to_string())
}

impl InvSlotView {
    /// A container slot seen through the inventory API, for `Model::inv_slot`'s bank band.
    fn from_container_slot(slot: &super::container::ContainerSlot) -> Self {
        InvSlotView {
            item_id: slot.item_id,
            guid: slot.guid,
            gems: slot.gems,
            bar_placeable: slot.bar_placeable,
            icon: slot.texture.clone(),
            count: slot.count,
            quality: slot.quality.map_or(0, |q| q as i32),
            // A container slot has no name, but its link is built from it.
            name: slot.link.as_deref().and_then(link_item_name),
            durability: slot.durability,
            already_bound: slot.already_bound,
            link: slot.link.clone(),
            locked: slot.locked,
            creator: slot.creator.clone(),
            enchants: slot.enchants.clone(),
            // `INVTYPE_BAG` marks a container. The bank vault is past the `0x16` short-circuit, so
            // only `Some` versus `None` matters.
            contents_count: (slot.equip.inventory_type == 18).then_some(0),
            equip: slot.equip,
            ..Default::default()
        }
    }
}

/// The reference's verbatim index-arm strings, pushed: no `Usage:` prefix, the index not
/// interpolated. The pool interleaves the two bindings' strings, so each is fixed by its `push`,
/// never by adjacency.
const STAT_INDEX_ERROR: &str = "Invalid stat index in UnitStat";
const RESISTANCE_INDEX_ERROR: &str = "Invalid resistance index in UnitResistance";
/// The argument-type arm, pushed, for a value neither a number nor a numeric string
/// ([`binding_abi`]).
const STAT_USAGE: &str = "Usage: UnitStat(\"unit\", statIndex)";
const RESISTANCE_USAGE: &str = "Usage: UnitResistance(\"unit\", resistanceIndex)";

/// An attack-power term as `UnitAttackPower` pushes it: `(multiplier + 1.0) * value` in f32,
/// stored by `fistp` to nearest even (`0x610b60`).
fn scaled_power(multiplier: f32, value: i32) -> i64 {
    ((multiplier + 1.0) * value as f32).round_ties_even() as i64
}

/// Register the paper-doll stat/slot globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // UnitStat(unit, 1..=5) (`0x610300`) → (stat, effectiveStat, posBuff, negBuff) of any held
    // unit: `UNIT_FIELD_STAT0+i` raw, then clamped at zero, then `POSSTAT0+i` and `NEGSTAT0+i`. Unlike
    // `UnitResistance` it is not decomposed: stock subtracts the buffs itself
    // (`PaperDollFrame.lua:152`). A bad index raises.
    g.set(
        "UnitStat",
        lua.create_function(|lua, (token, i): (Value, Value)| {
            let token = binding_abi::string_arg(lua, token, STAT_USAGE)?;
            let idx = binding_abi::ftol_arg(lua, i, STAT_USAGE)?.wrapping_sub(1);
            if !(0..5).contains(&idx) {
                return Err(mlua::Error::RuntimeError(STAT_INDEX_ERROR.into()));
            }
            let idx = idx as usize;
            Ok(with_unit_stats(lua, &Some(token), |s| {
                let (raw, pos, neg) = (s.stats[idx], s.stat_pos[idx], s.stat_neg[idx]);
                (
                    i64::from(raw),
                    i64::from(raw.max(0)),
                    i64::from(pos),
                    i64::from(neg),
                )
            }))
        })?,
    )?;

    // UnitResistance(unit, 0..=6) (`0x6101a0`) → (base, resistance, positive, negative), school 0
    // armor. The active player's is split, `base = raw - pos - neg` before the clamp and
    // `resistance = max(raw, 0)`; any other unit's is `(max(raw, 0), max(raw, 0), 0, 0)`.
    g.set(
        "UnitResistance",
        lua.create_function(|lua, (token, school): (Value, Value)| {
            let token = binding_abi::string_arg(lua, token, RESISTANCE_USAGE)?;
            let school = binding_abi::ftol_arg(lua, school, RESISTANCE_USAGE)?;
            if !(0..7).contains(&school) {
                return Err(mlua::Error::RuntimeError(RESISTANCE_INDEX_ERROR.into()));
            }
            let idx = school as usize;
            let is_self = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let me = model.player_guid();
                token.eq_ignore_ascii_case("player")
                    || (me != 0 && model.token_guid(&token) == Some(me))
            };
            Ok(with_unit_stats(lua, &Some(token), |s| {
                if !is_self {
                    let total = i64::from(s.resistances[idx].max(0));
                    return (total, total, 0, 0);
                }
                let (raw, pos, neg) = (
                    s.resistances[idx],
                    s.resistance_pos[idx],
                    s.resistance_neg[idx],
                );
                (
                    i64::from(raw - pos - neg),
                    i64::from(raw.max(0)),
                    i64::from(pos),
                    i64::from(neg),
                )
            }))
        })?,
    )?;

    // UnitArmor(unit) → (base, effectiveArmor, armor, posBuff, negBuff): school 0, effectiveArmor
    // and armor both its clamped total.
    g.set(
        "UnitArmor",
        lua.create_function(|lua, token: Option<String>| {
            Ok(with_unit_stats(lua, &token, |s| {
                let (raw, pos, neg) = (s.resistances[0], s.resistance_pos[0], s.resistance_neg[0]);
                (
                    i64::from(raw - pos - neg),
                    i64::from(raw.max(0)),
                    i64::from(raw.max(0)),
                    i64::from(pos),
                    i64::from(neg),
                )
            }))
        })?,
    )?;

    // UnitDamage(unit) → (minDamage, maxDamage, minOffHandDamage, maxOffHandDamage,
    // physicalBonusPos, physicalBonusNeg, percent): the damage fields verbatim, then school 0's
    // `MOD_DAMAGE_DONE` split, which is inferred, not traced in the reference.
    g.set(
        "UnitDamage",
        lua.create_function(|lua, token: Option<String>| {
            Ok(with_unit_stats(lua, &token, |s| {
                (
                    f64::from(s.min_damage),
                    f64::from(s.max_damage),
                    f64::from(s.min_offhand_damage),
                    f64::from(s.max_offhand_damage),
                    i64::from(s.physical_bonus_pos),
                    i64::from(s.physical_bonus_neg),
                    f64::from(s.damage_percent),
                )
            }))
        })?,
    )?;

    // UnitAttackSpeed(unit) → (mainSpeed, offhandSpeed) in seconds; nil offhand without a weapon.
    g.set(
        "UnitAttackSpeed",
        lua.create_function(|lua, token: Option<String>| {
            Ok(with_unit_stats(lua, &token, |s| {
                (
                    f64::from(s.main_attack_time_ms) / 1000.0,
                    s.has_offhand
                        .then_some(f64::from(s.offhand_attack_time_ms) / 1000.0),
                )
            }))
        })?,
    )?;

    // UnitAttackPower(unit) (`0x610b60`) → (base, posBuff, negBuff): `UNIT_FIELD_ATTACK_POWER`
    // and the signed halves of `_MODS`, each times `_MULTIPLIER + 1` in f32 and rounded to nearest.
    g.set(
        "UnitAttackPower",
        lua.create_function(|lua, token: Option<String>| {
            Ok(with_unit_stats(lua, &token, |s| {
                let m = s.attack_power_multiplier;
                (
                    scaled_power(m, s.attack_power),
                    scaled_power(m, s.attack_power_pos),
                    scaled_power(m, s.attack_power_neg),
                )
            }))
        })?,
    )?;

    // UnitRangedAttackPower(unit) (`0x610ca0`) → (base, posBuff, negBuff), from the ranged fields
    // and the ranged multiplier.
    g.set(
        "UnitRangedAttackPower",
        lua.create_function(|lua, token: Option<String>| {
            Ok(with_unit_stats(lua, &token, |s| {
                let m = s.ranged_attack_power_multiplier;
                (
                    scaled_power(m, s.ranged_attack_power),
                    scaled_power(m, s.ranged_attack_power_pos),
                    scaled_power(m, s.ranged_attack_power_neg),
                )
            }))
        })?,
    )?;

    // UnitAttackBothHands(unit) (`0x610450`) → (mainBase, mainMod, offBase, offMod): resolves the
    // token (`0x60c1f0`), gates on self or our summon, then `[vtbl+0x144]` per hand.
    g.set(
        "UnitAttackBothHands",
        lua.create_function(|lua, token: Option<String>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(tok) = token.as_deref() else {
                return Ok((0, 0, 0, 0));
            };
            let guid = model.token_guid(tok);
            let player_guid = model.player_guid();
            let pet_guid = model.token_guid("pet").unwrap_or(0);
            if (player_guid != 0 && guid == Some(player_guid)) || tok.eq_ignore_ascii_case("player")
            {
                return Ok(player_combat_stats(&model)
                    .as_ref()
                    .map_or((0, 0, 0, 0), |s| {
                        let (mb, mm) = skill_clamped(s.rated_weapon(s.main_weapon_skill, 0));
                        let (ob, om) = skill_clamped(s.rated_weapon(s.offhand_weapon_skill, 1));
                        (mb, mm, ob, om)
                    }));
            }
            let is_own_summon = guid
                .and_then(|g| super::read_live(|l| l.unit_summoned_by_active(g)).flatten())
                .unwrap_or_else(|| {
                    (pet_guid != 0 && guid == Some(pet_guid)) || tok.eq_ignore_ascii_case("pet")
                });
            Ok(if is_own_summon {
                let base = cgunit_skill(&model, tok);
                (base, 0, base, 0)
            } else {
                (0, 0, 0, 0)
            })
        })?,
    )?;

    // UnitRangedAttack(unit) → (base, modifier), the ranged hand's rated pair (`0x6e0d30`), unclamped.
    g.set(
        "UnitRangedAttack",
        lua.create_function(|lua, token: Option<String>| {
            Ok(with_unit_stats(lua, &token, |s| {
                let (base, modifier) = s.rated_weapon(s.ranged_weapon_skill, 2);
                (i64::from(base), i64::from(modifier))
            }))
        })?,
    )?;

    // UnitDefense(unit) (`0x610de0`) → (base, modifier): resolves the token (`0x60c1f0`), gates on
    // self or our summon, then `[vtbl+0x140]`.
    g.set(
        "UnitDefense",
        lua.create_function(|lua, token: Option<String>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(tok) = token.as_deref() else {
                return Ok((0, 0));
            };
            let guid = model.token_guid(tok);
            let player_guid = model.player_guid();
            let pet_guid = model.token_guid("pet").unwrap_or(0);
            if (player_guid != 0 && guid == Some(player_guid)) || tok.eq_ignore_ascii_case("player")
            {
                return Ok(player_combat_stats(&model)
                    .as_ref()
                    .map_or((0, 0), |s| skill_clamped(s.rated_defense())));
            }
            let is_own_summon = guid
                .and_then(|g| super::read_live(|l| l.unit_summoned_by_active(g)).flatten())
                .unwrap_or_else(|| {
                    (pet_guid != 0 && guid == Some(pet_guid)) || tok.eq_ignore_ascii_case("pet")
                });
            Ok(if is_own_summon {
                (cgunit_skill(&model, tok), 0)
            } else {
                (0, 0)
            })
        })?,
    )?;

    // GetDodgeChance(), GetParryChance(), GetBlockChance() → one number each, no unit argument; 0
    // before the field streams.
    for (name, pick) in [
        ("GetDodgeChance", 0usize),
        ("GetParryChance", 1),
        ("GetBlockChance", 2),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, ()| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                Ok(player_combat_stats(&model)
                    .as_ref()
                    .map_or(0.0, |s| match pick {
                        0 => f64::from(s.dodge_percent),
                        1 => f64::from(s.parry_percent),
                        _ => f64::from(s.block_percent),
                    }))
            })?,
        )?;
    }

    // UnitRangedDamage(unit) (`0x610550`) → (speed, minDamage, maxDamage, bonusPos, bonusNeg,
    // percent), taking the ranged weapon's school mods for the active player, `0, 0, 0` for
    // another player, and `0, 0, 1` for a non-player.
    g.set(
        "UnitRangedDamage",
        lua.create_function(|lua, token: Option<String>| {
            Ok(with_unit_stats(lua, &token, |s| {
                (
                    f64::from(s.ranged_attack_time_ms) / 1000.0,
                    f64::from(s.ranged_min_damage),
                    f64::from(s.ranged_max_damage),
                    i64::from(s.ranged_bonus_pos),
                    i64::from(s.ranged_bonus_neg),
                    f64::from(s.ranged_damage_percent),
                )
            }))
        })?,
    )?;

    // HasWandEquipped() → 1 or nil, for the player.
    g.set(
        "HasWandEquipped",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(
                player_combat_stats(&model)
                    .as_ref()
                    .is_some_and(|s| s.has_wand),
            ))
        })?,
    )?;

    // GetInventoryItemTexture(unit, slot) → icon path, or nil until the item's template arrives.
    g.set(
        "GetInventoryItemTexture",
        lua.create_function(|lua, (token, slot): (Option<String>, Value)| {
            let Some(slot) = live_slot_arg(lua, &slot)? else {
                return Ok(Value::Nil);
            };
            let view = player_inv_slot(lua, &token, slot);
            // The ammo leg answers only while some of it is carried (`0x5e9c53`), its record asked with the inventory callback (`0x5e9c69`).
            let view = match view {
                Some(v) if slot == 0 && v.count == 0 => None,
                Some(v) if slot == 0 => {
                    wait_ammo_record(lua, &v);
                    Some(v)
                }
                v => v,
            };
            match view.and_then(|v| v.icon) {
                Some(icon) => Ok(Value::String(lua.create_string(&icon)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // GetInventoryItemLink(unit, slot) → `|cff…|Hitem:…|h[Name]|h|r`, or nil until the template
    // arrives with the name and quality.
    g.set(
        "GetInventoryItemLink",
        lua.create_function(|lua, (token, slot): (Option<String>, Value)| {
            let Some(slot) = live_slot_arg(lua, &slot)? else {
                return Ok(Value::Nil);
            };
            match player_inv_slot(lua, &token, slot).and_then(|v| v.link) {
                Some(link) => Ok(Value::String(lua.create_string(&link)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // The usage line when arg 1 is neither number nor string (`0x5e7d1b`); a slot the reader
    // refuses returns nothing.
    const USAGE_GET_INVENTORY_ITEM_COUNT: &str = "Usage: GetInventoryItemCount(unit, slot)";
    // GetInventoryItemCount(unit, slot): an empty slot pushes 1, a non-container its stack count, a
    // container past 0-based slot `0x16` 0 before any lookup (so a bank bag shows no digit), and an
    // equipped bag its `contents_count`.
    g.set(
        "GetInventoryItemCount",
        lua.create_function(|lua, (unit, slot): (Value, Value)| {
            let token = super::binding_abi::string_arg(lua, unit, USAGE_GET_INVENTORY_ITEM_COUNT)?;
            let Some(slot0) = inventory_slot_arg(lua, &slot)? else {
                return Ok(None);
            };
            let Some(v) = player_inv_slot(lua, &Some(token), i64::from(slot0) + 1) else {
                return Ok(Some(1i64));
            };
            Ok(Some(match v.contents_count {
                None => i64::from(v.count),
                Some(_) if slot0 > 0x16 => 0,
                Some(n) => i64::from(n),
            }))
        })?,
    )?;

    // GetInventoryItemQuality(unit, slot) → 0..6, or nil for an empty slot (the wiki's shape).
    g.set(
        "GetInventoryItemQuality",
        lua.create_function(|lua, (token, slot): (Option<String>, Value)| {
            let Some(slot) = live_slot_arg(lua, &slot)? else {
                return Ok(Value::Nil);
            };
            let view = player_inv_slot(lua, &token, slot);
            // The ammo leg asks its record with the inventory callback (`0x5ea0ca`).
            if let Some(v) = view.as_ref().filter(|_| slot == 0) {
                wait_ammo_record(lua, v);
            }
            match view {
                Some(v) if v.item_id != 0 => Ok(Value::Integer(i64::from(v.quality))),
                _ => Ok(Value::Nil),
            }
        })?,
    )?;

    // GetInventoryItemBroken(unit, slot) → 1 or nil, per `slot_is_broken`.
    g.set(
        "GetInventoryItemBroken",
        lua.create_function(|lua, (token, slot): (Option<String>, Value)| {
            let Some(slot) = live_slot_arg(lua, &slot)? else {
                return Ok(Value::Nil);
            };
            match player_inv_slot(lua, &token, slot) {
                Some(v) if slot_is_broken(&v) => Ok(Value::Integer(1)),
                _ => Ok(Value::Nil),
            }
        })?,
    )?;

    // GetInventoryItemDurability(slot) (`0x5ea170`) → (current, max) of the player's item, nothing
    // for the ammo slot, a slot the reader refuses, an empty slot or a zero max; a non-number raises.
    g.set(
        "GetInventoryItemDurability",
        lua.create_function(|lua, slot: Value| {
            let slot0 =
                binding_abi::ftol_arg(lua, slot, "Usage: GetInventoryItemDurability(slot)")?
                    .wrapping_sub(1);
            if slot0 == -1 || !inventory_slot_reader_accepts(slot0) {
                return Ok(mlua::MultiValue::new());
            }
            let player = Some("player".to_string());
            match player_inv_slot(lua, &player, i64::from(slot0) + 1).and_then(|v| v.durability) {
                Some((cur, max)) if max > 0 => (i64::from(cur), i64::from(max)).into_lua_multi(lua),
                _ => Ok(mlua::MultiValue::new()),
            }
        })?,
    )?;

    // GetInventoryItemCooldown(unit, slot) (`0x5e7e60`) → start, duration, enable. The usage line
    // when arg 1 is neither number nor string (`0x5e7d1b`), nothing for a slot the reader refuses,
    // and `0, 0, 0` for the ammo slot (`0x5e7e8e`) or a unit that is neither our player nor the
    // inspect target (`0x5e7a00`); the rest is the slot's item read at the call
    // ([`LiveState::inventory_item_cooldown`]). Stock calls it on every slot update
    // (`PaperDollFrame.lua:691`).
    const USAGE_GET_INVENTORY_ITEM_COOLDOWN: &str = "Usage: GetInventoryItemCooldown(unit, slot)";
    g.set(
        "GetInventoryItemCooldown",
        lua.create_function(|lua, (unit, slot): (Value, Value)| {
            let token =
                super::binding_abi::string_arg(lua, unit, USAGE_GET_INVENTORY_ITEM_COOLDOWN)?;
            let Some(slot0) = inventory_slot_arg(lua, &slot)? else {
                return Ok(mlua::MultiValue::new());
            };
            let model = crate::script::model_mut_of(lua);
            let off = (0.0f64, 0.0f64, 0i64);
            let Ok(slot0) = u8::try_from(slot0) else {
                return off.into_lua_multi(lua);
            };
            let guid = model.resolve_token(&token).ok().flatten().unwrap_or(0);
            let (anchor, ui_now) = (model.clock_wall.get(), model.now);
            drop(model);
            let answer = super::read_live(|l| {
                let ours = guid != 0
                    && (l.active_player() == Some(guid) || l.inspect_target() == Some(guid));
                if ours {
                    l.inventory_item_cooldown(guid, slot0, anchor, ui_now)
                } else {
                    None
                }
            })
            .flatten();
            match answer {
                Some(super::InventoryItemCooldown::History(Some((
                    start_ms,
                    duration_ms,
                    enabled,
                )))) => (
                    start_ms as f64 / 1000.0,
                    f64::from(duration_ms) / 1000.0,
                    i64::from(enabled),
                )
                    .into_lua_multi(lua),
                Some(super::InventoryItemCooldown::History(None)) => {
                    (0.0f64, 0.0f64, 1i64).into_lua_multi(lua)
                }
                Some(super::InventoryItemCooldown::Off) | None => off.into_lua_multi(lua),
            }
        })?,
    )?;

    // GetInventoryAlertStatus(index) → the status of region 1..=12: 0 none, 3 damaged or low ammo,
    // 4 broken.
    g.set(
        "GetInventoryAlertStatus",
        lua.create_function(|lua, index: NumArg| {
            // `is-number` or the usage error, the inline cast's low dword less 1, tested unsigned
            // (`0x5e7feb`).
            let index =
                super::binding_abi::chop_arg(lua, index, "Usage: GetInventoryAlertStatus(index)")?
                    as u32 as usize;
            let model = crate::script::model_mut_of(lua);
            Ok(if (1..=12).contains(&index) {
                i64::from(model.inventory_alerts[index - 1])
            } else {
                0
            })
        })?,
    )?;

    // OffhandHasWeapon() → 1 or nil: whether the off hand holds a weapon (item class 2).
    g.set(
        "OffhandHasWeapon",
        lua.create_function(|lua, (): ()| {
            let model = crate::script::model_mut_of(lua);
            let is_weapon = model
                .worn_slot(17)
                .filter(|v| v.item_id != 0)
                .and_then(|v| super::item_stats::item_record(&model, v.item_id))
                .is_some_and(|t| t.class == 2);
            Ok(is_weapon.then_some(1i64))
        })?,
    )?;

    // GetInventorySlotInfo(slotName) (`0x5e7d60`) → (slotId, textureName, checkRelic) off the
    // first `PaperDollItemFrame.dbc` row of that name.
    // `checkRelic` is a property of the slot; stock pairs it with `UnitHasRelicSlot("player")`
    // (`PaperDollFrame.lua:680`, `:744`).
    g.set(
        "GetInventorySlotInfo",
        lua.create_function(|lua, name: String| {
            let model = crate::script::model_mut_of(lua);
            let Some(row) = slot_info_by_name(&model, &name) else {
                // An unknown name raises, never nil; the string is the reference's, verbatim.
                return Err(mlua::Error::runtime(
                    "Invalid inventory slot in GetInventorySlotInfo",
                ));
            };
            Ok((
                i64::from(row.slot),
                // The row's string as it stands (`0x5e7e07`).
                Value::String(lua.create_string(&row.texture)?),
                // `checkRelic`: the number 1 for `RangedSlot` only, not a boolean.
                if row.slot == 18 {
                    Value::Integer(1)
                } else {
                    Value::Nil
                },
            ))
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        weapon_subclass_skill, RESISTANCE_INDEX_ERROR, SKILL_UNARMED, STAT_INDEX_ERROR, STAT_USAGE,
    };
    use crate::script::{InvSlotView, UiScript, UnitCombatStats};

    /// A filled snapshot exercising every field the bindings read.
    fn stats() -> UnitCombatStats {
        UnitCombatStats {
            stats: [25, 20, 22, 10, 11],
            stat_pos: [4, 0, 0, 0, 0],
            stat_neg: [0, -2, 0, 0, 0],
            resistances: [150, 0, 20, 0, 0, 0, -5],
            resistance_pos: [30, 0, 25, 0, 0, 0, 0],
            resistance_neg: [-10, 0, -5, 0, 0, 0, -5],
            min_damage: 12.5,
            max_damage: 19.5,
            min_offhand_damage: 5.0,
            max_offhand_damage: 9.0,
            physical_bonus_pos: 25,
            physical_bonus_neg: -3,
            damage_percent: 1.1,
            ranged_bonus_pos: 25,
            ranged_bonus_neg: -3,
            ranged_damage_percent: 1.1,
            main_attack_time_ms: 2900,
            offhand_attack_time_ms: 1500,
            has_offhand: false,
            attack_power: 78,
            attack_power_pos: 30,
            attack_power_neg: -10,
            ranged_attack_power: 52,
            ranged_attack_power_pos: 0,
            ranged_attack_power_neg: -3,
            ranged_attack_time_ms: 2800,
            ranged_min_damage: 31.0,
            ranged_max_damage: 47.0,
            main_weapon_skill: (25, 2),
            offhand_weapon_skill: (20, 0),
            ranged_weapon_skill: (18, 0),
            defense_skill: (55, 4),
            has_wand: false,
            dodge_percent: 0.0,
            parry_percent: 0.0,
            block_percent: 0.0,
            ..Default::default()
        }
    }

    /// A pet's snapshot: the UNIT fields filled, the PLAYER-block ones at their defaults.
    fn pet_stats() -> UnitCombatStats {
        UnitCombatStats {
            stats: [63, 45, 68, 32, 42],
            resistances: [1810, 0, 15, 0, 0, 0, 0],
            min_damage: 30.5,
            max_damage: 44.5,
            main_attack_time_ms: 2000,
            attack_power: 178,
            attack_power_pos: 12,
            attack_power_neg: -4,
            ..Default::default()
        }
    }

    #[test]
    fn weapon_skill_table_matches_vmangos_item_cpp() {
        // The populated rows (Item.cpp:700-707).
        assert_eq!(weapon_subclass_skill(0), Some(44)); // axe
        assert_eq!(weapon_subclass_skill(1), Some(172)); // 2h axe
        assert_eq!(weapon_subclass_skill(2), Some(45)); // bow
        assert_eq!(weapon_subclass_skill(3), Some(46)); // gun
        assert_eq!(weapon_subclass_skill(4), Some(54)); // mace
        assert_eq!(weapon_subclass_skill(5), Some(160)); // 2h mace
        assert_eq!(weapon_subclass_skill(6), Some(229)); // polearm
        assert_eq!(weapon_subclass_skill(7), Some(43)); // sword
        assert_eq!(weapon_subclass_skill(8), Some(55)); // 2h sword
        assert_eq!(weapon_subclass_skill(10), Some(136)); // staff
        assert_eq!(weapon_subclass_skill(13), Some(SKILL_UNARMED)); // fist
        assert_eq!(weapon_subclass_skill(15), Some(173)); // dagger
        assert_eq!(weapon_subclass_skill(16), Some(176)); // thrown
        assert_eq!(weapon_subclass_skill(17), Some(253)); // spear
        assert_eq!(weapon_subclass_skill(18), Some(226)); // crossbow
        assert_eq!(weapon_subclass_skill(19), Some(228)); // wand
        assert_eq!(weapon_subclass_skill(20), Some(356)); // fishing pole
        for sub in [9u32, 11, 12, 14, 21, 100] {
            assert_eq!(weapon_subclass_skill(sub), None, "subclass {sub}");
        }
    }

    /// The values are exact in `f32`, so the assertions compare equal.
    #[test]
    fn the_avoidance_verbs_are_player_implicit_and_answer_one_number() {
        let mut s = UiScript::new().unwrap();
        // Before anything streams: 0, not nil.
        assert_eq!(s.eval::<f64>("return GetDodgeChance()").unwrap(), 0.0);
        s.set_player_combat_stats(Some(UnitCombatStats {
            dodge_percent: 5.25,
            parry_percent: 3.5,
            block_percent: 2.75,
            ..stats()
        }));
        assert_eq!(s.eval::<f64>("return GetDodgeChance()").unwrap(), 5.25);
        assert_eq!(s.eval::<f64>("return GetParryChance()").unwrap(), 3.5);
        assert_eq!(s.eval::<f64>("return GetBlockChance()").unwrap(), 2.75);
        // One return, and a unit argument is ignored.
        assert_eq!(
            s.eval::<i64>("local a, b = GetDodgeChance() return b == nil and 1 or 2")
                .unwrap(),
            1
        );
        assert_eq!(
            s.eval::<f64>(r#"return GetDodgeChance("target")"#).unwrap(),
            5.25
        );
    }

    #[test]
    fn unit_stat_serves_the_raw_field_twice_and_the_buff_split() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(stats()));
        // Str: raw 25 in both first slots; stock subtracts the +4 itself.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("player", 1)"#)
                .unwrap(),
            (25, 25, 4, 0)
        );
        // Agi: raw 20 with a −2 debuff.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("player", 2)"#)
                .unwrap(),
            (20, 20, 0, -2)
        );
        // Only the second return is clamped.
        s.set_player_combat_stats(Some(UnitCombatStats {
            stats: [-3, 20, 22, 10, 11],
            ..stats()
        }));
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("player", 1)"#)
                .unwrap(),
            (-3, 0, 4, 0)
        );
        s.set_player_combat_stats(Some(stats()));
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("target", 1)"#)
                .unwrap(),
            (0, 0, 0, 0)
        );
    }

    /// The index truncates toward zero (`_ftol`) ahead of the range test: 1.9 is stat 1, while 0.5
    /// and any negative raise.
    #[test]
    fn an_out_of_range_stat_index_raises_the_references_own_string() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(stats()));
        for arg in ["6", "0", "-3", "0.5", "-0.5"] {
            let err = s
                .eval::<(i64, i64, i64, i64)>(&format!(r#"return UnitStat("player", {arg})"#))
                .unwrap_err();
            let msg = format!("{err}");
            assert!(
                msg.contains(STAT_INDEX_ERROR),
                "UnitStat(\"player\", {arg}) must raise {STAT_INDEX_ERROR:?}, got {msg:?}"
            );
            assert!(!msg.contains("Usage:"), "no Usage: prefix on the index arm");
        }
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("player", 1.9)"#)
                .unwrap(),
            (25, 25, 4, 0)
        );
        // A numeric string is a number.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("player", "2")"#)
                .unwrap(),
            (20, 20, 0, -2)
        );
        // Anything else takes the Usage arm.
        for arg in ["nil", "{}", "true", r#""abc""#] {
            let msg = format!(
                "{}",
                s.eval::<(i64, i64, i64, i64)>(&format!(r#"return UnitStat("player", {arg})"#))
                    .unwrap_err()
            );
            assert!(
                msg.contains(STAT_USAGE) && !msg.contains(STAT_INDEX_ERROR),
                "UnitStat(\"player\", {arg}) must take the Usage arm, got {msg:?}"
            );
        }
        // A missing unit fails the same way: the reference sees neither number nor string.
        assert!(format!(
            "{}",
            s.eval::<i64>(r#"return UnitStat(nil, 1)"#).unwrap_err()
        )
        .contains(STAT_USAGE));
    }

    #[test]
    fn unit_resistance_and_armor_decompose_school_zero() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(stats()));
        // Armor (school 0): 150 total, +30/−10 → base 130.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitResistance("player", 0)"#)
                .unwrap(),
            (130, 150, 30, -10)
        );
        // Fire (school 2): 20 total, +25/−5 → base 0.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitResistance("player", 2)"#)
                .unwrap(),
            (0, 20, 25, -5)
        );
        // Arcane cursed to −5: the displayed total clamps to 0, `base` keeps the pre-clamp split.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitResistance("player", 6)"#)
                .unwrap(),
            (0, 0, 0, -5)
        );
        // UnitArmor is school 0, effectiveArmor = armor = the total.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64, i64)>(r#"return UnitArmor("player")"#)
                .unwrap(),
            (130, 150, 150, 30, -10)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64, i64)>(r#"return UnitArmor("target")"#)
                .unwrap(),
            (0, 0, 0, 0, 0)
        );
        // Out of range raises `UnitResistance`'s own string, not the adjacent `UnitStat` one.
        for arg in ["7", "-1"] {
            let msg = format!(
                "{}",
                s.eval::<(i64, i64, i64, i64)>(&format!(
                    r#"return UnitResistance("player", {arg})"#
                ))
                .unwrap_err()
            );
            assert!(
                msg.contains(RESISTANCE_INDEX_ERROR) && !msg.contains("UnitStat"),
                "UnitResistance(\"player\", {arg}) must raise {RESISTANCE_INDEX_ERROR:?}, got {msg:?}"
            );
        }
        // School 0 is in range, unlike `UnitStat`'s index 0.
        assert!(s
            .eval::<(i64, i64, i64, i64)>(r#"return UnitResistance("player", 0)"#)
            .is_ok());
    }

    #[test]
    fn unit_damage_and_attack_speed_read_the_snapshot() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(stats()));
        assert_eq!(
            s.eval::<(f64, f64, f64, f64, i64, i64, f64)>(r#"return UnitDamage("player")"#)
                .unwrap(),
            (12.5, 19.5, 5.0, 9.0, 25, -3, f64::from(1.1f32))
        );
        // No off-hand weapon: the second return is nil.
        assert!(s
            .eval::<bool>(r#"local m, o = UnitAttackSpeed("player") return m == 2.9 and o == nil"#)
            .unwrap());
        s.set_player_combat_stats(Some(UnitCombatStats {
            has_offhand: true,
            ..stats()
        }));
        assert_eq!(
            s.eval::<(f64, f64)>(r#"return UnitAttackSpeed("player")"#)
                .unwrap(),
            (2.9, 1.5)
        );
        // Another token naming no unit, or no snapshot: seven zeros (`0x610860`).
        assert_eq!(
            s.eval::<(f64, f64, f64, f64, i64, i64, f64)>(r#"return UnitDamage("target")"#)
                .unwrap(),
            (0.0, 0.0, 0.0, 0.0, 0, 0, 0.0)
        );
        let fresh = UiScript::new().unwrap();
        assert_eq!(
            fresh
                .eval::<(f64, f64, f64, f64, i64, i64, f64)>(r#"return UnitDamage("player")"#)
                .unwrap(),
            (0.0, 0.0, 0.0, 0.0, 0, 0, 0.0)
        );
    }

    #[test]
    fn attack_power_and_weapon_skill_bindings_serve_the_pairs() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(stats()));
        assert_eq!(
            s.eval::<(i64, i64, i64)>(r#"return UnitAttackPower("player")"#)
                .unwrap(),
            (78, 30, -10)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64)>(r#"return UnitRangedAttackPower("player")"#)
                .unwrap(),
            (52, 0, -3)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitAttackBothHands("player")"#)
                .unwrap(),
            (25, 2, 20, 0),
            "FOUR values, one pair per hand"
        );
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitRangedAttack("player")"#)
                .unwrap(),
            (18, 0)
        );
        assert_eq!(
            s.eval::<(f64, f64, f64, i64, i64, f64)>(r#"return UnitRangedDamage("player")"#)
                .unwrap(),
            (2.8, 31.0, 47.0, 25, -3, f64::from(1.1f32))
        );
        // A token naming no unit: six zeros, the percent too (`0x61075e`-`0x6107b7`).
        assert_eq!(
            s.eval::<(f64, f64, f64, i64, i64, f64)>(r#"return UnitRangedDamage("target")"#)
                .unwrap(),
            (0.0, 0.0, 0.0, 0, 0, 0.0)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64)>(r#"return UnitAttackPower("target")"#)
                .unwrap(),
            (0, 0, 0)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitAttackBothHands("target")"#)
                .unwrap(),
            (0, 0, 0, 0)
        );
    }

    /// `UnitDefense` and `UnitAttackBothHands` fork through the unit's vtable to a creature body;
    /// `UnitRangedAttack` is a direct call gated on the PLAYER typemask, so a pet gets zeros.
    #[test]
    fn ranged_attack_gives_a_pet_zeros_where_defense_gives_it_level_times_five() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(stats()));
        s.set_pet_combat_stats(Some(pet_stats()));
        s.set_unit(
            "pet",
            Some(super::super::UnitState {
                exists: true,
                level: 60,
                ..Default::default()
            }),
        );
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitDefense("pet")"#)
                .unwrap(),
            (300, 0),
            "the vtable fork: level * 5"
        );
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitRangedAttack("pet")"#)
                .unwrap(),
            (0, 0),
            "no fork, no fallback body — a pet fails the PLAYER typemask and gets zeros"
        );
        // Another player gets zeros too.
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitRangedAttack("target")"#)
                .unwrap(),
            (0, 0)
        );
    }

    /// The reference pushes `(base0, mod0, base1, mod1)`, one pair per hand.
    #[test]
    fn attack_both_hands_answers_a_pair_per_hand() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(UnitCombatStats {
            main_weapon_skill: (300, 5),
            offhand_weapon_skill: (275, -12),
            ..stats()
        }));
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitAttackBothHands("player")"#)
                .unwrap(),
            (300, 5, 275, -12),
            "each hand's own skill line, in hand order"
        );
        // The per-hand clamp, which `UnitDefense` shares.
        s.set_player_combat_stats(Some(UnitCombatStats {
            main_weapon_skill: (40, -100),
            offhand_weapon_skill: (40, -40),
            defense_skill: (30, -90),
            ..stats()
        }));
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitAttackBothHands("player")"#)
                .unwrap(),
            (40, -40, 40, -40),
            "a debuff deeper than the skill reads as reduced-to-0, never a negative total"
        );
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitDefense("player")"#)
                .unwrap(),
            (30, -30),
            "the same clamp, the same law"
        );
    }

    /// A snapshot with `(index, percent)` rating bonuses over `stats()`.
    fn rated(bonuses: &[(usize, f32)]) -> UnitCombatStats {
        let mut s = stats();
        for &(i, percent) in bonuses {
            s.combat_rating_bonus[i] = percent;
        }
        s
    }

    fn defense(s: &mut UiScript) -> (i64, i64) {
        s.eval(r#"return UnitDefense("player")"#).unwrap()
    }

    /// `UnitDefense` adds the defense rating as percent less 0.5, rounded to nearest even.
    #[test]
    fn defense_takes_the_rating_less_a_half_rounded_to_even() {
        let mut s = UiScript::new().unwrap();
        for (percent, points) in [
            (0.0, 0),    // -0.5 ties to 0
            (0.4, 0),    // -0.1
            (1.0, 0),    // 0.5 ties to 0
            (2.0, 2),    // 1.5 ties to 2
            (3.0, 2),    // 2.5 ties to 2
            (30.7, 30),  // 30.2
            (30.9, 30),  // 30.4
            (31.25, 31), // 30.75
            (32.0, 32),  // 31.5 ties to 32
        ] {
            s.set_player_combat_stats(Some(rated(&[(1, percent)])));
            assert_eq!(defense(&mut s), (55, 4 + points), "at {percent}%");
        }
        // The weapon ratings are not defense's.
        s.set_player_combat_stats(Some(rated(&[(0, 40.0), (20, 40.0)])));
        assert_eq!(defense(&mut s), (55, 4));
    }

    /// The modifier clamp runs on the rated modifier.
    #[test]
    fn the_skill_clamp_runs_after_the_rating() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(UnitCombatStats {
            defense_skill: (30, -90),
            ..rated(&[(1, 41.0)])
        }));
        assert_eq!(defense(&mut s), (30, -30), "-90 + 40 is still below -30");
        s.set_player_combat_stats(Some(UnitCombatStats {
            defense_skill: (30, -40),
            ..rated(&[(1, 41.0)])
        }));
        assert_eq!(defense(&mut s), (30, 0), "-40 + 40 stays unclamped");
    }

    /// Hand 0 adds weapon skill and main hand, hand 1 weapon skill and off hand, each rounded alone.
    #[test]
    fn attack_both_hands_takes_the_weapon_and_the_hand_rating() {
        let mut s = UiScript::new().unwrap();
        // Weapon skill 2.5 rounds to 2, main 4.0 to 4 (3.5), off 6.0 to 6 (5.5), ranged is not read.
        s.set_player_combat_stats(Some(rated(&[
            (0, 2.5),
            (1, 90.0),
            (20, 4.0),
            (21, 6.0),
            (22, 50.0),
        ])));
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitAttackBothHands("player")"#)
                .unwrap(),
            (25, 2 + 2 + 4, 20, 2 + 6)
        );
    }

    /// The ranged hand adds weapon skill and ranged, with no clamp; a pet's pair stays bare.
    #[test]
    fn ranged_attack_takes_the_weapon_and_the_ranged_rating() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(rated(&[(0, 2.5), (20, 40.0), (21, 40.0), (22, 8.0)])));
        s.set_pet_combat_stats(Some(pet_stats()));
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitRangedAttack("player")"#)
                .unwrap(),
            (18, 2 + 8)
        );
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitRangedAttack("pet")"#)
                .unwrap(),
            (0, 0)
        );
        s.set_player_combat_stats(Some(UnitCombatStats {
            ranged_weapon_skill: (18, -100),
            ..rated(&[(22, 8.0)])
        }));
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitRangedAttack("player")"#)
                .unwrap(),
            (18, -92),
            "unlike the other two, the ranged reader has no clamp"
        );
    }

    #[test]
    fn the_pet_token_reads_the_pet_snapshot_and_only_it() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(stats()));
        s.set_pet_combat_stats(Some(pet_stats()));

        // Stamina: the pet's 68, the player's 22.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("pet", 3)"#)
                .unwrap(),
            (68, 68, 0, 0)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("player", 3)"#)
                .unwrap(),
            (22, 22, 0, 0)
        );
        // Str, where the player carries a buff the pet must not inherit.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("pet", 1)"#)
                .unwrap(),
            (63, 63, 0, 0)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("player", 1)"#)
                .unwrap(),
            (25, 25, 4, 0)
        );
        // Fire resistance: the pet's 15, the player's 20 (+25/−5).
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitResistance("pet", 2)"#)
                .unwrap(),
            (15, 15, 0, 0)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitResistance("player", 2)"#)
                .unwrap(),
            (0, 20, 25, -5)
        );
        // UnitArmor (school 0): the pet's 1810 undecomposed, the player's 150 split.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64, i64)>(r#"return UnitArmor("pet")"#)
                .unwrap(),
            (1810, 1810, 1810, 0, 0)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64, i64)>(r#"return UnitArmor("player")"#)
                .unwrap(),
            (130, 150, 150, 30, -10)
        );
        // The rest routes too; the pet's `percent` stays 1.0.
        assert_eq!(
            s.eval::<(f64, f64, f64, f64, i64, i64, f64)>(r#"return UnitDamage("pet")"#)
                .unwrap(),
            (30.5, 44.5, 0.0, 0.0, 0, 0, 1.0)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64)>(r#"return UnitAttackPower("pet")"#)
                .unwrap(),
            (178, 12, -4)
        );
        assert!(s
            .eval::<bool>(r#"local m, o = UnitAttackSpeed("pet") return m == 2.0 and o == nil"#)
            .unwrap());

        // A third token is still the absent shape.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("target", 1)"#)
                .unwrap(),
            (0, 0, 0, 0)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64, i64)>(r#"return UnitArmor("target")"#)
                .unwrap(),
            (0, 0, 0, 0, 0)
        );
        // So is `"pet"` once the pet is dismissed (the feed pushes `None`).
        s.set_pet_combat_stats(None);
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("pet", 1)"#)
                .unwrap(),
            (0, 0, 0, 0)
        );
        assert_eq!(
            s.eval::<(f64, f64, f64, f64, i64, i64, f64)>(r#"return UnitDamage("pet")"#)
                .unwrap(),
            (0.0, 0.0, 0.0, 0.0, 0, 0, 0.0)
        );
        // The player's is untouched by any of it.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("player", 1)"#)
                .unwrap(),
            (25, 25, 4, 0)
        );
    }

    /// The vtable fork: the player's skill pair, a pet's level * 5 with a 0 modifier;
    /// `UnitAttackBothHands` takes the same fork.
    #[test]
    fn unit_defense_forks_the_player_skill_from_a_pets_level_times_five() {
        let mut s = UiScript::new().unwrap();
        s.set_player_combat_stats(Some(stats()));
        s.set_pet_combat_stats(Some(pet_stats()));
        s.set_unit(
            "pet",
            Some(super::super::UnitState {
                exists: true,
                level: 60,
                ..Default::default()
            }),
        );
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitDefense("player")"#)
                .unwrap(),
            (55, 4)
        );
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitDefense("pet")"#)
                .unwrap(),
            (300, 0),
            "a level-60 pet: level * 5, modifier flat 0"
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitAttackBothHands("pet")"#)
                .unwrap(),
            (300, 0, 300, 0),
            "the Attack row takes the same fork — and ignores its hand index, so both pairs match"
        );
        // The pet's snapshot carries neither pair; the numbers above come from its level.
        assert_eq!(pet_stats().defense_skill, (0, 0));
        assert_eq!(pet_stats().main_weapon_skill, (0, 0));
        // A pet with no level fed yet reads 0.
        s.set_unit("pet", None);
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitDefense("pet")"#)
                .unwrap(),
            (0, 0)
        );
        // A token failing the SELF-or-SUMMONEDBY gate gets zeros, not its level.
        s.set_unit(
            "target",
            Some(super::super::UnitState {
                exists: true,
                level: 63,
                ..Default::default()
            }),
        );
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitDefense("target")"#)
                .unwrap(),
            (0, 0)
        );
        // A negative modifier survives; stock paints it red.
        s.set_player_combat_stats(Some(UnitCombatStats {
            defense_skill: (300, -25),
            ..stats()
        }));
        assert_eq!(
            s.eval::<(i64, i64)>(r#"return UnitDefense("player")"#)
                .unwrap(),
            (300, -25)
        );
    }

    #[test]
    fn has_wand_equipped_reads_the_flag() {
        let mut s = UiScript::new().unwrap();
        assert!(!s.eval::<bool>("return HasWandEquipped()").unwrap());
        s.set_player_combat_stats(Some(UnitCombatStats {
            has_wand: true,
            ..stats()
        }));
        assert!(s.eval::<bool>("return HasWandEquipped()").unwrap());
    }

    /// The reference's container fork: an equipped quiver counts its arrows, a plain bag 0, and any
    /// container in a bank bag slot 0 before the DBC is read.
    #[test]
    fn get_inventory_item_count_forks_on_the_container_bit_and_the_slot() {
        let mut s = UiScript::new().unwrap();
        let bag = |contents: Option<u32>| {
            Some(InvSlotView {
                item_id: 4496,
                count: 1,
                contents_count: contents,
                ..Default::default()
            })
        };
        let mut slots: crate::script::InventorySlots = Default::default();
        slots[20] = bag(Some(162)); // a quiver: the gate is set, the sum is its arrows
        slots[21] = bag(Some(0)); // a plain bag: the gate is clear
        slots[22] = Some(InvSlotView {
            item_id: 2263,
            count: 7,
            ..Default::default()
        }); // not a container at all
        s.set_inventory_slots(slots);
        let mut bank: crate::script::BankBagSlots = Default::default();
        bank[0] = bag(Some(162)); // the very same quiver, in a bank bag slot
        s.set_bank_bag_slots(bank);

        let count = |slot: i64| {
            s.eval::<i64>(&format!(
                r#"return GetInventoryItemCount("player", {slot})"#
            ))
            .unwrap()
        };
        assert_eq!(count(20), 162, "a quiver counts what is inside it");
        assert_eq!(
            count(21),
            0,
            "a plain bag counts nothing — not its own stack"
        );
        assert_eq!(count(22), 7, "an ordinary item is still its stack count");
        assert_eq!(
            count(68),
            0,
            "0-based 67 is past 0x16: every container short-circuits, quiver or not"
        );

        // A slot the reader refuses returns nothing. The backpack's item slots (Lua 24..=39) are
        // outside the whitelist.
        let err = |code: &str| s.run(code).unwrap_err().to_string();
        let slot_count = |args: &str| {
            s.eval::<Option<i64>>(&format!("return GetInventoryItemCount({args})"))
                .unwrap()
        };
        assert_eq!(slot_count(r#""player", 30"#), None, "the backpack band");
        assert_eq!(slot_count(r#""player", 200"#), None, "past the keyring");
        assert_eq!(
            slot_count(r#""player", {}"#),
            Some(1),
            "a non-number reads as slot 1"
        );
        assert!(
            err("GetInventoryItemCount({}, 1)")
                .contains("Usage: GetInventoryItemCount(unit, slot)"),
            "…and only a bad unit takes the Usage string"
        );
        assert_eq!(
            count(0),
            1,
            "the ammo pseudo-slot (0-based -1) is in the whitelist, so it ANSWERS — and with no \
             ammo seated the answer is the empty one, which is 1"
        );
    }

    /// The item id in `GetInventoryItemLink("player", slot)`'s link, 1.12's only road to it.
    fn link_id(slot: &str) -> String {
        format!(
            r#"local _, _, id = string.find(GetInventoryItemLink("player", {slot}), "item:(%d+)")
               return tonumber(id)"#
        )
    }

    #[test]
    fn inventory_item_bindings_serve_occupied_empty_and_absent_shapes() {
        let mut s = UiScript::new().unwrap();
        let mut slots: crate::script::InventorySlots = Default::default();
        // Head (slot 1) occupied; ammo (slot 0) with a bag-summed count; the rest empty.
        slots[1] = Some(InvSlotView {
            item_id: 2263,
            icon: Some("Interface\\Icons\\INV_Misc_Bandana_01".into()),
            count: 1,
            quality: 2,
            name: Some("Brawler's Harness".into()),
            link: Some("|cff1eff00|Hitem:2263:0:0:0|h[Brawler's Harness]|h|r".into()),
            ..Default::default()
        });
        slots[0] = Some(InvSlotView {
            item_id: 2512,
            icon: Some("Interface\\Icons\\INV_Ammo_Arrow_01".into()),
            count: 200,
            quality: 1,
            name: Some("Rough Arrow".into()),
            link: Some("|cffffffff|Hitem:2512:0:0:0|h[Rough Arrow]|h|r".into()),
            ..Default::default()
        });
        s.set_inventory_slots(slots);

        assert_eq!(s.eval::<i64>(&link_id("1")).unwrap(), 2263);
        assert_eq!(
            s.eval::<String>(r#"return GetInventoryItemTexture("player", 1)"#)
                .unwrap(),
            "Interface\\Icons\\INV_Misc_Bandana_01"
        );
        assert_eq!(
            s.eval::<i64>(r#"return GetInventoryItemCount("player", 1)"#)
                .unwrap(),
            1
        );
        assert_eq!(
            s.eval::<i64>(r#"return GetInventoryItemQuality("player", 1)"#)
                .unwrap(),
            2
        );
        // The ammo slot (0) reads through the same family.
        assert_eq!(s.eval::<i64>(&link_id("0")).unwrap(), 2512);
        assert_eq!(
            s.eval::<i64>(r#"return GetInventoryItemCount("player", 0)"#)
                .unwrap(),
            200
        );
        // An empty slot: nil id, texture and quality, and count 1.
        assert!(s
            .eval::<bool>(r#"return GetInventoryItemLink("player", 5) == nil"#)
            .unwrap());
        assert!(s
            .eval::<bool>(r#"return GetInventoryItemTexture("player", 5) == nil"#)
            .unwrap());
        assert_eq!(
            s.eval::<i64>(r#"return GetInventoryItemCount("player", 5)"#)
                .unwrap(),
            1
        );
        assert!(s
            .eval::<bool>(r#"return GetInventoryItemQuality("player", 5) == nil"#)
            .unwrap());
        // A token with no items behind it: the empty shape.
        assert!(s
            .eval::<bool>(r#"return GetInventoryItemLink("target", 1) == nil"#)
            .unwrap());
        assert_eq!(
            s.eval::<i64>(r#"return GetInventoryItemCount("target", 1)"#)
                .unwrap(),
            1,
            "no item behind the token is the empty answer, and the empty answer is 1"
        );
        // Out-of-range slots: the empty shape, no error.
        assert!(s
            .eval::<bool>(r#"return GetInventoryItemLink("player", 25) == nil"#)
            .unwrap());
        assert!(s
            .eval::<bool>(r#"return GetInventoryItemLink("player", -1) == nil"#)
            .unwrap());
    }

    /// The table's own rows answer: the texture string undecorated, a negative number, the first
    /// of two rows of one name.
    #[test]
    fn get_inventory_slot_info_hands_back_the_row_as_it_stands() {
        let row = |name: &str, texture: &str, slot| super::PaperDollSlotInfo {
            name: name.into(),
            texture: texture.into(),
            slot,
        };
        let s = UiScript::new().unwrap();
        s.set_paperdoll_item_frame(vec![
            row("OddSlot", "Some\\Path\\Art", -3),
            row("oddslot", "Other", 7),
            row("RelicSlot", "", 18),
        ]);
        assert_eq!(
            s.eval::<(i64, String, Option<i64>)>(r#"return GetInventorySlotInfo("ODDSLOT")"#)
                .unwrap(),
            (-3, "Some\\Path\\Art".into(), None)
        );
        assert_eq!(
            s.eval::<(i64, String, Option<i64>)>(r#"return GetInventorySlotInfo("RelicSlot")"#)
                .unwrap(),
            (18, String::new(), Some(1))
        );
        assert!(s
            .eval::<i64>(r#"return GetInventorySlotInfo("HeadSlot")"#)
            .is_err());
    }

    /// The slot reader reads a name as its own slot, as its number (12340 reads the slot after,
    /// `0x5e7c9e`, docs/DEVIATIONS.md); an unknown name and a non-number read as slot 1.
    #[test]
    fn a_slot_name_reads_as_the_slot_it_names() {
        let mut s = UiScript::new().unwrap();
        s.set_paperdoll_item_frame(crate::script::tests::common::paperdoll_rows());
        let mut slots: crate::script::InventorySlots = Default::default();
        slots[1] = Some(InvSlotView {
            item_id: 100,
            ..Default::default()
        });
        slots[2] = Some(InvSlotView {
            item_id: 200,
            ..Default::default()
        });
        s.set_inventory_slots(slots);
        let id = |slot: &str| {
            s.eval::<Option<i64>>(&format!("return GetInventoryItemID('player', {slot})"))
                .unwrap()
        };
        assert_eq!(id("1"), Some(100));
        assert_eq!(id("'1'"), Some(100), "a numeric string is a number");
        assert_eq!(id("'HeadSlot'"), Some(100));
        assert_eq!(id("'headslot'"), Some(100));
        assert_eq!(id("2"), Some(200));
        assert_eq!(id("'NoSuchSlot'"), Some(100));
        assert_eq!(id("{}"), Some(100));
        assert_eq!(id("'Bag12'"), None, "row 75 is off the whitelist");
        assert_eq!(id("30"), None);
    }

    /// The slot reader takes a number's `_ftol2` less one (`0x5e7c24`): NaN and every number past
    /// the i32 range are `0x7fff_ffff`, off the whitelist, where a 64-bit truncation kept the low
    /// 32 bits, so 2^32 + 1 read slot 1 and -2^32 + 2 slot 2. One reader serves every caller:
    /// `GetInventoryItemID` through the live id, `GetInventoryItemCount` and
    /// `GetInventoryItemGems` directly.
    #[test]
    fn the_slot_reader_takes_12340s_ftol() {
        let mut s = UiScript::new().unwrap();
        let mut slots: crate::script::InventorySlots = Default::default();
        slots[1] = Some(InvSlotView {
            item_id: 100,
            count: 1,
            ..Default::default()
        });
        slots[2] = Some(InvSlotView {
            item_id: 200,
            count: 1,
            ..Default::default()
        });
        s.set_inventory_slots(slots);
        for (slot, id) in [
            ("1.9", Some(100)),
            ("'0x2'", Some(200)),
            ("2 ^ 32 + 1", None),
            ("-2 ^ 32 + 2", None),
            ("2 ^ 31 + 1", None),
            ("0 / 0", None),
        ] {
            assert_eq!(
                s.eval::<Option<i64>>(&format!("return GetInventoryItemID('player', {slot})"))
                    .unwrap(),
                id,
                "GetInventoryItemID('player', {slot})"
            );
            assert_eq!(
                s.eval::<Option<i64>>(&format!("return GetInventoryItemCount('player', {slot})"))
                    .unwrap(),
                id.map(|_| 1),
                "GetInventoryItemCount('player', {slot})"
            );
            assert_eq!(
                s.eval::<bool>(&format!("return (pcall(GetInventoryItemGems, {slot}))"))
                    .unwrap(),
                id.is_some(),
                "GetInventoryItemGems({slot}) raises for a refused slot"
            );
        }
    }

    /// Each paper doll's facing is its pane's own `SetRotation` state, so turning one leaves the
    /// other alone, as stock `Model_RotateLeft(model)` expects.
    #[test]
    fn each_model_pane_carries_its_own_facing_for_the_app_to_sample() {
        let s = UiScript::new().unwrap();
        assert_eq!(
            s.model_pane_facing("CharacterModelFrame"),
            0.0,
            "a pane whose file has not loaded"
        );
        s.run(
            r#"
            CreateFrame("PlayerModel", "CharacterModelFrame")
            CreateFrame("PlayerModel", "PetModelFrame")
        "#,
        )
        .unwrap();
        // Stock's default, as `Model_OnLoad` writes it (`UIParent.lua:1422`).
        s.run("CharacterModelFrame:SetRotation(0.61)").unwrap();
        assert_eq!(s.model_pane_facing("CharacterModelFrame"), 0.61);
        // Persistent, not a drain.
        assert_eq!(s.model_pane_facing("CharacterModelFrame"), 0.61);
        assert_eq!(
            s.model_pane_facing("PetModelFrame"),
            0.0,
            "the pet pane did not move"
        );

        s.run("PetModelFrame:SetRotation(1.2)").unwrap();
        assert_eq!(s.model_pane_facing("PetModelFrame"), 1.2);
        assert_eq!(
            s.model_pane_facing("CharacterModelFrame"),
            0.61,
            "…and neither did the character pane"
        );

        s.run("CharacterModelFrame:SetRotation(-0.5)").unwrap();
        assert_eq!(s.model_pane_facing("CharacterModelFrame"), -0.5);

        // An undeclared name reads 0.0: the app samples this before the window loads.
        assert_eq!(s.model_pane_facing("NoSuchModelFrame"), 0.0);
        // A declared frame that is not a model pane has no pane.
        s.run(r#"CreateFrame("Frame", "NotAPane")"#).unwrap();
        assert!(s.model_pane("NotAPane").is_none());
    }

    /// `GetInventoryItemDurability` (`0x5ea170`): two returns for a worn item with a max, zero
    /// returns for everything else, and the usage raise for a non-number.
    #[test]
    fn get_inventory_item_durability_returns_current_and_max_or_nothing() {
        let mut s = UiScript::new().unwrap();
        let mut inv: crate::script::InventorySlots = Default::default();
        inv[5] = Some(InvSlotView {
            item_id: 11726,
            durability: Some((37, 120)),
            ..Default::default()
        });
        inv[6] = Some(InvSlotView {
            item_id: 6125,
            durability: None,
            ..Default::default()
        });
        s.set_inventory_slots(inv);
        let count = "local n = function(...) return select('#', ...) end";
        assert_eq!(
            s.eval::<(i64, i64)>("return GetInventoryItemDurability(5)")
                .unwrap(),
            (37, 120)
        );
        assert_eq!(
            s.eval::<(i64, i64)>("return GetInventoryItemDurability('5')")
                .unwrap(),
            (37, 120),
            "a numeric string is a number"
        );
        for (slot, why) in [
            ("6", "no max durability"),
            ("1", "an empty slot"),
            ("0", "the ammo slot"),
            ("24", "a slot the reader refuses"),
        ] {
            assert_eq!(
                s.eval::<i64>(&format!(
                    "{count} return n(GetInventoryItemDurability({slot}))"
                ))
                .unwrap(),
                0,
                "{why}"
            );
        }
        let err = s
            .run("GetInventoryItemDurability('HeadSlot')")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Usage: GetInventoryItemDurability(slot)"),
            "{err}"
        );
    }
}
