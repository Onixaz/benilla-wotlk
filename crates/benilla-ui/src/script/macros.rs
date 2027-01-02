//! Player macros. The reference keeps them client-side with no opcode (`macros-cache.txt`), and
//! `CreateMacro` must return the new index at once, so the table lives here: the app seeds it
//! ([`UiScript::load_macro_set`]), saves it when [`UiScript::take_macros_dirty`] says, and pushes the
//! icon list ([`UiScript::set_macro_icons`]).
//!
//! Indices 1..=36 are the account macros and 37..=54 the character macros, each list dense from its
//! base (`MacroFrame.macroBase`): 12340 sorts each set into 36 slots (read at `36 * set + i`), the
//! account set holding 36 and the character set 18 (its per-set maximum). What a macro is bound to
//! (the reference's macro arm returns `[rec+0x564]`) is the app's to derive: it needs the spell
//! catalog, the player's book and the player's items.

use crate::script::binding_abi::NumArg;
use mlua::{Lua, MultiValue, Value};

use super::cursor::{set_cursor, CursorMacro, CursorPayload};
use super::Model;

/// The stored icon's file name that stands for the bound spell's or item's own (`0x566ac0`),
/// compared with case.
const QUESTION_MARK_ICON: &str = "INV_Misc_QuestionMark";

/// Account macros (`MAX_ACCOUNT_MACROS`), and so the character set's base.
pub const MAX_ACCOUNT_MACROS: usize = 36;

/// Character macros (`MAX_CHARACTER_MACROS`).
pub const MAX_CHARACTER_MACROS: usize = 18;

/// The highest macro index, the character set's last.
pub const MAX_MACRO_INDEX: usize = MAX_ACCOUNT_MACROS + MAX_CHARACTER_MACROS;

/// The name cap, `MacroPopupEditBox`'s `letters="16"`.
pub const MAX_MACRO_NAME: usize = 16;

/// The body cap, `MacroFrameText`'s `letters="255"`.
pub const MAX_MACRO_BODY: usize = 255;

/// One macro, as `GetMacroInfo` reports it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MacroView {
    pub name: String,
    /// The icon's texture path, kept by name because the reference saves the icon by name
    /// (`MACRO %d "%s" %s`).
    pub texture: Option<String>,
    /// The macro's lines, `\n`-separated.
    pub body: String,
}

/// A macro record's cached cast, the reference's `([rec+0x564], [rec+0x568])` pair: the bound spell
/// and the book it resolved from, which the app derives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MacroBinding {
    /// The bound spell id; 0 for none, -1 for a `/cast` that did not resolve.
    pub spell: i32,
    /// The spell came from the pet's book, not the player's.
    pub pet_book: bool,
}

/// What a macro's action tooltip reads off its record (`0x630d20`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MacroTooltip {
    /// The body has a `#showtooltip` line (`[rec+0x570]`); without one only the name shows.
    pub show_tooltip: bool,
    /// Resolved again every frame (`[rec+0x574]`), which the setter answers 1 for.
    pub dynamic: bool,
    /// The bound item (`[rec+0x568]`), 0 for none; it comes before the spell.
    pub item: u32,
    /// The bound spell (`[rec+0x564]`): 0 for none, -1 for a command that names nothing.
    pub spell: i32,
}

/// A macro verb's table change: a body set parses that macro alone (`0x5663a0` -> `0x565c40`), a delete shifts its set's later bindings (`0x566d50`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacroChange {
    /// The 1-based index whose body was set.
    Parsed(u32),
    /// The 1-based index deleted.
    Deleted(u32),
}

/// One line the VM's option scan picked (`0x565100`-`0x56514d`): its index, chosen text and target guid (`0x60abf0`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MacroPick {
    /// The 0-based index among the leading `[...]` lines, `None` when no line passes with text.
    pub line: Option<u32>,
    /// The option scan's chosen text, what the line reads as.
    pub text: String,
    /// The target guid the passing group wrote to the cell (`0x5ef676`), kept across lines (`0x565381`).
    pub target: u64,
}

/// What a Lua-side resolve (`0x5650c0`) leaves: whether its binding moved, or the sequence text to query first (`0x56522c`).
#[derive(Clone, Debug, PartialEq)]
pub enum MacroResolve {
    /// The binding stayed as it was.
    Unchanged,
    /// The binding moved; the bar's bindings, written from the record.
    Moved(std::collections::HashMap<u32, MacroBinding>),
    /// The picked line is a sequence; query this text and resolve again with its answer.
    Sequence(String),
}

/// The macro table: the account and character lists.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MacroState {
    /// Indices 1..=36.
    pub account: Vec<MacroView>,
    /// Indices 37..=54.
    pub character: Vec<MacroView>,
}

/// A 1-based Lua macro index split into its list and 0-based position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MacroIndex {
    /// True for 37..=54.
    per_character: bool,
    pos: usize,
}

impl MacroState {
    /// The 1-based index of the first slot holding no macro, as the id lookup finds id 0 (`0x564ab0`): the account list's end, else the character list's.
    pub(crate) fn first_empty_index(&self) -> u32 {
        if self.account.len() < MAX_ACCOUNT_MACROS {
            self.account.len() as u32 + 1
        } else {
            (MAX_ACCOUNT_MACROS + self.character.len()) as u32 + 1
        }
    }
}

