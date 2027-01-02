//! The shared item-template store every item tooltip renders through, as the reference's one
//! renderer (behind 8 of the 9 `Set*Item` bindings) reads one template cache.
//!
//! The app pushes each template as it lands; a read of an unknown id records an ask that the app
//! turns into `CMSG_ITEM_QUERY`, the reference's uncached-item early-out. The app resolves every
//! DBC string, as the engine reads no DBCs.

use crate::script::binding_abi::NumArg;
use std::collections::HashMap;

use mlua::{Lua, MultiValue, Value};

use super::item_link::{item_hyperlink, ItemLinkFields};
use super::palette::quality_entry;

/// An `ItemLimitCategory.dbc` row, as the tooltip (`0x6280a0`) and `GetItemUniqueness` read it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemLimitView {
    pub category: u32,
    pub name: String,
    pub quantity: u32,
    /// `[row+0xc]`: bit 0 prints `ITEM_LIMIT_CATEGORY_MULTIPLE`.
    pub flags: u32,
}

/// An item template's tooltip view: the `SMSG_ITEM_QUERY_SINGLE_RESPONSE` fields the tooltip reads,
/// plus app-resolved display strings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemTemplateView {
    pub name: String,
    pub quality: u32,
    pub class: u32,
    pub subclass: u32,
    pub inventory_type: u32,
    /// `GetItemInfo`'s `itemType`, the `ItemClass.dbc` name; `None` answers `""`.
    pub item_type: Option<String>,
    /// `GetItemInfo`'s `itemSubType`, "One-Handed Swords": `ItemSubClass.dbc`'s VerboseName
    /// (`+0x4c`), or its DisplayName (`+0x28`) when that is empty.
    pub item_sub_type: Option<String>,
    /// The tooltip's type cell and the bag line's `CONTAINER_SLOTS` name: `ItemSubClass.dbc`'s
    /// DisplayName alone (`+0x28`, off the row cache), the singular "Sword".
    pub sub_class_display: Option<String>,
    /// The alternate subclass whose proficiency also permits use: `ItemSubClass.dbc`'s
    /// prerequisite, or its postrequisite when the prerequisite is -1. A weapon with only the
    /// alternate's bit reds the slot cell, not the type cell.
    pub proficiency_alt: Option<u32>,
    /// `ItemSubClass.dbc` displayFlags bit 0: the type cell never prints (rings, trinkets, …).
    pub hide_subclass: bool,
    /// Template flags; `0x2` prints "Conjured Item".
    pub flags: u32,
    /// 1 binds on pickup, 2 on equip, 3 on use, 4 and 5 quest item.
    pub bonding: u32,
    /// `MaxCount`: 1 prints "Unique", N > 1 "Unique (N)"; not the stack size.
    pub max_count: u32,
    /// `Stackable`, `GetItemInfo`'s `itemStackCount` (`+0x60`); `MaxCount` is `+0x5c`.
    pub stackable: u32,
    pub start_quest: u32,
    pub container_slots: u32,
    /// `(ItemModType, value)` in wire order, the `ITEM_MOD_*` lines.
    pub stats: Vec<(u32, i32)>,
    /// `(min, max, school)` in wire order.
    pub damages: Vec<(f32, f32, u32)>,
    pub delay_ms: u32,
    pub armor: u32,
    pub block: u32,
    /// Holy to Arcane.
    pub resistances: [i32; 6],
    pub max_durability: u32,
    /// "Requires Level N", printed only for N > 1.
    pub required_level: u32,
    /// The template's item level, the `ITEM_LEVEL` line `showItemLevel` adds (`0x62b1e3`).
    pub item_level: u32,
    /// Class and race masks: `<= 0` prints no line, and a line missing the player's bit is red.
    pub allowable_class: i32,
    pub allowable_race: i32,
    /// `SkillLine.dbc` id, with its rank and app-resolved name; a `None` name prints no line.
    pub required_skill: u32,
    pub required_skill_rank: u32,
    pub required_skill_name: Option<String>,
    pub required_spell: u32,
    pub required_spell_name: Option<String>,
    /// The lifetime honor rank required, named by the player's `PVP_RANK_<rank>_<team>`.
    pub required_honor_rank: u32,
    /// The PvP medal required, `PVP_MEDAL<n>`, held as bit `n - 1` of the medal field.
    pub required_city_rank: u32,
    /// "Requires <Faction> - <Standing>", app-resolved; the raw faction and rank drive its red.
    pub required_rep_line: Option<String>,
    pub required_rep_faction: u32,
    pub required_rep_rank: u32,
    /// The template's spell lines in wire order, each with an app-resolved text.
    pub spell_lines: Vec<ItemSpellLine>,
    pub lock_id: u32,
    pub description: String,
    pub page_text: u32,
    /// Copper: the merchant money row, or `ITEM_UNSELLABLE` when 0 in a sell context.
    pub sell_price: u32,
    pub item_set: u32,
    /// `GetItemInfo`'s `itemTexture`, the `Interface\Icons\…` path through `ItemDisplayInfo.dbc`;
    /// `None` for a display row with no icon.
    pub icon: Option<String>,
    /// `RandomProperty` (template `+0x19c`): the item can roll a suffix, so a template tooltip
    /// prints `<Random enchantment>`.
    pub random_property: u32,
    /// `RandomSuffix` (template `+0x1a0`): nonzero also prints `<Random enchantment>` (`0x62a872`).
    pub random_suffix: u32,
    /// The item's five spell blocks, `spell != 0`, whatever their trigger.
    pub item_spells: Vec<ItemSpellView>,
    /// The bag family mask, `GetItemFamily`'s.
    pub bag_family: u32,
    /// `ScalingStatDistribution.dbc` id (`ItemRec+0xb8`).
    pub scaling_distribution: u32,
    /// The scaling mask (`ItemRec+0xbc`); nonzero makes the item an heirloom that reads its stats
    /// at the shown level ([`super::item_scaling`]).
    pub scaling_value: u32,
    /// `ArmorDamageModifier` (`ItemRec+0x1e4`): above 0 the armor line reads green (`0x629089`).
    pub armor_damage_modifier: f32,
    /// A scaling armor piece's alternate type cells, `ItemSubClass.dbc` DisplayName of armor
    /// subclasses 2 (leather) and 3 (mail), which a class flagged for it reads instead of red.
    pub scaling_armor_names: [Option<String>; 2],
    /// The `ItemLimitCategory.dbc` row the item names; `None` for no category or no such row.
    pub item_limit: Option<ItemLimitView>,
    /// The item a recipe teaches to make: a learn-spell (36) trigger whose taught spell creates
    /// (24) an item; 0 for none. `IsDressableItem` dresses a pattern as its product.
    pub recipe_creates: u32,
    /// A learn item's taught spell and whether the pet learns it, `None` unless block 0's spell
    /// learns; a known one draws the red `ITEM_SPELL_KNOWN`.
    pub taught: Option<(u32, bool)>,
    /// `SocketColor` per socket, a mask (1 meta, 2 red, 4 yellow, 8 blue); 0 for no socket.
    pub socket_colors: [u32; 3],
    /// The socket bonus's `SpellItemEnchantment` row, 0 for none, and its name.
    pub socket_bonus: u32,
    pub socket_bonus_name: Option<String>,
    /// `GemProperties` (template `+0x1dc`), nonzero on a gem; a socket takes only such an item.
    pub gem_properties: u32,
    /// The gem's `GemProperties.dbc` row: its colour mask (`Type`), its socket enchant
    /// (`EnchantID`) and that enchant's name, the gem tooltip's line and a socket's once filled.
    /// `None` when the template names no row.
    pub gem: Option<GemView>,
    /// The zone and the map the item is bound to (`ItemRec+0x1b0`, `+0x1b4`); 0 for anywhere.
    pub area: u32,
    pub map: u32,
    /// The template lifetime in seconds (`ItemRec+0x1e8`); 0 for none.
    pub duration: i32,
    /// `Holidays.dbc` id (`ItemRec+0x1f0`); 0 for none.
    pub holiday: u32,
}

/// One spell line of an item's tooltip: 0 "Use:", 1 "Equip:", 2 "Chance on hit:", 6 a taught spell
/// (no line, only the "Already known" red), any other the text alone (`0x62d908`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemSpellLine {
    pub trigger: u32,
    pub spell: u32,
    pub text: String,
    /// The template's spell slot, 0..=4, which an item object's charges are read at.
    pub index: u8,
    /// The template's charges for the slot; 0 and -1 print no charges line (`0x62c31f`).
    pub charges: i32,
    /// The cooldown a "Use:" line ends with, 0 for none.
    pub cooldown_ms: u32,
}

/// An item object's charges as the tooltip reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemObjectCharges {
    /// `ITEM_FIELD_SPELL_CHARGES`, by template spell slot.
    pub spells: [i32; 5],
    /// The charges left (`0x707dc0`), which a source passing a block prints on every spell line.
    pub left: i32,
    /// The charges of the template's first on-use spell; `None` with no such spell.
    pub first_use: Option<i32>,
}

/// A use enchant's "Use:" parts, off its spell's own row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemUseLine {
    pub text: String,
    /// The larger of the spell's recovery and category recovery, 0 for none.
    pub cooldown_ms: u32,
}

