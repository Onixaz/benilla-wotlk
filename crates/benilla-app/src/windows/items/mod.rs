//! The app side of the container seam around `benilla_ui::script`'s `container` module.
//!
//! [`feed`] builds each bag from the player's descriptor (the backpack's `PACK_SLOT` array, the
//! equipped bags at `INV_SLOT` 19-22 with their own `CONTAINER_FIELD_SLOT` arrays, the keyring at
//! 86.. with no container object, like the bank), the object index and the template cache, and
//! fires `BAG_UPDATE(bagID)` per changed bag. [`drain`] sends each bag verb's request inside the
//! Lua call that made it, over [`wire_pos`]: an equippable item that starts no quest goes out as
//! `CMSG_AUTOEQUIP_ITEM`, anything else through [`send_item_use`]. A send locks its items in
//! [`PendingItemOps`] until a field watch, the post-init or a refusal unlocks them ([`watch`]).

use benilla_protocol::messages::ItemInfo;
use benilla_protocol::messages::{BAG_PLAYER_INVENTORY, SLOT_BAG_FIRST, SLOT_PACK_FIRST};
pub(crate) use benilla_protocol::messages::{BANK_BAGS, BANK_SLOTS, KEYRING_SLOTS};
use benilla_protocol::ObjectFields;
use benilla_ui::frames::items::equip_error::equip_error_key;
use benilla_ui::frames::items::{
    item_use_route, walk_inventory, walk_takes, FormLeave, InventoryScope, ItemSearch, ItemUse,
    ItemUseRest, ItemUseRoute, ObjectLookup, UseRefusal, BAGS, BAG_FAMILY_KEYS, BAG_SLOT_FIRST,
    BANK_BAG_ID_FIRST, BANK_BAG_ID_LAST, BANK_BAG_SLOT_FIRST, BANK_CONTAINER, BANK_SLOT_FIRST,
    EQUIPMENT_SLOTS, KEYRING_CONTAINER, KEYRING_SLOT_FIRST, LINK_LEVEL, PACK_SLOTS,
};
use benilla_ui::script::EQUIPMENT_BAG;
use bevy::prelude::*;

use crate::windows::action::signals::SignalSink;

use crate::items::pending_item_ops::PendingItemOps;
use crate::items::Items;
use crate::net::Objects;
use crate::windows::unit::UnitFeed;
use benilla_session::net::{NetCommands, ObjectStore};

mod drain;

mod container_live;
pub(crate) mod watch;
pub(crate) use container_live::{BagRead, ContainerLent, ContainerLive};
pub(crate) mod feed;
mod net;

#[cfg(test)]
mod equip_slot_tests;

pub(crate) use drain::{auto_equip_gate, auto_equip_item, run_bag_request, swap_gate};
// `UseContainerItem` and `UseInventoryItem`, applied in call order by
// `crate::ui_host::script_calls`.
pub(crate) use drain::{worn_item_cursor, ScriptItemUse};
use feed::build_item_tables;
pub(crate) use feed::ItemRecordLive;
pub(crate) use feed::ItemSetLive;
pub(crate) use feed::{
    can_dual_wield, equip_bypass_allows, player_fields, player_rep_rank, player_skill,
};

/// The item guid in a Lua-space bag slot; for [`EQUIPMENT_BAG`], `slot0` is the wire slot, as in
/// [`wire_pos`].
pub(crate) fn slot_guid(
    store: &ObjectFields,
    bag: i64,
    slot0: u8,
    objects: &Objects,
) -> Option<u64> {
    match bag {
        0 => store.player_pack_slot(slot0).filter(|g| *g != 0),
        1..=4 => {
            let bag_guid = store
                .player_inv_slot(BAG_SLOT_FIRST + bag as u8 - 1)
                .filter(|g| *g != 0)?;
            objects
                .object(bag_guid)?
                .container_slot(slot0)
                .filter(|g| *g != 0)
        }
        BANK_CONTAINER => store.player_bank_slot(slot0).filter(|g| *g != 0),
        KEYRING_CONTAINER => store.player_keyring_slot(slot0).filter(|g| *g != 0),
        BANK_BAG_ID_FIRST..=BANK_BAG_ID_LAST => {
            let bag_guid = store
                .player_bank_bag_slot((bag - BANK_BAG_ID_FIRST) as u8)
                .filter(|g| *g != 0)?;
            objects
                .object(bag_guid)?
                .container_slot(slot0)
                .filter(|g| *g != 0)
        }
        // The doll: the bank-bag buttons (wire 67..73) read their own array, since the INV
        // array's accessor caps at 23; the vault (39..66) and keyring (86..117) read theirs.
        EQUIPMENT_BAG
            if (BANK_BAG_SLOT_FIRST..BANK_BAG_SLOT_FIRST + BANK_BAGS).contains(&slot0) =>
        {
            store
                .player_bank_bag_slot(slot0 - BANK_BAG_SLOT_FIRST)
                .filter(|g| *g != 0)
        }
        EQUIPMENT_BAG if (BANK_SLOT_FIRST..BANK_SLOT_FIRST + BANK_SLOTS).contains(&slot0) => store
            .player_bank_slot(slot0 - BANK_SLOT_FIRST)
            .filter(|g| *g != 0),
        EQUIPMENT_BAG
            if (KEYRING_SLOT_FIRST..KEYRING_SLOT_FIRST + KEYRING_SLOTS).contains(&slot0) =>
        {
            store
                .player_keyring_slot(slot0 - KEYRING_SLOT_FIRST)
                .filter(|g| *g != 0)
        }
        EQUIPMENT_BAG => store.player_inv_slot(slot0).filter(|g| *g != 0),
        _ => None,
    }
}

/// `(item guid, stack count)` at a Lua-space `(bag, 1-based slot)`, `(0, 0)` when empty.
pub(crate) fn slot_guid_count(
    store: Option<&ObjectStore>,
    bag: i64,
    slot1: u32,
    objects: &Objects,
) -> (u64, u32) {
    let Some(store) = store else {
        return (0, 0);
    };
    let slot0 = slot1.saturating_sub(1) as u8;
    match slot_guid(&store.0, bag, slot0, objects) {
        Some(guid) => {
            let count = objects
                .object(guid)
                .and_then(|f| f.item_stack_count())
                .unwrap_or(1);
            (guid, count)
        }
        None => (0, 0),
    }
}

/// A display id's icon path through the item art lookup (`0x70a910`), which every item icon arm
/// ends at: the violence pick, else the question mark. `None` only before `ItemDisplayInfo.dbc`
/// loads; each window keeps its own law above it.
pub(crate) fn item_icon(
    icons: Option<&crate::units::entities::ItemDisplays>,
    display_info_id: u32,
) -> Option<String> {
    icons.map(|i| i.icon(display_info_id))
}

/// The first carried item (the backpack and the bags' contents) `pick` accepts, with the item's
/// Lua `(bag, slot)`, the backpack as bag 0, in the inventory walk's order; equipped bags
/// themselves are skipped.
pub(crate) fn find_carried_at(
    store: &ObjectFields,
    objects: &Objects,
    mut pick: impl FnMut(u64) -> bool,
) -> Option<(i64, u32, u64)> {
    walk_inventory(
        store,
        objects,
        InventoryScope::CARRIED,
        |bag, slot, guid| {
            let at = if bag == BAG_PLAYER_INVENTORY {
                (slot >= SLOT_PACK_FIRST).then(|| (0, u32::from(slot - SLOT_PACK_FIRST) + 1))?
            } else {
                (i64::from(bag - SLOT_BAG_FIRST) + 1, u32::from(slot) + 1)
            };
            pick(guid).then_some((at.0, at.1, guid))
        },
    )
}

impl ObjectLookup for Objects<'_, '_> {
    fn object(&self, guid: u64) -> Option<&ObjectFields> {
        Objects::object(self, guid)
    }
}

/// The lookup over a `World` a verb holds inside its call.
pub(crate) struct WorldObjects<'a>(pub(crate) &'a World);

impl ObjectLookup for WorldObjects<'_> {
    fn object(&self, guid: u64) -> Option<&ObjectFields> {
        let entity = *self
            .0
            .get_resource::<benilla_session::net::GuidIndex>()?
            .0
            .get(&guid)?;
        self.0.get::<ObjectStore>(entity).map(|s| &s.0)
    }
}

/// The carried-count check (`0x754dd0`) on `count` more of `item_id`, whose record is `record`:
/// with a `MaxCount`, the stacks of `item_id` held (mask `0x4f`: worn, bags, backpack, bank,
/// keyring, no currency tokens) plus `count` may not pass it (`0x754e1d`); with a limit category, the stacks of every
/// held item whose cached record names that category plus `count` may not pass the row's quantity
/// (`0x754e49`, `0x754e93`). The row's flags are not read. Both sums skip what the walk's state
/// filter passes over. A category with no row (no client data) refuses nothing.
pub(crate) fn carry_refusal(
    store: &ObjectFields,
    objects: &(impl ObjectLookup + ?Sized),
    items: &Items,
    limits: Option<&benilla_formats::ItemLimitCategoryCatalog>,
    item_id: u32,
    record: &ItemInfo,
    count: u32,
) -> Option<benilla_ui::script::CarryRefusal> {
    use benilla_ui::script::CarryRefusal;
    // The sum over the 0x4f walk of the stacks `pick` takes (`0x754560`, `0x754590`: `[+0x20]`).
    let held = |pick: &dyn Fn(&ObjectFields) -> bool| {
        let mut total = 0i64;
        walk_inventory::<(), _>(
            store,
            objects,
            InventoryScope::CARRY_LIMITS,
            |_, _, guid| {
                if let Some(fields) = objects.object(guid) {
                    if walk_takes(fields) && pick(fields) {
                        total += i64::from(fields.item_stack_count().unwrap_or(1));
                    }
                }
                None
            },
        );
        total
    };
    let count = i64::from(count);
    if record.max_count != 0 {
        let current = held(&|f| f.object_entry() == Some(item_id));
        if count + current > i64::from(record.max_count) {
            return Some(CarryRefusal::MaxCount);
        }
    }
    let category = record.item_limit_category;
    if category != 0 {
        let row = limits?.get(category)?;
        // The held item's own record, from the cache alone (`0x75459d`).
        let current = held(&|f| {
            f.object_entry()
                .and_then(|e| items.template_cached(e))
                .is_some_and(|t| t.item_limit_category == category)
        });
        if count + current > i64::from(row.quantity) {
            return Some(CarryRefusal::Category {
                quantity: row.quantity,
                name: row.name.clone(),
            });
        }
    }
    None
}

