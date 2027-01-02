//! The player's inventory slots: their ranges, a container's wire and Lua positions, and the worn and
//! carried counts.

pub mod equip_error;

use crate::script::{ItemLinkFields, EQUIPMENT_BAG};
use benilla_protocol::messages::{
    ItemInfo, BAG_PLAYER_INVENTORY, BANK_BAGS, BANK_SLOTS, CURRENCY_TOKEN_SLOTS, KEYRING_SLOTS,
    SLOT_BAG_FIRST, SLOT_BANK_BAG_FIRST, SLOT_BANK_FIRST, SLOT_KEYRING_FIRST, SLOT_PACK_FIRST,
};
use benilla_protocol::ObjectFields;

/// The backpack's capacity (`PLAYER_FIELD_PACK_SLOT_1..`).
pub const PACK_SLOTS: u8 = 16;

/// Worn equipment, `INV_SLOT` 0..18 (head through tabard): the first region of the walker.
pub const EQUIPMENT_SLOTS: u8 = 19;

/// The first equipped-bag inventory slot (`INV_SLOT` 19..22 hold bags 1..4).
pub const BAG_SLOT_FIRST: u8 = 19;

/// Equipped bag count (live-API bag ids 1..=4).
pub const BAGS: u8 = 4;

/// The bank's first item slot in the player array; its 28 stream at login like the backpack.
pub const BANK_SLOT_FIRST: u8 = SLOT_BANK_FIRST;

/// The first bank-bag slot; as with an equipped bag, a bank bag's slot number is its wire bag
/// byte.
pub const BANK_BAG_SLOT_FIRST: u8 = SLOT_BANK_BAG_FIRST;

/// `BANK_CONTAINER` (`BankFrame.lua:1`).
pub const BANK_CONTAINER: i64 = -1;

/// Bank bags are containers 5..=11 (`NUM_BAG_SLOTS + 1..`, `BankFrame.xml` ids 5-11).
pub const BANK_BAG_ID_FIRST: i64 = 5;

/// The last bank-bag container.
pub const BANK_BAG_ID_LAST: i64 = BANK_BAG_ID_FIRST + BANK_BAGS as i64 - 1;

/// `KEYRING_CONTAINER` (`MainMenuBarBagButtons.lua:1`).
pub const KEYRING_CONTAINER: i64 = -2;

/// The first keyring slot in the player array.
pub const KEYRING_SLOT_FIRST: u8 = SLOT_KEYRING_FIRST;

/// The first currency-token slot in the player's slot array: 118-149 follow the keyring.
const CURRENCY_SLOT_FIRST: u8 = SLOT_KEYRING_FIRST + KEYRING_SLOTS;
/// The bank-bag buttons' live ids, `BankButtonIDToInvSlotID(5..=11, 1)`: 68..=74.
const BANK_BAG_LIVE: std::ops::RangeInclusive<u32> =
    BANK_BAG_SLOT_FIRST as u32 + 1..=(BANK_BAG_SLOT_FIRST + BANK_BAGS) as u32;

/// `BAG_FAMILY_KEYS`: what the server routes into the keyring (`Player::_CanStoreItem`) and the
/// reference's `HasKey` searches for.
pub const BAG_FAMILY_KEYS: u32 = 9;

/// Lua `(bag, 1-based slot)` to the wire `(bag_index, slot)`, the one mapping every drain shares.
/// The backpack, the bank's generic slots, the keyring and the doll ([`EQUIPMENT_BAG`]: live id
/// minus one, 1..=23 and the bank-bag buttons 68..=74) all land on [`BAG_PLAYER_INVENTORY`], so a
/// move between them is `CMSG_SWAP_INV_ITEM`; an equipped or bank bag is addressed by its own
/// player-array slot, with a 0-based inner slot.
pub fn wire_pos(bag: i64, slot1: u32) -> Option<(u8, u8)> {
    let slot0 = u8::try_from(slot1.checked_sub(1)?).ok()?;
    match bag {
        0 if slot0 < PACK_SLOTS => Some((BAG_PLAYER_INVENTORY, SLOT_PACK_FIRST + slot0)),
        1..=4 if slot0 < 36 => Some((SLOT_BAG_FIRST + (bag as u8 - 1), slot0)),
        BANK_CONTAINER if slot0 < BANK_SLOTS => {
            Some((BAG_PLAYER_INVENTORY, BANK_SLOT_FIRST + slot0))
        }
        BANK_BAG_ID_FIRST..=BANK_BAG_ID_LAST if slot0 < 36 => {
            Some((BANK_BAG_SLOT_FIRST + (bag - BANK_BAG_ID_FIRST) as u8, slot0))
        }
        KEYRING_CONTAINER if slot0 < KEYRING_SLOTS => {
            Some((BAG_PLAYER_INVENTORY, KEYRING_SLOT_FIRST + slot0))
        }
        EQUIPMENT_BAG
            if (1..=23).contains(&slot1)
                || (40..=67).contains(&slot1)
                || BANK_BAG_LIVE.contains(&slot1)
                || (87..=118).contains(&slot1) =>
        {
            Some((BAG_PLAYER_INVENTORY, slot0))
        }
        _ => None,
    }
}