/// One of an item's spell blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemSpellView {
    pub spell: u32,
    pub trigger: u32,
    pub charges: i32,
}

/// One gem's `GemProperties.dbc` row, resolved by the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GemView {
    /// 1 meta, 2 red, 4 yellow, 8 blue.
    pub gem_type: u32,
    pub enchant: u32,
    pub enchant_name: Option<String>,
    /// The enchant's activation condition, a meta gem's.
    pub condition: Option<super::EnchantConditionView>,
    /// The enchant's skill and level requirement, which a socketed gem's line reads.
    pub requirement: Option<super::EnchantRequirementView>,
}

/// The player state the tooltip's red lines and the usable gate compare against.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerReqState {
    pub level: u32,
    /// 1 warrior … 11 druid; the `allowable_class` bit is `1 << (id-1)`.
    pub class_id: u32,
    /// 1 human … 8 troll; the `allowable_race` bit is `1 << (id-1)`.
    pub race_id: u32,
    /// SkillLine id → value plus permanent bonus, what the gates compare.
    pub skills: HashMap<u32, u32>,
    /// Item class → `SMSG_SET_PROFICIENCY` subclass mask (`[class]`); a class with no entry never
    /// reds.
    pub proficiency: HashMap<u32, u32>,
    /// Faction id → reputation rank, 0 hated … 7 exalted.
    pub rep_ranks: HashMap<u32, u8>,
    /// Whether the spellbook holds a `SPELL_EFFECT_DUAL_WIELD` (40) spell, the client's dual-wield
    /// test; without it an off-hand weapon reds its slot cell.
    pub can_dual_wield: bool,
    /// The highest lifetime honor rank (`PLAYER_FIELD_BYTES` byte 3).
    pub honor_rank: u8,
    /// `PLAYER_FIELD_PVP_MEDALS`: bit `n - 1` holds medal `n`.
    pub pvp_medals: u32,
    /// `ChrClasses.dbc` flags of the class (`row + 0x24`): `0x10` lets a scaling mail item read as
    /// leather, `0x20` a scaling plate item as mail or leather (`0x6288f5`).
    pub class_flags: u32,
    /// The known equip-bypass spells' fields: each first effect 155 (`0x6d49c0`), whose class,
    /// subclass and inventory-type masks the hand check tests (`0x7083f7`-`0x708485`).
    pub equip_bypasses: Vec<super::item_slot::EquipBypass>,
    /// `ChrRaces.dbc` rows `(id, flags)` for `0x5e9250`'s mask walk; empty stands for no table.
    pub race_rows: Vec<(u32, u32)>,
    /// `ChrClasses.dbc` row ids for `0x5e9250`'s mask walk; empty stands for no table.
    pub class_rows: Vec<u32>,
}

/// The fields of the active player a requirement gate reads in one go: none of them walks a table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerFields {
    pub level: u32,
    pub class_id: u32,
    pub race_id: u32,
    pub honor_rank: u8,
    pub pvp_medals: u32,
    pub class_flags: u32,
}

/// What a requirement gate tests of the player, one field per read, as 12340's gates read the player object (`0x6dc3f0`).
pub trait ReqFields {
    fn level(&self) -> u32;
    fn class_id(&self) -> u32;
    fn race_id(&self) -> u32;
    /// The value plus the permanent bonus in `skill`, `None` for a skill not held.
    fn skill(&self, skill: u32) -> Option<u32>;
    /// `SMSG_SET_PROFICIENCY`'s subclass mask for item class `class`, `None` for a class never sent.
    fn proficiency(&self, class: u32) -> Option<u32>;
    /// The reputation rank with `faction`, 0 hated … 7 exalted; 0 for an unknown faction.
    fn rep_rank(&self, faction: u32) -> u8;
    fn can_dual_wield(&self) -> bool;
    /// Whether a known equip-bypass spell's first effect 155 allows `class`/`subclass` in 0-based
    /// `slot` (`0x7082b0` -> `0x7083f7`-`0x708485`).
    fn equip_bypass(&self, class: u32, subclass: u32, slot: u32) -> bool;
    fn honor_rank(&self) -> u8;
    fn pvp_medals(&self) -> u32;
    fn class_flags(&self) -> u32;
    /// `0x5e9250`'s `ChrRaces.dbc` mask walk over the race table; `single` is the joint race/class
    /// one-bit choice, empty where no table is loaded.
    fn race_admits(&self, mask: u32, race: u32, single: bool) -> bool {
        super::item_slot::race_mask_admits(mask, race, single, std::iter::empty())
    }
    /// `0x5e9250`'s `ChrClasses.dbc` mask walk over the class table; `single` is the joint race/class
    /// one-bit choice, empty where none is loaded.
    fn class_admits(&self, mask: u32, class: u32, single: bool) -> bool {
        super::item_slot::class_mask_admits(mask, class, single, std::iter::empty())
    }
    /// Whether an active player object exists (`0x5e926a`-`0x5e9279`); a fixture player stands in.
    fn has_player(&self) -> bool {
        true
    }
}

impl ReqFields for PlayerReqState {
    fn level(&self) -> u32 {
        self.level
    }
    fn class_id(&self) -> u32 {
        self.class_id
    }
    fn race_id(&self) -> u32 {
        self.race_id
    }
    fn skill(&self, skill: u32) -> Option<u32> {
        self.skills.get(&skill).copied()
    }
    fn proficiency(&self, class: u32) -> Option<u32> {
        self.proficiency.get(&class).copied()
    }
    fn rep_rank(&self, faction: u32) -> u8 {
        self.rep_ranks.get(&faction).copied().unwrap_or(0)
    }
    fn can_dual_wield(&self) -> bool {
        self.can_dual_wield
    }
    fn equip_bypass(&self, class: u32, subclass: u32, slot: u32) -> bool {
        self.equip_bypasses
            .iter()
            .any(|&s| super::item_slot::equip_bypass_matches(s, class, subclass, slot))
    }
    fn honor_rank(&self) -> u8 {
        self.honor_rank
    }
    fn pvp_medals(&self) -> u32 {
        self.pvp_medals
    }
    fn class_flags(&self) -> u32 {
        self.class_flags
    }
    fn race_admits(&self, mask: u32, race: u32, single: bool) -> bool {
        super::item_slot::race_mask_admits(mask, race, single, self.race_rows.iter().copied())
    }
    fn class_admits(&self, mask: u32, class: u32, single: bool) -> bool {
        super::item_slot::class_mask_admits(mask, class, single, self.class_rows.iter().copied())
    }
}

#[cfg(any(test, feature = "fixtures"))]
thread_local! {
    /// The player `set_player_req_state` stands in with no active player: a test's or a capture fixture's, compiled out of the player build.
    static FIXTURE_PLAYER: std::cell::RefCell<Option<PlayerReqState>> = const { std::cell::RefCell::new(None) };
}

/// A new VM drops the stand-in an earlier one on this thread set.
pub(crate) fn clear_fixture_player() {
    #[cfg(any(test, feature = "fixtures"))]
    FIXTURE_PLAYER.with(|f| *f.borrow_mut() = None);
}

/// `f` over the fixture's player, `None` with none set or in the player build.
fn fixture<R>(f: impl FnOnce(&PlayerReqState) -> R) -> Option<R> {
    #[cfg(any(test, feature = "fixtures"))]
    return FIXTURE_PLAYER.with(|p| p.borrow().as_ref().map(f));
    #[cfg(not(any(test, feature = "fixtures")))]
    {
        let _ = f;
        None
    }
}

/// The active player's requirement fields, each read live at the call; with no active player, the fixture's player or the default.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LiveReq;

/// The active player's requirement fields through the lent view.
pub(crate) fn player_req() -> LiveReq {
    LiveReq
}

impl LiveReq {
    fn read<R>(
        live: impl FnOnce(&dyn super::LiveState) -> Option<R>,
        stand_in: impl FnOnce(&PlayerReqState) -> R,
    ) -> Option<R> {
        super::read_live(live)
            .flatten()
            .or_else(|| fixture(stand_in))
    }

    fn fields(self) -> PlayerFields {
        Self::read(
            |l| l.player_fields(),
            |r| PlayerFields {
                level: r.level,
                class_id: r.class_id,
                race_id: r.race_id,
                honor_rank: r.honor_rank,
                pvp_medals: r.pvp_medals,
                class_flags: r.class_flags,
            },
        )
        .unwrap_or_default()
    }
}