impl MacroIndex {
    /// `None` outside 1..=54; not checked against the lists, which [`MacroState::get`] does.
    fn split(index: usize) -> Option<Self> {
        let zero = index.checked_sub(1)?;
        match zero {
            0..MAX_ACCOUNT_MACROS => Some(Self {
                per_character: false,
                pos: zero,
            }),
            _ if zero < MAX_MACRO_INDEX => Some(Self {
                per_character: true,
                pos: zero - MAX_ACCOUNT_MACROS,
            }),
            _ => None,
        }
    }

    fn lua_index(self) -> usize {
        self.pos
            + 1
            + if self.per_character {
                MAX_ACCOUNT_MACROS
            } else {
                0
            }
    }
}

impl MacroState {
    /// The macro at a 1-based Lua index.
    pub fn get(&self, index: usize) -> Option<&MacroView> {
        let at = MacroIndex::split(index)?;
        self.list(at.per_character).get(at.pos)
    }

    fn list(&self, per_character: bool) -> &Vec<MacroView> {
        if per_character {
            &self.character
        } else {
            &self.account
        }
    }

    fn list_mut(&mut self, per_character: bool) -> &mut Vec<MacroView> {
        if per_character {
            &mut self.character
        } else {
            &mut self.account
        }
    }

    /// `GetMacroIndexByName`: case-insensitive, account list first; 0 on a miss, as in 1.12.
    pub fn index_by_name(&self, name: &str) -> usize {
        for per_character in [false, true] {
            for (i, m) in self.list(per_character).iter().enumerate() {
                if m.name.eq_ignore_ascii_case(name) {
                    return MacroIndex {
                        per_character,
                        pos: i,
                    }
                    .lua_index();
                }
            }
        }
        0
    }
}

/// Clamp to a count of characters, not bytes, as the edit boxes do, so a script cannot store more.
fn clamp_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

impl super::UiScript {
    /// Seed the whole table from the app's load. It does not mark the table dirty, or the load
    /// would trigger a save. The load's end signals the whole bar, 0 (`0x567fac`).
    pub fn set_macros(&mut self, state: MacroState) {
        {
            let mut model = self.model_mut();
            model.macros = state;
            model.macros_dirty = false;
            model.macros_generation += 1;
        }
        self.fire_event("ACTIONBAR_SLOT_CHANGED", vec![super::ScriptValue::Int(0)]);
    }

    /// One set's load from its file (`0x567c10`): the set replaced, the save's mark left as it
    /// stands. The app binds its spells, as each body's parse does (`0x567f2e`), then fires the
    /// sort's `UPDATE_MACROS` (`0x567f88` -> `0x566310`) and the bar signal (`0x567fac`).
    pub fn load_macro_set(&mut self, per_character: bool, list: Vec<MacroView>) {
        let mut model = self.model_mut();
        *model.macros.list_mut(per_character) = list;
        model.macros_generation += 1;
    }

    /// The live table, for the app's save.
    pub fn macros(&self) -> MacroState {
        self.model_mut().macros.clone()
    }

    /// Push every macro's cached cast by 1-based index, replacing the last push.
    pub fn set_macro_bindings(&mut self, bindings: std::collections::HashMap<u32, MacroBinding>) {
        set_field!(self, macro_bindings, bindings);
    }

    /// `QueryCastSequence(sequence)`'s current step, as a macro's resolve asks it (`0x564900`):
    /// the item when the step names one, else the spell.
    pub fn query_cast_sequence(&self, sequence: &str) -> Option<String> {
        query_cast_sequence(&self.lua, sequence)
    }

    /// `0x5f0df0`: the chosen option's text and the guid its target token names (`0x60abf0`), `None` when its option named no group (the cell keeps its value, `0x5f0fb5`).
    pub fn evaluate_macro_options<'a>(&self, options: &'a str) -> Option<(&'a str, Option<u64>)> {
        let (text, cell) = super::macro_options::parse(&self.lua, options)?;
        let written = match cell {
            super::macro_options::ChosenTarget::Written(target) => {
                Some(target.map_or(0, |token| self.model_ref().macro_token_guid(token)))
            }
            super::macro_options::ChosenTarget::Unchanged => None,
        };
        Some((text, written))
    }

    /// The first leading `[...]` line whose group passes with a non-empty text (`0x565100`-`0x565139`); a passing group's target stays in the cell for a later line or the no-line exit (`0x565381`).
    pub fn pick_macro_line(&self, lines: &[String]) -> MacroPick {
        let mut target = 0;
        for (i, options) in lines.iter().enumerate() {
            if let Some((text, written)) = self.evaluate_macro_options(options) {
                if let Some(guid) = written {
                    target = guid;
                }
                if !text.is_empty() {
                    return MacroPick {
                        line: Some(i as u32),
                        text: text.to_string(),
                        target,
                    };
                }
            }
        }
        MacroPick {
            line: None,
            text: String::new(),
            target,
        }
    }

    /// Whether a script changed the table since the last call, which owes the UI shutdown a save
    /// (`0x566a30`).
    pub fn take_macros_dirty(&mut self) -> bool {
        drain_field!(self, macros_dirty)
    }

    /// Push the icon chooser's texture paths in grid order.
    pub fn set_macro_icons(&mut self, icons: Vec<String>) {
        set_field!(self, macro_icons, icons);
    }

    /// Install the host's builder for the chooser's list. Like 12340's `GetNumMacroIcons`
    /// (`0x566490`, which runs `0x565840` while the count at `[0xbeaf94]` is 0), the first
    /// `GetNumMacroIcons` builds it; `GetMacroIconInfo` (`0x564e90`) only reads what is built.
    pub fn set_macro_icon_source(&mut self, source: crate::script::MacroIconSource) {
        self.model_mut().macro_icon_source = Some(source);
    }

    /// Bumped by every seed and every change, so a per-frame reader such as the action bar compares
    /// a `u64` instead of diffing the table. Not [`Self::take_macros_dirty`]: that drain has one
    /// owner, the save, and a second reader would steal its edge.
    pub fn macros_generation(&self) -> u64 {
        self.model_ref().macros_generation
    }
}