/// [`wire_pos`] back for the carried positions an auto-equip takes from: the backpack, the keyring
/// and the four equipped bags; `None` elsewhere.
pub fn carried_lua_pos(bag_index: u8, slot: u8) -> Option<(i64, u32)> {
    let lua = match (bag_index, slot) {
        (BAG_PLAYER_INVENTORY, s)
            if (SLOT_PACK_FIRST..SLOT_PACK_FIRST + PACK_SLOTS).contains(&s) =>
        {
            (0, s - SLOT_PACK_FIRST)
        }
        (BAG_PLAYER_INVENTORY, s)
            if (KEYRING_SLOT_FIRST..KEYRING_SLOT_FIRST + KEYRING_SLOTS).contains(&s) =>
        {
            (KEYRING_CONTAINER, s - KEYRING_SLOT_FIRST)
        }
        (b, s) if (SLOT_BAG_FIRST..SLOT_BAG_FIRST + 4).contains(&b) && s < 36 => {
            (i64::from(b - SLOT_BAG_FIRST) + 1, s)
        }
        _ => return None,
    };
    Some((lua.0, u32::from(lua.1) + 1))
}

/// One inventory refusal off the wire, with the fills of the only two reasons that format one.
#[derive(Debug, Clone, Copy)]
pub struct EquipError {
    /// The inventory result: a byte off the failure packet, a `u32` off a mail result.
    pub reason: u32,
    /// Reasons 1 and `0x57`'s `%d`, the packet's required level.
    pub required_level: Option<u32>,
    /// Reason 16's `%s` source: the destination bag's player slot (255 names no bag), which the
    /// drain resolves to the bag's `BagFamily` name.
    pub bag_slot: u8,
}

/// The slot check's facts: the `Item.dbc` row (`0x7082dc`) and the cached record's flags (`0x708364`); unknown without both (`0x7082d8`, `0x7082fe`).
pub fn equip_facts(
    flags: Option<u32>,
    row: Option<&benilla_formats::ItemDbcRow>,
) -> crate::script::EquipFacts {
    match (flags, row) {
        (Some(flags), Some(row)) => crate::script::EquipFacts::new(
            u32::from(row.class),
            u32::from(row.subclass),
            u32::from(row.inventory_type),
            flags,
        ),
        _ => crate::script::EquipFacts::default(),
    }
}

/// The walker's section mask (the reference walker's `ebx`) over the player's 150-guid slot array
/// (`0x753a50`). A container in an enabled section is always recursed into: sections gate only at
/// the player's root, and no caller sets the recursion bit `0x10`. Buyback (74-85) has no bit and
/// is never walked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InventoryScope {
    /// `0x01`: worn equipment, slots 0-18.
    equipment: bool,
    /// `0x02`: the four equipped bag slots 19-22, and their contents.
    bags: bool,
    /// `0x04`: the backpack, slots 23-38.
    backpack: bool,
    /// `0x08`: bank items (39-66) and the seven bank-bag slots (67-73) with their contents.
    bank: bool,
    /// `0x40`: the keyring band.
    keyring: bool,
    /// `0x200`: the currency tokens, slots 118-149 (`0x753aa1`-`0x753aa9`).
    currency: bool,
    /// `0x80`: include broken non-wrapped items and items flagged `0x10` (`0x754792`).
    include_broken: bool,
}

impl InventoryScope {
    /// `0x247`, what a mask with none of its bits becomes (mask 0 here): the walker ORs it in at
    /// the local player's root (`0x7546f7`-`0x754709`; the player object's constructor sets that
    /// flag). Worn gear, bags, backpack, keyring and currency tokens; no bank.
    pub const DEFAULT: Self = Self {
        equipment: true,
        bags: true,
        backpack: true,
        bank: false,
        keyring: true,
        currency: true,
        include_broken: false,
    };
    /// `0x01`: the equip-vs-use fork's first stage, "is a copy already worn?".
    pub const EQUIPMENT_ONLY: Self = Self {
        equipment: true,
        bags: false,
        backpack: false,
        bank: false,
        keyring: false,
        currency: false,
        include_broken: false,
    };
    /// `0x2C7`, what mask `0x80` becomes: [`Self::DEFAULT`] with broken items and items flagged
    /// `0x10` too. The action bar's item count passes it (`0x5a8a9a`).
    pub const HELD_ANY_STATE: Self = Self {
        include_broken: true,
        ..Self::DEFAULT
    };
    /// `0x24F`: [`Self::DEFAULT`] plus the bank, what mask `8` becomes. The quest surfaces pass it:
    /// `GetQuestLogLeaderBoard`, the ADD_ITEM toast, the turn-in predicate and
    /// `GetAbandonQuestItems`.
    pub const QUEST_ITEMS: Self = Self {
        bank: true,
        ..Self::DEFAULT
    };
    /// `0x4F`, passed as it is by the carried-count check (`0x754df6`, `0x754e6c`): it has bits
    /// of `0x247`, so the currency tokens stay out. Worn gear, bags, backpack, bank and keyring.
    pub const CARRY_LIMITS: Self = Self {
        currency: false,
        ..Self::QUEST_ITEMS
    };
    /// `0x0F`, what mask 8 becomes in the tool walk (`0x7548f0` -> `0x7541f0`), a walker of its own
    /// that ORs in only `0x07` (`0x7541f6`-`0x7541ff`): worn gear, bags, backpack and bank.
    pub const TOOLS: Self = Self {
        equipment: true,
        bags: true,
        backpack: true,
        bank: true,
        keyring: false,
        currency: false,
        include_broken: false,
    };
    /// `0x07`, what mask 0 becomes in the tool walk (`0x7541f6`-`0x7541ff`): worn gear, bags and
    /// backpack; never the keyring or the currency tokens. `GetTradeSkillTools` passes it
    /// (`0x5de868`).
    pub const TOOLS_HELD: Self = Self {
        bank: false,
        ..Self::TOOLS
    };
    /// Bags and backpack only, narrower than any reference mask: the action-bar and reagent counts
    /// use it, where the reference's `0x247` also counts worn gear, the keyring and the currency
    /// tokens.
    pub const CARRIED: Self = Self {
        equipment: false,
        bags: true,
        backpack: true,
        bank: false,
        keyring: false,
        currency: false,
        include_broken: false,
    };

