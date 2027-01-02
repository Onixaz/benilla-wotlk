//! The engine item-tooltip renderer: every item hover renders through one line law, as the
//! reference's `Set*Item` bindings share one builder (`0x6277f0`). A template in flight shows
//! `RETRIEVING_ITEM_INFO` and repaints on arrival ([`wait`]). The methods register into the
//! GameTooltip kind table beside the widget verbs ([`super::tooltip`]). Every family's order, gate
//! and colour is the reference's, and every sentence is a key resolved off the player's own
//! `GlobalStrings.lua` at render time. Red (`0xffff2020`) marks unmet requirements, LOCKED, broken
//! durability and "Already known"; the name never recolors.
//!
//! Stock FrameXML seats the shopping plates (`MerchantFrame.xml:63-80`,
//! `Blizzard_AuctionUI.lua:1078`), and the hover compare runs from `OnTooltipSetItem`
//! (`GameTooltip.xml`, `ItemRef.xml`), which every builder fires before its show.

use crate::script::binding_abi::NumArg;
use mlua::{Lua, MultiValue, Table, Value};

use super::item_link::{item_hyperlink, reference_atoi, ItemLinkFields};
use super::item_stats::{ask_item_record, item_record, item_tooltip_record, wait_item_record};
use super::item_summary::StatSummary;
use super::object::frame_handle_of;
use super::tooltip::{
    append_line, clear_content, fire_cleared, hide_tooltip, show_or_hide_empty, tip_mut,
};
use super::{ItemRecordWait, ItemTemplateView};

mod names;
mod render;
mod restrictions;
mod set_count;
mod socket_tips;
mod sockets;
mod wait;

#[cfg(test)]
pub(super) use render::bind_key;
pub(super) use render::Sell;
use render::{render_view, BuilderFlags, ChargeSource, Durability, Requester};
use wait::{creator_name, note_item_miss, retrieving};
pub(crate) use wait::{note_name_miss, wrap_setters, ItemRender, ItemWait};

/// The body both compare bindings run: walk the slots the reference's mask table gives the
/// `InventoryType`, skipping empty ones uncounted and ones whose worn item's class differs, until
/// `left` matches have passed; then run `SetInventoryItem` there with the header latch armed, as
/// the reference calls the item builder with p4 = 0, p5 = 1. The number 1, or nil on a miss, which
/// leaves the tooltip untouched.
fn compare_against_worn(
    lua: &Lua,
    this: &Table,
    h: crate::widget::FrameHandle,
    offered: &ItemTemplateView,
    mut left: f64,
) -> mlua::Result<Value> {
    let found = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let mut hit = None;
        for &slot in equip_slots_for(offered.inventory_type) {
            let Some(worn) = model
                .inv_slot("player", slot as usize)
                .filter(|s| s.item_id != 0)
            else {
                continue; // an empty slot is not counted
            };
            let same_class =
                item_record(&model, worn.item_id).is_some_and(|w| w.class == offered.class);
            if !same_class {
                continue;
            }
            if left <= 0.0 {
                hit = Some(slot as usize);
                break;
            }
            left -= 1.0;
        }
        hit
    };
    let Some(slot) = found else {
        return Ok(Value::Nil);
    };
    {
        let mut model = crate::script::model_mut_of(lua);
        if let Ok(t) = super::tooltip::tip_mut(&mut model, h) {
            t.equipped_header_armed = true;
        }
    }
    this.get::<mlua::Function>("SetInventoryItem")?
        .call::<mlua::MultiValue>((this.clone(), "player", slot))?;
    Ok(Value::Integer(1))
}

/// The cached template; a miss records the ask and the running setter's wait. The running setter's
/// tooltip records the item either way, as `GetItem` reads it.
fn view_of(lua: &Lua, item_id: u32) -> Option<ItemTemplateView> {
    let mut model = crate::script::model_mut_of(lua);
    if let Some(h) = model.item_render.as_ref().map(wait::ItemRender::tooltip) {
        if let Ok(t) = super::tooltip::tip_mut(&mut model, h) {
            t.item_id = item_id;
        }
    }
    let v = item_tooltip_record(lua, &model, item_id);
    if v.is_none() && item_id != 0 {
        if let Some(h) = model.item_render.as_ref().map(wait::ItemRender::tooltip) {
            wait_item_record(&mut model, item_id, ItemRecordWait::Tooltip(h));
        }
        ask_item_record(&mut model, item_id);
        note_item_miss(&mut model, item_id);
    }
    v
}

/// A link block's enchant lines: the enchant and gems in their slots, then the roll's five in
/// slots 7..11, as the reference copies a block source's row.
fn link_enchants(f: &ItemLinkFields) -> Vec<crate::script::EnchantView> {
    crate::script::item_stats::with_item_tables(|t| link_enchants_in(t, f))
}

fn link_enchants_in(
    model: &crate::script::ItemTables,
    f: &ItemLinkFields,
) -> Vec<crate::script::EnchantView> {
    let line = |slot: u8, id: i32| {
        let row = model.enchant_rows.get(&id.unsigned_abs())?;
        let mut e = row.line.clone()?;
        e.slot = slot;
        e.negative = id < 0;
        Some(e)
    };
    let mut out: Vec<_> = f
        .enchant_slots()
        .into_iter()
        .filter(|&(_, id)| id != 0)
        .filter_map(|(slot, id)| line(slot, id))
        .collect();
    match f.random_property {
        1.. => {
            if let Some(row) = model.random_properties.get(&(f.random_property as u32)) {
                out.extend(row.enchants.iter().cloned());
            }
        }
        0 => {}
        _ => {
            if let Some(row) = model.random_suffixes.get(&f.random_property.unsigned_abs()) {
                for (i, &id) in row.enchants.iter().enumerate() {
                    out.extend(line(7 + i as u8, id as i32));
                }
            }
        }
    }
    out
}

/// A block source's instance (p6=1): its name and what its link names, no placeholder line.
fn block_instance(name: Option<String>, link: Option<&str>) -> render::ItemInstance {
    let link = link
        .and_then(ItemLinkFields::parse)
        .map_or_else(Default::default, |(_, f)| f);
    render::ItemInstance {
        name,
        enchants: link_enchants(&link),
        link,
        ..Default::default()
    }
}

/// `OnTooltipSetItem` once the lines are built, before the show (`0x62d890`, `0x623760`).
pub(super) fn fire_set_item(lua: &Lua, this: &Table) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    let id = crate::script::model_mut_of(lua).frame_id(h);
    if let Err(e) = super::event::fire_widget_handler(lua, id, "OnTooltipSetItem", Vec::new()) {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
    Ok(())
}

fn link_name(link: &str) -> Option<&str> {
    let start = link.find('[')? + 1;
    let end = link[start..].find(']')? + start;
    Some(&link[start..end])
}

/// Fire `OnTooltipAddMoney(cost, maxcost)`, maxcost nil when absent (`0x61a0d0`): the engine
/// computes, FrameXML's `SetTooltipMoney` draws.
fn fire_add_money(lua: &Lua, h: crate::widget::FrameHandle, cost: u64, max: Option<u64>) {
    let id = {
        let mut model = crate::script::model_mut_of(lua);
        model.frame_id(h)
    };
    let max = max.map_or(Value::Nil, |m| Value::Number(m as f64));
    if let Err(e) = super::event::fire_widget_handler(
        lua,
        id,
        "OnTooltipAddMoney",
        vec![Value::Number(cost as f64), max],
    ) {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
}

/// The id-keyed render; on a miss, the ask and the retrieving line. The engine's own item hovers
/// reach it from Rust (the action bar's, `SetTrainerService`, `SetTradeSkillItem`).
pub(super) fn render_by_id(lua: &Lua, this: &Table, item_id: u32, sell: Sell) -> mlua::Result<()> {
    let flags = BuilderFlags {
        sell,
        ..Default::default()
    };
    render_item(lua, this, item_id, flags, None)
}

/// An action slot's item (`0x631000`): the found copy's price and charges, and `cooldown_ms` left of
/// its cooldown, 0 for none. A `macro_item` (`0x630eb8`) counts the charges of every copy.
pub(super) fn render_action_item(
    lua: &Lua,
    this: &Table,
    item_id: u32,
    cooldown_ms: u32,
    macro_item: bool,
) -> mlua::Result<()> {
    let (sell, copy, durability) = carried_sell(lua, item_id);
    let flags = BuilderFlags {
        sell,
        cooldown_ms,
        durability: durability.map_or_else(Default::default, |(c, m)| Durability::Object(c, m)),
        charges: match copy {
            Some(_) if macro_item => ChargeSource::Carried(item_id),
            Some(guid) => ChargeSource::Left(guid),
            None => ChargeSource::Object,
        },
        ..Default::default()
    };
    render_item(lua, this, item_id, flags, None)
}

/// Clear, build `item_id` from its template and `inst`, or the retrieving line, then show.
fn render_item(
    lua: &Lua,
    this: &Table,
    item_id: u32,
    flags: BuilderFlags,
    inst: Option<&render::ItemInstance>,
) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    {
        let mut model = crate::script::model_mut_of(lua);
        clear_content(&mut model, h);
    }
    fire_cleared(lua, h);
    match view_of(lua, item_id) {
        Some(v) => render_view(lua, this, &v, flags, inst)?,
        None => retrieving(lua, this)?,
    }
    show_or_hide_empty(lua, h);
    Ok(())
}

