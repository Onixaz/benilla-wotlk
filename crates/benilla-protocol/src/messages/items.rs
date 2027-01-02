//! Item messages. Item templates are not in descriptors: `CMSG_ITEM_QUERY_SINGLE` (opcode 86,
//! entry and guid) asks, and `SMSG_ITEM_QUERY_SINGLE_RESPONSE` (88) answers in the field order of
//! vmangos `ItemHandler.cpp:269-415`, every build conditional included at 5875. A miss is the lone
//! `u32` `entry | 0x8000_0000`.

use std::io;

use crate::wire::{read_cstring, read_f32_le, read_i32_le, read_u32_le, read_u64_le, read_u8};

/// One item template, as `SMSG_ITEM_QUERY_SINGLE_RESPONSE` carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemInfo {
    pub class: u32,
    pub subclass: u32,
    /// The subclass whose impact sounds the item takes, -1 for its own (`ItemRec+0xc`).
    pub sound_override_subclass: i32,
    pub name: String,
    /// `ItemDisplayInfo.dbc` id, for the icon and model.
    pub display_info_id: u32,
    /// 0 poor to 6 artifact; indexes the quality colour table.
    pub quality: u32,
    /// `ItemPrototypeFlags` bits (conjured, lootable, wrapper, …); tooltip lines key on them.
    pub flags: u32,
    /// Copper a vendor charges per [`crate::messages::VendorItem::buy_count`] stack.
    pub buy_price: u32,
    /// Copper a vendor pays per unit; 0 is unsellable, the tooltip's "No sell price" line.
    pub sell_price: u32,
    /// `InventoryType`, the equip-slot family (1 head, 21/22 main/off-hand weapon, …).
    pub inventory_type: u32,
    /// Class bitmask; `-1`, all bits, means no restriction.
    pub allowable_class: i32,
    /// Race bitmask; `-1` means no restriction.
    pub allowable_race: i32,
    /// Item level, the `DurabilityCosts.dbc` row for the repair cost.
    pub item_level: u32,
    /// The "Requires Level N" line; 0 means none.
    pub required_level: u32,
    /// `SkillLine.dbc` id; 0 means none.
    pub required_skill: u32,
    /// The minimum [`Self::required_skill`] value.
    pub required_skill_rank: u32,
    /// A `Spell.dbc` id the player must know to use the item.
    pub required_spell: u32,
    pub required_honor_rank: u32,
    pub required_city_rank: u32,
    /// `Faction.dbc` id; 0 means none.
    pub required_rep_faction: u32,
    /// Sent as 0 whenever [`Self::required_rep_faction`] is 0 (`ItemHandler.cpp:321-322`).
    pub required_rep_rank: u32,
    /// `MaxCount`, 0 uncapped; the tooltip's "Unique" lines derive from it and [`Self::flags`].
    pub max_count: u32,
    /// Maximum stack size; 1 does not stack.
    pub stackable: u32,
    /// Slots a bag grants; 0 for anything else.
    pub container_slots: u32,
    /// The `ItemStat` block (10 slots in 1.12.1, `StatsCount` in 3.3.5a) as `(type, value)`,
    /// all-zero slots dropped, in wire order
    /// (`ItemModType`: 0 mana, 1 health, 3 agility, 4 strength, 5 intellect, 6 spirit, 7 stamina).
    pub stats: Vec<(u32, i32)>,
    /// The `Damage` block (5 slots in 1.12.1, 2 in 3.3.5a), entries with `max > 0` only, in wire order.
    pub damages: Vec<ItemDamage>,
    /// Damage block 0's minimum, whether or not block 0 is in [`Self::damages`].
    pub dmg_min: f32,
    /// Damage block 0's per-hit maximum.
    pub dmg_max: f32,
    /// Damage block 0's school (0 physical, 1 Holy … 6 Arcane).
    pub dmg_type: u32,
    /// The first slot of the wire's 7-wide resistance run.
    pub armor: u32,
    /// The other six resistances: holy, fire, nature, frost, shadow, arcane (`int32` in vmangos).
    pub resistances: [i32; 6],
    /// Attack delay in milliseconds (the tooltip's "Speed" = delay / 1000).
    pub delay_ms: u32,
    /// The projectile a ranged weapon consumes (0 none, 2 arrow, 3 bullet).
    pub ammo_type: u32,
    /// A ranged weapon's range multiplier.
    pub ranged_mod_range: f32,
    /// The 5-slot `ItemSpell` block, `spell_id != 0` only, in wire order; positions here are not
    /// block ordinals, [`ItemSpellEntry::index`] is.
    pub spells: Vec<ItemSpellEntry>,
    /// Block 0's `SpellCharges`, unfiltered: the reference's `template+0x144`.
    pub spell_charges_0: i32,
    /// The first ON_USE (trigger 0) spell block: what a use casts, and the item's cooldown key (the
    /// reference's `GetItemCooldown` scan).
    pub use_spell: Option<ItemUseSpell>,
    /// `ItemBondingType` (0 none … 4 quest-bind).
    pub bonding: u32,
    /// Flavor text, the tooltip's italic line; empty for none.
    pub description: String,
    /// A readable item's `PageText.wdb` id; 0 for none.
    pub page_text: u32,
    /// `Languages.dbc` id a readable's text is written in.
    pub language_id: u32,
    /// `PageTextMaterial.dbc` id, the book frame's background.
    pub page_material: u32,
    /// The quest this item starts; 0 for none.
    pub start_quest: u32,
    /// `Lock.dbc` id; nonzero means the item must be picked or keyed open.
    pub lock_id: u32,
    /// `Material.dbc` id, for the item's sounds.
    pub material: u32,
    /// Sheath style, in the values of the descriptor's virtual-item sheath byte.
    pub sheath: u32,
    /// `ItemRandomProperties.dbc` id for an "of the Whale" suffix, rolled per instance.
    pub random_property: u32,
    /// `ItemRandomSuffix.dbc` group id (`[template+0x1a0]`), rolled per instance.
    pub random_suffix: u32,
    /// A shield's block value.
    pub block: u32,
    /// `ItemSet.dbc` id; 0 for none.
    pub item_set: u32,
    /// 0 for items without durability.
    pub max_durability: u32,
    /// `AreaTable.dbc` zone the item is bound to; 0 for anywhere.
    pub area: u32,
    /// `Map.dbc` map the item is bound to; 0 for anywhere.
    pub map: u32,
    /// The specialised container an item belongs in (1 quiver, 2 ammo pouch, 3 soul bag, 6 herb, 7
    /// enchanting, 8 engineering, 9 keyring; 0 none). An enum, not a mask, in 1.12: the reference's
    /// `HasKey` tests `== 9`.
    pub bag_family: u32,
    /// The `TotemCategory.dbc` row this item is a tool for, 0 none (`ItemRec+0x1bc`).
    pub totem_category: u32,
    /// `SocketColor` per socket, a mask (1 meta, 2 red, 4 yellow, 8 blue); 0 for no socket.
    pub socket_colors: [u32; 3],
    /// The `SpellItemEnchantment.dbc` row a full match of gems grants; 0 for none.
    pub socket_bonus: u32,
    /// A gem's `GemProperties.dbc` row; 0 for anything else.
    pub gem_properties: u32,
    /// `Flags2`, the second flag word.
    pub flags2: u32,
    /// `RequiredDisenchantSkill`, -1 when the item cannot be disenchanted.
    pub required_disenchant_skill: i32,
    /// The `ItemLimitCategory.dbc` row whose carry limit the item shares, 0 none (`ItemRec+0x1ec`).
    pub item_limit_category: u32,
    /// `ScalingStatDistribution.dbc` id (`ItemRec+0xb8`), the stats a scaling item spreads.
    pub scaling_stat_distribution: u32,
    /// The scaling mask (`ItemRec+0xbc`): nonzero makes the item scale; its bits pick the budget,
    /// armor and damage columns of `ScalingStatValues.dbc`.
    pub scaling_stat_value: u32,
    /// `ArmorDamageModifier` (`ItemRec+0x1e4`), a float; above 0 the armor line reads green.
    pub armor_damage_modifier: f32,
    /// `Duration` in seconds (`ItemRec+0x1e8`), signed; 0 for an item that does not expire.
    pub duration: i32,
    /// `Holidays.dbc` id of the holiday the item belongs to (`ItemRec+0x1f0`); 0 for none.
    pub holiday: u32,
}