/// A verb's binding change (`0x565c40` -> `0x5650c0`) before the slot signals; a body set resolves right after the parse (`0x5660c7`).
fn rebind(lua: &mlua::Lua, change: MacroChange) {
    let macros = crate::script::model_mut_of(lua).macros.clone();
    if let Some(bindings) = super::write_live(|l| l.macros_changed(&macros, change)).flatten() {
        crate::script::model_mut_of(lua).macro_bindings = bindings;
    }
    if let MacroChange::Parsed(index) = change {
        resolve(lua, index);
    }
}

fn query_cast_sequence(lua: &Lua, sequence: &str) -> Option<String> {
    let query: mlua::Function = lua.globals().get("QueryCastSequence").ok()?;
    let (_, item, spell): (Value, Value, Value) = match query.call(sequence) {
        Ok(step) => step,
        Err(e) => {
            super::stdlib::invoke_error_handler(lua, &e.to_string());
            return None;
        }
    };
    let step = if item.is_nil() { spell } else { item };
    let step = lua.coerce_string(step).ok().flatten()?;
    Some(step.to_string_lossy())
}

/// The resolve (`0x5650c0`) inside a call: options scanned (`0x5f0df0`), the record stored, a sequence's step asked (`0x56522c`), each read unborrowed.
fn resolve(lua: &Lua, index: u32) {
    let Some(lines) = super::live::read_live(|l| l.macro_option_lines(index)).flatten() else {
        return;
    };
    let pick = super::UiScript::in_call(lua).pick_macro_line(&lines);
    let find =
        |answer: Option<&str>| super::write_live(|l| l.macro_find(index, &pick, answer)).flatten();
    let outcome = match find(None) {
        Some(MacroResolve::Sequence(text)) => {
            // A failed query leaves the text as it stands (`0x5649d5`).
            let answer = query_cast_sequence(lua, &text).unwrap_or(text);
            find(Some(&answer))
        }
        other => other,
    };
    if let Some(MacroResolve::Moved(bindings)) = outcome {
        crate::script::model_mut_of(lua).macro_bindings = bindings;
    }
}

/// A read of a dynamic macro on no bar slot resolves it first (`0x566ac0`).
fn refresh(lua: &Lua, index: usize) {
    let index = index as u32;
    if super::live::read_live(|l| l.macro_stale(index)).flatten() == Some(true) {
        resolve(lua, index);
    }
}

/// The icon macro `index` shows (`0x566ac0`): its stored one, the question mark standing for its
/// bound item's or spell's.
pub(super) fn icon(index: u32, stored: Option<&str>) -> Option<String> {
    let Some(stored) = stored else {
        // `0x566ac0` formats `"Interface\\Icons\\%s"` over the node's icon buffer even when empty.
        return Some("Interface\\Icons\\".to_string());
    };
    let name = stored.rsplit('\\').next().unwrap_or(stored);
    if name == QUESTION_MARK_ICON {
        if let Some(bound) = super::live::read_live(|l| l.macro_icon(index))
            .flatten()
            .flatten()
        {
            return Some(bound);
        }
    }
    Some(stored.to_string())
}

/// The macro sort's signal (`0x566240`, fired at `0x566310`), inside the verb's call.
fn update_macros(lua: &mlua::Lua) {
    super::tick::fire_event_into(lua, "UPDATE_MACROS", Vec::new());
}

/// The bar's macro update (`0x5aa920`): each slot whose macro `touched` names signals
/// `ACTIONBAR_SLOT_CHANGED` inside the call, in slot order.
fn signal_macro_slots(lua: &mlua::Lua, touched: impl Fn(u32) -> bool) {
    let slots: Vec<u32> = {
        let model = crate::script::model_mut_of(lua);
        (1..=144)
            .filter(|&a| {
                super::action_slots::word(&model, a).is_some_and(|w| {
                    w.kind & 0xf0 == super::action::ACTION_KIND_MACRO && touched(w.action)
                })
            })
            .collect()
    };
    for action in slots {
        super::action_slots::signal(lua, action);
    }
}

/// `CreateMacro(name, iconIndex, body, local, perCharacter)`: the new 1-based index, or `None` on
/// the two failures the client logs, an empty name and a full tab.
fn create_macro(
    model: &mut Model,
    name: &str,
    texture: Option<String>,
    body: &str,
    per_character: bool,
) -> Option<usize> {
    let name = clamp_chars(name.trim(), MAX_MACRO_NAME);
    if name.is_empty() {
        model.record_warning("CreateMacro() failed, no name specified");
        return None;
    }
    let list = model.macros.list_mut(per_character);
    let cap = if per_character {
        MAX_CHARACTER_MACROS
    } else {
        MAX_ACCOUNT_MACROS
    };
    if list.len() >= cap {
        // The message names 36 for either set, as the reference's `CreateMacro` does.
        model.record_warning(format!(
            "CreateMacro() failed, already have {MAX_ACCOUNT_MACROS} macros"
        ));
        return None;
    }
    list.push(MacroView {
        name,
        texture,
        body: clamp_chars(body, MAX_MACRO_BODY),
    });
    let pos = list.len() - 1;
    model.macros_dirty = true;
    model.macros_generation += 1;
    Some(MacroIndex { per_character, pos }.lua_index())
}