/// A held item object's instance: its link, live fields and enchants. `openable` is the
/// reference's p6 = 0.
fn slot_instance(s: &super::ContainerSlot, openable: bool) -> render::ItemInstance {
    render::ItemInstance {
        // The link's name: the reference builds both with its name builder.
        name: s.link.as_deref().and_then(link_name).map(str::to_string),
        link: s
            .link
            .as_deref()
            .and_then(ItemLinkFields::parse)
            .map_or_else(Default::default, |(_, f)| f),
        durability: s.durability,
        creator: s.creator.clone(),
        has_text: s.readable,
        flags: s.flags,
        already_bound: s.already_bound,
        petition: s.petition.clone(),
        enchants: s.enchants.clone(),
        openable_source: openable,
        duration_ms: s.duration_ms,
        guid: s.guid,
        is_object: true,
        ..Default::default()
    }
}

/// A token's tooltip: the held object with the player as requester (`0x630789`), else the id with
/// a zero one (`0x630750`); `price_held` prices the held stack, as `SetBackpackToken` (`0x63097d`).
pub(super) fn render_token(
    lua: &Lua,
    this: &Table,
    item_id: u32,
    price_held: bool,
) -> mlua::Result<()> {
    let held = {
        let model = crate::script::model_mut_of(lua);
        crate::script::container::live_bag(&model, -4).and_then(|c| {
            (1..=c.num_slots)
                .filter_map(|i| c.slots.get(&i))
                .find(|s| s.item_id == item_id)
                .cloned()
        })
    };
    match held {
        Some(s) => {
            let flags = BuilderFlags {
                sell: if price_held {
                    Sell::Object {
                        stack: s.count.max(1),
                        repair_cost: 0,
                        worn: false,
                    }
                } else {
                    Sell::Skip
                },
                ..Default::default()
            };
            render_item(lua, this, item_id, flags, Some(&slot_instance(&s, true)))
        }
        None => {
            let flags = BuilderFlags {
                requester: Requester::Zero,
                ..Default::default()
            };
            render_item(lua, this, item_id, flags, None)
        }
    }
}

/// A dungeon finder reward by entry, its count as the link-info stack, with a zero requester
/// (`0x630b6b`, `0x630c58`).
fn render_reward(lua: &Lua, this: &Table, item_id: u32, count: u32) -> mlua::Result<()> {
    let flags = BuilderFlags {
        sell: Sell::Block {
            stack: count,
            max: None,
        },
        requester: Requester::Zero,
        ..Default::default()
    };
    render_item(lua, this, item_id, flags, None)
}

/// An action-bar item's money source: the copy `SetAction` (`0x631000`) finds through the
/// reference's item-of-type lookup: a worn copy of equipment, else the first carried stack, else
/// the template.
fn carried_sell(lua: &Lua, item_id: u32) -> (Sell, Option<u64>, Option<(u32, u32)>) {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let equippable = item_record(&model, item_id).is_some_and(|t| t.inventory_type != 0);
    if equippable {
        for slot in 1..=19 {
            if let Some(s) = model
                .inv_slot("player", slot)
                .filter(|s| s.item_id == item_id)
            {
                let sell = Sell::Object {
                    stack: s.count,
                    repair_cost: model.inv_repair_cost(slot),
                    worn: true,
                };
                return (sell, Some(s.guid), s.durability);
            }
        }
    }
    for bag in 0..=4 {
        let Some(c) = crate::script::container::live_bag(&model, bag) else {
            continue;
        };
        for slot in 1..=c.num_slots {
            if let Some(s) = c.slots.get(&slot).filter(|s| s.item_id == item_id) {
                let sell = Sell::Object {
                    stack: s.count.max(1),
                    repair_cost: crate::script::merchant::repair_cost(
                        &model,
                        crate::script::RepairAt::Bag(bag, slot),
                    ),
                    worn: false,
                };
                return (sell, Some(s.guid), s.durability);
            }
        }
    }
    (Sell::ONE, None, None)
}

fn set_quest_item_view(
    lua: &Lua,
    this: &Table,
    it: crate::script::quest::QuestItemView,
    requester: Requester,
) -> mlua::Result<()> {
    // The count as the link-info stack (`0x62e670`, `0x62e790`).
    let flags = BuilderFlags {
        sell: Sell::Block {
            stack: it.count,
            max: None,
        },
        requester,
        ..Default::default()
    };
    render_item(lua, this, it.item_id, flags, None)
}

/// An InventoryType's compare candidate slots, as `GetInventorySlotInfo` ids: the reference's mask
/// table, indexed by `InventoryType`.
fn equip_slots_for(inventory_type: u32) -> &'static [u32] {
    match inventory_type {
        1 => &[1],             // head
        2 => &[2],             // neck
        3 => &[3],             // shoulder
        4 => &[4],             // shirt
        5 | 20 => &[5],        // chest / robe
        6 => &[6],             // waist
        7 => &[7],             // legs
        8 => &[8],             // feet
        9 => &[9],             // wrist
        10 => &[10],           // hands
        11 => &[11, 12],       // finger
        12 => &[13, 14],       // trinket
        16 => &[15],           // back
        19 => &[19],           // tabard
        13 => &[16, 17],       // one-hand
        21 => &[16],           // main hand
        14 | 22 | 23 => &[17], // shield / off-hand weapon / held
        // Two-hand: main hand only, though a two-hander displaces both: the reference's mask is
        // `0x8000`, bit 15.
        17 => &[16],
        15 | 25 | 26 | 28 => &[18], // bow / thrown / wand-gun / relic
        _ => &[],
    }
}

/// The reference's compare-item pick (`0x631850`): the worn item a shopping tooltip shows beside
/// `offered`, as a `GetInventorySlotInfo` id. A one-hander or two-hander against two worn weapons
/// answers the off hand first; any other item walks its slots, `offset` counting the worn
/// candidates.
fn compare_slot(
    model: &crate::script::Model,
    offered: &ItemTemplateView,
    offset: i64,
) -> Option<u32> {
    const MAIN_HAND: u32 = 16;
    const OFF_HAND: u32 = 17;
    let slots = equip_slots_for(offered.inventory_type);
    let worn = |slot: u32| {
        model
            .inv_slot("player", slot as usize)
            .filter(|s| s.item_id != 0)
            .map(|s| s.item_id)
    };
    let (main, off) = (slots.contains(&MAIN_HAND), slots.contains(&OFF_HAND));
    if !main && !off {
        let offset = usize::try_from(offset).ok()?;
        return slots
            .iter()
            .copied()
            .filter(|&s| worn(s).is_some())
            .nth(offset);
    }
    if (main && off) || offered.inventory_type == 17 {
        return match (worn(MAIN_HAND), worn(OFF_HAND)) {
            (Some(_), Some(_)) => Some(if offset != 0 { MAIN_HAND } else { OFF_HAND }),
            _ if offset != 0 => None,
            (Some(_), None) => Some(MAIN_HAND),
            (None, Some(_)) => Some(OFF_HAND),
            (None, None) => None,
        };
    }
    if offset != 0 {
        return None;
    }
    if main {
        return worn(MAIN_HAND).map(|_| MAIN_HAND);
    }
    // An off-hand item against an empty off hand meets a worn two-hander.
    worn(OFF_HAND).map(|_| OFF_HAND).or_else(|| {
        worn(MAIN_HAND)
            .filter(|&id| item_record(model, id).is_some_and(|t| t.inventory_type == 17))
            .map(|_| MAIN_HAND)
    })
}

/// The frame's name, `<unnamed>` without one.
fn frame_name(lua: &Lua, h: crate::widget::FrameHandle) -> String {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    model
        .arena
        .frame(h)
        .and_then(|f| f.name.clone())
        .unwrap_or_else(|| "<unnamed>".into())
}

/// The integer after `key` in `link`.
fn field_after(link: &str, key: &str) -> Option<i64> {
    link.find(key)
        .map(|at| reference_atoi(&link[at + key.len()..]))
}

/// Whether the tooltip shows and `held` reads `id`: the reference's toggle, which a waiting
/// setter's second run does not read.
fn toggles(
    lua: &Lua,
    h: crate::widget::FrameHandle,
    id: i64,
    held: fn(&crate::widget::TooltipState) -> i64,
) -> bool {
    let mut model = crate::script::model_mut_of(lua);
    if model.item_setter_again {
        return false;
    }
    let shown = model.arena.frame(h).is_some_and(|f| f.shown);
    shown && tip_mut(&mut model, h).is_ok_and(|t| held(t) == id)
}