    /// Mask bit `0x80` (`0x754792`): include broken items and items flagged `0x10`.
    #[cfg(any(test, feature = "fixtures"))]
    pub const fn with_broken(mut self) -> Self {
        self.include_broken = true;
        self
    }
}

/// Every item object in the player's slots, bank, keyring and currency tokens included, broken ones
/// too.
pub fn held_guids<O: ObjectLookup + ?Sized>(store: &ObjectFields, objects: &O) -> Vec<u64> {
    let all = InventoryScope {
        bank: true,
        include_broken: true,
        ..InventoryScope::DEFAULT
    };
    let mut out = Vec::new();
    walk_inventory(store, objects, all, |_, _, guid| {
        out.push(guid);
        None::<()>
    });
    out
}

/// The reference's inventory walk: one ascending pass over the player's slot array, recursing into
/// each container as it is passed, `scope` gating the sections. `visit` gets the wire
/// `(bag_index, slot)` and the guid, and returns `Some` to stop. The order is load-bearing:
/// equipment 0-18, each bag slot 19-22 then its contents, backpack 23-38, bank 39-66, each bank
/// bag 67-73 then its contents, keyring 86-117, currency tokens 118-149.
pub fn walk_inventory<T, O: ObjectLookup + ?Sized>(
    store: &ObjectFields,
    objects: &O,
    scope: InventoryScope,
    mut visit: impl FnMut(u8, u8, u64) -> Option<T>,
) -> Option<T> {
    // A container's contents, addressed by its player-array slot as the wire bag byte. Without
    // mask `0x80`, the walker checks the bag's own item-state filter before recursing (`0x7546f0`).
    let contents =
        |bag_slot: u8, bag_guid: u64, visit: &mut dyn FnMut(u8, u8, u64) -> Option<T>| {
            let bag_fields = objects.object(bag_guid)?;
            if !scope.include_broken && !walk_takes(bag_fields) {
                return None;
            }
            let num_slots = bag_fields.container_num_slots().unwrap_or(0).min(36) as u8;
            (0..num_slots).find_map(|j| {
                let guid = bag_fields.container_slot(j).unwrap_or(0);
                (guid != 0).then(|| visit(bag_slot, j, guid)).flatten()
            })
        };

    if scope.equipment {
        for i in 0..EQUIPMENT_SLOTS {
            let guid = store.player_inv_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, i, guid) {
                    return Some(hit);
                }
            }
        }
    }
    if scope.bags {
        for bag in 0..BAGS {
            let bag_slot = BAG_SLOT_FIRST + bag;
            let bag_guid = store.player_inv_slot(bag_slot).unwrap_or(0);
            if bag_guid == 0 {
                continue;
            }
            // The bag object is a candidate itself, before its contents.
            if let Some(hit) = visit(BAG_PLAYER_INVENTORY, bag_slot, bag_guid) {
                return Some(hit);
            }
            if let Some(hit) = contents(bag_slot, bag_guid, &mut visit) {
                return Some(hit);
            }
        }
    }
    if scope.backpack {
        for i in 0..PACK_SLOTS {
            let guid = store.player_pack_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, SLOT_PACK_FIRST + i, guid) {
                    return Some(hit);
                }
            }
        }
    }
    if scope.bank {
        for i in 0..BANK_SLOTS {
            let guid = store.player_bank_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, BANK_SLOT_FIRST + i, guid) {
                    return Some(hit);
                }
            }
        }
        for bag in 0..BANK_BAGS {
            let bag_slot = BANK_BAG_SLOT_FIRST + bag;
            let bag_guid = store.player_bank_bag_slot(bag).unwrap_or(0);
            if bag_guid == 0 {
                continue;
            }
            if let Some(hit) = visit(BAG_PLAYER_INVENTORY, bag_slot, bag_guid) {
                return Some(hit);
            }
            if let Some(hit) = contents(bag_slot, bag_guid, &mut visit) {
                return Some(hit);
            }
        }
    }
    if scope.keyring {
        for i in 0..KEYRING_SLOTS {
            let guid = store.player_keyring_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, KEYRING_SLOT_FIRST + i, guid) {
                    return Some(hit);
                }
            }
        }
    }
    if scope.currency {
        for i in 0..CURRENCY_TOKEN_SLOTS {
            let guid = store.player_currency_token_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, CURRENCY_SLOT_FIRST + i, guid) {
                    return Some(hit);
                }
            }
        }
    }
    None
}