impl ItemInfo {
    /// The reference's `template+0x144 != 0 && != -1` (`-1` unlimited, `0` none), which gates the
    /// use path's mode-`0x20` search for a copy with charges left.
    pub fn has_finite_charges(&self) -> bool {
        self.spell_charges_0 != 0 && self.spell_charges_0 != -1
    }

    /// Consumable as the action bar's count means it (reference `IsConsumableAction`): ammo or
    /// thrown, or an ON_USE spell with negative charges, which use the item up. Neither positive
    /// charges nor `Class` count: a mount, with charges 0, shows no count.
    pub fn is_consumable(&self) -> bool {
        const INVTYPE_AMMO: u32 = 0x18;
        const INVTYPE_THROWN: u32 = 0x19;
        matches!(self.inventory_type, INVTYPE_AMMO | INVTYPE_THROWN)
            || self.spells.iter().any(|s| s.trigger == 0 && s.charges < 0)
    }

    /// The reference `PlaceAction`'s only item filter: an on-use spell or anything equippable, bags
    /// included; anything else is refused silently.
    pub fn placeable_on_action_bar(&self) -> bool {
        self.use_spell.is_some() || self.inventory_type != 0
    }

    /// Whether the tooltip shows the green `<Right Click to Open>` line, given the instance's
    /// `ITEM_FIELD_FLAGS`: lootable and, if locked, unlocked; or a wrapped gift. An object-less
    /// view (a hyperlink, a merchant row) gets no line at all. Stricter than [`Self::opens_loot`]
    /// on purpose: the click still sends for a locked box.
    pub fn shows_open_line(&self, instance_flags: u32) -> bool {
        let lootable = self.flags & ITEM_FLAG_LOOTABLE != 0
            && (self.lock_id == 0 || instance_flags & ITEM_DYNFLAG_UNLOCKED != 0);
        lootable || self.unwraps_gift(instance_flags)
    }

    /// Whether a right-click sends `CMSG_OPEN_ITEM` to unwrap a gift. The reference tests it before
    /// the quest-starter and readable arms; the loot arm comes after them.
    pub fn unwraps_gift(&self, instance_flags: u32) -> bool {
        self.flags & ITEM_FLAG_WRAPPER != 0 && instance_flags & ITEM_DYNFLAG_WRAPPED != 0
    }

    /// Whether a right-click arms the gift-wrap cursor: wrapping paper, not a wrapped present.
    /// Nothing is sent (locks the paper and sets cursor mode 2); the next left-click on a container
    /// slot sends [`wrap_item`].
    pub fn begins_gift_wrap(&self, instance_flags: u32) -> bool {
        self.flags & ITEM_FLAG_WRAPPER != 0 && instance_flags & ITEM_DYNFLAG_WRAPPED == 0
    }

    /// Whether a right-click sends `CMSG_OPEN_ITEM` to loot the item: the bare template bit with no
    /// lock test, so a locked box still sends and the server answers `EQUIP_ERR_ITEM_LOCKED`.
    pub fn opens_loot(&self) -> bool {
        self.flags & ITEM_FLAG_LOOTABLE != 0
    }
}