fn set_hyperlink(
    lua: &Lua,
    this: &Table,
    h: crate::widget::FrameHandle,
    link: &str,
) -> mlua::Result<()> {
    if let Some(id) = field_after(link, "item:") {
        if toggles(lua, h, id, |t| i64::from(t.item_id)) {
            hide_tooltip(lua, h);
        } else if id > 0 {
            set_item_link(lua, this, h, link)?;
        }
        return Ok(());
    }
    if let Some(spell) = field_after(link, "enchant:") {
        if toggles(lua, h, spell, |t| i64::from(t.spell_id)) {
            hide_tooltip(lua, h);
            return Ok(());
        }
        // A recipe: the spell has to be a trade skill's (attribute 0x20).
        let source = crate::script::model_mut_of(lua).spell_info.clone();
        let Ok(spell) = u32::try_from(spell) else {
            return Ok(());
        };
        let trade = source
            .map(|s| s.spell_stat_effects(spell))
            .is_none_or(|e| e.is_some_and(|e| e.attributes & 0x20 != 0));
        if trade {
            let name = link_name(link).map(str::to_string);
            super::tooltip_spell::set_spell_by_id(
                lua,
                this,
                spell,
                name,
                Default::default(),
                None,
            )?;
        }
        return Ok(());
    }
    if link.contains("dance:") {
        return Ok(());
    }
    if let Some(spell) = field_after(link, "spell:") {
        if toggles(lua, h, spell, |t| i64::from(t.spell_id)) {
            hide_tooltip(lua, h);
        } else if let Ok(spell) = u32::try_from(spell) {
            set_spell_link(lua, this, spell)?;
        }
        return Ok(());
    }
    if let Some(at) = link.find("unit:") {
        return super::tooltip_unit::set_unit_link(lua, this, h, &link[at + 5..]);
    }
    if let Some(quest) = field_after(link, "quest:") {
        if toggles(lua, h, quest, |t| i64::from(t.quest_id)) {
            hide_tooltip(lua, h);
        } else {
            super::tooltip_quest::set_quest(lua, this, quest as u32)?;
        }
        return Ok(());
    }
    if let Some(at) = link.find("talent:") {
        let rest = &link[at + 7..];
        let id = reference_atoi(rest);
        let rank = rest
            .find(':')
            .map_or(-1, |c| reference_atoi(&rest[c + 1..]));
        return super::talent::set_talent_link(lua, this, id as u32, rank as i32);
    }
    // `trade:` (`0x62dddd`-`0x62de03`): everything after `"trade:"` goes straight to the
    // tradeskill link setter (`0x5de300`); no tooltip is built.
    if let Some(at) = link.find("trade:") {
        crate::script::calls::make(
            lua,
            crate::script::ScriptCall::SetTradeSkillLink(link[at + 6..].to_string()),
        );
        return Ok(());
    }
    if super::achievement::set_achievement_link(lua, this, link)? {
        return Ok(());
    }
    if super::glyph::set_glyph_link(lua, this, link)? {
        return Ok(());
    }
    Err(mlua::Error::runtime(format!(
        "{}:SetHyperlink(): Unknown link type",
        frame_name(lua, h)
    )))
}

/// A spell link's tooltip: any `Spell.dbc` row, full and without a rank.
fn set_spell_link(lua: &Lua, this: &Table, spell: u32) -> mlua::Result<()> {
    super::tooltip_spell::set_spell_by_id(lua, this, spell, None, Default::default(), None)
}

/// The link block's build (`0x62dae0`): the fields into the block, the name rebuilt from the
/// template and the roll, and a stack of 1, as the link carries no count.
fn set_item_link(
    lua: &Lua,
    this: &Table,
    h: crate::widget::FrameHandle,
    link: &str,
) -> mlua::Result<()> {
    let Some((id, fields)) = ItemLinkFields::parse(link) else {
        return Ok(());
    };
    {
        let mut model = crate::script::model_mut_of(lua);
        clear_content(&mut model, h);
    }
    fire_cleared(lua, h);
    // A zero requester (`0x62dbbc`).
    let flags = BuilderFlags {
        sell: Sell::ONE,
        requester: Requester::Zero,
        charges: ChargeSource::Hidden,
        ..Default::default()
    };
    match view_of(lua, id) {
        Some(v) => {
            let name = crate::script::item_stats::rolled_name(lua, &v.name, fields.random_property);
            // The link block rides to the builder, so a scaling item shows the link's level.
            let inst = render::ItemInstance {
                name: Some(name),
                enchants: link_enchants(&fields),
                link: fields,
                link_level: fields.level,
                ..Default::default()
            };
            render_view(lua, this, &v, flags, Some(&inst))?;
        }
        None => retrieving(lua, this)?,
    }
    show_or_hide_empty(lua, h);
    Ok(())
}

/// The stat change the compare tooltip appends (`0x631590`, `0x62d930`): the main tooltip's item
/// less the worn item shown here, under `ITEM_DELTA_DESCRIPTION`.
fn add_compare_delta(
    lua: &Lua,
    this: &Table,
    h: crate::widget::FrameHandle,
    main: &Table,
) -> mlua::Result<()> {
    let Ok(main) = frame_handle_of(lua, main) else {
        return Ok(());
    };
    let delta = {
        let mut model = crate::script::model_mut_of(lua);
        // Each side's summary at the level its tooltip showed (`0x630c70`).
        let shown = |t: &crate::widget::TooltipState| (t.item_id, t.item_link, t.item_shown_level);
        let Ok((a_id, a_fields, a_level)) = tip_mut(&mut model, main).map(|t| shown(t)) else {
            return Ok(());
        };
        let Ok((b_id, b_fields, b_level)) = tip_mut(&mut model, h).map(|t| shown(t)) else {
            return Ok(());
        };
        match (item_record(&model, a_id), item_record(&model, b_id)) {
            (Some(a), Some(b)) => Some(StatSummary::delta(
                &StatSummary::of_at(&model, &a, &a_fields, a_level),
                &StatSummary::of_at(&model, &b, &b_fields, b_level),
            )),
            _ => None,
        }
    };
    let Some(delta) = delta else {
        return Ok(());
    };
    let get = |k: &str| crate::strings::global(lua, k);
    let lines = delta.delta_lines(&get);
    if lines.is_empty() {
        return Ok(());
    }
    append_line(lua, this, (" ".into(), names::WHITE), None, false)?;
    if let Some(text) = get("ITEM_DELTA_DESCRIPTION") {
        append_line(lua, this, (text, names::WHITE), None, true)?;
    }
    for line in lines {
        append_line(lua, this, (line, names::GOLD), None, false)?;
    }
    show_or_hide_empty(lua, h);
    Ok(())
}

