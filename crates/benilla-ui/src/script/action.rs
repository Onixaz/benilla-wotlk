//! The action-bar bindings. The app pushes what each of the 120 slots shows and its per-frame
//! state, and drains the queued `UseAction` presses and the slot writes the cursor made
//! (`CMSG_SET_ACTION_BUTTON`); the engine keeps each slot's packed `(kind, action)` so the cursor
//! can move a slot without the app. Actions are keyed by Lua action id, 1..120, one more than the
//! wire's slot index. FrameXML's bonus bar shows actions `(6 + offset - 1) * 12 + i` for the
//! app-pushed `GetBonusBarOffset`.

use crate::script::binding_abi::NumArg;
use mlua::{Lua, MultiValue, Value};

use super::binding_abi::flag;
use super::model::Model;

/// The kind byte, bits 24-31 of the packed slot word (vmangos `Player.h:133`). Must match
/// `benilla_protocol`'s `ACTION_KIND_*`; this crate has no protocol dependency.
pub(crate) const ACTION_KIND_SPELL: u8 = 0x00;
/// A pet-action slot, `0x10000000 | index` (`0x5a78c0`), which the temporary bar writes.
pub(crate) const ACTION_KIND_PET: u8 = 0x10;
pub(crate) const ACTION_KIND_EQUIPMENT_SET: u8 = 0x20;
pub(crate) const ACTION_KIND_MACRO: u8 = 0x40;
pub(crate) const ACTION_KIND_ITEM: u8 = 0x80;

/// What one action slot shows; the app resolves the icon before pushing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActionSlot {
    /// The icon texture path (`Interface\Icons\…`); `None` shows the slot's fallback.
    pub texture: Option<String>,
    /// The kind byte, one of the `ACTION_KIND_*` above.
    pub kind: u8,
    /// The spell, macro or item id (bits 0-23 of the packed slot word).
    pub action: u32,
    /// `GetActionCount`'s bag count for an item slot, 0 otherwise.
    pub count: u32,
    /// `IsConsumableAction`: the reference reads only the slot's item template, so this rides the
    /// icon's push, not [`ActionState`]'s.
    pub consumable: bool,
    /// `IsStackableAction`: an item slot whose template stacks past one (`0x5a8470`, record
    /// `+0x5c`); it rides the icon's push as [`Self::consumable`] does.
    pub stackable: bool,
    /// A pet-action slot's spell (`0x5a80e0`), `None` for an order, a mode or an empty action.
    pub pet_spell: Option<u32>,
}

/// An action slot's icon as the app resolves it (`0x5a97f0`): a texture path, or a pet mode's or
/// order's `PET_%s_TEXTURE` global, which the VM reads (`0x5a9ac4`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionIcon {
    Path(String),
    Global(&'static str),
}

/// One action's per-frame state, read by `IsUsableAction`, `IsActionInRange`, `GetActionCooldown`
/// and kin; kept apart from [`ActionSlot`] so its churn never fires `ACTIONBAR_SLOT_CHANGED`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ActionState {
    /// `IsUsableAction`'s first return: castable now.
    pub usable: bool,
    /// `IsUsableAction`'s second return: unusable only for lack of power (FrameXML's blue tint).
    pub not_enough_mana: bool,
    /// `IsActionInRange`: `None` (nil) for a rangeless action or no target, else 1 or 0.
    pub in_range: Option<bool>,
    /// `ActionHasRange`: the action's spell has a range to test.
    pub has_range: bool,
    /// `IsCurrentAction`: the Attack action while auto-attack is on, or the spell being cast.
    pub current: bool,
    /// `IsAutoRepeatAction`: the action's spell is the live autorepeat spell.
    pub auto_repeat: bool,
    /// `IsAttackAction`: the action is the melee auto-attack.
    pub is_attack: bool,
    /// `IsEquippedAction`: an item action currently worn.
    pub equipped: bool,
    /// `(start_ms, duration_ms, enabled)`, the start absolute on the `GetTime` clock, so a running
    /// cooldown re-pushes the same triple and a re-arm a new one.
    pub cooldown: Option<(i64, u32, bool)>,
}

/// [`ActionState`] with its cooldown in `GetTime` seconds.
#[cfg(any(test, feature = "fixtures"))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StoredActionState {
    pub(crate) state: ActionState,
    pub(crate) cooldown: Option<(f64, f64, bool)>,
}

/// A stand-in's state and its cooldown in `GetTime` seconds.
type StandIn = (ActionState, Option<(f64, f64, bool)>);

/// The stand-in state a test or fixture pushed for `action`, read with no view lent; none in the player build.
#[cfg(any(test, feature = "fixtures"))]
fn stand_in(lua: &Lua, action: u32) -> Option<StandIn> {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    model
        .action_states
        .get(&action)
        .map(|s| (s.state, s.cooldown))
}

#[cfg(not(any(test, feature = "fixtures")))]
fn stand_in(_: &Lua, _: u32) -> Option<StandIn> {
    None
}

/// One queued `UseAction` press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionUse {
    /// The 1-based Lua action id, as `UseAction` was given it.
    pub action: u32,
    /// `UseAction`'s unit argument: `SecureActionButton_OnClick` passes `"player"` under the
    /// self-cast modifier (`SecureTemplates.lua:207-210`), else nil, the selection.
    pub at: super::CastAt,
}