/// [`carry_refusal`] inside a verb's call, over the `World` it holds: our player object, the item
/// cache and `ItemLimitCategory.dbc`; `None` with no player held.
pub(crate) fn carry_refusal_in(
    world: &World,
    item_id: u32,
    record: &ItemInfo,
    count: u32,
) -> Option<benilla_ui::script::CarryRefusal> {
    let objects = WorldObjects(world);
    let me = world.get_resource::<benilla_session::net::SelfGuid>()?.0?;
    let store = objects.object(me)?;
    let items = world.get_resource::<Items>()?;
    let limits = world
        .get_resource::<crate::windows::trade::ItemLimitCategories>()
        .map(|l| &l.0);
    carry_refusal(store, &objects, items, limits, item_id, record, count)
}

/// The charges left on the copies of `entry` held under mask 0 (`0x754d50`, walked with
/// `0x753f60`): each copy with a use spell ([`crate::items::object_use_spell`], `0x707c60`) adds
/// the magnitude of its charges left ([`crate::items::object_charges_left`], `0x707dc0`), its use
/// enchant's where it has one. Broken copies and copies flagged `0x10` are passed over.
pub(crate) fn charges_held(
    store: &ObjectFields,
    objects: &Objects,
    items: &Items,
    enchants: Option<&crate::items::Enchants>,
    entry: u32,
) -> u32 {
    let template = items.template_cached(entry);
    let mut total = 0u32;
    walk_inventory::<(), _>(store, objects, InventoryScope::DEFAULT, |_, _, guid| {
        if let Some(f) = objects.object(guid).filter(|f| walk_takes(f)) {
            if f.object_entry() == Some(entry)
                && crate::items::object_use_spell(f, template, enchants) != 0
            {
                total += crate::items::object_charges_left(f, template, enchants).unsigned_abs();
            }
        }
        None
    });
    total
}

/// Every carried entry's count in one walk ([`InventoryScope::CARRIED`]): [`count_of`] for a
/// caller asking about many entries in a frame.
pub(crate) fn carried_counts(
    store: &ObjectFields,
    objects: &Objects,
) -> std::collections::HashMap<u32, u32> {
    let mut counts = std::collections::HashMap::new();
    walk_inventory::<(), _>(store, objects, InventoryScope::CARRIED, |_, _, guid| {
        if let Some(fields) = objects.object(guid) {
            if let Some(entry) = fields.object_entry() {
                *counts.entry(entry).or_insert(0) += fields.item_stack_count().unwrap_or(1);
            }
        }
        None
    });
    counts
}

/// The `TotemCategory` of every item in `scope`; an uncached template is asked for and skipped.
pub(crate) fn tool_categories(
    store: &ObjectFields,
    objects: &Objects,
    items: &crate::items::Items,
    commands: &NetCommands,
    scope: InventoryScope,
) -> Vec<u32> {
    let mut categories = Vec::new();
    walk_inventory::<(), _>(store, objects, scope, |_, _, guid| {
        let entry = objects.object(guid).and_then(|f| f.object_entry());
        if let Some(t) = entry.and_then(|e| items.template(e, guid, commands)) {
            if t.totem_category != 0 {
                categories.push(t.totem_category);
            }
        }
        None
    });
    categories
}

/// Where a copy of `entry` is: the wire `(bag_index, slot)` and the instance guid, the first hit
/// of [`walk_inventory`] (predicate `OBJECT_FIELD_ENTRY` equality). The bank is not in scope.
pub(crate) fn find_item(
    store: &ObjectFields,
    objects: &Objects,
    entry: u32,
    search: ItemSearch,
) -> Option<(u8, u8, u64)> {
    let scope = if search.equipment_only {
        InventoryScope::EQUIPMENT_ONLY
    } else {
        InventoryScope::DEFAULT
    };
    walk_inventory(store, objects, scope, |bag, slot, guid| {
        let f = objects.object(guid)?;
        if f.object_entry() != Some(entry) {
            return None;
        }
        // Under the charges filter the instance needs uses left; a container is exempt.
        if search.live_charges_only
            && f.container_num_slots().is_none_or(|n| n == 0)
            && f.item_spell_charges(0).is_some_and(|c| c == 0)
        {
            return None;
        }
        Some((bag, slot, guid))
    })
}

/// The worn copy an item is read through when its template names no on-use spell (`0x5a86b0`):
/// none when the cached template, looked up with no ask (`0x706b90`), has a block with a spell
/// and trigger 0; else the first copy in equipment slots 0-18 that has a use spell and charges
/// left (mode `0xa1`: `0x7547cd`-`0x754800`, [`crate::items::object_use_spell`] and
/// [`crate::items::object_charges_left`] both nonzero), then the first in any state (mode
/// `0x81`). An uncached template searches too.
pub(crate) fn worn_use_copy<'o>(
    store: &ObjectFields,
    objects: &'o Objects,
    items: &Items,
    enchants: Option<&crate::items::Enchants>,
    entry: u32,
) -> Option<&'o ObjectFields> {
    let template = items.template_cached(entry);
    if template.is_some_and(|t| t.spells.iter().any(|s| s.trigger == 0 && s.spell_id != 0)) {
        return None;
    }
    let find = |charged: bool| {
        walk_inventory(
            store,
            objects,
            InventoryScope::EQUIPMENT_ONLY,
            |_, _, guid| {
                let f = objects.object(guid)?;
                let take = f.object_entry() == Some(entry)
                    && (!charged
                        || (crate::items::object_use_spell(f, template, enchants) != 0
                            && crate::items::object_charges_left(f, template, enchants) != 0));
                take.then_some(f)
            },
        )
    };
    find(true).or_else(|| find(false))
}

/// The use spell of an item an action slot names (`0x5a89b0`): the cached template's first on-use
/// block's (`0x706b90`), else the use enchant's on the worn copy [`worn_use_copy`] picks; 0 with
/// neither.
pub(crate) fn slot_use_spell(
    me: Option<&ObjectFields>,
    objects: &Objects,
    items: &Items,
    enchants: Option<&crate::items::Enchants>,
    entry: u32,
) -> u32 {
    let template = items.template_cached(entry);
    if let Some(u) = template.and_then(|t| t.use_spell) {
        return u.spell_id;
    }
    me.and_then(|me| worn_use_copy(me, objects, items, enchants, entry))
        .map_or(0, |f| crate::items::object_use_spell(f, template, enchants))
}

/// Every occupied slot `scope` reaches, in the walker's order, for a predicate judged afterwards
/// against the template cache.
pub(crate) fn collect_inventory(
    store: &ObjectFields,
    objects: &Objects,
    scope: InventoryScope,
) -> Vec<(u8, u8, u64)> {
    let mut out = Vec::new();
    walk_inventory(store, objects, scope, |bag, slot, guid| {
        out.push((bag, slot, guid));
        None::<()>
    });
    out
}

/// The reference's `HasKey()`, the gate on the keyring's existence in the UI: the walker with
/// predicate, `BagFamily == 9` (`template+0x1d0`), at mode `0x4f`, so a key in the bank counts. A
/// slot whose template is still in flight reads as no key until the answer lands.
pub(crate) fn has_key(
    store: &ObjectFields,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
) -> bool {
    // Every guid mode `0x4f` reaches, in the walker's order: each bag's contents follow its slot.
    fn contents(bag_guid: u64, objects: &Objects, out: &mut Vec<u64>) {
        let Some(f) = objects.object(bag_guid) else {
            return;
        };
        let n = f.container_num_slots().unwrap_or(0).min(36) as u8;
        out.extend((0..n).map(|j| f.container_slot(j).unwrap_or(0)));
    }
    let mut guids = Vec::new();
    for i in 0..EQUIPMENT_SLOTS {
        guids.push(store.player_inv_slot(i).unwrap_or(0));
    }
    for bag in 0..BAGS {
        let bag_guid = store.player_inv_slot(BAG_SLOT_FIRST + bag).unwrap_or(0);
        guids.push(bag_guid);
        contents(bag_guid, objects, &mut guids);
    }
    for i in 0..PACK_SLOTS {
        guids.push(store.player_pack_slot(i).unwrap_or(0));
    }
    for i in 0..BANK_SLOTS {
        guids.push(store.player_bank_slot(i).unwrap_or(0));
    }
    for bag in 0..BANK_BAGS {
        let bag_guid = store.player_bank_bag_slot(bag).unwrap_or(0);
        guids.push(bag_guid);
        contents(bag_guid, objects, &mut guids);
    }
    for i in 0..KEYRING_SLOTS {
        guids.push(store.player_keyring_slot(i).unwrap_or(0));
    }
    guids.into_iter().any(|guid| {
        if guid == 0 {
            return false;
        }
        let Some(entry) = objects.object(guid).and_then(|f| f.object_entry()) else {
            return false;
        };
        items
            .template(entry, guid, commands)
            .is_some_and(|t| t.bag_family == BAG_FAMILY_KEYS)
    })
}
/// A test's object index: a world to seed with items, and the [`Objects`] lookup over it. Seed
/// first, then read: `get()` borrows the world while its answer lives, so call sites write
/// `&objs.get()` inline.
#[cfg(test)]
pub(crate) struct TestObjects {
    world: World,
    state: bevy::ecs::system::SystemState<Objects<'static, 'static>>,
}

