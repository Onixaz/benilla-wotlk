//! The item tooltip's line law, [`render_view`]: the emission order of the reference's builder.
//! Every sentence is a key the builder itself names (the string pointers reachable), never a match
//! on English: `ITEM_REQ_SKILL` and the three `LOCKED_WITH_*` keys all read "Requires %s" in enUS
//! and differ elsewhere. A key the player's `GlobalStrings.lua` lacks emits no line, as in the
//! reference, whose global-string lookup returns the empty string and whose `AddLine` drops an
//! empty row uncounted.

use mlua::{Lua, Table};

use crate::script::item_verbs::FLAG_UNIQUE_EQUIPPED;
use crate::script::tooltip::{append_line, duration_text, plural_template, two_unit_text};
use crate::script::{ItemTemplateView, ReqFields};
use crate::strings::{fill, Arg};

use super::names::*;
use super::set_count::{count_set, WornPiece};
use super::sockets::{empty_socket, socket_lines, use_enchant_lines};

/// What a source knows beyond the template: an item object's fields, or a block source's name and
/// roll. A template source passes `None`.
#[derive(Default)]
pub(super) struct ItemInstance {
    /// The item string's fields, which the link rebuilds from and a `$i` suffix line reads.
    pub link: crate::script::ItemLinkFields,
    /// The name with its random suffix joined, which the reference composes in the builder (through
    /// `ITEM_SUFFIX_TEMPLATE`); `None` takes the template's.
    pub name: Option<String>,
    /// Live `(current, max)`; `None` for an indestructible item or one not yet streamed.
    pub durability: Option<(u32, u32)>,
    /// The resolved `ITEM_FIELD_CREATOR` name; `None` while it is unresolved, which prints no line
    /// either.
    pub creator: Option<String>,
    /// `ITEM_FIELD_FLAGS & 0x200`, a letter's copy: the creator line reads WRITTEN_BY and READABLE
    /// shows.
    pub has_text: bool,
    /// `ITEM_FIELD_FLAGS`: UNLOCKED `0x4`, WRAPPED `0x8`.
    pub flags: u32,
    /// Runtime-bound: `ITEM_FIELD_FLAGS & 1`, or an enchant that binds. App-resolved, since
    /// [`Self::enchants`] drops rows the line law hides.
    pub already_bound: bool,
    /// The petition a charter names, printed between the name and `ITEM_SIGNABLE`.
    pub petition: Option<crate::script::PetitionSlotView>,
    /// The enchant slots, app-resolved, in slot order.
    pub enchants: Vec<crate::script::EnchantView>,
    /// The reference's p6 = 0, no caller-supplied instance block (`[this+0x440]`, when set, only
    /// READABLE is evaluated). It is per call site, not per binding: `SetBagItem` takes p6=1 iff
    /// the cooldown query finds one running, else p6=0, so the open line and the cooldown line
    /// never show together there.
    pub openable_source: bool,
    /// A timed item's remaining lifetime in ms, from `SMSG_ITEM_TIME_UPDATE`, not
    /// `ITEM_FIELD_DURATION`: the client displays from the packet (`Objects/Item.cpp:1093`).
    pub duration_ms: Option<u64>,
    /// The item object's guid, which the equipment-set line looks up; 0 for a source with none.
    pub guid: u64,
    /// p9, the socket preview, `SetSocketedItem` alone: the gem placed per socket, which stands in its
    /// socket (`0x6277f0`). The preview cuts the bind region, a gem's own line, durability, the
    /// class, race and requirement lines, the set block and the creator line.
    pub socket_preview: Option<[Option<crate::script::ItemTemplateView>; 3]>,
    /// The item is an inspected player's: a condition counts their gems, not the player's
    /// (`0x629cd5`).
    pub inspected: bool,
    /// The link's level field, passed only by a source that hands the builder its link block
    /// (`SetHyperlink`); a scaling item shows it first (`0x61e785`). 0 for none.
    pub link_level: i32,
    /// The requesting unit's level, which a scaling item shows when no link level does
    /// (`0x61e7bf`); 0 for a source whose requester is the player or no unit.
    pub requester_level: i32,
    /// True for a carried/equipped item object, whose random-suffix points come from
    /// `RandPropPoints.dbc` (`0x6298d0` -> `0x7089b0`), false for a link/block (`0x6298dd`).
    pub is_object: bool,
}

/// The builder's p3, the requester guid, as far as the class 10 bind gate reads it: the gate
/// compares it with the loot source `[0xbfa8d8]` (`0x627efd`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Requester {
    /// A unit or object that is never the loot source: the player, a merchant, a quest giver.
    #[default]
    Object,
    /// A zero guid: a tooltip built from an id or a link.
    Zero,
    /// The loot source itself, `SetLootItem`'s (`0x62e638`).
    LootSource,
    /// The open merchant, with the entry its row is found by (`0x62b5ec`, `0x62b60b`).
    Merchant { item_id: u32 },
}

impl Requester {
    /// Whether a token prints its bind line: for the loot source, and for a zero requester at any
    /// time, where 12340's zero passes only while no loot is open (`0x627f02`, docs/DEVIATIONS.md).
    fn passes_token_bind_gate(self) -> bool {
        match self {
            Self::Object | Self::Merchant { .. } => false,
            Self::Zero | Self::LootSource => true,
        }
    }
}

/// A scaling item's shown level and the two rows it reads (`0x6284e3`..`0x628563`).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Scaled {
    pub level: i32,
    pub distribution: Option<crate::script::ScalingDistributionView>,
    pub values: Option<crate::script::ScalingValuesView>,
}

impl Scaled {
    /// The rows of `v` at its shown level; `None` for an item that does not scale.
    pub(super) fn of(
        v: &ItemTemplateView,
        flags: BuilderFlags,
        inst: Option<&ItemInstance>,
    ) -> Option<Self> {
        if v.scaling_value == 0 {
            return None;
        }
        let player = crate::script::item_stats::player_level() as i32;
        crate::script::item_stats::with_item_tables(|t| {
            let tables = &t.scaling;
            let level = crate::script::item_scaling::shown_level(
                v,
                tables,
                flags.minimum_level,
                inst.map_or(0, |i| i.link_level),
                inst.map_or(0, |i| i.requester_level),
                player,
            );
            Some(Self {
                level,
                distribution: tables.distributions.get(&v.scaling_distribution).copied(),
                values: tables.values_at(level).copied(),
            })
        })
    }
}

/// The bind line's key (`0x627e7d`..`0x627f3d`): a bound instance reads the quest key for bonding
/// 4, nothing for class 10, else the account or soul key by template flag `0x8000000`. Failing
/// that, a set bonding prints unless the item is class 10 and the requester is not the loot
/// source: the account key under the flag, else bonding 1..4's pickup, equip, use and quest keys.
pub(in crate::script) fn bind_key(
    v: &ItemTemplateView,
    bound: bool,
    loot_requester: bool,
) -> Option<&'static str> {
    let account = v.flags & 0x800_0000 != 0;
    if bound {
        if v.bonding == 4 {
            return Some("ITEM_BIND_QUEST");
        }
        if v.class != 10 {
            return Some(if account {
                "ITEM_ACCOUNTBOUND"
            } else {
                "ITEM_SOULBOUND"
            });
        }
    }
    if v.bonding == 0 || (v.class == 10 && !loot_requester) {
        return None;
    }
    if account {
        return Some("ITEM_BIND_TO_ACCOUNT");
    }
    match v.bonding {
        1 => Some("ITEM_BIND_ON_PICKUP"),
        2 => Some("ITEM_BIND_ON_EQUIP"),
        3 => Some("ITEM_BIND_ON_USE"),
        4 => Some("ITEM_BIND_QUEST"),
        _ => None,
    }
}

