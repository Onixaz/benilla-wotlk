//! The item verbs that take an id, a name or a link and read the template or the player's items:
//! `GetItemCount` and its neighbours. A string resolves as the name table does (`0x709de0`): a
//! link's id, else an item the player holds by that name.

use mlua::{Lua, MultiValue, Table, Value};

use super::binding_abi::{bool_or_default, flag, ftol, IntCast};
use super::item_link::{item_hyperlink, reference_atoi, ItemLinkFields};
use super::item_search::{find_item, held_count, ItemQuery, CARRIED};
use super::item_stats::item_record;
use super::item_summary::StatSummary;
use super::model::Model;
use super::{ItemTemplateView, ModelCell};

/// `ITEM_FLAG_UNIQUE_EQUIPPED`, which `GetItemUniqueness` answers as `-1, 1`.
pub(super) const FLAG_UNIQUE_EQUIPPED: u32 = 0x80000;

/// The name table's read (`0x709de0`): the first `item:` id, else a held item's.
pub(super) fn item_id_by_name(model: &Model, text: &str) -> i64 {
    match text.find("item:") {
        Some(at) => reference_atoi(&text[at + 5..]),
        None => super::socket::item_id_by_name(model, text).map_or(0, i64::from),
    }
}

/// The argument these verbs share: a number is an id, a string goes through the name table, and
/// anything else is id 0. The number takes the binding's cast: `lua_tointeger` for all of them
/// (`0x51c319` `GetItemCount`, `0x510f4d` `GetItemFamily`, `0x517212` `IsHelpfulItem`,
/// `0x517555` `IsDressableItem`) but `GetItemUniqueness`, which calls `_ftol2` (`0x516f03`).
pub(super) fn item_arg(lua: &Lua, model: &Model, v: &Value, cast: IntCast) -> mlua::Result<u32> {
    // A number is its own `lua_tonumber` answer: only a string needs the VM's conversion, which
    // costs a stack round trip per call.
    let n = match v {
        Value::Integer(i) => Some(*i as f64),
        Value::Number(n) => Some(*n),
        Value::String(_) => lua.coerce_number(v.clone())?,
        _ => None,
    };
    if let Some(n) = n {
        return Ok(u32::try_from(cast.apply(n)).unwrap_or(0));
    }
    Ok(match v {
        Value::String(s) => {
            u32::try_from(item_id_by_name(model, &s.to_string_lossy())).unwrap_or(0)
        }
        _ => 0,
    })
}

/// The player's running cooldown of `spell` as item `id` uses it (`0x807980`), `(start, duration,
/// enabled)` in `GetTime` seconds.
pub(super) fn item_cooldown(model: &Model, spell: u32, id: u32) -> Option<(f64, f64, bool)> {
    let (anchor, ui_now) = (model.clock_wall.get(), model.now);
    super::read_live(|l| l.item_spell_cooldown(spell, id, anchor, ui_now))
        .flatten()?
        .map(super::clock::ms_triple)
}

/// A template by argument, read with no callback: a miss answers nothing and asks nothing
/// (`0x67ca5d`).
fn template_of(lua: &Lua, v: &Value, cast: IntCast) -> mlua::Result<Option<ItemTemplateView>> {
    let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
    let id = item_arg(lua, &model, v, cast)?;
    Ok(item_record(&model, id))
}

/// `GetItemStats`'s and `GetItemStatDelta`'s item: a link's template and fields (`0x6207a0`), read
/// with no callback, so a miss asks nothing.
fn link_summary(model: &Model, link: &str) -> Option<StatSummary> {
    let (id, fields) = ItemLinkFields::parse(link)?;
    item_record(model, id).map(|v| StatSummary::of(model, &v, &fields))
}

/// Fills `table`, or a new one, as `0x6085d0` does: the DPS, then every named stat.
fn push_stats(lua: &Lua, summary: &StatSummary, table: Option<Table>) -> mlua::Result<Value> {
    let t = match table {
        Some(t) => t,
        None => lua.create_table()?,
    };
    if let Some(dps) = summary.dps() {
        t.set("ITEM_MOD_DAMAGE_PER_SECOND_SHORT", f64::from(dps))?;
    }
    for (key, value) in summary.entries() {
        t.set(key, value)?;
    }
    Ok(Value::Table(t))
}