#[cfg(test)]
impl TestObjects {
    pub(crate) fn new() -> Self {
        let mut world = World::new();
        world.init_resource::<benilla_session::net::GuidIndex>();
        let state = bevy::ecs::system::SystemState::new(&mut world);
        Self { world, state }
    }

    /// One item instance in the index, as the wire's `ItemCreate` makes it.
    pub(crate) fn spawn(&mut self, guid: u64, fields: ObjectFields) {
        crate::items::test_spawn_item(&mut self.world, guid, fields, false);
    }

    /// One non-item object in the index (a unit), its fields alone.
    pub(crate) fn spawn_unit(&mut self, guid: u64, fields: ObjectFields) {
        let entity = self
            .world
            .spawn((
                benilla_session::net::Guid(guid),
                benilla_session::net::ObjectStore(fields),
            ))
            .id();
        self.world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(guid, entity);
    }

    /// The same for a container instance (`TYPEMASK_CONTAINER`).
    pub(crate) fn spawn_container(&mut self, guid: u64, fields: ObjectFields) {
        crate::items::test_spawn_item(&mut self.world, guid, fields, true);
    }

    pub(crate) fn get(&mut self) -> Objects<'_, '_> {
        self.state.get(&self.world)
    }
}

/// Whether the item use, on an arena map, refuses `t` (`0x708e42`-`0x708e86`): unless its flags
/// carry `0x200000`, a quest item (bonding 4), flag `0x4000000`, the item's base charges below 0
/// (`0x706f40`), or its cooldown or category cooldown past 15 minutes (`0x707e90`), compared signed
/// as `IsUsableItem`'s arena leg compares them. Both are read off the item `fields`, a use enchant's
/// ahead of the template's first on-use block's.
pub(crate) fn refused_in_arena(
    t: &ItemInfo,
    fields: &ObjectFields,
    enchants: Option<&crate::items::Enchants>,
    spells: Option<&benilla_formats::SpellCatalog>,
) -> bool {
    const ARENA_USABLE: u32 = 0x0020_0000;
    const NOT_IN_ARENA: u32 = 0x0400_0000;
    const BIND_QUEST: u32 = 4;
    const COOLDOWN_CAP_MS: i32 = 900_000;
    if t.flags & ARENA_USABLE != 0 {
        return false;
    }
    let charges = crate::items::object_base_charges(fields, Some(t), enchants);
    let (cooldown, category) =
        crate::items::object_use_cooldowns(fields, Some(t), enchants, spells);
    t.bonding == BIND_QUEST
        || t.flags & NOT_IN_ARENA != 0
        || charges < 0
        || cooldown > COOLDOWN_CAP_MS
        || category > COOLDOWN_CAP_MS
}

/// The current map's `Map.dbc` instance type, which the item use's arena refusal reads
/// (`[0xbd088c]`, `0x708e23`-`0x708e40`).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ArenaMap<'w> {
    map: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
}

impl ArenaMap<'_> {
    /// The current map row's `InstanceType`, `None` without a row.
    pub(crate) fn instance_type(&self) -> Option<u32> {
        let (map, maps) = (self.map.as_deref()?, self.maps.as_deref()?);
        maps.0.instance_type(map.0)
    }

    /// Whether the current map's row exists with `InstanceType` 4, an arena.
    pub(crate) fn in_arena(&self) -> bool {
        const INSTANCE_TYPE_ARENA: u32 = 4;
        self.instance_type() == Some(INSTANCE_TYPE_ARENA)
    }
}

/// The item use's requirement check (`0x6dc3f0` at `0x708eb9`): a refused item shows the check's
/// message and sends nothing (`0x708ec2`-`0x708ef6`). Then the use enchant's skill, `enchant_skill`
/// as [`crate::items::use_enchant_skill`] reads it: under its rank shows inventory result 2's line
/// (`0x708f2c`-`0x708f39`).
pub(crate) fn refuse_item_use(
    reqs: &impl UseRefusal,
    entry: u32,
    enchant_skill: Option<(u32, u32)>,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) -> bool {
    let refusal = reqs.refusal(entry).or_else(|| {
        let (skill, rank) = enchant_skill?;
        (reqs.skill_value(skill)? < rank).then(|| equip_error_key(2))
    });
    let Some(key) = refusal else {
        return false;
    };
    debug!("ui_items: item {entry} use refused — {key}");
    sink.line(benilla_ui::frames::action::errors::UiError::key(key));
    true
}

/// Send what [`item_use_route`] decides; the only place a `CMSG_USE_ITEM` leaves benilla. The
/// reference's cast tail runs the cast attempt the spellbook, `/cast` and the action bar run, with
/// the item as an argument no gate skips for, and the cast send picks the opcode from it. So an
/// item use takes the whole cast ladder, [`crate::spell::CastLadder::send`]. The toggle-cancel scan
/// above the tail is the click path's active-spell test, applied to the item's spell.
///
/// Returns whether anything left for the server.
pub(crate) fn send_item_use(
    mut it: ItemUse,
    ctx: &crate::spell::cast_target::CastContext,
    ladder: &mut crate::spell::CastLadder,
    ui: &mut crate::ui_host::script::live::UiEvents,
    gate: &mut crate::windows::bind_confirm::BindGate,
    suppress: bool,
) -> bool {
    let enchants = ladder.trade_window.1.as_deref();
    let fields = it.guid.and_then(|guid| ladder.objects.object(guid));
    // The item's own use spell (`0x708ca4`, `0x709104`), its use enchant's with no template one.
    if let (None, Some(f)) = (it.use_spell, fields) {
        let template = ladder.items.template_cached(it.entry);
        it.use_spell =
            Some(crate::items::object_use_spell(f, template, enchants)).filter(|&spell| spell != 0);
    }
    // A quest-starter offers its quest ahead of the requirement check; every other use is refused
    // with nothing sent.
    let enchant_skill = fields.and_then(|f| crate::items::use_enchant_skill(f, enchants));
    // The arena refusal runs after the quest-starter arm and before the requirement check
    // (`0x708e23`-`0x708e88`); the record is read with no callback (`0x708c5e`).
    if it.start_quest == 0
        && ladder.arena.in_arena()
        && ladder
            .items
            .template_cached(it.entry)
            .zip(fields)
            .is_some_and(|(t, f)| {
                let spells = ladder.spells.as_deref().map(|s| &s.catalog);
                refused_in_arena(t, f, enchants, spells)
            })
    {
        debug!("ui_items: item {} use refused in an arena", it.entry);
        ladder
            .press
            .line(benilla_ui::frames::action::errors::UiError::key(
                "ERR_CANT_USE_ITEM_IN_ARENA",
            ));
        return false;
    }
    if it.start_quest == 0
        && refuse_item_use(&ladder.use_reqs, it.entry, enchant_skill, &mut ladder.press)
    {
        return false;
    }
    // The toggle predicate over the caster's live aura slots.
    let aura_cancels =
        |spell: u32| ladder.is_active_spell(spell, ctx.rel.self_store, ctx.self_auras);
    // The disarm ladder, asked of the caster's own inventory.
    let disarmed_slots = ctx.rel.self_store.map_or(0, |store| {
        crate::items::disarmed_equipment_slots(
            store,
            &ladder.objects,
            &ladder.items,
            &ladder.commands,
        )
    });
    let route = item_use_route(it, aura_cancels, disarmed_slots);
    if let ItemUseRoute::Cast(spell) = route {
        match leave_form_to_use(&it, ctx, ladder) {
            FormLeave::Refused => return false,
            FormLeave::AtStep => {
                ladder.press.item_use_rest(ItemUseRest {
                    it,
                    spell,
                    unit: ctx.selection_guid,
                    suppress,
                });
                return true;
            }
            FormLeave::Kept => {}
        }
    }
    match route {
        ItemUseRoute::CantUseDisarmed => {
            debug!(
                "ui_items: item use refused — that hand is disarmed (slot {})",
                it.slot
            );
            ladder
                .press
                .line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_CANT_USE_DISARMED",
                ));
            false
        }
        ItemUseRoute::ToggleCancel(spell) => {
            debug!("ui_items: item use {spell} re-pressed — cancels, no cast");
            ladder.cancel_active_spell(spell, ctx.rel.self_store, ctx.self_auras);
            true
        }
        ItemUseRoute::QuestOffer { npc, quest } => {
            let _ = ladder
                .commands
                .0
                .send(benilla_session::net::ClientCommand::QuestgiverQuery { npc, quest });
            true
        }
        ItemUseRoute::ShowPetition { item } => {
            let _ = ladder
                .commands
                .0
                .send(benilla_session::net::ClientCommand::PetitionShowSignatures { item });
            true
        }
        // The bind-on-use deferral covers `Nothing` too: four of the five paths into it are on-use spell lookup failures.
        ItemUseRoute::Nothing if !suppress && binds_on_use(&it, ladder, gate) => {
            gate.defer_use(ui, it);
            false
        }
        ItemUseRoute::Nothing => {
            debug!(
                "ui_items: the item at wire {}/{} has no use spell — nothing sent (the cast attempt's null-rec bail)",
                it.bag_index, it.slot
            );
            false
        }
        ItemUseRoute::Cast(spell) => use_past_the_form(it, spell, ctx, ladder, ui, gate, suppress),
    }
}

/// The bind-on-use deferral's test: the item binds when used.
fn binds_on_use(
    it: &ItemUse,
    ladder: &crate::spell::CastLadder,
    gate: &crate::windows::bind_confirm::BindGate,
) -> bool {
    it.guid
        .is_some_and(|g| gate.use_binds(&ladder.objects, &ladder.items, &ladder.commands, g))
}