impl ReqFields for LiveReq {
    fn level(&self) -> u32 {
        player_level()
    }
    fn class_id(&self) -> u32 {
        self.fields().class_id
    }
    fn race_id(&self) -> u32 {
        self.fields().race_id
    }
    fn skill(&self, skill: u32) -> Option<u32> {
        Self::read(|l| l.player_skill(skill), |r| r.skill(skill)).flatten()
    }
    fn proficiency(&self, class: u32) -> Option<u32> {
        Self::read(|l| l.player_proficiency(class), |r| r.proficiency(class)).flatten()
    }
    fn rep_rank(&self, faction: u32) -> u8 {
        Self::read(|l| l.player_rep_rank(faction), |r| r.rep_rank(faction)).unwrap_or(0)
    }
    fn can_dual_wield(&self) -> bool {
        Self::read(|l| l.player_can_dual_wield(), |r| r.can_dual_wield).unwrap_or(false)
    }
    fn equip_bypass(&self, class: u32, subclass: u32, slot: u32) -> bool {
        Self::read(
            |l| l.player_equip_bypass(class, subclass, slot),
            |r| r.equip_bypass(class, subclass, slot),
        )
        .unwrap_or(false)
    }
    fn honor_rank(&self) -> u8 {
        self.fields().honor_rank
    }
    fn pvp_medals(&self) -> u32 {
        self.fields().pvp_medals
    }
    fn class_flags(&self) -> u32 {
        self.fields().class_flags
    }
    fn race_admits(&self, mask: u32, race: u32, single: bool) -> bool {
        Self::read(
            |l| l.equip_race_admits(mask, race, single),
            |r| r.race_admits(mask, race, single),
        )
        .unwrap_or_else(|| {
            super::item_slot::race_mask_admits(mask, race, single, std::iter::empty())
        })
    }
    fn class_admits(&self, mask: u32, class: u32, single: bool) -> bool {
        Self::read(
            |l| l.equip_class_admits(mask, class, single),
            |r| r.class_admits(mask, class, single),
        )
        .unwrap_or_else(|| {
            super::item_slot::class_mask_admits(mask, class, single, std::iter::empty())
        })
    }
    fn has_player(&self) -> bool {
        Self::read(|l| Some(l.player_fields().is_some()), |_| true).unwrap_or(false)
    }
}

/// The active player's level (`UNIT_FIELD_LEVEL`), read at the call.
pub(crate) fn player_level() -> u32 {
    super::world_loan::read_player_level()
        .flatten()
        .or_else(|| fixture(|r| r.level))
        .unwrap_or(0)
}

/// [`item_usable`] by item entry: entry 0 and a template not yet answered are usable, as the
/// merchant getter skips an uncached record.
pub(super) fn item_usable_by_id(model: &super::Model, item_id: u32) -> bool {
    item_use_refusal_by_id(model, item_id).is_none()
}

/// Medal `rank` is held: bit `rank - 1` of the medal field (`0x61dcb0`); a shift past the word
/// wraps as the x86 `shl` does.
pub(super) fn has_medal(req: &impl ReqFields, rank: u32) -> bool {
    req.pvp_medals() & 1u32.wrapping_shl(rank.wrapping_sub(1)) != 0
}

/// [`item_use_refusal`] by item entry: entry 0 and a template not yet answered are refused nothing.
pub(super) fn item_use_refusal_by_id(model: &super::Model, item_id: u32) -> Option<&'static str> {
    if item_id == 0 {
        return None;
    }
    let v = item_record(model, item_id)?;
    item_use_refusal(&v, &player_req(), |id| {
        super::read_live(|l| l.spell_known_or_higher(id)).unwrap_or(false)
    })
}

/// A quest item row's `quality` and `isUsable` as the giver and log readers answer them (`0x58d190`,
/// `0x5e4490`, `0x5e4660`): quality -1 for a template whose inventory type is 0, and the can-use
/// test clearing `isUsable`; a template not yet here keeps the row's own pair.
pub(super) fn quest_item_quality_usable(
    model: &super::Model,
    item_id: u32,
    quality: u32,
    usable: bool,
) -> (i64, bool) {
    let quality = match item_record(model, item_id) {
        Some(v) if v.inventory_type == 0 => -1,
        _ => i64::from(quality),
    };
    (quality, usable && item_usable_by_id(model, item_id))
}
/// The client's item-usable predicate (`0x6dc3f0`), whose answer the merchant and quest item getters
/// push as `isUsable`, its legs in the reference's order. Proficiency tests the item's own subclass
/// bit, with no alternate walk, and only for a class below 17 with a nonzero mask. A nonzero city
/// rank always fails: it tests `PLAYER_FIELD_PVP_MEDALS`, which is never written. Reputation
/// compares ranks, equivalent to the reference's standing threshold; an unknown faction is rank 0.
/// An unpushed state (level 0) declines to judge, answering usable.
pub fn item_usable(
    v: &ItemTemplateView,
    req: &impl ReqFields,
    knows_spell: impl Fn(u32) -> bool,
) -> bool {
    item_use_refusal(v, req, knows_spell).is_none()
}

/// [`item_usable`]'s refusal as the message key `0x6dc3f0` writes: `ERR_PROFICIENCY_NEEDED` (8)
/// for the proficiency leg, `ERR_CANT_USE_ITEM` (`0xa9`) for every other.
pub fn item_use_refusal(
    v: &ItemTemplateView,
    req: &impl ReqFields,
    knows_spell: impl Fn(u32) -> bool,
) -> Option<&'static str> {
    const CANT_USE: Option<&str> = Some("ERR_CANT_USE_ITEM");
    let level = req.level();
    if level == 0 {
        return None;
    }
    if v.required_level > level {
        return CANT_USE;
    }
    let class_id = req.class_id();
    if class_id == 0 || v.allowable_class as u32 & (1 << (class_id - 1)) == 0 {
        return CANT_USE;
    }
    let race_id = req.race_id();
    if race_id == 0 || v.allowable_race as u32 & (1 << (race_id - 1)) == 0 {
        return CANT_USE;
    }
    if let Some(mask) = req.proficiency(v.class) {
        if v.class < 17 && mask != 0 && mask & (1 << v.subclass) == 0 {
            return Some("ERR_PROFICIENCY_NEEDED");
        }
    }
    // Template flags `0x20040000` skip the skill leg (`0x6dc493`).
    if v.required_skill != 0
        && v.flags & 0x2004_0000 == 0
        && req
            .skill(v.required_skill)
            .is_none_or(|val| val < v.required_skill_rank)
    {
        return CANT_USE;
    }
    // `knows_spell` answers the spell and a higher rank of it (`0x6dc4c3`, `0x6dc4d2`).
    if v.required_spell != 0 && !knows_spell(v.required_spell) {
        return CANT_USE;
    }
    if v.required_honor_rank != 0 && u32::from(req.honor_rank()) < v.required_honor_rank {
        return CANT_USE;
    }
    if v.required_city_rank != 0 && !has_medal(req, v.required_city_rank) {
        return CANT_USE;
    }
    if v.required_rep_faction != 0
        && u32::from(req.rep_rank(v.required_rep_faction)) < v.required_rep_rank
    {
        return CANT_USE;
    }
    None
}

/// An item set's tooltip block, app-resolved from `ItemSet.dbc`: member names from the template
/// cache and the bonuses' substituted text. The engine counts the equipped members.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemSetView {
    pub name: String,
    /// The members in DBC order.
    pub members: Vec<ItemSetMember>,
    /// `(required equipped count, bonus text)` in DBC slot order; the renderer sorts by count, as
    /// the builder's qsort does.
    pub bonuses: Vec<(u32, String)>,
    /// The set's "Requires <skill> (N)"; 0 prints no line.
    pub required_skill: u32,
    pub required_skill_rank: u32,
    pub required_skill_name: Option<String>,
    /// The members whose name is still asked, which the tooltip's item callback waits on (`0x62ba29`).
    pub pending: Vec<u32>,
}

/// The set block for `set_id` read at the call through the lent view; with none lent, a test's or a capture fixture's.
pub(crate) fn item_set(lua: &mlua::Lua, model: &super::Model, set_id: u32) -> Option<ItemSetView> {
    let global = |key: &str| crate::strings::global(lua, key);
    let live = super::read_live(|l| l.item_set(set_id, &global));
    #[cfg(any(test, feature = "fixtures"))]
    if live.is_none() {
        return model.item_sets.get(&set_id).cloned();
    }
    let _ = model;
    live.flatten()
}

/// One `ItemSet.dbc` member: its id, and its name and slot type once its template is cached.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemSetMember {
    pub id: u32,
    pub name: Option<String>,
    /// `InventoryType`, which a worn piece of the set outside the DBC's list is fitted by.
    pub inventory_type: u32,
}

impl ItemSetMember {
    /// A resolved member, for tests and fixtures.
    pub fn new(id: u32, name: &str, inventory_type: u32) -> Self {
        Self {
            id,
            name: Some(name.into()),
            inventory_type,
        }
    }
}

/// Item `id`'s record read from the item cache at the call through the lent view (`0x67ca30`), without the tooltip's lines and without an ask; a record the cache misses is a test's or a capture fixture's.
pub(crate) fn item_record(model: &super::Model, id: u32) -> Option<ItemTemplateView> {
    read_record(model, id, None)
}

/// [`item_record`] with the lines only the tooltip prints, built with the VM's strings: the trigger spells' `$`-text and the reputation requirement.
pub(crate) fn item_tooltip_record(
    lua: &mlua::Lua,
    model: &super::Model,
    id: u32,
) -> Option<ItemTemplateView> {
    let global = |key: &str| crate::strings::global(lua, key);
    read_record(model, id, Some(&global))
}

/// Whether item `id`'s record is cached at the call.
pub(crate) fn item_record_cached(model: &super::Model, id: u32) -> bool {
    item_record(model, id).is_some()
}