/// How many of `entry` the player holds within `scope`, summing each copy's
/// `ITEM_FIELD_STACK_COUNT` (`0x754d00` -> `0x7546f0`): without `scope.include_broken` (`0x80`),
/// broken non-wrapped items and items flagged `0x10` are skipped (`0x754792`-`0x7547c7`).
pub fn count_of(
    store: &ObjectFields,
    objects: &(impl ObjectLookup + ?Sized),
    entry: u32,
    scope: InventoryScope,
) -> u32 {
    let mut total = 0u32;
    walk_inventory::<(), _>(store, objects, scope, |_, _, guid| {
        if let Some(fields) = objects.object(guid) {
            if (scope.include_broken || walk_takes(fields)) && fields.object_entry() == Some(entry)
            {
                total += fields.item_stack_count().unwrap_or(1);
            }
        }
        None
    });
    total
}

/// `GetItemCount(item, includeBank, includeCharges)` (`0x51c2e0`) through our player's own slots
/// (`0x754d00`): the stacks of `entry`, the bank with `bank`, broken items too with `charges`
/// (mask `0x80`). With `charges` and a held count, an unstackable record whose first on-use block
/// spends its charges (below 0, `0x706bf0`) answers the charges left on the carried copies
/// (`0x754d50`), and a use spell with reagents answers how many casts the carried reagents make
/// (`0x7ffa30`). `reagents` names a spell's reagent entries and counts. The use enchant's charges
/// and spell are not built.
pub fn item_count(
    store: &ObjectFields,
    objects: &(impl ObjectLookup + ?Sized),
    record: Option<&ItemInfo>,
    reagents: impl Fn(u32) -> Option<[(u32, u32); 8]>,
    entry: u32,
    bank: bool,
    charges: bool,
) -> u32 {
    let scope = InventoryScope {
        bank,
        include_broken: charges,
        ..InventoryScope::DEFAULT
    };
    let mut total = count_of(store, objects, entry, scope);
    let Some(t) = record.filter(|t| total != 0 && charges && t.stackable <= 1) else {
        return total;
    };
    let on_use = t.spells.iter().find(|s| s.trigger == 0);
    if on_use.is_some_and(|s| s.charges < 0) {
        total = charges_left(store, objects, entry, on_use.map_or(0, |s| s.index));
    }
    let uses = on_use
        .and_then(|s| reagents(s.spell_id))
        .map_or(0, |r| reagent_uses(store, objects, &r));
    if uses != 0 {
        total = uses;
    }
    total
}

/// The charges left on the carried copies of `entry`, at its template's first on-use block, 0 with
/// none (`0x754d50`).
pub fn item_type_charges(
    store: &ObjectFields,
    objects: &(impl ObjectLookup + ?Sized),
    record: Option<&ItemInfo>,
    entry: u32,
) -> u32 {
    record
        .and_then(|t| t.spells.iter().find(|s| s.trigger == 0))
        .map_or(0, |s| charges_left(store, objects, entry, s.index))
}

/// The charges left on the carried copies of `entry` (`0x754d50`, mask 0): each copy's on-use
/// block `slot`'s charges, a spent count read as its magnitude.
fn charges_left(
    store: &ObjectFields,
    objects: &(impl ObjectLookup + ?Sized),
    entry: u32,
    slot: u8,
) -> u32 {
    let mut total = 0u32;
    walk_inventory::<(), _>(store, objects, InventoryScope::DEFAULT, |_, _, guid| {
        if let Some(f) = objects.object(guid).filter(|f| walk_takes(f)) {
            if f.object_entry() == Some(entry) {
                total += f.item_spell_charges(slot).unwrap_or(0).unsigned_abs();
            }
        }
        None
    });
    total
}

/// How many casts the carried reagents make (`0x7ffa30`), through [`reagent_casts`].
fn reagent_uses(
    store: &ObjectFields,
    objects: &(impl ObjectLookup + ?Sized),
    reagents: &[(u32, u32)],
) -> u32 {
    reagent_casts(reagents, |entry| {
        count_of(store, objects, entry, InventoryScope::DEFAULT)
    })
}

/// The reagent entry `-2` that 12340's reagent casts pass over (`0x7ffa75`). Stock Spell.dbc has
/// it on 29 rows, Create Healthstone's beside its Soul Shard among them.
pub const REAGENT_PASSED_OVER: u32 = (-2i32).cast_unsigned();

/// Whether a reagent count is above 0 as 12340 reads it, signed (`0x7ffa81`, `0x5a8b75`,
/// `0x7fd608`): a count of `-1` takes nothing.
pub fn reagent_count_taken(count: u32) -> bool {
    count.cast_signed() > 0
}

/// How many casts the reagents make (`0x7ffa30`), `held` giving each entry's count under mask 0:
/// the least of held over needed for each reagent whose entry is neither 0 nor
/// [`REAGENT_PASSED_OVER`] and whose count is above 0; 0 when none is taken. Shared by
/// `GetActionCount`'s spell slots (`0x801770`), the bar's item count (`0x5a8a60`) and
/// `GetItemCount` (`0x51c41f`).
pub fn reagent_casts(reagents: &[(u32, u32)], held: impl Fn(u32) -> u32) -> u32 {
    reagents
        .iter()
        .filter(|&&(entry, count)| {
            entry != REAGENT_PASSED_OVER && entry != 0 && reagent_count_taken(count)
        })
        .map(|&(entry, count)| held(entry) / count)
        .min()
        .unwrap_or(0)
}