/// Template bit: right-click opens a loot window, as on a clam or lockbox (`ItemPrototype.h:66`).
pub const ITEM_FLAG_LOOTABLE: u32 = 0x0000_0004;
/// Template bit for gift wrapping (`ItemPrototype.h:73`).
pub const ITEM_FLAG_WRAPPER: u32 = 0x0000_0200;
/// Template bit for a petition charter: the item readers return no enchant for it (`0x518b36`, `0x707390`).
pub const ITEM_FLAG_PETITION: u32 = 0x0000_2000;
/// Instance (`ITEM_FIELD_FLAGS`) bit a lockbox gains once picked or keyed open.
pub const ITEM_DYNFLAG_UNLOCKED: u32 = 0x0000_0004;
/// Instance bit on a wrapped gift; opening it swaps the entry back from `character_gifts`.
pub const ITEM_DYNFLAG_WRAPPED: u32 = 0x0000_0008;

/// One `Damage` block of [`ItemInfo::damages`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemDamage {
    pub min: f32,
    pub max: f32,
    /// 0 physical, 1 Holy … 6 Arcane (`Resistances.dbc` id).
    pub school: u32,
}

/// One template spell block of [`ItemInfo::spells`]. Negative `charges` use the item up when they
/// run out, positive ones leave it (`ItemPrototype::_ItemSpell::SpellCharges`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemSpellEntry {
    /// The template block ordinal (0..4).
    pub index: u8,
    pub spell_id: u32,
    /// `ItemSpelltriggerType`: 0 ON_USE, 1 ON_EQUIP, 2 CHANCE_ON_HIT.
    pub trigger: u32,
    pub charges: i32,
    /// Use-cooldown ms; negative = the spell's own `RecoveryTime`.
    pub cooldown_ms: i32,
    /// Shared-cooldown category (potions 4, …); the wire's resolved value.
    pub category: u32,
    /// Category cooldown ms; negative = the spell's own `CategoryRecoveryTime`.
    pub category_cooldown_ms: i32,
}

/// An item's first ON_USE spell block. The server substitutes the spell's own cooldowns for unset
/// ones (`ItemHandler.cpp:354-380`), but a `-1` can still arrive; negative means the spell's
/// `Spell.dbc` value, as the reference's cooldown start reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemUseSpell {
    pub spell_id: u32,
    /// Use-cooldown ms; negative = the spell's own `RecoveryTime`.
    pub cooldown_ms: i32,
    /// Shared-cooldown category (potions 4, …); the wire's resolved value.
    pub category: u32,
    /// Category cooldown ms; negative = the spell's own `CategoryRecoveryTime`.
    pub category_cooldown_ms: i32,
}

/// The 5 template spell blocks, six words each in 1.12.1 and 3.3.5a alike: the kept blocks,
/// block 0's charges unfiltered, and the first ON_USE block.
type SpellBlocks = (Vec<ItemSpellEntry>, i32, Option<ItemUseSpell>);

fn read_spell_blocks(r: &mut &[u8]) -> io::Result<SpellBlocks> {
    let mut spells = Vec::new();
    let mut use_spell = None;
    // Kept even when block 0 has no spell: the reference's charge test reads it regardless.
    let mut spell_charges_0 = 0;
    for block in 0..5u8 {
        let spell_id = read_u32_le(r)?;
        let trigger = read_u32_le(r)?;
        let charges = read_i32_le(r)?;
        let cooldown_ms = read_i32_le(r)?;
        let category = read_u32_le(r)?;
        let category_cooldown_ms = read_i32_le(r)?;
        if block == 0 {
            spell_charges_0 = charges;
        }
        if spell_id != 0 {
            spells.push(ItemSpellEntry {
                index: block,
                spell_id,
                trigger,
                charges,
                cooldown_ms,
                category,
                category_cooldown_ms,
            });
            if use_spell.is_none() && trigger == 0 {
                use_spell = Some(ItemUseSpell {
                    spell_id,
                    cooldown_ms,
                    category,
                    category_cooldown_ms,
                });
            }
        }
    }
    Ok((spells, spell_charges_0, use_spell))
}

/// Read 3.3.5a's `SMSG_ITEM_QUERY_SINGLE_RESPONSE` (AzerothCore `ItemHandler.cpp`
/// `HandleItemQuerySingleOpcode`, build 12340) into the shared [`ItemInfo`]. Against 1.12.1 it
/// adds `SoundOverrideSubclass` after the subclass, `Flags2` after the flags, a `StatsCount` ahead
/// of a stat run that long, `ScalingStatDistribution` and `ScalingStatValue` after it,
/// `RandomSuffix` after the random property and a 14-word trailer after the bag family, and it
/// carries 2 damage blocks, not 5. The added fields other than the sound override and the two scaling
/// ones have no shared place and are read past.
/// Decode an `SMSG_ITEM_QUERY_SINGLE_RESPONSE` body kept by the item cache: the entry, and the
/// template or `None` for the server's unknown entry.
pub fn decode_item_query_response(mut body: &[u8]) -> io::Result<(u32, Option<ItemInfo>)> {
    read_item_query_response_wotlk(&mut body)
}

/// One item-cache record with the bytes it was read from, which the item cache's file stores as
/// a single response.
pub(super) fn read_item_query_record(r: &mut &[u8]) -> io::Result<super::ItemQueryRecord> {
    let start = *r;
    let (entry, info) = read_item_query_response_wotlk(r)?;
    Ok(super::ItemQueryRecord {
        entry,
        info: info.map(Box::new),
        wire: start[..start.len() - r.len()].to_vec(),
    })
}