impl super::UiScript {
    /// The stand-in slot (or none) for Lua action id `action` (1..144), which the slot verbs read
    /// with no view lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_action(&mut self, action: u32, slot: Option<ActionSlot>) {
        let mut model = self.model_mut();
        match slot {
            Some(s) => {
                model.actions.insert(action, s);
            }
            None => {
                model.actions.remove(&action);
            }
        }
    }

    /// Push (or clear) one action's stand-in state, read with no view lent; the cooldown start is on the `GetTime` clock.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_action_state(&mut self, action: u32, state: Option<ActionState>) {
        let mut model = self.model_mut();
        match state {
            Some(s) => {
                let cooldown = s.cooldown.map(|(start_ms, duration_ms, enabled)| {
                    (
                        start_ms as f64 / 1000.0,
                        f64::from(duration_ms) / 1000.0,
                        enabled,
                    )
                });
                model
                    .action_states
                    .insert(action, StoredActionState { state: s, cooldown });
            }
            None => {
                model.action_states.remove(&action);
            }
        }
    }

    /// The temporary bar's owners with no view lent: any pins `GetActionBarPage` to 1
    /// (`0x5a7fd0`), the pet's (`0x1`) hides the pet bar (`0x5d3720`).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_temp_action_bar(&mut self, flags: u32) {
        set_field!(self, temp_action_bar, flags);
    }

    /// The bonus offset with no view lent (0 the plain main bar; warrior stances 1..3).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_bonus_bar_offset(&mut self, offset: u8) {
        set_field!(self, bonus_bar_offset, offset);
    }

    /// Take the `UseAction` presses out of the call stream.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_action_uses(&mut self) -> Vec<ActionUse> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::UseAction(press) => Some(press.clone()),
            _ => None,
        })
    }

    /// The slot writes a fixture recorded as `(lua action id, packed)`, `packed == 0` a
    /// clear, made with no bar lent; with one, the app's bar stores and sends each inside the call.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_action_sets(&mut self) -> Vec<(u32, u32)> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::ActionWord { slot, word } => Some((slot.wrapping_add(1), *word)),
            _ => None,
        })
    }
}

/// Register the action globals.
/// The temporary bar's owners `[0xc1e5a0]` at the call: the app's, or the stand-in.
pub(crate) fn temp_action_bar(model: &Model) -> u32 {
    super::live::read_live(|l| l.temp_action_bar())
        .flatten()
        .unwrap_or_else(|| stand_in_pages(model).0)
}

/// The bonus offset `[0xc1e59c]` at the call (`0x5a7f20`): the app's, or the stand-in.
pub(crate) fn bonus_bar_offset(model: &Model) -> u8 {
    super::live::read_live(|l| l.bonus_bar_offset())
        .flatten()
        .unwrap_or_else(|| stand_in_pages(model).1)
}

#[cfg(any(test, feature = "fixtures"))]
fn stand_in_pages(model: &Model) -> (u32, u8) {
    (model.temp_action_bar, model.bonus_bar_offset)
}

#[cfg(not(any(test, feature = "fixtures")))]
fn stand_in_pages(_: &Model) -> (u32, u8) {
    (0, 0)
}

/// Action `action`'s cooldown as `GetActionCooldown` answers it, in `GetTime` seconds.
pub(super) fn cooldown(lua: &Lua, action: u32) -> (f64, f64, i32) {
    let now = crate::script::clock::now(lua);
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let (anchor, ui_now) = (model.clock_wall.get(), model.now);
    let live =
        super::read_live(|l| l.action_cooldown(action.wrapping_sub(1), anchor, ui_now)).flatten();
    if let Some((start_ms, duration_ms, enabled)) = live {
        return (
            start_ms as f64 / 1000.0,
            f64::from(duration_ms) / 1000.0,
            i32::from(enabled),
        );
    }
    drop(model);
    match stand_in(lua, action).and_then(|(_, cooldown)| cooldown) {
        Some((start, duration, enabled)) if start + duration > now || !enabled => {
            (start, duration, i32::from(enabled))
        }
        _ => (0.0, 0.0, 1),
    }
}

