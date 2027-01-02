//! The player's item search (`0x7546f0`) and the verbs that name an item: by id, by name or by link,
//! walking the backpack, the bags (each bag before its contents), the keyring, the bank and the
//! currency slots, then the equipment.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{flag, ftol, ftol_arg, IntCast};
use super::cursor::{item_link_name, EQUIPMENT_BAG};
use super::model::Model;
use super::ScriptCall;
use crate::frames::items::{BANK_CONTAINER, KEYRING_CONTAINER};

/// `BAG_SEARCH` flags: where a search looks.
pub(super) const IN_EQUIPMENT: u32 = 1;
const IN_BAGS: u32 = 2;
const IN_BACKPACK: u32 = 4;
const IN_BANK: u32 = 8;
const IN_KEYRING: u32 = 0x40;
const IGNORE_STATE: u32 = 0x80;
const IN_CURRENCY: u32 = 0x200;
/// The bags and backpack alone, the equip verbs' first pass.
pub(super) const CARRIED: u32 = IN_BAGS | IN_BACKPACK;
/// What a search without a location reads as (`0x7546f0`).
const DEFAULT_PLACES: u32 = IN_EQUIPMENT | CARRIED | IN_KEYRING | IN_CURRENCY;

/// The Lua ids of the walk's containers.
const BACKPACK: i64 = 0;
const CURRENCY: i64 = -4;
/// The doll ids of the equipped bags.
const FIRST_BAG_SLOT: usize = 20;

/// One held item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    /// A Lua container, or [`EQUIPMENT_BAG`] with `slot` the doll id.
    pub(super) bag: i64,
    pub(super) slot: u32,
    pub(super) item_id: u32,
    name: String,
    link: Option<String>,
    count: u32,
    pub(super) locked: bool,
    /// A zero-durability item, or one flagged broken, the state filter drops (`0x7546f0`).
    broken: bool,
}

/// What a verb names an item by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ItemQuery {
    Id(u32),
    /// A prefix of the full name, case-folded (`0x753b20`).
    Prefix(String),
    /// The full name, case-folded (`0x753b70`).
    Name(String),
    /// A link's `(id, enchant, gems, random property, seed)`, its zero fields unread (`0x7545d0`).
    Link([i64; 7]),
}

/// A link's fields, `item:` onward.
fn link_fields(link: &str) -> Option<[i64; 7]> {
    let rest = &link[link.find("item:")? + 5..];
    let mut fields = rest.split(':').map(super::item_link::reference_atoi);
    let mut next = || fields.next().unwrap_or(0);
    let (id, enchant, gems) = (next(), next(), [next(), next(), next()]);
    next();
    Some([id, enchant, gems[0], gems[1], gems[2], next(), next()])
}

impl Held {
    /// The fields of the item's own link.
    pub(super) fn link_fields(&self) -> Option<super::item_link::ItemLinkFields> {
        let link = self.link.as_deref()?;
        Some(super::item_link::ItemLinkFields::parse(link)?.1)
    }
}

/// The stacks of `item_id` a search reads (`0x7546f0`): the bank with `bank`, and a broken item
/// too with `every`.
pub(super) fn held_count(model: &Model, item_id: u32, bank: bool, every: bool) -> u32 {
    let flags = if bank { IN_BANK } else { 0 } | if every { IGNORE_STATE } else { 0 };
    walk(model, flags)
        .iter()
        .filter(|h| h.item_id == item_id)
        .map(|h| h.count)
        .sum()
}

impl ItemQuery {
    /// Lua's item argument: a number is an id, a string with `item:` a link, else `by_name`. The
    /// number takes the caller's conversion: `lua_tointeger` in the item verbs (`0x51ce2c`,
    /// `0x51712d`, `0x51c6cd`), `_ftol2` in `SpellTargetItem` (`0x800858`).
    pub(super) fn of(
        lua: &Lua,
        v: &Value,
        by_name: fn(String) -> Self,
        cast: IntCast,
    ) -> mlua::Result<Option<Self>> {
        if let Some(n) = lua.coerce_number(v.clone())? {
            return Ok(Some(Self::Id(cast.apply(n) as u32)));
        }
        let Some(text) = super::binding_abi::optional_string(lua, v).filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        Ok(Some(match link_fields(&text) {
            Some(fields) => Self::Link(fields),
            None => by_name(text),
        }))
    }

    fn matches(&self, held: &Held) -> bool {
        match self {
            Self::Id(id) => held.item_id == *id,
            Self::Prefix(name) => held.name.to_lowercase().starts_with(&name.to_lowercase()),
            Self::Name(name) => held.name.to_lowercase() == name.to_lowercase(),
            Self::Link(want) => {
                let have = held.link.as_deref().and_then(link_fields);
                want[0] == i64::from(held.item_id)
                    && have.is_some_and(|have| {
                        want.iter()
                            .zip(have)
                            .skip(1)
                            .all(|(&w, h)| w == 0 || w == h)
                    })
            }
        }
    }
}