/// The item use past its form leave (`0x70933d`): the bind-on-use deferral, the last rung (`0x709387`), else the cast.
fn use_past_the_form(
    it: ItemUse,
    spell: u32,
    ctx: &crate::spell::cast_target::CastContext,
    ladder: &mut crate::spell::CastLadder,
    ui: &mut crate::ui_host::script::live::UiEvents,
    gate: &mut crate::windows::bind_confirm::BindGate,
    suppress: bool,
) -> bool {
    if !suppress && binds_on_use(&it, ladder, gate) {
        gate.defer_use(ui, it);
        return false;
    }
    ladder.send(
        spell,
        ctx,
        crate::spell::CastCommit::Item {
            bag_index: it.bag_index,
            slot: it.slot,
            entry: it.entry,
            item_guid: it.guid.unwrap_or(0),
            on_object: it.on_object,
        },
    );
    true
}

/// [`ItemUseRest`] at its step, with the `World` lent: its edges queue behind it on `ui`.
pub(crate) fn run_item_use_rest(
    In(rest): In<ItemUseRest>,
    targeting: crate::spell::cast_target::CastTargeting,
    mut ladder: crate::spell::CastLadder,
    mut gate: crate::windows::bind_confirm::BindGate,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let ctx = targeting.context_at(crate::spell::cast_target::Aim::Unit(rest.unit));
    use_past_the_form(
        rest.it,
        rest.spell,
        &ctx,
        &mut ladder,
        &mut ui,
        &mut gate,
        rest.suppress,
    );
    ladder.press.defer(&mut ui);
}

/// The item use's form leg (`0x7092e8`-`0x709338`): a shapeshifted player leaves the form unless the form (flag `0x80`, or `0x40` for gear) or the item (flag `0x800000`) allows it.
fn leave_form_to_use(
    it: &ItemUse,
    ctx: &crate::spell::cast_target::CastContext,
    ladder: &mut crate::spell::CastLadder,
) -> FormLeave {
    let (Some(store), Some(template)) =
        (ctx.rel.self_store, ladder.items.template_cached(it.entry))
    else {
        return FormLeave::Kept;
    };
    let form = store.0.unit_shapeshift_form();
    let row = ctx.rel.types.forms.and_then(|f| f.get(&u32::from(form)));
    let flags = row.map_or(0, |f| f.flags);
    let exempt = flags & 0x80 != 0
        || (flags & 0x40 != 0 && template.inventory_type != 0)
        || template.flags & 0x80_0000 != 0;
    if !crate::spell::validator::is_shapeshifted(form, flags) || row.is_none() || exempt {
        return FormLeave::Kept;
    }
    if !ctx.auto_unshift {
        debug!("ui_items: item use refused — shapeshifted");
        ladder
            .press
            .line(benilla_ui::frames::action::errors::UiError::key(
                "ERR_NO_ITEMS_WHILE_SHAPESHIFTED",
            ));
        return FormLeave::Refused;
    }
    let cancels = match (ctx.self_auras, ladder.spells.as_ref()) {
        (Some(auras), Some(spells)) => {
            crate::windows::shapeshift::form_auras(form, auras, &spells.catalog)
        }
        _ => Vec::new(),
    };
    // Each aura cancel drops the form and sends after the drop's listeners (`0x726ce0` -> `0x802f80`).
    let at_step = !cancels.is_empty() && ladder.press.raises_at_step();
    for spell_id in cancels {
        ladder.cancel_aura(spell_id);
    }
    if at_step {
        FormLeave::AtStep
    } else {
        FormLeave::Kept
    }
}

/// Runs before the feeds that build links, so a login's first bag push stamps the level.
fn track_link_level(
    self_q: Query<&ObjectStore, (With<benilla_session::net::SelfPlayer>, Changed<ObjectStore>)>,
) {
    if let Some(level) = self_q.iter().next().and_then(|s| s.0.unit_level()) {
        LINK_LEVEL.store(level, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `ItemSet.dbc`: the tooltip SET block's rows (name, members, bonuses, skill).
#[derive(Resource)]
pub(crate) struct ItemSets(pub(crate) benilla_formats::ItemSetCatalog);

/// `ItemSubClass.dbc`: the slot and type line's alternate-proficiency and hidden-name gates.
#[derive(Resource)]
pub(crate) struct ItemSubClasses(pub(crate) benilla_formats::ItemSubClassCatalog);

/// `ItemBagFamily.dbc`: reason 16's `%s`, what a specialised bag accepts ("Only Arrows can be
/// placed in that.").
#[derive(Resource)]
pub(crate) struct ItemBagFamilies(pub(crate) benilla_formats::ItemBagFamilyCatalog);

/// `ItemClass.dbc`: an item class's name ("Weapon", "Container"), `GetItemInfo`'s `itemType`.
#[derive(Resource)]
pub(crate) struct ItemClasses(pub(crate) benilla_formats::ItemClassCatalog);

/// Startup: the item-tooltip DBCs; one that fails to load leaves its resource absent.
fn load_item_dbcs(mut commands: Commands, world_assets: Option<Res<benilla_assets::WorldAssets>>) {
    use benilla_assets::LockRecover;
    let Some(world_assets) = world_assets else {
        return;
    };
    let mut chain = world_assets.chain.lock_recover();
    match benilla_formats::load_item_sets(&mut chain) {
        Ok(cat) => {
            info!("ui_items: ItemSet.dbc loaded ({} sets)", cat.len());
            commands.insert_resource(ItemSets(cat));
        }
        Err(e) => warn!("ui_items: ItemSet.dbc failed to load: {e:#}"),
    }
    match benilla_formats::load_item_sub_classes(&mut chain) {
        Ok(cat) => {
            info!("ui_items: ItemSubClass.dbc loaded ({} rows)", cat.len());
            commands.insert_resource(ItemSubClasses(cat));
        }
        Err(e) => warn!("ui_items: ItemSubClass.dbc failed to load: {e:#}"),
    }
    match benilla_formats::load_item_classes(&mut chain) {
        Ok(cat) => {
            info!("ui_items: ItemClass.dbc loaded ({} classes)", cat.len());
            commands.insert_resource(ItemClasses(cat));
        }
        Err(e) => warn!("ui_items: ItemClass.dbc failed to load: {e:#}"),
    }
    match benilla_formats::load_auction_houses(&mut chain) {
        Ok(cat) => {
            info!("ui_items: AuctionHouse.dbc loaded ({} houses)", cat.len());
            commands.insert_resource(crate::windows::auction::AuctionHouses(cat));
        }
        Err(e) => warn!("ui_items: AuctionHouse.dbc failed to load: {e:#}"),
    }
    match benilla_formats::load_item_bag_families(&mut chain) {
        Ok(cat) => {
            info!(
                "ui_items: ItemBagFamily.dbc loaded ({} families)",
                cat.len()
            );
            commands.insert_resource(ItemBagFamilies(cat));
        }
        Err(e) => warn!("ui_items: ItemBagFamily.dbc failed to load: {e:#}"),
    }
    match benilla_formats::load_scaling_stats(&mut chain) {
        Ok(cat) => {
            info!(
                "ui_items: ScalingStat tables loaded ({} distributions, {} levels)",
                cat.distributions.len(),
                cat.values.len()
            );
            commands.insert_resource(ScalingStats(cat));
        }
        Err(e) => warn!("ui_items: ScalingStat tables failed to load: {e:#}"),
    }
}

/// `ScalingStatDistribution.dbc` and `ScalingStatValues.dbc`: what a scaling item (an heirloom)
/// reads its stats from at the shown level.
#[derive(Resource)]
pub(crate) struct ScalingStats(pub(crate) benilla_formats::ScalingStatCatalog);

pub(crate) struct UiItemsPlugin;

impl Plugin for UiItemsPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        // The icons come from the equipment renderer's `ItemDisplays`.
        app.init_resource::<PendingItemOps>()
            .init_resource::<watch::WatchedBags>()
            // The soulbind confirmations' pending records: the client's pending-equip array and
            // its one bind-on-use cell.
            .init_resource::<crate::windows::bind_confirm::PendingEquips>()
            .init_resource::<crate::windows::bind_confirm::PendingBindOnUse>()
            // After the chain opens: unordered, it can run first and skip every item DBC.
            .add_systems(
                Startup,
                (
                    load_item_dbcs.after(benilla_assets::AssetSet::Open),
                    // The roll, scaling, race and class tables, once their catalogs are in.
                    build_item_tables
                        .after(load_item_dbcs)
                        .after(crate::units::entities::setup_entities)
                        .after(crate::host::chr_classes::load_chr_classes),
                ),
            )
            .add_systems(
                Update,
                // The bag verbs send inside their calls (`crate::ui_host::script_calls`).
                // The level the poll's values update writes, ahead of the unit feed.
                track_link_level
                    .in_set(crate::game_loop::NetStep::Handlers)
                    .before(UnitFeed),
            );
    }
}

#[cfg(test)]
mod tests {
    /// The equip-bypass list is every known spell whose first effect is 155 (`0x7083f7`-`0x708485`);
    /// a spell naming no hand, another class, or with that effect second opens nothing.
    #[test]
    fn the_equip_bypass_list_reads_known_spells_first_effect_only() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use std::collections::{BTreeSet, HashMap};
        let spell = |effects: [u32; 3], class: i32, mask: u32, types: u32| SpellDisplay {
            effects,
            equipped_item_class: class,
            equipped_item_subclass_mask: mask,
            equipped_item_inventory_type_mask: types,
            ..Default::default()
        };
        let mut spells = crate::windows::action::Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(HashMap::from([
            (46917, spell([155, 0, 0], 2, 0xa1b3, (1 << 21) | (1 << 22))),
            (46918, spell([0, 155, 0], 2, 0xa1b3, (1 << 21) | (1 << 22))),
            (46919, spell([155, 0, 0], 2, 0xa1b3, 1 << 5)),
            (46920, spell([155, 0, 0], 4, 0xa1b3, (1 << 21) | (1 << 22))),
        ]));
        let mut actions = crate::windows::action::PlayerActions::default();
        let fits_off = |actions: &crate::windows::action::PlayerActions| {
            super::equip_bypass_allows(Some(actions), Some(&spells), 2, 8, 16)
        };

        for id in [46918, 46919, 46920] {
            actions.spells = BTreeSet::from([id]);
            assert!(!fits_off(&actions), "spell {id} has no hand to open");
        }
        actions.spells = BTreeSet::from([46917]);
        assert!(fits_off(&actions), "Titan's Grip opens the off hand");
        actions.spells = BTreeSet::new();
        assert!(!fits_off(&actions), "unlearned: nothing opens");
        actions.spells = BTreeSet::from([46917]);
        assert!(fits_off(&actions));
    }

    /// An over-level item shows "You can't use that item." and is not used; a usable one passes.
    #[test]
    fn an_item_above_the_players_level_is_refused_locally() {
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_player_req_state(benilla_ui::script::PlayerReqState {
            level: 1,
            class_id: 1,
            race_id: 1,
            ..Default::default()
        });
        let potion = |required_level| benilla_ui::script::ItemTemplateView {
            allowable_class: -1,
            allowable_race: -1,
            required_level,
            ..Default::default()
        };
        script.set_item_template(929, potion(22));
        script.set_item_template(118, potion(1));
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        assert!(super::refuse_item_use(&script, 929, None, &mut errors));
        assert_eq!(
            errors.0,
            vec![benilla_ui::frames::action::errors::UiError::key(
                "ERR_CANT_USE_ITEM"
            )]
        );
        errors.0.clear();
        assert!(!super::refuse_item_use(&script, 118, None, &mut errors));
        assert!(errors.0.is_empty());
    }

    /// A use enchant asking Engineering 400 refuses a player at 399 with the skill line and passes
    /// one at 400; a player without the skill reads 0, and an unpushed state refuses nothing.
    #[test]
    fn a_use_enchant_above_the_players_skill_is_refused_locally() {
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_item_template(
            118,
            benilla_ui::script::ItemTemplateView {
                allowable_class: -1,
                allowable_race: -1,
                ..Default::default()
            },
        );
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        assert!(!super::refuse_item_use(
            &script,
            118,
            Some((202, 400)),
            &mut errors
        ));
        let mut at = |skills: &[(u32, u32)]| {
            script.set_player_req_state(benilla_ui::script::PlayerReqState {
                level: 80,
                class_id: 1,
                race_id: 1,
                skills: skills.iter().copied().collect(),
                ..Default::default()
            });
            let mut errors = crate::windows::action::signals::LinesSeen::default();
            let refused = super::refuse_item_use(&script, 118, Some((202, 400)), &mut errors);
            (refused, errors.0)
        };
        let skill_line = || {
            vec![benilla_ui::frames::action::errors::UiError::key(
                "ERR_CANT_EQUIP_SKILL",
            )]
        };
        assert_eq!(at(&[(202, 399)]), (true, skill_line()));
        assert_eq!(at(&[]), (true, skill_line()));
        assert_eq!(at(&[(202, 400)]), (false, vec![]));
    }
}