fn read_record(
    model: &super::Model,
    id: u32,
    tooltip: Option<super::GlobalStrings<'_>>,
) -> Option<ItemTemplateView> {
    if id == 0 {
        return None;
    }
    let live = super::read_live(|l| l.item_record(id, tooltip))
        .flatten()
        .flatten();
    or_fixture(model, id, live)
}

/// [`item_record`] through `live`, a view that a read already holds, so that a verb reading more
/// than the record builds one view for all of it.
pub(crate) fn item_record_in(
    model: &super::Model,
    live: &dyn super::LiveState,
    id: u32,
) -> Option<ItemTemplateView> {
    if id == 0 {
        return None;
    }
    or_fixture(model, id, live.item_record(id, None).flatten())
}

/// The view's record, or where it has none a test's or a capture fixture's.
fn or_fixture(
    model: &super::Model,
    id: u32,
    live: Option<ItemTemplateView>,
) -> Option<ItemTemplateView> {
    #[cfg(any(test, feature = "fixtures"))]
    if live.is_none() {
        return model.item_templates.get(&id).cloned();
    }
    let _ = (model, id);
    live
}

/// The cache read's query of a missed record (`0x67ca30`), through the lent view; with none lent, a test's ask list.
pub(crate) fn ask_item_record(model: &mut super::Model, id: u32) {
    if id == 0 {
        return;
    }
    let lent = super::read_live(|l| l.ask_item_record(id)).is_some();
    #[cfg(any(test, feature = "fixtures"))]
    if !lent {
        model.item_stat_asks.insert(id);
    }
    let _ = (model, lent);
}

/// A callback the UI leaves on an item record it asked for, run in ask order with every other subsystem's when the record lands (`0x67ca30`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemRecordWait {
    /// The currency list build's, once per record (`0x5b01d7`).
    Currency,
    /// The socket window's existing gem, one per ask (`0x5c5236`, `0x5c5402`).
    Socket,
    /// An item tooltip's, once per tooltip and record (`0x6278e5`).
    Tooltip(crate::widget::FrameHandle),
    /// A random dungeon reward's, one per ask (`0x557c8d`).
    LfgReward,
    /// A quest panel row's, one per `GetQuestItemInfo` or `SetQuestItem` ask (`0x58d26d`).
    QuestItem,
    /// A quest tooltip's, one per build (`0x622984`).
    QuestTooltip(crate::widget::FrameHandle),
    /// `AutoEquipCursorItem`'s, which equips the held item again if it is still that item (`0x6dfd99` -> `0x6dbbe0`).
    AutoEquip,
    /// An item swap kept for the record of the item it equips, one per swap (`0x6dfa1d`).
    Swap(super::container::ContainerMove),
    /// A trade slot's read, one per `GetTradeTargetItemInfo` or `GetTradePlayerItemInfo` miss (`0x587ce4`, `0x587fe0`).
    Trade,
    /// The ammo slot's texture or quality read, one per miss (`0x5e9c69`, `0x5ea0ca`).
    Inventory,
}

impl ItemRecordWait {
    /// Whether a second ask with this callback and argument adds none (`0x67cae8`).
    pub fn once(self) -> bool {
        matches!(self, Self::Currency | Self::Tooltip(_))
    }
}

/// Leave `wait` on item `id`'s record, through the lent view; with none lent, on a test's list.
pub(crate) fn wait_item_record(model: &mut super::Model, id: u32, wait: ItemRecordWait) {
    if id == 0 {
        return;
    }
    let lent = super::write_live(|l| l.wait_item_record(id, wait)).unwrap_or(false);
    #[cfg(any(test, feature = "fixtures"))]
    if !lent && !(wait.once() && model.item_record_waits.contains(&(id, wait))) {
        model.item_record_waits.push((id, wait));
    }
    let _ = (model, lent);
}

impl super::UiScript {
    /// One callback the UI left on item `item_id`'s record, answered or denied (`landed`): the currency list's rebuild and event (`0x5b0660`), the socket window's event (`0x5c44d0`), the tooltip's redraw (`0x626650`), the random dungeon panel's event (`0x552950`), the quest panel's (`0x58b8f0`) or the quest tooltip's rebuild (`0x61de20`); all but the currency list's run only on a found record (`0x5c44d3`, `0x552956`, `0x58b8f6`, `0x61de23`).
    pub fn item_record_callback(&mut self, item_id: u32, landed: bool, wait: ItemRecordWait) {
        match wait {
            ItemRecordWait::Currency => {
                if self.currency_record_landed(item_id) {
                    self.fire_event("CURRENCY_DISPLAY_UPDATE", vec![]);
                }
            }
            ItemRecordWait::Socket if landed => self.fire_event("SOCKET_INFO_UPDATE", vec![]),
            ItemRecordWait::Tooltip(h) if landed => self.answer_item_wait(h, item_id),
            ItemRecordWait::LfgReward if landed => {
                self.fire_event("LFG_UPDATE_RANDOM_INFO", Vec::new())
            }
            ItemRecordWait::QuestItem if landed => self.fire_event("QUEST_ITEM_UPDATE", vec![]),
            // `0x586080`: a found record signals `TRADE_UPDATE`.
            ItemRecordWait::Trade if landed => self.fire_event("TRADE_UPDATE", vec![]),
            // `0x5e7660`: a found record fires `UNIT_INVENTORY_CHANGED` with `"player"` (`0x5e7678`).
            ItemRecordWait::Inventory if landed => self.fire_event(
                "UNIT_INVENTORY_CHANGED",
                vec![super::ScriptValue::Str("player".into())],
            ),
            ItemRecordWait::QuestTooltip(h) if landed => self.quest_tooltip_callback(h),
            ItemRecordWait::Swap(mv) if landed => self.swap_record_landed(mv),
            ItemRecordWait::AutoEquip if landed => {
                let mut model = self.model_mut();
                let held = matches!(&model.cursor, Some(super::cursor::CursorPayload::Item(i)) if i.item_id == item_id);
                if held {
                    super::cursor::doll::auto_equip_cursor_item(&mut model);
                }
            }
            _ => {}
        }
    }

    /// A test's or a capture fixture's item record, read where the cache misses it; then the record's landing callbacks.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_item_template(&mut self, item_id: u32, view: ItemTemplateView) {
        {
            let mut model = self.model_mut();
            model.item_stat_asks.remove(&item_id);
            model.item_templates.insert(item_id, view);
        }
        self.item_record_landed(item_id);
    }

    /// Item `item_id`'s record landed where no view is lent: the callbacks a test left on it run in ask order.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn item_record_landed(&mut self, item_id: u32) {
        let waits: Vec<ItemRecordWait> = {
            let mut model = self.model_mut();
            let mut taken = Vec::new();
            model.item_record_waits.retain(|&(id, w)| {
                if id == item_id {
                    taken.push(w);
                }
                id != item_id
            });
            taken
        };
        for wait in waits {
            self.item_record_callback(item_id, true, wait);
        }
    }

    /// Drains a test's record asks, made where no view is lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_item_stat_asks(&mut self) -> Vec<u32> {
        drain_set!(self, item_stat_asks)
    }

    /// A test's or a capture fixture's set block, read where no view is lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_item_set(&mut self, set_id: u32, view: ItemSetView) {
        self.model_mut().item_sets.insert(set_id, view);
    }

    /// An item name landed in the name cache (`SMSG_ITEM_NAME_QUERY_RESPONSE`): every tooltip whose set block waited on it renders again, as the set block's cache callback does (`0x62ba29`).
    pub fn item_name_landed(&mut self, item_id: u32) {
        self.answer_item_waits(|m| m.names.contains(&item_id));
    }

    /// The requirement state a call reads while the live view holds no active player: a test's or a capture fixture's player.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_player_req_state(&mut self, state: PlayerReqState) {
        FIXTURE_PLAYER.with(|f| *f.borrow_mut() = Some(state));
    }
}

/// The client's loaded item tables, read in place at the call: `ItemRandomProperties`, `ItemRandomSuffix`, `SpellItemEnchantment`, the two scaling tables, `ChrRaces` and `ChrClasses`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemTables {
    pub random_properties: std::collections::HashMap<u32, super::RandomPropertyView>,
    pub random_suffixes: std::collections::HashMap<u32, RandomSuffixView>,
    pub rand_prop_points: std::collections::HashMap<u32, RandPropPointsView>,
    pub enchant_rows: std::collections::HashMap<u32, EnchantRowView>,
    pub scaling: super::ScalingTables,
    /// Every `ChrRaces.dbc` row in record order (`0xad3444`).
    pub races: Vec<ChrRaceRow>,
    /// Every `ChrClasses.dbc` row in record order (`0xad3420`).
    pub classes: Vec<ChrClassRow>,
}

/// What the tooltip's race and class lines read of a `ChrRaces.dbc` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChrRaceRow {
    pub id: u32,
    /// `+0x4`: bit `0x1` keeps the race out of the lines.
    pub flags: u32,
    /// `Name_lang` (`+0x38`).
    pub name: String,
}

/// What the tooltip's race and class lines read of a `ChrClasses.dbc` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChrClassRow {
    pub id: u32,
    /// `Name_lang` (`+0x10`).
    pub name: String,
}

