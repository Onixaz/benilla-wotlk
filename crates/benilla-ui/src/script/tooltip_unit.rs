//! The engine unit tooltip, in the reference builder's line order: the name (gold, decorated as
//! `UnitPVPName`'s is; FrameXML recolours it by reaction), a player's guild, the creature subtitle,
//! the owner line, the level line,
//! the faction name, then "PvP", Beast Lore's lines, "Skinnable" and "Leader", then the quests it counts
//! for, with health on the `<name>StatusBar` child. The world mouseover drives it through
//! [`super::UiScript::world_tooltip_unit`]; unit-frame hovers call `SetUnit` from Lua.

use mlua::{Lua, Table, Value};

use super::object::frame_handle_of;
use super::palette::{GOLD, GREEN, PURE_RED, RED, SKILL_COLOURS, WHITE};
use super::tooltip::{
    add_texture, append_line, clear_content, fire_cleared, set_owner_core, show_or_hide_empty,
};
use super::unit::{level_reads_unknown, unknownobject};
use super::{KindState, UnitState};
use crate::strings::{fill, Arg};
use crate::widget::{FrameHandle, TooltipAnchor};

/// The threat line's mark, tinted by status.
const THREAT_MARK: &str = "Interface\\RaidFrame\\UI-RaidFrame-Threat";

/// A GameObject tooltip line's colour, as the tooltip's object setter (`0x626720`) picks it; the
/// app picks the tint for each line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TooltipTint {
    /// The name's own colour, a type's line (the meeting stone's area, `0x7108d0`).
    Title,
    /// A requirement line's normal colour (the key item's "Requires %s").
    White,
    /// `0xffff2020`, the unmet "Locked" line, the ramp's red rung.
    Red,
    /// `(1, 0, 0)`: the unknown opener's "Requires %s".
    PureRed,
    /// A rung of the skill colour ramp (`0x61a1f0`), 0 grey to 4 red; see [`skill_rung`].
    Skill(u8),
}

/// `GetSkillColor`'s rung (`0x61a1f0`) for a `current` value against `required`: grey at +100,
/// green at +50, yellow at +25, orange at +0, else red.
pub fn skill_rung(required: i32, current: i32) -> u8 {
    let margin = i64::from(current) - i64::from(required);
    match margin {
        100.. => 0,
        50.. => 1,
        25.. => 2,
        0.. => 3,
        _ => 4,
    }
}

/// The colourblind prefix `GetSkillColor` returns beside a rung's colour (`0xad2ac8`).
pub fn skill_rung_suffix(rung: u8) -> &'static str {
    ["", "[+] ", "[++] ", "[+++] ", "[-] "]
        .get(usize::from(rung))
        .copied()
        .unwrap_or("")
}

/// What `0x620950` reads of a held unit for the lines under `UNIT_DYNAMIC_FLAGS` `0x10`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BeastLore {
    /// `UNIT_FIELD_MINDAMAGE` and `UNIT_FIELD_MAXDAMAGE`, unrounded.
    pub min_damage: f32,
    pub max_damage: f32,
    pub armor: i32,
    /// `UNIT_FIELD_HEALTH`.
    pub health: u32,
    /// `UNIT_FIELD_RESISTANCES` 1 to 6, holy to arcane.
    pub resistances: [i32; 6],
    /// The family's `ItemPetFood.dbc` names.
    pub diet: Vec<String>,
    /// `None` for not tameable, else whether the creature is exotic.
    pub tameable: Option<bool>,
    /// The family's ability names, of a tameable unit.
    pub abilities: Vec<String>,
}

/// The lines of `0x620950`, all white (`0xad2d30`): damage, armor, health, resistances, diet,
/// tameable, abilities.
fn append_beast_lore(lua: &Lua, this: &Table, lore: &BeastLore) -> mlua::Result<()> {
    let get = |key: &str| crate::strings::global(lua, key);
    let line = |key: &str, args: &[Arg<'_>]| -> mlua::Result<()> {
        match get(key) {
            Some(t) => append_line(lua, this, (fill(&t, args), WHITE), None, false),
            None => Ok(()),
        }
    };
    // The minimum truncated; the maximum rounded up first (`0x88cf60`).
    let min = lore.min_damage as i32;
    let max = lore.max_damage.ceil() as i32;
    if min == max {
        line("SINGLE_DAMAGE_TEMPLATE", &[Arg::D(min.into())])?;
    } else {
        line("DAMAGE_TEMPLATE", &[Arg::D(min.into()), Arg::D(max.into())])?;
    }
    line("ARMOR_TEMPLATE", &[Arg::D(lore.armor.max(0).into())])?;
    line("HP_TEMPLATE", &[Arg::D((lore.health as i32).into())])?;
    for (school, &value) in (1..).zip(&lore.resistances) {
        if value <= 0 {
            continue;
        }
        let name = get(&format!("RESISTANCE{school}_NAME")).filter(|n| !n.is_empty());
        if let Some(name) = name {
            line(
                "RESISTANCE_TEMPLATE",
                &[Arg::D(value.into()), Arg::S(&name)],
            )?;
        }
    }
    if !lore.diet.is_empty() {
        line("PET_DIET_TEMPLATE", &[Arg::S(&lore.diet.join(", "))])?;
    }
    let Some(exotic) = lore.tameable else {
        return line("NOT_TAMEABLE", &[]);
    };
    line(
        if exotic {
            "TAMEABLE_EXOTIC"
        } else {
            "TAMEABLE"
        },
        &[],
    )?;
    if !lore.abilities.is_empty() {
        line("PET_SPELLS_TEMPLATE", &[Arg::S(&lore.abilities.join(", "))])?;
    }
    Ok(())
}