/// The milliseconds a tooltip setter reads as left of a `(start, duration, enabled)` cooldown, 0
/// for one that is not running or on hold (`0x63122b`-`0x631250`). A start before this process's
/// clock, a cooldown the login brought, is negative and runs.
pub(super) fn cooldown_left_ms(lua: &Lua, cooldown: Option<(f64, f64, bool)>) -> u32 {
    let Some((start, duration, true)) = cooldown.filter(|c| c.1 > 0.0) else {
        return 0;
    };
    let left = start + duration - crate::script::clock::now(lua);
    (left * 1000.0).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// A bar slot argument as the slot bindings read it: `is-number` or the binding's usage error, then
/// `_ftol2` (`0x5a823e` in `HasAction`), its 32 bits handed on as they are: the 1-based slot's
/// `sub eax, 1` wraps, and a number past the i32 range is `0x8000_0000`, no slot.
fn slot_arg(
    lua: &Lua,
    v: impl crate::script::binding_abi::NumberArg,
    usage: &'static str,
) -> mlua::Result<u32> {
    super::binding_abi::ftol_arg(lua, v, usage).map(|n| n as u32)
}

/// [`slot_arg`] for `IsActionInRange` and `ActionHasRange`, whose failed `is-number` pushes nil
/// instead of raising (`0x5a9e04`, `0x5a9d3c`).
fn slot_or_nil(
    lua: &Lua,
    v: impl crate::script::binding_abi::NumberArg,
) -> mlua::Result<Option<u32>> {
    Ok(super::binding_abi::number_of(lua, v)?.map(|n| super::binding_abi::ftol(n) as u32))
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    g.set(
        "HasAction",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: HasAction(slot)")?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(super::action_slots::word(&model, action).is_some()))
        })?,
    )?;

    // GetActionAutocast(slot) → autoCastAllowed, autoCastEnabled: 1 or nil each, always two values.
    // Only a pet spell has them: the slot resolver writes its book flag 0 for a spell or an item
    // and a macro's `[rec+0x568]`, and only a set flag looks the spell up in the pet's words (low
    // 16 bits), reading bits 31 and 30. An empty, out-of-range or missing-macro slot leaves the
    // flag unwritten, and the stale non-zero local looks up spell 0, which no pet word carries. A
    // non-number raises.
    g.set(
        "GetActionAutocast",
        lua.create_function(|lua, slot: Value| {
            let slot = super::binding_abi::ftol_arg(lua, slot, "Usage: GetActionAutocast(slot)")?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            // `(spell, pet_book)` as the resolver leaves them.
            let resolved = u32::try_from(slot)
                .ok()
                .filter(|s| (1..=120).contains(s))
                .and_then(|s| super::action_slots::word(&model, s))
                .and_then(|a| match a.kind & 0xf0 {
                    ACTION_KIND_MACRO => model.macros.get(a.action as usize).map(|_| {
                        let b = model
                            .macro_bindings
                            .get(&a.action)
                            .copied()
                            .unwrap_or_default();
                        (b.spell as u32, b.pet_book)
                    }),
                    _ => Some((a.action, false)),
                })
                .unwrap_or((0, true));
            let autocast = match resolved {
                (spell, true) => super::spellbook::live_pet_book(&model)
                    .slots
                    .iter()
                    .find(|s| s.spell_id & 0xffff == spell)
                    .and_then(|s| s.autocast),
                (_, false) => None,
            };
            let (allowed, enabled) = autocast.unwrap_or((false, false));
            Ok((flag(allowed), flag(enabled)))
        })?,
    )?;

    g.set(
        "GetActionTexture",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: GetActionTexture(slot)")?;
            let tex = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                super::action_slots::texture(&model, action, &|key| {
                    lua.globals().get::<Option<String>>(key).ok().flatten()
                })
            };
            match tex {
                Some(t) => Ok(Value::String(lua.create_string(&t)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // GetActionText(slot): the macro's name, else nil. The reference tests only
    // `raw & 0xf0000000 == 0x40000000`, so spell, item and empty slots all answer nil; a missing or
    // non-number slot raises `Usage: GetActionText(slot)`; the slot is 1-based (`dec eax`). An
    // empty name answers "": it is an inline buffer at `+0x24`, so the reference's null guard never
    // fires. The reference's macro payload (`raw & 0x3fffffff`) is a hash key; ours is the 1..54
    // index, the lookup the app's macro icon makes too, so text and icon agree. Deviation: an
    // out-of-range slot answers nil, because the reference indexes with no bounds check and reads
    // the memory beside its 120 slots.
    g.set(
        "GetActionText",
        lua.create_function(|lua, slot: Value| {
            let slot = super::binding_abi::ftol_arg(lua, slot, "Usage: GetActionText(slot)")?;
            let name = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                u32::try_from(slot)
                    .ok()
                    .and_then(|s| super::action_slots::word(&model, s))
                    .filter(|s| s.kind & 0xf0 == ACTION_KIND_MACRO)
                    .and_then(|s| model.macros.get(s.action as usize))
                    .map(|m| m.name.clone())
            };
            match name {
                Some(n) => Ok(Value::String(lua.create_string(&n)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // GetActionInfo(slot) (`0x5a8f10`): the slot is a number or `Usage:` (`0x5a91a6`). A spell
    // answers `"spell", bookIndex, "spell", spellId`, the index 1-based in the book `0x53b4e0`
    // searches and 0 for a spell not in it (`0x5a9049`); an item `"item", itemId`; a macro
    // `"macro", index` (`0x5a9133`); an equipment set `"equipmentset", name`, or nothing for a
    // set the list lacks (`0x5a9178`); an empty slot nothing. A companion answers `"companion",
    // index, "CRITTER"|"MOUNT", spellId` (`0x5a8fa8`), its 1-based slot in its list.
    g.set(
        "GetActionInfo",
        lua.create_function(|lua, slot: Value| {
            let slot = super::binding_abi::ftol_arg(lua, slot, "Usage: GetActionInfo(slot)")?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let a_id = u32::try_from(slot).unwrap_or(0);
            let Some(a) = super::action_slots::word(&model, a_id).filter(|_| a_id != 0) else {
                return Ok(MultiValue::new());
            };
            let str = |s: &str| lua.create_string(s).map(Value::String);
            Ok(MultiValue::from_vec(match a.kind & 0xf0 {
                ACTION_KIND_ITEM => vec![str("item")?, Value::Integer(i64::from(a.action))],
                ACTION_KIND_MACRO => vec![str("macro")?, Value::Integer(i64::from(a.action))],
                ACTION_KIND_EQUIPMENT_SET => match model
                    .equipment_manager
                    .sets
                    .iter()
                    .find(|s| s.id == a.action)
                {
                    Some(set) => vec![str("equipmentset")?, str(&set.name)?],
                    None => Vec::new(),
                },
                // A pet-action slot names the pet bar's spell (`0x5a8f10`'s pet leg): "spell", its
                // pet book index, "pet", the id; nothing for an order or mode.
                ACTION_KIND_PET => match super::action_slots::pet_spell(&model, a_id) {
                    Some(spell) => {
                        let index = super::spellbook::live_pet_book(&model)
                            .slots
                            .iter()
                            .position(|s| s.spell_id == spell)
                            .map_or(0, |i| i as i64 + 1);
                        vec![
                            str("spell")?,
                            Value::Integer(index),
                            str("pet")?,
                            Value::Integer(i64::from(spell)),
                        ]
                    }
                    None => Vec::new(),
                },
                0x00 if super::companion::find(a.action).is_some() => {
                    let (ty, at) = super::companion::find(a.action).expect("guarded");
                    vec![
                        str("companion")?,
                        Value::Integer(at as i64 + 1),
                        str(ty.token())?,
                        Value::Integer(i64::from(a.action)),
                    ]
                }
                0x00 => {
                    let index = super::spellbook::live_book()
                        .book
                        .slots
                        .iter()
                        .position(|s| s.spell_id == a.action)
                        .map_or(0, |i| i as i64 + 1);
                    vec![
                        str("spell")?,
                        Value::Integer(index),
                        str("spell")?,
                        Value::Integer(i64::from(a.action)),
                    ]
                }
                _ => Vec::new(),
            }))
        })?,
    )?;

    // UseAction(slot [, unit [, button]]) (`0x5ac000`): the slot is a number or `Usage:`
    // (`0x5ac06f`), and the unit goes through the cast target parse (`0x5ac043`), where a token
    // the resolver does not know uses nothing. The button string reaches only the possess-bar and
    // macro arms of `0x5abbc0`, which first places a held payload instead of using the slot.
    g.set(
        "UseAction",
        lua.create_function(|lua, (action, rest): (Value, MultiValue)| {
            let action = super::binding_abi::ftol_arg(
                lua,
                action,
                "Usage: UseAction(slot, [, target] [, button])",
            )?;
            let Some(at) = super::calls::cast_at_arg(lua, rest.front()) else {
                return Ok(());
            };
            let Ok(action) = u32::try_from(action) else {
                return Ok(());
            };
            let in_binding = super::input_verbs::in_binding(lua);
            let mut model = crate::script::model_mut_of(lua);
            let mut changed = Vec::new();
            if let Some(refusal) =
                super::cursor::use_action_places(&mut model, action, in_binding, &mut changed)
            {
                drop(model);
                if let Some(line) = refusal {
                    crate::script::ui_errors::show_line_now(lua, line);
                }
                super::action_slots::signal_all(lua, changed);
                return Ok(());
            }
            // A set slot wears the set (`0x5abdcc` → the equipment manager's set equip `0x5ae660`).
            if let Some(set) = super::action_slots::word(&model, action)
                .filter(|a| a.kind == ACTION_KIND_EQUIPMENT_SET)
                .map(|a| a.action)
            {
                drop(model);
                super::equipment_manager::wear_set(lua, set);
                return Ok(());
            }
            drop(model);
            super::calls::make(lua, super::ScriptCall::UseAction(ActionUse { action, at }));
            Ok(())
        })?,
    )?;

    g.set(
        "GetActionCount",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: GetActionCount(slot)")?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(super::action_slots::count(&model, action))
        })?,
    )?;

    g.set(
        "GetBonusBarOffset",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(i64::from(bonus_bar_offset(&model)))
        })?,
    )?;

    // GetActionBarPage() (`0x5a7fd0`): the main bar's page, 1..6, pinned to 1 while the temporary
    // bar has an owner (`[0xc1e5a0]`).
    g.set(
        "GetActionBarPage",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            if temp_action_bar(&model) != 0 {
                return Ok(1);
            }
            Ok(i64::from(model.action_bar_page) + 1)
        })?,
    )?;

    // ChangeActionBarPage(page) (`0x5a7f60`): the page is `lua_tonumber` truncated, so nil is 0,
    // and outside 1..6 raises (`0x5a7fb5`). A new page is stored and fires `ACTIONBAR_PAGE_CHANGED`
    // synchronously (`0x5a7fa7`); the same page does nothing. The protected-call check
    // (`0x5191c0`) answers only tainted code and is not asked yet (#1227).
    g.set(
        "ChangeActionBarPage",
        lua.create_function(|lua, page: Value| {
            let page = super::binding_abi::coerced_number(lua, Some(page)) as i64;
            let Some(index) = page.checked_sub(1).filter(|i| (0..6).contains(i)) else {
                return Err(mlua::Error::runtime(
                    "ChangeActionBarPage() needs a page in the range 1 to 6.",
                ));
            };
            let changed = {
                let mut model = crate::script::model_mut_of(lua);
                let changed = i64::from(model.action_bar_page) != index;
                model.action_bar_page = index as u8;
                changed
            };
            if changed {
                super::tick::fire_event_into(lua, "ACTIONBAR_PAGE_CHANGED", Vec::new());
            }
            Ok(())
        })?,
    )?;

    // ── Per-action state ──
    // 1/nil booleans and `IsActionInRange`'s nil/0/1, which FrameXML tests with a plain `if`. Each
    // reads the bar at the call; with no view lent, the stand-in state a test or fixture pushed.

    fn state_flag(lua: &Lua, action: u32, pick: impl Fn(&ActionState) -> bool) -> Value {
        match stand_in(lua, action) {
            Some((s, _)) if pick(&s) => Value::Integer(1),
            _ => Value::Nil,
        }
    }

    /// A slot flag read live for the 1-based `action`, else off the stand-in state.
    fn live_flag(
        lua: &Lua,
        action: u32,
        live: impl FnOnce(&dyn super::LiveState, u32) -> Option<bool>,
        pick: impl Fn(&ActionState) -> bool,
    ) -> Value {
        let slot = action.wrapping_sub(1);
        match super::read_live(|l| live(l, slot)).flatten() {
            Some(on) => flag(on),
            None => state_flag(lua, action, pick),
        }
    }

    g.set(
        "IsUsableAction",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: IsUsableAction(slot)")?;
            // The bar's usable cache (`0x5a7e60`), which only its update sites write.
            if let Some((usable, no_power)) =
                super::read_live(|l| l.action_usable(action)).flatten()
            {
                let flag = |b: bool| if b { Value::Integer(1) } else { Value::Nil };
                return Ok((flag(usable), flag(no_power)));
            }
            Ok((
                state_flag(lua, action, |s| s.usable),
                state_flag(lua, action, |s| s.not_enough_mana),
            ))
        })?,
    )?;

    // IsActionInRange(slot [, unit]) (`0x5a9d50`): the token resolves with no default (`0x60abf0`), a known nobody is nonzero (`0x60b00c`) and finds no object (`0x809646`), and an absent or unknown one asks the macro's or locked target (`0x5a9521`, `0x809620`).
    g.set(
        "IsActionInRange",
        lua.create_function(|lua, (action, unit): (NumArg, Value)| {
            let Some(action) = slot_or_nil(lua, action)? else {
                return Ok(Value::Nil);
            };
            let target = super::spell_info::range_unit(lua, &unit).unwrap_or(0);
            let slot = action.wrapping_sub(1);
            if let Some(near) = super::read_live(|l| l.action_in_range(slot, target)).flatten() {
                return Ok(super::spell_info::range_answer(near));
            }
            Ok(super::spell_info::range_answer(
                stand_in(lua, action).and_then(|(s, _)| s.in_range),
            ))
        })?,
    )?;

    g.set(
        "ActionHasRange",
        lua.create_function(|lua, action: NumArg| {
            let Some(action) = slot_or_nil(lua, action)? else {
                return Ok(Value::Nil);
            };
            Ok(live_flag(
                lua,
                action,
                |l, slot| l.action_has_range(slot),
                |s| s.has_range,
            ))
        })?,
    )?;
    g.set(
        "IsCurrentAction",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: IsCurrentAction(slot)")?;
            Ok(live_flag(
                lua,
                action,
                |l, slot| l.action_current(slot),
                |s| s.current,
            ))
        })?,
    )?;
    g.set(
        "IsAutoRepeatAction",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: IsAutorepeatAction(slot)")?;
            Ok(live_flag(
                lua,
                action,
                |l, slot| l.action_auto_repeat(slot),
                |s| s.auto_repeat,
            ))
        })?,
    )?;
    g.set(
        "IsAttackAction",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: IsAttackAction(slot)")?;
            Ok(live_flag(
                lua,
                action,
                |l, slot| l.action_attack(slot),
                |s| s.is_attack,
            ))
        })?,
    )?;
    // IsConsumableAction(slot) (`0x5a9360`): ammo, thrown or a used-up item, or a player spell that
    // takes reagents, read at the call.
    g.set(
        "IsConsumableAction",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: IsConsumableAction(slot)")?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(super::action_slots::consumable(&model, action)))
        })?,
    )?;
    // IsStackableAction(slot) (`0x5a8720`): 1 or nil; a non-number raises (`0x5a877d`).
    g.set(
        "IsStackableAction",
        lua.create_function(|lua, slot: Value| {
            let slot = super::binding_abi::ftol_arg(lua, slot, "Usage: IsStackableAction(slot)")?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(
                u32::try_from(slot).is_ok_and(|s| super::action_slots::stackable(&model, s)),
            ))
        })?,
    )?;
    g.set(
        "IsEquippedAction",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: IsEquippedAction(slot)")?;
            Ok(live_flag(
                lua,
                action,
                |l, slot| l.action_equipped(slot),
                |s| s.equipped,
            ))
        })?,
    )?;

    // GetActionCooldown(action) → start, duration, enable, in `GetTime` seconds. An absent or
    // elapsed enabled cooldown answers `(0, 0, 1)`, or a later `CooldownFrame_SetTimer` would
    // replay the sweep and its finish flash.
    g.set(
        "GetActionCooldown",
        lua.create_function(|lua, action: NumArg| {
            let action = slot_arg(lua, action, "Usage: GetActionCooldown(slot)")?;
            Ok(cooldown(lua, action))
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ActionSlot;
    use crate::script::CastAt;
    use crate::script::UiScript;

    /// `GetActionAutocast` answers a pet spell's two bits only for a macro bound out of the pet's
    /// book, never for a spell slot of the same id, and always two values.
    #[test]
    fn action_autocast_reads_a_pet_book_macro_only() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            use crate::script::{MacroBinding, MacroState, MacroView, PetBookState, SpellSlotView};
            let mut s = UiScript::new().unwrap();
            let _book = s.set_pet_book(PetBookState {
                token: Some("PET".into()),
                slots: vec![SpellSlotView {
                    spell_id: 3009, // Claw
                    autocast: Some((true, false)),
                    ..Default::default()
                }],
            });
            s.set_macros(MacroState {
                account: vec![
                    MacroView {
                        name: "claw".into(),
                        body: "/cast Claw".into(),
                        ..Default::default()
                    },
                    MacroView {
                        name: "fb".into(),
                        body: "/cast Fireball".into(),
                        ..Default::default()
                    },
                ],
                character: Vec::new(),
            });
            s.set_macro_bindings(std::collections::HashMap::from([
                (
                    1,
                    MacroBinding {
                        spell: 3009,
                        pet_book: true,
                    },
                ),
                (
                    2,
                    MacroBinding {
                        spell: 133,
                        pet_book: false,
                    },
                ),
            ]));
            let slot = |kind, action| ActionSlot {
                kind,
                action,
                ..Default::default()
            };
            s.set_action(1, Some(slot(super::ACTION_KIND_MACRO, 1)));
            s.set_action(2, Some(slot(super::ACTION_KIND_MACRO, 2)));
            s.set_action(3, Some(slot(super::ACTION_KIND_SPELL, 3009)));
            s.set_action(4, Some(slot(super::ACTION_KIND_MACRO, 9)));

            let ask = |s: &UiScript, n: u32| {
                s.eval::<(i64, Option<i64>, Option<i64>)>(&format!(
                    "local f = function(...) return arg.n, arg[1], arg[2] end \
                 return f(GetActionAutocast({n}))"
                ))
                .unwrap()
            };
            assert_eq!(ask(&s, 1), (2, Some(1), None), "the pet-book macro");
            for n in [2, 3, 4, 5, 0, 121] {
                assert_eq!(ask(&s, n), (2, None, None), "slot {n}");
            }
            let _book = s.set_pet_book(PetBookState {
                token: Some("PET".into()),
                slots: vec![SpellSlotView {
                    spell_id: 3009,
                    autocast: Some((true, true)),
                    ..Default::default()
                }],
            });
            assert_eq!(ask(&s, 1), (2, Some(1), Some(1)), "autocasting");
            let err = s.run("GetActionAutocast()").unwrap_err().to_string();
            assert!(err.contains("Usage: GetActionAutocast(slot)"), "{err}");
        });
    }

    fn uses(s: &mut UiScript) -> Vec<(u32, CastAt)> {
        s.take_action_uses()
            .into_iter()
            .map(|u| (u.action, u.at))
            .collect()
    }

    const ME: u64 = 0x10;
    const MOB: u64 = 0xF130_0000_0000_0001;

    fn with_units() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_unit_guids(&crate::script::UnitGuids {
            player: ME,
            target: MOB,
            ..Default::default()
        });
        s
    }

    /// The second argument is a unit token (`0x5ac043`): nil or `""` is the selection, a token
    /// its unit, a token naming nobody the sentinel, and one the resolver does not know uses
    /// nothing. The third, the mouse button, never aims the press.
    #[test]
    fn use_actions_second_argument_is_the_unit() {
        let mut s = with_units();
        for lua in [
            "UseAction(1)",
            "UseAction(2, nil, 'LeftButton')",
            "UseAction(3, '')",
            "UseAction(4, 'player', 'LeftButton')",
            "UseAction(5, 'target')",
            "UseAction(6, 'party1')",
            "UseAction(7, 'nosuchunit')",
            "UseAction(8, 1)",
            "UseAction(9, true)",
        ] {
            s.run(lua).unwrap();
        }
        assert_eq!(
            uses(&mut s),
            vec![
                (1, CastAt::Selection),
                (2, CastAt::Selection),
                (3, CastAt::Selection),
                (4, CastAt::Unit("player".into())),
                (5, CastAt::Unit("target".into())),
                (6, CastAt::Unit("party1".into())),
                // 7 and 8: tokens the resolver does not know. A boolean has no string form, so
                // `lua_tolstring` reads it as absent.
                (9, CastAt::Selection),
            ],
        );
        let err = s.run("UseAction()").unwrap_err().to_string();
        assert!(
            err.contains("Usage: UseAction(slot, [, target] [, button])"),
            "{err}"
        );
    }

    /// The page is the engine's (`0x5a7f60`): stored, read back by `GetActionBarPage`, and the
    /// event fires synchronously on a change only.
    #[test]
    fn change_action_bar_page_stores_the_page_and_fires_on_a_change() {
        let s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetActionBarPage()").unwrap(), 1);
        s.run(
            "FIRED = 0 local f = CreateFrame('Frame') f:RegisterEvent('ACTIONBAR_PAGE_CHANGED') \
             f:SetScript('OnEvent', function() FIRED = FIRED + 1 SEEN = GetActionBarPage() end) \
             N = table.getn({ChangeActionBarPage(3)}) ChangeActionBarPage(3)",
        )
        .unwrap();
        assert_eq!(
            s.eval::<i64>("return SEEN").unwrap(),
            3,
            "stored before it fires"
        );
        assert_eq!(
            s.eval::<i64>("return FIRED").unwrap(),
            1,
            "the same page is silent"
        );
        assert_eq!(s.eval::<i64>("return N").unwrap(), 0, "zero return values");
        for bad in [
            "ChangeActionBarPage(7)",
            "ChangeActionBarPage(0)",
            "ChangeActionBarPage()",
        ] {
            let err = s.run(bad).unwrap_err().to_string();
            assert!(
                err.contains("needs a page in the range 1 to 6"),
                "{bad}: {err}"
            );
        }
        assert_eq!(s.eval::<i64>("return GetActionBarPage()").unwrap(), 3);
    }

    /// The temporary bar's owners: any pins the page to 1 (`0x5a7fd0`); only the pet's hides the
    /// pet bar (`0x5d3720`), as a possessed unit's actions then ride the bonus page.
    #[test]
    fn the_pet_s_temporary_bar_hides_the_pet_bar_and_another_owner_does_not() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            let mut pets_v = crate::script::live::lend_pets(true, true, true, Vec::new());
            crate::script::live::lending(&mut pets_v, || {
                s.run("ChangeActionBarPage(3)").unwrap();
                assert_eq!(s.eval::<i64>("return PetHasActionBar()").unwrap(), 1);

                s.set_temp_action_bar(0x4); // the override bar
                assert_eq!(s.eval::<i64>("return GetActionBarPage()").unwrap(), 1);
                assert_eq!(s.eval::<i64>("return PetHasActionBar()").unwrap(), 1);

                s.set_temp_action_bar(0x1 | 0x4);
                assert!(s.eval::<bool>("return PetHasActionBar() == nil").unwrap());

                s.set_temp_action_bar(0);
                assert_eq!(s.eval::<i64>("return GetActionBarPage()").unwrap(), 3);
                assert_eq!(s.eval::<i64>("return PetHasActionBar()").unwrap(), 1);
            });
        });
    }

    #[test]
    fn action_snapshot_reads_and_use_queues() {
        let mut s = UiScript::new().unwrap();
        assert!(!s.eval::<bool>("return HasAction(73)").unwrap());
        assert!(s
            .eval::<bool>("return GetActionTexture(73) == nil")
            .unwrap());
        assert_eq!(s.eval::<i64>("return GetBonusBarOffset()").unwrap(), 0);

        s.set_action(
            73,
            Some(ActionSlot {
                texture: Some("Interface\\Icons\\Ability_Rogue_Ambush".into()),
                kind: 0x00,
                action: 133,
                count: 0,
                consumable: false,
                stackable: false,
                pet_spell: None,
            }),
        );
        s.set_bonus_bar_offset(1);
        assert!(s.eval::<bool>("return HasAction(73)").unwrap());
        assert_eq!(
            s.eval::<String>("return GetActionTexture(73)").unwrap(),
            "Interface\\Icons\\Ability_Rogue_Ambush"
        );
        assert_eq!(s.eval::<i64>("return GetBonusBarOffset()").unwrap(), 1);

        s.run("UseAction(73)").unwrap();
        s.run("UseAction(74, 'player')").unwrap();
        assert_eq!(
            uses(&mut s),
            vec![(73, CastAt::Selection), (74, CastAt::Unit("player".into()))],
            "the token rides to the app, which resolves it in call order"
        );
        assert!(s.take_action_uses().is_empty());

        s.set_action(73, None);
        assert!(!s.eval::<bool>("return HasAction(73)").unwrap());
    }

    #[test]
    fn get_action_count_reads_the_pushed_count() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetActionCount(5)").unwrap(), 0);
        s.set_action(
            5,
            Some(ActionSlot {
                texture: Some("Interface\\Icons\\INV_Misc_Food_16".into()),
                kind: 0x80,
                action: 117,
                count: 4,
                consumable: false,
                stackable: false,
                pet_spell: None,
            }),
        );
        assert_eq!(s.eval::<i64>("return GetActionCount(5)").unwrap(), 4);
    }

    /// `IsStackableAction` (`0x5a8720`) reads the pushed flag; an empty slot is nil.
    #[test]
    fn is_stackable_action_reads_the_slot() {
        let mut s = UiScript::new().unwrap();
        s.set_action(
            3,
            Some(ActionSlot {
                kind: super::ACTION_KIND_ITEM,
                action: 117,
                stackable: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            s.eval::<Option<i64>>("return IsStackableAction(3)")
                .unwrap(),
            Some(1)
        );
        assert_eq!(
            s.eval::<Option<i64>>("return IsStackableAction(4)")
                .unwrap(),
            None
        );
        let err = s.run("IsStackableAction()").unwrap_err().to_string();
        assert!(err.contains("Usage: IsStackableAction(slot)"), "{err}");
    }

    /// `GetActionInfo` (`0x5a8f10`): four values for a spell, two for an item or a macro, none for
    /// an empty slot.
    #[test]
    fn get_action_info_answers_by_kind() {
        use crate::script::{SpellBookState, SpellSlotView};
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(SpellBookState {
            tabs: Vec::new(),
            slots: [6603, 2973, 75]
                .into_iter()
                .map(|spell_id| SpellSlotView {
                    spell_id,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        let slot = |kind, action| ActionSlot {
            kind,
            action,
            ..Default::default()
        };
        s.set_action(1, Some(slot(super::ACTION_KIND_SPELL, 2973)));
        s.set_action(2, Some(slot(super::ACTION_KIND_SPELL, 2050)));
        s.set_action(3, Some(slot(super::ACTION_KIND_ITEM, 117)));
        s.set_action(4, Some(slot(super::ACTION_KIND_MACRO, 2)));
        s.set_action(6, Some(slot(super::ACTION_KIND_EQUIPMENT_SET, 3)));
        s.set_action(7, Some(slot(super::ACTION_KIND_EQUIPMENT_SET, 4)));
        s.set_equipment_set_list(vec![crate::script::EquipmentSetView {
            guid: 1,
            id: 3,
            name: "Tank".into(),
            icon: "INV_Shield_06".into(),
            items: [0; crate::script::EQUIPMENT_SET_SLOTS],
        }]);
        let info = |s: &UiScript, n: u32| {
            s.eval::<String>(&format!(
                "local t = {{GetActionInfo({n})}} \
                 for i = 1, table.getn(t) do t[i] = tostring(t[i]) end \
                 return table.concat(t, ',')"
            ))
            .unwrap()
        };
        assert_eq!(info(&s, 1), "spell,2,spell,2973", "the 1-based book index");
        assert_eq!(
            info(&s, 2),
            "spell,0,spell,2050",
            "not in the book: index 0"
        );
        assert_eq!(info(&s, 3), "item,117");
        assert_eq!(info(&s, 4), "macro,2");
        assert_eq!(s.arity("GetActionInfo(5)").unwrap(), 0, "an empty slot");
        assert_eq!(
            info(&s, 6),
            "equipmentset,Tank",
            "the set's name (`0x5a9178`)"
        );
        assert_eq!(
            s.arity("GetActionInfo(7)").unwrap(),
            0,
            "a set the list lacks answers nothing"
        );
        let err = s.run("GetActionInfo()").unwrap_err().to_string();
        assert!(err.contains("Usage: GetActionInfo(slot)"), "{err}");
    }

    fn held_action(s: &mut UiScript) {
        use crate::script::cursor::{CursorAction, CursorPayload};
        s.set_cursor_for_test(CursorPayload::Action(CursorAction {
            src_slot: 1,
            kind: 0x00,
            action: 111,
            texture: Some("Interface\\Icons\\Spell_A".into()),
        }));
    }

    /// A click with a held action places it instead of using the slot (`0x5abc2c`).
    #[test]
    fn use_action_places_a_held_payload() {
        let mut s = UiScript::new().unwrap();
        held_action(&mut s);
        s.run("UseAction(9, nil, 'LeftButton')").unwrap();
        assert!(uses(&mut s).is_empty(), "the press is not a use");
        assert!(s.cursor_payload().is_none());
        assert_eq!(s.take_action_sets(), vec![(9, 111)]);
    }

    /// The fork is skipped inside a key binding (the key-state override, `0x5abbe6`) and on slots
    /// 121-132 (`0x5abbee`): the press uses the slot and the payload stays held.
    #[test]
    fn a_binding_or_a_possess_slot_uses_with_the_payload_held() {
        let mut s = UiScript::new().unwrap();
        held_action(&mut s);
        s.run_binding("UseAction(9)").unwrap();
        s.run("UseAction(121)").unwrap();
        assert_eq!(
            uses(&mut s),
            vec![(9, CastAt::Selection), (121, CastAt::Selection)]
        );
        assert!(s.cursor_payload().is_some());
        assert!(s.take_action_sets().is_empty());
    }

    /// Money is none of the payloads the fork tests (`0x5abbfb`-`0x5abc29`): the press uses.
    #[test]
    fn held_money_does_not_take_the_place_fork() {
        use crate::script::cursor::{CursorMoney, CursorPayload};
        let mut s = UiScript::new().unwrap();
        s.set_cursor_for_test(CursorPayload::Money(CursorMoney { copper: 5 }));
        s.run("UseAction(9)").unwrap();
        assert_eq!(uses(&mut s), vec![(9, CastAt::Selection)]);
        assert!(s.cursor_payload().is_some());
    }

    // ── `GetActionText` ──

    #[test]
    fn get_action_text_is_the_macro_name_and_nil_for_everything_else() {
        use crate::script::{MacroState, MacroView};

        let mut s = UiScript::new().unwrap();
        s.set_macros(MacroState {
            account: vec![
                MacroView {
                    name: "Pull".into(),
                    ..Default::default()
                },
                MacroView {
                    name: String::new(),
                    ..Default::default()
                },
            ],
            character: Vec::new(),
        });
        let slot = |kind: u8, action: u32| {
            Some(ActionSlot {
                texture: Some("Interface\\Icons\\Spell_A".into()),
                kind,
                action,
                count: 0,
                consumable: false,
                stackable: false,
                pet_spell: None,
            })
        };
        s.set_action(1, slot(0x40, 1)); // macro "Pull"
        s.set_action(2, slot(0x40, 2)); // a macro with an empty name
        s.set_action(3, slot(0x40, 30)); // no such macro
        s.set_action(4, slot(0x00, 133)); // a spell
        s.set_action(5, slot(0x80, 117)); // an item

        assert_eq!(s.eval::<String>("return GetActionText(1)").unwrap(), "Pull");
        assert_eq!(
            s.eval::<String>("return GetActionText(2)").unwrap(),
            "",
            "an empty macro NAME is the empty string, not nil — `+0x24` is an inline buffer"
        );
        for (slot, why) in [
            (3, "a macro id that resolves to nothing"),
            (4, "a SPELL — the same nil arm"),
            (5, "an ITEM — the same nil arm"),
            (6, "an empty slot"),
            (121, "past the 120-slot array"),
            (0, "slot 0 (1-based)"),
        ] {
            assert!(
                s.eval::<bool>(&format!("return GetActionText({slot}) == nil"))
                    .unwrap(),
                "{why} must be nil"
            );
        }
        // One value on every non-raising path.
        assert_eq!(s.arity("GetActionText(4)").unwrap(), 1);
    }

    /// The raise, which never returns.
    #[test]
    fn get_action_text_raises_on_a_bad_slot() {
        let s = UiScript::new().unwrap();
        for call in ["GetActionText()", "GetActionText({})"] {
            let err = s
                .eval::<mlua::Value>(&format!("return {call}"))
                .unwrap_err();
            assert!(
                format!("{err}").contains("Usage: GetActionText(slot)"),
                "{call} must raise, got {err}"
            );
        }
    }
}