/// Register the item content channels into the GameTooltip kind method table.
pub(super) fn install_methods(lua: &Lua, m: &Table) -> mlua::Result<()> {
    socket_tips::install(lua, m)?;
    // GameTooltip:GetItem() (`0x61ef10`): the shown item's name and link, nothing without one. A
    // template in flight answers an empty name.
    m.set(
        "GetItem",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let shown = {
                let mut model = crate::script::model_mut_of(lua);
                let (id, fields) = tip_mut(&mut model, h)
                    .map_or((0, ItemLinkFields::default()), |t| (t.item_id, t.item_link));
                (id != 0).then(|| {
                    let view = item_record(&model, id);
                    let name = view.as_ref().map_or_else(String::new, |v| {
                        crate::script::item_stats::rolled_name(lua, &v.name, fields.random_property)
                    });
                    let quality = view.map_or(1, |v| v.quality);
                    (
                        id,
                        name,
                        quality,
                        fields,
                        crate::script::item_stats::player_level(),
                    )
                })
            };
            let Some((id, name, quality, fields, level)) = shown else {
                return Ok(MultiValue::new());
            };
            let link = item_hyperlink(id, quality, &fields, level, &name);
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&name)?),
                Value::String(lua.create_string(&link)?),
            ]))
        })?,
    )?;

    // GameTooltip:IsEquippedItem() (`0x61f1f0`): 1 when the shown item object is worn, else nil.
    m.set(
        "IsEquippedItem",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let mut model = crate::script::model_mut_of(lua);
            let guid = tip_mut(&mut model, h).map_or(0, |t| t.item_guid);
            let worn = guid != 0
                && (1..=19).any(|slot| {
                    model
                        .inv_slot("player", slot)
                        .is_some_and(|s| s.guid == guid)
                });
            Ok(super::binding_abi::flag(worn))
        })?,
    )?;

    // GameTooltip:SetHyperlinkCompareItem("hyperlink" [, offset, shiftButton, mainTooltip])
    // (`0x631b60`): the worn item the link's item is compared against, under "Currently
    // Equipped", with the stat change against `mainTooltip`'s item; the number 1, or nil with the
    // tooltip untouched. Offset 3 is the heirloom arm (`0x6318be`): a scaling item, with a vendor
    // open and shift up, shows itself at its lowest level, with no header and no delta.
    m.set(
        "SetHyperlinkCompareItem",
        lua.create_function(
            |lua, (this, link, offset, shift, main): (Table, Value, Value, Value, Value)| {
                let h = frame_handle_of(lua, &this)?;
                let Some(link) = lua.coerce_string(link)? else {
                    let name = {
                        let model = lua
                            .app_data_ref::<crate::script::ModelCell>()
                            .expect("model app_data");
                        model
                            .arena
                            .frame(h)
                            .and_then(|f| f.name.clone())
                            .unwrap_or_else(|| "<unnamed>".into())
                    };
                    return Err(mlua::Error::runtime(format!(
                        "Usage: {name}:SetHyperlinkCompareItem(\"hyperlink\" [, offset, shiftButton])"
                    )));
                };
                let has_player = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    model.unit("player").is_some_and(|u| u.exists)
                };
                let Some((item_id, _)) = ItemLinkFields::parse(&link.to_string_lossy()) else {
                    return Ok(Value::Nil);
                };
                if !has_player {
                    return Ok(Value::Nil);
                }
                // The inline chop's low dword less one (`0x631c58`), an i32 that wraps; no
                // number is offset 0.
                let offset = lua.coerce_number(offset)?.map_or(0, |n| {
                    i64::from(crate::script::binding_abi::chop(n).wrapping_sub(1))
                });
                let shift = super::binding_abi::bool_or_default(Some(&shift), false);
                let Some(offered) = view_of(lua, item_id) else {
                    return Ok(Value::Nil);
                };
                if offset == 2 {
                    let merchant_open =
                        crate::script::merchant::merchant_open(&crate::script::model_mut_of(lua));
                    if offered.scaling_value == 0 || !merchant_open || shift {
                        return Ok(Value::Nil);
                    }
                    {
                        let mut model = crate::script::model_mut_of(lua);
                        clear_content(&mut model, h);
                    }
                    fire_cleared(lua, h);
                    let flags = BuilderFlags {
                        sell: Sell::ONE,
                        minimum_level: true,
                        requester: Requester::Merchant { item_id },
                        ..Default::default()
                    };
                    render_view(lua, &this, &offered, flags, None)?;
                    show_or_hide_empty(lua, h);
                    return Ok(Value::Integer(1));
                }
                let slot = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    compare_slot(&model, &offered, offset)
                };
                let Some(slot) = slot else {
                    return Ok(Value::Nil);
                };
                {
                    let mut model = crate::script::model_mut_of(lua);
                    if let Ok(t) = tip_mut(&mut model, h) {
                        t.equipped_header_armed = true;
                    }
                }
                this.get::<mlua::Function>("SetInventoryItem")?
                    .call::<MultiValue>((this.clone(), "player", slot))?;
                if let Value::Table(main) = main {
                    add_compare_delta(lua, &this, h, &main)?;
                }
                Ok(Value::Integer(1))
            },
        )?,
    )?;

    // GameTooltip:SetQuestItem(type, index) / SetQuestLogItem(type, index)
    // (`QuestFrameTemplates.xml:148`, `QuestLogFrame.xml:113`), no returns. `type` is
    // `GetQuestItemInfo`'s; an unknown type, an index past the rows or an empty row looks up item
    // id 0, which raises the error as a bad argument does (`0x62e6f6`, `0x62e813`).
    m.set(
        "SetQuestItem",
        lua.create_function(|lua, (this, kind, index): (Table, Value, NumArg)| {
            // `is-string` and `is-number`, else the error (a number passes as the type); the
            // index `_ftol2` (`0x62e6dd`) less 1, its 32 bits as they are.
            let (Some(kind), Some(index)) = (
                super::binding_abi::optional_string(lua, &kind),
                super::binding_abi::number_of(lua, index)?,
            ) else {
                return Err(mlua::Error::runtime(
                    r#"Invalid quest item in SetQuestItem("type", index)"#,
                ));
            };
            let index = super::binding_abi::ftol(index) as u32 as usize;
            let item = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model.quest.as_ref().and_then(|q| {
                    crate::script::quest::item_vec(q, &kind)
                        .and_then(|v| v.get(index.wrapping_sub(1)))
                        .cloned()
                })
            };
            let Some(it) = item.filter(|it| it.item_id as i32 > 0) else {
                return Err(mlua::Error::runtime(
                    r#"Invalid quest item in SetQuestItem("type", index)"#,
                ));
            };
            // The panel's row read first, its miss leaving the panel's callback (`0x62e71e` -> `0x58d26d`).
            {
                let mut model = crate::script::model_mut_of(lua);
                if item_record(&model, it.item_id).is_none() {
                    wait_item_record(&mut model, it.item_id, ItemRecordWait::QuestItem);
                }
            }
            // The quest giver as requester (`0x62e754`).
            set_quest_item_view(lua, &this, it, Requester::Object)
        })?,
    )?;
    m.set(
        "SetQuestLogItem",
        lua.create_function(|lua, (this, kind, index): (Table, Value, NumArg)| {
            // `is-string` and `is-number`, else the error (a number passes as the type); the
            // index `_ftol2` (`0x62e7fa`) less 1, its 32 bits as they are.
            let (Some(kind), Some(index)) = (
                super::binding_abi::optional_string(lua, &kind),
                super::binding_abi::number_of(lua, index)?,
            ) else {
                return Err(mlua::Error::runtime(
                    r#"Invalid quest item in SetQuestLogItem("type", index)"#,
                ));
            };
            let index = super::binding_abi::ftol(index) as u32 as usize;
            let item = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model.selected_quest_detail().and_then(|d| {
                    let v = match kind.as_str() {
                        "choice" => Some(&d.choices),
                        "reward" => Some(&d.rewards),
                        _ => None,
                    };
                    v.and_then(|v| v.get(index.wrapping_sub(1))).cloned()
                })
            };
            let Some(it) = item.filter(|it| it.item_id as i32 > 0) else {
                return Err(mlua::Error::runtime(
                    r#"Invalid quest item in SetQuestLogItem("type", index)"#,
                ));
            };
            // A zero requester (`0x62e8cf`).
            set_quest_item_view(lua, &this, it, Requester::Zero)
        })?,
    )?;

    // GameTooltip:SetLFGDungeonReward(dungeonID, index) (`0x630a80`) and
    // :SetLFGCompletionReward(index) (`0x630b90`): a dungeon finder reward item by entry, its
    // count as the link-info stack; no reward leaves the tooltip as it was.
    m.set(
        "SetLFGDungeonReward",
        lua.create_function(|lua, (this, id, index): (Table, Value, Value)| {
            let usage = "Usage: Tooltip:SetLFGDungeonReward(dungeonID, lootIndex)";
            let id = crate::script::binding_abi::tointeger_arg(lua, id, usage)?;
            let index = crate::script::binding_abi::tointeger_arg(lua, index, usage)?;
            let item = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                crate::script::lfg::with(&model, |lfg| {
                    lfg.catalog.dungeon(id).and_then(|d| {
                        let slot = (d.id as u32 & 0xff_ffff) | ((d.type_id as u32) << 24);
                        lfg.reward_item(slot, i64::from(index) - 1)
                    })
                })
            };
            match item {
                Some(it) => render_reward(lua, &this, it.item, it.count),
                None => Ok(()),
            }
        })?,
    )?;
    m.set(
        "SetLFGCompletionReward",
        lua.create_function(|lua, (this, index): (Table, Value)| {
            let index = crate::script::binding_abi::tointeger_arg(
                lua,
                index,
                "Usage: Tooltip:SetLFGCompletionReward(lootIndex)",
            )?;
            let item = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                crate::script::lfg::with(&model, |lfg| {
                    usize::try_from(index.wrapping_sub(1))
                        .ok()
                        .and_then(|i| lfg.reward.items.get(i).copied())
                })
            };
            match item {
                Some(it) => render_reward(lua, &this, it.item, it.count),
                None => Ok(()),
            }
        })?,
    )?;

    // GameTooltip:SetHyperlink(link) (`0x62dae0`), the chat-link tooltip (`ItemRef.lua`): the first
    // link kind the text holds, tried in the reference's order; a shown tooltip clicked on what it
    // holds hides. Any other text raises. Deviation: `dance:` does nothing, as dance studio is left
    // out (`docs/DEVIATIONS.md`).
    m.set(
        "SetHyperlink",
        lua.create_function(|lua, (this, link): (Table, Value)| {
            let h = frame_handle_of(lua, &this)?;
            let Some(link) = lua.coerce_string(link)? else {
                return Err(mlua::Error::runtime(format!(
                    "Usage: {}:SetHyperlink(link)",
                    frame_name(lua, h)
                )));
            };
            set_hyperlink(lua, &this, h, &link.to_string_lossy())
        })?,
    )?;

    // GameTooltip:SetInventoryItem(unit, slot [, nameOnly]) -> hasItem, hasCooldown, repairCost,
    // three as `PaperDollFrame.lua:741` reads them; the arity is that consumer's, not byte-read as
    // `SetBagItem`'s two is. Unit-keyed through `Model::inv_slot`: an inspected item
    // (`InspectPaperDollFrame.xml:20`) has no durability or creator, so those lines do not show, as
    // in the reference. An armed shopping tooltip renders the compare shape; the arm is consumed
    // either way. repairCost is the item's cost, 0 for an inspected unit's.
    m.set(
        "SetInventoryItem",
        lua.create_function(
            |lua, (this, unit, slot, name_only): (Table, String, usize, Value)| {
                let h = frame_handle_of(lua, &this)?;
                // `nameOnly` is set only by a number above 0; anything else builds the ordinary
                // tooltip, without an error. Three of the binding's four builder legs pass it on;
                // one does not.
                let name_only = super::binding_abi::positive_number_flag(lua, name_only)?;
                let (item_id, inst, repair_cost, currently_equipped, stack) = {
                    let mut model = crate::script::model_mut_of(lua);
                    let armed = match super::tooltip::tip_mut(&mut model, h) {
                        Ok(t) => std::mem::take(&mut t.equipped_header_armed),
                        Err(_) => false,
                    };
                    // The unit is the requester: a scaling item shows at its level.
                    let requester_level = model.unit(&unit).map_or(0, |u| u.level as i32);
                    let view = model
                        .inv_slot(&unit, slot)
                        .filter(|s| s.item_id != 0)
                        .map(|s| {
                            (
                                s.item_id,
                                s.count,
                                render::ItemInstance {
                                    // App-composed, with the suffix off
                                    // `ITEM_FIELD_RANDOM_PROPERTIES_ID`.
                                    name: s.name.clone(),
                                    durability: s.durability,
                                    creator: s.creator.clone(),
                                    has_text: false,
                                    flags: s.flags,
                                    already_bound: s.already_bound,
                                    // A charter has `InventoryType` 0 and is never equipped.
                                    petition: None,
                                    enchants: s.enchants.clone(),
                                    // The reference has p6=0 legs too, but nothing openable is
                                    // equippable.
                                    openable_source: false,
                                    duration_ms: s.duration_ms,
                                    guid: s.guid,
                                    socket_preview: None,
                                    inspected: !unit.eq_ignore_ascii_case("player"),
                                    requester_level,
                                    link: s
                                        .link
                                        .as_deref()
                                        .and_then(ItemLinkFields::parse)
                                        .map_or_else(Default::default, |(_, f)| f),
                                    // An inspected unit has no item object (`0x62e050`): its
                                    // tooltip reads the link block's seed, not `RandPropPoints`.
                                    is_object: unit.eq_ignore_ascii_case("player"),
                                    ..Default::default()
                                },
                            )
                        });
                    let cost = if unit.eq_ignore_ascii_case("player") {
                        model.inv_repair_cost(slot)
                    } else {
                        0
                    };
                    match view {
                        Some((id, stack, inst)) => (id, inst, cost, armed, stack),
                        // An empty slot answers nil and still pushes the other two: callers
                        // destructure all three first, and an addon may add up repairCost.
                        None => {
                            return Ok(MultiValue::from_vec(vec![
                                Value::Nil,
                                Value::Nil,
                                Value::Integer(0),
                            ]))
                        }
                    }
                };
                // Ours is an item object, 1-23 worn; an inspected one a block (`0x62e050`).
                let sell = if unit.eq_ignore_ascii_case("player") {
                    Sell::Object {
                        stack,
                        repair_cost,
                        worn: slot <= 23,
                    }
                } else {
                    Sell::ONE
                };
                // Our own item object's cooldown (`0x62e294`-`0x62e2ce`); the compare setters pass
                // none (`0x6319bf`, `0x631b0c`).
                let cooldown = if unit.eq_ignore_ascii_case("player") && !currently_equipped {
                    let model = crate::script::model_mut_of(lua);
                    super::item_search::use_spell(&model, item_id)
                        .or_else(|| super::item_search::first_use_enchant(&inst.enchants))
                        .and_then(|spell| super::item_verbs::item_cooldown(&model, spell, item_id))
                } else {
                    None
                };
                let cooldown_ms = super::action::cooldown_left_ms(lua, cooldown);
                let flags = BuilderFlags {
                    currently_equipped,
                    name_only,
                    sell,
                    minimum_level: false,
                    requester: Requester::Object,
                    cooldown_ms,
                    charges: ChargeSource::Object,
                    durability: Durability::Instance,
                };
                {
                    let mut model = crate::script::model_mut_of(lua);
                    clear_content(&mut model, h);
                }
                fire_cleared(lua, h);
                match view_of(lua, item_id) {
                    Some(v) => render_view(lua, &this, &v, flags, Some(&inst))?,
                    None => retrieving(lua, &this)?,
                }
                show_or_hide_empty(lua, h);
                Ok(MultiValue::from_vec(vec![
                    Value::Integer(1),
                    // hasCooldown is the builder's `[ebp-0x24]`, set by five lines:
                    // LOCKED_WITH_ITEM, the temporary-enchant countdown, the item's duration,
                    // ITEM_COOLDOWN_TIME and COOLDOWN_ON_LEAVE_COMBAT. Only the item's duration and
                    // ITEM_COOLDOWN_TIME are answered here.
                    super::binding_abi::flag(cooldown_ms > 0 || inst.duration_ms.is_some()),
                    Value::Integer(i64::from(repair_cost)),
                ]))
            },
        )?,
    )?;

    // GameTooltip:SetQuestLogSpecialItem(index) (`0x630990`): the quest's special item instance.
    m.set(
        "SetQuestLogSpecialItem",
        lua.create_function(|lua, (this, index): (Table, Value)| {
            let index = super::binding_abi::chop_arg(
                lua,
                index,
                "Usage: GameTooltip:SetQuestLogSpecialItem(index)",
            )?;
            super::quest_watch::set_tooltip_item(lua, &this, index)
        })?,
    )?;

    // GameTooltip:SetBagItem(bag, slot) -> hasCooldown, repairCost (`0x62f420`): the real-instance
    // hover, an item object to the money block. repairCost shows in repair mode.
    m.set(
        "SetBagItem",
        lua.create_function(|lua, (this, bag, slot): (Table, NumArg, NumArg)| {
            // A failed `is-number` answers nothing (`0x62f420`); both `_ftol2` (`0x62f499`,
            // `0x62f4fc`), as the container bindings read them.
            let (Some(bag), Some(slot)) = (
                super::binding_abi::number_of(lua, bag)?,
                super::binding_abi::number_of(lua, slot)?,
            ) else {
                return Ok(MultiValue::new());
            };
            let bag = i64::from(super::binding_abi::ftol(bag));
            let slot = super::binding_abi::ftol(slot) as u32;
            let h = frame_handle_of(lua, &this)?;
            let (item_id, count, cooldown, inst, repair_cost) = {
                let model = crate::script::model_mut_of(lua);
                let cost = Some(crate::script::merchant::repair_cost(
                    &model,
                    crate::script::RepairAt::Bag(bag, slot),
                ))
                .filter(|&c| c != 0);
                match crate::script::container::index_slot(&model, bag, slot)
                    .filter(|s| s.item_id != 0)
                {
                    Some(s) => (
                        s.item_id,
                        s.count.max(1),
                        s.cooldown.map(crate::script::clock::ms_triple),
                        slot_instance(&s, true),
                        cost.unwrap_or(0),
                    ),
                    None => return Ok(MultiValue::from_vec(vec![Value::Nil])),
                }
            };
            // The reference takes the p6=1 leg iff a cooldown runs (`0x62f597`-`0x62f5f1`): the
            // cooldown line then shows and the open line does not.
            let cooldown_ms = super::action::cooldown_left_ms(lua, cooldown);
            let inst = render::ItemInstance {
                openable_source: cooldown_ms == 0,
                ..inst
            };
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            match view_of(lua, item_id) {
                Some(v) => {
                    let flags = BuilderFlags {
                        sell: Sell::Object {
                            stack: count,
                            repair_cost,
                            worn: false,
                        },
                        cooldown_ms,
                        ..Default::default()
                    };
                    render_view(lua, &this, &v, flags, Some(&inst))?;
                }
                None => retrieving(lua, &this)?,
            }
            show_or_hide_empty(lua, h);
            Ok(MultiValue::from_vec(vec![
                // The builder's `[ebp-0x24]`: a running cooldown or the item's duration line.
                super::binding_abi::flag(cooldown_ms > 0 || inst.duration_ms.is_some()),
                Value::Integer(i64::from(repair_cost)),
            ]))
        })?,
    )?;

    // GameTooltip:SetTradePlayerItem(slot) / SetTradeTargetItem(slot) (`TradeFrame.xml:150`,
    // `TradeFrame.xml:106`), no returns: our slot's item object, or the partner's slot in the
    // window's copy, read at the call. An empty or out-of-range slot leaves the tooltip untouched.
    for (name, player_side) in [("SetTradePlayerItem", true), ("SetTradeTargetItem", false)] {
        m.set(
            name,
            lua.create_function(move |lua, (this, slot): (Table, NumArg)| {
                // `is-number` or the error; the slot is the double less 1, cast inline
                // (`0x62f059`, `0x62f24c`), tested unsigned against 0..=6.
                let Some(slot) = super::binding_abi::number_of(lua, slot)? else {
                    return Err(mlua::Error::runtime(if player_side {
                        "Invalid trade slot in SetTradePlayerItem"
                    } else {
                        "Invalid trade slot in SetTradeTargetItem"
                    }));
                };
                let slot = super::binding_abi::chop(slot - 1.0) as u32 as usize + 1;
                let h = frame_handle_of(lua, &this)?;
                let item = crate::script::trade::shown_slot(lua, player_side, slot);
                let Some(item) = item.filter(|i| i.item_id != 0) else {
                    return Ok(());
                };
                {
                    let mut model = crate::script::model_mut_of(lua);
                    clear_content(&mut model, h);
                }
                fire_cleared(lua, h);
                let mut inst = block_instance(item.name.clone(), item.link.as_deref());
                // Ours is an item object (`0x62eff0`), theirs a block of its count (`0x62f1e0`).
                inst.is_object = player_side;
                if !player_side {
                    // Theirs is the block's numbers and maker (`0x62f311`-`0x62f3b9`); a wrapped
                    // one shows neither (`0x627955`).
                    inst.durability = Some((item.durability, item.max_durability));
                    if item.wrapped {
                        inst.flags |= 0x8;
                    } else if item.creator != 0 {
                        inst.creator = creator_name(lua, item.creator, h);
                    }
                }
                let sell = if player_side {
                    Sell::Object {
                        stack: item.count,
                        repair_cost: 0,
                        worn: false,
                    }
                } else {
                    Sell::Block {
                        stack: item.count,
                        max: None,
                    }
                };
                // Ours passes its object's first on-use charges, theirs the wire's (`0x62f380`).
                let charges = if player_side {
                    ChargeSource::FirstUse(item.guid)
                } else {
                    ChargeSource::Block(item.charges)
                };
                let flags = BuilderFlags {
                    sell,
                    charges,
                    durability: if player_side {
                        Durability::Template
                    } else {
                        Durability::Instance
                    },
                    ..Default::default()
                };
                match view_of(lua, item.item_id) {
                    Some(v) => render_view(lua, &this, &v, flags, Some(&inst))?,
                    None => retrieving(lua, &this)?,
                }
                show_or_hide_empty(lua, h);
                Ok(())
            })?,
        )?;
    }

    // GameTooltip:SetLootItem(slot): the loot-row hover (`LootFrame.xml:42`, behind
    // `LootSlotIsItem`). A block source (p6=1): a loot slot is no item object, so a rolled suffix's
    // enchants reach the builder through the block, never through `ITEM_FIELD_ENCHANTMENT`. `slot`
    // is the 1-based row; coin and cleared rows have no tooltip.
    m.set(
        "SetLootItem",
        lua.create_function(|lua, (this, slot): (Table, Value)| {
            let h = frame_handle_of(lua, &this)?;
            // The double less one, cast inline (`0x62e56d`): 0.5 is the first slot.
            let slot = crate::script::binding_abi::chop(
                crate::script::binding_abi::number_value(
                    lua,
                    slot,
                    "Invalid loot slot in SetInventoryItem",
                )? - 1.0,
            );
            let found = {
                let model = crate::script::model_mut_of(lua);
                crate::script::loot::window(&model).and_then(|l| {
                    let idx = usize::try_from(slot).ok()?;
                    let row = l.rows.get(idx)?.clone()?;
                    (!row.is_coin && row.item_id != 0).then_some((row, l.source_level))
                })
            };
            let Some((row, source_level)) = found else {
                return Ok(());
            };
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            // The row's app-composed name has the suffix joined, as the reference does; the lines
            // come from the roll id, the reference's `+0x424`.
            // The requester is the loot's source (`0x62e638`), which keeps a class 10 item's bind
            // line and shows a scaling item at a source unit's level.
            let inst = render::ItemInstance {
                requester_level: source_level as i32,
                ..block_instance(row.name.clone(), row.link.as_deref())
            };
            // The slot's count as the block's stack (`0x62e520`).
            let flags = BuilderFlags {
                sell: Sell::Block {
                    stack: row.quantity,
                    max: None,
                },
                requester: Requester::LootSource,
                ..Default::default()
            };
            match view_of(lua, row.item_id) {
                Some(v) => render_view(lua, &this, &v, flags, Some(&inst))?,
                None => retrieving(lua, &this)?,
            }
            show_or_hide_empty(lua, h);
            Ok(())
        })?,
    )?;

    // GameTooltip:SetGuildBankItem(tab, slot): the bank slot's hover (`0x6304a0`). A block
    // source like a loot row: the slot's enchant, gems and suffix roll come with it, its count
    // is the block's stack, and its flags' `0x4` the unlocked bit (`0x6304a0`). A non-number tab
    // or slot raises; an empty slot shows nothing.
    m.set(
        "SetGuildBankItem",
        lua.create_function(|lua, (this, tab, slot): (Table, Value, Value)| {
            let h = frame_handle_of(lua, &this)?;
            const BAD: &str = "Invalid tab or slot in SetGuildBankItem";
            let (Some(tab), Some(slot)) = (lua.coerce_number(tab)?, lua.coerce_number(slot)?)
            else {
                return Err(mlua::Error::runtime(BAD));
            };
            // Each has 1.0 taken off as a double, then the inline chop keeps the qword's low
            // dword (`0x630518`, `0x63053e`), which the slot read at the call takes unsigned
            // (`0x5a4c10`: tab below 6, slot below the tab's count). A u32 past a u8 is past
            // both.
            let chopped = |n: f64| crate::script::binding_abi::chop(n - 1.0) as u32;
            let (tab, slot) = (chopped(tab), chopped(slot));
            let s = u8::try_from(tab)
                .ok()
                .zip(u8::try_from(slot).ok())
                .and_then(|(t, s)| crate::script::read_live(|l| l.guild_bank_slot(t, s)).flatten());
            let Some(s) = s else {
                return Ok(());
            };
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            let inst = render::ItemInstance {
                name: s.name.clone(),
                enchants: s.enchants.clone(),
                link: s
                    .link
                    .as_deref()
                    .and_then(ItemLinkFields::parse)
                    .map_or_else(Default::default, |(_, f)| f),
                flags: s.flags & 0x4,
                ..Default::default()
            };
            // A zero requester (`0x6305fb`).
            let flags = BuilderFlags {
                sell: Sell::Block {
                    stack: s.count.max(1),
                    max: None,
                },
                requester: Requester::Zero,
                charges: ChargeSource::Block(s.charges.into()),
                ..Default::default()
            };
            match view_of(lua, s.item_id) {
                Some(v) => render_view(lua, &this, &v, flags, Some(&inst))?,
                None => retrieving(lua, &this)?,
            }
            show_or_hide_empty(lua, h);
            Ok(())
        })?,
    )?;

    // GameTooltip:SetLootRollItem(rollId): the roll window's hover (`LootFrame.xml:343`). Like
    // `SetLootItem`: p6=1 with `+0x424` = `[roll+0x20]`, the roll's randomPropertyId, every enchant
    // slot zero and no item object, so the suffix-row copy is the only enchant source.
    m.set(
        "SetLootRollItem",
        lua.create_function(|lua, (this, roll_id): (Table, Value)| {
            let h = frame_handle_of(lua, &this)?;
            let Some(roll_id) = lua.coerce_number(roll_id)? else {
                return Err(mlua::Error::runtime(format!(
                    "Usage: {}:SetLootRollItem(id)",
                    frame_name(lua, h)
                )));
            };
            // The inline chop's low dword (`0x630120`), matched as a dword against the rolls'
            // ids (`0x6fb150`): an id with its top bit set is found too.
            let roll_id = crate::script::binding_abi::chop(roll_id) as u32;
            let entry = {
                let model = crate::script::model_mut_of(lua);
                crate::script::loot_roll::find(&model, i64::from(roll_id))
                    .filter(|r| r.item_id != 0)
            };
            let Some(entry) = entry else {
                return Ok(());
            };
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            let inst = block_instance(entry.name.clone(), entry.link.as_deref());
            // A zero requester (`0x63018b`).
            let flags = BuilderFlags {
                sell: Sell::Block {
                    stack: entry.quantity,
                    max: None,
                },
                requester: Requester::Zero,
                ..Default::default()
            };
            match view_of(lua, entry.item_id) {
                Some(v) => render_view(lua, &this, &v, flags, Some(&inst))?,
                None => retrieving(lua, &this)?,
            }
            show_or_hide_empty(lua, h);
            Ok(())
        })?,
    )?;

    // GameTooltip:SetMerchantCompareItem(index [, offset]) (method-table entry 43): the shopping
    // tooltip beside a vendor row. `offset` counts candidate slots, 1-based: set in the mask
    // table's row for its `InventoryType`, occupied, and holding an item of the offered class
    // (never subclass), so a worn shield makes offset 2 nil for a one-hand weapon and a worn wand
    // compares against a bow. One value on every non-raising path: the number 1 (`lua_pushnumber`)
    // or nil. A bad `this` or a non-number index raises; a missing `offset` is 1, one of 0 or less
    // is nil. An uncached template answers nil and fires the query, as in the reference.
    m.set(
        "SetMerchantCompareItem",
        lua.create_function(
            |lua, (this, index, offset): (Table, Value, Option<Value>)| {
                let h = frame_handle_of(lua, &this)?;
                let as_number = |v: &Value| -> Option<f64> {
                    match v {
                        Value::Integer(i) => Some(*i as f64),
                        Value::Number(n) => Some(*n),
                        // `lua_isnumber` accepts a numeric string, here as everywhere.
                        Value::String(s) => s.to_str().ok().and_then(|s| s.parse::<f64>().ok()),
                        _ => None,
                    }
                };
                // The one argument whose absence raises, with the reference's usage text.
                let Some(idx) = as_number(&index) else {
                    return Err(mlua::Error::runtime(
                        "Usage: SetMerchantCompareItem(\"slot\" [, offset])",
                    ));
                };
                // Re-based in f64, then truncated toward zero, as the reference does: 0.5 is row 1.
                let row = (idx - 1.0).trunc();
                if row.is_nan() || row < 0.0 || row > f64::from(u32::MAX) {
                    return Ok(Value::Nil);
                }
                // `offset` is truncated before it is re-based; absent, it is 1.
                let left = match offset.as_ref().and_then(as_number) {
                    Some(n) if n.is_nan() => return Ok(Value::Nil),
                    Some(n) => n.trunc() - 1.0,
                    None => 0.0,
                };
                if left < 0.0 {
                    return Ok(Value::Nil);
                }

                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let row = row as usize;
                let Some(item_id) = ({
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    crate::script::merchant::merchant_row(
                        &model,
                        crate::script::MerchantList::Items,
                        row,
                        false,
                    )
                    .map(|it| it.item_id)
                }) else {
                    return Ok(Value::Nil);
                };
                let Some(offered) = view_of(lua, item_id) else {
                    return Ok(Value::Nil);
                };

                compare_against_worn(lua, &this, h, &offered, left)
            },
        )?,
    )?;

    // GameTooltip:SetAuctionCompareItem("type", index [, offset]): the vendor compare's body
    // (p5 = 1) over an auction list. `type` is `lua_isstring`-gated; a non-string type or non-number index
    // raises the reference's usage, and a bad list, row or uncached template is nil. The number 1
    // on success, which `Blizzard_AuctionUI.lua:1081` gates each shopping tooltip on.
    m.set(
        "SetAuctionCompareItem",
        lua.create_function(
            |lua, (this, kind, index, offset): (Table, Value, Value, Option<Value>)| {
                let h = frame_handle_of(lua, &this)?;
                let as_number = |v: &Value| -> Option<f64> {
                    match v {
                        Value::Integer(i) => Some(*i as f64),
                        Value::Number(n) => Some(*n),
                        Value::String(s) => s.to_str().ok().and_then(|s| s.parse::<f64>().ok()),
                        _ => None,
                    }
                };
                let kind = match &kind {
                    Value::String(s) => s.to_str()?.to_string(),
                    Value::Integer(i) => i.to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "Usage: SetAuctionCompareItem(\"type\", index [, offset])",
                        ))
                    }
                };
                let Some(idx) = as_number(&index) else {
                    return Err(mlua::Error::runtime(
                        "Usage: SetAuctionCompareItem(\"type\", index [, offset])",
                    ));
                };
                let row = (idx - 1.0).trunc();
                if row.is_nan() || row < 0.0 || row > f64::from(u32::MAX) {
                    return Ok(Value::Nil);
                }
                let left = match offset.as_ref().and_then(as_number) {
                    Some(n) if n.is_nan() => return Ok(Value::Nil),
                    Some(n) => n.trunc() - 1.0,
                    None => 0.0,
                };
                if left < 0.0 {
                    return Ok(Value::Nil);
                }
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let row = row as usize;
                let Some(item_id) = ({
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    super::auction::row_for_tooltip(&model, &kind, row + 1).map(|r| r.item_id)
                }) else {
                    return Ok(Value::Nil);
                };
                let Some(offered) = view_of(lua, item_id) else {
                    return Ok(Value::Nil);
                };
                compare_against_worn(lua, &this, h, &offered, left)
            },
        )?,
    )?;

    // GameTooltip:SetMerchantItem(index) / SetBuybackItem(index): template sources. A vendor's own
    // goods skip the sell price (`0x62ed70`); a buyback row is a priced object (`0x62ff60`).
    for (method, buyback) in [("SetMerchantItem", false), ("SetBuybackItem", true)] {
        m.set(
            method,
            lua.create_function(move |lua, (this, index): (Table, NumArg)| {
                // Both cast inline. The vendor row is the double less 1 (`0x62edd4`), tested
                // signed, a non-number `Invalid merchant slot in SetMerchantItem`; the buyback row
                // is the cast less 1 (`0x62fffe`), tested unsigned, a non-number the usage error.
                let index = match (super::binding_abi::number_of(lua, index)?, buyback) {
                    (Some(n), false) => usize::try_from(super::binding_abi::chop(n - 1.0)).ok(),
                    (Some(n), true) => {
                        Some((super::binding_abi::chop(n) as u32).wrapping_sub(1) as usize)
                    }
                    (None, false) => {
                        return Err(mlua::Error::runtime(
                            "Invalid merchant slot in SetMerchantItem",
                        ))
                    }
                    (None, true) => {
                        let h = frame_handle_of(lua, &this)?;
                        return Err(mlua::Error::runtime(format!(
                            "Usage: {}:SetBuybackItem(slot)",
                            super::tooltip::display_name(lua, h)
                        )));
                    }
                };
                let h = frame_handle_of(lua, &this)?;
                let row = {
                    let model = crate::script::model_mut_of(lua);
                    let list = if buyback {
                        crate::script::MerchantList::Buyback
                    } else {
                        crate::script::MerchantList::Items
                    };
                    let Some(index) = index else {
                        return Ok(());
                    };
                    crate::script::merchant::merchant_row(&model, list, index, false)
                };
                let Some(row) = row else { return Ok(()) };
                {
                    let mut model = crate::script::model_mut_of(lua);
                    clear_content(&mut model, h);
                }
                fire_cleared(lua, h);
                let flags = BuilderFlags {
                    sell: if buyback {
                        Sell::Object {
                            stack: row.quantity,
                            repair_cost: 0,
                            worn: false,
                        }
                    } else {
                        Sell::Skip
                    },
                    // The vendor's goods are asked for by the merchant (`0x62ed70`).
                    requester: if buyback {
                        Requester::Object
                    } else {
                        Requester::Merchant {
                            item_id: row.item_id,
                        }
                    },
                    // A buyback slot holds an item object (`0x62ff60`), a vendor's row none.
                    durability: if buyback {
                        Durability::Template
                    } else {
                        Durability::Instance
                    },
                    ..Default::default()
                };
                // Nothing to arm: the vendor tab's row seats `ShoppingTooltip1/2` itself, and the
                // buyback tab seats none.
                match view_of(lua, row.item_id) {
                    Some(v) => render_view(lua, &this, &v, flags, None)?,
                    None => retrieving(lua, &this)?,
                }
                show_or_hide_empty(lua, h);
                Ok(())
            })?,
        )?;
    }

    // GameTooltip:SetMerchantCostItem(index, itemIndex) (`0x62ee70`): the itemIndex-th item a
    // row's extended cost asks for, built with the sell price skipped. An argument that fails
    // `is-number` raises; an invalid row or item index leaves the tooltip as it is. Each index
    // has 1.0 taken off as a double before the inline cast under the chop control word
    // (`0x62eece`/`0x62eee9`, `0x62eef7`/`0x62ef14`: truncation, the qword's low dword), and
    // both are signed: the row in [0, count), the item matched by equality.
    m.set(
        "SetMerchantCostItem",
        lua.create_function(|lua, (this, index, item_index): (Table, Value, Value)| {
            use crate::script::binding_abi::{chop, number_of};
            let (Some(index), Some(item_index)) =
                (number_of(lua, index)?, number_of(lua, item_index)?)
            else {
                return Err(mlua::Error::runtime(
                    "Invalid merchant slot in SetMerchantCostItem",
                ));
            };
            let cost_item = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let at = |n: f64| usize::try_from(chop(n - 1.0)).ok();
                at(index).zip(at(item_index)).and_then(|(row, item)| {
                    crate::script::merchant::merchant_row(
                        &model,
                        crate::script::MerchantList::Items,
                        row,
                        false,
                    )?
                    .extended_cost?
                    .items
                    .get(item)
                    .map(|c| c.item_id)
                })
            };
            let Some(item_id) = cost_item else {
                return Ok(());
            };
            render_by_id(lua, &this, item_id, Sell::Skip)
        })?,
    )?;

    // GameTooltip:SetInboxItem(messageIndex, attachmentIndex) (`0x62f9e0`): a nonzero attachment
    // index names its slot, else the first filled one; 1 when an item renders, else nil.
    m.set(
        "SetInboxItem",
        lua.create_function(|lua, (this, index, attach): (Table, Value, Value)| {
            let h = frame_handle_of(lua, &this)?;
            // The usage names the tooltip (`0x62fa38`, `%s` from the frame's name).
            let Some(index) = crate::script::binding_abi::number_of(lua, index)? else {
                return Err(mlua::Error::RuntimeError(format!(
                    "Usage: {}:SetInboxItem(messageIndex, attachmentIndex)",
                    super::tooltip::display_name(lua, h)
                )));
            };
            // Both arguments are cast inline (`0x62fa52`, `0x62faa7`).
            let slot = match lua
                .coerce_number(attach)?
                .map(crate::script::binding_abi::chop)
            {
                Some(n) if n != 0 => {
                    let s = n.wrapping_sub(1) as u32;
                    if s as usize >= crate::script::MAIL_ATTACHMENT_SLOTS {
                        return Ok(Value::Nil);
                    }
                    Some(s)
                }
                _ => None,
            };
            let index = usize::try_from(crate::script::binding_abi::chop(index)).unwrap_or(0);
            let attachment = {
                let model = crate::script::model_mut_of(lua);
                crate::script::mail::inbox_attachment(lua, &model, index, slot)
            };
            let Some(a) = attachment.filter(|a| a.item_id != 0) else {
                return Ok(Value::Nil);
            };
            let (item_id, link, name, stack) = (a.item_id, a.link, a.name, a.count);
            let durability = (a.durability, a.max_durability);
            let charges = ChargeSource::Block(a.spell_charges);
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            // A block source (p6=1) carrying the attachment's roll: no placeholder.
            // The block carries the server's durability (`0x62fb98`-`0x62fba1`).
            let inst = render::ItemInstance {
                durability: Some(durability),
                ..block_instance(name, link.as_deref())
            };
            // The attachment's count as the block's stack and a zero requester (`0x62fbdb`).
            let flags = BuilderFlags {
                sell: Sell::Block { stack, max: None },
                requester: Requester::Zero,
                charges,
                ..Default::default()
            };
            match view_of(lua, item_id) {
                Some(v) => render_view(lua, &this, &v, flags, Some(&inst))?,
                None => retrieving(lua, &this)?,
            }
            show_or_hide_empty(lua, h);
            Ok(Value::Integer(1))
        })?,
    )?;

    // GameTooltip:SetAuctionItem(type, index): an auction row's hover, `type` "list", "bidder" or
    // "owner". No creator, gift or open line: the reference zeroes the guid arguments, so the
    // item-object gate those lines hang off fails.
    m.set(
        "SetAuctionItem",
        lua.create_function(|lua, (this, kind, index): (Table, Value, NumArg)| {
            let h = frame_handle_of(lua, &this)?;
            // `is-string` and `is-number`, else the usage error; the index cast inline (`0x62fd7f`),
            // its 32 bits as they are.
            let (Some(kind), Some(index)) = (
                super::binding_abi::optional_string(lua, &kind),
                super::binding_abi::number_of(lua, index)?,
            ) else {
                return Err(mlua::Error::runtime(format!(
                    "Usage: {}:SetAuctionItem(\"type\", index)",
                    super::tooltip::display_name(lua, h)
                )));
            };
            let index = super::binding_abi::chop(index) as u32 as usize;
            let (item_id, link, name, charges) = {
                let model = crate::script::model_mut_of(lua);
                match super::auction::row_for_tooltip(&model, &kind, index) {
                    Some(r) => (r.item_id, r.link, r.name, r.spell_charges),
                    None => (0, None, None, 0),
                }
            };
            if item_id == 0 {
                return Ok(());
            }
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            // A block source (p6=1) carrying the listing's roll: no placeholder.
            let inst = block_instance(name, link.as_deref());
            // A listing skips the sell price (`0x62fcf0`).
            let flags = BuilderFlags {
                charges: ChargeSource::Block(charges),
                ..Default::default()
            };
            match view_of(lua, item_id) {
                Some(v) => render_view(lua, &this, &v, flags, Some(&inst))?,
                None => retrieving(lua, &this)?,
            }
            show_or_hide_empty(lua, h);
            Ok(())
        })?,
    )?;

    // GameTooltip:SetAuctionSellItem(): the sell slot's hover (`Blizzard_AuctionUI.xml:1791`); an
    // empty slot does nothing. The reference resolves the live sell-slot object, so its creator
    // line can show; this renders the template alone.
    m.set(
        "SetAuctionSellItem",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let (item_id, stack) = {
                let model = crate::script::model_mut_of(lua);
                model
                    .auction_sell_item
                    .as_ref()
                    .map_or((0, 1), |it| (it.item_id, it.count.unwrap_or(1)))
            };
            if item_id == 0 {
                return Ok(());
            }
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            // The slot's item object (`0x62fc20`).
            let flags = BuilderFlags {
                sell: Sell::Object {
                    stack,
                    repair_cost: 0,
                    worn: false,
                },
                durability: Durability::Template,
                ..Default::default()
            };
            match view_of(lua, item_id) {
                Some(v) => render_view(lua, &this, &v, flags, None)?,
                None => retrieving(lua, &this)?,
            }
            show_or_hide_empty(lua, h);
            Ok(())
        })?,
    )?;

    // GameTooltip:SetSendMailItem(index) (`0x62f8b0`): send slot `index`, slot 1 when not a
    // number; 1 when an item renders, else nil.
    m.set(
        "SetSendMailItem",
        lua.create_function(|lua, (this, index): (Table, Value)| {
            let h = frame_handle_of(lua, &this)?;
            let slot = match lua.coerce_number(index)? {
                Some(n) => crate::script::binding_abi::chop(n - 1.0) as u32 as usize,
                None => 0,
            };
            let (item_id, stack) = {
                let model = crate::script::model_mut_of(lua);
                match crate::script::mail::send_item(&model, slot) {
                    Some(it) => (it.item_id, crate::script::cursor::held_count(&model, it)),
                    None => (0, 1),
                }
            };
            if item_id == 0 {
                return Ok(Value::Nil);
            }
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            // The slot's item object (`0x62f8b0`).
            let flags = BuilderFlags {
                sell: Sell::Object {
                    stack,
                    repair_cost: 0,
                    worn: false,
                },
                durability: Durability::Template,
                ..Default::default()
            };
            match view_of(lua, item_id) {
                Some(v) => render_view(lua, &this, &v, flags, None)?,
                None => retrieving(lua, &this)?,
            }
            show_or_hide_empty(lua, h);
            Ok(Value::Integer(1))
        })?,
    )?;

    // GameTooltip:SetTradeSkillItem(skillIndex [, reagentIndex]) (`0x62eae0`): the reagent's
    // item, else the product with its made counts, else the recipe's own spell; a header or a bad
    // reagent raises. The reagent is `_ftol2` (`0x62ecaf`), walked 1-based (`0x62ecc0`), so NaN
    // and every number past the i32 range are no reagent and raise.
    m.set(
        "SetTradeSkillItem",
        lua.create_function(
            |lua, (this, skill_index, reagent_index): (Table, Value, Value)| {
                let invalid = || {
                    mlua::Error::RuntimeError(
                        "Invalid trade skill item in SetTradeSkillItem(index [,reagent])".into(),
                    )
                };
                let index = lua.coerce_number(skill_index)?.ok_or_else(invalid)? as i64;
                let reagent = lua
                    .coerce_number(reagent_index)?
                    .map(|n| i64::from(crate::script::binding_abi::ftol(n)));
                enum Hover {
                    Item(u32, Sell),
                    Spell(u32),
                }
                let hover = {
                    let (spell, recipe) =
                        super::tradeskill::recipe_at(lua, index).ok_or_else(invalid)?;
                    match reagent {
                        Some(ri) => {
                            let &(item, need) = usize::try_from(ri - 1)
                                .ok()
                                .and_then(|i| recipe.reagents.get(i))
                                .ok_or_else(invalid)?;
                            Hover::Item(
                                item,
                                Sell::Block {
                                    stack: need,
                                    max: None,
                                },
                            )
                        }
                        None if recipe.creates_item && recipe.product_item != 0 => Hover::Item(
                            recipe.product_item,
                            Sell::Block {
                                stack: recipe.min_made,
                                max: Some(recipe.max_made),
                            },
                        ),
                        None => Hover::Spell(spell),
                    }
                };
                match hover {
                    Hover::Item(item_id, sell) => render_by_id(lua, &this, item_id, sell),
                    Hover::Spell(spell) => super::tooltip_spell::set_spell_by_id(
                        lua,
                        &this,
                        spell,
                        None,
                        Default::default(),
                        None,
                    ),
                }
            },
        )?,
    )?;

    Ok(())
}