/// The sets holding `item` (`0x5ae380`): each set's name once per slot that holds it, in set
/// order, joined by `delimiter`; `None` when no set does.
pub(super) fn equipment_set_list(
    sets: &[crate::script::EquipmentSetView],
    item: u64,
    delimiter: &str,
) -> Option<String> {
    let mut out = String::new();
    for set in sets {
        for _ in set.items.iter().filter(|&&g| g == item) {
            if !out.is_empty() {
                out.push_str(delimiter);
            }
            out.push_str(&set.name);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The set block's blank gold line, the reference's literal: a space and a newline. An empty string
/// would be no row, as `AddLine` drops an empty left text uncounted. `" \n"` is one row: the
/// stepper consumes the break with the space, as the app's `fontstring_lines` trailing-break rule
/// does.
const SET_SPACER: &str = " \n";

/// Where the money block (`0x62d71b`) takes its stack from: the builder's item object or its
/// link-info block, or nowhere when the binding passes `skipSellPrice` (`0x6277f0`).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(in crate::script) enum Sell {
    /// `skipSellPrice` set, as `SetMerchantItem`, `SetAuctionItem` and `SetTrainerService` pass.
    #[default]
    Skip,
    /// An item object: SellPrice less its repair cost (1 when the repair costs as much), times the
    /// stack. `worn` is a player slot below 23, where a price of 0 prints no ITEM_UNSELLABLE.
    Object {
        stack: u32,
        repair_cost: u32,
        worn: bool,
    },
    /// No object: SellPrice × the block's stack, with a maxcost when `max` exceeds the stack.
    Block { stack: u32, max: Option<u32> },
}

impl Sell {
    /// A template with no link info, the `stackCount` 1 the link info's clear leaves.
    pub(in crate::script) const ONE: Self = Self::Block {
        stack: 1,
        max: None,
    };
}

/// Where the number of a charges line comes from (`0x62c2e3`-`0x62c319`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ChargeSource {
    /// The instance's item object, per spell slot, its charges left while it cools down; else the
    /// template.
    #[default]
    Object,
    /// The charges left of the item object with this guid, which `SetAction` passes (`0x631269`).
    Left(u64),
    /// The charges left on all carried copies of this item, which an item macro passes (`0x630e74`).
    Carried(u32),
    /// The first on-use spell's charges of the item object with this guid, and no line for an item
    /// with no such spell (`SetTradePlayerItem`, `0x62f154`, `0x62f194`).
    FirstUse(u64),
    /// A block's one number: the trade partner's slot, mail, auction or guild bank.
    Block(i32),
    /// No line (`SetHyperlink`, `0x62db9a`).
    Hidden,
}

/// The builder's render flags: p4 and p5, and the money source.
#[derive(Clone, Copy, Default)]
pub(super) struct BuilderFlags {
    /// p5 `[arg+0x18]`: prepend the gray `CURRENTLY_EQUIPPED` line. Only the two compare bindings
    /// set it, and both pass [`name_only`](Self::name_only) zero.
    pub currently_equipped: bool,
    /// p4 `[arg+0x14]`, the compact mode the reference calls `nameOnly`, reachable only through
    /// `SetInventoryItem`'s third argument. The name goes white, the bind/lock region and the stat
    /// body are cut, and all after the cooldown line is skipped; the slot/type cell, durability,
    /// duration, requirements, spell triggers and set block still print.
    pub name_only: bool,
    pub sell: Sell,
    /// The minimum-level argument: a scaling item shows its lowest level, as the compare arm for
    /// an open vendor passes (`0x6318ec`).
    pub minimum_level: bool,
    pub requester: Requester,
    /// The remaining cooldown in milliseconds (`[tooltip+0x47c]`), 0 for none or for a source that
    /// is not a held item (`[tooltip+0x4c0]`).
    pub cooldown_ms: u32,
    pub charges: ChargeSource,
}

/// Render one item into the tooltip's order, then run `OnTooltipSetItem` before the caller's show.
pub(super) fn render_view(
    lua: &Lua,
    this: &Table,
    v: &ItemTemplateView,
    flags: BuilderFlags,
    inst: Option<&ItemInstance>,
) -> mlua::Result<()> {
    let h = crate::script::object::frame_handle_of(lua, this)?;
    let scaled = {
        let mut model = crate::script::model_mut_of(lua);
        let scaled = Scaled::of(v, flags, inst);
        if let Ok(t) = crate::script::tooltip::tip_mut(&mut model, h) {
            t.item_guid = inst.map_or(0, |i| i.guid);
            t.item_link = inst.map_or_else(Default::default, |i| i.link);
            t.item_shown_level = scaled.map_or(0, |s| s.level);
        }
        scaled
    };
    render_lines(lua, this, v, flags, inst, scaled)?;
    super::fire_set_item(lua, this)
}

/// A rating stat's text: a `%c` template takes the sign, the rest the value alone (`0x62bca3`).
fn rating_text(template: &str, val: i32) -> String {
    if template.contains("%c") {
        let sign = if val > 0 { "+" } else { "-" };
        fill(template, &[Arg::S(sign), Arg::D(val.abs().into())])
    } else {
        fill(template, &[Arg::D(val.into())])
    }
}

/// The armor subclass a scaling plate or mail piece reads as (`0x6288a3`..`0x628919`): plate (4)
/// for a class with flag `0x20` reads mail (3) when the mail bit is proficient, else leather (2);
/// mail (3) for a class with flag `0x10` reads leather when the leather bit is. Both rows must
/// resolve.
fn scaling_armor_alternate(
    v: &ItemTemplateView,
    rows: (
        Option<crate::script::ScalingDistributionView>,
        Option<crate::script::ScalingValuesView>,
    ),
    class_flags: u32,
    proficiency: u32,
) -> Option<u32> {
    if rows.0.is_none() || rows.1.is_none() || v.class != 4 {
        return None;
    }
    match v.subclass {
        4 if class_flags & 0x20 != 0 => Some(((proficiency & 0x8) | 0x10) >> 3),
        3 if class_flags & 0x10 != 0 && proficiency & 0x4 != 0 => Some(2),
        _ => None,
    }
}

/// The one uniqueness line (`0x627fb4`): none for class 10, else the unique-equipped flag, a signed
/// positive `MaxCount`, or the limit category, whose flag bit 0 picks the `_MULTIPLE` key.
fn uniqueness_line(v: &ItemTemplateView) -> Option<(&'static str, Vec<Arg<'_>>)> {
    if v.class == 10 {
        return None;
    }
    if v.flags & FLAG_UNIQUE_EQUIPPED != 0 {
        return Some(("ITEM_UNIQUE_EQUIPPABLE", Vec::new()));
    }
    match v.max_count as i32 {
        1 => return Some(("ITEM_UNIQUE", Vec::new())),
        n if n > 1 => return Some(("ITEM_UNIQUE_MULTIPLE", vec![Arg::D(n.into())])),
        _ => {}
    }
    let limit = v.item_limit.as_ref()?;
    let key = if limit.flags & 1 != 0 {
        "ITEM_LIMIT_CATEGORY_MULTIPLE"
    } else {
        "ITEM_LIMIT_CATEGORY"
    };
    Some((
        key,
        vec![Arg::S(&limit.name), Arg::D(limit.quantity.into())],
    ))
}

/// The lines. Not built: COOLDOWN_ON_LEAVE_COMBAT (`0x62cecb`), ITEM_WRAPPED_BY and the
/// `LOCKED_WITH_*` line under LOCKED.
fn render_lines(
    lua: &Lua,
    this: &Table,
    v: &ItemTemplateView,
    flags: BuilderFlags,
    // `None`: a template source, with no item object and no instance block.
    inst: Option<&ItemInstance>,
    // A scaling item's level and rows; `None` for any other.
    scaled: Option<Scaled>,
) -> mlua::Result<()> {
    let rows = scaled.map_or((None, None), |s| (s.distribution, s.values));
    let mask = v.scaling_value;
    let (
        req,
        known_spell,
        taught_known,
        set_view,
        worn,
        show_item_level,
        colorblind,
        rated,
        purchase_group,
        player,
    ) = {
        let mut model = crate::script::model_mut_of(lua);
        let show_item_level = model
            .cvars
            .get("showitemlevel")
            .is_some_and(|c| c.value.trim().parse::<f64>().is_ok_and(|n| n != 0.0));
        let colorblind = model
            .cvars
            .get("colorblindmode")
            .is_some_and(|c| crate::script::cvars::sstr_to_int(&c.value) != 0);
        // The known bits or a higher rank (`0x62b4a2`-`0x62b4ae`, `0x62b50d`-`0x62b51c`).
        let knows =
            |id: u32| crate::script::read_live(|l| l.spell_known_or_higher(id)).unwrap_or(false);
        let known = v.required_spell != 0 && knows(v.required_spell);
        // The taught spell known to its learner, the player or the pet (`0x62b4a2`).
        let taught = v.taught.is_some_and(|(id, pet)| {
            if pet {
                crate::script::multicast::has_spell(&model, id, true)
            } else {
                knows(id)
            }
        });
        // The open merchant's first row of the item: its rating demand, bracket and check
        // (`0x62b5ec`..`0x62b676`, bracket clamped to 0..=3) and its purchase group (`0x62b727`).
        let (rated, purchase_group) = match flags.requester {
            Requester::Merchant { item_id } => {
                match crate::script::merchant::first_vendor_row_of(&model, item_id)
                    .and_then(|r| r.extended_cost)
                {
                    Some(c) => {
                        let rated = (c.required_rating > 0).then(|| {
                            let bracket = c.arena_bracket.clamp(0, 3);
                            let met =
                                crate::script::arena_team::rating_met(c.required_rating, bracket);
                            (c.required_rating, bracket, met)
                        });
                        let group = c.purchase_group.map(|g| {
                            let owned = g.item_ids.iter().any(|&id| {
                                id != 0
                                    && crate::script::item_search::held_count(
                                        &model, id, true, false,
                                    ) > 0
                            });
                            (g.name, owned)
                        });
                        (rated, group)
                    }
                    None => (None, None),
                }
            }
            _ => (None, None),
        };
        // The player's PvP team and sex, which name a required honor rank (`0x6d6f00`).
        let player = model.unit("player").map(|u| (u.pvp_team, u.sex == 3));
        // The set view read at the call, its members' pending names waited on, and the equipped ids the set block counts.
        let set_view = (v.item_set != 0)
            .then(|| crate::script::item_stats::item_set(lua, &model, v.item_set))
            .flatten();
        for &id in set_view.iter().flat_map(|s| &s.pending) {
            super::note_name_miss(&mut model, id);
        }
        // The worn items' templates (slots 0..=18), which the set block counts by their own set id;
        // one still in flight is asked for and counts once it lands.
        let worn: Vec<WornPiece> = match &set_view {
            Some(_) => {
                let ids: Vec<u32> = model
                    .worn_slots()
                    .iter()
                    .take(19)
                    .flatten()
                    .map(|s| s.item_id)
                    .filter(|&id| id != 0)
                    .collect();
                ids.into_iter()
                    .filter_map(
                        |id| match crate::script::item_stats::item_record(&model, id) {
                            Some(t) => Some(WornPiece {
                                id,
                                name: t.name,
                                item_set: t.item_set,
                                inventory_type: t.inventory_type,
                            }),
                            None => {
                                crate::script::item_stats::ask_item_record(&mut model, id);
                                super::note_item_miss(&mut model, id);
                                None
                            }
                        },
                    )
                    .collect()
            }
            None => Vec::new(),
        };
        (
            crate::script::item_stats::player_req(),
            known,
            taught,
            set_view,
            worn,
            show_item_level,
            colorblind,
            rated,
            purchase_group,
            player,
        )
    };
    let add = |l: (String, [f32; 4])| append_line(lua, this, l, None, false);
    let addw = |l: (String, [f32; 4])| append_line(lua, this, l, None, true);
    let add2 =
        |l: (String, [f32; 4]), r: (String, [f32; 4])| append_line(lua, this, l, Some(r), false);
    let get = |key: &str| crate::strings::global(lua, key);
    let keyed = |key: &str, args: &[Arg<'_>], color: [f32; 4], wrap: bool| -> mlua::Result<()> {
        match get(key) {
            Some(t) => append_line(lua, this, (fill(&t, args), color), None, wrap),
            None => Ok(()),
        }
    };

    // The header (`[arg+0x18]`) is all a compare adds: the only call sites passing p5 pass p4 = 0,
    // so none is cut. For a gem it is the red DESTROY_GEM, which grays the name and the gem line
    // (`SetExistingSocketGem`'s `toDestroy`).
    let destroy_gem = flags.currently_equipped && v.gem_properties != 0;
    if destroy_gem {
        keyed("DESTROY_GEM", &[], RED, false)?;
    } else if flags.currently_equipped {
        keyed("CURRENTLY_EQUIPPED", &[], GRAY, false)?;
    }
    let preview = inst.is_some_and(|i| i.socket_preview.is_some());
    let name = inst
        .and_then(|i| i.name.clone())
        .unwrap_or_else(|| v.name.clone());
    // `nameOnly` paints the name white, else the quality arm colours it; nothing else recolors it,
    // not even for an unusable item.
    let name_color = if flags.name_only {
        WHITE
    } else if destroy_gem {
        GRAY
    } else {
        quality_color(v.quality)
    };
    add((name, name_color))?;
    // By `colorblindMode` and heroic flag `0x8` (`0x627b23`); name-only skips it (`0x627adc`).
    if !flags.name_only {
        match (colorblind, v.flags & 0x8 != 0) {
            (true, true) => keyed("ITEM_HEROIC_EPIC", &[], WHITE, false)?,
            (true, false) => {
                // A gem about to be destroyed reads as quality 0 (`0x627b63`).
                let quality = if destroy_gem { 0 } else { v.quality };
                keyed(&format!("ITEM_QUALITY{quality}_DESC"), &[], WHITE, false)?;
            }
            (false, true) => keyed("ITEM_HEROIC", &[], GREEN, false)?,
            (false, false) => {}
        }
    }
    // The petition lines, below the name: a charter's `GUILD_CHARTER_*` pair or a petition's
    // `PETITION_*`, by the record's charter bit (`GetPetitionInfo`'s first return). A line whose
    // source is unresolved waits for the repaint, as the creator line does.
    if let Some(p) = inst.and_then(|i| i.petition.as_ref()) {
        let (title_key, creator_key) = if p.is_charter {
            ("GUILD_CHARTER_TITLE", "GUILD_CHARTER_CREATOR")
        } else {
            ("PETITION_TITLE", "PETITION_CREATOR")
        };
        if !p.title.is_empty() {
            keyed(title_key, &[Arg::S(&p.title)], WHITE, false)?;
        }
        if let Some(owner) = p.owner.as_deref().filter(|o| !o.is_empty()) {
            keyed(creator_key, &[Arg::S(owner)], WHITE, false)?;
        }
    }
    // ITEM_SIGNABLE: template flag `0x2000`, a petition.
    if v.flags & 0x2000 != 0 {
        keyed("ITEM_SIGNABLE", &[], GREEN, false)?;
    }
    // p4's first cut: the bind/lock region, which the socket preview cuts too. ITEM_SIGNABLE above
    // survives it.
    if !flags.name_only && !preview {
        if v.flags & 0x2 != 0 {
            keyed("ITEM_CONJURED", &[], WHITE, false)?;
        }
        let bound = inst.is_some_and(|i| i.already_bound);
        if let Some(key) = bind_key(v, bound, flags.requester.passes_token_bind_gate()) {
            keyed(key, &[], WHITE, false)?;
        }
        if let Some((key, args)) = uniqueness_line(v) {
            keyed(key, &args, WHITE, false)?;
        }
        if v.start_quest != 0 {
            keyed("ITEM_STARTS_QUEST", &[], WHITE, false)?;
        }
        // LOCKED, red, until the instance carries UNLOCKED `0x4`.
        if v.lock_id != 0 && inst.is_none_or(|i| i.flags & 0x4 == 0) {
            keyed("LOCKED", &[], RED, false)?;
        }
    }
    // The slot | type line, or for a bag the CONTAINER_SLOTS line in its seat. The type cell is
    // hidden for cloaks (16) and display-hidden subclasses. The cells recolor independently: a
    // proficiency miss (`[class]` bit `1 << subclass`; a class with no mask never reds) reds the
    // type, or the slot when a weapon's alternate subclass is proficient; an off-hand weapon (22)
    // without Dual Wield reds the slot. The bag gate is `InventoryType == 18` alone, never the slot
    // count. Quivers and ammo pouches are 18 too, so 27 is dead (maps to no slot).
    if v.inventory_type == 18 {
        // `%s` is the subclass DisplayName the type cell reads ("8 Slot Quiver"); a subclass
        // without one prints no line at all, and displayFlags bit 0 is not read here.
        if let Some(name) = v.sub_class_display.as_deref() {
            keyed(
                "CONTAINER_SLOTS",
                &[Arg::D(v.container_slots.into()), Arg::S(name)],
                WHITE,
                false,
            )?;
        }
    } else {
        // The slot cell: for `ItemClass == 6`, `ItemClass.dbc`'s own name ("Projectile"), the
        // column `GetItemInfo`'s itemType reads; else the key, so a bow reads "Ranged | Bow" and a
        // gun, whose key ships no string, "Gun" alone.
        let slot = if v.class == 6 {
            v.item_type.clone()
        } else {
            invtype_key(v.inventory_type).and_then(&get)
        };
        // The type cell: `ItemSubClass.dbc`'s DisplayName, app-resolved.
        let mut ty = if v.inventory_type == 16 || v.hide_subclass {
            None
        } else {
            v.sub_class_display.as_deref()
        };
        let mut left_red = false;
        let mut right_red = false;
        if let Some(mask) = req.proficiency(v.class) {
            if mask & (1 << v.subclass) == 0 {
                let alt_ok =
                    v.class == 2 && v.proficiency_alt.is_some_and(|a| mask & (1 << a) != 0);
                if alt_ok {
                    left_red = true;
                } else if v.class == 2 {
                    right_red = true;
                } else {
                    // A scaling plate or mail piece reads as the armor a flagged class may wear
                    // until it learns the heavier kind, unred (`0x6288b7`..`0x628974`).
                    match scaling_armor_alternate(v, rows, req.class_flags(), mask) {
                        Some(alt) => {
                            if let Some(name) = v.scaling_armor_names[alt as usize - 2].as_deref() {
                                ty = Some(name);
                            }
                        }
                        None => right_red = true,
                    }
                }
            }
        }
        if v.inventory_type == 22 && !req.can_dual_wield() {
            left_red = true;
        }
        match (slot, ty) {
            (Some(s), Some(t)) => add2(
                (s, req_color(!left_red)),
                (t.to_string(), req_color(!right_red)),
            )?,
            (Some(s), None) => add((s, req_color(!left_red)))?,
            // No slot name: the type stands alone, keeping its own colour.
            (None, Some(t)) => add((t.to_string(), req_color(!right_red)))?,
            _ => {}
        }
    }
    // p4's second cut: damage through the enchant family. The slot/type cell between the two cuts
    // always prints.
    let mut feral_ap: Option<i64> = None;
    let mut use_enchant = None;
    if !flags.name_only {
        // The damage block: per slot, a key picked by school (non-zero), ammo (`ItemClass == 6`
        // alone) and, on the no-school non-ammo leaf only, single (`floor(min) == ceil(max)`);
        // every emitted slot after the first takes `PLUS_`.
        let mut first = true;
        let mut dps_acc = 0.0f32;
        // A scaling weapon's damage bit replaces the blocks with its level's band over the delay,
        // truncated, and the speed on every class (`0x628a39`..`0x628b51`).
        let scaled_band = rows.1.filter(|_| mask & 0x7e00 != 0);
        if let Some(row) = scaled_band {
            let (mut min, mut max) = row.damage(mask);
            if v.delay_ms != 0 {
                let delay = f64::from(v.delay_ms as i32);
                let ms = f64::from(0.001_f32);
                min = (f64::from(min) * delay * ms) as f32;
                max = (ms * (delay * f64::from(max))) as f32;
            }
            dps_acc = (min + max) * 0.5;
            if let Some(t) = get("DAMAGE_TEMPLATE") {
                let line = fill(&t, &[Arg::D(min as i64), Arg::D(max as i64)]);
                let word = get("SPEED").unwrap_or_default();
                let secs = f64::from(v.delay_ms as i32) * f64::from(0.001_f32);
                add2((line, WHITE), (format!("{word} {secs:.2}"), WHITE))?;
            }
            first = false;
        }
        for &(min, max, school) in v
            .damages
            .iter()
            .take(if scaled_band.is_some() { 0 } else { 5 })
        {
            // The biased floor and ceil, not rounding: 38.7-85.7 reads "38 - 86".
            let (lo, hi) = (floor_min(min), ceil_max(max));
            // A slot is emitted iff either rounded bound is nonzero.
            if lo == 0 && hi == 0 {
                continue;
            }
            // The school number picks the arm; a missing `SPELL_SCHOOL%d_CAP` fills its hole empty.
            let school_name = school_key(school).and_then(|k| get(&k)).unwrap_or_default();
            // The rounded bounds' mean, not per second whatever `AMMO_DAMAGE_TEMPLATE` says: an
            // arrow of 1-2 reads "Adds 1.5 damage per second".
            let avg = f64::from((lo + hi) as f32 * 0.5);
            let plus = |k: &str| {
                if first {
                    k.to_string()
                } else {
                    format!("PLUS_{k}")
                }
            };
            let (key, args): (String, Vec<Arg<'_>>) = if school != 0 {
                if v.class == 6 {
                    (
                        plus("AMMO_SCHOOL_DAMAGE_TEMPLATE"),
                        vec![Arg::F(avg), Arg::S(&school_name)],
                    )
                } else {
                    (
                        plus("DAMAGE_TEMPLATE_WITH_SCHOOL"),
                        vec![Arg::D(lo.into()), Arg::D(hi.into()), Arg::S(&school_name)],
                    )
                }
            } else if v.class == 6 {
                (plus("AMMO_DAMAGE_TEMPLATE"), vec![Arg::F(avg)])
            } else if lo == hi {
                (plus("SINGLE_DAMAGE_TEMPLATE"), vec![Arg::D(lo.into())])
            } else {
                (
                    plus("DAMAGE_TEMPLATE"),
                    vec![Arg::D(lo.into()), Arg::D(hi.into())],
                )
            };
            // Speed rides a weapon's first emitted line only: the literal `"%s %.2f"` over
            // `Delay × 0.001`, with only the word a key.
            let speed = (first && v.class == 2).then(|| {
                let word = get("SPEED").unwrap_or_default();
                let secs = f64::from(v.delay_ms) * f64::from(0.001_f32);
                format!("{word} {secs:.2}")
            });
            // White in both cells, even for an unusable item.
            if let Some(t) = get(&key) {
                let line = (fill(&t, &args), WHITE);
                match speed {
                    Some(s) => add2(line, (s, WHITE))?,
                    None => add(line)?,
                }
            }
            // DPS sums the raw floats of the emitted slots, not the printed bounds.
            dps_acc += (max + min) * 0.5;
            first = false;
        }
        // DPS needs an emitted line and `ItemClass == 2`, so ammunition has none.
        if !first && v.class == 2 {
            // The precision is `DPS_TEMPLATE`'s own; the reference has no divide-by-zero guard
            // either.
            let secs = f64::from(v.delay_ms) * f64::from(0.001_f32);
            keyed(
                "DPS_TEMPLATE",
                &[Arg::F(f64::from(dps_acc) / secs)],
                WHITE,
                false,
            )?;
        }
        // A scaling armor bit prints its level's armor, 0 without a row (`0x628fc4`).
        if mask & 0xf8_01e0 != 0 {
            let armor = rows.1.map_or(0, |r| r.armor(mask));
            keyed("ARMOR_TEMPLATE", &[Arg::D(armor.into())], WHITE, false)?;
        } else if v.armor as i32 > 0 {
            // Green with an armor damage modifier above 0, bonus armor (`0x629089`).
            let color = if v.armor_damage_modifier > 0.0 {
                GREEN
            } else {
                WHITE
            };
            keyed("ARMOR_TEMPLATE", &[Arg::D(v.armor.into())], color, false)?;
        }
        if v.block > 0 {
            keyed(
                "SHIELD_BLOCK_TEMPLATE",
                &[Arg::D(v.block.into())],
                WHITE,
                false,
            )?;
        }
        // Stats in the display order (4,3,7,5,6,1,0, then 8,9,2,10, which name no line), not wire
        // order (`0xa262f0`).
        const STAT_DISPLAY_ORDER: [u32; 7] = [4, 3, 7, 5, 6, 1, 0];
        if mask == 0 {
            for &want in &STAT_DISPLAY_ORDER {
                for &(t, val) in &v.stats {
                    if t != want || val == 0 {
                        continue;
                    }
                    // The sign fills the template's `%c` (`"%c%d Agility"`).
                    let Some(key) = stat_key(t) else { continue };
                    let sign = if val > 0 { "+" } else { "-" };
                    keyed(key, &[Arg::S(sign), Arg::D(val.abs().into())], WHITE, false)?;
                }
            }
        } else if let Some(d) = rows.0 {
            // A scaling item's: per display stat, the first slot naming it whose share of the
            // level's budget is nonzero, wrapped (`0x62915b`..`0x62928b`).
            let budget = rows.1.map_or(0, |r| r.budget(mask));
            for &want in &STAT_DISPLAY_ORDER {
                let hit = d.stat_ids.iter().zip(&d.bonuses).find_map(|(&t, &bonus)| {
                    let val = crate::script::item_scaling::share(budget, bonus);
                    (bonus != 0 && val != 0 && t == want as i32).then_some(val)
                });
                let (Some(val), Some(key)) = (hit, stat_key(want)) else {
                    continue;
                };
                let sign = if val > 0 { "+" } else { "-" };
                keyed(key, &[Arg::S(sign), Arg::D(val.abs().into())], WHITE, true)?;
            }
        }
        // Six equal non-zero resistances print the ALL line; otherwise one line per non-zero
        // school, Holy excluded. Field `i` is school `i + 1`.
        let first_res = v.resistances[0];
        if first_res != 0 && v.resistances.iter().all(|&r| r == first_res) {
            let sign = if first_res > 0 { "+" } else { "-" };
            keyed(
                "ITEM_RESIST_ALL",
                &[Arg::S(sign), Arg::D(first_res.abs().into())],
                WHITE,
                false,
            )?;
        } else {
            // The builder's order, not field order: the builder walks 1..5 reading school 6 for 1,
            // so Arcane comes first and Holy is displaced rather than tested.
            const RESIST_EMIT_ORDER: [u32; 5] = [6, 2, 3, 4, 5];
            for school in RESIST_EMIT_ORDER {
                let r = v.resistances[school as usize - 1];
                if r == 0 {
                    continue;
                }
                let sign = if r > 0 { "+" } else { "-" };
                let school = school_key(school).and_then(|k| get(&k)).unwrap_or_default();
                keyed(
                    "ITEM_RESIST_SINGLE",
                    &[Arg::S(sign), Arg::D(r.abs().into()), Arg::S(&school)],
                    WHITE,
                    false,
                )?;
            }
        }
        // The socket walk (`0x6277f0`): an item object or a link block walks its twelve enchant
        // slots, a bare template prints its sockets, then the placeholder for a random roll; a
        // wrapped gift shows neither.
        match inst {
            Some(i) if i.flags & 0x8 == 0 => use_enchant = socket_lines(lua, this, v, i, &get)?,
            Some(_) => {}
            None => {
                for &color in &v.socket_colors {
                    if let Some(name) = socket_color_name(color) {
                        empty_socket(lua, this, Some(name), GRAY, &get)?;
                    }
                }
                if let Some(bonus) = &v.socket_bonus_name {
                    keyed("ITEM_SOCKET_BONUS", &[Arg::S(bonus)], GRAY, false)?;
                }
                if v.random_property != 0 || v.random_suffix != 0 {
                    keyed("ITEM_RANDOM_ENCHANT", &[], GREEN, false)?;
                }
            }
        }
        // The druid's feral attack power off a main-hand weapon's DPS above 54.81 (`0x61a8f0`).
        // A gem's own line (`0x6277f0`): its socket enchant's name, white, red while its required
        // skill is short, gray when it is to be destroyed; then a meta gem's condition lines
        // (`0x62a994`).
        if v.gem_properties != 0 && !preview {
            if let Some(name) = v.gem.as_ref().and_then(|g| g.enchant_name.clone()) {
                let skill_ok = v.required_skill == 0
                    || req
                        .skill(v.required_skill)
                        .is_some_and(|have| have >= v.required_skill_rank);
                let color = if destroy_gem {
                    GRAY
                } else {
                    req_color(skill_ok)
                };
                add((name, color))?;
            }
            if let Some(cond) = v.gem.as_ref().and_then(|g| g.condition.as_ref()) {
                let counts =
                    crate::script::socket::equipped_gem_counts(&crate::script::model_mut_of(lua));
                let (text, _) = super::sockets::condition_text(cond, counts, false, &get);
                if !text.is_empty() {
                    addw((text, WHITE))?;
                }
            }
        }
        if req.class_id() == 11
            && v.class == 2
            && matches!(v.inventory_type, 13 | 17 | 21 | 22)
            && v.delay_ms != 0
        {
            let dps = f64::from(dps_acc) / (f64::from(v.delay_ms) * f64::from(0.001_f32));
            let cut = f64::from(54.81_f32);
            if dps > cut {
                feral_ap = Some(((dps - cut) * 14.0 + 0.5).floor() as i64);
            }
        }
    }
    if preview {
        // The socket preview prints no durability or duration (`0x6277f0`).
    } else if let Some((cur, max)) = inst.and_then(|i| i.durability).filter(|&(_, max)| max > 0) {
        // Red only when broken.
        let color = if cur == 0 { RED } else { WHITE };
        keyed(
            "DURABILITY_TEMPLATE",
            &[Arg::D(cur.into()), Arg::D(max.into())],
            color,
            false,
        )?;
    } else if v.max_durability > 0 {
        let full = i64::from(v.max_durability);
        keyed(
            "DURABILITY_TEMPLATE",
            &[Arg::D(full), Arg::D(full)],
            WHITE,
            false,
        )?;
    }
    // ITEM_DURATION, the item's own expiry: after durability, before ITEM_COOLDOWN_TIME, through
    // the ladder. Its prefix ships no `_P1` twin, so every count reads "days" or "hrs"
    // (`GlobalStrings.lua:2401-2404`). The reference's formatter takes a dword, so a timer past
    // 49.7 days saturates here; no 1.12 item lasts past a fortnight.
    if let Some(ms) = inst.and_then(|i| i.duration_ms).filter(|_| !preview) {
        let ms = u32::try_from(ms).unwrap_or(u32::MAX);
        if let Some(line) = duration_text(ms, "ITEM_DURATION", true, &get) {
            add((line, WHITE))?;
        }
    }
    if !preview
        && v.allowable_class > 0
        && (v.allowable_class & full_mask(&CLASS_NAMES)) != full_mask(&CLASS_NAMES)
    {
        let list: Vec<&str> = CLASS_NAMES
            .iter()
            .filter(|&&(id, _)| v.allowable_class & (1 << (id - 1)) != 0)
            .map(|&(id, n)| crate::locale::class_name(id).unwrap_or(n))
            .collect();
        if !list.is_empty() {
            let class_id = req.class_id();
            let ok = class_id > 0 && v.allowable_class & (1 << (class_id - 1)) != 0;
            keyed(
                "ITEM_CLASSES_ALLOWED",
                &[Arg::S(&list.join(", "))],
                req_color(ok),
                false,
            )?;
        }
    }
    if !preview
        && v.allowable_race > 0
        && (v.allowable_race & full_mask(&RACE_NAMES)) != full_mask(&RACE_NAMES)
    {
        let list: Vec<&str> = RACE_NAMES
            .iter()
            .filter(|&&(id, _)| v.allowable_race & (1 << (id - 1)) != 0)
            .map(|&(id, n)| crate::locale::race_name(id).unwrap_or(n))
            .collect();
        if !list.is_empty() {
            let race_id = req.race_id();
            let ok = race_id > 0 && v.allowable_race & (1 << (race_id - 1)) != 0;
            keyed(
                "ITEM_RACES_ALLOWED",
                &[Arg::S(&list.join(", "))],
                req_color(ok),
                false,
            )?;
        }
    }
    // A scaling item with a distribution prints its range and the shown level, red outside the
    // range (`0x6277f0`, `ITEM_LEVEL_RANGE_CURRENT`); otherwise only a required level above 1.
    if let (Some(d), Some(s)) = (rows.0, scaled) {
        let required = v.required_level as i32;
        let level = req.level() as i32;
        keyed(
            "ITEM_LEVEL_RANGE_CURRENT",
            &[
                Arg::D(required.max(1).into()),
                Arg::D(d.max_level.into()),
                Arg::D(s.level.into()),
            ],
            req_color(level >= required && level <= d.max_level),
            false,
        )?;
    } else if v.required_level > 1 {
        keyed(
            "ITEM_MIN_LEVEL",
            &[Arg::D(v.required_level.into())],
            req_color(req.level() >= v.required_level),
            false,
        )?;
    }
    // `showItemLevel` (`0x62b1ad`): ItemClass 2, 4, 5 and 6 (weapon, armor, reagent, projectile,
    // `0x62b1cf`) take `ITEM_LEVEL` under the level line, which it follows whether or not printed.
    if show_item_level && matches!(v.class, 2 | 4 | 5 | 6) {
        keyed("ITEM_LEVEL", &[Arg::D(v.item_level.into())], WHITE, false)?;
    }
    // The requirement lines, which the socket preview cuts (`0x62b242`); the level lines stay.
    if !preview {
        let facts = ReqFacts {
            known_spell,
            taught_known,
            rated,
            purchase_group,
            player,
        };
        requirement_lines(&get, &keyed, &add, v, &req, facts)?;
    }
    // The green stat lines (`0x6277f0`): the feral line, then each rating stat in wire order as the
    // ON_EQUIP prefix and its `ITEM_MOD_*` text, joined by the literal `"%s %s"`.
    if let (Some(ap), Some(t)) = (feral_ap, get("FERAL_DRUID_ITEM_AP")) {
        addw((fill(&t, &[Arg::D(ap)]), GREEN))?;
    }
    if mask != 0 {
        // A scaling item's rating stats off its level's budget, in distribution order and
        // wrapped, then its spell power bit (`0x62bbda`..`0x62be06`).
        if let (Some(d), Some(prefix)) = (rows.0, get("ITEM_SPELL_TRIGGER_ONEQUIP")) {
            let budget = rows.1.map_or(0, |r| r.budget(mask));
            for (&t, &bonus) in d.stat_ids.iter().zip(&d.bonuses) {
                let val = crate::script::item_scaling::share(budget, bonus);
                if bonus == 0 || val == 0 {
                    continue;
                }
                let Some(template) = u32::try_from(t).ok().and_then(rating_key).and_then(&get)
                else {
                    continue;
                };
                addw((format!("{prefix} {}", rating_text(&template, val)), GREEN))?;
            }
        }
        let power = rows.1.map_or(0, |r| r.spell_power());
        if mask & 0x8000 != 0 && power != 0 {
            if let (Some(t), Some(prefix)) = (
                get("ITEM_MOD_SPELL_POWER"),
                get("ITEM_SPELL_TRIGGER_ONEQUIP"),
            ) {
                let text = fill(&t, &[Arg::D(power.into())]);
                addw((format!("{prefix} {text}"), GREEN))?;
            }
        }
    } else if let Some(prefix) = get("ITEM_SPELL_TRIGGER_ONEQUIP") {
        for &(t, val) in &v.stats {
            let Some(template) = rating_key(t).and_then(&get) else {
                continue;
            };
            if val == 0 {
                continue;
            }
            add((format!("{prefix} {}", rating_text(&template, val)), GREEN))?;
        }
    }
    // Green, wrapped spell lines, each followed by its white charges line: the prefix key, the
    // app-resolved text and the cooldown joined by the literals `"%s %s"` and `"%s %s %s"`.
    let object_guid = match flags.charges {
        ChargeSource::Object => inst.filter(|i| i.is_object).map_or(0, |i| i.guid),
        ChargeSource::Left(guid) | ChargeSource::FirstUse(guid) => guid,
        ChargeSource::Block(_) | ChargeSource::Carried(_) | ChargeSource::Hidden => 0,
    };
    let object = (object_guid != 0)
        .then(|| crate::script::read_live(|l| l.item_object_charges(object_guid)).flatten())
        .flatten();
    for line in &v.spell_lines {
        let key = match line.trigger {
            0 => Some("ITEM_SPELL_TRIGGER_ONUSE"),
            1 => Some("ITEM_SPELL_TRIGGER_ONEQUIP"),
            2 => Some("ITEM_SPELL_TRIGGER_ONPROC"),
            6 => continue,
            // Triggers 3, 4 and 5 take no prefix (`0x62c1f7`).
            _ => None,
        };
        let mut text = match key {
            Some(key) => {
                let Some(prefix) = get(key) else { continue };
                format!("{prefix} {}", line.text)
            }
            None => line.text.clone(),
        };
        if line.cooldown_ms > 0 {
            if let Some(cd) = two_unit_text(line.cooldown_ms, "ITEM_COOLDOWN_TOTAL", &get) {
                text = format!("{text} {cd}");
            }
        }
        addw((text, GREEN))?;
        // The template decides whether the line shows, the source what number it shows.
        if matches!(line.charges, 0 | -1) {
            continue;
        }
        let held = object.as_ref();
        let n = match flags.charges {
            ChargeSource::Hidden => continue,
            ChargeSource::Block(n) => n,
            ChargeSource::Left(_) => held.map_or(line.charges, |o| o.left),
            ChargeSource::Carried(item) => crate::script::read_live(|l| l.item_type_charges(item))
                .flatten()
                .map_or(line.charges, |n| n as i32),
            ChargeSource::FirstUse(_) => match held {
                Some(o) => match o.first_use {
                    Some(n) => n,
                    None => continue,
                },
                None => line.charges,
            },
            ChargeSource::Object => held.map_or(line.charges, |o| {
                // A running cooldown makes the source pass a block (`0x62e2d9`, `0x62f659`).
                if flags.cooldown_ms > 0 {
                    o.left
                } else {
                    o.spells.get(usize::from(line.index)).copied().unwrap_or(0)
                }
            }),
        };
        let charges = match n.unsigned_abs() {
            0 => get("ITEM_SPELL_CHARGES_NONE"),
            n => charges_phrase(n, &get),
        };
        if let Some(charges) = charges {
            add((charges, WHITE))?;
        }
    }
    if let Some(enchant) = use_enchant {
        use_enchant_lines(lua, this, &enchant, &req, &get)?;
    }
    // The set block, above p4's cut: a blank gold line, the gold "name (worn/total)" header, the
    // set's skill line, the members (a worn one cream under its own name, else gray; one still in
    // flight waits), a second blank, then the bonuses sorted by threshold, green when the skill is
    // met and enough are worn. A met bonus is ITEM_SET_BONUS, the text alone; only an unmet one is
    // ITEM_SET_BONUS_GRAY, with its count.
    if let Some(set) = set_view.as_ref().filter(|_| !preview) {
        let count = count_set(v.item_set, &set.members, &worn);
        addw((SET_SPACER.into(), GOLD))?;
        keyed(
            "ITEM_SET_NAME",
            &[
                Arg::S(&set.name),
                Arg::D(count.worn as i64),
                Arg::D(count.total as i64),
            ],
            GOLD,
            false,
        )?;
        let skill_met = set.required_skill == 0 || {
            let have = req.skill(set.required_skill).unwrap_or(0);
            have >= set.required_skill_rank
        };
        if let Some(skill) = &set.required_skill_name {
            let color = req_color(skill_met);
            if set.required_skill_rank > 0 {
                let args = [Arg::S(skill), Arg::D(set.required_skill_rank.into())];
                keyed("ITEM_MIN_SKILL", &args, color, false)?;
            } else {
                keyed("ITEM_REQ_SKILL", &[Arg::S(skill)], color, false)?;
            }
        }
        // The two-space indent is the literal `"  %s"`, not a key.
        for (member, piece) in set.members.iter().zip(&count.members) {
            match piece {
                Some(name) => add((format!("  {name}"), CREAM))?,
                None => {
                    let Some(name) = &member.name else { continue };
                    add((format!("  {name}"), GRAY))?;
                }
            }
        }
        addw((SET_SPACER.into(), GOLD))?;
        let mut bonuses: Vec<&(u32, String)> = set.bonuses.iter().collect();
        bonuses.sort_by_key(|&&(threshold, _)| threshold);
        for &(threshold, ref text) in bonuses {
            if skill_met && count.worn as u32 >= threshold {
                keyed("ITEM_SET_BONUS", &[Arg::S(text)], GREEN, true)?;
            } else {
                let args = [Arg::D(threshold.into()), Arg::S(text)];
                keyed("ITEM_SET_BONUS_GRAY", &args, GRAY, true)?;
            }
        }
    }
    // The remaining cooldown, white and unwrapped, after the set block (`0x62ce24`-`0x62ce82`).
    if flags.cooldown_ms > 0 && !preview {
        if let Some(line) = two_unit_text(flags.cooldown_ms, "ITEM_COOLDOWN_TIME", &get) {
            add((line, WHITE))?;
        }
    }
    // p4's early return: compact falls through, lays out and returns, so nothing from the rest of
    // the builder runs: flavor text, creator, open or read line, money.
    if flags.name_only {
        return Ok(());
    }
    if !v.description.is_empty() {
        addw((format!("\"{}\"", v.description), GOLD))?;
    }
    // The reference gates the instance lines on an item object. Here only a template source
    // (`None`) skips them, so a link, loot, mail or auction hover, which has an instance but no
    // object, still reaches READABLE.
    if let Some(inst) = inst {
        // The creator line, white: ITEM_WRITTEN_BY for a letter, else ITEM_CREATED_BY, green by its
        // own `|cff00ff00`. A wrapped instance (`0x8`) takes ITEM_WRAPPED_BY off
        // `ITEM_FIELD_GIFTCREATOR` in the reference; that is not built, so a wrapped instance
        // prints no creator line.
        if inst.flags & 0x8 == 0 && inst.socket_preview.is_none() {
            if let Some(name) = &inst.creator {
                let key = if inst.has_text {
                    "ITEM_WRITTEN_BY"
                } else {
                    "ITEM_CREATED_BY"
                };
                keyed(key, &[Arg::S(name)], WHITE, false)?;
            }
        }
        // One green line, OPENABLE winning. Openable: a p6=0 source and either the loot flag `0x4`
        // behind its lock gate (a lock needs UNLOCKED) or a wrapped gift (`0x200` and WRAPPED
        // `0x8`). Readable: PageText or the letter text. The lock gate is the line's only: the
        // click tests the bare flag (`ItemInfo::opens_loot`), and READABLE wins there.
        let openable = inst.openable_source
            && ((v.flags & 0x4 != 0 && (v.lock_id == 0 || inst.flags & 0x4 != 0))
                || (v.flags & 0x200 != 0 && inst.flags & 0x8 != 0));
        if openable {
            keyed("ITEM_OPENABLE", &[], GREEN, false)?;
        } else if v.page_text != 0 || inst.has_text {
            keyed("ITEM_READABLE", &[], GREEN, false)?;
        }
        // The equipment-set line (`0x62d35a`-`0x62d3fc`): with `equipmentManager` on and
        // `dontShowEquipmentSetsOnItems` off, the sets holding this item, wrapped.
        if inst.guid != 0 {
            let list = {
                let model = crate::script::model_mut_of(lua);
                let on = |n: &str| {
                    model
                        .cvars
                        .get(n)
                        .is_some_and(|c| crate::script::cvars::sstr_to_int(&c.value) != 0)
                };
                (on("equipmentmanager") && !on("dontshowequipmentsetsonitems"))
                    .then(|| {
                        equipment_set_list(
                            &model.equipment_manager.sets,
                            inst.guid,
                            &get("PLAYER_LIST_DELIMITER").unwrap_or_default(),
                        )
                    })
                    .flatten()
            };
            if let Some(list) = list {
                keyed("EQUIPMENT_SETS", &[Arg::S(&list)], GOLD, true)?;
            }
        }
    }
    // The trade lines (`0x6277f0`): an open refund window's countdown, which takes the money
    // block's place, then a bound item's trade window.
    let mut refundable = false;
    if let Some(inst) = inst.filter(|i| i.guid != 0) {
        let (refund_left, trade_left) = {
            let model = crate::script::model_mut_of(lua);
            let enchanted = inst
                .enchants
                .iter()
                .any(|e| matches!(e.slot, 0 | 2 | 3 | 6));
            crate::script::refund::ask_if_unrecorded(&model, inst.guid);
            let refund =
                crate::script::refund::seconds_left(&model, inst.guid).filter(|_| !enchanted);
            let trade = inst
                .already_bound
                .then(|| crate::script::refund::bound_trade_left(&model, inst.guid))
                .flatten();
            (refund, trade)
        };
        for (left, key) in [
            (refund_left, "REFUND_TIME_REMAINING"),
            (trade_left, "BIND_TRADE_TIME_REMAINING"),
        ] {
            let Some(left) = left else { continue };
            if let (Some(time), Some(t)) = (window_text(left, &get), get(key)) {
                add((" ".into(), GOLD))?;
                addw((fill(&t, &[Arg::S(&time)]), REFUND_BLUE))?;
            }
        }
        refundable = refund_left.is_some();
    }
    if refundable {
        return Ok(());
    }
    add_sell_price(lua, this, v, flags.sell)
}

/// A trade or refund window's time left (`0x6277f0`): `INT_SPELL_DURATION`'s largest unit, except
/// that 61 minutes to under two hours reads "1 hour" and the minutes past it.
/// A keyed line: GlobalStrings key, its arguments, colour and wrap.
type Keyed<'a> = dyn Fn(&str, &[Arg<'_>], [f32; 4], bool) -> mlua::Result<()> + 'a;