/// The items in Lua container `bag`, in slot order; the currency container reads the token slots.
fn contents(model: &Model, bag: i64, out: &mut Vec<Held>) {
    let Some(c) = super::container::live_bag(model, bag) else {
        return;
    };
    for slot in 1..=c.num_slots {
        let Some(s) = c.slots.get(&slot).filter(|s| s.item_id != 0) else {
            continue;
        };
        let wrapped = s.flags & 8 != 0;
        out.push(Held {
            bag,
            slot,
            item_id: s.item_id,
            name: item_link_name(s.link.as_deref()),
            link: s.link.clone(),
            count: s.count.max(1),
            locked: s.locked,
            broken: s.flags & 0x10 != 0
                || (!wrapped && s.durability.is_some_and(|(now, _)| now == 0)),
        });
    }
}

/// The item in doll id `id`.
fn worn(model: &Model, id: usize, out: &mut Vec<Held>) {
    let Some(s) = model.worn_slot(id) else {
        return;
    };
    if s.item_id == 0 {
        return;
    }
    let wrapped = s.flags & 8 != 0;
    out.push(Held {
        bag: EQUIPMENT_BAG,
        slot: id as u32,
        item_id: s.item_id,
        name: match s.link.as_deref() {
            Some(link) => item_link_name(Some(link)),
            None => s.name.clone().unwrap_or_default(),
        },
        link: s.link.clone(),
        count: s.count.max(1),
        locked: s.locked,
        broken: s.flags & 0x10 != 0 || (!wrapped && s.durability.is_some_and(|(now, _)| now == 0)),
    });
}

/// Every item a search with `flags` reads, in the walk's order.
fn walk(model: &Model, flags: u32) -> Vec<Held> {
    let flags = if flags & DEFAULT_PLACES == 0 {
        flags | DEFAULT_PLACES
    } else {
        flags
    };
    let mut out = Vec::new();
    if flags & IN_BACKPACK != 0 {
        contents(model, BACKPACK, &mut out);
    }
    if flags & IN_BAGS != 0 {
        for i in 0..4 {
            worn(model, FIRST_BAG_SLOT + i, &mut out);
            contents(model, i as i64 + 1, &mut out);
        }
    }
    if flags & IN_KEYRING != 0 {
        contents(model, KEYRING_CONTAINER, &mut out);
    }
    if flags & IN_BANK != 0 {
        contents(model, BANK_CONTAINER, &mut out);
        for bag in 5..=11 {
            contents(model, bag, &mut out);
        }
    }
    if flags & IN_CURRENCY != 0 {
        contents(model, CURRENCY, &mut out);
    }
    if flags & IN_EQUIPMENT != 0 {
        for id in 1..=19 {
            worn(model, id, &mut out);
        }
    }
    if flags & IGNORE_STATE == 0 {
        out.retain(|h| !h.broken);
    }
    out
}

/// The first item a search with `flags` finds.
pub(super) fn find_item(model: &Model, query: &ItemQuery, flags: u32) -> Option<Held> {
    walk(model, flags).into_iter().find(|h| query.matches(h))
}

/// Whether the player holds `item_id` where the action setters look (`0x6311a7`, `0x630df3`): the
/// places a search without a location reads, a broken item only with `any_state`.
pub(super) fn holds(model: &Model, item_id: u32, any_state: bool) -> bool {
    let flags = if any_state { IGNORE_STATE } else { 0 };
    find_item(model, &ItemQuery::Id(item_id), flags).is_some()
}

/// An item id by a Lua number, link or name (`0x709de0`): a name only a held item carries.
fn item_id_of(lua: &Lua, model: &Model, v: &Value) -> mlua::Result<u32> {
    Ok(
        match ItemQuery::of(lua, v, ItemQuery::Name, IntCast::ToInteger)? {
            Some(ItemQuery::Id(id)) => id,
            Some(ItemQuery::Link(fields)) => fields[0] as u32,
            Some(ItemQuery::Name(name)) => {
                super::socket::item_id_by_name(model, &name).unwrap_or(0)
            }
            _ => 0,
        },
    )
}

/// `PickupItem(item)` (`0x522fb0`): the cursor clears (`0x523024`), then holds the id as an action-bar item, no
/// bag slot behind it, the grid shown and `CURSOR_UPDATE` signalled (`0x52305a`, `0x52307e`).
/// The cursor art is the `Item.dbc` row's display, display 0 with no row (`0x523019`); without a
/// live view, the cached template's icon.
fn pickup_item(model: &mut crate::script::ModelGuard<'_>, id: u32) {
    let texture = super::read_live(|l| l.item_dbc_art(id))
        .flatten()
        .or_else(|| super::item_stats::item_record(model, id).and_then(|t| t.icon));
    if id == 0 {
        super::cursor::clear_cursor(model);
        return;
    }
    super::cursor::set_cursor(
        model,
        super::cursor::CursorPayload::Action(super::cursor::CursorAction {
            src_slot: 0,
            kind: super::action::ACTION_KIND_ITEM,
            action: id,
            texture,
        }),
    );
}