/// The object manager's lookup by guid, which the inventory walk reads each slot's item through.
pub trait ObjectLookup {
    fn object(&self, guid: u64) -> Option<&ObjectFields>;
}

/// `ITEM_FIELD_FLAGS` wrapped (`0x8`): a wrapped gift counts at any durability.
const ITEM_FIELD_FLAG_WRAPPED: u32 = 0x8;

/// `ITEM_FIELD_FLAGS` `0x10`: an item the walk passes over.
const ITEM_FIELD_FLAG_SKIPPED: u32 = 0x10;

/// The walk's item-state filter without mask `0x80` (`0x754792`-`0x7547c7`): a broken item (some
/// maximum durability, none left) not wrapped, and an item flagged `0x10`, are passed over.
pub fn walk_takes(fields: &ObjectFields) -> bool {
    let flags = fields.item_flags().unwrap_or(0);
    let broken =
        fields.item_max_durability().unwrap_or(0) > 0 && fields.item_durability().unwrap_or(0) == 0;
    (flags & ITEM_FIELD_FLAG_WRAPPED != 0 || !broken) && flags & ITEM_FIELD_FLAG_SKIPPED == 0
}

/// How far [`find_item`] looks and which copies count: the two mode bits the reference's callers
/// pass the walker.
#[derive(Clone, Copy, Default)]
pub struct ItemSearch {
    /// Mode `1` alone: equipment slots 0-18 only, the equip-vs-use fork's "already worn?" stage.
    pub equipment_only: bool,
    /// Mode bit `0x20`: skip a copy whose live `ITEM_FIELD_SPELL_CHARGES[0]` is 0, set by the use
    /// leg for a template with finite charges. Containers are never skipped.
    pub live_charges_only: bool,
}

/// The wire's player-array bag index, `INVENTORY_SLOT_BAG_0`; with it, [`ItemUse::slot`] is the
/// equipment index (0-18 worn, 19-22 the equipped bags).
pub(crate) const PLAYER_ARRAY: u8 = 255;

/// One resolved item-use click, as [`send_item_use`] needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemUse {
    /// The live instance's guid; `None` falls through to a plain use.
    pub guid: Option<u64>,
    /// Template `StartQuest`: non-zero diverts to the quest offer, ahead of the cast tail.
    pub start_quest: u32,
    /// The wire position (`255` = the player array).
    pub bag_index: u8,
    /// The wire slot, 0-based.
    pub slot: u8,
    /// The template entry: the cooldown store keys item records on `(use_spell, entry)` (the
    /// client's `[eax+8]==spellId && [eax+0xc]==itemID`).
    pub entry: u32,
    /// The template's on-use spell, the first block with `SpellId != 0` and `SpellTrigger == 0`;
    /// [`send_item_use`] puts the item's use enchant's in where there is none.
    pub use_spell: Option<u32>,
    /// The GameObject a key is used on, the item use's target argument.
    pub on_object: Option<u64>,
    /// The template's `ITEM_FLAG_CHARTER` (`0x2000`), a signable petition.
    pub is_charter: bool,
}

/// The requirement check's reads at the use: the item's refusal key (`0x6dc3f0`) and our value in a
/// skill, `None` before our level is pushed.
pub trait UseRefusal {
    fn refusal(&self, entry: u32) -> Option<&'static str>;
    fn skill_value(&self, skill: u32) -> Option<u32>;
}

/// The VM's own fixtures, for the check's tests.
#[cfg(any(test, feature = "fixtures"))]
impl UseRefusal for crate::script::UiScript {
    fn refusal(&self, entry: u32) -> Option<&'static str> {
        self.item_use_refusal(entry)
    }
    fn skill_value(&self, skill: u32) -> Option<u32> {
        crate::script::UiScript::skill_value(self, skill)
    }
}

/// What using an item sends: the reference's item use, the one fork behind the bag click, the doll
/// click and the action bar.
///
/// A non-zero `StartQuest` sends `CMSG_QUESTGIVER_QUERY_QUEST` with the item's own guid, and the
/// server answers with the quest details, the item as giver. Never `CMSG_USE_ITEM`: vmangos
/// `HandleUseItemOpcode` refuses an item with no on-use spell as `EQUIP_ERR_ITEM_NOT_FOUND`, and no
/// quest starter has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemUseRoute {
    /// Rung 3: offer the quest and return, before the cast tail.
    QuestOffer { npc: u64, quest: u32 },
    /// The toggle-cancel arm: the ON_USE spell is live as a cancelable active-icon aura, so the
    /// click sends `CMSG_CANCEL_AURA` and casts nothing; a mount item clicked while mounted
    /// dismounts.
    ToggleCancel(u32),
    /// The cast tail: the whole ladder.
    Cast(u32),
    /// No use spell, the template's or an enchant's: the cast attempt gets spell id 0, whose record is null, and bails with
    /// nothing sent.
    Nothing,
    /// The charter arm, rung 9 (template `Flags & 0x2000`), whose sole caller, sends
    /// `CMSG_PETITION_SHOW_SIGNATURES` (`0x1BE`), one `u64` guid, instead of `CMSG_USE_ITEM`. It
    /// comes after the readable and `CMSG_OPEN_ITEM` rungs.
    ShowPetition { item: u64 },
    /// Rung 15 of 20: using the weapon a disarm took raises `ERR_CANT_USE_DISARMED` (`0x16b`)
    /// locally and sends nothing. Only the worn hand the disarm hides (slot 15 or 16) is refused,
    /// and the rung sits above the bind confirm and the cast tail.
    CantUseDisarmed,
}

