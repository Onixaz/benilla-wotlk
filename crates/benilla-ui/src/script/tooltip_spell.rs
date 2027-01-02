//! The spell and aura tooltip content, in the line order of the spell builder and the aura builder:
//! name and rank; cost and range; cast time and cooldown (omitted for a passive or craft spell, with no
//! "Passive" line); the totems and tools; the required item class, form and reputation, white when met
//! and red when not; the unmet minimum level; reagents, a missing one inline red; the description,
//! gold (white on an aura). `SetPlayerBuff`, and
//! `SetUnitAura` and its siblings on a timed aura, add the gold time-remaining line.
//!
//! The app resolves each spell into a [`SpellTooltipView`] (`$`-tokens, cast, range and duration
//! text), kept in an ask-once store by spell id and pushed ahead of a hover: one store for the
//! views built against the player and one for those built against its pet, which the builder's unit
//! selector asks for. A miss records the id; a `set_spell_by_id` miss also waits, and the app's
//! answer re-renders that tooltip a frame after the hover. That frame is a known difference from
//! the reference, which builds every spell tooltip at the call; a spell no pushed set names, such
//! as an `enchant:` link's, always meets it. A talent or tracking miss shows its view on the next
//! hover.

use crate::script::binding_abi::NumArg;
use mlua::{Lua, MultiValue, Table, Value};

use super::binding_abi::IntCast;
use super::object::frame_handle_of;
use super::tooltip::{append_line, clear_content, fire_cleared, tip_mut};
use super::{Model, TrainerTooltip};
use crate::widget::FrameHandle;

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// The rank column's gray, `0xff808080`.
const GRAY: [f32; 4] = [128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0];
/// The description gold, `0xffffd200`.
const GOLD: [f32; 4] = [1.0, 210.0 / 255.0, 0.0, 1.0];

/// One spell's tooltip, every string resolved by the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpellTooltipView {
    pub name: String,
    /// "Rank N", the name line's gray right column on the spell variant.
    pub rank: Option<String>,
    /// The aura variant's gold right column: the `SpellDispelType.dbc` name, such as "Magic", when
    /// that row's `[+0x28]` flag is set, so Stealth has none.
    pub dispel_type: Option<String>,
    /// The cost cell, such as "35 Mana" or "11 Health, plus 5 per sec": the resolved cost through
    /// the power-type keys, falling back to health, or the runes spent.
    pub cost: Option<String>,
    /// "Uses all Pyrite" and its kin, for a spell with `AttributesEx` bit 2.
    pub use_all_power: Option<String>,
    /// The range cell, or with `dual_range` the enemy one.
    pub range: Option<String>,
    /// With `dual_range`, the friendly cell, printed on a second line (`0x624252`-`0x624381`).
    pub friendly_range: Option<String>,
    /// The friendly and enemy ranges differ.
    pub dual_range: bool,
    /// The cast cell ("1.5 sec cast", "Instant", "Next melee", "Channeled"); `None` omits the cast and
    /// cooldown line, as for a passive or craft spell (`0x624432`-`0x624457`).
    pub cast_time: Option<String>,
    /// The cooldown cell (`SPELL_RECAST_TIME_SEC`): `max(RecoveryTime, CategoryRecoveryTime)`, as
    /// Charge's 15 s is in the category column.
    pub cooldown: Option<String>,
    /// "Requires Wands" (`SPELL_EQUIPPED_ITEM`), from `EquippedItemClass` and
    /// `EquippedItemSubClassMask`.
    pub requires_item: Option<String>,
    /// A worn item matches the class and subclass mask; re-pushed on an equipment change.
    pub item_met: bool,
    /// "Requires Battle Stance" (`SPELL_REQUIRED_FORM`), from the `Stances` mask.
    pub requires_form: Option<String>,
    /// The current shapeshift form matches the mask; the app re-pushes on a form change.
    pub form_met: bool,
    /// "Reagents: Light Feather" (`SPELL_REAGENTS` and the eight reagent slots); the app writes a
    /// missing reagent's inline `|cffff2020` escape.
    pub reagents: Option<String>,
    /// Every reagent is carried, so the brief tooltip leaves the line out (`0x6238a0`).
    pub reagents_met: bool,
    /// "Tools: ..." (`SPELL_TOTEMS`), the totem items and tool categories, a missing one red inline.
    pub totems: Option<String>,
    /// Every one is carried, so the brief tooltip leaves the line out (`0x62487c`).
    pub totems_met: bool,
    /// "Requires ... - ..." (`ITEM_REQ_REPUTATION`), red unless `reputation_met`.
    pub reputation: Option<String>,
    pub reputation_met: bool,
    /// The red `ITEM_MIN_LEVEL` of a passive or trade-skill opener above the unit's level.
    pub min_level: Option<String>,
    /// "2.62% chance to dodge" (`CHANCE_TO_DODGE` and its siblings, by `Effect[0]`), from the
    /// player's live stat, which the app re-pushes as it moves.
    pub chance: Option<String>,
    /// The `$`-substituted description.
    pub description: String,
    /// The `$`-substituted `AuraDescription`, which the aura builder reads; `description` stands in
    /// when it is empty.
    pub aura_description: String,
}

#[cfg(any(test, feature = "fixtures"))]
impl super::UiScript {
    /// Stand in a spell's view built against the player, for a VM with no live view.
    pub fn set_spell_tooltip(&mut self, spell_id: u32, view: SpellTooltipView) {
        self.model_mut().spell_tooltips.insert(spell_id, view);
    }