/// [`find_item`]'s order, which is the reference walk's.
#[cfg(test)]
mod find_item_tests {
    use super::{find_item, TestObjects};
    use benilla_protocol::ObjectFields;
    use benilla_ui::frames::items::ItemSearch;

    // Descriptor field indices, raw.
    const ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY; // OBJECT_FIELD_ENTRY
    const CHARGES: u16 = benilla_protocol::field::FIELD_ITEM_SPELL_CHARGES; // ITEM_FIELD_SPELL_CHARGES[0]
    const NUM_SLOTS: u16 = benilla_protocol::field::FIELD_CONTAINER_NUM_SLOTS; // CONTAINER_FIELD_NUM_SLOTS
    const SLOT_1: u16 = benilla_protocol::field::FIELD_CONTAINER_SLOT_1; // CONTAINER_FIELD_SLOT_1 (2 fields per guid)
    const INV_SLOT_HEAD: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD; // PLAYER_FIELD_INV_SLOT_HEAD (2 per guid, 23 slots)
    const PACK_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1; // PLAYER_FIELD_PACK_SLOT_1 (2 per guid, 16 slots)
    const KEYRING_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_KEYRING_SLOT_1; // PLAYER_FIELD_KEYRING_SLOT_1 (2 per guid, player slots 86..)

    const TRINKET: u32 = 12_930;
    const BAG: u32 = 4_500;

    /// A player with the given `(player slot, guid)` pairs in the equipment (0..22), backpack
    /// (23..38) or keyring (86..) array.
    fn player(slots: &[(u16, u64)]) -> ObjectFields {
        let mut pairs = Vec::new();
        for &(idx, guid) in slots {
            let base = if idx < 23 {
                INV_SLOT_HEAD + 2 * idx
            } else if idx < 86 {
                PACK_SLOT_1 + 2 * (idx - 23)
            } else {
                KEYRING_SLOT_1 + 2 * (idx - 86)
            };
            pairs.push((base, guid as u32));
            pairs.push((base + 1, (guid >> 32) as u32));
        }
        ObjectFields::from_pairs(&pairs)
    }

    /// A plain item instance of `entry`, optionally with live charges.
    fn item(objects: &mut TestObjects, guid: u64, entry: u32, charges: Option<i32>) {
        let mut pairs = vec![(ENTRY, entry)];
        if let Some(c) = charges {
            pairs.push((CHARGES, c as u32));
        }
        objects.spawn(guid, ObjectFields::from_pairs(&pairs));
    }

    /// A container instance holding `contents` at its own inner slots.
    fn bag(objects: &mut TestObjects, guid: u64, entry: u32, contents: &[(u8, u64)]) {
        let mut pairs = vec![(ENTRY, entry), (NUM_SLOTS, 16)];
        for &(i, item_guid) in contents {
            pairs.push((SLOT_1 + 2 * u16::from(i), item_guid as u32));
            pairs.push((SLOT_1 + 2 * u16::from(i) + 1, (item_guid >> 32) as u32));
        }
        objects.spawn_container(guid, ObjectFields::from_pairs(&pairs));
    }

    const ALL: ItemSearch = ItemSearch {
        equipment_only: false,
        live_charges_only: false,
    };
    const WORN: ItemSearch = ItemSearch {
        equipment_only: true,
        live_charges_only: false,
    };
    const CHARGED: ItemSearch = ItemSearch {
        equipment_only: false,
        live_charges_only: true,
    };

    /// A copy worn in trinket slot 13 wins over one in the backpack.
    #[test]
    fn equipment_is_searched_before_everything_else() {
        let mut objs = TestObjects::new();
        item(&mut objs, 0xE1, TRINKET, None);
        item(&mut objs, 0xB1, TRINKET, None);
        let store = player(&[(13, 0xE1), (23, 0xB1)]);
        assert_eq!(
            find_item(&store, &objs.get(), TRINKET, ALL),
            Some((255, 13, 0xE1))
        );
    }

    /// The equipment-only stage, which decides use in place against equip, stops at the doll.
    #[test]
    fn the_equipment_only_stage_ignores_the_bags() {
        let mut objs = TestObjects::new();
        item(&mut objs, 0xB1, TRINKET, None);
        let store = player(&[(23, 0xB1)]);
        assert_eq!(find_item(&store, &objs.get(), TRINKET, WORN), None);
        assert_eq!(
            find_item(&store, &objs.get(), TRINKET, ALL),
            Some((255, 23, 0xB1))
        );
    }

    /// The walk recurses into each container as it passes it.
    #[test]
    fn bag_contents_precede_the_backpack() {
        let mut objs = TestObjects::new();
        item(&mut objs, 0xC1, TRINKET, None);
        item(&mut objs, 0xB1, TRINKET, None);
        bag(&mut objs, 0xBA, BAG, &[(2, 0xC1)]);
        let store = player(&[(19, 0xBA), (23, 0xB1)]);
        assert_eq!(
            find_item(&store, &objs.get(), TRINKET, ALL),
            Some((19, 2, 0xC1)),
            "bag 1's inner slot 2, addressed by the bag's own player-array index"
        );
    }

    /// A bag is a placeable action (`InventoryType` 18 passes `PlaceAction`'s filter).
    #[test]
    fn an_equipped_bag_is_found_as_itself() {
        let mut objs = TestObjects::new();
        bag(&mut objs, 0xBA, BAG, &[]);
        let store = player(&[(19, 0xBA)]);
        assert_eq!(
            find_item(&store, &objs.get(), BAG, ALL),
            Some((255, 19, 0xBA))
        );
    }

    #[test]
    fn the_charge_filter_skips_a_spent_copy() {
        let mut objs = TestObjects::new();
        item(&mut objs, 0xB1, TRINKET, Some(0));
        item(&mut objs, 0xB2, TRINKET, Some(3));
        let store = player(&[(23, 0xB1), (24, 0xB2)]);
        assert_eq!(
            find_item(&store, &objs.get(), TRINKET, ALL),
            Some((255, 23, 0xB1)),
            "without the filter the first copy wins, spent or not"
        );
        assert_eq!(
            find_item(&store, &objs.get(), TRINKET, CHARGED),
            Some((255, 24, 0xB2)),
            "with it, the spent copy is skipped"
        );
    }

    /// The keyring is the walk's last band (mode bit `0x40`).
    #[test]
    fn a_key_in_the_keyring_is_found_last() {
        const KEY: u32 = 7_146; // The Scarlet Key
        let mut objs = TestObjects::new();
        item(&mut objs, 0xE1, KEY, None);
        let store = player(&[(86, 0xE1)]);
        assert_eq!(
            find_item(&store, &objs.get(), KEY, ALL),
            Some((255, 86, 0xE1))
        );

        // A copy anywhere earlier still wins.
        item(&mut objs, 0xE2, KEY, None);
        let store = player(&[(86, 0xE1), (23, 0xE2)]);
        assert_eq!(
            find_item(&store, &objs.get(), KEY, ALL),
            Some((255, 23, 0xE2)),
            "the backpack copy precedes the keyring one"
        );
    }