/// [`ItemUseRoute`]'s decision, in the reference's order: quest offer, charter, disarmed refusal,
/// toggle scan, cast tail. The toggle predicate and the disarmed hand are caster state, passed in;
/// a `None` guid cannot address a questgiver, so it falls through to the ordinary path.
pub fn item_use_route(
    it: ItemUse,
    aura_cancels: impl Fn(u32) -> bool,
    disarmed_slots: u32,
) -> ItemUseRoute {
    if let Some(npc) = it.guid.filter(|_| it.start_quest != 0) {
        return ItemUseRoute::QuestOffer {
            npc,
            quest: it.start_quest,
        };
    }
    // A charter with no resolved instance falls through: the reference sends nothing on a zero
    // guid.
    if let Some(item) = it.guid.filter(|_| it.is_charter) {
        return ItemUseRoute::ShowPetition { item };
    }
    // Rung 15: in the player array `slot` is the equipment index, which the reference finds by
    // scanning the worn guids for the item. Only the two melee hands are tested, never ranged.
    if it.bag_index == PLAYER_ARRAY
        && matches!(it.slot, 15 | 16)
        && disarmed_slots & (1 << it.slot) != 0
    {
        return ItemUseRoute::CantUseDisarmed;
    }
    match it.use_spell {
        Some(spell) if aura_cancels(spell) => ItemUseRoute::ToggleCancel(spell),
        Some(spell) => ItemUseRoute::Cast(spell),
        None => ItemUseRoute::Nothing,
    }
}

/// The item use's rest after its form leave (`0x709338` -> `0x726ce0`), at the unit the use was given, after the drop's listeners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemUseRest {
    pub it: ItemUse,
    pub spell: u32,
    pub unit: Option<u64>,
    pub suppress: bool,
}

/// The item use's form leg's outcome.
pub enum FormLeave {
    /// No form to leave, or its cancels went out in place.
    Kept,
    /// The form may not be left (`0x709391`).
    Refused,
    /// The drop raises at a step: the rest of the use waits for its listeners.
    AtStep,
}

/// The active player's level, which the link builder stamps on every link (`0x61e290`), kept by
/// [`track_link_level`]; 0 before a player exists.
pub static LINK_LEVEL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// One item hyperlink, through the client's one builder.
pub fn item_link_full(item_id: u32, fields: &ItemLinkFields, name: &str, quality: u32) -> String {
    let level = LINK_LEVEL.load(std::sync::atomic::Ordering::Relaxed);
    crate::script::item_hyperlink(item_id, quality, fields, level, name)
}

/// [`item_link_full`] with nothing past the id, for a caller with no roll in hand.
pub fn item_link(item_id: u32, name: &str, quality: u32) -> String {
    item_link_full(item_id, &ItemLinkFields::default(), name, quality)
}

/// An item object's link fields (`0x61e3a0`): a wrapped item names nothing past its id, and a
/// charter's enchant slot holds its petition, so its gems and enchant read 0.
pub fn object_link_fields(
    fields: &benilla_protocol::ObjectFields,
    template_flags: u32,
) -> ItemLinkFields {
    let wrapped = fields.item_flags().unwrap_or(0) & 0x8 != 0;
    if wrapped {
        return ItemLinkFields::default();
    }
    let roll = ItemLinkFields::roll(
        fields.item_random_properties_id() as i32,
        fields.item_property_seed() as i32,
    );
    if template_flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0 {
        return roll;
    }
    ItemLinkFields {
        enchant: fields.item_enchant(0).unwrap_or(0),
        gems: std::array::from_fn(|i| fields.item_enchant(2 + i as u8).unwrap_or(0)),
        ..roll
    }
}

/// `INVTYPE_AMMO`: loaded with `CMSG_SET_AMMO`, not the equip swap.
pub const INVTYPE_AMMO: u32 = 24;

/// Whether an item object is a non-empty container: `TYPE_CONTAINER` with at least one occupied
/// slot (`0x6d4a2f`-`0x6d4a64`).
pub fn container_has_items(fields: &benilla_protocol::ObjectFields) -> bool {
    if !fields.is_container() {
        return false;
    }
    let n = fields.container_num_slots().unwrap_or(0).min(36) as u8;
    (0..n).any(|i| fields.container_slot(i).is_some_and(|g| g != 0))
}

#[cfg(test)]
mod tests {
    use crate::frames::items::{
        item_use_route, wire_pos, ItemUse, ItemUseRoute, KEYRING_CONTAINER,
    };
    use crate::script::EQUIPMENT_BAG;

    /// The keyring's 32 slots are player slots 86-117; 81-85 are buyback.
    #[test]
    fn carried_lua_pos_inverts_wire_pos_for_carried_slots() {
        for (bag, slots) in [
            (0, 1..=16),
            (1, 1..=36),
            (4, 1..=36),
            (KEYRING_CONTAINER, 1..=32),
        ] {
            for slot in slots {
                let (b, s) = wire_pos(bag, slot).unwrap();
                assert_eq!(
                    super::carried_lua_pos(b, s),
                    Some((bag, slot)),
                    "lua {bag}/{slot}"
                );
            }
        }
        assert_eq!(super::carried_lua_pos(255, 15), None, "a worn slot");
        assert_eq!(super::carried_lua_pos(255, 39), None, "a bank slot");
    }