    /// Stand in a spell's view built against the player's pet, the one the builder's unit selector
    /// renders (`SetPetAction`, `SetSpell` on the pet book, a pet-learn trainer service).
    pub fn set_pet_spell_tooltip(&mut self, spell_id: u32, view: SpellTooltipView) {
        self.model_mut().pet_spell_tooltips.insert(spell_id, view);
    }
}

/// A tooltip method's slot: `is-number`, else `Usage: <name>:<method>(slot)`, then the method's cast,
/// its 32 bits as they are (the 1-based slot's `sub 1` wraps; past the i32 range `_ftol2` gives
/// `0x8000_0000`, no slot).
fn tooltip_slot_arg(
    lua: &Lua,
    this: &Table,
    v: impl crate::script::binding_abi::NumberArg,
    method: &str,
    cast: IntCast,
) -> mlua::Result<u32> {
    match super::binding_abi::number_of(lua, v)? {
        Some(n) => Ok(cast.apply(n) as u32),
        None => {
            let h = frame_handle_of(lua, this)?;
            Err(mlua::Error::runtime(format!(
                "Usage: {}:{method}(slot)",
                super::tooltip::display_name(lua, h)
            )))
        }
    }
}

/// Each shown line's left and right cell as `(text, colour)`.
pub(super) type Drawn = Vec<(Option<String>, Option<[f32; 4]>)>;

pub(super) fn drawn_lines(model: &mut Model, h: FrameHandle) -> mlua::Result<Drawn> {
    let t = tip_mut(model, h)?;
    let n = t.num_lines;
    let cells: Vec<_> = t
        .left_lines
        .iter()
        .take(n)
        .chain(t.right_lines.iter().take(n))
        .copied()
        .collect();
    Ok(cells
        .into_iter()
        .map(|rh| {
            let d = model.region_data.get(&rh);
            (
                d.and_then(|d| d.text.clone()),
                d.and_then(|d| d.vertex_color),
            )
        })
        .collect())
}

/// The spell tooltip builder's view of `spell_id` at the call (`0x6238a0`), against the player,
/// with `alt_caster` its pet or with `inspect` the inspect target (`0x623951`, ahead of the pet):
/// the live view builds it from the state as it is now, as the reference builds it whole at the
/// call and keeps nothing.
pub(super) fn spell_view_of(
    lua: &Lua,
    spell_id: u32,
    alt_caster: bool,
    inspect: bool,
) -> Option<SpellTooltipView> {
    let get = |key: &str| crate::strings::global(lua, key);
    let live = super::read_live(|l| l.spell_tooltip(spell_id, alt_caster, inspect, &get)).flatten();
    #[cfg(any(test, feature = "fixtures"))]
    let live = live.or_else(|| {
        let model = crate::script::model_mut_of(lua);
        let views = if inspect {
            &model.inspect_spell_tooltips
        } else if alt_caster {
            &model.pet_spell_tooltips
        } else {
            &model.spell_tooltips
        };
        views.get(&spell_id).cloned()
    });
    live
}

/// The talent lines [`render_spell`] interleaves (`TOOLTIP_TALENT_RANK`, `TOOLTIP_TALENT_LEARN`):
/// the white "Rank r/m" after the name, the red requirements while locked, the next-rank block and
/// the green learn hint.
#[derive(Clone, Debug, Default)]
pub(super) struct TalentLines {
    /// `Talent.dbc` Flags bit 0: `SetTalent` hands an exceptional talent to the spell builder and
    /// any other to the talent builder, which writes no cost, range, cast, required-item, form,
    /// reagent or chance line.
    pub exceptional: bool,
    /// `TOOLTIP_TALENT_RANK` ("Rank %d/%d") filled from the player's strings; `None` when they
    /// lack the key, and no rank row shows.
    pub rank_line: Option<String>,
    pub reqs: Vec<String>,
    /// The next rank's spell id, 0 for none; `next_desc` is its view's description, built at the
    /// call.
    pub next_spell: u32,
    pub next_desc: Option<String>,
    /// The closing hint lines, in order (`0x622800`).
    pub hints: Vec<TalentHint>,
}

/// One closing hint of a talent tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TalentHint {
    /// `TOOLTIP_TALENT_LEARN`, green: the active group can spend here.
    Learn,
    /// `TALENT_TOOLTIP_ADDPREVIEWPOINT`, green: a preview point can go here.
    AddPreview,
    /// `TALENT_TOOLTIP_REMOVEPREVIEWPOINT`, red: a preview point can come off.
    RemovePreview,
}

/// The talent learn hint's green, `0xff00ff00`.
const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
/// The unmet-requirement red, `0xffff2020` (the item builder's red).
const RED: [f32; 4] = [1.0, 32.0 / 255.0, 32.0 / 255.0, 1.0];

/// The spell builder's options; `Default` is the plain spell hover.
#[derive(Clone, Copy, Default)]
pub(super) struct SpellRenderOpts {
    /// The aura builder: gold name, white description, the dispel class at right.
    pub(super) aura: bool,
    /// `param6` showRank, the gray "Rank N" column: `SetSpell` passes 0, `SetAction` 1.
    pub(super) show_rank: bool,
    /// `param5` altCaster, the unit selector: the view is the one built against the pet bar's pet
    /// (`0x5d3390(0)`, `0x623984`-`0x6239a1`), and the totem and reagent lines drop. `SetPetAction`
    /// sets it, `SetSpell` on the pet book and `SetTrainerService` for a `LEARN_PET_SPELL` service.
    pub(super) alt_caster: bool,
    /// `SetSpell`'s isInspect (`0x623951`-`0x623979`): the unit selector takes the inspect target
    /// ahead of the pet, and the level, cost, form and range cells read that unit; the haste and
    /// the ranged weapon scale stay the active player's (`0x7ff257`, `0x7ff2ab`).
    pub(super) inspect: bool,
    /// `SetSpell`'s `brief` (`0x6238a0`), which `SetAction`, `SetShapeshift` and `SetPossession`
    /// pass while `UberTooltips` is off: the name and rank, the cooldown and only the unmet
    /// requirements, with no cost, range, cast time, chance or description.
    pub(super) brief: bool,
    /// The remaining cooldown in milliseconds, 0 for none: the white `ITEM_COOLDOWN_TIME` line
    /// (`0x624ff0`), which the brief tooltip keeps.
    pub(super) cooldown_ms: u32,
}