/// The macro a verb's first argument names (`0x566df0`), as its 1-based index, 0 for none: a
/// number or a numeric string is the index, chopped to a qword and its low dword taken (`0x566e22`,
/// then less one against the slot count unsigned), so 2^32 + 1 is macro 1 and a negative none;
/// any other string is the name, case blind.
pub(crate) fn macro_index(lua: &Lua, model: &Model, arg: &Value) -> usize {
    if !matches!(arg, Value::Integer(_) | Value::Number(_) | Value::String(_)) {
        return 0;
    }
    match lua.coerce_number(arg.clone()).ok().flatten() {
        Some(n) => crate::script::binding_abi::chop(n) as u32 as usize,
        None => match lua.coerce_string(arg.clone()).ok().flatten() {
            Some(name) => model.macros.index_by_name(&name.to_string_lossy()),
            None => 0,
        },
    }
}

/// The index argument of the macro verbs, resolved against the model.
fn index_arg(lua: &Lua, arg: Option<&Value>) -> usize {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    macro_index(lua, &model, arg.unwrap_or(&Value::Nil))
}

/// `EditMacro(index, name, icon, body)` (`0x566fa0`): an omitted argument leaves its field alone, since
/// the stock UI calls it with disjoint halves, `(sel, name, icon)` from the rename popup and
/// `(sel, nil, nil, text)` from `MacroFrame_SaveMacro`.
fn edit_macro(
    model: &mut Model,
    index: usize,
    name: Option<String>,
    texture: Option<Option<String>>,
    body: Option<String>,
) -> Option<usize> {
    let at = MacroIndex::split(index)?;
    let entry = model.macros.list_mut(at.per_character).get_mut(at.pos)?;
    if let Some(name) = name {
        let name = clamp_chars(name.trim(), MAX_MACRO_NAME);
        // A blank name is ignored; the stock popup cannot send one (`MacroPopupOkayButton_Update`).
        if !name.is_empty() {
            entry.name = name;
        }
    }
    if let Some(texture) = texture {
        entry.texture = texture;
    }
    if let Some(body) = body {
        entry.body = clamp_chars(&body, MAX_MACRO_BODY);
    }
    model.macros_dirty = true;
    model.macros_generation += 1;
    Some(index)
}

/// `DeleteMacro(index)` closes the gap, as the reference's dense list does, so an action-bar
/// button holding a higher index then shows the next macro.
fn delete_macro(model: &mut Model, index: usize) -> bool {
    let Some(at) = MacroIndex::split(index) else {
        return false;
    };
    let list = model.macros.list_mut(at.per_character);
    if at.pos >= list.len() {
        return false;
    }
    list.remove(at.pos);
    model.macros_dirty = true;
    model.macros_generation += 1;
    true
}

/// `PickupMacro(index)`: the macro payload (cursor mode 8), which `PlaceAction` packs as
/// `macroId | 0x40000000`, through its setter, which clears whatever the cursor held (`0x520c0f`).
fn pickup_macro(model: &mut crate::script::ModelGuard<'_>, index: usize) -> bool {
    let Some(entry) = model.macros.get(index) else {
        return false;
    };
    let payload = CursorMacro {
        index: index as u32,
        texture: icon(index as u32, entry.texture.as_deref()),
    };
    set_cursor(model, CursorPayload::Macro(payload));
    true
}

fn opt_string(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}