/// One `RandPropPoints.dbc` row (`0x7075a0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RandPropPointsView {
    pub epic: [i32; 5],
    pub superior: [i32; 5],
    pub good: [i32; 5],
}

impl ItemTables {
    /// The random-suffix point budget for an item object (`0x7075a0`, slot bucket `0x707500`):
    /// looked up by item level, indexed by quality (4 epic, 3 superior, 2 good) and inventory-type
    /// slot bucket (`0..=4`). Other qualities, unmapped inventory types and missing rows answer 0.
    pub(super) fn rand_prop_points(
        &self,
        item_level: u32,
        quality: u32,
        inventory_type: u32,
    ) -> i32 {
        let slot = match inventory_type {
            1 | 4 | 5 | 7 | 17 | 20 => 0,
            3 | 6 | 8 | 10 | 12 => 1,
            2 | 9 | 11 | 14 | 16 | 23 => 2,
            13 | 21 | 22 => 3,
            15 | 25 | 26 => 4,
            _ => return 0,
        };
        let Some(row) = self.rand_prop_points.get(&item_level) else {
            return 0;
        };
        match quality {
            4 => row.epic[slot],
            3 => row.superior[slot],
            2 => row.good[slot],
            _ => 0,
        }
    }
}

/// `f` over the item tables through the lent view; empty tables with none lent.
pub(crate) fn with_item_tables<R>(f: impl FnOnce(&ItemTables) -> R) -> R {
    let mut f = Some(f);
    let lent = super::read_live(|l| l.item_tables().map(|t| f.take().map(|f| f(t))))
        .flatten()
        .flatten();
    match (lent, f) {
        (Some(r), _) => r,
        (None, Some(f)) => f(&ItemTables::default()),
        (None, None) => unreachable!("the tables call runs once"),
    }
}

/// The item's name with its roll's suffix (`0x706d70`), through `ITEM_SUFFIX_TEMPLATE`.
pub(crate) fn rolled_name(lua: &mlua::Lua, name: &str, roll: i32) -> String {
    match (
        roll_suffix(roll),
        crate::strings::global(lua, "ITEM_SUFFIX_TEMPLATE"),
    ) {
        (Some(sfx), Some(t)) => crate::strings::fill(
            &t,
            &[crate::strings::Arg::S(name), crate::strings::Arg::S(&sfx)],
        ),
        _ => name.to_string(),
    }
}

/// A roll's name suffix (`0x706d70`): a positive id's non-empty suffix, a negative id's `ItemRandomSuffix` name, empty for a missing row.
pub(crate) fn roll_suffix(roll: i32) -> Option<String> {
    with_item_tables(|t| match roll {
        1.. => t
            .random_properties
            .get(&(roll as u32))
            .map(|r| r.suffix.clone())
            .filter(|s| !s.is_empty()),
        0 => None,
        _ => Some(
            t.random_suffixes
                .get(&roll.unsigned_abs())
                .map(|r| r.name.clone())
                .unwrap_or_default(),
        ),
    })
}

/// One `ItemRandomSuffix` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RandomSuffixView {
    pub name: String,
    pub enchants: [u32; 5],
    /// The enchants' shares of the seed, in hundredths of a percent.
    pub allocation: [u32; 5],
}

impl RandomSuffixView {
    /// The amount of enchant `index` (`0x707650`): `fild` allocation, `fmul` the `f32` `0.0001` at
    /// `0x9e8cd0`, `fimul` `points` in one 53-bit x87 expression (preserved by `D3DCREATE_FPU_PRESERVE`
    /// in D3D device creation), `fst` to `f32` once, then truncate.
    pub(super) fn value(&self, index: usize, points: i32) -> i32 {
        ((self.allocation[index] as f64 * f64::from(0.0001_f32) * points as f64) as f32) as i32
    }
}

/// One `SpellItemEnchantment` effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnchantEffectView {
    pub kind: u32,
    pub points_min: i32,
    pub points_max: i32,
    pub arg: u32,
}

/// One `SpellItemEnchantment` row as a link reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnchantRowView {
    /// The row's tooltip line, `None` for one the tooltip hides or that has no name.
    pub line: Option<super::EnchantView>,
    pub effects: [EnchantEffectView; 3],
    /// The gem item a socket enchant came from, 0 for none.
    pub gem_item: u32,
}

/// [`item_hyperlink`] with nothing past the id, as the trade-skill link verbs build one.
pub(super) fn item_link(item_id: u32, name: &str, quality: u32, level: u32) -> String {
    item_hyperlink(item_id, quality, &ItemLinkFields::default(), level, name)
}

/// `InventoryType` → `GetItemInfo`'s `itemEquipLoc`, the reference's 30-pointer table: slots 0 and
/// 29 are the shared `""`, not nil, and four tokens (`AMMO`, `THROWN`, `RANGEDRIGHT`, `QUIVER`)
/// have no `GlobalStrings.lua` entry.
pub fn equip_loc_token(inventory_type: u32) -> &'static str {
    const TOKENS: [&str; 29] = [
        "",
        "INVTYPE_HEAD",
        "INVTYPE_NECK",
        "INVTYPE_SHOULDER",
        "INVTYPE_BODY",
        "INVTYPE_CHEST",
        "INVTYPE_WAIST",
        "INVTYPE_LEGS",
        "INVTYPE_FEET",
        "INVTYPE_WRIST",
        "INVTYPE_HAND",
        "INVTYPE_FINGER",
        "INVTYPE_TRINKET",
        "INVTYPE_WEAPON",
        "INVTYPE_SHIELD",
        "INVTYPE_RANGED",
        "INVTYPE_CLOAK",
        "INVTYPE_2HWEAPON",
        "INVTYPE_BAG",
        "INVTYPE_TABARD",
        "INVTYPE_ROBE",
        "INVTYPE_WEAPONMAINHAND",
        "INVTYPE_WEAPONOFFHAND",
        "INVTYPE_HOLDABLE",
        "INVTYPE_AMMO",
        "INVTYPE_THROWN",
        "INVTYPE_RANGEDRIGHT",
        "INVTYPE_QUIVER",
        "INVTYPE_RELIC",
    ];
    // Deviation: bounds-checked where the reference indexes unguarded, so none reads past it.
    TOKENS.get(inventory_type as usize).copied().unwrap_or("")
}