/// The action, stance and possess bars' `brief` (`0x6312fd`, `0x6256ce`, `0x625855`):
/// `UberTooltips` off.
fn brief_tooltips(lua: &Lua) -> bool {
    let model = crate::script::model_mut_of(lua);
    model
        .cvars
        .get("ubertooltips")
        .is_some_and(|c| crate::script::cvars::sstr_to_int(&c.value) == 0)
}

/// The remaining cooldown the action setter hands the builders (`0x63122b`-`0x631256`,
/// `0x631328`-`0x631361`), 0 for one that is not running or on hold.
fn action_cooldown_ms(lua: &Lua, slot: u32) -> u32 {
    let (start, duration, enabled) = super::action::cooldown(lua, slot);
    super::action::cooldown_left_ms(lua, Some((start, duration, enabled != 0)))
}

/// A spell or spell macro slot's tooltip (`0x631368`, `0x630f90`): the rank shown, brief by
/// `UberTooltips`. Answers whether the cooldown line shows, as the builder does (`0x6252e6`).
fn set_action_spell(lua: &Lua, this: &Table, slot: u32, spell_id: u32) -> mlua::Result<bool> {
    let opts = SpellRenderOpts {
        show_rank: true,
        brief: brief_tooltips(lua),
        cooldown_ms: action_cooldown_ms(lua, slot),
        ..Default::default()
    };
    set_spell_by_id(lua, this, spell_id, None, opts, None)?;
    Ok(opts.cooldown_ms > 0)
}

/// An item or item macro slot's tooltip (`0x6312b0`, `0x630eb8`), with the cooldown line only for
/// an item the player holds (`held`); else the template's (`0x6312e0`, `0x630ef6`). Answers whether
/// the cooldown line shows, as the builder does.
fn set_action_item(
    lua: &Lua,
    this: &Table,
    slot: u32,
    item_id: u32,
    held: bool,
) -> mlua::Result<bool> {
    let cooldown_ms = if held {
        action_cooldown_ms(lua, slot)
    } else {
        0
    };
    super::tooltip_item::render_action_item(lua, this, item_id, cooldown_ms)?;
    Ok(cooldown_ms > 0)
}

fn render_spell(
    lua: &Lua,
    this: &Table,
    v: &SpellTooltipView,
    opts: SpellRenderOpts,
    remaining: Option<String>,
    talent: Option<&TalentLines>,
) -> mlua::Result<()> {
    render_spell_lines(lua, this, v, opts, remaining, talent)?;
    if !opts.aura {
        let h = frame_handle_of(lua, this)?;
        let id = crate::script::model_mut_of(lua).frame_id(h);
        if let Err(e) = super::event::fire_widget_handler(lua, id, "OnTooltipSetSpell", Vec::new())
        {
            crate::script::model_mut_of(lua).record_lua_error(&e);
        }
    }
    Ok(())
}

/// The cost and range line, white; a dual range takes two (`0x6241ec`-`0x6243cf`). The first of
/// those gives its left cell to a space beside a cost, which the friendly line then carries; with
/// no cost the enemy text stands on the left of both.
fn cost_and_range(lua: &Lua, this: &Table, v: &SpellTooltipView) -> mlua::Result<()> {
    // The builder's line writer (`0x61fec0`): an empty left takes the right, two empties add none.
    let line = |left: &str, right: &str| {
        let (left, right) = if left.is_empty() {
            (right, "")
        } else {
            (left, right)
        };
        if left.is_empty() {
            return Ok(());
        }
        let right = (!right.is_empty()).then(|| (right.to_string(), WHITE));
        append_line(lua, this, (left.to_string(), WHITE), right, false)
    };
    let cost = v.cost.as_deref().unwrap_or_default();
    let range = v.range.as_deref().unwrap_or_default();
    if !v.dual_range {
        return line(cost, range);
    }
    let friendly = v.friendly_range.as_deref();
    if cost.is_empty() {
        line(range, "")?;
        line(range, friendly.unwrap_or_default())
    } else {
        line(" ", range)?;
        line(cost, friendly.unwrap_or(range))
    }
}

