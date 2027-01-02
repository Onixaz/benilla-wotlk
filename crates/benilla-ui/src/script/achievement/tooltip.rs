//! `GameTooltip:SetHyperlink` on an `achievement:` link (`0x62de04` arm → the achievement fill
//! `0x627220`): title, who earned it and when, the description, and the criteria two to a line,
//! green where the link's bits mark them met.

use mlua::{Lua, Table};

use crate::script::object::{frame_handle_of, frame_wrapper};
use crate::script::palette::{GOLD, GREEN, SKILL_COLOURS, WHITE};
use crate::script::tooltip::{append_line, clear_content, fire_cleared, hide_tooltip, set_shown};
use crate::strings::{fill, global, Arg};

/// The reference's skill colours 1 and 0: a met and an unmet criterion.
const MET: [f32; 4] = SKILL_COLOURS[1];
const UNMET: [f32; 4] = SKILL_COLOURS[0];

/// The fields after `achievement:` (`0x62de20`-`0x62df63`): id, owner guid in hex, completed,
/// month, day and year as written, and four criteria words; a missing field is 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AchievementLink {
    pub(crate) id: u32,
    pub(crate) guid: u64,
    pub(crate) completed: bool,
    pub(crate) month: i32,
    pub(crate) day: i32,
    pub(crate) year: i32,
    pub(crate) bits: [u32; 4],
}

/// The reference's string-to-int: an optional sign and leading digits, 0 for none.
fn leading_int(s: &str) -> i64 {
    let s = s.trim_start();
    let (neg, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let n: i64 = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |n, b| {
            n.wrapping_mul(10).wrapping_add(i64::from(b - b'0'))
        });
    if neg {
        -n
    } else {
        n
    }
}

pub(crate) fn parse_achievement_link(link: &str) -> Option<AchievementLink> {
    let at = link.find("achievement:")?;
    let rest = &link[at + "achievement:".len()..];
    let mut fields = rest.split(':');
    let mut l = AchievementLink {
        id: leading_int(fields.next().unwrap_or("")) as u32,
        ..Default::default()
    };
    let hex = fields.next().unwrap_or("");
    let hex: String = hex.chars().take_while(char::is_ascii_hexdigit).collect();
    l.guid = u64::from_str_radix(&hex, 16).unwrap_or(0);
    let mut int = || leading_int(fields.next().unwrap_or(""));
    l.completed = int() != 0;
    l.month = int() as i32;
    l.day = int() as i32;
    l.year = int() as i32;
    for b in &mut l.bits {
        *b = int() as u32;
    }
    Some(l)
}

/// Render an `achievement:` link into `this`; `false` when `link` is no achievement link. A
/// second open of the shown achievement hides it.
pub(crate) fn set_achievement_link(lua: &Lua, this: &Table, link: &str) -> mlua::Result<bool> {
    let Some(l) = parse_achievement_link(link) else {
        return Ok(false);
    };
    let h = frame_handle_of(lua, this)?;
    let shown_same = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let shown = model.arena.frame(h).is_some_and(|f| f.shown);
        shown && model.achievement.tooltips.get(&h).map(|t| t.id) == Some(l.id)
    };
    if shown_same {
        hide_tooltip(lua, h);
        return Ok(true);
    }
    set_achievement(lua, this, l, false)?;
    Ok(true)
}

/// The name callback's rebuild (`0x61de50`): a tooltip still showing an achievement is filled
/// again from the fields it keeps, name or not.
pub(super) fn rebuild(lua: &Lua, h: crate::widget::FrameHandle) -> mlua::Result<()> {
    let (shown, id) = {
        let mut model = crate::script::model_mut_of(lua);
        (
            model.achievement.tooltips.get(&h).copied(),
            model.frame_id(h),
        )
    };
    let Some(l) = shown else {
        return Ok(());
    };
    let this = frame_wrapper(lua, id)?;
    set_achievement(lua, &this, l, true)
}