/// `GetItemInfo`'s argument (`0x516c60`): a number or numeric string (`lua_isnumber`, Lua's own
/// conversion, so `"0x10"` is 16) through `_ftol2` (`0x516c94`), whose dword is the id read, so a
/// negative is an id past 2^31 and NaN or a number past the i32 range is `0x8000_0000`; or a
/// string holding `item:` anywhere, a bare item string or a full link (a case-sensitive substring
/// search). A name (the reference searches the item cache by name) and any other string are id 0,
/// `None` for a number. A non-number non-string raises.
fn parse_item_arg(lua: &Lua, v: &Value) -> mlua::Result<(Option<i64>, ItemLinkFields)> {
    if let Some(n) = super::binding_abi::number_of(lua, v)? {
        let id = super::binding_abi::ftol(n) as u32;
        return Ok((Some(i64::from(id)), ItemLinkFields::default()));
    }
    let Value::String(s) = v else {
        return Err(mlua::Error::RuntimeError(
            "Usage: GetItemInfo(itemID|\"name\"|\"itemlink\")".into(),
        ));
    };
    let s = s.to_str().map_err(|_| {
        mlua::Error::RuntimeError("Usage: GetItemInfo(itemID|\"name\"|\"itemlink\")".into())
    })?;
    let s = String::from_utf8_lossy(s.as_bytes());
    Ok(
        ItemLinkFields::parse(&s).map_or((None, ItemLinkFields::default()), |(id, f)| {
            (Some(i64::from(id)).filter(|&id| id != 0), f)
        }),
    )
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    super::item_verbs::install(lua)?;
    // IsDressableItem(itemID | "name" | "link") (`0x517530`): 1 for a cached template with an
    // InventoryType, or a recipe whose product has one; nil otherwise. A cache miss, the
    // product's too, answers nil.
    lua.globals().set(
        "IsDressableItem",
        lua.create_function(|lua, arg: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            // `is-number` then `lua_tointeger` (`0x517555`), so a numeric string is an id too;
            // another string is a name or link (`0x709de0`).
            let id = super::item_verbs::item_arg(
                lua,
                &model,
                &arg,
                super::binding_abi::IntCast::ToInteger,
            )?;
            // Both reads pass no callback (`0x517530`): a miss answers nil and asks nothing.
            let Some((wearable, product)) =
                item_record(&model, id).map(|v| (v.inventory_type != 0, v.recipe_creates))
            else {
                return Ok(super::binding_abi::flag(false));
            };
            if wearable || product == 0 {
                return Ok(super::binding_abi::flag(wearable));
            }
            let makes = item_record(&model, product).map(|v| v.inventory_type != 0);
            Ok(super::binding_abi::flag(makes == Some(true)))
        })?,
    )?;

    // GetItemQualityColor(quality) → r, g, b, escapeString. 8 and up, or a negative quality, answer
    // Common (the accessor `0x61a510` compares unsigned: `cmp eax,8; jb`), so
    // `ITEM_QUALITY_COLORS[-1]` is white, the colour of an uncached loot row.
    lua.globals().set(
        "GetItemQualityColor",
        lua.create_function(|lua, quality: NumArg| {
            // `is-number` or the usage error, then the inline cast's low dword (`0x510e6a`),
            // compared unsigned against the palette.
            let quality =
                super::binding_abi::chop_arg(lua, quality, "Usage: GetItemQualityColor(index)")?;
            let &(r, g, b, hex) = quality_entry(quality as u32);
            Ok(mlua::MultiValue::from_vec(vec![
                Value::Number(f64::from(r) / 255.0),
                Value::Number(f64::from(g) / 255.0),
                Value::Number(f64::from(b) / 255.0),
                Value::String(lua.create_string(hex)?),
            ]))
        })?,
    )?;

    // GetItemInfo(itemID | "itemlink") (`0x516c60`) → itemName, itemLink, itemRarity, itemLevel,
    // itemMinLevel, itemType, itemSubType, itemStackCount, itemEquipLoc, itemTexture,
    // itemSellPrice: eleven values. The name takes the link's random-property suffix and the link
    // is a full hyperlink (`0xa24f04`). An uncached template answers no values and records
    // the ask. A name argument finds an item the player holds by that name.
    lua.globals().set(
        "GetItemInfo",
        lua.create_function(|lua, arg: Value| {
            let (id, fields) = parse_item_arg(lua, &arg)?;
            // A name, not an item string: an item the player holds by that name (`0x709de0`).
            let id = match (&arg, id) {
                (Value::String(s), None) => {
                    let name = s.to_string_lossy();
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    super::socket::item_id_by_name(&model, &name).map_or(0, i64::from)
                }
                (_, id) => id.unwrap_or(0),
            };
            let Ok(item_id) = u32::try_from(id) else {
                return Ok(MultiValue::new()); // no record holds a negative or past-u32 id
            };
            let (view, suffix, level) = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                // Read with no callback (`0x516cec`-`0x516d01`): a miss asks nothing.
                let v = item_record(&model, item_id);
                // The name takes the link's random property (`0x706d70`): a positive id's
                // non-empty suffix, a negative id's `ItemRandomSuffix` name, empty for a missing row.
                let suffix = roll_suffix(fields.random_property);
                (v, suffix, player_level())
            };
            let Some(v) = view else {
                return Ok(MultiValue::new());
            };
            let name = match (suffix, crate::strings::global(lua, "ITEM_SUFFIX_TEMPLATE")) {
                (Some(sfx), Some(t)) => crate::strings::fill(
                    &t,
                    &[
                        crate::strings::Arg::S(&v.name),
                        crate::strings::Arg::S(&sfx),
                    ],
                ),
                _ => v.name.clone(),
            };
            let link = item_hyperlink(item_id, v.quality, &fields, level, &name);
            let str_or_empty = |s: &Option<String>| s.clone().unwrap_or_default();
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&name)?),
                Value::String(lua.create_string(link)?),
                Value::Integer(i64::from(v.quality)),
                Value::Integer(i64::from(v.item_level)),
                Value::Integer(i64::from(v.required_level)),
                Value::String(lua.create_string(str_or_empty(&v.item_type))?),
                Value::String(lua.create_string(str_or_empty(&v.item_sub_type))?),
                Value::Integer(i64::from(v.stackable)),
                Value::String(lua.create_string(equip_loc_token(v.inventory_type))?),
                // Deviation: nil for a display row with no icon, where the reference answers the
                // unloadable `Interface\Icons\`, because `SetTexture` shows no icon for either.
                match &v.icon {
                    Some(icon) => Value::String(lua.create_string(icon)?),
                    None => Value::Nil,
                },
                Value::Integer(i64::from(v.sell_price)),
            ]))
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{item_usable, ItemTemplateView, PlayerReqState};
    use crate::script::UiScript;

    /// A record's UI callbacks keep their ask order; the socket window's, the random dungeon rewards' and the quest panel's add one per ask, the currency build's and a tooltip's one per record (`0x67cae8`), and the socket window's fires with the window closed (`0x5c44d0`).
    #[test]
    fn record_callbacks_keep_ask_order_and_once_flags() {
        use super::{wait_item_record, ItemRecordWait as W};
        let mut s = UiScript::new().unwrap();
        s.run(
            "LOG = {} local f = CreateFrame('Frame')              f:RegisterEvent('SOCKET_INFO_UPDATE') f:RegisterEvent('LFG_UPDATE_RANDOM_INFO') f:RegisterEvent('QUEST_ITEM_UPDATE') f:SetScript('OnEvent', function(_, e) LOG[#LOG + 1] = e end)",
        )
        .unwrap();
        {
            let mut model = s.model_mut();
            let asks = [
                W::Socket,
                W::LfgReward,
                W::QuestItem,
                W::Socket,
                W::Currency,
                W::Currency,
                W::QuestItem,
            ];
            for w in asks {
                wait_item_record(&mut model, 7, w);
            }
            assert_eq!(
                model.item_record_waits,
                [
                    (7, W::Socket),
                    (7, W::LfgReward),
                    (7, W::QuestItem),
                    (7, W::Socket),
                    (7, W::Currency),
                    (7, W::QuestItem)
                ]
            );
        }
        s.set_item_template(7, ItemTemplateView::default());
        let log: Vec<String> = s.eval("return LOG").unwrap();
        assert_eq!(
            log,
            [
                "SOCKET_INFO_UPDATE",
                "LFG_UPDATE_RANDOM_INFO",
                "QUEST_ITEM_UPDATE",
                "SOCKET_INFO_UPDATE",
                "QUEST_ITEM_UPDATE"
            ]
        );
        assert!(s.model_ref().item_record_waits.is_empty());
    }

    /// The proficiency leg writes message 8; every other leg writes `0xa9`.
    #[test]
    fn the_refusal_names_the_message_the_failing_leg_writes() {
        let mut s = UiScript::new().unwrap();
        s.set_player_req_state(PlayerReqState {
            level: 10,
            class_id: 1,
            race_id: 1,
            proficiency: std::collections::HashMap::from([(2, 1 << 0)]),
            ..Default::default()
        });
        let any = ItemTemplateView {
            allowable_class: -1,
            allowable_race: -1,
            ..Default::default()
        };
        s.set_item_template(1, any.clone());
        s.set_item_template(
            2,
            ItemTemplateView {
                required_level: 11,
                ..any.clone()
            },
        );
        s.set_item_template(
            3,
            ItemTemplateView {
                class: 2,
                subclass: 1,
                ..any.clone()
            },
        );
        s.set_item_template(
            4,
            ItemTemplateView {
                allowable_class: 1 << 1,
                ..any
            },
        );
        assert_eq!(s.item_use_refusal(1), None);
        assert_eq!(s.item_use_refusal(2), Some("ERR_CANT_USE_ITEM"));
        assert_eq!(s.item_use_refusal(3), Some("ERR_PROFICIENCY_NEEDED"));
        assert_eq!(s.item_use_refusal(4), Some("ERR_CANT_USE_ITEM"));
        assert_eq!(s.item_use_refusal(99), None, "an unanswered template");
        assert_eq!(s.item_use_refusal(0), None);
    }

    #[test]
    fn a_known_higher_rank_of_the_required_spell_passes_the_gate() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_player_req_state(PlayerReqState {
                level: 40,
                class_id: 1,
                race_id: 1,
                ..Default::default()
            });
            s.set_item_template(
                7,
                ItemTemplateView {
                    allowable_class: -1,
                    allowable_race: -1,
                    required_spell: 100,
                    ..Default::default()
                },
            );
            // 100 → 101 → 102, with 500 outside the chain.
            s.set_next_ranks(std::collections::HashMap::from([(100, 101), (101, 102)]));
            s.set_known_spells([101]);
            assert!(s.item_usable(7), "rank 2 known, rank 1 required");
            s.set_known_spells([102]);
            assert!(s.item_usable(7), "the walk runs past the unknown rank 2");
            s.set_known_spells([100]);
            assert!(s.item_usable(7), "the required rank itself");
            s.set_known_spells([500]);
            assert!(!s.item_usable(7), "no rank of the chain known");
            s.set_next_ranks(std::collections::HashMap::new());
            s.set_known_spells([101]);
            assert!(!s.item_usable(7), "no chain, no higher rank");
        });
    }

    #[test]
    fn a_lower_rank_does_not_answer_a_higher_requirement() {
        let mut s = UiScript::new().unwrap();
        s.set_player_req_state(PlayerReqState {
            level: 40,
            class_id: 1,
            race_id: 1,
            ..Default::default()
        });
        s.set_item_template(
            7,
            ItemTemplateView {
                allowable_class: -1,
                allowable_race: -1,
                required_spell: 101,
                ..Default::default()
            },
        );
        s.set_next_ranks(std::collections::HashMap::from([(100, 101)]));
        s.set_known_spells([100]);
        assert!(!s.item_usable(7));
    }

    #[test]
    fn item_usable_mirrors_the_gate_legs() {
        let base_item = ItemTemplateView {
            allowable_class: -1,
            allowable_race: -1,
            ..Default::default()
        };
        let base_req = PlayerReqState {
            level: 4,
            class_id: 1, // warrior
            race_id: 2,  // orc
            ..Default::default()
        };
        let knows_none = |_: u32| false;
        assert!(item_usable(&base_item, &base_req, knows_none));

        // Level 5 required: level 4 fails, 5 passes (`jg`).
        let mut v = base_item.clone();
        v.required_level = 5;
        assert!(!item_usable(&v, &base_req, knows_none));
        let mut req = base_req.clone();
        req.level = 5;
        assert!(item_usable(&v, &req, knows_none));

        let mut v = base_item.clone();
        v.allowable_class = 1 << 3; // rogue-only (class 4)
        assert!(!item_usable(&v, &base_req, knows_none));
        let mut v = base_item.clone();
        v.allowable_race = 1 << 0; // human-only
        assert!(!item_usable(&v, &base_req, knows_none));

        // No alternate walk: a 2H axe fails with only the 1H bit set.
        let mut v = base_item.clone();
        (v.class, v.subclass) = (2, 1); // Two-Handed Axe
        let mut req = base_req.clone();
        req.proficiency.insert(2, 1 << 0); // knows One-Handed Axes only
        assert!(!item_usable(&v, &req, knows_none));
        req.proficiency.insert(2, 1 << 1);
        assert!(item_usable(&v, &req, knows_none));
        // No mask for the class: the leg never fires.
        let mut v = base_item.clone();
        (v.class, v.subclass) = (0, 0);
        assert!(item_usable(&v, &base_req, knows_none));

        // An unknown skill fails even at rank 0.
        let mut v = base_item.clone();
        v.required_skill = 164; // Blacksmithing
        assert!(!item_usable(&v, &base_req, knows_none));
        let mut req = base_req.clone();
        req.skills.insert(164, 0);
        assert!(item_usable(&v, &req, knows_none));
        v.required_skill_rank = 100;
        assert!(!item_usable(&v, &req, knows_none));
        req.skills.insert(164, 100);
        assert!(item_usable(&v, &req, knows_none));
        // Template flags `0x20040000` skip the skill leg.
        for flag in [0x4_0000, 0x2000_0000] {
            let mut v = v.clone();
            v.flags = flag;
            assert!(item_usable(&v, &base_req, knows_none), "{flag:#x}");
        }
        // A zero mask never fires the proficiency leg.
        let mut v = base_item.clone();
        (v.class, v.subclass) = (4, 2); // leather
        let mut req = base_req.clone();
        req.proficiency.insert(4, 0);
        assert!(item_usable(&v, &req, knows_none));

        let mut v = base_item.clone();
        v.required_spell = 9787; // Weaponsmith
        assert!(!item_usable(&v, &base_req, knows_none));
        assert!(item_usable(&v, &base_req, |id| id == 9787));

        let mut v = base_item.clone();
        v.required_honor_rank = 3;
        assert!(!item_usable(&v, &base_req, knows_none));
        let mut req = base_req.clone();
        req.honor_rank = 3;
        assert!(item_usable(&v, &req, knows_none));

        // Medal 2 is bit 1 of the medal field (`0x6dc4f3`).
        let mut v = base_item.clone();
        v.required_city_rank = 2;
        assert!(!item_usable(&v, &base_req, knows_none));
        let mut req = base_req.clone();
        req.pvp_medals = 0b01;
        assert!(!item_usable(&v, &req, knows_none));
        req.pvp_medals = 0b10;
        assert!(item_usable(&v, &req, knows_none));

        // An unknown faction is rank 0.
        let mut v = base_item.clone();
        (v.required_rep_faction, v.required_rep_rank) = (87, 5);
        assert!(!item_usable(&v, &base_req, knows_none));
        let mut req = base_req.clone();
        req.rep_ranks.insert(87, 5);
        assert!(item_usable(&v, &req, knows_none));
        let mut v = base_item.clone();
        (v.required_rep_faction, v.required_rep_rank) = (87, 0);
        assert!(item_usable(&v, &base_req, knows_none));

        // An unpushed state (level 0) declines to judge.
        let mut v = base_item.clone();
        v.required_level = 60;
        assert!(item_usable(&v, &PlayerReqState::default(), knows_none));
    }

    #[test]
    fn a_miss_asks_nothing_and_a_push_serves_the_stats() {
        let mut s = UiScript::new().unwrap();
        assert!(s.eval::<bool>("return GetItemInfo(25) == nil").unwrap());
        assert!(
            s.take_item_stat_asks().is_empty(),
            "read with no callback (`0x516d01`)"
        );

        s.set_item_template(
            25,
            ItemTemplateView {
                name: "Worn Shortsword".into(),
                quality: 1,
                inventory_type: 21,
                class: 2,
                subclass: 7,
                damages: vec![(1.0, 3.0, 0)],
                delay_ms: 1900,
                ..Default::default()
            },
        );
        let (name, quality): (String, i64) = s
            .eval("local n, _, q = GetItemInfo(25) return n, q")
            .unwrap();
        assert_eq!((name.as_str(), quality), ("Worn Shortsword", 1));
        // Id 0 records no ask.
        assert!(s.eval::<bool>("return GetItemInfo(0) == nil").unwrap());
        assert!(s.take_item_stat_asks().is_empty());
    }

    /// A number or numeric string is `_ftol2` (`0x516c94`), Lua's own conversion reading the
    /// string, and its dword is the id read: NaN and every number past the i32 range read id
    /// 0x8000_0000, and -5 reads 0xffff_fffb, where a 64-bit truncation found no record for
    /// them and a Rust parse took "0x19" for a name.
    #[test]
    fn the_item_id_takes_12340s_read() {
        let mut s = UiScript::new().unwrap();
        for (id, name) in [
            (25, "Worn Shortsword"),
            (0x8000_0000, "Far"),
            (0xffff_fffb, "Wrapped"),
        ] {
            s.set_item_template(
                id,
                ItemTemplateView {
                    name: name.into(),
                    quality: 1,
                    ..Default::default()
                },
            );
        }
        for (arg, want) in [
            ("25.9", Some("Worn Shortsword")),
            ("'0x19'", Some("Worn Shortsword")),
            ("' 25 '", Some("Worn Shortsword")),
            ("2 ^ 32 + 25", Some("Far")),
            ("2 ^ 31 + 7", Some("Far")),
            ("-2 ^ 31 - 1", Some("Far")),
            ("0 / 0", Some("Far")),
            ("-5", Some("Wrapped")),
            ("0.5", None),
        ] {
            assert_eq!(
                s.eval::<Option<String>>(&format!("return (GetItemInfo({arg}))"))
                    .unwrap(),
                want.map(str::to_string),
                "GetItemInfo({arg})"
            );
        }
    }
}