pub(super) fn read_item_query_response_wotlk(r: &mut &[u8]) -> io::Result<(u32, Option<ItemInfo>)> {
    let entry = read_u32_le(r)?;
    if entry & 0x8000_0000 != 0 {
        return Ok((entry & 0x7FFF_FFFF, None));
    }
    let class = read_u32_le(r)?;
    let subclass = read_u32_le(r)?;
    let sound_override_subclass = read_i32_le(r)?;
    let name = read_cstring(r)?;
    for _ in 0..3 {
        let _ = read_cstring(r)?; // name2..name4, always sent empty
    }
    let display_info_id = read_u32_le(r)?;
    let quality = read_u32_le(r)?;
    let flags = read_u32_le(r)?;
    let flags2 = read_u32_le(r)?;
    let buy_price = read_u32_le(r)?;
    let sell_price = read_u32_le(r)?;
    let inventory_type = read_u32_le(r)?;
    let allowable_class = read_i32_le(r)?;
    let allowable_race = read_i32_le(r)?;
    let item_level = read_u32_le(r)?;
    let required_level = read_u32_le(r)?;
    let required_skill = read_u32_le(r)?;
    let required_skill_rank = read_u32_le(r)?;
    let required_spell = read_u32_le(r)?;
    let required_honor_rank = read_u32_le(r)?;
    let required_city_rank = read_u32_le(r)?;
    let required_rep_faction = read_u32_le(r)?;
    let required_rep_rank = read_u32_le(r)?;
    let max_count = read_u32_le(r)?;
    let stackable = read_u32_le(r)?;
    let container_slots = read_u32_le(r)?;

    // `StatsCount` ItemStat { type, value } pairs; the template holds at most 10.
    let stats_count = read_u32_le(r)?;
    if stats_count > 10 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "item StatsCount above 10",
        ));
    }
    let mut stats = Vec::new();
    for _ in 0..stats_count {
        let stat_type = read_u32_le(r)?;
        let stat_value = read_i32_le(r)?;
        if stat_type != 0 || stat_value != 0 {
            stats.push((stat_type, stat_value));
        }
    }
    let scaling_stat_distribution = read_u32_le(r)?;
    let scaling_stat_value = read_u32_le(r)?;

    // 2 Damage { min f32, max f32, type u32 }; block 0 also fills dmg_* unfiltered.
    let dmg_min = read_f32_le(r)?;
    let dmg_max = read_f32_le(r)?;
    let dmg_type = read_u32_le(r)?;
    let mut damages = Vec::new();
    if dmg_max > 0.0 {
        damages.push(ItemDamage {
            min: dmg_min,
            max: dmg_max,
            school: dmg_type,
        });
    }
    let min = read_f32_le(r)?;
    let max = read_f32_le(r)?;
    let school = read_u32_le(r)?;
    if max > 0.0 {
        damages.push(ItemDamage { min, max, school });
    }

    let armor = read_u32_le(r)?;
    // Holy, fire, nature, frost, shadow, arcane.
    let mut resistances = [0i32; 6];
    for res in &mut resistances {
        *res = read_i32_le(r)?;
    }

    let delay_ms = read_u32_le(r)?;
    let ammo_type = read_u32_le(r)?;
    let ranged_mod_range = read_f32_le(r)?;

    let (spells, spell_charges_0, use_spell) = read_spell_blocks(r)?;

    let bonding = read_u32_le(r)?;
    let description = read_cstring(r)?;
    let page_text = read_u32_le(r)?;
    let language_id = read_u32_le(r)?;
    let page_material = read_u32_le(r)?;
    let start_quest = read_u32_le(r)?;
    let lock_id = read_u32_le(r)?;
    let material = read_u32_le(r)?;
    let sheath = read_u32_le(r)?;
    let random_property = read_u32_le(r)?;
    let random_suffix = read_u32_le(r)?;
    let block = read_u32_le(r)?;
    let item_set = read_u32_le(r)?;
    let max_durability = read_u32_le(r)?;
    let area = read_u32_le(r)?;
    let map = read_u32_le(r)?;
    let bag_family = read_u32_le(r)?;

    let totem_category = read_u32_le(r)?;
    let mut socket_colors = [0u32; 3];
    for color in &mut socket_colors {
        *color = read_u32_le(r)?;
        let _content = read_u32_le(r)?;
    }
    let socket_bonus = read_u32_le(r)?;
    let gem_properties = read_u32_le(r)?;
    let required_disenchant_skill = read_i32_le(r)?;
    let armor_damage_modifier = read_f32_le(r)?;
    let duration = read_i32_le(r)?;
    let item_limit_category = read_u32_le(r)?;
    let holiday = read_u32_le(r)?;

    Ok((
        entry,
        Some(ItemInfo {
            class,
            subclass,
            sound_override_subclass,
            name,
            display_info_id,
            quality,
            flags,
            buy_price,
            sell_price,
            inventory_type,
            allowable_class,
            allowable_race,
            item_level,
            required_level,
            required_skill,
            required_skill_rank,
            required_spell,
            required_honor_rank,
            required_city_rank,
            required_rep_faction,
            required_rep_rank,
            max_count,
            stackable,
            container_slots,
            stats,
            damages,
            dmg_min,
            dmg_max,
            dmg_type,
            armor,
            resistances,
            delay_ms,
            ammo_type,
            ranged_mod_range,
            spells,
            spell_charges_0,
            use_spell,
            bonding,
            description,
            page_text,
            language_id,
            page_material,
            start_quest,
            lock_id,
            material,
            sheath,
            random_property,
            random_suffix,
            block,
            item_set,
            max_durability,
            area,
            map,
            bag_family,
            totem_category,
            socket_colors,
            socket_bonus,
            gem_properties,
            flags2,
            required_disenchant_skill,
            item_limit_category,
            scaling_stat_distribution,
            scaling_stat_value,
            armor_damage_modifier,
            duration,
            holiday,
        }),
    ))
}

/// Body of `CMSG_ITEM_QUERY_SINGLE`: entry, then a full item guid (0 with no instance in hand).
pub fn item_query(entry: u32, guid: u64) -> Vec<u8> {
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&entry.to_le_bytes());
    body.extend_from_slice(&guid.to_le_bytes());
    body
}