    /// `HasKey()` at mode `0x4f`: a key counts anywhere, the bank included.
    #[test]
    fn has_key_finds_a_key_anywhere_the_reference_looks() {
        use super::has_key;
        use crate::items::{test_template, Items};
        use benilla_session::net::NetCommands;
        use benilla_ui::frames::items::BAG_FAMILY_KEYS;

        const KEY: u32 = 7_146; // The Scarlet Key (bag_family 9)
        const BREAD: u32 = 4_540;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);

        let mut objs = TestObjects::new();
        let mut items = Items::default();
        let mut key_tpl = test_template("The Scarlet Key");
        key_tpl.bag_family = BAG_FAMILY_KEYS;
        items.insert_template(KEY, Some(key_tpl));
        items.insert_template(BREAD, Some(test_template("Tough Hunk of Bread")));
        item(&mut objs, 0xF1, KEY, None);
        item(&mut objs, 0xF2, BREAD, None);

        assert!(!has_key(&player(&[]), &objs.get(), &items, &commands));
        // A non-key in the backpack is not a key.
        assert!(!has_key(
            &player(&[(23, 0xF2)]),
            &objs.get(),
            &items,
            &commands
        ));
        // A key in keyring slot 1.
        assert!(has_key(
            &player(&[(86, 0xF1)]),
            &objs.get(),
            &items,
            &commands
        ));
        // And in the backpack, before it has been filed.
        assert!(has_key(
            &player(&[(23, 0xF1)]),
            &objs.get(),
            &items,
            &commands
        ));

        // The bank: mode `0x4f` reaches it, `find_item`'s `0x247` does not.
        let mut banked = std::collections::HashMap::new();
        banked.insert(39u16, 0xF1u64);
        let store = bank_player(&banked);
        assert!(
            has_key(&store, &objs.get(), &items, &commands),
            "a key in the bank still gives you a keyring"
        );
        assert_eq!(
            find_item(&store, &objs.get(), KEY, ALL),
            None,
            "...while the ordinary item search never reaches the bank"
        );
    }

    /// A player with items in the bank band (`PLAYER_FIELD_BANK_SLOT_1`).
    fn bank_player(slots: &std::collections::HashMap<u16, u64>) -> ObjectFields {
        const BANK_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_BANK_SLOT_1; // PLAYER_FIELD_BANK_SLOT_1 (2 per guid, player slots 39..66)
        let mut pairs = Vec::new();
        for (&idx, &guid) in slots {
            let base = BANK_SLOT_1 + 2 * (idx - 39);
            pairs.push((base, guid as u32));
            pairs.push((base + 1, (guid >> 32) as u32));
        }
        ObjectFields::from_pairs(&pairs)
    }
}

/// [`count_of`]'s scope: the quest surfaces pass mask `8`, rewritten to `0x24F`, and count banked
/// copies; mask `0` becomes `0x247`, which does not.
#[cfg(test)]
mod count_of_tests {
    use super::TestObjects;
    use benilla_protocol::ObjectFields;
    use benilla_ui::frames::items::{count_of, InventoryScope};

    // Descriptor field indices, raw.
    const ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY; // OBJECT_FIELD_ENTRY
    const STACK: u16 = benilla_protocol::field::FIELD_ITEM_STACK_COUNT; // ITEM_FIELD_STACK_COUNT
    const NUM_SLOTS: u16 = benilla_protocol::field::FIELD_CONTAINER_NUM_SLOTS; // CONTAINER_FIELD_NUM_SLOTS
    const SLOT_1: u16 = benilla_protocol::field::FIELD_CONTAINER_SLOT_1; // CONTAINER_FIELD_SLOT_1 (2 fields per guid)
    const INV_SLOT_HEAD: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD; // player slots 0..22
    const PACK_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1; // player slots 23..38
    const BANK_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_BANK_SLOT_1; // player slots 39..66
    const BANK_BAG_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_BANK_BAG_SLOT_1; // player slots 67..73
    const KEYRING_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_KEYRING_SLOT_1; // player slots 86..117
    const TOKEN_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_CURRENCY_TOKEN_SLOT_1; // player slots 118..149

    const AMMO: u32 = 3_030; // the collect-quest item under test

    /// A player with the given `(player slot, guid)` pairs, each band its own descriptor array.
    fn player(slots: &[(u16, u64)]) -> ObjectFields {
        let mut pairs = Vec::new();
        for &(slot, guid) in slots {
            let base = match slot {
                0..=22 => INV_SLOT_HEAD + 2 * slot,
                23..=38 => PACK_SLOT_1 + 2 * (slot - 23),
                39..=66 => BANK_SLOT_1 + 2 * (slot - 39),
                67..=73 => BANK_BAG_SLOT_1 + 2 * (slot - 67),
                86..=117 => KEYRING_SLOT_1 + 2 * (slot - 86),
                118..=149 => TOKEN_SLOT_1 + 2 * (slot - 118),
                _ => panic!("slot {slot} is buyback or out of range"),
            };
            pairs.push((base, guid as u32));
            pairs.push((base + 1, (guid >> 32) as u32));
        }
        ObjectFields::from_pairs(&pairs)
    }

    /// An item instance of `entry` holding `stack` copies.
    fn stack(objects: &mut TestObjects, guid: u64, entry: u32, stack: u32) {
        objects.spawn(
            guid,
            ObjectFields::from_pairs(&[(ENTRY, entry), (STACK, stack)]),
        );
    }

    /// A container instance holding `contents` at its own inner slots.
    fn bag(objects: &mut TestObjects, guid: u64, contents: &[(u8, u64)]) {
        let mut pairs = vec![(ENTRY, 4_500), (NUM_SLOTS, 16)];
        for &(slot, held) in contents {
            pairs.push((SLOT_1 + 2 * u16::from(slot), held as u32));
            pairs.push((SLOT_1 + 2 * u16::from(slot) + 1, (held >> 32) as u32));
        }
        objects.spawn_container(guid, ObjectFields::from_pairs(&pairs));
    }