    #[test]
    fn wire_pos_maps_the_keyring_onto_the_player_grid() {
        assert_eq!(wire_pos(KEYRING_CONTAINER, 1), Some((255, 86)));
        assert_eq!(wire_pos(KEYRING_CONTAINER, 32), Some((255, 117)));
        assert_eq!(
            wire_pos(KEYRING_CONTAINER, 33),
            None,
            "118 is the first currency token slot"
        );
        assert_eq!(wire_pos(KEYRING_CONTAINER, 0), None);
    }

    /// Rung 15 turns on the worn position alone, and beats the cast tail below it.
    #[test]
    fn using_the_hand_a_disarm_took_is_refused_locally() {
        let sword = 0x4000_0000_0000_0001_u64;
        // A weapon with an ON_USE spell, worn at `slot`, clicked out of the player array.
        let worn = |slot: u8| ItemUse {
            entry: 7,
            guid: Some(sword),
            start_quest: 0,
            bag_index: super::PLAYER_ARRAY,
            slot,
            use_spell: Some(8690),
            on_object: None,
            is_charter: false,
        };
        let never = |_: u32| false;

        assert_eq!(
            item_use_route(worn(15), never, 1 << 15),
            ItemUseRoute::CantUseDisarmed
        );
        // A disarmed dual-wielder's other hand is not hidden.
        assert_eq!(
            item_use_route(worn(16), never, 1 << 15),
            ItemUseRoute::Cast(8690)
        );
        // Both hands under the main and off-hand flags.
        assert_eq!(
            item_use_route(worn(16), never, 1 << 15 | 1 << 16),
            ItemUseRoute::CantUseDisarmed
        );
        // The ranged flag never refuses a use (`Item_C` tests slots 15 and 16 alone).
        assert_eq!(
            item_use_route(worn(17), never, 1 << 17),
            ItemUseRoute::Cast(8690)
        );
        // The same item in a bag is not worn, so it is never this refusal.
        assert_eq!(
            item_use_route(
                ItemUse {
                    bag_index: 1,
                    ..worn(15)
                },
                never,
                1 << 15
            ),
            ItemUseRoute::Cast(8690)
        );
        // Flag down: nothing is hidden.
        assert_eq!(item_use_route(worn(15), never, 0), ItemUseRoute::Cast(8690));
        // The off hand hidden: the ladder's empty or non-weapon main-hand rung.
        assert_eq!(
            item_use_route(worn(16), never, 1 << 16),
            ItemUseRoute::CantUseDisarmed
        );
    }

    #[test]
    fn the_item_use_fork_routes_quest_offer_cast_and_nothing() {
        // An Unsent Letter (entry 2874, StartQuest 373): the item's guid is the questgiver, and
        // the quest arm wins even over an on-use spell.
        let letter = 0x4000_0000_0000_0BAD_u64;
        let it = |guid, start_quest, use_spell| ItemUse {
            entry: 0,
            guid,
            start_quest,
            bag_index: 255,
            slot: 23,
            use_spell,
            on_object: None,
            is_charter: false,
        };
        let never = |_| false;
        assert_eq!(
            item_use_route(it(Some(letter), 373, None), never, 0),
            ItemUseRoute::QuestOffer {
                npc: letter,
                quest: 373
            }
        );
        assert_eq!(
            item_use_route(it(Some(letter), 0, Some(8690)), never, 0),
            ItemUseRoute::Cast(8690),
            "a hearthstone takes the cast tail"
        );
        assert_eq!(
            item_use_route(it(Some(letter), 0, None), never, 0),
            ItemUseRoute::Nothing,
            "no ON_USE block — the ref sends nothing"
        );
        // No resolved instance: nothing to address, so the ordinary path runs.
        assert_eq!(
            item_use_route(it(None, 373, Some(8690)), never, 0),
            ItemUseRoute::Cast(8690)
        );
    }

    /// The charter template (entry 5863) has no ON_USE spell, no `StartQuest` and
    /// `InventoryType` 0, so without the flag the click reaches `Nothing`.
    #[test]
    fn a_charter_click_opens_the_petition_instead_of_casting() {
        let charter = 0x4000_0000_0000_5863_u64;
        let it = |guid, is_charter, use_spell| ItemUse {
            entry: 5863,
            guid,
            start_quest: 0,
            bag_index: 255,
            slot: 23,
            use_spell,
            on_object: None,
            is_charter,
        };
        let never = |_| false;
        assert_eq!(
            item_use_route(it(Some(charter), true, None), never, 0),
            ItemUseRoute::ShowPetition { item: charter },
            "the charter opens its petition window"
        );
        // Without the flag, the same item is the reference's silent no-op.
        assert_eq!(
            item_use_route(it(Some(charter), false, None), never, 0),
            ItemUseRoute::Nothing
        );
        // No resolved instance: it falls through, as the quest fork does.
        assert_eq!(
            item_use_route(it(None, true, None), never, 0),
            ItemUseRoute::Nothing
        );
        assert_eq!(
            item_use_route(it(None, true, Some(8690)), never, 0),
            ItemUseRoute::Cast(8690)
        );
    }