/// The player's own bag index (`INVENTORY_SLOT_BAG_0`): `slot` then indexes the player's item
/// array: equipment 0-18, bags 19-22, backpack 23-38, bank 39-66, bank bags 67-73, buyback 74-85,
/// keyring 86-117.
pub const BAG_PLAYER_INVENTORY: u8 = 255;
/// The backpack's first player-array slot (`INVENTORY_SLOT_ITEM_START`).
pub const SLOT_PACK_FIRST: u8 = 23;
/// The first equipped-bag player-array slot (`INVENTORY_SLOT_BAG_START`; bags occupy 19-22).
pub const SLOT_BAG_FIRST: u8 = 19;
/// The bank's first item slot; `GetContainerNumFreeSlots(-1)` walks 39-66 (`0x5d7590`).
pub const SLOT_BANK_FIRST: u8 = 39;
/// The bank's item slots, `GetContainerNumSlots(-1)` (`0x5d74a0`).
pub const BANK_SLOTS: u8 = 28;
/// The first bank-bag slot; `ContainerIDToInventoryID` maps containers 5-11 to 68-74 (`0x5d6f60`).
pub const SLOT_BANK_BAG_FIRST: u8 = 67;
/// The bank bags; `GetNumBankSlots` reports full from 7 (`0x57bab0`).
pub const BANK_BAGS: u8 = 7;
/// The keyring's first slot (AzerothCore `KEYRING_SLOT_START`).
pub const SLOT_KEYRING_FIRST: u8 = 86;
/// The keyring's slots, `GetContainerNumSlots(-2)` (`0x5d74a0`).
pub const KEYRING_SLOTS: u8 = 32;

/// The `SpellCastTargets` block of a `CMSG_USE_ITEM`, the same block a `CMSG_CAST_SPELL` carries:
/// the reference's cast send only picks the opcode.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum UseItemTarget {
    /// Mask 0 (`TARGET_FLAG_SELF`): an ordinary consumable; the server resolves the target.
    #[default]
    SelfImplicit,
    /// `TARGET_FLAG_UNIT` and a packed guid: a bandage, a soulstone, an offensive trinket.
    Unit(u64),
    /// `TARGET_FLAG_GAMEOBJECT` and a packed guid: a key used on a lock, which the server honours
    /// only from an item cast (`Spell.cpp:7892`). The mask is `0x0800` alone; the reference's
    /// target binding never writes `TARGET_FLAG_LOCKED`.
    Object(u64),
    /// `TARGET_FLAG_DEST_LOCATION` and its point: a thrown item, dynamite or a grenade.
    Dest(super::spells::TargetPoint),
    /// `TARGET_FLAG_ITEM` and a packed guid: a poison, oil or stone applied to a clicked item.
    Item(u64),
    /// `TARGET_FLAG_TRADE_ITEM` and the not-traded slot in the guid's place.
    TradeItem,
    /// `TARGET_FLAG_SOURCE_LOCATION` and its point (the location binding); only items
    /// carrying spell 265, such as Martin Fury, use it. vmangos reads it before the dest.
    Source(super::spells::TargetPoint),
    /// A corpse bit and the corpse's packed guid: Goblin Jumper Cables' Defibrillate
    /// (`Targets 0x8000`) on a released player's corpse.
    Corpse(super::spells::CorpseTarget, u64),
    /// `TARGET_FLAG_GLYPH_SLOT` and no payload; the 0-based socket rides in the glyph index
    /// (`0x80c57b`): a glyph inscribed from the bags.
    Glyph(u32),
}

/// Body of `CMSG_USE_ITEM` (opcode 171) as the 12340 sender writes it (`0x80b28b`): bag index (a
/// bag's player-array slot 19-22, or [`BAG_PLAYER_INVENTORY`]), slot within it, `castCount`, the
/// cast's `spellId`, the item's full `u64` guid (`0x80b2d1`), a `u32` glyph index (`0x80b2d6`, 0
/// but for a [`UseItemTarget::Glyph`]), then the tail `CMSG_CAST_SPELL` shares.
pub fn use_item(
    cast_count: u8,
    bag_index: u8,
    slot: u8,
    spell_id: u32,
    item_guid: u64,
    target: UseItemTarget,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(32);
    body.push(bag_index);
    body.push(slot);
    body.push(cast_count);
    body.extend_from_slice(&spell_id.to_le_bytes());
    body.extend_from_slice(&item_guid.to_le_bytes());
    let glyph_index = match target {
        UseItemTarget::Glyph(socket) => socket,
        _ => 0,
    };
    body.extend_from_slice(&glyph_index.to_le_bytes());
    put_cast_targets(&mut body, target);
    body
}

/// The tail every cast opcode shares from `0x80b351`: `u8 castFlags`, the mask, and the target's
/// payload.
pub(super) fn put_cast_targets(body: &mut Vec<u8>, target: UseItemTarget) {
    use super::spells::{
        put_cast_tail, put_target_guid, put_target_point, TARGET_FLAG_DEST_LOCATION,
        TARGET_FLAG_GAMEOBJECT, TARGET_FLAG_GLYPH_SLOT, TARGET_FLAG_ITEM,
        TARGET_FLAG_SOURCE_LOCATION, TARGET_FLAG_TRADE_ITEM, TARGET_FLAG_UNIT, TRADE_ENCHANT_SLOT,
    };
    let (mask, guid) = match target {
        UseItemTarget::SelfImplicit => {
            put_cast_tail(body, 0);
            return;
        }
        UseItemTarget::Glyph(_) => {
            put_cast_tail(body, TARGET_FLAG_GLYPH_SLOT);
            return;
        }
        UseItemTarget::Unit(guid) => (TARGET_FLAG_UNIT, guid),
        UseItemTarget::Object(guid) => (TARGET_FLAG_GAMEOBJECT, guid),
        UseItemTarget::Item(guid) => (TARGET_FLAG_ITEM, guid),
        UseItemTarget::TradeItem => (TARGET_FLAG_TRADE_ITEM, TRADE_ENCHANT_SLOT),
        UseItemTarget::Corpse(corpse, guid) => (corpse.target_flag(), guid),
        UseItemTarget::Dest(dest) => {
            put_cast_tail(body, TARGET_FLAG_DEST_LOCATION);
            put_target_point(body, dest);
            return;
        }
        UseItemTarget::Source(src) => {
            put_cast_tail(body, TARGET_FLAG_SOURCE_LOCATION);
            put_target_point(body, src);
            return;
        }
    };
    put_cast_tail(body, mask);
    put_target_guid(body, guid);
}