/// What the requirement block reads besides the template and the player's requirement state.
struct ReqFacts {
    /// The required spell or a higher rank is known.
    known_spell: bool,
    /// The taught spell is known to its learner.
    taught_known: bool,
    /// The open merchant's rating demand, bracket and check.
    rated: Option<(u32, i32, bool)>,
    /// The open merchant's purchase group name and whether the player owns any item in it.
    purchase_group: Option<(String, bool)>,
    /// The player's PvP team and sex, which name a required honor rank.
    player: Option<(i8, bool)>,
}

/// The requirement block (`0x62b242`..`0x62b956`).
fn requirement_lines(
    get: &dyn Fn(&str) -> Option<String>,
    keyed: &Keyed<'_>,
    add: &dyn Fn((String, [f32; 4])) -> mlua::Result<()>,
    v: &ItemTemplateView,
    req: &impl crate::script::ReqFields,
    facts: ReqFacts,
) -> mlua::Result<()> {
    let ReqFacts {
        known_spell,
        taught_known,
        rated,
        purchase_group,
        player,
    } = facts;
    if v.required_skill != 0 {
        let have = req.skill(v.required_skill);
        let color = req_color(have.is_some_and(|h| h >= v.required_skill_rank));
        // Flag `0x40000` prospects and `0x20000000` mills: their line only once the skill has a
        // value (`0x62b2a2`); every other item its skill line.
        let gather = if v.flags & 0x4_0000 != 0 {
            Some("ITEM_PROSPECTABLE")
        } else if v.flags & 0x2000_0000 != 0 {
            Some("ITEM_MILLABLE")
        } else {
            None
        };
        match (gather, &v.required_skill_name) {
            (Some(key), _) if have.is_some_and(|h| h > 0) => keyed(key, &[], color, false)?,
            (Some(_), _) | (None, None) => {}
            (None, Some(skill)) if v.required_skill_rank > 0 => {
                let args = [Arg::S(skill), Arg::D(v.required_skill_rank.into())];
                keyed("ITEM_MIN_SKILL", &args, color, false)?;
            }
            (None, Some(skill)) => keyed("ITEM_REQ_SKILL", &[Arg::S(skill)], color, false)?,
        }
    }
    if taught_known {
        keyed("ITEM_SPELL_KNOWN", &[], RED, false)?;
    }
    if let Some(name) = v
        .required_spell_name
        .as_ref()
        .filter(|_| v.required_spell != 0)
    {
        keyed(
            "ITEM_REQ_SKILL",
            &[Arg::S(name)],
            req_color(known_spell),
            false,
        )?;
    }
    // The honor rank by `PVP_RANK_<rank>_<team>`, the player's gendered text, red below the
    // highest rank held (`0x62b57b`).
    if let (Ok(rank @ 1..), Some((team, female))) = (u8::try_from(v.required_honor_rank), player) {
        let title = crate::script::pvp::rank_title(
            &|key: &str| get(key).filter(|s| !s.is_empty()),
            crate::script::pvp::RankTitle {
                rank: i32::from(rank),
                team,
                female,
            },
        );
        if let Some(title) = title {
            let ok = req.honor_rank() >= rank;
            keyed("ITEM_REQ_SKILL", &[Arg::S(&title)], req_color(ok), false)?;
        }
    }
    // The merchant's arena rating by bracket: 2 the 5v5 key, 1 the 3v3, else the plain one.
    if let Some((rating, bracket, met)) = rated {
        let key = match bracket {
            2 => "ITEM_REQ_ARENA_RATING_5V5",
            1 => "ITEM_REQ_ARENA_RATING_3V3",
            _ => "ITEM_REQ_ARENA_RATING",
        };
        keyed(key, &[Arg::D(rating.into())], req_color(met), false)?;
    }
    // The merchant's purchase group requirement (`0x62b727`..`0x62b7b5`): calls `0x754a20` with
    // flag `8` (`0x7546f0` adds `0x247`, searching equipped items, bags, backpack, bank, keyring
    // and currency); normal colour when any item in the group is held, red otherwise.
    if let Some((name, owned)) = purchase_group {
        keyed(
            "ITEM_REQ_PURCHASE_GROUP",
            &[Arg::S(&name)],
            req_color(owned),
            false,
        )?;
    }
    // The medal, `PVP_MEDAL<n>` inside ITEM_REQ_SKILL, red unless held (`0x62b7e3`).
    if v.required_city_rank != 0 {
        let medal = get(&format!("PVP_MEDAL{}", v.required_city_rank));
        if let Some(medal) = medal {
            let ok = super::super::item_stats::has_medal(req, v.required_city_rank);
            keyed("ITEM_REQ_SKILL", &[Arg::S(&medal)], req_color(ok), false)?;
        }
    }
    if let Some(rep) = &v.required_rep_line {
        // Red below the required rank (`[+0x58]`); an unfed faction reads as unmet.
        let rank = req.rep_rank(v.required_rep_faction);
        add((
            rep.clone(),
            req_color(u32::from(rank) >= v.required_rep_rank),
        ))?;
    }
    Ok(())
}