/// The lines; `OnTooltipSetSpell` follows them for the spell builders (`0x6238a0`), not the aura's.
fn render_spell_lines(
    lua: &Lua,
    this: &Table,
    v: &SpellTooltipView,
    opts: SpellRenderOpts,
    remaining: Option<String>,
    talent: Option<&TalentLines>,
) -> mlua::Result<()> {
    let SpellRenderOpts {
        aura,
        show_rank,
        alt_caster,
        inspect: _,
        brief,
        cooldown_ms,
    } = opts;
    // The spell builder writes the name white, the aura builder gold.
    let name_color = if aura { GOLD } else { WHITE };
    let right = if aura {
        v.dispel_type.clone().map(|t| (t, GOLD))
    } else {
        v.rank
            .clone()
            .filter(|_| show_rank || brief)
            .map(|t| (t, GRAY))
    };
    append_line(lua, this, (v.name.clone(), name_color), right, false)?;
    let talent_builder = talent.is_some_and(|t| !t.exceptional);
    // The talent head: the white rank line, then the red requirements while locked.
    if let Some(t) = talent {
        if let Some(rank) = &t.rank_line {
            append_line(lua, this, (rank.clone(), WHITE), None, false)?;
        }
        for req in &t.reqs {
            append_line(lua, this, (req.clone(), RED), None, true)?;
        }
    }
    if !aura && !talent_builder && !brief {
        cost_and_range(lua, this, v)?;
        if let Some(ct) = &v.cast_time {
            match &v.cooldown {
                Some(cd) => append_line(
                    lua,
                    this,
                    (ct.clone(), WHITE),
                    Some((cd.clone(), WHITE)),
                    false,
                )?,
                None => append_line(lua, this, (ct.clone(), WHITE), None, false)?,
            }
        }
    }
    // The requirement lines; the brief tooltip keeps only an unmet one.
    if !aura && !talent_builder {
        if let Some(totems) = v
            .totems
            .as_ref()
            .filter(|_| !alt_caster && (!brief || !v.totems_met))
        {
            append_line(lua, this, (totems.clone(), WHITE), None, false)?;
        }
        // The one requirement line that wraps (`0x624ad4`).
        if let Some(req) = v.requires_item.as_ref().filter(|_| !brief || !v.item_met) {
            let color = if v.item_met { WHITE } else { RED };
            append_line(lua, this, (req.clone(), color), None, true)?;
        }
        if let Some(req) = v.requires_form.as_ref().filter(|_| !brief || !v.form_met) {
            let color = if v.form_met { WHITE } else { RED };
            append_line(lua, this, (req.clone(), color), None, false)?;
        }
        if let Some(req) = v
            .reputation
            .as_ref()
            .filter(|_| !brief || !v.reputation_met)
        {
            let color = if v.reputation_met { WHITE } else { RED };
            append_line(lua, this, (req.clone(), color), None, false)?;
        }
        if let Some(level) = v.min_level.as_ref().filter(|_| !brief) {
            append_line(lua, this, (level.clone(), RED), None, false)?;
        }
        // Reagents, white and wrapped, unless altCaster drops them.
        if let Some(reagents) = v
            .reagents
            .as_ref()
            .filter(|_| !alt_caster && (!brief || !v.reagents_met))
        {
            append_line(lua, this, (reagents.clone(), WHITE), None, true)?;
        }
        // The remaining cooldown, between the reagents and the chance (`0x624ff0`).
        if cooldown_ms > 0 {
            let get = |key: &str| crate::strings::global(lua, key);
            if let Some(text) =
                super::tooltip::duration_text(cooldown_ms, "ITEM_COOLDOWN_TIME", true, &get)
            {
                append_line(lua, this, (text, WHITE), None, false)?;
            }
        }
        // The chance line, white and unwrapped, between the reagents and the description.
        if let Some(chance) = v.chance.as_ref().filter(|_| !brief) {
            append_line(lua, this, (chance.clone(), WHITE), None, false)?;
        }
        if let Some(all) = v.use_all_power.as_ref().filter(|_| !brief) {
            append_line(lua, this, (all.clone(), WHITE), None, false)?;
        }
    }
    let desc = if aura && !v.aura_description.is_empty() {
        &v.aura_description
    } else {
        &v.description
    };
    if !desc.is_empty() && !brief {
        let color = if aura { WHITE } else { GOLD };
        append_line(lua, this, (desc.clone(), color), None, true)?;
    }
    // The talent tail: the white `TOOLTIP_TALENT_NEXT_RANK` header over the next rank's gold
    // description, then the green `TOOLTIP_TALENT_LEARN` hint. Both are the player's own strings;
    // without them the line is skipped.
    if let Some(t) = talent {
        // The talent builder skips a rank with an empty description, header and all.
        let next = t
            .next_desc
            .as_ref()
            .filter(|n| !talent_builder || !n.is_empty());
        if let Some(next) = next {
            // The talent builder's gold `" "` spacer after a description.
            if talent_builder && !desc.is_empty() {
                append_line(lua, this, (" ".into(), GOLD), None, false)?;
            }
            if let Some(header) = crate::strings::global(lua, "TOOLTIP_TALENT_NEXT_RANK") {
                append_line(lua, this, (header, WHITE), None, false)?;
            }
            append_line(lua, this, (next.clone(), GOLD), None, true)?;
        }
        for hint in &t.hints {
            let (key, colour) = match hint {
                TalentHint::Learn => ("TOOLTIP_TALENT_LEARN", GREEN),
                TalentHint::AddPreview => ("TALENT_TOOLTIP_ADDPREVIEWPOINT", GREEN),
                TalentHint::RemovePreview => ("TALENT_TOOLTIP_REMOVEPREVIEWPOINT", RED),
            };
            if let Some(text) = crate::strings::global(lua, key) {
                append_line(lua, this, (text, colour), None, false)?;
            }
        }
    }
    // The time-remaining line (`SetPlayerBuff` only) is the title's gold `0xffffd200`, not the
    // description's white: a 1.12.1 screenshot reads (255, 210, 0) on it.
    if let Some(rem) = remaining {
        append_line(lua, this, (rem, GOLD), None, false)?;
    }
    Ok(())
}

/// `GameTooltip:SetTalent`'s render: the talent's spell plus its talent lines; a missing next-rank
/// view is asked for.
pub(super) fn set_spell_with_talent(
    lua: &Lua,
    this: &Table,
    spell_id: u32,
    talent: TalentLines,
    opts: SpellRenderOpts,
) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    {
        let mut model = crate::script::model_mut_of(lua);
        clear_content(&mut model, h);
    }
    fire_cleared(lua, h);
    {
        let mut model = crate::script::model_mut_of(lua);
        if let Ok(t) = tip_mut(&mut model, h) {
            t.spell_id = spell_id;
            t.next_rank_spell = talent.next_spell;
        }
    }
    match spell_view_of(lua, spell_id, opts.alt_caster, opts.inspect) {
        Some(v) => render_spell(lua, this, &v, opts, None, Some(&talent))?,
        None => {
            // No view yet: the rank line alone until the next hover.
            if let Some(rank) = &talent.rank_line {
                append_line(lua, this, (rank.clone(), WHITE), None, false)?;
            }
        }
    }
    super::tooltip::show_or_hide_empty(lua, h);
    Ok(())
}