/// The owner line's text (`0x61e830`): `UNITNAME_SUMMON_TITLE<title>` as a format with the owner's
/// name in its `%s` (`0x61e9e3`); `None` where the VM defines no such string, as an empty
/// `GetText` prints no line.
pub fn summon_title_line(
    title: i32,
    owner: &str,
    global: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let template = global(&format!("UNITNAME_SUMMON_TITLE{title}"))?;
    Some(fill(&template, &[Arg::S(owner)])).filter(|line| !line.is_empty())
}

/// The type word's GlobalString key (`0x621932`-`0x6219aa`): the boss type flag (`0x715d70`)
/// yields `BOSS` (`0xa2541c`); otherwise the builder's rank table (`0xad2e6c`) maps ranks 1 and 2
/// (elite, rare elite) to `ELITE` and 0, 3 and 4 to nothing.
fn rank_key(is_boss: bool, rank: u32) -> Option<&'static str> {
    if is_boss {
        return Some("BOSS");
    }
    match rank {
        1 | 2 => Some("ELITE"),
        _ => None,
    }
}

/// The level line: level, race, class and type slots in one of the six `TOOLTIP_UNIT_LEVEL*`
/// GlobalStrings, keyed as the builder keys them (`0x6219cc`-`0x621b05`), never by their
/// English, which other keys share. `None` when the install has no template for the combination,
/// and then no row shows.
fn level_line(lua: &Lua, u: &UnitState, player_level: u32) -> Option<String> {
    let get = |key: &str| crate::strings::global(lua, key);
    // "??" by the gate `UnitLevel`'s -1 shares, so tooltip and target frame agree.
    let level_text = if level_reads_unknown(u, player_level) {
        "??".to_string()
    } else {
        u.level.to_string()
    };
    // `CORPSE` when dead, race and class for a player (both or neither, `0x6218ed`), the creature
    // type only if hostile or neutral.
    let (race_slot, class_slot) = if u.dead {
        (None, get("CORPSE"))
    } else if u.is_player {
        match (&u.race, &u.class) {
            (Some(r), Some(c)) => (Some(r.clone()), Some(c.clone())),
            _ => (None, None),
        }
    } else if u.reaction != 0 && u.reaction <= 4 {
        (None, u.creature_type_name.clone())
    } else {
        (None, None)
    };
    let type_slot = if u.is_player {
        // An unheld player is one only by its name record (`0x621959`).
        let known = u.unheld_member.as_ref().is_none_or(|m| m.name_record);
        known.then(|| get("PLAYER")).flatten()
    } else {
        rank_key(u.is_boss, u.rank).and_then(&get)
    };
    let (key, args): (&str, Vec<Arg<'_>>) = match (&class_slot, &type_slot) {
        (Some(c), Some(t)) if race_slot.is_some() => (
            "TOOLTIP_UNIT_LEVEL_RACE_CLASS_TYPE",
            vec![
                Arg::S(&level_text),
                Arg::S(race_slot.as_deref().unwrap_or_default()),
                Arg::S(c),
                Arg::S(t),
            ],
        ),
        (Some(c), None) if race_slot.is_some() => (
            "TOOLTIP_UNIT_LEVEL_RACE_CLASS",
            vec![
                Arg::S(&level_text),
                Arg::S(race_slot.as_deref().unwrap_or_default()),
                Arg::S(c),
            ],
        ),
        (Some(c), Some(t)) => (
            "TOOLTIP_UNIT_LEVEL_CLASS_TYPE",
            vec![Arg::S(&level_text), Arg::S(c), Arg::S(t)],
        ),
        (Some(c), None) => (
            "TOOLTIP_UNIT_LEVEL_CLASS",
            vec![Arg::S(&level_text), Arg::S(c)],
        ),
        (None, Some(t)) => (
            "TOOLTIP_UNIT_LEVEL_TYPE",
            vec![Arg::S(&level_text), Arg::S(t)],
        ),
        (None, None) => ("TOOLTIP_UNIT_LEVEL", vec![Arg::S(&level_text)]),
    };
    Some(fill(&get(key)?, &args))
}

/// Render the unit tooltip for the unit `token` names at the call. `None` with no unit built,
/// else the builder's answer: whether it added the threat line (`0x6223da`, `0x622401`).
/// `hide_status` is `SetUnit`'s second argument.
fn render_unit(
    lua: &Lua,
    this: &Table,
    token: &str,
    hide_status: bool,
) -> mlua::Result<Option<bool>> {
    let unit = crate::script::model_mut_of(lua)
        .unit(token)
        .map(std::borrow::Cow::into_owned);
    render_unit_state(lua, this, unit, hide_status)
}

/// Render the unit tooltip for `guid` itself, as the builder's callers that pass the held guid do
/// (`0x61de0d`, `0x512af1`): its object looked up by guid (`0x62109d`), else its group record.
fn render_unit_guid(lua: &Lua, this: &Table, guid: u64) -> mlua::Result<Option<bool>> {
    let unit = crate::script::model_mut_of(lua)
        .unit_of_guid(guid)
        .map(std::borrow::Cow::into_owned);
    render_unit_state(lua, this, unit, false)
}