#[cfg(test)]
mod get_item_info_tests {
    use super::{equip_loc_token, ItemTemplateView};
    use crate::script::item_link::reference_atoi;
    use crate::script::UiScript;

    /// Worn Shortsword, item 25, as vmangos `item_template` holds it (item level 2).
    fn worn_shortsword() -> ItemTemplateView {
        ItemTemplateView {
            name: "Worn Shortsword".into(),
            quality: 1,
            class: 2,
            subclass: 7,
            inventory_type: 21,
            item_type: Some("Weapon".into()),
            // VerboseName, not the tooltip cell's "Sword".
            item_sub_type: Some("One-Handed Swords".into()),
            // Required level 1 against item level 2 tells positions 4 and 5 apart.
            item_level: 2,
            required_level: 1,
            sell_price: 7,
            stackable: 1,
            max_count: 0,
            icon: Some("Interface\\Icons\\INV_Sword_04".into()),
            ..Default::default()
        }
    }

    /// The 3.3.5a shape: eleven values, the item level at 4 and the sell price last.
    #[test]
    fn get_item_info_returns_the_eleven_value_shape() {
        let mut s = UiScript::new().unwrap();
        s.set_item_template(25, worn_shortsword());

        assert_eq!(s.arity("GetItemInfo(25)").unwrap(), 11);

        let (name, link, quality, item_level, min_level, ty, sub_ty, stack, equip): (
            String,
            String,
            i64,
            i64,
            i64,
            String,
            String,
            i64,
            String,
        ) = s
            .eval("local a,b,c,d,e,f,g,h,i = GetItemInfo(25) return a,b,c,d,e,f,g,h,i")
            .unwrap();
        assert_eq!(name, "Worn Shortsword");
        // A full link; a number argument leaves the other fields 0, and the level is the player's.
        assert_eq!(
            link,
            "|cffffffff|Hitem:25:0:0:0:0:0:0:0:0|h[Worn Shortsword]|h|r"
        );
        assert_eq!(quality, 1);
        assert_eq!(item_level, 2);
        assert_eq!(min_level, 1);
        assert_eq!(ty, "Weapon");
        assert_eq!(sub_ty, "One-Handed Swords");
        assert_eq!(stack, 1);
        assert_eq!(equip, "INVTYPE_WEAPONMAINHAND");
        let (texture, sell): (Option<String>, i64) = s
            .eval("local t = { GetItemInfo(25) } return t[10], t[11]")
            .unwrap();
        assert_eq!(texture.as_deref(), Some("Interface\\Icons\\INV_Sword_04"));
        assert_eq!(sell, 7);
    }