    /// Mask `8` is the bit that adds the bank.
    #[test]
    fn a_quest_objective_counts_banked_copies_and_nothing_else_does() {
        let store = player(&[(23, 0xA1), (39, 0xB1)]); // one stack in the backpack, one in the bank
        let mut objs = TestObjects::new();
        stack(&mut objs, 0xA1, AMMO, 3);
        stack(&mut objs, 0xB1, AMMO, 5);
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::QUEST_ITEMS),
            8,
            "mask 0x24F sees the bank"
        );
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::CARRIED),
            3,
            "an action-bar/reagent count must NOT see the bank"
        );
    }

    /// Sections gate only at the player's root, so a bank bag's contents are walked.
    #[test]
    fn a_quest_objective_counts_the_contents_of_bank_bags() {
        let store = player(&[(67, 0xBB)]); // a bag in bank-bag slot 1
        let mut objs = TestObjects::new();
        bag(&mut objs, 0xBB, &[(0, 0xC1), (4, 0xC2)]);
        stack(&mut objs, 0xC1, AMMO, 2);
        stack(&mut objs, 0xC2, AMMO, 6);
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::QUEST_ITEMS),
            8
        );
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::CARRIED),
            0
        );
    }

    /// Worn gear and the keyring: in `0x247` and the quest scope, not [`InventoryScope::CARRIED`].
    #[test]
    fn the_quest_scope_also_reaches_worn_gear_and_the_keyring() {
        let store = player(&[(5, 0xE1), (86, 0xF1)]); // a worn copy and one in the keyring
        let mut objs = TestObjects::new();
        stack(&mut objs, 0xE1, AMMO, 1);
        stack(&mut objs, 0xF1, AMMO, 1);
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::QUEST_ITEMS),
            2
        );
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::CARRIED),
            0,
            "the carried scope reaches neither worn gear nor the keyring — the named narrowing"
        );
    }

    #[test]
    fn carried_bags_are_unchanged_in_both_scopes() {
        let store = player(&[(19, 0xBA), (25, 0xA2)]);
        let mut objs = TestObjects::new();
        bag(&mut objs, 0xBA, &[(2, 0xC1)]);
        stack(&mut objs, 0xC1, AMMO, 4);
        stack(&mut objs, 0xA2, AMMO, 1);
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::QUEST_ITEMS),
            5
        );
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::CARRIED),
            5
        );
    }

    /// `0x7546f7`-`0x754709`: a mask with none of `0x247`'s bits takes all of them, the currency
    /// tokens' `0x200` (slots 118-149, `0x753aa1`-`0x753aa9`) among them, so mask 0 and the quest
    /// surfaces' mask 8 count the tokens. A mask with some of them stays as it is: the carried-count
    /// check's `0x4F`, the tool walk's `0x0F` and the equipment-only `0x01` do not, nor does our own
    /// carried scope.
    #[test]
    fn mask_0_and_mask_8_count_the_currency_tokens() {
        // A stack in the first token slot, one in the last, one in the backpack.
        let store = player(&[(118, 0xD1), (149, 0xD2), (23, 0xA1)]);
        let mut objs = TestObjects::new();
        stack(&mut objs, 0xD1, AMMO, 7);
        stack(&mut objs, 0xD2, AMMO, 2);
        stack(&mut objs, 0xA1, AMMO, 1);
        let mut count = |scope| count_of(&store, &objs.get(), AMMO, scope);
        assert_eq!(count(InventoryScope::DEFAULT), 10, "mask 0 becomes 0x247");
        assert_eq!(
            count(InventoryScope::QUEST_ITEMS),
            10,
            "mask 8 becomes 0x24F"
        );
        assert_eq!(
            count(InventoryScope::DEFAULT.with_broken()),
            10,
            "mask 0x80 becomes 0x2C7"
        );
        assert_eq!(count(InventoryScope::CARRY_LIMITS), 1, "0x4F stays 0x4F");
        assert_eq!(count(InventoryScope::TOOLS), 1, "0x0F stays 0x0F");
        assert_eq!(count(InventoryScope::TOOLS_HELD), 1, "the tool walk's 0x07");
        assert_eq!(count(InventoryScope::EQUIPMENT_ONLY), 0, "0x01 stays 0x01");
        assert_eq!(count(InventoryScope::CARRIED), 1, "bags and backpack only");
    }

    /// A token is found at its own player slot, `118 + i` under the player's bag, by the walk, a
    /// search with mask 0 and the held items' list.
    #[test]
    fn a_token_is_found_at_its_own_slot() {
        let store = player(&[(120, 0xD3)]);
        let mut objs = TestObjects::new();
        stack(&mut objs, 0xD3, AMMO, 4);
        assert_eq!(
            super::collect_inventory(&store, &objs.get(), InventoryScope::DEFAULT),
            [(benilla_protocol::messages::BAG_PLAYER_INVENTORY, 120, 0xD3)]
        );
        assert_eq!(
            super::find_item(&store, &objs.get(), AMMO, super::ItemSearch::default()),
            Some((benilla_protocol::messages::BAG_PLAYER_INVENTORY, 120, 0xD3)),
            "a search with mask 0"
        );
        assert_eq!(
            benilla_ui::frames::items::held_guids(&store, &objs.get()),
            [0xD3]
        );
        assert!(super::collect_inventory(&store, &objs.get(), InventoryScope::CARRIED).is_empty());
    }

    /// The tool walk is a walker of its own (`0x7548f0` -> `0x7541f0`) that widens only to `0x07`
    /// (`0x7541f6`-`0x7541ff`): `GetTradeSkillTools`' mask 0 reads worn gear, bags and backpack, and
    /// a tool in the keyring, a token slot or the bank is not carried; mask 8 adds the bank. A worn
    /// tool (slot 15, bit `0x1`) is read under both.
    #[test]
    fn the_tool_walk_reads_no_keyring_and_no_tokens() {
        let store = player(&[(23, 0xA1), (86, 0xF1), (118, 0xD1), (39, 0xB1), (15, 0xE1)]);
        let mut objs = TestObjects::new();
        let mut items = crate::items::Items::default();
        for (guid, entry, category) in [
            (0xA1, 7_005, 1),
            (0xF1, 7_006, 2),
            (0xD1, 7_007, 3),
            (0xB1, 7_008, 4),
            (0xE1, 7_009, 5),
        ] {
            stack(&mut objs, guid, entry, 1);
            let mut t = crate::items::test_template("Tool");
            t.totem_category = category;
            items.insert_template(entry, Some(t));
        }
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = benilla_session::net::NetCommands(tx);
        let mut held = |scope| {
            let mut c = super::tool_categories(&store, &objs.get(), &items, &commands, scope);
            c.sort_unstable();
            c
        };
        assert_eq!(
            held(InventoryScope::TOOLS_HELD),
            [1, 5],
            "mask 0 becomes 0x07"
        );
        assert_eq!(
            held(InventoryScope::TOOLS),
            [1, 4, 5],
            "mask 8 becomes 0x0F"
        );
    }

    /// Buyback (slots 74-85) has no mask bit.
    #[test]
    fn buyback_is_never_counted() {
        // The walk has no buyback accessor; the bands on either side prove it still reaches them.
        let store = player(&[(38, 0xA1), (73, 0xBB)]);
        let mut objs = TestObjects::new();
        stack(&mut objs, 0xA1, AMMO, 1);
        bag(&mut objs, 0xBB, &[(0, 0xC1)]);
        stack(&mut objs, 0xC1, AMMO, 1);
        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::QUEST_ITEMS),
            2,
            "last backpack slot + last bank bag, with buyback between them untouched"
        );
    }

    /// `0x754d00` -> `0x754792`: without mask `0x80`, broken non-wrapped items and items flagged
    /// `0x10` are skipped; with `0x80` they are counted; a wrapped broken item always counts.
    #[test]
    fn broken_and_skipped_items_respect_mask_0x80() {
        use benilla_protocol::field::{
            FIELD_ITEM_DURABILITY, FIELD_ITEM_FLAGS, FIELD_ITEM_MAXDURABILITY,
            FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        };
        let store = player(&[(23, 0xA1), (24, 0xA2), (25, 0xA3), (26, 0xA4)]);
        let mut objs = TestObjects::new();
        // Plain unbroken copy.
        stack(&mut objs, 0xA1, AMMO, 1);
        // Broken (max > 0, durability 0), not wrapped.
        objs.spawn(
            0xA2,
            ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, AMMO),
                (FIELD_ITEM_STACK_COUNT, 1),
                (FIELD_ITEM_MAXDURABILITY, 50),
                (FIELD_ITEM_DURABILITY, 0),
            ]),
        );
        // Broken but wrapped (flag 0x8): always counted.
        objs.spawn(
            0xA3,
            ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, AMMO),
                (FIELD_ITEM_STACK_COUNT, 1),
                (FIELD_ITEM_MAXDURABILITY, 50),
                (FIELD_ITEM_DURABILITY, 0),
                (FIELD_ITEM_FLAGS, 0x8),
            ]),
        );
        // Flagged 0x10: skipped without 0x80.
        objs.spawn(
            0xA4,
            ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, AMMO),
                (FIELD_ITEM_STACK_COUNT, 1),
                (FIELD_ITEM_FLAGS, 0x10),
            ]),
        );

        assert_eq!(
            count_of(&store, &objs.get(), AMMO, InventoryScope::DEFAULT),
            2,
            "plain + wrapped broken only"
        );
        assert_eq!(
            count_of(
                &store,
                &objs.get(),
                AMMO,
                InventoryScope::DEFAULT.with_broken()
            ),
            4,
            "mask 0x80 includes broken and 0x10"
        );
    }

    /// `GetItemCount` with its charges flag counts an unstackable item's casts through its use
    /// spell's reagents (`0x51c41f` -> `0x801770` -> `0x7ffa30`), which pass over the reagent
    /// entry `-2` (`0x7ffa75`) and a count below 0 (`0x7ffa81`): Create Healthstone (5699) takes
    /// a Soul Shard and `-2`, so three shards make three casts.
    #[test]
    fn get_item_count_passes_over_reagent_entry_minus_2_and_a_count_below_0() {
        use benilla_protocol::messages::ItemSpellEntry;
        const STONE: u32 = 5_512; // the unstackable item whose use spell takes the reagents
        const SHARD: u32 = 6_265;
        const SPELL: u32 = 5_699;
        let store = player(&[(23, 0xA1), (24, 0xA2)]);
        let mut objs = TestObjects::new();
        stack(&mut objs, 0xA1, STONE, 1);
        stack(&mut objs, 0xA2, SHARD, 3);
        let record = benilla_protocol::messages::ItemInfo {
            spells: vec![ItemSpellEntry {
                index: 0,
                spell_id: SPELL,
                trigger: 0,
                charges: 0,
                cooldown_ms: -1,
                category: 0,
                category_cooldown_ms: -1,
            }],
            ..crate::items::test_template("Stone")
        };
        let mut count = |second: (u32, u32)| {
            let mut row = [(0, 0); 8];
            row[0] = (SHARD, 1);
            row[1] = second;
            benilla_ui::frames::items::item_count(
                &store,
                &objs.get(),
                Some(&record),
                |s| (s == SPELL).then_some(row),
                STONE,
                false,
                true,
            )
        };
        assert_eq!(
            count((benilla_ui::frames::items::REAGENT_PASSED_OVER, 1)),
            3,
            "entry -2 is passed over: the shards' casts"
        );
        assert_eq!(
            count((SHARD + 1, (-1i32).cast_unsigned())),
            3,
            "a reagent whose count is -1 takes nothing"
        );
        assert_eq!(
            count((SHARD + 1, 1)),
            1,
            "a real reagent not held: no cast, so the count stays the copies' (0x51c429)"
        );
    }
}

/// The carried-count check (`0x754dd0`): the `MaxCount` leg over the stacks of the item, then the
/// limit category's over every held item of the category, at the limit and below it.
#[cfg(test)]
mod carry_tests {
    use super::{carry_refusal, TestObjects};
    use benilla_formats::{ItemLimitCategory, ItemLimitCategoryCatalog};
    use benilla_protocol::field::*;
    use benilla_protocol::ObjectFields;
    use benilla_ui::script::CarryRefusal;

    const UNIQUE: u32 = 6_948; // a MaxCount 1 item
    const STONE: u32 = 5_512; // a category item
    const OTHER_STONE: u32 = 19_004; // another of its category
    const CATEGORY: u32 = 7;

    fn player(slots: &[(u16, u64)]) -> ObjectFields {
        let mut pairs = Vec::new();
        for &(slot, guid) in slots {
            let base = match slot {
                0..=22 => FIELD_PLAYER_INV_SLOT_HEAD + 2 * slot,
                23..=38 => FIELD_PLAYER_PACK_SLOT_1 + 2 * (slot - 23),
                39..=66 => FIELD_PLAYER_BANK_SLOT_1 + 2 * (slot - 39),
                118..=149 => FIELD_PLAYER_CURRENCY_TOKEN_SLOT_1 + 2 * (slot - 118),
                _ => FIELD_PLAYER_KEYRING_SLOT_1 + 2 * (slot - 86),
            };
            pairs.push((base, guid as u32));
            pairs.push((base + 1, (guid >> 32) as u32));
        }
        ObjectFields::from_pairs(&pairs)
    }