/// Build the unit tooltip from `unit`; with no unit, clear and hide (`0x621206`). Not built: the
/// leg that builds from a cached name or creature record alone (#1657).
fn render_unit_state(
    lua: &Lua,
    this: &Table,
    unit: Option<UnitState>,
    hide_status: bool,
) -> mlua::Result<Option<bool>> {
    let h = frame_handle_of(lua, this)?;
    let unit = unit.filter(|u| u.exists);
    let player_level = crate::script::item_stats::player_level();
    {
        let mut model = crate::script::model_mut_of(lua);
        clear_content(&mut model, h);
    }
    fire_cleared(lua, h);
    let Some(u) = unit else {
        set_subject(lua, h, None);
        show_or_hide_empty(lua, h);
        return Ok(None);
    };
    // The name, every miss falling to `UNKNOWNOBJECT` as `UnitName`'s does, then the chosen title
    // with titles on, as `UnitPVPName` (the chosen-title lookup, `0x72a290`), so no CVar gates it.
    // A token with no object never reaches the builder: no plate, and `SetUnit` answers nil.
    // The name is the name cache's, asked for on a miss (`0x62138e` -> `0x72a000`).
    let name = crate::script::read_live(|l| l.unit_name(u.guid))
        .flatten()
        .flatten()
        .or_else(|| u.name.clone());
    let title = match &name {
        Some(name) => super::pvp::pvp_name(lua, &u, name),
        None => unknownobject(lua)?.to_str()?.to_string(),
    };
    // A player from another realm reads "title - realm" (`0x6213b2`, `"%s - %s"` at `0x9e6928`).
    let title = match crate::script::read_live(|l| l.player_realm(u.guid)).flatten() {
        Some(realm) => format!("{title} - {realm}"),
        None => title,
    };
    append_line(lua, this, (title, GOLD), None, false)?;
    // A player's guild under the name, white (`0x621468`): the guild cache's record, asked on a
    // miss with this tooltip's rebuild as the callback (`0x62145b`, `0x61ddd0`).
    if u.is_player {
        let id = crate::script::model_mut_of(lua).frame_id(h);
        let guild = match crate::script::write_live(|l| l.tooltip_unit_guild(u.guid, id)).flatten()
        {
            Some(guild) => guild,
            None => u.guild.as_ref().map(|g| g.name.clone()),
        };
        if let Some(guild) = guild {
            append_line(lua, this, (guild, WHITE), None, false)?;
        }
    }
    if let Some(sub) = &u.subtitle {
        append_line(lua, this, (sub.clone(), WHITE), None, false)?;
    }
    // The owner line under the subtitle, in its colour (`0x621610`-`0x621638`).
    if let Some((title, owner)) =
        crate::script::read_live(|l| l.tooltip_owner_line(u.guid)).flatten()
    {
        let owner = match owner {
            Some(owner) => owner,
            // The by-guid name's own text for an owner it cannot name (`0x74d8ef`-`0x74d90b`).
            None => super::get_text::unknown_object(lua),
        };
        let get = |key: &str| crate::strings::global(lua, key);
        if let Some(line) = summon_title_line(title, &owner, &get) {
            append_line(lua, this, (line, WHITE), None, false)?;
        }
    }
    if let Some(level) = level_line(lua, &u, player_level) {
        append_line(lua, this, (level, WHITE), None, false)?;
    }
    // An unheld member who is offline ends here (`0x621b4b`-`0x621bac`), answering 0.
    let offline = u.unheld_member.is_some() && !u.is_connected && !hide_status;
    let mut threat_line = false;
    if offline {
        if let Some(text) = crate::strings::global(lua, "PLAYER_OFFLINE") {
            append_line(lua, this, (text, WHITE), None, false)?;
        }
    } else {
        threat_line = append_status_lines(lua, this, &u)?;
    }
    // An unresolved guid (0) is no subject: nothing can push for it.
    set_subject(lua, h, Some(u.guid).filter(|&g| g != 0));
    update_bar(lua, h, Some(&u));
    // `OnTooltipSetUnit` (slot `+0x4ec`) runs once the lines are built, before the show
    // (`0x621b85`): the stock handler re-tints the name line by `GameTooltip_UnitColor`.
    let id = crate::script::model_mut_of(lua).frame_id(h);
    if let Err(e) = super::event::fire_widget_handler(lua, id, "OnTooltipSetUnit", Vec::new()) {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
    show_or_hide_empty(lua, h);
    Ok(Some(threat_line))
}

/// The lines under the level line, which the "Offline" leg skips; true once the threat line is on.
fn append_status_lines(lua: &Lua, this: &Table, u: &UnitState) -> mlua::Result<bool> {
    // The faction name, between the level line and "PvP"; the app applied its gates.
    if let Some(faction) = &u.faction_name {
        append_line(lua, this, (faction.clone(), WHITE), None, false)?;
    }
    // An unheld unit has no "PvP" line: `0x621bbb` jumps past it to the zone.
    if u.pvp && u.unheld_member.is_none() {
        append_line(lua, this, ("PvP".into(), WHITE), None, false)?;
    }
    // "Resurrectable" (`0x621d30`-`0x621d7f`): a held player at 0 health or below whom our player
    // may assist (`0x7293d0`); no resurrection spell is asked for.
    let health = u.field_health.unwrap_or(u.health) as i32;
    if u.has_object && u.is_player && health <= 0 && u.can_assist {
        if let Some(text) = crate::strings::global(lua, "RESURRECTABLE") {
            append_line(lua, this, (text, GREEN), None, false)?;
        }
    }
    // Beast Lore's lines while the dynamic flag is set (`0x621d84`-`0x621da2`).
    if u.dynamic_flags & 0x10 != 0 {
        if let Some(lore) = crate::script::read_live(|l| l.tooltip_beast_lore(u.guid)).flatten() {
            append_beast_lore(lua, this, &lore)?;
        }
    }
    // The skinnable line (`0x620ee0`); not applied: the skill colour when the spell's points are
    // set.
    if let Some(text) = u.skinnable.and_then(|key| crate::strings::global(lua, key)) {
        append_line(lua, this, (text, RED), None, false)?;
    }
    // An unheld member's zone, in the "Leader" line's seat (`0x621ddd`-`0x621e2e`).
    if let Some(zone) = u.unheld_member.as_ref().and_then(|m| m.zone.clone()) {
        append_line(lua, this, (zone, WHITE), None, false)?;
    }
    // "Leader": PvP-flagged and a racial leader, no other gate.
    if u.racial_leader && u.pvp {
        append_line(lua, this, ("Leader".into(), WHITE), None, false)?;
    }
    super::tooltip_quest::append_tracked_quests(lua, this, u.guid)?;
    // A dead unit's looters (`0x621070`): "MASTER_LOOTER: name", then "LOOT: name".
    if u.dead {
        for (key, name) in [("MASTER_LOOTER", &u.master_looter), ("LOOT", &u.looter)] {
            if let (Some(name), Some(label)) = (name, crate::strings::global(lua, key)) {
                append_line(lua, this, (format!("{label}: {name}"), WHITE), None, false)?;
            }
        }
    }
    // The threat line: the player's percent to pull on this unit, then the raid frame's threat
    // mark tinted by status from the table `GetThreatStatusColor` reads (`0xad2d70`).
    let threat = super::threat::tooltip_line(&crate::script::model_mut_of(lua), u.guid);
    if let Some((percent, status)) = threat {
        if let Some(template) = crate::strings::global(lua, "THREAT_TOOLTIP") {
            append_line(
                lua,
                this,
                (fill(&template, &[Arg::D(percent)]), WHITE),
                None,
                false,
            )?;
            add_texture(
                lua,
                this,
                Some(THREAT_MARK.to_string()),
                None,
                super::threat::threat_status_color(status),
            )?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Mark the tooltip as world-hover-owned (the fade-on-loss gate).
fn set_world_owned(lua: &Lua, h: FrameHandle) {
    let mut model = crate::script::model_mut_of(lua);
    if let Some(f) = model.arena.frame_mut(h) {
        if let KindState::Tooltip(t) = &mut f.kind_state {
            t.world_owned = true;
        }
    }
}

/// Remember (or drop) the guid of the unit the tooltip shows, the health watcher's key.
fn set_subject(lua: &Lua, h: FrameHandle, guid: Option<u64>) {
    let mut model = crate::script::model_mut_of(lua);
    if let Some(f) = model.arena.frame_mut(h) {
        if let KindState::Tooltip(t) = &mut f.kind_state {
            t.unit_guid = guid;
        }
    }
}

/// Drive the `<name>StatusBar` child from the unit and show it (`0x621369`): `SetMinMaxValues(0,
/// MAXHEALTH)` raw (`0x6212fa`), then `SetValue(HEALTH)`, the field and never the predicted copy
/// (`0x621341`), 0 while `UNIT_DYNAMIC_FLAGS` has the dead bit `0x20` (`0x62132f`-`0x62133d`), both
/// read signed (`fild`).
fn update_bar(lua: &Lua, h: FrameHandle, unit: Option<&UnitState>) {
    let Some(u) = unit else { return };
    let value = if u.dynamic_flags & 0x20 != 0 {
        0.0
    } else {
        u.field_health.unwrap_or(u.health) as i32 as f32
    };
    drive_bar(lua, h, u.max_health as i32 as f32, value, true);
}

/// Set the `<name>StatusBar` child through its own setters: `SetMinMaxValues(0, max)` (`0x961800`:
/// `OnMinMaxChanged` on a new range, then the held value re-applied) and `SetValue(value)`
/// (`0x961890`: gated on a range, `OnValueChanged` when stored). A builder then shows the bar (`0x626de7`);
/// a field watcher (`0x61bf10`, `0x61bf80`) leaves it as Lua left it.
fn drive_bar(lua: &Lua, h: FrameHandle, max: f32, value: f32, show: bool) {
    let bar = {
        let model = crate::script::model_mut_of(lua);
        let name = model.arena.frame(h).and_then(|f| f.name.clone());
        name.and_then(|n| model.arena.lookup(&format!("{n}StatusBar")))
    };
    let Some(bar) = bar else { return };
    super::statusbar::engine_set_min_max(lua, bar, 0.0, max);
    super::statusbar::engine_set_value(lua, bar, value);
    if show {
        crate::script::model_mut_of(lua).arena.set_shown(bar, true);
    }
}

impl super::UiScript {
    /// Show the world-mouseover unit tooltip: fire `OnTooltipSetDefaultAnchor`, render `token`,
    /// fire `UPDATE_MOUSEOVER_UNIT` whether the plate built or not. Call on a hover-target change;
    /// a re-show mid-fade returns to full alpha. `false` when there is no tooltip frame or no plate.
    pub fn world_tooltip_unit(&mut self, token: &str) -> bool {
        let h = {
            let mut model = self.model_mut();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return false;
            };
            let id = model.frame_id(h);
            (h, id)
        };
        let (h, id) = h;
        if let Err(e) =
            super::event::fire_widget_handler(&self.lua, id, "OnTooltipSetDefaultAnchor", vec![])
        {
            self.push_error(e);
        }
        let wrapper = match super::object::frame_wrapper(&self.lua, id) {
            Ok(w) => w,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        let shown = match render_unit(&self.lua, &wrapper, token, false) {
            Ok(answer) => answer.is_some(),
            Err(e) => {
                self.push_error(e);
                false
            }
        };
        if shown {
            set_world_owned(&self.lua, h);
        }
        // The event follows every unit pick, the plate built or not (`0x51f8c0`-`0x51f8c6`).
        self.fire_event("UPDATE_MOUSEOVER_UNIT", vec![]);
        shown
    }

    /// Rebuild a shown `GameTooltip` that holds `guid` and is not fading, as a threat change does
    /// (`0x512ab0`): the builder on the held guid itself (`0x512af1`); a world hover keeps its
    /// ownership.
    pub fn refresh_unit_tooltip(&mut self, guid: u64) {
        let found = {
            let model = self.model_ref();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return;
            };
            let Some(f) = model.arena.frame(h).filter(|f| f.shown) else {
                return;
            };
            let KindState::Tooltip(t) = &f.kind_state else {
                return;
            };
            if t.unit_guid != Some(guid) || t.fade.is_some() {
                return;
            }
            (h, model.frame_to_id.get(&h).copied(), t.world_owned)
        };
        let (h, Some(id), world_owned) = found else {
            return;
        };
        self.build_unit_tooltip(h, id, guid, world_owned);
    }

    /// The guild record's callback on tooltip `id` (`0x61ddd0`, success only): the guid the tooltip
    /// holds (`0x61dde1`-`0x61ddf2`), none skipping, built again by guid (`0x61de0d`), so a unit no
    /// token names any more is rebuilt while its object is held, and hidden once it is gone
    /// (`0x621206`); a world hover keeps its ownership.
    pub fn rebuild_unit_tooltip(&mut self, id: u32) {
        let found = {
            let model = self.model_ref();
            let Some(&h) = model.id_to_frame.get(&id) else {
                return;
            };
            let Some(KindState::Tooltip(t)) = model.arena.frame(h).map(|f| &f.kind_state) else {
                return;
            };
            let Some(guid) = t.unit_guid else {
                return;
            };
            (h, guid, t.world_owned)
        };
        let (h, guid, world_owned) = found;
        self.build_unit_tooltip(h, id, guid, world_owned);
    }

    /// Run the unit builder on tooltip `h` for `guid`, keeping a world hover's ownership.
    fn build_unit_tooltip(&mut self, h: FrameHandle, id: u32, guid: u64, world_owned: bool) {
        let wrapper = match super::object::frame_wrapper(&self.lua, id) {
            Ok(w) => w,
            Err(e) => {
                self.push_error(e);
                return;
            }
        };
        if let Err(e) = render_unit_guid(&self.lua, &wrapper, guid) {
            self.push_error(e);
        }
        if world_owned {
            set_world_owned(&self.lua, h);
        }
    }

    /// Show the world-mouseover GameObject tooltip: the name in gold, then the caller's lock lines.
    /// The mouseover change forks on the object's floating-tooltip test (`0x51f936`): `cursor`
    /// takes the `SetOwner` core with `(UIParent, ANCHOR_CURSOR, 0, 0)` (`0x51f956`), whose layer
    /// update then follows the pointer, else `OnTooltipSetDefaultAnchor` seats the corner
    /// (`0x51f96c`). Hover loss is `FadeOut` ([`Self::world_tooltip_fade`]).
    pub fn world_tooltip_gameobject(
        &mut self,
        name: &str,
        lines: &[(String, TooltipTint)],
        cursor: bool,
    ) -> bool {
        let (h, id, root) = {
            let mut model = self.model_mut();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return false;
            };
            let Some(root) = model.arena.lookup("UIParent") else {
                return false;
            };
            (h, model.frame_id(h), root)
        };
        if cursor {
            set_owner_core(&self.lua, h, Some(root), TooltipAnchor::Cursor, (0.0, 0.0));
        } else if let Err(e) =
            super::event::fire_widget_handler(&self.lua, id, "OnTooltipSetDefaultAnchor", vec![])
        {
            self.push_error(e);
        }
        self.rebuild_object_tooltip(name, lines)
    }

    /// The GameObject builder alone, as its record callbacks run it (`0x61dd0e`): the plate stays
    /// where it is seated.
    pub fn rebuild_object_tooltip(&mut self, name: &str, lines: &[(String, TooltipTint)]) -> bool {
        let (h, id) = {
            let mut model = self.model_mut();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return false;
            };
            (h, model.frame_id(h))
        };
        let wrapper = match super::object::frame_wrapper(&self.lua, id) {
            Ok(w) => w,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        let render = || -> mlua::Result<()> {
            {
                let mut model = crate::script::model_mut_of(&self.lua);
                clear_content(&mut model, h);
            }
            fire_cleared(&self.lua, h);
            // Gold, the unit name's colour until FrameXML recolours it by reaction.
            append_line(&self.lua, &wrapper, (name.to_string(), GOLD), None, false)?;
            for (text, tint) in lines {
                let colour = match tint {
                    TooltipTint::Title => GOLD,
                    TooltipTint::White => WHITE,
                    TooltipTint::Red => RED,
                    // The unknown opener's line: `(1, 0, 0)` from floats (`0x6269a6`), the pure
                    // red's word.
                    TooltipTint::PureRed => PURE_RED,
                    // The skill colour table (`0xad2d54`).
                    TooltipTint::Skill(rung) => SKILL_COLOURS[usize::from((*rung).min(4))],
                };
                append_line(&self.lua, &wrapper, (text.clone(), colour), None, false)?;
            }
            Ok(())
        };
        if let Err(e) = render() {
            self.push_error(e);
            return false;
        }
        set_world_owned(&self.lua, h);
        show_or_hide_empty(&self.lua, h);
        true
    }

    /// Add the quests the GameObject counts for under the plate just built (`0x626aa5`), which holds
    /// it from here on.
    pub fn world_tooltip_object_quests(&mut self, guid: u64) {
        let (h, id) = {
            let mut model = self.model_mut();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return;
            };
            if let Some(KindState::Tooltip(t)) = model.arena.frame_mut(h).map(|f| &mut f.kind_state)
            {
                t.object_guid = Some(guid);
            }
            (h, model.frame_id(h))
        };
        let added = super::object::frame_wrapper(&self.lua, id)
            .and_then(|w| super::tooltip_quest::append_tracked_quests(&self.lua, &w, guid));
        if let Err(e) = added {
            self.push_error(e);
        }
        show_or_hide_empty(&self.lua, h);
    }

    /// Whether `GameTooltip` holds the GameObject `guid` and a record its quest lines missed has
    /// landed (`0x61dce0`).
    pub fn object_tooltip_stale(&self, guid: u64) -> bool {
        let model = self.model_ref();
        let tip = model
            .arena
            .lookup("GameTooltip")
            .and_then(|h| model.arena.frame(h));
        matches!(
            tip.map(|f| &f.kind_state),
            Some(KindState::Tooltip(t)) if t.object_stale && t.object_guid == Some(guid)
        )
    }

    /// Put a destructible building's health under the GameObject plate just shown, as 12340's
    /// plate does for type 33 (`0x626720`): the bar on `0..1` at `health`, the building's
    /// `GAMEOBJECT_BYTES_1` byte 3 over 255, and the building kept as the bar's subject for
    /// [`Self::object_health`]. `false` when no plate is up.
    pub fn world_tooltip_object_health(&mut self, guid: u64, health: f32) -> bool {
        let h = {
            let mut model = self.model_mut();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return false;
            };
            match model.arena.frame_mut(h).map(|f| &mut f.kind_state) {
                Some(KindState::Tooltip(t)) => t.health_object = Some(guid),
                _ => return false,
            }
            h
        };
        drive_bar(&self.lua, h, 1.0, health, true);
        true
    }

    /// The unit `guid`'s `UNIT_FIELD_HEALTH` moved: the watcher every tooltip holding it registered
    /// (`0x61bf10`) sets the bar to `0..max` (`0x61bf51`) at `health` (`0x61bf6d`), fading ones
    /// too, with no line rebuild and no dead test.
    pub fn unit_health(&mut self, guid: u64, health: u32, max: u32) {
        let hits: Vec<FrameHandle> = {
            let model = self.model_ref();
            model
                .arena
                .tooltip_kinds()
                .iter()
                .copied()
                .filter(|&h| {
                    model.frame_to_id.contains_key(&h)
                        && matches!(
                            model.arena.frame(h).map(|f| &f.kind_state),
                            Some(KindState::Tooltip(t)) if t.unit_guid == Some(guid)
                        )
                })
                .collect()
        };
        for h in hits {
            // Both read signed (`0x61bf3c`, `0x61bf5c`).
            drive_bar(&self.lua, h, max as i32 as f32, health as i32 as f32, false);
        }
    }

    /// The corpse plate (`0x622410`): `OnTooltipSetDefaultAnchor` when `anchor` (the track's, not
    /// the name callback's), the content cleared (`0x62241d`); with no corpse object, hidden
    /// (`0x622449`); else the corpse held (`0x622458`) and, with its owner's name, `line` added in
    /// white (`0xad2d30`) and the plate shown (`0x6224d8`, `0x6224df`). `false` with no tooltip.
    pub fn world_tooltip_corpse(
        &mut self,
        corpse: Option<u64>,
        line: Option<&str>,
        anchor: bool,
    ) -> bool {
        let (h, id) = {
            let mut model = self.model_mut();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return false;
            };
            (h, model.frame_id(h))
        };
        if anchor {
            if let Err(e) = super::event::fire_widget_handler(
                &self.lua,
                id,
                "OnTooltipSetDefaultAnchor",
                vec![],
            ) {
                self.push_error(e);
            }
        }
        let wrapper = match super::object::frame_wrapper(&self.lua, id) {
            Ok(w) => w,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        {
            let mut model = crate::script::model_mut_of(&self.lua);
            clear_content(&mut model, h);
        }
        fire_cleared(&self.lua, h);
        let Some(guid) = corpse else {
            super::tooltip::hide_tooltip(&self.lua, h);
            return true;
        };
        {
            let mut model = self.model_mut();
            if let Some(KindState::Tooltip(t)) = model.arena.frame_mut(h).map(|f| &mut f.kind_state)
            {
                t.corpse_guid = Some(guid);
            }
        }
        let Some(line) = line else {
            return true;
        };
        if let Err(e) = append_line(&self.lua, &wrapper, (line.to_string(), WHITE), None, false) {
            self.push_error(e);
            return false;
        }
        set_world_owned(&self.lua, h);
        show_or_hide_empty(&self.lua, h);
        true
    }

    /// The corpse `GameTooltip` holds (`+0x348`), which its owner's name callback builds again
    /// (`0x61dd30`); `None` with no tooltip or no corpse on it.
    pub fn tooltip_corpse_guid(&self) -> Option<u64> {
        let model = self.model_ref();
        let h = model.arena.lookup("GameTooltip")?;
        match &model.arena.frame(h)?.kind_state {
            KindState::Tooltip(t) => t.corpse_guid,
            _ => None,
        }
    }

    /// A building's health moved: re-drive the bar of every tooltip whose subject it is, fading
    /// ones too, as the field watcher (`0x61bf80`) does.
    pub fn object_health(&mut self, guid: u64, health: f32) {
        let hits: Vec<FrameHandle> = {
            let model = self.model_ref();
            model
                .arena
                .tooltip_kinds()
                .iter()
                .copied()
                .filter(|&h| {
                    model.frame_to_id.contains_key(&h)
                        && matches!(
                            model.arena.frame(h).map(|f| &f.kind_state),
                            Some(KindState::Tooltip(t)) if t.health_object == Some(guid)
                        )
                })
                .collect()
        };
        for h in hits {
            drive_bar(&self.lua, h, 1.0, health, false);
        }
    }

    /// Show the minimap blip tooltip (every hovered blip's name, a line each): one gold text, its
    /// own colour codes inside, through the SetOwner core with `(Minimap, ANCHOR_CURSOR, 0, 0)`
    /// (`0x57d181`), whose layer update follows the pointer. Hover loss is
    /// [`Self::minimap_tooltip_hide`].
    pub fn minimap_tooltip(&mut self, text: &str) -> bool {
        let (h, id, owner) = {
            let mut model = self.model_mut();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return false;
            };
            let Some(root) = model.arena.lookup("UIParent") else {
                return false;
            };
            let owner = model.arena.lookup("Minimap").unwrap_or(root);
            (h, model.frame_id(h), owner)
        };
        let wrapper = match super::object::frame_wrapper(&self.lua, id) {
            Ok(w) => w,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        set_owner_core(&self.lua, h, Some(owner), TooltipAnchor::Cursor, (0.0, 0.0));
        if let Err(e) = append_line(&self.lua, &wrapper, (text.to_string(), GOLD), None, false) {
            self.push_error(e);
            return false;
        }
        set_world_owned(&self.lua, h);
        show_or_hide_empty(&self.lua, h);
        true
    }

    /// The blip hover's loss: `Hide` on `GameTooltip`, whoever owns it, not a fade (`0x57d15e`,
    /// `0x57c7c4`).
    pub fn minimap_tooltip_hide(&mut self) {
        let Some(h) = self.model_ref().arena.lookup("GameTooltip") else {
            return;
        };
        super::tooltip::hide_tooltip(&self.lua, h);
    }

    /// The guid `GameTooltip` holds (`+0x328`, stored at `0x62125f`), which its rebuild callbacks
    /// read; `None` with no tooltip or no unit on it.
    pub fn unit_tooltip_guid(&self) -> Option<u64> {
        let model = self.model_ref();
        let h = model.arena.lookup("GameTooltip")?;
        match &model.arena.frame(h)?.kind_state {
            KindState::Tooltip(t) => t.unit_guid,
            _ => None,
        }
    }

    /// Whether `GameTooltip` is still the shown plate a world hover put up, with no Lua
    /// `SetOwner`, content `Set*` or `Hide` since.
    pub fn world_tooltip_up(&self) -> bool {
        let model = self.model_ref();
        let Some(h) = model.arena.lookup("GameTooltip") else {
            return false;
        };
        model
            .arena
            .frame(h)
            .map(|f| matches!(&f.kind_state, KindState::Tooltip(t) if t.world_owned) && f.shown)
            .unwrap_or(false)
    }

    /// On hover loss, `FadeOut` the world tooltip, as the mouseover change does (`0x51f807`); a
    /// no-op unless a world-owned plate is shown.
    pub fn world_tooltip_fade(&mut self) {
        let h = {
            let model = self.model_mut();
            let Some(h) = model.arena.lookup("GameTooltip") else {
                return;
            };
            let up = model.arena.frame(h).is_some_and(|f| {
                f.shown && matches!(&f.kind_state, KindState::Tooltip(t) if t.world_owned)
            });
            if !up {
                return;
            }
            h
        };
        super::tooltip::fade_out(&self.lua, h);
    }
}