    /// Ashbringer, item 13262: required level 60, item level 76.
    #[test]
    fn position_four_is_the_item_level_and_five_the_required_level() {
        let mut s = UiScript::new().unwrap();
        s.set_item_template(
            13262,
            ItemTemplateView {
                name: "Ashbringer".into(),
                quality: 5,
                class: 2,
                subclass: 8,
                inventory_type: 17,
                item_type: Some("Weapon".into()),
                item_sub_type: Some("Two-Handed Swords".into()),
                item_level: 76,
                required_level: 60,
                max_count: 1,
                stackable: 1,
                ..Default::default()
            },
        );
        assert_eq!(
            s.eval::<(i64, i64)>("local _, _, _, l, m = GetItemInfo(13262) return l, m")
                .unwrap(),
            (76, 60)
        );
        assert_eq!(
            s.eval::<String>("local _, _, _, _, _, itemType = GetItemInfo(13262) return itemType")
                .unwrap(),
            "Weapon"
        );
        assert_eq!(
            s.eval::<String>(
                "local _, _, _, _, _, _, _, _, equipLoc = GetItemInfo(13262) return equipLoc"
            )
            .unwrap(),
            "INVTYPE_2HWEAPON"
        );
    }

    /// Linen Cloth, item 2589: `max_count 0, stackable 20` in vmangos `item_template`.
    #[test]
    fn position_eight_is_the_stack_size_not_the_unique_cap() {
        let mut s = UiScript::new().unwrap();
        s.set_item_template(
            2589,
            ItemTemplateView {
                name: "Linen Cloth".into(),
                quality: 1,
                class: 7,
                subclass: 0,
                item_type: Some("Trade Goods".into()),
                item_sub_type: Some("Trade Goods".into()),
                max_count: 0,
                stackable: 20,
                ..Default::default()
            },
        );
        let (stack, equip): (i64, String) = s
            .eval("local _,_,_,_,_,_,_,g,h = GetItemInfo(2589) return g,h")
            .unwrap();
        assert_eq!(stack, 20, "Stackable (+0x60), never MaxCount (+0x5c)");
        // InventoryType 0 answers "", not nil.
        assert_eq!(equip, "");
    }

    #[test]
    fn an_uncached_id_returns_nothing_and_asks_nothing() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(
            s.arity("GetItemInfo(2589)").unwrap(),
            0,
            "an unseen template returns NO values"
        );
        assert!(s.eval::<bool>("return (GetItemInfo(2589)) == nil").unwrap());
        assert!(
            s.take_item_stat_asks().is_empty(),
            "no callback, no query (`0x67ca5d`)"
        );

        s.set_item_template(
            2589,
            ItemTemplateView {
                name: "Linen Cloth".into(),
                stackable: 20,
                ..Default::default()
            },
        );
        assert_eq!(
            s.eval::<String>("return (GetItemInfo(2589))").unwrap(),
            "Linen Cloth",
            "the app's push answers the next read"
        );

        // Id 0 and a negative id record no ask.
        assert_eq!(s.arity("GetItemInfo(0)").unwrap(), 0);
        assert_eq!(s.arity("GetItemInfo(-5)").unwrap(), 0);
        assert!(s.take_item_stat_asks().is_empty());
    }

    #[test]
    fn the_argument_forms_are_the_references_own() {
        let mut s = UiScript::new().unwrap();
        s.set_item_template(25, worn_shortsword());

        for arg in ["25", "\"25\"", "25.7"] {
            assert_eq!(
                s.eval::<String>(&format!("return (GetItemInfo({arg}))"))
                    .unwrap(),
                "Worn Shortsword",
                "argument {arg}"
            );
        }

        // An item string's enchant and gems carry into the link (`0x50f630`, `0xa24f04`).
        let (name, link): (String, String) = s
            .eval("local a,b = GetItemInfo(\"item:25:2564:7:0\") return a,b")
            .unwrap();
        assert_eq!(name, "Worn Shortsword");
        assert_eq!(
            link,
            "|cffffffff|Hitem:25:2564:7:0:0:0:0:0:0|h[Worn Shortsword]|h|r"
        );
        // A short string still parses, and `item:` is found anywhere, so a full hyperlink names
        // its item (a case-sensitive search, `0x516cbd`, `0x50f649`).
        assert_eq!(
            s.eval::<String>("local _, link = GetItemInfo(\"item:25\") return link")
                .unwrap(),
            "|cffffffff|Hitem:25:0:0:0:0:0:0:0:0|h[Worn Shortsword]|h|r"
        );
        assert_eq!(
            s.eval::<String>(
                "return (GetItemInfo(\"|cffffffff|Hitem:25:0:0:0|h[Worn Shortsword]|h|r\"))"
            )
            .unwrap(),
            "Worn Shortsword"
        );

        // A bare name, an upper-case `ITEM:` (the search is case-sensitive) and an empty string
        // are id 0: no values and no ask.
        for arg in ["\"Worn Shortsword\"", "\"ITEM:25\"", "\"\""] {
            assert_eq!(
                s.arity(&format!("GetItemInfo({arg})")).unwrap(),
                0,
                "argument {arg} resolves to item id 0"
            );
        }
        assert!(s.take_item_stat_asks().is_empty());

        // Neither a number nor a string raises the usage error.
        let err = s
            .eval::<mlua::Value>("return GetItemInfo(nil)")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Usage: GetItemInfo(itemID|\"name\"|\"itemlink\")"),
            "expected the reference's usage error, got {err}"
        );
    }

    #[test]
    fn the_equip_loc_tokens_are_the_binarys_table() {
        assert_eq!(equip_loc_token(0), "", "index 0 is the shared \"\"");
        assert_eq!(equip_loc_token(1), "INVTYPE_HEAD");
        assert_eq!(equip_loc_token(3), "INVTYPE_SHOULDER", "singular");
        assert_eq!(equip_loc_token(9), "INVTYPE_WRIST", "singular");
        assert_eq!(equip_loc_token(10), "INVTYPE_HAND", "singular");
        assert_eq!(equip_loc_token(17), "INVTYPE_2HWEAPON");
        assert_eq!(equip_loc_token(20), "INVTYPE_ROBE");
        // The four with no `GlobalStrings.lua` entry.
        assert_eq!(equip_loc_token(24), "INVTYPE_AMMO");
        assert_eq!(equip_loc_token(25), "INVTYPE_THROWN");
        assert_eq!(equip_loc_token(26), "INVTYPE_RANGEDRIGHT");
        assert_eq!(equip_loc_token(27), "INVTYPE_QUIVER");
        assert_eq!(equip_loc_token(28), "INVTYPE_RELIC", "the last real token");
        assert_eq!(equip_loc_token(29), "", "the array's trailing \"\"");
        assert_eq!(equip_loc_token(9999), "", "past the array");
    }

    #[test]
    fn the_field_parser_is_the_references_atoi() {
        assert_eq!(reference_atoi("2589"), 2589);
        assert_eq!(reference_atoi("-5"), -5);
        assert_eq!(reference_atoi(""), 0);
        assert_eq!(reference_atoi("abc"), 0);
        assert_eq!(reference_atoi(" 12"), 0, "no leading-whitespace skip");
        assert_eq!(reference_atoi("+12"), 0, "no unary plus");
        assert_eq!(reference_atoi("12abc"), 12, "stops at the first non-digit");
        // An overflow wraps in 32 bits.
        assert_eq!(reference_atoi("2147483648"), i64::from(i32::MIN));
        assert_eq!(reference_atoi("-2147483648"), i64::from(i32::MIN));
        assert_eq!(reference_atoi("4294967295"), -1);
        assert_eq!(reference_atoi("-4294967295"), 1);
        assert_eq!(reference_atoi("4294967301"), 5);
    }
}

#[cfg(test)]
mod quality_color_tests {
    use crate::script::UiScript;

    #[test]
    fn get_item_quality_color_is_the_references_own_table() {
        let s = UiScript::new().unwrap();
        let hex = |q: i64| {
            s.eval::<String>(&format!(
                "local r,g,b,h = GetItemQualityColor({q}) return h"
            ))
            .unwrap()
        };
        for (q, want) in [
            (0, "|cff9d9d9d"),
            (1, "|cffffffff"),
            (2, "|cff1eff00"),
            (3, "|cff0070dd"),
            (4, "|cffa335ee"),
            (5, "|cffff8000"),
            (6, "|cffe6cc80"),
            (7, "|cffe6cc80"),
        ] {
            assert_eq!(hex(q), want, "quality {q}");
        }

        // The floats are byte / 255: Epic's red is 0xa3.
        let r = s
            .eval::<f64>("local r = GetItemQualityColor(4) return r")
            .unwrap();
        assert!((r - 163.0 / 255.0).abs() < 1e-9, "epic red was {r}");

        // 8 and up answer Common.
        assert_eq!(hex(8), "|cffffffff");
        assert_eq!(hex(99), "|cffffffff");
        // The compare is unsigned, so a negative answers Common too.
        assert_eq!(hex(-1), "|cffffffff");
        assert_eq!(hex(-99), "|cffffffff");
    }
}