/// Body of `CMSG_OPEN_ITEM` (opcode 172, `Server/Packets/Spell.h:36-45`): bag index and slot, as
/// in [`use_item`]. The server loots the item on its own guid, or unwraps a gift in place.
pub fn open_item(bag_index: u8, slot: u8) -> Vec<u8> {
    vec![bag_index, slot]
}

/// Body of `CMSG_WRAP_ITEM` (opcode 467, `Server/Packets/Item.cpp:121-127`): the paper's bag and
/// slot, then the target's. The server refuses with `SMSG_INVENTORY_CHANGE_FAILURE`; success is
/// only field updates, the target taking the paper's gift entry and `ITEM_DYNFLAG_WRAPPED`.
pub fn wrap_item(gift_bag: u8, gift_slot: u8, item_bag: u8, item_slot: u8) -> Vec<u8> {
    vec![gift_bag, gift_slot, item_bag, item_slot]
}

/// Body of `CMSG_AUTOEQUIP_ITEM` (opcode 266, `Server/Packets/Item.cpp:17-21`): source bag and
/// slot. The reference sends it instead of `CMSG_USE_ITEM` for an equippable item; the server
/// picks the slot.
pub fn auto_equip_item(bag_index: u8, slot: u8) -> Vec<u8> {
    vec![bag_index, slot]
}

/// Body of `CMSG_AUTOSTORE_BAG_ITEM` (opcode 267, `Server/Packets/Item.cpp:23-28`): source bag
/// and slot, then the bag to store into; the server picks the slot.
pub fn auto_store_bag_item(src_bag: u8, src_slot: u8, dst_bag: u8) -> Vec<u8> {
    vec![src_bag, src_slot, dst_bag]
}

/// Body of `CMSG_SWAP_ITEM` (opcode 268, `Server/Packets/Item.cpp:30-36`): destination bag and
/// slot first, then the source; a move with an equipped bag at either end.
pub fn swap_item(dst_bag: u8, dst_slot: u8, src_bag: u8, src_slot: u8) -> Vec<u8> {
    vec![dst_bag, dst_slot, src_bag, src_slot]
}

/// Body of `CMSG_SWAP_INV_ITEM` (opcode 269): destination then source slot in the player's own
/// array, as 12340 writes them (`0x6dfb74`); an empty destination makes it a move.
pub fn swap_inv_item(src_slot: u8, dst_slot: u8) -> Vec<u8> {
    vec![dst_slot, src_slot]
}

/// Body of `CMSG_SPLIT_ITEM` (opcode 270): source bag and slot, destination bag and slot, then a
/// u32 count (`0x6dba7f`).
pub fn split_item(src_bag: u8, src_slot: u8, dst_bag: u8, dst_slot: u8, count: u32) -> Vec<u8> {
    let mut body = vec![src_bag, src_slot, dst_bag, dst_slot];
    body.extend_from_slice(&count.to_le_bytes());
    body
}

/// Body of `CMSG_DESTROYITEM` (opcode 273): bag, slot, then the count as a `u32` (`0x522414`), 0
/// for the whole stack.
pub fn destroy_item(bag: u8, slot: u8, count: u32) -> Vec<u8> {
    let mut body = vec![bag, slot];
    body.extend_from_slice(&count.to_le_bytes());
    body
}

/// Body of `CMSG_SET_AMMO` (opcode `0x268`): the ammo's item entry, not a bag and slot; the
/// reference's auto-equip sender sends it for ammo, and the stack stays in its bag.
pub fn set_ammo(entry: u32) -> Vec<u8> {
    entry.to_le_bytes().to_vec()
}

/// A refused inventory operation, `SMSG_INVENTORY_CHANGE_FAILURE` (`0x6e30ae`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryFailure {
    /// The `InventoryResult`; 0 ends the handler with nothing else read.
    pub reason: u8,
    /// The item the refusal unlocks, its spell cancelled (`0x6e3249`); 0 for none.
    pub item: u64,
    /// The second item the refusal unlocks (`0x6e326f`); 0 for none.
    pub item2: u64,
    /// The bag byte, which reason 16 names a bag by (`0x6d6720`); 255 names none.
    pub bag_slot: u8,
    pub tail: InventoryFailureTail,
}

/// The per-reason tail after the bag byte (switch at `0x6e3107`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InventoryFailureTail {
    None,
    /// Reasons 1 and `0x57`: the required level, the line's `%d` (`0x6e311b`).
    RequiredLevel(u32),
    /// Reason `0x51`: the item, slot and container of the server's bind confirm (`0x6e314c`).
    BindConfirm {
        item: u64,
        slot: u32,
        container: u64,
    },
    /// Reasons `0x54`, `0x55` and `0x59`: an `ItemLimitCategory.dbc` id (`0x6e31a6`).
    LimitCategory(u32),
}