/// The achievement fill (`0x627220`): an unknown id fills nothing; the owner's name is read with
/// the tooltip's callback, deduped (`0x62726d`), and an uncached one leaves the tooltip as it was
/// unless `force`, the callback's rebuild, which names the owner `UNKNOWN`.
fn set_achievement(lua: &Lua, this: &Table, l: AchievementLink, force: bool) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    let Some(db) = crate::script::read_live(|v| v.achievement_db()).flatten() else {
        return Ok(());
    };
    let Some(a) = db.get(l.id) else {
        return Ok(());
    };
    // A zero guid has no record and no callback (`0x67d783`).
    let name = match l.guid {
        0 => None,
        g => crate::script::write_live(|v| v.player_name_or_ask(g)).flatten(),
    };
    if name.is_none() {
        // The callback joins the record's one list through the lent view; with none, this VM's own.
        let lent = l.guid != 0
            && crate::script::write_live(|v| v.wait_achievement_name(l.guid, h)).unwrap_or(false);
        let mut model = crate::script::model_mut_of(lua);
        let waits = &mut model.achievement.name_waits;
        // A pending record keeps one callback per tooltip (`0x67d84a`-`0x67d876`).
        if !lent && l.guid != 0 && !waits.contains(&(h, l.guid)) {
            waits.push((h, l.guid));
        }
        drop(model);
        if !force {
            return Ok(());
        }
    }
    let name = name.unwrap_or_else(|| global(lua, "UNKNOWN").unwrap_or_default());
    {
        let mut model = crate::script::model_mut_of(lua);
        clear_content(&mut model, h);
        model.achievement.tooltips.insert(h, l);
    }
    fire_cleared(lua, h);
    append_line(lua, this, (a.title.clone(), WHITE), None, false)?;
    append_line(lua, this, (" ".into(), GOLD), None, false)?;
    let status = if l.completed {
        global(lua, "ACHIEVEMENT_TOOLTIP_COMPLETE").map(|t| {
            fill(
                &t,
                &[
                    Arg::S(&name),
                    Arg::D(l.month.into()),
                    Arg::D(l.day.into()),
                    Arg::D(l.year.into()),
                ],
            )
        })
    } else {
        global(lua, "ACHIEVEMENT_TOOLTIP_IN_PROGRESS").map(|t| fill(&t, &[Arg::S(&name)]))
    };
    append_line(lua, this, (status.unwrap_or_default(), GREEN), None, false)?;
    append_line(lua, this, (" ".into(), GOLD), None, false)?;
    append_line(lua, this, (a.description.clone(), WHITE), None, true)?;
    append_line(lua, this, (" ".into(), GOLD), None, false)?;
    let source = db.source(l.id);
    let all_met = l.bits == [u32::MAX; 4];
    if let Some(source) = source.filter(|s| s.minimum_criteria == 0 || !all_met) {
        let mut left: Option<(String, [f32; 4])> = None;
        let visible = db.criteria_list(source.id).filter(|c| c.flags & 2 == 0);
        // An empty description takes its bit but no cell (`0x6275cb`-`0x6275d5`, `0x62763c`).
        for (i, c) in visible
            .enumerate()
            .filter(|(_, c)| !c.description.is_empty())
        {
            let met = i < 128 && l.bits[i / 32] & (1 << (i % 32)) != 0;
            let cell = (c.description.clone(), if met { MET } else { UNMET });
            match left.take() {
                Some(first) => append_line(lua, this, first, Some(cell), false)?,
                None => left = Some(cell),
            }
        }
        if let Some(first) = left {
            append_line(lua, this, first, None, false)?;
        }
    }
    let id = crate::script::model_mut_of(lua).frame_id(h);
    if let Err(e) =
        crate::script::event::fire_widget_handler(lua, id, "OnTooltipSetAchievement", Vec::new())
    {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
    set_shown(lua, h, true);
    Ok(())
}