/// `SetHyperlink`'s `unit:` arm (`0x62dae0`): the guid's hex, toggled like the others, for a unit
/// some token still names.
pub(super) fn set_unit_link(
    lua: &Lua,
    this: &Table,
    h: crate::widget::FrameHandle,
    guid: &str,
) -> mlua::Result<()> {
    let digits = guid.trim_start_matches("0x").trim_start_matches("0X");
    let end = digits
        .find(|c: char| !c.is_ascii_hexdigit())
        .unwrap_or(digits.len());
    let guid = u64::from_str_radix(&digits[..end], 16).unwrap_or(0);
    let (same, token) = {
        let mut model = crate::script::model_mut_of(lua);
        let shown = model.arena.frame(h).is_some_and(|f| f.shown);
        let same = shown
            && crate::script::tooltip::tip_mut(&mut model, h)
                .is_ok_and(|t| t.unit_guid == Some(guid));
        (same, model.tokens().tokens_naming(guid).into_iter().next())
    };
    if same {
        crate::script::tooltip::hide_tooltip(lua, h);
    } else if let Some(token) = token {
        render_unit(lua, this, &token, false)?;
    }
    Ok(())
}

/// Register the unit content channel into the GameTooltip kind method table.
pub(super) fn install_methods(lua: &Lua, m: &Table) -> mlua::Result<()> {
    // GameTooltip:GetUnit() (`0x61dad0`): the held guid's token (`0x61db15` -> `0x60b0b0`) and
    // the token's name (`0x61db33`), which succeeds whenever the token resolves; with no token, the
    // object's name (`0x61db79`, `0x61db8b`) and nil; nothing with no object.
    m.set(
        "GetUnit",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let (name, token) = {
                let mut model = crate::script::model_mut_of(lua);
                let Some(guid) = crate::script::tooltip::tip_mut(&mut model, h)
                    .ok()
                    .and_then(|t| t.unit_guid)
                else {
                    return Ok(mlua::MultiValue::new());
                };
                match model.tokens().token_from_guid(guid) {
                    // `0x60a360`: the object's name, UNKNOWNOBJECT uncached (`0x60a3cc`); with no
                    // object the name cache's record, asked with no callback (`0x60a3f8`), its
                    // miss a nil name (`0x60a43c`).
                    Some(token) => {
                        let name = match crate::script::read_live(|l| l.unit_flags(guid)) {
                            Some(Some(_)) => Some(
                                crate::script::read_live(|l| l.unit_name(guid))
                                    .flatten()
                                    .flatten()
                                    .unwrap_or_default(),
                            ),
                            Some(None) => crate::script::read_live(|l| l.name_record(guid))
                                .flatten()
                                .map(|r| r.name),
                            None => model
                                .unit(&token)
                                .map(|u| u.name.clone().unwrap_or_default()),
                        };
                        (name, Some(token))
                    }
                    // The object lookup with the unit mask (`0x61db79`).
                    None => match crate::script::read_live(|l| l.unit_flags(guid)) {
                        Some(held) => {
                            let Some(_) = held else {
                                return Ok(mlua::MultiValue::new());
                            };
                            let name = crate::script::read_live(|l| l.unit_name(guid))
                                .flatten()
                                .flatten()
                                .unwrap_or_default();
                            (Some(name), None)
                        }
                        None => {
                            let Some(u) = model.unit_of_guid(guid) else {
                                return Ok(mlua::MultiValue::new());
                            };
                            (Some(u.name.clone().unwrap_or_default()), None)
                        }
                    },
                }
            };
            let name = match name {
                Some(n) if n.is_empty() => mlua::Value::String(super::unit::unknownobject(lua)?),
                Some(n) => mlua::Value::String(lua.create_string(&n)?),
                None => mlua::Value::Nil,
            };
            Ok(mlua::MultiValue::from_vec(vec![
                name,
                match token {
                    Some(t) => mlua::Value::String(lua.create_string(&t)?),
                    None => mlua::Value::Nil,
                },
            ]))
        })?,
    )?;
    // GameTooltip:SetUnit(token[, hideStatus]) → 1 with a threat line, else nil
    // (`0x625eca`-`0x625eea`), which `UnitFrame_OnEnter` reads to arm its re-poll; `hideStatus`
    // (`0x625e92`, absent off) drops the "Offline" leg.
    m.set(
        "SetUnit",
        lua.create_function(|lua, (this, token, hide): (Table, String, Option<Value>)| {
            // The token gate every `Unit*` verb uses: an unknown token raises. Not in
            // `render_unit`, which the app calls with canonical tokens.
            let hide = super::binding_abi::bool_or_default(hide.as_ref(), false);
            let threat_line = render_unit(lua, &this, &token, hide)? == Some(true);
            Ok(if threat_line {
                mlua::Value::Integer(1)
            } else {
                mlua::Value::Nil
            })
        })?,
    )?;
    // GameTooltip:IsUnit(token) (`0x61da20`) → 1 when the token names the unit the tooltip shows,
    // by guid (`+0x328`), else nil; a non-string token raises (`0xa24db4`). An unknown token names
    // nobody, as every 3.3.5a token read does.
    m.set(
        "IsUnit",
        lua.create_function(|lua, (this, token): (Table, mlua::Value)| {
            let token = match &token {
                mlua::Value::String(s) => s.to_str()?.to_string(),
                mlua::Value::Integer(_) | mlua::Value::Number(_) => lua
                    .coerce_string(token.clone())?
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default(),
                _ => {
                    let who: Option<String> =
                        this.get::<mlua::Function>("GetName")?.call(this.clone())?;
                    return Err(mlua::Error::runtime(format!(
                        "Usage: {}:IsUnit(\"unit\")",
                        who.as_deref()
                            .unwrap_or(super::object::anchor_args::UNNAMED)
                    )));
                }
            };
            let h = frame_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let shown = match model.arena.frame(h).map(|f| &f.kind_state) {
                Some(KindState::Tooltip(t)) => t.unit_guid,
                _ => None,
            };
            let named = model.unit(&token).filter(|u| u.exists).map(|u| u.guid);
            Ok(match (named, shown) {
                (Some(g), Some(s)) if g != 0 && g == s => mlua::Value::Integer(1),
                _ => mlua::Value::Nil,
            })
        })?,
    )?;
    Ok(())
}