/// The first on-use spell a template names (`0x706b90`): the first block with a spell and trigger 0, its text unread (`0x706bc8`-`0x706bd1`).
pub(super) fn use_spell(model: &Model, item_id: u32) -> Option<u32> {
    let view = super::item_stats::item_record(model, item_id)?;
    view.item_spells
        .iter()
        .find(|s| s.trigger == 0)
        .map(|s| s.spell)
}

/// The spell an item's cooldown history is read by, off its template's blocks (`0x809030`): the
/// first block with trigger 0 and an id above 0, read signed (`0x809074`), so a `-1` block is
/// passed over where [`use_spell`] takes it; `None` with none, and the read is then skipped
/// (`0x809086`).
pub(super) fn history_spell(spells: &[super::item_stats::ItemSpellView]) -> Option<u32> {
    spells
        .iter()
        .find(|s| s.trigger == 0 && i32::try_from(s.spell).is_ok_and(|id| id > 0))
        .map(|s| s.spell)
}

/// The item's use spell, as `GetItemSpell` picks it.
fn item_range_spell(lua: &Lua, item: &Value) -> mlua::Result<Option<u32>> {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let id = item_id_of(lua, &model, item)?;
    Ok(use_spell(&model, id).or_else(|| enchant_use_spell(&model, id)))
}

/// With no on-use spell, the use spell of an enchant on the worn item (`0x5a86b0`, `0x707c60`).
pub(super) fn enchant_use_spell(model: &Model, item_id: u32) -> Option<u32> {
    first_use_enchant(&worn_copy(model, item_id)?.enchants)
}

/// The worn copy of `item_id` that a template with no on-use spell is read through (`0x5a86b0`:
/// the equipment, in any state), its doll slot's view; `None` with none worn. One view serves the
/// whole search.
pub(super) fn worn_copy(model: &Model, item_id: u32) -> Option<super::InvSlotView> {
    super::read_live(|l| worn_copy_in(model, Some(l), item_id))
        .unwrap_or_else(|| worn_copy_in(model, None, item_id))
}

/// [`worn_copy`] through `live`, a view that a read already holds: the first doll id of the
/// equipment (1..=19, the search's order) that holds `item_id`. Each slot reads as
/// [`Model::worn_slot`] reads it: the view's, else, with no view or no active player in it, a
/// test's snapshot. Every doll id is read, as the equipment walk read them all, so that what a
/// slot's read does besides (the ask for an uncached worn item's template) happens as before.
pub(super) fn worn_copy_in(
    model: &Model,
    live: Option<&dyn super::LiveState>,
    item_id: u32,
) -> Option<super::InvSlotView> {
    let mut found = None;
    for id in 1..=19 {
        let slot = match live.and_then(|l| l.inventory_slot(id)) {
            Some(live) => live,
            None => model.inventory_slots.get(id).cloned().flatten(),
        };
        if found.is_none() {
            found = slot.filter(|s| s.item_id != 0 && s.item_id == item_id);
        }
    }
    found
}

/// The use spell of the first of an item's enchants that has one (`0x707c60`).
pub(super) fn first_use_enchant(enchants: &[super::EnchantView]) -> Option<u32> {
    enchants
        .iter()
        .map(|e| e.use_spell)
        .find(|&spell| spell != 0)
}