/// Read `SMSG_INVENTORY_CHANGE_FAILURE`: a `u8` reason and, unless it is 0, two item guids, the bag
/// byte (`0x6e30d2`-`0x6e30e8`), then the reason's tail.
pub(super) fn read_inventory_change_failure(r: &mut &[u8]) -> io::Result<InventoryFailure> {
    let reason = read_u8(r)?;
    if reason == 0 {
        return Ok(InventoryFailure {
            reason,
            item: 0,
            item2: 0,
            bag_slot: 0,
            tail: InventoryFailureTail::None,
        });
    }
    let item = read_u64_le(r)?;
    let item2 = read_u64_le(r)?;
    let bag_slot = read_u8(r)?;
    let tail = match reason {
        1 | 0x57 => InventoryFailureTail::RequiredLevel(read_u32_le(r)?),
        0x51 => InventoryFailureTail::BindConfirm {
            item: read_u64_le(r)?,
            slot: read_u32_le(r)?,
            container: read_u64_le(r)?,
        },
        0x54 | 0x55 | 0x59 => InventoryFailureTail::LimitCategory(read_u32_le(r)?),
        _ => InventoryFailureTail::None,
    };
    Ok(InventoryFailure {
        reason,
        item,
        item2,
        bag_slot,
        tail,
    })
}

/// Read `SMSG_ITEM_TIME_UPDATE` (`Objects/Item.cpp:1096-1106`): item guid, then seconds left, and
/// no player guid after. Sent for every duration item on world enter and on each change.
pub(super) fn read_item_time(r: &mut &[u8]) -> io::Result<(u64, u32)> {
    let item_guid = read_u64_le(r)?;
    let seconds = read_u32_le(r)?;
    Ok((item_guid, seconds))
}

/// Read `SMSG_OPEN_CONTAINER`, the bag's guid, sent when an auto-equip lands in a bag slot
/// (`ItemHandler.cpp:227`); the reference fires only `BAG_OPEN` from it.
pub(super) fn read_open_container(r: &mut &[u8]) -> io::Result<u64> {
    read_u64_le(r)
}