/// The reward-spell hover: the spell, its name as the fallback, or an empty tooltip.
fn set_reward_spell(
    lua: &Lua,
    this: &Table,
    spell: Option<(u32, Option<String>)>,
) -> mlua::Result<()> {
    match spell {
        Some((id, name)) => set_spell_by_id(lua, this, id, name, SpellRenderOpts::default(), None),
        None => {
            let h = frame_handle_of(lua, this)?;
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            super::tooltip::show_or_hide_empty(lua, h);
            Ok(())
        }
    }
}

pub(super) fn set_spell_by_id(
    lua: &Lua,
    this: &Table,
    spell_id: u32,
    fallback_name: Option<String>,
    opts: SpellRenderOpts,
    remaining: Option<String>,
) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    {
        let mut model = crate::script::model_mut_of(lua);
        clear_content(&mut model, h);
    }
    fire_cleared(lua, h);
    fill_spell(lua, this, h, spell_id, fallback_name, opts, remaining)
}

/// Fill a cleared tooltip with the spell's view, or with the fallback name and a wait on the ask.
fn fill_spell(
    lua: &Lua,
    this: &Table,
    h: FrameHandle,
    spell_id: u32,
    fallback_name: Option<String>,
    opts: SpellRenderOpts,
    remaining: Option<String>,
) -> mlua::Result<()> {
    if !opts.aura {
        let mut model = crate::script::model_mut_of(lua);
        if let Ok(t) = tip_mut(&mut model, h) {
            t.spell_id = spell_id;
        }
    }
    match spell_view_of(lua, spell_id, opts.alt_caster, opts.inspect) {
        Some(v) => render_spell(lua, this, &v, opts, remaining, None)?,
        None => {
            if let Some(name) = fallback_name.clone() {
                append_line(lua, this, (name, WHITE), None, false)?;
            }
        }
    }
    super::tooltip::show_or_hide_empty(lua, h);
    Ok(())
}

/// A macro slot's tooltip (`0x630d20`): the bound item's or spell's under `#showtooltip`, the
/// macro's name in white without it or with nothing bound, and none for a macro that is gone or a
/// command that names nothing (the spell builder's miss, `0x623920`). Answers whether it needs
/// refreshing, as a dynamic macro always does.
fn set_action_macro(lua: &Lua, this: &Table, slot: u32, index: u32) -> mlua::Result<bool> {
    // The same lookup as `GetActionText` and the bar icon, so the three agree on a slot's macro.
    let name = crate::script::model_mut_of(lua)
        .macros
        .get(index as usize)
        .map(|m| m.name.clone());
    let shown = name
        .as_ref()
        .and_then(|_| super::read_live(|l| l.macro_tooltip(index)).flatten())
        .filter(|m| m.show_tooltip)
        .unwrap_or_default();
    if shown.item != 0 {
        // A broken item is not found (`0x630df3`).
        let held = {
            let model = crate::script::model_mut_of(lua);
            super::item_search::holds(&model, shown.item, false)
        };
        return Ok(set_action_item(lua, this, slot, shown.item, held)? || shown.dynamic);
    }
    if let Ok(spell_id @ 1..) = u32::try_from(shown.spell) {
        return Ok(set_action_spell(lua, this, slot, spell_id)? || shown.dynamic);
    }
    let h = frame_handle_of(lua, this)?;
    clear_content(&mut crate::script::model_mut_of(lua), h);
    fire_cleared(lua, h);
    if let Some(name) = name.filter(|_| shown.spell == 0) {
        append_line(lua, this, (name, WHITE), None, false)?;
    }
    super::tooltip::show_or_hide_empty(lua, h);
    // The name's leg answers nothing, dynamic or not (`0x630ff3`).
    Ok(shown.spell != 0 && shown.dynamic)
}