    /// The item use's toggle scan sits above the cast tail. The predicate is stubbed here (it is
    /// tested in `windows::action::toggle`), so this pins the fork and its order.
    #[test]
    fn a_live_aura_makes_the_item_click_cancel_instead_of_cast() {
        const SUMMON_HORSE: u32 = 17462;
        let it = |start_quest, use_spell| ItemUse {
            entry: 0,
            guid: Some(0x4000_0000_0000_0BAD),
            start_quest,
            bag_index: 255,
            slot: 23,
            use_spell,
            on_object: None,
            is_charter: false,
        };
        let mounted = |spell: u32| spell == SUMMON_HORSE;
        assert_eq!(
            item_use_route(it(0, Some(SUMMON_HORSE)), mounted, 0),
            ItemUseRoute::ToggleCancel(SUMMON_HORSE),
            "mounted: the click dismounts — CMSG_CANCEL_AURA, no CMSG_USE_ITEM",
        );
        assert_eq!(
            item_use_route(it(0, Some(SUMMON_HORSE)), |_| false, 0),
            ItemUseRoute::Cast(SUMMON_HORSE),
            "not mounted: the very same click casts",
        );
        // Order: the quest offer forks, above the toggle scan.
        assert_eq!(
            item_use_route(it(373, Some(SUMMON_HORSE)), mounted, 0),
            ItemUseRoute::QuestOffer {
                npc: 0x4000_0000_0000_0BAD,
                quest: 373
            },
        );
        // An item with no ON_USE block has nothing to cancel, whatever the predicate says.
        assert_eq!(
            item_use_route(it(0, None), |_| true, 0),
            ItemUseRoute::Nothing
        );
    }

    /// Doll live id `n` (1..=23) is player-array slot `n - 1`; ammo (0) is refused, as
    /// `pickup_inventory_item`'s range guard does.
    #[test]
    fn wire_pos_maps_equipment_bag_to_the_player_grid() {
        assert_eq!(wire_pos(EQUIPMENT_BAG, 1), Some((255, 0)), "HeadSlot");
        assert_eq!(wire_pos(EQUIPMENT_BAG, 19), Some((255, 18)), "TabardSlot");
        assert_eq!(wire_pos(EQUIPMENT_BAG, 16), Some((255, 15)), "MainHandSlot");
        assert_eq!(wire_pos(EQUIPMENT_BAG, 0), None, "ammo — out of scope");
        // The four equipped-bag icons map onto the wire's bag inventory slots (19..22).
        assert_eq!(wire_pos(EQUIPMENT_BAG, 20), Some((255, 19)), "Bag0Slot");
        assert_eq!(wire_pos(EQUIPMENT_BAG, 23), Some((255, 22)), "Bag3Slot");
        assert_eq!(wire_pos(EQUIPMENT_BAG, 24), None, "past the bag icons");
        // A backpack and a doll position share wire bag 255, so a move between them is
        // `CMSG_SWAP_INV_ITEM`.
        assert_eq!(
            wire_pos(0, 1).map(|(b, _)| b),
            wire_pos(EQUIPMENT_BAG, 1).map(|(b, _)| b)
        );
    }

    #[test]
    fn wire_pos_maps_the_bank_spaces() {
        use crate::frames::items::BANK_CONTAINER;
        // The 28 item slots: live 1..28 → (255, 39..66).
        assert_eq!(wire_pos(BANK_CONTAINER, 1), Some((255, 39)));
        assert_eq!(wire_pos(BANK_CONTAINER, 28), Some((255, 66)));
        assert_eq!(wire_pos(BANK_CONTAINER, 29), None, "past the vault");
        assert_eq!(wire_pos(BANK_CONTAINER, 0), None);
        // Bank bags: container 5 is the bag in player-array slot 67, container 11 in 73.
        assert_eq!(wire_pos(5, 1), Some((67, 0)));
        assert_eq!(wire_pos(11, 36), Some((73, 35)));
        assert_eq!(wire_pos(12, 1), None, "past the bank bags");
        // The bank-bag buttons in doll space: live 68..74 → wire 67..73.
        assert_eq!(
            wire_pos(EQUIPMENT_BAG, 68),
            Some((255, 67)),
            "BankFrameBag1"
        );
        assert_eq!(
            wire_pos(EQUIPMENT_BAG, 74),
            Some((255, 73)),
            "BankFrameBag7"
        );
        // The vault in doll space: live 40..67 → wire 39..66; the keyring 87..118 → 86..117
        // (`0x5e85d0` takes the 0-based player-array slot).
        assert_eq!(
            wire_pos(EQUIPMENT_BAG, 40),
            Some((255, 39)),
            "BankVaultSlot1"
        );
        assert_eq!(
            wire_pos(EQUIPMENT_BAG, 67),
            Some((255, 66)),
            "BankVaultSlot28"
        );
        assert_eq!(wire_pos(EQUIPMENT_BAG, 87), Some((255, 86)), "KeyRing0");
        assert_eq!(wire_pos(EQUIPMENT_BAG, 118), Some((255, 117)), "KeyRing31");
        for gap in [24, 39, 75, 86, 119] {
            assert_eq!(wire_pos(EQUIPMENT_BAG, gap), None, "gap {gap}");
        }
    }
}