/// Read `SMSG_ITEM_ENCHANT_TIME_UPDATE` (`Server/Packets/Item.cpp:161-169`): item guid, slot,
/// seconds, then our own guid, left unread. The reference stores 0 seconds as no timer, not as a
/// timer at zero.
pub(super) fn read_item_enchant_time(r: &mut &[u8]) -> io::Result<(u64, u32, u32)> {
    let item_guid = read_u64_le(r)?;
    let slot = read_u32_le(r)?;
    let seconds = read_u32_le(r)?;
    Ok((item_guid, slot, seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The query-response parse goldens are in `tests/items.rs`; do not duplicate them here.

    // Item-move body goldens follow vmangos `Server/Packets/Item.cpp`; every field is a `u8`.

    #[test]
    fn open_container_decodes() {
        let body = 0x4000_0000_0012_3456u64.to_le_bytes();
        match crate::messages::parse_server(crate::messages::opcode::SMSG_OPEN_CONTAINER, &body)
            .unwrap()
        {
            crate::messages::ServerPacket::OpenContainer { item } => {
                assert_eq!(item, 0x4000_0000_0012_3456);
            }
            other => panic!("expected OpenContainer, got {}", other.name()),
        }
    }

    /// The fixed head every use body starts with: backpack slot 24, castCount 7, spell 0x1234,
    /// item guid 0x4000_0000_0000_0123, glyph index 0.
    const USE_HEAD: [u8; 19] = [
        255, 24, // bag, slot
        7,  // castCount
        0x34, 0x12, 0x00, 0x00, // spellId
        0x23, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, // item guid, full width
        0x00, 0x00, 0x00, 0x00, // glyph index
    ];

    fn use_body(target: UseItemTarget) -> Vec<u8> {
        use_item(7, 255, 24, 0x1234, 0x4000_0000_0000_0123, target)
    }

    #[test]
    fn use_item_self_body_golden() {
        let body = use_body(UseItemTarget::SelfImplicit);
        assert_eq!(body[..19], USE_HEAD);
        assert_eq!(body[19..], [0, 0, 0, 0, 0], "castFlags, u32 mask 0");
    }

    #[test]
    fn use_item_unit_and_item_bodies_golden() {
        let unit = use_body(UseItemTarget::Unit(0xF130_0000_0000_002A));
        assert_eq!(unit[..19], USE_HEAD);
        assert_eq!(
            unit[19..],
            [0, 0x02, 0, 0, 0, 0xC1, 0x2A, 0x30, 0xF1],
            "castFlags, TARGET_FLAG_UNIT, packed guid"
        );
        let item = use_body(UseItemTarget::Item(0x4000_0000_0000_0099));
        assert_eq!(item[..19], USE_HEAD);
        assert_eq!(
            item[19..],
            [0, 0x10, 0, 0, 0, 0x81, 0x99, 0x40],
            "castFlags, TARGET_FLAG_ITEM, packed guid"
        );
    }

    /// A glyph inscribed into socket 3: the index after the guid, then `TARGET_FLAG_GLYPH_SLOT`
    /// and nothing more (AzerothCore's `HandleUseItemOpcode` reads `glyphIndex` there).
    #[test]
    fn use_item_glyph_body_golden() {
        let body = use_body(UseItemTarget::Glyph(3));
        assert_eq!(body[..15], USE_HEAD[..15]);
        assert_eq!(body[15..19], [3, 0, 0, 0], "glyph index");
        assert_eq!(
            body[19..],
            [0, 0, 0, 2, 0],
            "castFlags, TARGET_FLAG_GLYPH_SLOT"
        );
    }

    #[test]
    fn use_item_dest_body_golden() {
        let body = use_body(UseItemTarget::Dest([1.0, -2.5, 3.0].into()));
        assert_eq!(body[..19], USE_HEAD);
        assert_eq!(
            body[19..],
            [
                0, 0x40, 0, 0, 0,    // castFlags, TARGET_FLAG_DEST_LOCATION
                0x00, // transport guid, none
                0x00, 0x00, 0x80, 0x3F, // x = 1.0
                0x00, 0x00, 0x20, 0xC0, // y = -2.5
                0x00, 0x00, 0x40, 0x40, // z = 3.0
            ]
        );
    }

    #[test]
    fn auto_equip_item_body() {
        // 266: srcbag, srcslot (Item.cpp:17-21).
        assert_eq!(auto_equip_item(255, 30), vec![255, 30]);
    }

    #[test]
    fn wrap_item_body_paper_first() {
        // 467: giftbag, giftslot, itembag, itemslot (Item.cpp:121-127).
        assert_eq!(wrap_item(255, 23, 255, 24), vec![255, 23, 255, 24]);
        // Paper in the first bag's slot 3, the target in backpack slot 24: four distinct bytes.
        assert_eq!(wrap_item(19, 3, 255, 24), vec![19, 3, 255, 24]);
    }

    #[test]
    fn auto_store_bag_item_body() {
        // 267: srcbag, srcslot, dstbag (Item.cpp:23-28).
        assert_eq!(auto_store_bag_item(255, 30, 19), vec![255, 30, 19]);
    }

    #[test]
    fn swap_item_body_destination_first() {
        // 268: dstbag, dstslot, srcbag, srcslot (Item.cpp:30-36).
        assert_eq!(swap_item(19, 3, 255, 30), vec![19, 3, 255, 30]);
    }

    #[test]
    fn swap_inv_item_body() {
        // 269: dstslot, srcslot; backpack slot 1 (23) moved to slot 2 (24).
        assert_eq!(swap_inv_item(23, 24), vec![24, 23]);
    }

    #[test]
    fn set_ammo_body() {
        // 616 (0x268): a lone little-endian u32 item entry.
        assert_eq!(set_ammo(0x0001_6b74), vec![0x74, 0x6b, 0x01, 0x00]);
    }

    #[test]
    fn split_item_body() {
        // 270: srcbag, srcslot, dstbag, dstslot, u32 count.
        assert_eq!(
            split_item(255, 23, 255, 24, 5),
            vec![255, 23, 255, 24, 5, 0, 0, 0]
        );
    }

    #[test]
    fn destroy_item_body() {
        // 273: bag, slot, a u32 count; a split past 255 keeps its high byte.
        assert_eq!(destroy_item(255, 23, 0), vec![255, 23, 0, 0, 0, 0]);
        assert_eq!(destroy_item(255, 23, 300), vec![255, 23, 44, 1, 0, 0]);
    }

    fn failure_head(reason: u8) -> Vec<u8> {
        let mut buf = vec![reason];
        buf.extend_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes()); // item
        buf.extend_from_slice(&0x99u64.to_le_bytes()); // item2
        buf.push(7); // bag byte
        buf
    }

    #[test]
    fn inventory_failure_ok_reason_is_bare() {
        let failure = read_inventory_change_failure(&mut &[0u8][..]).unwrap();
        assert_eq!((failure.reason, failure.item), (0, 0));
    }

    /// The level follows the guids and the bag byte, for reasons 1 and `0x57` (AzerothCore's
    /// `SendEquipError` writes it there too).
    #[test]
    fn inventory_failure_reads_the_level_after_the_bag_byte() {
        for reason in [1u8, 0x57] {
            let mut buf = failure_head(reason);
            buf.extend_from_slice(&40u32.to_le_bytes());
            let mut r = &buf[..];
            let failure = read_inventory_change_failure(&mut r).unwrap();
            assert!(r.is_empty());
            assert_eq!(
                failure,
                InventoryFailure {
                    reason,
                    item: 0x1122_3344_5566_7788,
                    item2: 0x99,
                    bag_slot: 7,
                    tail: InventoryFailureTail::RequiredLevel(40),
                }
            );
        }
    }

    #[test]
    fn inventory_failure_reads_the_bind_and_limit_tails() {
        let mut buf = failure_head(0x51);
        buf.extend_from_slice(&5u64.to_le_bytes());
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&6u64.to_le_bytes());
        let mut r = &buf[..];
        assert_eq!(
            read_inventory_change_failure(&mut r).unwrap().tail,
            InventoryFailureTail::BindConfirm {
                item: 5,
                slot: 3,
                container: 6
            }
        );
        assert!(r.is_empty());
        for reason in [0x54u8, 0x55, 0x59] {
            let mut buf = failure_head(reason);
            buf.extend_from_slice(&12u32.to_le_bytes());
            assert_eq!(
                read_inventory_change_failure(&mut &buf[..]).unwrap().tail,
                InventoryFailureTail::LimitCategory(12)
            );
        }
    }

    #[test]
    fn item_enchant_time_reads_guid_slot_seconds() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0x4000_0000_0000_00f7u64.to_le_bytes()); // itemGuid
        buf.extend_from_slice(&1u32.to_le_bytes()); // slot 1 = TEMP
        buf.extend_from_slice(&600u32.to_le_bytes()); // seconds
        buf.extend_from_slice(&0x0000_0000_0000_0001u64.to_le_bytes()); // playerGuid (dropped)
        let mut r = &buf[..];
        assert_eq!(
            read_item_enchant_time(&mut r).unwrap(),
            (0x4000_0000_0000_00f7, 1, 600)
        );
        // The trailing player guid stays unread.
        assert_eq!(r.len(), 8);
    }

    #[test]
    fn item_time_reads_guid_then_seconds() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0x4000_0000_0000_00f7u64.to_le_bytes()); // itemGuid
        buf.extend_from_slice(&1800u32.to_le_bytes()); // seconds
        let mut r = &buf[..];
        assert_eq!(
            read_item_time(&mut r).unwrap(),
            (0x4000_0000_0000_00f7, 1800)
        );
        assert!(r.is_empty(), "the body is exactly 12 bytes");
    }

    #[test]
    fn inventory_failure_nonlevel_branch_has_no_u32() {
        let buf = failure_head(3);
        let mut r = &buf[..];
        let failure = read_inventory_change_failure(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(failure.tail, InventoryFailureTail::None);
    }
}