fn window_text(left: i64, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let left = u32::try_from(left).ok()?;
    if !(3660..7200).contains(&left) {
        return duration_text(left.saturating_mul(1000), "INT_SPELL_DURATION", false, get);
    }
    let hours = plural_template("INT_SPELL_DURATION_HOURS", 1, get)?.replacen("%d", "1", 1);
    let n = (left - 3600) / 60;
    let minutes =
        plural_template("INT_SPELL_DURATION_MIN", n, get)?.replacen("%d", &n.to_string(), 1);
    let delimiter = get("TIME_UNIT_DELIMITER").unwrap_or_default();
    Some(format!("{hours}{delimiter}{minutes}"))
}

/// The money block, the builder's last lines (`0x62d71b..0x62d8ef`): nothing in repair mode
/// (cursor mode 17) or for a `skipSellPrice` source, else `OnTooltipAddMoney(cost, maxcost)` with
/// no merchant check. At price 0 an item object outside the worn slots prints ITEM_UNSELLABLE,
/// only while a vendor is open (`0x62d823`). The charge scaling `0x62d772` is not built.
fn add_sell_price(lua: &Lua, this: &Table, v: &ItemTemplateView, sell: Sell) -> mlua::Result<()> {
    if sell == Sell::Skip {
        return Ok(());
    }
    let (repairing, merchant_open) = {
        let model = crate::script::model_mut_of(lua);
        (
            crate::script::merchant::repair_mode(&model),
            super::super::merchant::merchant_open(&model),
        )
    };
    if repairing {
        return Ok(());
    }
    let price = u64::from(v.sell_price);
    if price == 0 {
        if merchant_open && matches!(sell, Sell::Object { worn: false, .. }) {
            if let Some(t) = crate::strings::global(lua, "ITEM_UNSELLABLE") {
                append_line(lua, this, (t, WHITE), None, false)?;
            }
        }
        return Ok(());
    }
    let (cost, max) = match sell {
        Sell::Skip => return Ok(()),
        Sell::Object {
            stack, repair_cost, ..
        } => {
            let repair = u64::from(repair_cost);
            let unit = if repair < price { price - repair } else { 1 };
            (unit * u64::from(stack.max(1)), None)
        }
        Sell::Block { stack, max } => (
            price * u64::from(stack),
            max.filter(|&m| m > stack).map(|m| price * u64::from(m)),
        ),
    };
    let h = crate::script::object::frame_handle_of(lua, this)?;
    super::fire_add_money(lua, h, cost, max);
    Ok(())
}