    fn item(objects: &mut TestObjects, guid: u64, entry: u32, stack: u32, extra: &[(u16, u32)]) {
        let mut pairs = vec![(FIELD_OBJECT_ENTRY, entry), (FIELD_ITEM_STACK_COUNT, stack)];
        pairs.extend_from_slice(extra);
        objects.spawn(guid, ObjectFields::from_pairs(&pairs));
    }

    fn items() -> crate::items::Items {
        let mut items = crate::items::Items::default();
        for entry in [STONE, OTHER_STONE] {
            let mut t = crate::items::test_template("Healthstone");
            t.item_limit_category = CATEGORY;
            items.insert_template(entry, Some(t));
        }
        items
    }

    fn limits() -> ItemLimitCategoryCatalog {
        ItemLimitCategoryCatalog::from_rows([ItemLimitCategory {
            id: CATEGORY,
            name: "Healthstone".into(),
            quantity: 3,
            // The row's flags are not read (`0x754e93` compares the quantity alone).
            flags: 1,
        }])
    }

    /// The arena refusal's arms (`0x708e42`-`0x708e86`), each on an otherwise ordinary item.
    #[test]
    fn the_arena_refusal_reads_each_arm() {
        use benilla_protocol::messages::{ItemInfo, ItemSpellEntry, ItemUseSpell};
        let with_use = |charges: i32, cooldown: i32, category: i32| {
            let mut t = crate::items::test_template("Trinket");
            t.spells = vec![ItemSpellEntry {
                index: 0,
                spell_id: 100,
                trigger: 0,
                charges,
                cooldown_ms: cooldown,
                category: 0,
                category_cooldown_ms: category,
            }];
            t.use_spell = Some(ItemUseSpell {
                spell_id: 100,
                cooldown_ms: cooldown,
                category: 0,
                category_cooldown_ms: category,
            });
            t
        };
        let bare = ObjectFields::default();
        let refused = |t: &ItemInfo| super::refused_in_arena(t, &bare, None, None);
        let plain = with_use(0, 120_000, 0);
        assert!(!refused(&plain));
        assert!(!refused(&crate::items::test_template("No use")));
        let quest = ItemInfo {
            bonding: 4,
            ..plain.clone()
        };
        assert!(refused(&quest));
        let flagged = ItemInfo {
            flags: 0x0400_0000,
            ..plain.clone()
        };
        assert!(refused(&flagged));
        assert!(refused(&with_use(-1, 0, 0)));
        assert!(!refused(&with_use(3, 0, 0)));
        assert!(!refused(&with_use(0, 900_000, 0)));
        assert!(refused(&with_use(0, 900_001, 0)));
        assert!(!refused(&with_use(0, 0, 900_000)));
        assert!(refused(&with_use(0, 0, 900_001)));
        // The exempt flag passes every arm (`0x708e42`).
        for t in [quest, flagged, with_use(-1, 900_001, 900_001)] {
            let exempt = ItemInfo {
                flags: t.flags | 0x0020_0000,
                ..t
            };
            assert!(!refused(&exempt));
        }
        // A use enchant's row charges and its spell's cooldowns, of an item with no on-use block.
        let bare = crate::items::test_template("Gloves");
        let fields = ObjectFields::from_pairs(&[(FIELD_ITEM_ENCHANTMENT_1_1, 3603)]);
        for (charges, cooldown, category, want) in [
            (0, 900_000, 900_000, false),
            (-1_i32, 0, 0, true),
            (0, 900_001, 0, true),
            (0, 0, 900_001, true),
        ] {
            let mut effects = [benilla_formats::EnchantEffect::default(); 3];
            effects[0].kind = 7;
            effects[0].arg = 54757;
            let rows = benilla_formats::EnchantCatalog::from_rows(
                Default::default(),
                Default::default(),
                Default::default(),
            );
            let enchants = crate::items::Enchants(
                rows.with_row(3603, charges as u32, effects),
                Default::default(),
            );
            let rocket = benilla_formats::SpellDisplay {
                recovery_ms: cooldown,
                category_recovery_ms: category,
                ..Default::default()
            };
            let spells = benilla_formats::SpellCatalog::from_displays([(54757, rocket)].into());
            assert_eq!(
                super::refused_in_arena(&bare, &fields, Some(&enchants), Some(&spells)),
                want,
                "{charges} {cooldown} {category}"
            );
        }
    }

    fn unique() -> benilla_protocol::messages::ItemInfo {
        let mut t = crate::items::test_template("Ring");
        t.max_count = 1;
        t
    }

    fn stone() -> benilla_protocol::messages::ItemInfo {
        let mut t = crate::items::test_template("Healthstone");
        t.item_limit_category = CATEGORY;
        t
    }

    /// `0x754e1d`: below `MaxCount` passes, at it the next one refuses, a bank copy counts.
    #[test]
    fn a_max_count_item_refuses_at_its_count() {
        let mut objs = TestObjects::new();
        let (items, limits) = (items(), limits());
        let none = player(&[]);
        assert_eq!(
            carry_refusal(
                &none,
                &objs.get(),
                &items,
                Some(&limits),
                UNIQUE,
                &unique(),
                1
            ),
            None,
            "none held, one more is at the count"
        );
        assert_eq!(
            carry_refusal(
                &none,
                &objs.get(),
                &items,
                Some(&limits),
                UNIQUE,
                &unique(),
                2
            ),
            Some(CarryRefusal::MaxCount),
            "a stack of two passes the count alone"
        );
        item(&mut objs, 0xB1, UNIQUE, 1, &[]);
        let banked = player(&[(40, 0xB1)]);
        assert_eq!(
            carry_refusal(
                &banked,
                &objs.get(),
                &items,
                Some(&limits),
                UNIQUE,
                &unique(),
                1
            ),
            Some(CarryRefusal::MaxCount),
            "a banked copy counts (mask 0x4f)"
        );
    }

    /// The check passes `0x4F` as it is (`0x754df6`, `0x754e6c`): with bits of `0x247` it is not
    /// widened, so copies in the currency-token slots count toward neither limit.
    #[test]
    fn the_carry_check_leaves_the_currency_tokens_out() {
        let mut objs = TestObjects::new();
        let (items, limits) = (items(), limits());
        item(&mut objs, 0xD1, UNIQUE, 1, &[]);
        item(&mut objs, 0xD2, STONE, 3, &[]);
        let tokens = player(&[(118, 0xD1), (119, 0xD2)]);
        assert_eq!(
            carry_refusal(
                &tokens,
                &objs.get(),
                &items,
                Some(&limits),
                UNIQUE,
                &unique(),
                1
            ),
            None,
            "a copy in a token slot is not held for MaxCount"
        );
        assert_eq!(
            carry_refusal(
                &tokens,
                &objs.get(),
                &items,
                Some(&limits),
                STONE,
                &stone(),
                3
            ),
            None,
            "nor for the category's quantity"
        );
    }

    /// `0x754e49`-`0x754e93`: every held item of the category counts toward the row's quantity.
    #[test]
    fn a_category_item_refuses_at_the_rows_quantity() {
        let mut objs = TestObjects::new();
        let (items, limits) = (items(), limits());
        item(&mut objs, 0xA1, STONE, 1, &[]);
        item(&mut objs, 0xA2, OTHER_STONE, 1, &[]);
        let two = player(&[(23, 0xA1), (24, 0xA2)]);
        assert_eq!(
            carry_refusal(&two, &objs.get(), &items, Some(&limits), STONE, &stone(), 1),
            None,
            "two held, a third is at the quantity"
        );
        let refused = Some(CarryRefusal::Category {
            quantity: 3,
            name: "Healthstone".into(),
        });
        assert_eq!(
            carry_refusal(&two, &objs.get(), &items, Some(&limits), STONE, &stone(), 2),
            refused,
            "a stack of two passes it"
        );
        item(&mut objs, 0xA3, OTHER_STONE, 1, &[]);
        let three = player(&[(23, 0xA1), (24, 0xA2), (86, 0xA3)]);
        assert_eq!(
            carry_refusal(
                &three,
                &objs.get(),
                &items,
                Some(&limits),
                STONE,
                &stone(),
                1
            ),
            refused,
            "the keyring's copy counts too, whatever its entry"
        );
        assert_eq!(
            carry_refusal(&three, &objs.get(), &items, None, STONE, &stone(), 1),
            None,
            "no row, no refusal"
        );
    }

    /// `0x754792`-`0x7547c7`: a broken item and one flagged `0x10` are passed over; a wrapped one
    /// counts broken or not.
    #[test]
    fn the_walk_passes_over_a_broken_item() {
        let mut objs = TestObjects::new();
        let (items, limits) = (items(), limits());
        let broken = [(FIELD_ITEM_MAXDURABILITY, 40), (FIELD_ITEM_DURABILITY, 0)];
        item(&mut objs, 0xC1, UNIQUE, 1, &broken);
        let held = player(&[(0, 0xC1)]);
        assert_eq!(
            carry_refusal(
                &held,
                &objs.get(),
                &items,
                Some(&limits),
                UNIQUE,
                &unique(),
                1
            ),
            None,
            "a broken copy is not counted"
        );
        let mut wrapped = broken.to_vec();
        wrapped.push((FIELD_ITEM_FLAGS, 0x8));
        item(&mut objs, 0xC2, UNIQUE, 1, &wrapped);
        let held = player(&[(23, 0xC2)]);
        assert_eq!(
            carry_refusal(
                &held,
                &objs.get(),
                &items,
                Some(&limits),
                UNIQUE,
                &unique(),
                1
            ),
            Some(CarryRefusal::MaxCount),
            "a wrapped copy counts at any durability"
        );
        item(&mut objs, 0xC3, UNIQUE, 1, &[(FIELD_ITEM_FLAGS, 0x10)]);
        let held = player(&[(23, 0xC3)]);
        assert_eq!(
            carry_refusal(
                &held,
                &objs.get(),
                &items,
                Some(&limits),
                UNIQUE,
                &unique(),
                1
            ),
            None,
            "a 0x10 item is not counted"
        );
    }
}