/// Register the macro globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    g.set(
        "GetNumMacros",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok((
                model.macros.account.len() as i64,
                model.macros.character.len() as i64,
            ))
        })?,
    )?;

    g.set(
        "GetMacroInfo",
        lua.create_function(|lua, arg: Value| {
            let index = index_arg(lua, Some(&arg));
            refresh(lua, index);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            // `0x566eb0`: name, texture and body, or nothing for no macro.
            let Some(m) = model.macros.get(index) else {
                return Ok(MultiValue::new());
            };
            let texture = match icon(index as u32, m.texture.as_deref()) {
                Some(t) => Value::String(lua.create_string(&t)?),
                None => Value::Nil,
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&m.name)?),
                texture,
                Value::String(lua.create_string(&m.body)?),
            ]))
        })?,
    )?;

    g.set(
        "GetMacroIndexByName",
        lua.create_function(|lua, name: String| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.macros.index_by_name(&name) as i64)
        })?,
    )?;

    g.set(
        "GetNumMacroIcons",
        lua.create_function(|lua, ()| {
            let mut model = crate::script::model_mut_of(lua);
            if let Some(source) = model.macro_icon_source.take() {
                model.macro_icons = source();
            }
            Ok(model.macro_icons.len() as i64)
        })?,
    )?;

    g.set(
        "GetMacroIconInfo",
        lua.create_function(|lua, index: NumArg| {
            // `is-number` or the usage error, the inline cast's low dword less 1, tested unsigned
            // (`0x564ede`).
            let index = super::binding_abi::chop_arg(lua, index, "Usage: GetMacroIconInfo(index)")?
                as u32 as usize;
            let path = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                index
                    .checked_sub(1)
                    .and_then(|i| model.macro_icons.get(i))
                    .cloned()
            };
            match path {
                Some(p) => Ok(Value::String(lua.create_string(&p)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // CreateMacro(name, iconIndex, body, perCharacter) (`0x568160`) stores `iconIndex`, an index
    // into the chooser list, as its path; `perCharacter` is the boolean argument (`0x815500`, an
    // absent one off, `0x568231`).
    g.set(
        "CreateMacro",
        lua.create_function(|lua, args: MultiValue| {
            let a: Vec<Value> = args.into_iter().collect();
            let name = opt_string(a.first()).unwrap_or_default();
            let mut model = crate::script::model_mut_of(lua);
            let texture = icon_path(lua, &model, a.get(1));
            let body = opt_string(a.get(2)).unwrap_or_default();
            let per_character = super::binding_abi::bool_or_default(a.get(3), false);
            let made = create_macro(&mut model, &name, texture, &body, per_character);
            drop(model);
            let Some(i) = made else {
                return Ok(Value::Nil);
            };
            // The create sets its body always (`0x568105`), then sorts, which fires
            // `UPDATE_MACROS` (`0x566310`), then signals its slots.
            rebind(lua, MacroChange::Parsed(i as u32));
            update_macros(lua);
            signal_macro_slots(lua, |m| m as usize == i);
            Ok(Value::Integer(i as i64))
        })?,
    )?;

    g.set(
        "EditMacro",
        lua.create_function(|lua, args: MultiValue| {
            let a: Vec<Value> = args.into_iter().collect();
            let index = index_arg(lua, a.first());
            let mut model = crate::script::model_mut_of(lua);
            // A nil icon leaves the icon alone: `MacroFrame_SaveMacro` passes nil on every save.
            let texture = match a.get(2) {
                None | Some(Value::Nil) => None,
                other => Some(icon_path(lua, &model, other)),
            };
            let name = opt_string(a.get(1));
            let body = opt_string(a.get(3));
            let parses = body.is_some();
            let edited = edit_macro(&mut model, index, name, texture, body);
            drop(model);
            let Some(i) = edited else {
                return Ok(Value::Nil);
            };
            // Only a passed body is set and parsed (`0x566d1a`, `0x566d20`): a rename binds nothing.
            if parses {
                rebind(lua, MacroChange::Parsed(i as u32));
            }
            // The sort's `UPDATE_MACROS`, then the bar's update of its slots (`0x566cd0`).
            update_macros(lua);
            signal_macro_slots(lua, |m| m as usize == i);
            Ok(Value::Integer(i as i64))
        })?,
    )?;

    g.set(
        "DeleteMacro",
        lua.create_function(|lua, arg: Value| {
            let index = index_arg(lua, Some(&arg));
            let deleted = delete_macro(&mut crate::script::model_mut_of(lua), index);
            if deleted {
                rebind(lua, MacroChange::Deleted(index as u32));
                // The gap closes, so every later index of the same set names another macro now.
                let last = if index <= MAX_ACCOUNT_MACROS {
                    MAX_ACCOUNT_MACROS
                } else {
                    MAX_ACCOUNT_MACROS + MAX_CHARACTER_MACROS
                };
                signal_macro_slots(lua, |m| (index..=last).contains(&(m as usize)));
                // The sort last, after the bar's slots (`0x566d50`).
                update_macros(lua);
            }
            Ok(deleted)
        })?,
    )?;

    g.set(
        "PickupMacro",
        lua.create_function(|lua, arg: Value| {
            let index = index_arg(lua, Some(&arg));
            refresh(lua, index);
            let mut model = crate::script::model_mut_of(lua);
            Ok(pickup_macro(&mut model, index))
        })?,
    )?;

    // `GetMacroBody(macro)` (`0x566f40`): the macro's body string, or zero values when absent.
    g.set(
        "GetMacroBody",
        lua.create_function(|lua, arg: Value| {
            let index = index_arg(lua, Some(&arg));
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(m) = model.macros.get(index) else {
                return Ok(MultiValue::new());
            };
            Ok(MultiValue::from_vec(vec![Value::String(
                lua.create_string(&m.body)?,
            )]))
        })?,
    )?;

    // `GetMacroItem(macro)` (`0x567200`): `(name, link)` for the macro's bound item (carried
    // instance first, else template), or zero values when absent or uncached.
    g.set(
        "GetMacroItem",
        lua.create_function(|lua, arg: Value| {
            let index = index_arg(lua, Some(&arg));
            let exists = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .macros
                .get(index)
                .is_some();
            if !exists {
                return Ok(MultiValue::new());
            }
            let Some((name, link)) = super::live::read_live(|l| l.macro_item(index as u32))
                .flatten()
                .flatten()
            else {
                return Ok(MultiValue::new());
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&name)?),
                Value::String(lua.create_string(&link)?),
            ]))
        })?,
    )?;

    // `GetMacroSpell(macro)` (`0x567450`): zero values for no macro; `(name, subtext)` when its
    // bound spell resolves in `Spell.dbc`, else `(nil, nil)`.
    g.set(
        "GetMacroSpell",
        lua.create_function(|lua, arg: Value| {
            let index = index_arg(lua, Some(&arg));
            let exists = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .macros
                .get(index)
                .is_some();
            if !exists {
                return Ok(MultiValue::new());
            }
            match super::live::read_live(|l| l.macro_spell(index as u32))
                .flatten()
                .flatten()
            {
                Some((name, rank)) => Ok(MultiValue::from_vec(vec![
                    Value::String(lua.create_string(&name)?),
                    Value::String(lua.create_string(&rank)?),
                ])),
                None => Ok(MultiValue::from_vec(vec![Value::Nil, Value::Nil])),
            }
        })?,
    )?;

    // `SetMacroItem(macro, item [,target])` (`0x5670d0`): validates arg 2 first, updates the
    // macro's bound item and target, clears dynamic, signals bar slots on change, and answers 1
    // when resolved else nil (zero values for no macro).
    g.set(
        "SetMacroItem",
        lua.create_function(|lua, args: MultiValue| {
            let a: Vec<Value> = args.into_iter().collect();
            let item = super::binding_abi::string_arg(
                lua,
                a.get(1).cloned().unwrap_or(Value::Nil),
                "Usage: SetMacroItem(macro, item [,target])",
            )?;
            let index = index_arg(lua, a.first());
            let target = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                if model.macros.get(index).is_none() {
                    return Ok(MultiValue::new());
                }
                super::binding_abi::optional_string(lua, a.get(2).unwrap_or(&Value::Nil))
                    .map_or(0, |tok| model.macro_token_guid(&tok))
            };
            let result =
                super::write_live(|l| l.set_macro_item(index as u32, &item, target)).flatten();
            let Some((changed, resolved, bindings)) = result else {
                return Ok(MultiValue::from_vec(vec![Value::Nil]));
            };
            crate::script::model_mut_of(lua).macro_bindings = bindings;
            if changed {
                signal_macro_slots(lua, |m| m as usize == index);
            }
            Ok(MultiValue::from_vec(vec![super::binding_abi::flag(
                resolved,
            )]))
        })?,
    )?;

    // `SetMacroSpell(macro, spell [,target])` (`0x567320`): validates arg 2 first, updates the
    // macro's bound spell and target, clears dynamic, signals bar slots on change, and answers 1
    // when resolved else nil (zero values for no macro).
    g.set(
        "SetMacroSpell",
        lua.create_function(|lua, args: MultiValue| {
            let a: Vec<Value> = args.into_iter().collect();
            let spell = super::binding_abi::string_arg(
                lua,
                a.get(1).cloned().unwrap_or(Value::Nil),
                "Usage: SetMacroSpell(macro, spell [,target])",
            )?;
            let index = index_arg(lua, a.first());
            let target = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                if model.macros.get(index).is_none() {
                    return Ok(MultiValue::new());
                }
                super::binding_abi::optional_string(lua, a.get(2).unwrap_or(&Value::Nil))
                    .map_or(0, |tok| model.macro_token_guid(&tok))
            };
            let result =
                super::write_live(|l| l.set_macro_spell(index as u32, &spell, target)).flatten();
            let Some((changed, resolved, bindings)) = result else {
                return Ok(MultiValue::from_vec(vec![Value::Nil]));
            };
            crate::script::model_mut_of(lua).macro_bindings = bindings;
            if changed {
                signal_macro_slots(lua, |m| m as usize == index);
            }
            Ok(MultiValue::from_vec(vec![super::binding_abi::flag(
                resolved,
            )]))
        })?,
    )?;

    // `GetRunningMacro()` (`0x564c10`): the 1-based index of the running stored macro, else nil.
    g.set(
        "GetRunningMacro",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(match model.running_macro {
                Some(i) if model.macros.get(i).is_some() => Value::Number(i as f64),
                _ => Value::Nil,
            })
        })?,
    )?;

    // `GetRunningMacroButton()` (`0x564c70`): the button string of the running macro, else nil.
    g.set(
        "GetRunningMacroButton",
        lua.create_function(|lua, ()| {
            let button = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .running_macro_button
                .clone();
            match button {
                Some(b) => Ok(Value::String(lua.create_string(&b)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    Ok(())
}

/// Resolve a chooser-list index to its texture path; a string is taken as a path already.
fn icon_path(lua: &Lua, model: &Model, v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.to_string_lossy()),
        Some(v) => {
            // `lua_tonumber`, chopped to a qword, its low dword less one against the icon count
            // unsigned (`CreateMacro` `0x5681e8`, `EditMacro` `0x56702d`): 2.5 is icon 2 and
            // 2^32 + 2 icon 2 too.
            let n = lua.coerce_number(v.clone()).ok().flatten()?;
            let i = (crate::script::binding_abi::chop(n) as u32).wrapping_sub(1);
            model.macro_icons.get(i as usize).cloned()
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::UiScript;

    fn seeded() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_macro_icons(vec![
            "Interface\\Icons\\Ability_Ambush".into(),
            "Interface\\Icons\\Ability_BackStab".into(),
            "Interface\\Icons\\Spell_Fire_FlameBolt".into(),
        ]);
        s
    }

    #[test]
    fn the_macro_api_round_trip_over_the_two_tabs() {
        let s = seeded();
        assert_eq!(
            s.eval::<(i64, i64)>("local a, c = GetNumMacros() return a, c")
                .unwrap(),
            (0, 0)
        );

        let i = s
            .eval::<i64>(r#"return CreateMacro("Ambush", 1, "/cast Ambush")"#)
            .unwrap();
        assert_eq!(i, 1);
        let j = s
            .eval::<i64>(r#"return CreateMacro("Bolt", 3, "/cast Fireball", true)"#)
            .unwrap();
        assert_eq!(j, 37, "the character tab starts at MAX_ACCOUNT_MACROS + 1");
        assert_eq!(
            s.eval::<(i64, i64)>("local a, c = GetNumMacros() return a, c")
                .unwrap(),
            (1, 1)
        );

        let (name, tex, body, count) = s
            .eval::<(String, String, String, i64)>(
                "local n, t, b = GetMacroInfo(1) return n, t, b, select('#', GetMacroInfo(1))",
            )
            .unwrap();
        assert_eq!(
            (name.as_str(), tex.as_str(), body.as_str()),
            ("Ambush", "Interface\\Icons\\Ability_Ambush", "/cast Ambush")
        );
        assert_eq!(count, 3, "name, texture and body (`0x566eb0`), no isLocal");

        assert_eq!(
            s.eval::<i64>(r#"return GetMacroIndexByName("ambush")"#)
                .unwrap(),
            1
        );
        assert_eq!(
            s.eval::<i64>(r#"return GetMacroIndexByName("bolt")"#)
                .unwrap(),
            37
        );
        assert_eq!(
            s.eval::<i64>(r#"return GetMacroIndexByName("nope")"#)
                .unwrap(),
            0
        );

        // The character macro keeps its own base after the delete.
        assert!(s.eval::<bool>("return DeleteMacro(1)").unwrap());
        assert_eq!(
            s.eval::<(i64, i64)>("local a, c = GetNumMacros() return a, c")
                .unwrap(),
            (0, 1)
        );
        assert!(s.eval::<bool>("return GetMacroInfo(1) == nil").unwrap());
        assert_eq!(s.eval::<String>("return GetMacroInfo(37)").unwrap(), "Bolt");
    }

    /// 12340 chops the macro index (`0x566e22`) and the icon index (`0x5681e8`, `0x56702d`) to a
    /// qword and keeps the low dword, less one against the count unsigned: 2^32 + 1 is macro 1,
    /// 2.5 is icon 2, and 2^63 or NaN none.
    #[test]
    fn the_macro_and_icon_indexes_take_12340s_chop() {
        let s = seeded();
        assert_eq!(
            s.eval::<i64>(r#"return CreateMacro("A", 2.5, "/say a")"#)
                .unwrap(),
            1
        );
        let info = |index: &str| {
            s.eval::<(Option<String>, Option<String>)>(&format!(
                "local n, t = GetMacroInfo({index}) return n, t"
            ))
            .unwrap()
        };
        let backstab = "Interface\\Icons\\Ability_BackStab".to_string();
        assert_eq!(info("1"), (Some("A".into()), Some(backstab.clone())));
        for index in ["4294967297", "-4294967295", "'0x1'", "1.9"] {
            assert_eq!(info(index).0.as_deref(), Some("A"), "GetMacroInfo({index})");
        }
        for index in ["2^63", "0/0", "0", "-1", "4294967296"] {
            assert_eq!(info(index).0, None, "GetMacroInfo({index})");
        }
        assert_eq!(
            s.eval::<String>("return GetMacroBody(4294967297)").unwrap(),
            "/say a"
        );
        s.run("EditMacro(4294967297, nil, 4294967299)").unwrap();
        assert_eq!(
            info("1").1.as_deref(),
            Some("Interface\\Icons\\Spell_Fire_FlameBolt")
        );
        assert!(!s.eval::<bool>("return DeleteMacro(2^63)").unwrap());
        assert!(s.eval::<bool>("return DeleteMacro(4294967297)").unwrap());
        assert_eq!(info("1").0, None);
    }

    #[test]
    fn edit_macro_leaves_omitted_fields_alone() {
        let s = seeded();
        s.run(r#"CreateMacro("Old", 1, "/cast Ambush")"#).unwrap();

        // MacroPopupOkayButton_OnClick's form: name and icon.
        s.run(r#"EditMacro(1, "New", 2)"#).unwrap();
        let (name, tex, body) = s
            .eval::<(String, String, String)>("local n, t, b = GetMacroInfo(1) return n, t, b")
            .unwrap();
        assert_eq!(name, "New");
        assert_eq!(tex, "Interface\\Icons\\Ability_BackStab");
        assert_eq!(body, "/cast Ambush", "the body survives a rename");

        // MacroFrame_SaveMacro's form: the body alone.
        s.run(r#"EditMacro(1, nil, nil, "/cast Backstab")"#)
            .unwrap();
        let (name, tex, body) = s
            .eval::<(String, String, String)>("local n, t, b = GetMacroInfo(1) return n, t, b")
            .unwrap();
        assert_eq!(
            (name.as_str(), tex.as_str(), body.as_str()),
            (
                "New",
                "Interface\\Icons\\Ability_BackStab",
                "/cast Backstab"
            ),
            "a body save touches neither the name nor the icon"
        );
    }

    #[test]
    fn create_refuses_a_blank_name_and_a_full_tab_and_clamps_the_caps() {
        let s = seeded();
        assert!(s
            .eval::<bool>(r#"return CreateMacro("", 1, "x") == nil"#)
            .unwrap());
        assert!(s
            .eval::<bool>(r#"return CreateMacro("   ", 1, "x") == nil"#)
            .unwrap());

        for i in 1..=MAX_ACCOUNT_MACROS {
            let made = s
                .eval::<i64>(&format!(r#"return CreateMacro("m{i}", 1, "")"#))
                .unwrap();
            assert_eq!(made as usize, i);
        }
        assert!(
            s.eval::<bool>(r#"return CreateMacro("one too many", 1, "") == nil"#)
                .unwrap(),
            "the 37th account macro is refused"
        );
        // The character set is a separate 18, from index 37.
        assert_eq!(
            s.eval::<i64>(r#"return CreateMacro("c", 1, "", 1)"#)
                .unwrap(),
            37
        );

        let s = seeded();
        s.run(&format!(
            r#"CreateMacro("{}", 1, "{}")"#,
            "N".repeat(40),
            "b".repeat(400)
        ))
        .unwrap();
        let (name, body) = s
            .eval::<(String, String)>("local n, _, b = GetMacroInfo(1) return n, b")
            .unwrap();
        assert_eq!(name.chars().count(), MAX_MACRO_NAME);
        assert_eq!(body.chars().count(), MAX_MACRO_BODY);
    }

    #[test]
    fn mutations_raise_the_dirty_flag_and_a_seed_does_not() {
        let mut s = seeded();
        assert!(!s.take_macros_dirty());

        s.run(r#"CreateMacro("a", 1, "")"#).unwrap();
        assert!(s.take_macros_dirty());
        assert!(!s.take_macros_dirty(), "the drain clears it");

        s.run(r#"EditMacro(1, nil, nil, "/say hi")"#).unwrap();
        assert!(s.take_macros_dirty());

        s.run("DeleteMacro(1)").unwrap();
        assert!(s.take_macros_dirty());

        s.run("DeleteMacro(7)").unwrap();
        assert!(!s.take_macros_dirty());

        s.set_macros(MacroState {
            account: vec![MacroView {
                name: "loaded".into(),
                ..Default::default()
            }],
            character: Vec::new(),
        });
        assert!(!s.take_macros_dirty());
        assert_eq!(s.macros().account.len(), 1);
    }

    /// The macro setter clears whatever the cursor held and takes the macro (`0x520c0f`, `0x520c25`).
    #[test]
    fn pickup_macro_loads_the_cursor_over_whatever_it_held() {
        use crate::script::cursor::CursorPayload;

        let s = seeded();
        s.run(r#"CreateMacro("Ambush", 1, "/cast Ambush")"#)
            .unwrap();

        assert!(
            !s.eval::<bool>("return PickupMacro(5)").unwrap(),
            "empty slot"
        );
        assert!(s.eval::<bool>("return PickupMacro(1)").unwrap());
        assert_eq!(
            s.cursor_payload(),
            Some(CursorPayload::Macro(CursorMacro {
                index: 1,
                texture: Some("Interface\\Icons\\Ability_Ambush".into()),
            }))
        );
        assert!(
            s.eval::<bool>("return PickupMacro(1)").unwrap(),
            "the setter clears the held macro and takes it again"
        );
        assert!(matches!(s.cursor_payload(), Some(CursorPayload::Macro(_))));
    }

    #[test]
    fn the_icon_chooser_list_is_one_based_with_a_nil_tail() {
        let s = seeded();
        assert_eq!(s.eval::<i64>("return GetNumMacroIcons()").unwrap(), 3);
        assert_eq!(
            s.eval::<String>("return GetMacroIconInfo(2)").unwrap(),
            "Interface\\Icons\\Ability_BackStab"
        );
        assert!(s.eval::<bool>("return GetMacroIconInfo(4) == nil").unwrap());
        assert!(s.eval::<bool>("return GetMacroIconInfo(0) == nil").unwrap());
    }

    /// 12340 builds the list on the first `GetNumMacroIcons` (`0x566490`) and never in
    /// `GetMacroIconInfo` (`0x564e90`), so a VM that never opens the chooser never lists.
    #[test]
    fn the_icon_chooser_list_builds_on_the_first_count_and_only_once() {
        use std::cell::Cell;
        use std::rc::Rc;
        let mut s = UiScript::new().unwrap();
        let builds = Rc::new(Cell::new(0));
        let counter = Rc::clone(&builds);
        s.set_macro_icon_source(Box::new(move || {
            counter.set(counter.get() + 1);
            vec!["Interface\\Icons\\Ability_Ambush".into()]
        }));
        assert!(s.eval::<bool>("return GetMacroIconInfo(1) == nil").unwrap());
        assert_eq!(builds.get(), 0, "an info read must not build the list");
        assert_eq!(s.eval::<i64>("return GetNumMacroIcons()").unwrap(), 1);
        assert_eq!(s.eval::<i64>("return GetNumMacroIcons()").unwrap(), 1);
        assert_eq!(builds.get(), 1, "the list builds once");
        assert_eq!(
            s.eval::<String>("return GetMacroIconInfo(1)").unwrap(),
            "Interface\\Icons\\Ability_Ambush"
        );
    }

    /// `0x566ac0` formats `"Interface\\Icons\\%s"` over the node's icon buffer even when empty, so
    /// `GetMacroInfo` returns `"Interface\\Icons\\"` rather than `nil`.
    #[test]
    fn macro_without_icon_returns_icons_prefix() {
        let mut s = UiScript::new().unwrap();
        s.set_macros(MacroState {
            account: vec![MacroView {
                name: "Blank".into(),
                texture: None,
                body: "/wave".into(),
            }],
            character: Vec::new(),
        });
        assert_eq!(
            s.eval::<(String, String, String)>("return GetMacroInfo(1)")
                .unwrap(),
            ("Blank".into(), "Interface\\Icons\\".into(), "/wave".into())
        );
    }
}