/// A temporary enchant's name with its countdown: `ITEM_ENCHANT_TIME_LEFT_<unit>`, its `_P1` twin
/// picked by [`plural_template`]. Two holes, the name then the count, so not `duration_text`;
/// `None` when the install lacks the family, and the caller draws no line.
pub(super) fn enchant_time_left(
    name: &str,
    ms: u64,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let (suffix, n) = time_bucket(ms);
    let template = plural_template(&format!("ITEM_ENCHANT_TIME_LEFT_{suffix}"), n, get)?;
    Some(fill(&template, &[Arg::S(name), Arg::D(i64::from(n))]))
}

/// The reference's time-text unit and count: the largest unit that fits, the count ceiled for days,
/// hours and minutes (all seven callers pass `roundUp` 1) and truncated for seconds.
fn time_bucket(ms: u64) -> (&'static str, u32) {
    const SEC: u64 = 1_000;
    const MIN: u64 = 60 * SEC;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    let (suffix, n) = match ms {
        _ if ms >= DAY => ("DAYS", ms.div_ceil(DAY)),
        _ if ms >= HOUR => ("HOURS", ms.div_ceil(HOUR)),
        _ if ms >= MIN => ("MIN", ms.div_ceil(MIN)),
        _ => ("SEC", ms / SEC),
    };
    // The count is a dword in the reference; a timer long enough to overflow one does not exist.
    (suffix, u32::try_from(n).unwrap_or(u32::MAX))
}