fn table_arg(v: Value, usage: &str) -> mlua::Result<Option<Table>> {
    match v {
        Value::Nil => Ok(None),
        Value::Table(t) => Ok(Some(t)),
        _ => Err(mlua::Error::runtime(usage.to_string())),
    }
}

fn string_arg(lua: &Lua, v: Value, usage: &str) -> mlua::Result<String> {
    lua.coerce_string(v)?
        .map(|s| s.to_string_lossy())
        .ok_or_else(|| mlua::Error::runtime(usage.to_string()))
}

/// What `GetItemCooldown` reads once its choice is made: the history of a spell, the record's
/// query for an uncached template, or nothing.
enum CooldownPick {
    Read(u32),
    Ask,
    Nothing,
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // IsUsableItem(item) (`0x51c450`): usable and short of power, 1 or nil each, read at the call;
    // a number is an id, a string goes through the name table, anything else is id 0.
    g.set(
        "IsUsableItem",
        lua.create_function(|lua, item: Value| {
            let id = {
                let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
                item_arg(lua, &model, &item, IntCast::ToInteger)?
            };
            let (usable, no_power) = super::read_live(|l| l.item_usable(id))
                .flatten()
                .unwrap_or_default();
            Ok((flag(usable), flag(no_power)))
        })?,
    )?;

    // GetItemCount(item[, includeBank[, includeCharges]]) (`0x51c2e0`): counted through our
    // player's own inventory at the call (`0x754d00`), the bank flag adding the bank and the
    // charges flag broken items, a charged item's charges and a reagent's uses, each the boolean
    // argument (`0x815500`, an absent one off, `0x51c2f1`, `0x51c2fd`). Without a live view, the
    // stacks the containers' view holds.
    g.set(
        "GetItemCount",
        lua.create_function(|lua, (item, bank, charges): (Value, Value, Value)| {
            let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
            let id = item_arg(lua, &model, &item, IntCast::ToInteger)?;
            let bank = bool_or_default(Some(&bank), false);
            let charges = bool_or_default(Some(&charges), false);
            let count = super::read_live(|l| l.item_count(id, bank, charges))
                .flatten()
                .unwrap_or_else(|| held_count(&model, id, bank, charges));
            Ok(i64::from(count))
        })?,
    )?;

    // IsCurrentItem(item) (`0x5110d0`): 1 when a pending cast of the player's was started by an
    // item of that entry (`0x805fc0`), else nil; id 0 is never current.
    g.set(
        "IsCurrentItem",
        lua.create_function(|lua, item: Value| {
            let id = {
                let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
                item_arg(lua, &model, &item, IntCast::ToInteger)?
            };
            Ok(flag(
                id != 0
                    && super::spell_info::with_spell_source(lua, |s| s.is_current_item(id))
                        == Some(true),
            ))
        })?,
    )?;

    // GetItemIcon(item) (`0x517020`): the art of the `Item.dbc` row's display, nothing with no row;
    // no template is read. Without a live view, the cached template's icon.
    g.set(
        "GetItemIcon",
        lua.create_function(|lua, item: Value| {
            let id = {
                let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
                item_arg(lua, &model, &item, IntCast::ToInteger)?
            };
            let icon = super::read_live(|l| l.item_dbc_icon(id))
                .flatten()
                .unwrap_or_else(|| {
                    let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
                    item_record(&model, id).and_then(|t| t.icon)
                });
            Ok(match icon {
                Some(icon) => MultiValue::from_vec(vec![Value::String(lua.create_string(icon)?)]),
                None => MultiValue::new(),
            })
        })?,
    )?;

    // GetItemFamily(item) (`0x510f20`): the template's bag family mask.
    g.set(
        "GetItemFamily",
        lua.create_function(|lua, item: Value| {
            Ok(match template_of(lua, &item, IntCast::ToInteger)? {
                Some(t) => MultiValue::from_vec(vec![Value::Integer(i64::from(t.bag_family))]),
                None => MultiValue::new(),
            })
        })?,
    )?;