/// Register the spell and aura content methods on the GameTooltip method table.
pub(super) fn install_methods(lua: &Lua, m: &Table) -> mlua::Result<()> {
    // GameTooltip:GetSpell() (`0x61f0f0`): name, rank and id of the shown spell, then of a
    // talent's next rank.
    m.set(
        "GetSpell",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let (ids, source) = {
                let mut model = crate::script::model_mut_of(lua);
                let t = tip_mut(&mut model, h)?;
                let ids = [t.spell_id, t.next_rank_spell];
                (ids, model.spell_info.clone())
            };
            let mut out = Vec::new();
            for id in ids {
                if let Some(info) = source.as_ref().and_then(|s| s.spell_info(id, false)) {
                    out.push(mlua::Value::String(lua.create_string(&info.name)?));
                    out.push(mlua::Value::String(lua.create_string(&info.rank)?));
                    out.push(mlua::Value::Integer(i64::from(id)));
                }
            }
            Ok(MultiValue::from_vec(out))
        })?,
    )?;
    // GameTooltip:SetSpell(bookId, bookType) (`0x6259e0`): the spellbook hover. A `bookId` that
    // fails `is-number`, a `bookType` that fails `is-string` (a number passes), or a slot outside
    // `[0, 0x400)` raises `Invalid spell slot in <name>:SetSpell`. The slot is `_ftol2` of the
    // double less 1 (`0x625a3f`, `0x625a48`), so 0.5 is slot 0 and NaN or a number past the i32
    // range is `0x8000_0000`, below 0. The pet book is read when `bookType` is "pet", else the
    // player's; the pet flag also picks the cooldown bank it passes.
    m.set(
        "SetSpell",
        lua.create_function(|lua, (this, book_id, book_type): (Table, NumArg, Value)| {
            let slot = match (
                super::binding_abi::number_of(lua, book_id)?,
                super::binding_abi::optional_string(lua, &book_type),
            ) {
                (Some(n), Some(t)) => Some((super::binding_abi::ftol(n - 1.0), t)),
                _ => None,
            };
            let Some((book_id, book_type)) = slot.and_then(|(s, t)| {
                u32::try_from(s)
                    .ok()
                    .filter(|s| *s < 0x400)
                    .map(|s| (s + 1, t))
            }) else {
                let h = frame_handle_of(lua, &this)?;
                return Err(mlua::Error::runtime(format!(
                    "Invalid spell slot in {}:SetSpell",
                    super::tooltip::display_name(lua, h)
                )));
            };
            let (spell_id, name) = {
                let model = crate::script::model_mut_of(lua);
                match super::spellbook::book_slot(&model, book_id, &book_type) {
                    Some(s) => (s.spell_id, Some(s.name.clone())),
                    None => return Ok(()),
                }
            };
            // The pet book's flag is also the builder's unit selector.
            let opts = SpellRenderOpts {
                alt_caster: super::spellbook::is_pet_book(&book_type),
                ..Default::default()
            };
            set_spell_by_id(lua, &this, spell_id, name, opts, None)
        })?,
    )?;
    // GameTooltip:SetSpellByID(id[, isPet[, showRank]]) (`0x625b90`): a known spell's tooltip, the
    // totem bar's hover. A non-number or negative id raises; a spell not known is a no-op.
    m.set(
        "SetSpellByID",
        lua.create_function(|lua, args: MultiValue| {
            let Some(Value::Table(this)) = args.front().cloned() else {
                return Err(mlua::Error::runtime("Usage: SetSpellByID(id)"));
            };
            // `is-number`, then `lua_tointeger` (`0x625bd5`: half to even, 0x80000000 past the
            // i32 range), and a negative raises (`0x625be1`).
            let id = match args.get(1) {
                Some(v) => super::binding_abi::number_of(lua, v.clone())?
                    .map(super::binding_abi::tointeger),
                None => None,
            };
            let Some(spell_id) = id.and_then(|i| u32::try_from(i).ok()) else {
                let who = {
                    let h = frame_handle_of(lua, &this)?;
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    model
                        .arena
                        .frame(h)
                        .and_then(|f| f.name.clone())
                        .unwrap_or_else(|| "<unnamed>".to_string())
                };
                return Err(mlua::Error::runtime(format!(
                    "Invalid spell ID in {who}:SetSpellByID"
                )));
            };
            let is_pet = super::binding_abi::bool_or_default(args.get(2), false);
            let show_rank = super::binding_abi::bool_or_default(args.get(3), false);
            let name = {
                let model = crate::script::model_mut_of(lua);
                if !super::multicast::has_spell(&model, spell_id, is_pet) {
                    return Ok(());
                }
                let find = |slots: &[super::SpellSlotView]| {
                    slots
                        .iter()
                        .find(|s| s.spell_id == spell_id)
                        .map(|s| s.name.clone())
                };
                if is_pet {
                    find(&super::spellbook::live_pet_book(&model).slots)
                } else {
                    find(&super::spellbook::live_book().book.slots)
                }
            };
            // The pet flag is also the builder's unit selector, as `SetSpell`'s.
            let opts = SpellRenderOpts {
                show_rank,
                alt_caster: is_pet,
                ..Default::default()
            };
            set_spell_by_id(lua, &this, spell_id, name, opts, None)
        })?,
    )?;
    // GameTooltip:SetShapeshift(index): the stance-bar hover, the form's spell tooltip.
    m.set(
        "SetShapeshift",
        lua.create_function(|lua, (this, index): (Table, NumArg)| {
            // `0x625630`: `is-number` or the usage error, the inline cast (`0x62568e`), 1 taken off
            // and tested unsigned against the form count, so 0 names no form.
            let index = tooltip_slot_arg(lua, &this, index, "SetShapeshift", IntCast::Chop)?;
            let forms = super::shapeshift::forms(lua);
            let (spell_id, name) = match forms.get(index.wrapping_sub(1) as usize) {
                Some(f) => (f.view.spell_id, Some(f.view.name.clone())),
                None => return Ok(()),
            };
            let opts = SpellRenderOpts {
                brief: brief_tooltips(lua),
                ..Default::default()
            };
            set_spell_by_id(lua, &this, spell_id, name, opts, None)
        })?,
    )?;
    // GameTooltip:SetPetAction(index): the pet-bar hover for a spell slot, built against the pet
    // (the unit selector); the stock `PetActionButton_OnEnter` builds a token's tooltip itself
    // (`PetActionBarFrame.lua:290`). A slot with no spell is a no-op.
    m.set(
        "SetPetAction",
        lua.create_function(|lua, (this, index): (Table, NumArg)| {
            // `0x625470`: `is-number` or the usage error, `_ftol2` (`0x6254bb`), 1 taken off and
            // tested unsigned against the 10 slots.
            let index = tooltip_slot_arg(lua, &this, index, "SetPetAction", IntCast::Ftol)?;
            let slot = super::pet::live_slot(lua, index).filter(|s| !s.is_token);
            let (spell_id, name) = match slot {
                Some(s) => match s.spell_id {
                    Some(id) => (id, s.name),
                    None => return Ok(()),
                },
                None => return Ok(()),
            };
            let opts = SpellRenderOpts {
                alt_caster: true,
                ..Default::default()
            };
            set_spell_by_id(lua, &this, spell_id, name, opts, None)
        })?,
    )?;
    // GameTooltip:SetPossession(slot) (`0x6257c0`): the possess bar's spell slot, the held possess
    // spell's tooltip. A non-number raises; any slot but 1, or no spell, is a no-op. The slot
    // takes the inline cast under the chop control word (`0x625821`: truncation, the qword's low
    // dword), so 1.9 and 2^32 + 1 are slot 1.
    m.set(
        "SetPossession",
        lua.create_function(|lua, (this, slot): (Table, Value)| {
            let Some(slot) = super::binding_abi::number_of(lua, slot)? else {
                let who = {
                    let h = frame_handle_of(lua, &this)?;
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    model
                        .arena
                        .frame(h)
                        .and_then(|f| f.name.clone())
                        .unwrap_or_else(|| "<unnamed>".to_string())
                };
                return Err(mlua::Error::runtime(format!(
                    "Usage: {who}:SetPossession(slot)"
                )));
            };
            let held = super::pet::held_possess().map(|p| (p.spell_id, p.name));
            match held {
                Some((spell_id, name)) if super::binding_abi::chop(slot) == 1 => {
                    let opts = SpellRenderOpts {
                        brief: brief_tooltips(lua),
                        ..Default::default()
                    };
                    set_spell_by_id(lua, &this, spell_id, name, opts, None)
                }
                _ => Ok(()),
            }
        })?,
    )?;
    // GameTooltip:SetUnitAura("unit", [index] or ["name", "rank"][, "filter"]) (`0x626240`), and
    // SetUnitBuff (`0x6262c0`) and SetUnitDebuff (`0x626350`) with the sign forced as `UnitBuff`
    // forces it: the aura variant of the aura `UnitAura` finds, through the builder `0x625f00`.
    // A timed aura, on any unit, appends the time-remaining line (`0x62600a`-`0x62604f`), its
    // text `0x61a9e0`'s (`tooltip::duration_text`) off `max(0, expiry - now)`. A miss leaves the
    // plate as it was (`0x625fbe`).
    for (verb, helpful) in [
        ("SetUnitAura", None),
        ("SetUnitBuff", Some(true)),
        ("SetUnitDebuff", Some(false)),
    ] {
        m.set(
            verb,
            lua.create_function(move |lua, (this, args): (Table, MultiValue)| {
                let args = args.into_vec();
                let Some(q) = crate::script::aura::AuraQuery::read_signed(lua, &args, helpful)?
                else {
                    let who = {
                        let h = frame_handle_of(lua, &this)?;
                        let model = lua
                            .app_data_ref::<crate::script::ModelCell>()
                            .expect("model app_data");
                        model
                            .arena
                            .frame(h)
                            .and_then(|f| f.name.clone())
                            .unwrap_or_else(|| "<unnamed>".to_string())
                    };
                    return Err(mlua::Error::runtime(format!(
                        r#"Usage: {who}:{verb}("unit", [index] or ["name", "rank"][, "filter"])"#
                    )));
                };
                let (spell_id, name, remaining_ms) = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    let Some(a) = crate::script::aura::find(&model, &q) else {
                        return Ok(());
                    };
                    // The reference counts integer milliseconds off `GetTickCount`; this rounds
                    // the float clock to the nearest one.
                    let ms = (a.duration > 0.0).then(|| {
                        ((a.expiration_time - model.now) * 1000.0)
                            .round()
                            .clamp(0.0, f64::from(u32::MAX)) as u32
                    });
                    (a.spell_id, a.name, ms)
                };
                let remaining = remaining_ms.and_then(|ms| {
                    let g = lua.globals();
                    super::tooltip::duration_text(ms, "SPELL_TIME_REMAINING", true, &|key| {
                        g.get::<String>(key).ok()
                    })
                });
                set_spell_by_id(
                    lua,
                    &this,
                    spell_id,
                    name,
                    SpellRenderOpts {
                        aura: true,
                        ..Default::default()
                    },
                    remaining,
                )
            })?,
        )?;
    }
    // GameTooltip:SetTracking() (`0x625940`), the tracking button's hover: the town type's name
    // gold, else the tracking spell's aura tooltip (name gold, aura description white), else
    // `MINIMAP_TRACKING_TOOLTIP_NONE` gold.
    m.set(
        "SetTracking",
        lua.create_function(|lua, this: Table| {
            let (town, spell) = {
                let model = crate::script::model_mut_of(lua);
                let t = &model.minimap_tracking;
                let active = t.spell();
                let spell = super::spellbook::live_book()
                    .tracking
                    .iter()
                    .find(|s| s.spell_id == active && active != 0)
                    .map(|s| (s.spell_id, s.name.clone()));
                (t.town.map(|i| super::TOWN_TYPES[i].token), spell)
            };
            let h = frame_handle_of(lua, &this)?;
            {
                let mut model = crate::script::model_mut_of(lua);
                clear_content(&mut model, h);
            }
            fire_cleared(lua, h);
            match (town, spell) {
                (None, Some((spell_id, name))) => {
                    match spell_view_of(lua, spell_id, false, false) {
                        Some(v) => {
                            append_line(lua, &this, (v.name.clone(), GOLD), None, false)?;
                            let desc = if !v.aura_description.is_empty() {
                                &v.aura_description
                            } else {
                                &v.description
                            };
                            if !desc.is_empty() {
                                append_line(lua, &this, (desc.clone(), WHITE), None, true)?;
                            }
                        }
                        // No view yet: the name alone, gold.
                        None => append_line(lua, &this, (name, GOLD), None, false)?,
                    }
                }
                (town, _) => {
                    let token = town.unwrap_or("MINIMAP_TRACKING_TOOLTIP_NONE");
                    let text = super::get_text::global_text(lua, token);
                    append_line(lua, &this, (text, GOLD), None, false)?;
                }
            }
            super::tooltip::show_or_hide_empty(lua, h);
            Ok(())
        })?,
    )?;
    // GameTooltip:SetQuestRewardSpell() / SetQuestLogRewardSpell(): the hover of a reward slot
    // whose `rewardType` is "spell" (`QuestFrameTemplates.xml:150`, `QuestLogFrame.xml:115`), the
    // quest's reward spell or an empty tooltip.
    m.set(
        "SetQuestRewardSpell",
        lua.create_function(|lua, this: Table| {
            let id = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model
                    .quest
                    .as_ref()
                    .and_then(|q| q.reward_spell.as_ref())
                    .map(|s| (s.spell_id, s.name.clone()))
            };
            set_reward_spell(lua, &this, id)
        })?,
    )?;
    m.set(
        "SetQuestLogRewardSpell",
        lua.create_function(|lua, this: Table| {
            let id = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model
                    .selected_quest_detail()
                    .and_then(|d| d.reward_spell)
                    .map(|s| (s.spell_id, s.name))
            };
            set_reward_spell(lua, &this, id)
        })?,
    )?;
    // GameTooltip:SetAction(slot) (`0x631000`): the action-bar hover by payload kind: a spell
    // (0x00) to the spell builder, an item (0x80) to the item builder, a macro (0x40) to what its
    // record shows. It answers 1 for a running cooldown or a dynamic macro, which the stock
    // button refreshes the tooltip on, else nil. Not built: a pet slot's cooldown line and its 1.
    m.set(
        "SetAction",
        lua.create_function(|lua, (this, slot): (Table, NumArg)| {
            // `is-number` or the usage error, `_ftol2` (`0x63104d`), its 32 bits handed on.
            let slot = tooltip_slot_arg(lua, &this, slot, "SetAction", IntCast::Ftol)?;
            let action = {
                let model = crate::script::model_mut_of(lua);
                crate::script::action_slots::word(&model, slot)
            };
            let Some(a) = action else {
                return Ok(Value::Nil);
            };
            let refresh = match a.kind {
                0x00 => set_action_spell(lua, &this, slot, a.action)?,
                0x80 => {
                    // An equippable item is found broken too (`0x631206`), any other is not.
                    let held = {
                        let model = crate::script::model_mut_of(lua);
                        let equippable = super::item_stats::item_record(&model, a.action)
                            .is_some_and(|t| t.inventory_type != 0);
                        super::item_search::holds(&model, a.action, equippable)
                    };
                    set_action_item(lua, &this, slot, a.action, held)?
                }
                0x40 => set_action_macro(lua, &this, slot, a.action)?,
                // A pet-action slot (`0x631000`'s pet leg): the pet bar's spell at the slot's
                // index, built against the pet; a mode or order its `PET_MODE_*`/`PET_ACTION_*`
                // text alone.
                0x10 => {
                    let view = super::pet::live_slot(lua, a.action + 1)
                        .map(|s| (s.is_token, s.name, s.spell_id));
                    match view {
                        Some((false, name, Some(spell_id))) => {
                            let opts = SpellRenderOpts {
                                alt_caster: true,
                                ..Default::default()
                            };
                            set_spell_by_id(lua, &this, spell_id, name, opts, None)?;
                        }
                        Some((true, Some(key), _)) => {
                            let text: Option<String> = lua.globals().get(key.as_str())?;
                            let h = frame_handle_of(lua, &this)?;
                            {
                                let mut model = crate::script::model_mut_of(lua);
                                clear_content(&mut model, h);
                            }
                            fire_cleared(lua, h);
                            if let Some(text) = text {
                                append_line(lua, &this, (text, WHITE), None, false)?;
                            }
                            super::tooltip::show_or_hide_empty(lua, h);
                        }
                        _ => {}
                    }
                    false
                }
                _ => false,
            };
            Ok(super::binding_abi::flag(refresh))
        })?,
    )?;

    // GameTooltip:SetTrainerService(index) (`0x62e900`): the trainer detail icon's hover
    // (`Blizzard_TrainerUI.xml:442`). It writes no line itself and hands a shared builder the
    // subject the app resolved (`TrainerService::tooltip`); a header or past the end raises.
    m.set(
        "SetTrainerService",
        lua.create_function(|lua, (this, index): (Table, Value)| {
            const INVALID: &str = "Invalid trainer service in SetTrainerService(index)";
            let index = match index {
                Value::Integer(i) => i,
                Value::Number(n) => n as i64,
                _ => return Err(mlua::Error::runtime(INVALID)),
            };
            let Some(subject) = super::trainer::service_tooltip(lua, index) else {
                return Err(mlua::Error::runtime(INVALID));
            };
            match subject {
                // The item builder (`0x6277f0`) with its last flag set, which skips the sell
                // price; id 0 or a template in flight renders empty.
                TrainerTooltip::Item(item_id) => super::tooltip_item::render_by_id(
                    lua,
                    &this,
                    item_id,
                    super::tooltip_item::Sell::Skip,
                ),
                TrainerTooltip::Spell {
                    spell_id,
                    alt_caster,
                } => set_spell_by_id(
                    lua,
                    &this,
                    spell_id,
                    None,
                    SpellRenderOpts {
                        alt_caster,
                        ..Default::default()
                    },
                    None,
                ),
            }
        })?,
    )?;
    Ok(())
}