/// `ITEM_SPELL_CHARGES` or its `_P1` twin, pushed for the enchant suffix and for the charges line;
/// zero charges have no phrase.
pub(super) fn charges_phrase(n: u32, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    if n == 0 {
        return None;
    }
    let template = plural_template("ITEM_SPELL_CHARGES", n, get)?;
    Some(fill(&template, &[Arg::D(i64::from(n))]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in string table, not the shipped wording: the tests check which key is reached and
    /// what fills it.
    fn table(key: &str) -> Option<String> {
        Some(
            match key {
                "ITEM_ENCHANT_TIME_LEFT_DAYS" => "<%s :: %d D>",
                "ITEM_ENCHANT_TIME_LEFT_DAYS_P1" => "<%s :: %d DD>",
                "ITEM_ENCHANT_TIME_LEFT_HOURS" => "<%s :: %d H>",
                "ITEM_ENCHANT_TIME_LEFT_HOURS_P1" => "<%s :: %d HH>",
                "ITEM_ENCHANT_TIME_LEFT_MIN" => "<%s :: %d M>",
                "ITEM_ENCHANT_TIME_LEFT_SEC" => "<%s :: %d S>",
                "ITEM_SPELL_CHARGES" => "<%d chg>",
                "ITEM_SPELL_CHARGES_P1" => "<%d chgs>",
                _ => return None,
            }
            .to_string(),
        )
    }

    /// The ladder: minutes and seconds have no `_P1` twin, so each reaches one key.
    #[test]
    fn enchant_countdown_buckets_and_rounding() {
        let t = |ms| enchant_time_left("Rockbiter", ms, &table);
        // Seconds truncate: 1900 ms is 1, not 2.
        assert_eq!(t(1_900).as_deref(), Some("<Rockbiter :: 1 S>"));
        assert_eq!(t(59_999).as_deref(), Some("<Rockbiter :: 59 S>"));
        // Minutes ceil: one second past 4 minutes already reads 5.
        assert_eq!(t(60_000).as_deref(), Some("<Rockbiter :: 1 M>"));
        assert_eq!(t(241_000).as_deref(), Some("<Rockbiter :: 5 M>"));
        // Hours ceil, and only the non-singular count takes the `_P1` key.
        assert_eq!(t(3_600_000).as_deref(), Some("<Rockbiter :: 1 H>"));
        assert_eq!(t(3_600_001).as_deref(), Some("<Rockbiter :: 2 HH>"));
        // Days ceil.
        assert_eq!(t(86_400_000).as_deref(), Some("<Rockbiter :: 1 D>"));
        assert_eq!(t(86_400_001).as_deref(), Some("<Rockbiter :: 2 DD>"));
        // The app drops an expired timer, but zero must not panic; it takes the plural arm, the
        // reference's plural-index rule.
        assert_eq!(t(0).as_deref(), Some("<Rockbiter :: 0 S>"));
    }

    #[test]
    fn a_missing_countdown_family_draws_nothing() {
        assert_eq!(enchant_time_left("Rockbiter", 60_000, &|_| None), None);
        assert_eq!(charges_phrase(3, &|_| None), None);
    }

    #[test]
    fn charges_phrase_picks_the_plural() {
        assert_eq!(charges_phrase(1, &table).as_deref(), Some("<1 chg>"));
        assert_eq!(charges_phrase(5, &table).as_deref(), Some("<5 chgs>"));
        assert_eq!(charges_phrase(0, &table), None);
    }

    fn limit(flags: u32) -> Option<crate::script::ItemLimitView> {
        Some(crate::script::ItemLimitView {
            category: 2,
            name: "Gems".into(),
            quantity: 3,
            flags,
        })
    }

    /// `0x627fb4`: every arm of the chain, each shadowing the ones after it.
    #[test]
    fn the_uniqueness_chain_prints_one_line_in_the_reference_order() {
        let line = |v: &ItemTemplateView| uniqueness_line(v).map(|(k, a)| (k.to_string(), a.len()));
        let full = ItemTemplateView {
            flags: FLAG_UNIQUE_EQUIPPED,
            max_count: 1,
            item_limit: limit(1),
            ..Default::default()
        };
        // Class 10 skips every arm.
        assert_eq!(
            line(&ItemTemplateView {
                class: 10,
                ..full.clone()
            }),
            None
        );
        // The flag beats MaxCount and the category.
        assert_eq!(line(&full), Some(("ITEM_UNIQUE_EQUIPPABLE".into(), 0)));
        // MaxCount beats the category.
        let counted = ItemTemplateView {
            flags: 0,
            ..full.clone()
        };
        assert_eq!(line(&counted), Some(("ITEM_UNIQUE".into(), 0)));
        let multiple = ItemTemplateView {
            max_count: 4,
            ..counted.clone()
        };
        let (key, args) = uniqueness_line(&multiple).unwrap();
        assert_eq!(key, "ITEM_UNIQUE_MULTIPLE");
        assert_eq!(args, [Arg::D(4)]);
    }

    /// `0x628091` is reached by a `MaxCount` of zero or below (signed, `0x62800b`); bit 0 of the
    /// row's flags picks the key, and the row fills name then quantity.
    #[test]
    fn a_limit_category_names_its_row_and_picks_the_key_by_bit_0() {
        for (max_count, flags, want) in [
            (0, 0, "ITEM_LIMIT_CATEGORY"),
            (0, 1, "ITEM_LIMIT_CATEGORY_MULTIPLE"),
            (u32::MAX, 0, "ITEM_LIMIT_CATEGORY"),
        ] {
            let v = ItemTemplateView {
                max_count,
                item_limit: limit(flags),
                ..Default::default()
            };
            let (key, args) = uniqueness_line(&v).unwrap();
            assert_eq!(key, want);
            assert_eq!(args, [Arg::S("Gems"), Arg::D(3)]);
        }
    }

    /// A category with no row, or none at all, prints nothing.
    #[test]
    fn a_category_with_no_row_prints_no_line() {
        assert_eq!(uniqueness_line(&ItemTemplateView::default()), None);
    }

    /// `0x5ae380`: each set holding the item, in set order, once per slot that holds it.
    #[test]
    fn the_set_list_names_each_set_holding_the_item() {
        let set = |name: &str, items: &[(usize, u64)]| {
            let mut v = crate::script::EquipmentSetView {
                name: name.into(),
                ..Default::default()
            };
            for &(slot, guid) in items {
                v.items[slot] = guid;
            }
            v
        };
        let sets = [
            set("Tank", &[(0, 7), (15, 9)]),
            set("Heal", &[(15, 8)]),
            set("Rings", &[(10, 7), (11, 7)]),
        ];
        assert_eq!(
            equipment_set_list(&sets, 7, ", ").as_deref(),
            Some("Tank, Rings, Rings")
        );
        assert_eq!(equipment_set_list(&sets, 8, ", ").as_deref(), Some("Heal"));
        assert_eq!(equipment_set_list(&sets, 5, ", "), None);
    }
}