    // GetItemUniqueness(item) (`0x516ed0`): -1, 1 for unique-equipped, else the limit category and
    // its quantity, else nothing. A non-number non-string raises.
    g.set(
        "GetItemUniqueness",
        lua.create_function(|lua, item: Value| {
            if !matches!(
                item,
                Value::String(_) | Value::Integer(_) | Value::Number(_)
            ) {
                return Err(mlua::Error::runtime(
                    "Usage: GetItemUniqueness(itemID|\"name\"|\"itemlink\")",
                ));
            }
            let Some(t) = template_of(lua, &item, IntCast::Ftol)? else {
                return Ok(MultiValue::new());
            };
            if t.flags & FLAG_UNIQUE_EQUIPPED != 0 {
                return Ok(MultiValue::from_vec(vec![
                    Value::Integer(-1),
                    Value::Integer(1),
                ]));
            }
            Ok(match &t.item_limit {
                Some(limit) => MultiValue::from_vec(vec![
                    Value::Integer(i64::from(limit.category)),
                    Value::Integer(i64::from(limit.quantity)),
                ]),
                None => MultiValue::new(),
            })
        })?,
    )?;

    // GetItemGem("name" | "link", index) (`0x51c150`): the gem in socket `index` of 1..3, by the
    // link's fields or the held item's, as name and link.
    g.set(
        "GetItemGem",
        lua.create_function(|lua, (item, index): (Value, Value)| {
            const USAGE: &str = "Usage: GetItemGem(\"name\"|\"itemlink\", index)";
            let index = match lua.coerce_number(index)? {
                Some(n) => ftol(n).wrapping_sub(1),
                None => return Err(mlua::Error::runtime(USAGE)),
            };
            let text = string_arg(lua, item, USAGE)?;
            let Some(i) = usize::try_from(index).ok().filter(|&i| i < 3) else {
                return Ok(MultiValue::new());
            };
            let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
            let enchant = if text.contains("item:") {
                ItemLinkFields::parse(&text).map_or(0, |(_, f)| f.gems[i])
            } else {
                find_item(&model, &ItemQuery::Name(text), 0)
                    .and_then(|h| h.link_fields())
                    .map_or(0, |f| f.gems[i])
            };
            let gem = u32::try_from(enchant).ok().map_or(0, |id| {
                super::item_stats::with_item_tables(|t| {
                    t.enchant_rows.get(&id).map_or(0, |r| r.gem_item)
                })
            });
            let level = crate::script::item_stats::player_level();
            // Read with no callback (`0x51c150`): an uncached gem asks nothing.
            let Some(t) = item_record(&model, gem) else {
                return Ok(MultiValue::new());
            };
            let link = item_hyperlink(gem, t.quality, &ItemLinkFields::default(), level, &t.name);
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&t.name)?),
                Value::String(lua.create_string(&link)?),
            ]))
        })?,
    )?;

    // GetItemCooldown(item) (`0x510fc0`) → start, duration, enable: the history read of the
    // template's first positive on-use spell (`0x809030`), keyed with the item, held or not; 0,
    // 0, 0 for a template whose only on-use spell is `-1` (`0x809074`). With no on-use spell, or
    // no template cached, a worn copy (`0x5a86b0`) is read by its own use spell (`0x8090c0`):
    // its use enchant's, or 0 with none or with no template (`0x707ca0`), which has no Spell row
    // and reads 0, 0, 1 (`0x8079bf`). Neither: 0, 0, 0, and the record's read (`0x809030`)
    // leaves a callback, so a miss asks. Without a live view, a carried stack's.
    g.set(
        "GetItemCooldown",
        lua.create_function(|lua, item: Value| {
            let now = super::clock::now(lua);
            let mut model = crate::script::model_mut_of(lua);
            let id = item_arg(lua, &model, &item, IntCast::ToInteger)?;
            // What the verb reads, chosen in one view: the template and the worn copy are read
            // through the view that the choice holds, so the whole choice builds one.
            let pick = super::read_live(|l| {
                if id == 0 {
                    return CooldownPick::Nothing;
                }
                // The template, read with no callback (`0x706b90`): one that names an on-use
                // spell (a block with trigger 0) searches no worn copy (`0x5a86c4`); its read
                // takes the first positive one, and none reads nothing. Both picks come off the
                // one record.
                let view = super::item_stats::item_record_in(&model, l, id);
                if let Some(view) = view
                    .as_ref()
                    .filter(|v| v.item_spells.iter().any(|s| s.trigger == 0))
                {
                    return match super::item_search::history_spell(&view.item_spells) {
                        Some(spell) => CooldownPick::Read(spell),
                        None => CooldownPick::Nothing,
                    };
                }
                // Else a worn copy is read by its own use spell (`0x8090c0`, `0x707c60`): the
                // first use enchant's, or 0, which the read answers cold for (`0x8079bf`).
                if let Some(worn) = super::item_search::worn_copy_in(&model, Some(l), id) {
                    let spell = view
                        .as_ref()
                        .and_then(|_| super::item_search::first_use_enchant(&worn.enchants))
                        .unwrap_or(0);
                    return CooldownPick::Read(spell);
                }
                if view.is_none() {
                    CooldownPick::Ask
                } else {
                    CooldownPick::Nothing
                }
            });
            if let Some(pick) = pick {
                return Ok(match pick {
                    CooldownPick::Read(spell) => match item_cooldown(&model, spell, id) {
                        Some((start, duration, enabled)) => (start, duration, i32::from(enabled)),
                        None => (0.0, 0.0, 1),
                    },
                    CooldownPick::Ask => {
                        super::item_stats::ask_item_record(&mut model, id);
                        (0.0, 0.0, 0)
                    }
                    CooldownPick::Nothing => (0.0, 0.0, 0),
                });
            }
            let held = (id != 0)
                .then(|| find_item(&model, &ItemQuery::Id(id), CARRIED))
                .flatten();
            let cooldown =
                held.and_then(|h| super::container::live_cooldown(&model, h.bag, h.slot));
            Ok(match cooldown {
                Some((start, duration, enabled)) if start + duration > now || !enabled => {
                    (start, duration, i32::from(enabled))
                }
                _ => (0.0, 0.0, 1),
            })
        })?,
    )?;

    // IsConsumableItem(item) (`0x5173e0`): ammo and thrown, or a use spell with a reagent or that
    // uses up a charge; 1 or nil, nil for an uncached id.
    g.set(
        "IsConsumableItem",
        lua.create_function(|lua, item: Value| {
            let Some(t) = template_of(lua, &item, IntCast::ToInteger)? else {
                return Ok(Value::Nil);
            };
            let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
            let source = model.spell_info.clone();
            let consumed = matches!(t.inventory_type, 24 | 25)
                || t.item_spells.iter().any(|s| {
                    s.trigger == 0
                        && s.spell != 0
                        && source
                            .as_ref()
                            .and_then(|src| src.spell_stat_effects(s.spell))
                            .is_some_and(|e| s.charges < 0 || e.has_reagents)
                });
            Ok(flag(consumed))
        })?,
    )?;

    // IsHelpfulItem(item) (`0x5171f0`), IsHarmfulItem(item) (`0x5172e0`): the use spell's intent, 1
    // or nil, a worn copy's use enchant standing in for a missing use spell.
    for (name, helpful) in [("IsHelpfulItem", true), ("IsHarmfulItem", false)] {
        g.set(
            name,
            lua.create_function(move |lua, item: Value| {
                let Some(t) = template_of(lua, &item, IntCast::ToInteger)? else {
                    return Ok(Value::Nil);
                };
                // The template's use spell, else the worn copy's use enchant (`0x5a86b0`,
                // `0x707c60`).
                let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
                let source = model.spell_info.clone();
                let spell = t
                    .item_spells
                    .iter()
                    .find(|s| s.trigger == 0 && s.spell != 0)
                    .map(|s| s.spell)
                    .or_else(|| {
                        let id = item_arg(lua, &model, &item, IntCast::ToInteger).ok()?;
                        super::item_search::enchant_use_spell(&model, id)
                    });
                let intent = spell.and_then(|s| source?.spell_stat_effects(s));
                Ok(flag(intent.is_some_and(|e| {
                    if helpful {
                        e.helpful
                    } else {
                        e.harmful
                    }
                })))
            })?,
        )?;
    }

    // IsEquippedItemType("type") (`0x51c740`): an `INVTYPE_` token or its text names an inventory
    // type; anything else an item class or subclass name, against the worn items.
    g.set(
        "IsEquippedItemType",
        lua.create_function(|lua, kind: Value| {
            let Some(kind) =
                super::binding_abi::optional_string(lua, &kind).filter(|k| !k.is_empty())
            else {
                return Err(mlua::Error::runtime("Usage: IsEquippedItemType(\"type\")"));
            };
            let wanted = kind.to_lowercase();
            let inventory_type = (1..29u32).find(|&i| {
                let token = super::item_stats::equip_loc_token(i);
                token.to_lowercase() == wanted
                    || crate::strings::global(lua, token)
                        .is_some_and(|t| t.to_lowercase() == wanted)
            });
            let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
            let names =
                |t: &Option<String>| t.as_deref().is_some_and(|n| n.to_lowercase() == wanted);
            let hit = (1..=19).any(|slot| {
                model
                    .inv_slot("player", slot)
                    .filter(|s| s.item_id != 0)
                    .and_then(|s| item_record(&model, s.item_id))
                    .is_some_and(|t| match inventory_type {
                        Some(i) => t.inventory_type == i,
                        None => names(&t.item_type) || names(&t.item_sub_type),
                    })
            });
            Ok(flag(hit))
        })?,
    )?;

    // GetItemStats("link"[, table]) (`0x608690`): the stat table, nothing for no item.
    g.set(
        "GetItemStats",
        lua.create_function(|lua, (link, table): (Value, Value)| {
            const USAGE: &str = "Usage: GetItemStats(itemLink[, statTable])";
            let link = string_arg(lua, link, USAGE)?;
            let table = table_arg(table, USAGE)?;
            let summary = link_summary(
                &lua.app_data_ref::<ModelCell>().expect("model app_data"),
                &link,
            );
            Ok(match summary {
                Some(s) => MultiValue::from_vec(vec![push_stats(lua, &s, table)?]),
                None => MultiValue::new(),
            })
        })?,
    )?;

    // GetItemStatDelta("link1", "link2"[, table]) (`0x608760`): the first's stats less the second's.
    g.set(
        "GetItemStatDelta",
        lua.create_function(|lua, (first, second, table): (Value, Value, Value)| {
            const USAGE: &str = "Usage: GetItemStatSummary(itemLink1, itemLink2[, statTable])";
            let first = string_arg(lua, first, USAGE)?;
            let second = string_arg(lua, second, USAGE)?;
            let table = table_arg(table, USAGE)?;
            let (a, b) = {
                let model = lua.app_data_ref::<ModelCell>().expect("model app_data");
                (link_summary(&model, &first), link_summary(&model, &second))
            };
            Ok(match (a, b) {
                (Some(a), Some(b)) => {
                    MultiValue::from_vec(vec![push_stats(lua, &StatSummary::delta(&a, &b), table)?])
                }
                _ => MultiValue::new(),
            })
        })?,
    )?;

    // A registered no-op in the reference (`0x8e5250`).
    g.set(
        "GetExtendedItemInfo",
        lua.create_function(|_, ()| Ok(MultiValue::new()))?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::{ItemTemplateView, UiScript};

    fn with_item(view: ItemTemplateView) -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_item_template(7000, view);
        s
    }

    /// Every verb that reads the shared item argument answers a number as it answers the same
    /// number written as a string, which goes through the VM's own conversion (`lua_tonumber`) as
    /// every number did before the number was taken as it is.
    #[test]
    fn every_item_verb_reads_a_number_as_its_string() {
        let mut s = with_item(ItemTemplateView {
            name: "Loop".into(),
            bag_family: 8,
            inventory_type: 5,
            icon: Some("Interface\\Icons\\X".into()),
            item_limit: Some(crate::script::ItemLimitView {
                category: 12,
                quantity: 3,
                ..Default::default()
            }),
            ..Default::default()
        });
        let mut bag = crate::script::ContainerState {
            num_slots: 16,
            ..Default::default()
        };
        bag.slots.insert(
            1,
            crate::script::ContainerSlot {
                item_id: 7000,
                count: 3,
                ..Default::default()
            },
        );
        s.set_container(0, Some(bag));
        assert_eq!(s.eval::<i64>("return GetItemCount(7000)").unwrap(), 3);
        assert_eq!(s.eval::<i64>("return GetItemFamily(7000)").unwrap(), 8);
        s.run(
            r#"
            local function answers(...)
                local t = {}
                for i = 1, select('#', ...) do t[i] = tostring((select(i, ...))) end
                return select('#', ...) .. ': ' .. table.concat(t, ' ')
            end
            local verbs = {
                'IsUsableItem', 'GetItemCount', 'IsCurrentItem', 'GetItemIcon', 'GetItemFamily',
                'GetItemUniqueness', 'GetItemCooldown', 'IsConsumableItem', 'IsHelpfulItem',
                'IsHarmfulItem', 'IsDressableItem',
            }
            local xs = {
                7000, 7000.4, 7000.5, 6999.5, 6999.6, 7001, 0, -1, 2^31, -2^31, 2^32 + 7000,
                -2^32 + 7000,
            }
            for _, verb in ipairs(verbs) do
                local f = _G[verb]
                for _, x in ipairs(xs) do
                    local n, str = answers(pcall(f, x)), answers(pcall(f, tostring(x)))
                    assert(n == str, verb .. '(' .. tostring(x) .. '): ' .. n .. ' vs ' .. str)
                end
            end
            "#,
        )
        .unwrap();
    }

    #[test]
    fn the_template_verbs_read_by_id_and_link_and_ask_nothing_on_a_miss() {
        let mut s = with_item(ItemTemplateView {
            name: "Loop".into(),
            bag_family: 8,
            icon: Some("Interface\\Icons\\X".into()),
            item_limit: Some(crate::script::ItemLimitView {
                category: 12,
                quantity: 3,
                ..Default::default()
            }),
            ..Default::default()
        });
        assert_eq!(s.eval::<i64>("return GetItemFamily(7000)").unwrap(), 8);
        // `lua_tointeger` (`0x510f4d`) rounds half to even: 6999.5 and 7000.4 are 7000, 7000.5
        // is 7000 too, where a truncating cast reads 6999 for the first.
        for id in ["6999.5", "7000.4", "7000.5"] {
            assert_eq!(
                s.eval::<i64>(&format!("return GetItemFamily({id})"))
                    .unwrap(),
                8,
                "{id}"
            );
        }
        assert!(s
            .eval::<mlua::Value>("return GetItemFamily(7001.5)")
            .unwrap()
            .is_nil());
        assert_eq!(
            s.eval::<i64>(
                r#"return GetItemFamily("|cffffffff|Hitem:7000:0:0:0:0:0:0:0:80|h[Loop]|h|r")"#
            )
            .unwrap(),
            8
        );
        assert_eq!(
            s.eval::<String>("return GetItemIcon(7000)").unwrap(),
            "Interface\\Icons\\X"
        );
        assert_eq!(
            s.eval::<(i64, i64)>("return GetItemUniqueness(7000)")
                .unwrap(),
            (12, 3)
        );
        assert!(s.eval::<bool>("return GetItemIcon(7001) == nil").unwrap());
        assert!(s.take_item_stat_asks().is_empty(), "no template is read");
        // The other verbs read with no callback (`0x67ca5d`): a miss answers nothing and asks
        // nothing.
        for verb in [
            "GetItemFamily(7001)",
            "GetItemUniqueness(7001)",
            "IsConsumableItem(7001)",
            "IsHelpfulItem(7001)",
            "IsHarmfulItem(7001)",
            "GetItemStats('item:7001')",
            "GetItemStatDelta('item:7001', 'item:7000')",
        ] {
            assert!(
                s.eval::<bool>(&format!("return {verb} == nil")).unwrap(),
                "{verb}"
            );
            assert!(s.take_item_stat_asks().is_empty(), "{verb} asks nothing");
        }
    }

    #[test]
    fn a_unique_equipped_flag_answers_before_the_limit_category() {
        let s = with_item(ItemTemplateView {
            flags: super::FLAG_UNIQUE_EQUIPPED,
            item_limit: Some(crate::script::ItemLimitView {
                category: 12,
                quantity: 3,
                ..Default::default()
            }),
            ..Default::default()
        });
        assert_eq!(
            s.eval::<(i64, i64)>("return GetItemUniqueness(7000)")
                .unwrap(),
            (-1, 1)
        );
    }

    #[test]
    fn stats_fill_a_passed_table_and_a_delta_subtracts() {
        let mut s = with_item(ItemTemplateView {
            stats: vec![(3, 10)],
            ..Default::default()
        });
        s.set_item_template(
            7001,
            ItemTemplateView {
                stats: vec![(3, 4), (7, 2)],
                ..Default::default()
            },
        );
        s.run(
            r#"
            t = {keep = 1}
            GetItemStats("item:7000", t)
            d = GetItemStatDelta("item:7000", "item:7001")
            "#,
        )
        .unwrap();
        assert_eq!(
            s.eval::<i64>("return t.ITEM_MOD_AGILITY_SHORT").unwrap(),
            10
        );
        assert_eq!(s.eval::<i64>("return t.keep").unwrap(), 1);
        assert_eq!(s.eval::<i64>("return d.ITEM_MOD_AGILITY_SHORT").unwrap(), 6);
        assert_eq!(
            s.eval::<i64>("return d.ITEM_MOD_STAMINA_SHORT").unwrap(),
            -2
        );
        assert!(s
            .eval::<bool>(r#"return GetItemStats("item:7002") == nil"#)
            .unwrap());
    }
}