/// `EquipItemByName`'s target, 0-based: a number less one (`0x51cf23`), and a slot name's doll id
/// less one too, where 12340 keeps the id and lands a slot higher (`0x51cfb4`, docs/deviations/bugs.md).
fn equip_slot(lua: &Lua, model: &Model, slot: &Value) -> mlua::Result<u32> {
    const INVALID: &str = "EquipItemByName(): Invalid inventory dstSlot";
    let id = match lua.coerce_number(slot.clone())? {
        Some(n) => ftol(n),
        None => {
            let name = super::binding_abi::optional_string(lua, slot).unwrap_or_default();
            match super::char_stats::slot_id_by_name(model, &name) {
                Some(id) => id as i32,
                None => return Err(mlua::Error::runtime(INVALID)),
            }
        }
    };
    let dst = id.wrapping_sub(1) as u32;
    if dst > 18 {
        return Err(mlua::Error::runtime(INVALID));
    }
    Ok(dst)
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // UseItemByName(item [, unit]) (`0x51cd00`): the first match anywhere, at the unit.
    g.set(
        "UseItemByName",
        lua.create_function(|lua, (item, unit): (Value, Value)| {
            let Some(query) = ItemQuery::of(lua, &item, ItemQuery::Name, IntCast::ToInteger)?
            else {
                return Ok(());
            };
            let Some(at) = super::calls::cast_at_arg(lua, Some(&unit)) else {
                return Ok(());
            };
            let model = crate::script::model_mut_of(lua);
            if model.player_guid() == 0 {
                return Ok(());
            }
            if let Some(held) = find_item(&model, &query, 0) {
                drop(model);
                super::calls::make(
                    lua,
                    ScriptCall::UseItemAt {
                        bag: held.bag,
                        slot: held.slot,
                        at,
                    },
                );
            }
            Ok(())
        })?,
    )?;

    // EquipItemByName(item [, slot]) (`0x51cdb0`): a prefix name or link, carried first; a locked
    // item, or one already there, stays.
    g.set(
        "EquipItemByName",
        lua.create_function(|lua, (item, slot): (Value, Value)| {
            let model = crate::script::model_mut_of(lua);
            if model.player_guid() == 0 {
                return Ok(());
            }
            let dst = match slot {
                Value::Nil | Value::Boolean(_) | Value::Table(_) => None,
                ref slot => Some(equip_slot(lua, &model, slot)?),
            };
            let Some(query) = ItemQuery::of(lua, &item, ItemQuery::Prefix, IntCast::ToInteger)?
            else {
                return Ok(());
            };
            let found = find_item(&model, &query, CARRIED).or_else(|| find_item(&model, &query, 0));
            let Some(held) = found.filter(|h| !h.locked) else {
                return Ok(());
            };
            let worn = held.bag == EQUIPMENT_BAG && (1..=19).contains(&held.slot);
            let stays = match dst {
                Some(dst) => held.bag == EQUIPMENT_BAG && held.slot == dst + 1,
                None => worn,
            };
            if !stays {
                drop(model);
                super::calls::make(
                    lua,
                    ScriptCall::EquipItem {
                        bag: held.bag,
                        slot: held.slot,
                        dst: dst.map(|d| d as u8),
                    },
                );
            }
            Ok(())
        })?,
    )?;

    // PickupItem(item) (`0x522fb0`).
    g.set(
        "PickupItem",
        lua.create_function(|lua, item: Value| {
            let id = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                item_id_of(lua, &model, &item)?
            };
            pickup_item(&mut crate::script::model_mut_of(lua), id);
            Ok(())
        })?,
    )?;

    // GetItemSpell(item) (`0x517100`): the on-use spell's name and rank, read off the caches.
    g.set(
        "GetItemSpell",
        lua.create_function(|lua, item: Value| {
            let (spell, source) = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let id = item_id_of(lua, &model, &item)?;
                let spell = use_spell(&model, id).or_else(|| enchant_use_spell(&model, id));
                (spell, model.spell_info.clone())
            };
            let info = spell
                .zip(source)
                .and_then(|(id, s)| s.spell_info(id, false));
            let mut out = vec![Value::Nil, Value::Nil];
            if let Some(info) = info {
                out[0] = Value::String(lua.create_string(&info.name)?);
                out[1] = Value::String(lua.create_string(&info.rank)?);
            }
            Ok(MultiValue::from_vec(out))
        })?,
    )?;

    // ItemHasRange(item) (`0x51c870`): 1 when the item's use spell has a range, else nil.
    g.set(
        "ItemHasRange",
        lua.create_function(|lua, item: Value| {
            let spell = item_range_spell(lua, &item)?;
            let has = spell.is_some_and(|id| {
                super::spell_info::with_spell_source(lua, |s| s.spell_has_range(id, false))
                    == Some(true)
            });
            Ok(if has { Value::Integer(1) } else { Value::Nil })
        })?,
    )?;

    // IsItemInRange(item, unit) (`0x51c9c0`): the use spell's range check: 1, 0 or nil.
    g.set(
        "IsItemInRange",
        lua.create_function(|lua, (item, unit): (Value, Value)| {
            let spell = item_range_spell(lua, &item)?;
            let target = super::spell_info::range_unit(lua, &unit);
            let near = spell.zip(target).and_then(|(id, guid)| {
                super::spell_info::with_spell_source(lua, |s| s.spell_in_range(id, false, guid))
                    .flatten()
            });
            Ok(super::spell_info::range_answer(near))
        })?,
    )?;

    // IsEquippableItem(item) (`0x511150`): a cached template with an inventory type, 1 or nil.
    g.set(
        "IsEquippableItem",
        lua.create_function(|lua, item: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let id = item_id_of(lua, &model, &item)?;
            Ok(flag(
                super::item_stats::item_record(&model, id).is_some_and(|t| t.inventory_type != 0),
            ))
        })?,
    )?;

    // IsEquippedItem(item) (`0x51c690`): 1 or nil, a broken item reading nil.
    g.set(
        "IsEquippedItem",
        lua.create_function(|lua, item: Value| {
            let query = ItemQuery::of(lua, &item, ItemQuery::Name, IntCast::ToInteger)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(query.is_some_and(|q| {
                find_item(&model, &q, IN_EQUIPMENT).is_some()
            })))
        })?,
    )?;

    // CancelItemTempEnchantment(slot) (`0x8021d0`): 1 the main hand, 2 the off hand, each with a
    // temporary enchant, whose cancel goes out inside the call (`0x80224a`).
    g.set(
        "CancelItemTempEnchantment",
        lua.create_function(|lua, slot: Value| {
            const USAGE: &str = "Usage: CancelItemTempEnchantment(slot)";
            let n = ftol_arg(lua, slot, USAGE)?;
            if !(1..=2).contains(&n) {
                return Err(mlua::Error::runtime(USAGE));
            }
            let inv_slot = n as u32 - 1 + 15;
            let enchanted = crate::script::model_mut_of(lua)
                .worn_slot(inv_slot as usize + 1)
                .is_some_and(|s| s.enchants.iter().any(|e| e.slot == 1 && e.id != 0));
            if enchanted {
                crate::script::calls::make(
                    lua,
                    crate::script::ScriptCall::CancelTempEnchant(inv_slot),
                );
            }
            Ok(())
        })?,
    )?;

    // GetContainerFreeSlots(bag [, table]) (`0x5d7820`): the free slots in order, appended over a
    // given table's front. No player, the bank with no banker, a bag outside -1..11 or one not
    // held answer no values, not a nil (`0x5d7847`, `0x5d7a79`).
    g.set(
        "GetContainerFreeSlots",
        lua.create_function(|lua, (bag, table): (Value, Value)| {
            const USAGE: &str = "Usage: GetContainerFreeSlots(index [, returnTable])";
            let Some(bag) = lua.coerce_number(bag)? else {
                return Err(mlua::Error::runtime(USAGE));
            };
            let bag = ftol(bag);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            if model.player_guid() == 0
                || !(-1..=11).contains(&bag)
                || (bag == BANK_CONTAINER as i32 && !super::bank::bank_open())
            {
                return Ok(MultiValue::new());
            }
            let held = super::container::index_bag(&model, i64::from(bag));
            let held = held.as_ref();
            let size = match bag {
                0 => 16,
                -1 => 28,
                _ => match held.map(|c| c.num_slots) {
                    Some(n) if n > 0 => n,
                    _ => return Ok(MultiValue::new()),
                },
            };
            let out = match table {
                Value::Table(t) => t,
                _ => lua.create_table()?,
            };
            let mut count = 1;
            for slot in 1..=size {
                if !held.is_some_and(|c| c.slots.get(&slot).is_some_and(|s| s.item_id != 0)) {
                    out.raw_set(count, slot)?;
                    count += 1;
                }
            }
            Ok(MultiValue::from_vec(vec![Value::Table(out)]))
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{ContainerSlot, ContainerState, UiScript, UnitGuids};

    /// A number takes its caller's conversion: the item verbs' `lua_tointeger` rounds half to
    /// even, `SpellTargetItem`'s `_ftol2` (`0x800858`) truncates and answers -2147483648 past 32
    /// bits.
    #[test]
    fn an_item_number_takes_the_callers_conversion() {
        let lua = Lua::new();
        let of =
            |n: f64, cast| ItemQuery::of(&lua, &Value::Number(n), ItemQuery::Name, cast).unwrap();
        assert_eq!(of(6999.5, IntCast::ToInteger), Some(ItemQuery::Id(7000)));
        assert_eq!(of(6999.5, IntCast::Ftol), Some(ItemQuery::Id(6999)));
        assert_eq!(
            of(4_294_967_297.0, IntCast::Ftol),
            Some(ItemQuery::Id(0x8000_0000))
        );
        assert_eq!(of(4_294_967_297.0, IntCast::Chop), Some(ItemQuery::Id(1)));
    }

    /// A player with `id` in backpack slot 3.
    fn carrying(id: u32) -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_paperdoll_item_frame(crate::script::tests::common::paperdoll_rows());
        s.set_unit_guids(&UnitGuids {
            player: 1,
            ..Default::default()
        });
        let mut model = s.model_mut();
        let mut bag = ContainerState {
            num_slots: 16,
            ..Default::default()
        };
        bag.slots.insert(
            3,
            ContainerSlot {
                item_id: id,
                link: Some("|Hitem:25|h[Worn Sword]|h".into()),
                ..Default::default()
            },
        );
        model.containers.insert(0, bag);
        drop(model);
        s
    }

    fn equips(s: &mut UiScript) -> Vec<ScriptCall> {
        s.take_script_calls()
            .into_iter()
            .filter(|c| matches!(c, ScriptCall::EquipItem { .. }))
            .collect()
    }

    /// The bindings take the conversion of their own code: `SpellTargetItem` truncates through
    /// `_ftol2` (`0x800858`), so 25.9 is item 25 and 2^32 + 1 is item 0x80000000; `EquipItemByName`
    /// rounds through `lua_tointeger` (`0x51ce2c`), so 24.6 is item 25 and 25.5 is 26.
    #[test]
    fn each_item_binding_casts_its_number_as_its_code_does() {
        use crate::script::live::TestTargeting;
        let picks = |s: &mut UiScript| {
            s.take_item_pick_calls()
                .into_iter()
                .filter(|p| matches!(p, crate::script::ItemPick::Slot { .. }))
                .count()
        };
        for (id, arg, picked) in [
            (25, "25.9", 1),
            (26, "25.9", 0),
            (0x8000_0000, "4294967297", 1),
            (1, "4294967297", 0),
        ] {
            crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
                let mut s = carrying(id);
                s.set_spell_targeting(true);
                s.set_item_pick_armed(true);
                s.run(&format!("SpellTargetItem({arg})")).unwrap();
                assert_eq!(picks(&mut s), picked, "SpellTargetItem({arg}) holding {id}");
                s.set_item_pick_armed(false);
                s.set_spell_targeting(false);
            });
        }
        for (id, arg, equipped) in [
            (25, "24.6", 1),
            (25, "25.5", 0),
            (26, "25.5", 1),
            (24, "24.6", 0),
        ] {
            let mut s = carrying(id);
            s.run(&format!("EquipItemByName({arg})")).unwrap();
            assert_eq!(
                equips(&mut s).len(),
                equipped,
                "EquipItemByName({arg}) holding {id}"
            );
        }
    }

    /// A name equips to the slot it names, as its number does (`0x51cf23`); 12340 keeps a name's
    /// id and lands a slot higher (`0x51cfb4`, docs/deviations/bugs.md).
    #[test]
    fn a_slot_name_equips_to_the_slot_its_number_does() {
        let mut s = carrying(25);
        for (number, name, dst) in [
            ("1", "'HeadSlot'", 0),
            ("13", "'Trinket0Slot'", 12),
            ("19", "'TabardSlot'", 18),
        ] {
            let to = ScriptCall::EquipItem {
                bag: 0,
                slot: 3,
                dst: Some(dst),
            };
            s.run(&format!("EquipItemByName(25, {number})")).unwrap();
            assert_eq!(equips(&mut s), vec![to.clone()], "{number}");
            s.run(&format!("EquipItemByName('Worn', {name})")).unwrap();
            assert_eq!(equips(&mut s), vec![to], "{name}");
        }
        for refused in ["0", "'AmmoSlot'", "20", "'Bag0Slot'", "'NoSuchSlot'"] {
            let call = format!("EquipItemByName(25, {refused})");
            assert!(s.run(&call).is_err(), "{refused}");
        }
    }

    /// `0x5d7820`: the free slots in order, into a given table.
    #[test]
    fn free_slots_skip_what_is_held() {
        let s = carrying(25);
        let (first, third, count): (i32, i32, i32) = s
            .eval("local t = GetContainerFreeSlots(0) return t[1], t[3], #t")
            .unwrap();
        assert_eq!((first, third, count), (1, 4, 15));
        let kept: i32 = s
            .eval("local t = {} GetContainerFreeSlots(0, t) return t[2]")
            .unwrap();
        assert_eq!(kept, 2);
    }

    /// Every miss of `GetContainerFreeSlots` returns no values (`0x5d7847`, `0x5d7a79`), not a
    /// nil: a bag outside -1..11, the bank with no banker, a bag slot holding no bag, and no
    /// player.
    #[test]
    fn free_slots_misses_return_no_values() {
        let s = carrying(25);
        s.run(
            r#"
            assert(select('#', GetContainerFreeSlots(0)) == 1)
            for _, bag in ipairs({ 12, -2, -1, 3, 2 ^ 31 }) do
                assert(select('#', GetContainerFreeSlots(bag)) == 0, bag)
                assert(select('#', GetContainerFreeSlots(bag, {})) == 0, bag)
            end
            "#,
        )
        .unwrap();
        let s = UiScript::new().unwrap();
        s.run(r#"assert(select('#', GetContainerFreeSlots(0)) == 0, "no player")"#)
            .unwrap();
    }

    /// The search's default places take the token slots (`0x7546ff`, `0x753a50`), which count 32
    /// as container -4 (`0x5d7529`) though no container verb resolves a slot there (`0x5d7380`).
    #[test]
    fn the_token_slots_count_in_a_search_and_as_container_minus_four() {
        let mut s = carrying(25);
        assert_eq!(s.eval::<i64>("return GetContainerNumSlots(-4)").unwrap(), 0);
        let mut tokens = ContainerState {
            num_slots: 32,
            ..Default::default()
        };
        tokens.slots.insert(
            2,
            ContainerSlot {
                item_id: 29434,
                count: 12,
                link: Some("|Hitem:29434|h[Badge of Justice]|h".into()),
                ..Default::default()
            },
        );
        s.set_token_slots(Some(tokens));
        assert_eq!(s.eval::<i64>("return GetItemCount(29434)").unwrap(), 12);
        assert_eq!(
            s.eval::<i64>("return GetContainerNumSlots(-4)").unwrap(),
            32
        );
        assert!(s
            .eval::<Option<String>>("return GetContainerItemLink(-4, 2)")
            .unwrap()
            .is_none());
    }

    /// The worn copy's search (`0x5a86b0`) answers as the equipment walk it replaced did: the walk
    /// in any state, then the found doll id's slot read again. Every doll id 0..=23 holding the
    /// item, two copies, an empty stand-in, a broken copy and id 0, with no view lent and with a
    /// view that holds no active player, so the test's snapshot answers. The first copy of doll
    /// ids 1..=19 is the one read; the ammo slot and the equipped bags are not searched.
    #[test]
    fn the_worn_copy_search_answers_as_the_equipment_walk() {
        use crate::script::live::{lending, TestView};
        use crate::script::{EnchantView, InvSlotView, InventorySlots, INVENTORY_SLOT_COUNT};

        const ITEM: u32 = 100;
        // The walk: the search in any state, then the found slot read again.
        let walked = |model: &Model, id: u32| {
            let held = find_item(model, &ItemQuery::Id(id), IN_EQUIPMENT | IGNORE_STATE)?;
            model.worn_slot(held.slot as usize)
        };
        // A copy told apart by its enchant id, the doll id it was put in.
        let copy = |doll: usize, flags: u32| InvSlotView {
            item_id: ITEM,
            flags,
            durability: (flags != 0).then_some((0, 40)),
            enchants: vec![EnchantView {
                id: doll as u32,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut cases: Vec<InventorySlots> = vec![Default::default()];
        for doll in 0..INVENTORY_SLOT_COUNT {
            let mut inv: InventorySlots = Default::default();
            inv[doll] = Some(copy(doll, 0));
            cases.push(inv.clone());
            inv[doll] = Some(copy(doll, 0x10));
            cases.push(inv);
            for later in doll + 1..INVENTORY_SLOT_COUNT {
                let mut inv: InventorySlots = Default::default();
                inv[doll] = Some(copy(doll, 0));
                inv[later] = Some(copy(later, 0));
                cases.push(inv);
            }
        }
        let mut stand_in: InventorySlots = Default::default();
        stand_in[5] = Some(InvSlotView::default());
        stand_in[9] = Some(copy(9, 0));
        cases.push(stand_in);

        let s = UiScript::new().unwrap();
        for inv in &cases {
            s.model_mut().inventory_slots = inv.clone();
            let guard = s.model_mut();
            let model: &Model = &guard;
            for id in [0, ITEM, 200] {
                let want = walked(model, id);
                assert_eq!(worn_copy(model, id), want, "no view lent, id {id}: {inv:?}");
                let lent = lending(&mut TestView::default(), || {
                    (worn_copy(model, id), walked(model, id))
                });
                assert_eq!(lent.0, lent.1, "a view lent, id {id}: {inv:?}");
                assert_eq!(lent.0, want, "a view lent reads the snapshot, id {id}");
            }
        }

        let found = |dolls: &[usize]| {
            let mut inv: InventorySlots = Default::default();
            for &d in dolls {
                inv[d] = Some(copy(d, 0));
            }
            s.model_mut().inventory_slots = inv;
            let model = s.model_mut();
            worn_copy(&model, ITEM).map(|v| v.enchants[0].id)
        };
        assert_eq!(found(&[0]), None, "the ammo slot is not searched");
        assert_eq!(found(&[1]), Some(1), "the head");
        assert_eq!(
            found(&[19]),
            Some(19),
            "the tabard, the last doll id searched"
        );
        assert_eq!(found(&[20]), None, "an equipped bag is not searched");
        assert_eq!(found(&[13, 14]), Some(13), "the first copy");
        let mut stand_in: InventorySlots = Default::default();
        stand_in[5] = Some(InvSlotView::default());
        s.model_mut().inventory_slots = stand_in;
        assert_eq!(
            worn_copy(&s.model_mut(), 0),
            None,
            "an empty stand-in is no copy of id 0"
        );
    }

    /// Every verb whose template names no on-use spell reads the worn copy's use enchant through
    /// the one search (`0x5a86b0`, `0x707c60`): `GetItemSpell`, `ItemHasRange`, `IsItemInRange`,
    /// `IsHelpfulItem` and `IsHarmfulItem` answer by its spell while the copy is worn in doll id
    /// 13 or 19, and as for no spell with it carried in an equipped bag's slot (20) or not worn,
    /// with no view lent and, but for the range check's unit, with a view that holds no active
    /// player.
    #[test]
    fn the_use_enchant_callers_read_the_worn_copy() {
        use crate::script::live::{lending, TestView};
        use crate::script::{
            EnchantView, InvSlotView, InventorySlots, ItemTemplateView, SpellInfo, SpellInfoSource,
            SpellStatEffects,
        };

        const ITEM: u32 = 45_000;
        const ROCKET: u32 = 54_757;
        struct Rows;
        impl SpellInfoSource for Rows {
            fn spell_info(&self, spell_id: u32, _: bool) -> Option<SpellInfo> {
                (spell_id == ROCKET).then(|| SpellInfo {
                    name: "Rocket".into(),
                    rank: "Rank 1".into(),
                    ..Default::default()
                })
            }
            fn spell_has_range(&self, spell_id: u32, _: bool) -> bool {
                spell_id == ROCKET
            }
            fn spell_in_range(&self, spell_id: u32, _: bool, _: u64) -> Option<bool> {
                (spell_id == ROCKET).then_some(true)
            }
            fn spell_stat_effects(&self, spell_id: u32) -> Option<SpellStatEffects> {
                (spell_id == ROCKET).then(|| SpellStatEffects {
                    harmful: true,
                    ..Default::default()
                })
            }
        }
        let worn_in = |doll: Option<usize>| {
            let mut s = UiScript::new().unwrap();
            s.set_unit_guids(&UnitGuids {
                player: 1,
                ..Default::default()
            });
            s.set_spell_info_source(std::rc::Rc::new(Rows));
            s.set_item_template(
                ITEM,
                ItemTemplateView {
                    name: "Gloves".into(),
                    inventory_type: 10,
                    ..Default::default()
                },
            );
            let mut inv: InventorySlots = Default::default();
            if let Some(d) = doll {
                inv[d] = Some(InvSlotView {
                    item_id: ITEM,
                    enchants: vec![EnchantView {
                        id: 3_603,
                        use_spell: ROCKET,
                        ..Default::default()
                    }],
                    ..Default::default()
                });
            }
            s.set_inventory_slots(inv);
            s
        };
        let chunk = format!(
            "local function f(...) local t = {{}} for i = 1, select('#', ...) do \
               t[i] = tostring((select(i, ...))) end return table.concat(t, ',') end \
             return f(GetItemSpell({ITEM})) .. ' ' .. f(ItemHasRange({ITEM})) .. ' ' \
               .. f(IsHelpfulItem({ITEM})) .. ' ' .. f(IsHarmfulItem({ITEM}))"
        );
        let range = format!("return tostring(IsItemInRange({ITEM}, 'player'))");
        for (doll, want, near) in [
            (Some(13), "Rocket,Rank 1 1 nil 1", "1"),
            (Some(19), "Rocket,Rank 1 1 nil 1", "1"),
            (Some(20), "nil,nil nil nil nil", "nil"),
            (None, "nil,nil nil nil nil", "nil"),
        ] {
            let s = worn_in(doll);
            assert_eq!(
                s.eval::<String>(&chunk).unwrap(),
                want,
                "no view, doll {doll:?}"
            );
            assert_eq!(
                s.eval::<String>(&range).unwrap(),
                near,
                "range, doll {doll:?}"
            );
            let lent = lending(&mut TestView::default(), || {
                s.eval::<String>(&chunk).unwrap()
            });
            assert_eq!(lent, want, "a view lent, doll {doll:?}");
        }
    }

    /// `0x7545d0`: a zero link field is unread; the set ones must match.
    #[test]
    fn a_link_matches_on_its_set_fields() {
        let held = Held {
            bag: 0,
            slot: 1,
            item_id: 25,
            count: 1,
            name: "Worn Sword".into(),
            link: Some("|Hitem:25:7:0:0:0:0:3:9:80|h[Worn Sword]|h".into()),
            locked: false,
            broken: false,
        };
        let q = |link: &str| ItemQuery::Link(link_fields(link).unwrap());
        assert!(q("item:25").matches(&held));
        assert!(q("item:25:7:0:0:0:0:3").matches(&held));
        assert!(!q("item:25:8").matches(&held), "another enchant");
        assert!(!q("item:26").matches(&held), "another item");
        assert!(ItemQuery::Prefix("worn".into()).matches(&held));
        assert!(!ItemQuery::Name("worn".into()).matches(&held));
    }
}
