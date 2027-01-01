//! The override bindings and the commands a binding carries past the `Bindings.xml` names: `SPELL`,
//! `ITEM`, `MACRO` and `CLICK` (`0x563150`), and the macro runner they share with `RunMacro`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use mlua::{Lua, MultiValue, Table, Value};

use super::binding_abi::{bool_or_default, flag, optional_string, string_arg, IntCast};
use super::calls::{CastAt, ScriptCall};
use super::item_search::{find_item, ItemQuery};
use super::model::Model;

/// The longest line and body the runner keeps (`0x564db0`, `0x566400`).
const MACRO_LINE: usize = 1023;
const MACRO_BODY: usize = 1023;

/// The running macro's nearest-target bit (`0x20` of `[0xbeaf44]`): the first `TargetNearest`,
/// `TargetNearestEnemy`, `TargetNearestEnemyPlayer`, `TargetNearestFriend`,
/// `TargetNearestFriendPlayer`, `TargetDirectionEnemy` or `TargetDirectionFriend` of a run clears
/// it, and the run's later ones do nothing (`0x525a90` to `0x525cd0`).
pub(crate) const MACRO_TARGET_NEAREST: u32 = 0x20;

/// The running macro's global-cooldown cast bit (`0x4` of `[0xbeaf44]`): a refused cast of a spell
/// with a start-recovery category and time clears it (`0x7fd410`, `0x8085b1`), and the run's later
/// casts of a spell with a start-recovery time are dropped (`0x80d06f`).
const MACRO_GCD_CAST: u32 = 0x4;

/// The macro run, shared with the host's cast path: whether one is running (`[0xbeaf4c]`) and the
/// actions it may still take (`[0xbeaf44]`), each a bit, all set as an outermost run starts.
#[derive(Debug, Clone, Default)]
pub struct MacroRun(Arc<(AtomicBool, AtomicU32)>);

impl MacroRun {
    pub(crate) fn running(&self) -> bool {
        self.0 .0.load(Ordering::Relaxed)
    }

    pub(crate) fn set_running(&self, running: bool) {
        self.0 .0.store(running, Ordering::Relaxed);
    }

    fn open_all(&self) {
        self.0 .1.store(u32::MAX, Ordering::Relaxed);
    }

    /// Outside a macro every action is open (`0x50f4d0`).
    fn open(&self, bit: u32) -> bool {
        !self.running() || self.0 .1.load(Ordering::Relaxed) & bit != 0
    }

    fn close(&self, bit: u32) {
        self.0 .1.fetch_and(!bit, Ordering::Relaxed);
    }

    /// Whether a cast of a spell with a start-recovery time may go on.
    pub fn gcd_cast_open(&self) -> bool {
        self.open(MACRO_GCD_CAST)
    }

    /// A global-cooldown cast was refused or abandoned.
    pub fn close_gcd_cast(&self) {
        self.close(MACRO_GCD_CAST);
    }
}

/// One key's override entries by priority, newest first (`0x5603d0`).
#[derive(Debug, Clone, Default)]
struct OverrideKey {
    lists: [Vec<(u32, String)>; 2],
}

impl OverrideKey {
    /// The owner's entry goes; a command files a new one at the head of its priority's list.
    fn set(&mut self, owner: u32, priority: bool, command: Option<&str>) {
        for list in &mut self.lists {
            list.retain(|(o, _)| *o != owner);
        }
        if let Some(command) = command.filter(|c| !c.is_empty()) {
            self.lists[usize::from(priority)].insert(0, (owner, command.to_string()));
        }
    }

    /// The newest priority entry, else the newest plain one (`0x55e5e0`).
    fn active(&self) -> Option<&str> {
        self.lists
            .iter()
            .rev()
            .find_map(|l| l.first())
            .map(|(_, c)| c.as_str())
    }
}

/// The owner the mouselook overrides are filed under: the input control, which is no frame, so no
/// minted frame id reaches it.
const INPUT_CONTROL: u32 = u32::MAX;

/// The override table; never saved, and no `UPDATE_BINDINGS` fires for it.
#[derive(Debug, Clone, Default)]
pub(crate) struct OverrideBindings {
    keys: HashMap<String, OverrideKey>,
    generation: u64,
    /// The input control's mouselook table (`SetMouselookOverrideBinding`), `(key, command)` in
    /// insertion order, the key as first given and matched ignoring case.
    mouselook: Vec<(String, String)>,
}

impl OverrideBindings {
    /// The command an override puts on `key`.
    pub(crate) fn active(&self, key: &str) -> Option<&str> {
        self.keys.get(key)?.active()
    }

    /// Write one override; the key folds as `SetBinding`'s does.
    fn file(&mut self, owner: u32, priority: bool, key: &str, command: Option<&str>) {
        self.keys
            .entry(key.to_ascii_uppercase())
            .or_default()
            .set(owner, priority, command);
        self.generation = self.generation.wrapping_add(1);
    }

    /// `0x5604f0`: every key drops the owner's entry.
    fn clear(&mut self, owner: u32) {
        for key in self.keys.values_mut() {
            key.set(owner, false, None);
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// `0x5fd440`: a command adds the key or replaces its command; none deletes it.
    fn set_mouselook(&mut self, key: &str, command: Option<&str>) {
        let at = self
            .mouselook
            .iter()
            .position(|(k, _)| k.eq_ignore_ascii_case(key));
        match (at, command) {
            (Some(at), Some(command)) => self.mouselook[at].1 = command.to_string(),
            (None, Some(command)) => self.mouselook.push((key.to_string(), command.to_string())),
            (Some(at), None) => {
                self.mouselook.remove(at);
            }
            (None, None) => {}
        }
    }

    /// `MouselookStart`'s install (`0x5fcb20`): each mouselook entry as a priority override of the
    /// input control, past the protected-action check.
    pub(crate) fn start_mouselook(&mut self) {
        let entries = std::mem::take(&mut self.mouselook);
        for (key, command) in &entries {
            self.file(INPUT_CONTROL, true, key, Some(command));
        }
        self.mouselook = entries;
    }

    /// `MouselookStop`'s clear (`0x5fc890`): the input control's overrides go, past the check.
    pub(crate) fn stop_mouselook(&mut self) {
        self.clear(INPUT_CONTROL);
    }
}

impl super::UiScript {
    /// Every key an override holds, with its active command.
    pub fn override_bindings(&self) -> Vec<(String, String)> {
        let model = self.model_ref();
        let keys = model.override_bindings.keys.iter();
        keys.filter_map(|(k, o)| Some((k.clone(), o.active()?.to_string())))
            .collect()
    }

    /// Moves with every override write.
    pub fn override_generation(&self) -> u64 {
        self.model_ref().override_bindings.generation
    }

    /// The macro run's handle, for the host's cast path.
    pub fn macro_run(&self) -> MacroRun {
        self.model_ref().macro_run.clone()
    }

    /// Run a macro body as `UseAction` does, under the click's button.
    pub fn run_macro_body(&self, body: &str) {
        let button = self.model_ref().click_button.clone();
        run_macro(&self.lua, None, body, button);
    }

    /// Run a stored macro by 1-based index as `UseAction` does, under the click's button, so
    /// `GetRunningMacro()` (`0x564c10`) answers its index.
    pub fn run_macro_index(&self, index: usize, body: &str) {
        let button = self.model_ref().click_button.clone();
        run_macro(&self.lua, Some(index), body, button);
    }
}

/// The macro runner (`0x564db0`), for secure code alone (`0x5191c0`, kind 3): each line through
/// `EXECUTE_CHAT_LINE`, a comment or `#` line skipped, until `StopMacro`. An outermost run starts
/// with every macro action open; the outer macro and its button come back after, unless the
/// caller is refused by then.
fn run_macro(lua: &Lua, index: Option<usize>, body: &str, button: Option<String>) {
    if !super::taint::secure_only(lua) {
        return;
    }
    let saved = {
        let mut model = crate::script::model_mut_of(lua);
        if !model.macro_run.running() {
            model.macro_run.open_all();
        }
        let saved = (
            model.macro_run.running(),
            model.running_macro,
            model.running_macro_button.take(),
            model.click_button.take(),
        );
        model.macro_run.set_running(true);
        model.running_macro = index;
        model.running_macro_button = button.clone();
        model.click_button = button;
        saved
    };
    for line in body.split(['\r', '\n']) {
        if !crate::script::model_mut_of(lua).macro_run.running() {
            break;
        }
        let line = super::chat_record::clipped(line, MACRO_LINE + 1);
        if !line.is_empty() && !line.starts_with(['-', '#']) {
            super::tick::fire_event_into(
                lua,
                "EXECUTE_CHAT_LINE",
                vec![super::ScriptValue::Str(line)],
            );
        }
    }
    if super::taint::secure_only(lua) {
        let mut model = crate::script::model_mut_of(lua);
        model.macro_run.set_running(saved.0);
        model.running_macro = saved.1;
        model.running_macro_button = saved.2;
        model.click_button = saved.3;
    }
}

/// Whether a macro's nearest-target cycle may run, clearing the bit when it does: outside a macro
/// always, inside one once per run.
pub(crate) fn take_macro_target_nearest(lua: &Lua) -> bool {
    let run = crate::script::model_mut_of(lua).macro_run.clone();
    let open = run.open(MACRO_TARGET_NEAREST);
    run.close(MACRO_TARGET_NEAREST);
    open
}

/// The frame a binding clicks (`0x562990`): the global's frame, carrying that exact name.
fn click_frame(lua: &Lua, name: &str) -> Option<Table> {
    let Value::Table(t) = lua.globals().raw_get::<Value>(name).ok()? else {
        return None;
    };
    let handle = super::object::frame_handle_of(lua, &t).ok()?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let frame = model.arena.frame(handle)?;
    (frame.name.as_deref() == Some(name)).then_some(t)
}

/// A binding's cast target: the player or the focus under the modified clicks (`0x563150`).
fn modified_target(model: &Model) -> CastAt {
    if super::modified_click::is_modified_click(model, Some("SELFCAST")) {
        CastAt::Player
    } else if super::modified_click::is_modified_click(model, Some("FOCUSCAST")) {
        CastAt::Unit("focus".to_string())
    } else {
        CastAt::Selection
    }
}

/// Run a `SPELL `, `ITEM `, `MACRO ` or `CLICK ` command, `None` for any other: the first three on
/// the release, a click on both halves (`0x563150`).
pub(super) fn run_special(lua: &Lua, command: &str, down: bool) -> Option<mlua::Result<bool>> {
    let (kind, argument) = command.split_once(' ')?;
    match kind.to_ascii_uppercase().as_str() {
        "SPELL" => {
            if !down {
                let book = super::spellbook::live_book();
                let model = crate::script::model_mut_of(lua);
                let pet = super::spellbook::live_pet_book(&model);
                let spell = super::spellbook::resolve_spell_by_name_with_pet(
                    &book.book,
                    Some(&pet),
                    argument,
                );
                // The lookup answers a book index (`0x540650`): a pet bar name has none.
                let listed = |id| pet.slots.iter().any(|s| s.spell_id == id);
                if let Some((spell_id, pet_book)) = spell.filter(|&(id, p)| !p || listed(id)) {
                    let at = modified_target(&model);
                    drop(model);
                    super::calls::make(
                        lua,
                        if pet_book {
                            ScriptCall::CastPetSpell {
                                spell_id,
                                at,
                                via_book: true,
                            }
                        } else {
                            ScriptCall::CastSpell {
                                spell_id,
                                at,
                                via_book: true,
                            }
                        },
                    );
                }
            }
        }
        "ITEM" => {
            if !down {
                let name = Value::String(lua.create_string(argument).ok()?);
                // A command's text, which 12340 never converts (`0x563250` to `0x754af0`: an
                // `item:` link, else a name search). Reading a numeric text as an id is an older
                // deviation, left as it was; the cast only keeps its old meaning.
                let query = ItemQuery::of(lua, &name, ItemQuery::Prefix, IntCast::Chop).ok()??;
                let model = crate::script::model_mut_of(lua);
                if let Some(held) = find_item(&model, &query, 0) {
                    let at = modified_target(&model);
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
            }
        }
        "MACRO" => {
            if !down {
                let found = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    let digits =
                        !argument.is_empty() && argument.bytes().all(|b| b.is_ascii_digit());
                    let index = if digits {
                        argument.parse().unwrap_or(0)
                    } else {
                        model.macros.index_by_name(argument)
                    };
                    model.macros.get(index).map(|m| (index, m.body.clone()))
                };
                if let Some((index, body)) = found {
                    run_macro(lua, Some(index), &body, Some("LeftButton".to_string()));
                }
            }
        }
        "CLICK" => {
            let (name, button) = argument.split_once(':')?;
            let Some(frame) = click_frame(lua, name) else {
                return Some(Ok(false));
            };
            // The binding's button stands in the running macro's button cell for its click
            // (`0x5633a9`-`0x563410`), which `GetRunningMacroButton` reads.
            let outer = super::model_mut_of(lua)
                .running_macro_button
                .replace(button.to_string());
            let clicked = super::button::binding_click(lua, &frame, button, down);
            super::model_mut_of(lua).running_macro_button = outer;
            if let Err(e) = clicked {
                return Some(Err(e));
            }
        }
        _ => return None,
    }
    Some(Ok(true))
}

/// `T[0]`'s frame id, the owner an override is filed under.
fn owner_id(lua: &Lua, owner: &Value, usage: &'static str) -> mlua::Result<u32> {
    let handle = match owner {
        Value::Table(t) => super::object::frame_handle_of(lua, t).ok(),
        _ => None,
    };
    let Some(handle) = handle else {
        return Err(mlua::Error::runtime(usage));
    };
    Ok(crate::script::model_mut_of(lua).frame_id(handle))
}

/// The override setter (`0x563480`) as the verbs call it: the protected-action check, kind 13,
/// then the write. The check refuses tainted code while protected actions are barred.
fn file_override(lua: &Lua, owner: u32, priority: bool, key: &str, command: Option<&str>) {
    if !super::taint::lockdown_allows(lua) {
        return;
    }
    let mut model = crate::script::model_mut_of(lua);
    model.override_bindings.file(owner, priority, key, command);
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // SetOverrideBinding(owner, isPriority, key [, command]) (`0x563a90`).
    g.set(
        "SetOverrideBinding",
        lua.create_function(|lua, args: MultiValue| {
            const USAGE: &str =
                "Usage: SetOverrideBinding(owner, isPriority, \"KEY\"[, \"COMMAND\"])";
            let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Nil);
            let owner = owner_id(lua, &arg(0), USAGE)?;
            let Some(key) = optional_string(lua, &arg(2)) else {
                return Err(mlua::Error::runtime(USAGE));
            };
            let command = optional_string(lua, &arg(3));
            let priority = bool_or_default(args.get(1), false);
            file_override(lua, owner, priority, &key, command.as_deref());
            Ok(())
        })?,
    )?;

    // SetOverrideBindingSpell, Item and Macro (`0x563b80`, `0x563cb0`, `0x563de0`).
    for (verb, usage, prefix) in [
        (
            "SetOverrideBindingSpell",
            "Usage: SetOverrideBindingSpell(owner, isPriority, \"KEY\", \"spellname\")",
            "SPELL",
        ),
        (
            "SetOverrideBindingItem",
            "Usage: SetOverrideBindingItem(owner, isPriority, \"KEY\", \"itemname\")",
            "ITEM",
        ),
        (
            "SetOverrideBindingMacro",
            "Usage: SetOverrideBindingMacro(owner, isPriority, \"KEY\", \"macroname\"|macroid)",
            "MACRO",
        ),
    ] {
        g.set(
            verb,
            lua.create_function(move |lua, args: MultiValue| {
                let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Nil);
                let owner = owner_id(lua, &arg(0), usage)?;
                let key = optional_string(lua, &arg(2));
                let target = optional_string(lua, &arg(3));
                let (Some(key), Some(target)) = (key, target) else {
                    return Err(mlua::Error::runtime(usage));
                };
                let priority = bool_or_default(args.get(1), false);
                let command = format!("{prefix} {target}");
                file_override(lua, owner, priority, &key, Some(&command));
                Ok(())
            })?,
        )?;
    }

    // SetOverrideBindingClick(owner, isPriority, key, button [, mouseButton]) (`0x563f10`).
    g.set(
        "SetOverrideBindingClick",
        lua.create_function(|lua, args: MultiValue| {
            const USAGE: &str = "Usage: SetOverrideBindingClick(owner, isPriority, \"KEY\", \"buttonName\"[, \"mouseButton\"])";
            let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Nil);
            let owner = owner_id(lua, &arg(0), USAGE)?;
            let key = optional_string(lua, &arg(2));
            let button = optional_string(lua, &arg(3));
            let (Some(key), Some(button)) = (key, button) else {
                return Err(mlua::Error::runtime(USAGE));
            };
            let mouse = optional_string(lua, &arg(4)).unwrap_or_else(|| "LeftButton".to_string());
            let priority = bool_or_default(args.get(1), false);
            let command = format!("CLICK {button}:{mouse}");
            file_override(lua, owner, priority, &key, Some(&command));
            Ok(())
        })?,
    )?;

    // ClearOverrideBindings(owner) (`0x560560`).
    g.set(
        "ClearOverrideBindings",
        lua.create_function(|lua, owner: Value| {
            let owner = owner_id(lua, &owner, "Usage: ClearOverrideBindings(owner)")?;
            if super::taint::lockdown_allows(lua) {
                crate::script::model_mut_of(lua)
                    .override_bindings
                    .clear(owner);
            }
            Ok(())
        })?,
    )?;

    // SetMouselookOverrideBinding(key, command or nil) (`0x5fd550`): the key must be a string or a
    // number; past the protected-action check, kind 13, the mouselook table takes the entry, which
    // reaches the override table at the next `MouselookStart`.
    g.set(
        "SetMouselookOverrideBinding",
        lua.create_function(|lua, args: MultiValue| {
            let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Nil);
            let Some(key) = optional_string(lua, &arg(0)) else {
                return Err(mlua::Error::runtime(
                    "Usage: SetMouselookOverrideBinding(\"key\", \"binding\" or nil)",
                ));
            };
            if super::taint::lockdown_allows(lua) {
                let command = optional_string(lua, &arg(1));
                let mut model = crate::script::model_mut_of(lua);
                model
                    .override_bindings
                    .set_mouselook(&key, command.as_deref());
            }
            Ok(())
        })?,
    )?;

    // GetClickFrame(name) (`0x564130`): the frame a `CLICK` command would press, else nil.
    g.set(
        "GetClickFrame",
        lua.create_function(|lua, name: Value| {
            let name = string_arg(lua, name, "Usage: GetClickFrame(\"name\")")?;
            Ok(click_frame(lua, &name))
        })?,
    )?;

    // IsModifierKeyDown() (`0x514430`): any of shift, control and alt, 1 or nil.
    g.set(
        "IsModifierKeyDown",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let (shift, ctrl, alt) = model.modifiers;
            Ok(flag(shift || ctrl || alt))
        })?,
    )?;

    // RunMacro(macro [, button]) (`0x566e80`): by 1-based id or name; no macro, no run and no
    // refusal.
    g.set(
        "RunMacro",
        lua.create_function(|lua, (id, button): (Value, Value)| {
            let found = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let index = super::macros::macro_index(lua, &model, &id);
                model.macros.get(index).map(|m| (index, m.body.clone()))
            };
            if let Some((index, body)) = found {
                run_macro(lua, Some(index), &body, optional_string(lua, &button));
            }
            Ok(())
        })?,
    )?;

    // RunMacroText(text [, button]) (`0x566400`).
    g.set(
        "RunMacroText",
        lua.create_function(|lua, (text, button): (Value, Value)| {
            let text = string_arg(lua, text, "Usage: RunMacroText(\"text\" [, \"button\"])")?;
            let text = super::chat_record::clipped(&text, MACRO_BODY + 1);
            run_macro(lua, None, &text, optional_string(lua, &button));
            Ok(())
        })?,
    )?;

    // StopMacro() (`0x564b90`), for secure code alone: the running macro's next line does not
    // come.
    g.set(
        "StopMacro",
        lua.create_function(|lua, ()| {
            if super::taint::secure_only(lua) {
                let mut model = crate::script::model_mut_of(lua);
                model.macro_run.set_running(false);
                model.running_macro = None;
                model.running_macro_button = None;
                model.click_button = None;
            }
            Ok(())
        })?,
    )?;

    // SpellTargetItem(item) (`0x8007e0`): only with a spell waiting on an item, where the bag walk
    // picks what a click on the item would.
    g.set(
        "SpellTargetItem",
        lua.create_function(|lua, item: Value| {
            // The cursor's targeting and item-wanted tests (`0x8007f5`, `0x800804`).
            if super::spellbook::targeting().item_leg() != super::ItemCursorLeg::Take {
                return Ok(());
            }
            let mut model = crate::script::model_mut_of(lua);
            let query = match item {
                Value::Integer(_) | Value::Number(_) | Value::String(_) => {
                    ItemQuery::of(lua, &item, ItemQuery::Prefix, IntCast::Ftol)?
                }
                _ => {
                    return Err(mlua::Error::runtime(
                        "Usage: SpellTargetItem(itemID|\"name\"|\"itemlink\")",
                    ))
                }
            };
            if let Some(held) = query.and_then(|q| find_item(&model, &q, 0)) {
                model.call(crate::script::ScriptCall::ItemPick(
                    crate::script::ItemPick::Slot {
                        bag: held.bag,
                        slot: held.slot,
                    },
                ));
            }
            Ok(())
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::UiScript;

    /// `0x5603d0`, `0x55e5e0`: a priority entry beats a plain one, the newest of a list wins, and
    /// an owner holds one entry on a key.
    #[test]
    fn the_newest_priority_override_wins() {
        let mut k = OverrideKey::default();
        k.set(1, false, Some("A"));
        k.set(2, false, Some("B"));
        assert_eq!(k.active(), Some("B"));
        k.set(1, true, Some("C"));
        assert_eq!(k.active(), Some("C"));
        assert_eq!(k.lists[0].len(), 1, "the owner's plain entry moved");
        k.set(1, false, None);
        assert_eq!(k.active(), Some("B"));
        k.set(2, false, Some(""));
        assert_eq!(k.active(), None, "an empty command clears");
    }

    /// The command forms each verb files, and the owner check.
    #[test]
    fn the_verbs_file_their_commands() {
        let s = UiScript::new().unwrap();
        s.run(
            "local f = CreateFrame('Frame', 'Owner')
             SetOverrideBindingSpell(f, false, 'shift-q', 'Fireball')
             SetOverrideBindingItem(f, false, 'W', 'Hearthstone')
             SetOverrideBindingMacro(f, false, 'E', 3)
             SetOverrideBindingClick(f, true, 'R', 'MyButton')
             SetOverrideBinding(f, false, 'T', 'JUMP')",
        )
        .unwrap();
        let mut got = s.override_bindings();
        got.sort();
        assert_eq!(
            got,
            [
                ("E", "MACRO 3"),
                ("R", "CLICK MyButton:LeftButton"),
                ("SHIFT-Q", "SPELL Fireball"),
                ("T", "JUMP"),
                ("W", "ITEM Hearthstone"),
            ]
            .map(|(k, c)| (k.to_string(), c.to_string()))
        );
        s.run("ClearOverrideBindings(Owner)").unwrap();
        assert!(s.override_bindings().is_empty());
        assert!(s.run("SetOverrideBinding({}, false, 'T')").is_err());
    }

    /// `0x5fd440`, `0x5fcc10`, `0x5fc890`: the mouselook table reaches the override table only at
    /// `MouselookStart`, as priority entries over a frame's, and `MouselookStop` takes them back
    /// off, leaving the frame's own.
    #[test]
    fn mouselook_overrides_ride_the_start_and_stop() {
        let s = UiScript::new().unwrap();
        s.run(
            "Owner = CreateFrame('Frame') \
             SetOverrideBinding(Owner, false, 'BUTTON1', 'JUMP') \
             SetMouselookOverrideBinding('button1', 'MOVEFORWARD') \
             SetMouselookOverrideBinding('BUTTON2', 'MOVEBACKWARD') \
             SetMouselookOverrideBinding('BUTTON2', nil) \
             SetMouselookOverrideBinding('BUTTON3', 'TURNLEFT') \
             SetMouselookOverrideBinding('Button3', 'TURNRIGHT')",
        )
        .unwrap();
        let action = |key: &str| -> String {
            s.eval(&format!("return GetBindingAction('{key}', true)"))
                .unwrap()
        };
        assert_eq!(
            action("BUTTON1"),
            "JUMP",
            "nothing installed before the start"
        );
        assert_eq!(action("BUTTON3"), "");
        s.run("MouselookStart()").unwrap();
        assert_eq!(
            action("BUTTON1"),
            "MOVEFORWARD",
            "priority over the frame's"
        );
        assert_eq!(action("BUTTON2"), "", "a nil command deleted the entry");
        assert_eq!(
            action("BUTTON3"),
            "TURNRIGHT",
            "a second set replaced the first"
        );
        s.run("MouselookStop()").unwrap();
        assert_eq!(action("BUTTON1"), "JUMP", "the frame's override is back");
        assert_eq!(action("BUTTON3"), "");
        assert!(s.run("SetMouselookOverrideBinding()").is_err());
    }

    /// `0x563480`, `0x5604f0`, `0x5fd550`: tainted code in combat files and clears no override;
    /// secure code, such as a secure handler's snippet, still does.
    #[test]
    fn a_tainted_override_in_combat_is_refused() {
        let mut s = UiScript::new().unwrap();
        s.run("Owner = CreateFrame('Frame') SetOverrideBinding(Owner, false, 'T', 'JUMP')")
            .unwrap();
        s.set_regen_enabled(false);
        s.with_addon_owner("TaintTest", || {
            s.run(
                "SetOverrideBindingSpell(Owner, true, 'T', 'Fireball') \
                 SetOverrideBinding(Owner, false, 'Y', 'JUMP') \
                 SetMouselookOverrideBinding('BUTTON1', 'JUMP') \
                 ClearOverrideBindings(Owner)",
            )
        })
        .unwrap();
        assert_eq!(
            s.override_bindings(),
            [("T".to_string(), "JUMP".to_string())]
        );
        s.run("MouselookStart()").unwrap();
        assert_eq!(
            s.override_bindings().len(),
            1,
            "no mouselook entry was taken"
        );
        s.run("MouselookStop() ClearOverrideBindings(Owner)")
            .unwrap();
        assert!(s.override_bindings().is_empty(), "secure code clears");
    }

    /// `0x564db0`: comment and `#` lines are skipped, a line keeps its spaces, and `StopMacro` ends
    /// the run.
    #[test]
    fn the_runner_skips_comments_and_stops() {
        let s = UiScript::new().unwrap();
        s.run(
            "lines = {}
             local f = CreateFrame('Frame')
             f:RegisterEvent('EXECUTE_CHAT_LINE')
             f:SetScript('OnEvent', function(_, _, line)
                 lines[#lines + 1] = line
                 if line == 'stop' then StopMacro() end
             end)
             RunMacroText('#show\\n-- note\\n /say a\\n\\nstop\\nnever')",
        )
        .unwrap();
        let joined: String = s.eval("return table.concat(lines, '|')").unwrap();
        assert_eq!(joined, " /say a|stop");
        assert!(s.run("RunMacroText()").is_err());
    }

    /// Listens for the runner's lines and both refusal pairs, into `Seen`.
    const LISTEN: &str = "Seen = {}
         local f = CreateFrame('Frame')
         for _, e in ipairs({'EXECUTE_CHAT_LINE', 'ADDON_ACTION_FORBIDDEN',
                             'MACRO_ACTION_FORBIDDEN', 'ADDON_ACTION_BLOCKED'}) do
             f:RegisterEvent(e)
         end
         f:SetScript('OnEvent', function(_, e, a, b)
             Seen[#Seen + 1] = e .. '|' .. tostring(a) .. '|' .. tostring(b)
         end)";

    fn seen(s: &UiScript) -> Vec<String> {
        s.eval("local t = Seen Seen = {} return t").unwrap()
    }

    /// `0x564db0` and `0x564b90` ask `0x5191c0` with kind 3, which tainted code never passes, in or
    /// out of combat: an addon's run is refused with `ADDON_ACTION_FORBIDDEN`, a `RunScript`
    /// line's with `MACRO_ACTION_FORBIDDEN`, and a missing macro asks nothing (`0x566e80`).
    #[test]
    fn a_tainted_macro_run_is_forbidden() {
        let s = UiScript::new().unwrap();
        s.run(LISTEN).unwrap();
        s.with_addon_owner("TaintTest", || {
            s.run("RunMacroText('/say a') RunMacro('Nope') StopMacro()")
        })
        .unwrap();
        assert_eq!(
            seen(&s),
            [
                "ADDON_ACTION_FORBIDDEN|TaintTest|RunMacroText()",
                "ADDON_ACTION_FORBIDDEN|TaintTest|StopMacro()",
            ]
        );
        s.run("RunScript(\"RunMacroText('/say b')\")").unwrap();
        assert_eq!(seen(&s), ["MACRO_ACTION_FORBIDDEN|RunMacroText()|nil"]);
        s.run("RunMacroText('/say c')").unwrap();
        assert_eq!(
            seen(&s),
            ["EXECUTE_CHAT_LINE|/say c|nil"],
            "secure code runs"
        );
    }

    /// `0x566df0`: a number or a numeric string is the 1-based id, truncated; any other string is
    /// the name, case blind.
    #[test]
    fn run_macro_takes_an_id_a_numeric_string_or_a_name() {
        let mut s = UiScript::new().unwrap();
        s.set_macros(crate::script::MacroState {
            account: vec![
                crate::script::MacroView {
                    name: "One".into(),
                    texture: None,
                    body: "/say one".into(),
                },
                crate::script::MacroView {
                    name: "Two".into(),
                    texture: None,
                    body: "/say two".into(),
                },
            ],
            character: Vec::new(),
        });
        s.run(LISTEN).unwrap();
        s.run("RunMacro(1) RunMacro('2') RunMacro(2.9) RunMacro('one') RunMacro(0) RunMacro('3')")
            .unwrap();
        assert_eq!(
            seen(&s),
            [
                "EXECUTE_CHAT_LINE|/say one|nil",
                "EXECUTE_CHAT_LINE|/say two|nil",
                "EXECUTE_CHAT_LINE|/say two|nil",
                "EXECUTE_CHAT_LINE|/say one|nil",
            ]
        );
        // The other macro verbs resolve their argument the same way.
        assert_eq!(
            s.eval::<String>("return select(3, GetMacroInfo('TWO'))")
                .unwrap(),
            "/say two"
        );
        s.run("DeleteMacro('one') RunMacro('1')").unwrap();
        assert_eq!(seen(&s), ["EXECUTE_CHAT_LINE|/say two|nil"]);
    }

    /// `0x525ad0` to `0x525b90`: inside one run, nested runs included, the enemy and friend
    /// cycles go once; the party cycle has no such check, and outside a macro each call goes.
    #[test]
    fn a_macro_cycles_the_nearest_target_once_per_run() {
        let mut s = UiScript::new().unwrap();
        s.run(
            "local f = CreateFrame('Frame')
             f:RegisterEvent('EXECUTE_CHAT_LINE')
             f:SetScript('OnEvent', function(_, _, line)
                 if line == 'nested' then RunMacroText('enemy') return end
                 if line == 'enemy' then TargetNearestEnemy() end
                 if line == 'friend' then TargetNearestFriend() end
                 if line == 'party' then TargetNearestPartyMember() end
             end)",
        )
        .unwrap();
        let nearest = |s: &mut UiScript| {
            s.take_script_calls()
                .into_iter()
                .filter(|c| matches!(c, ScriptCall::TargetNearest { .. }))
                .count()
        };
        s.run("RunMacroText('enemy\\nnested\\nfriend\\nparty\\nparty')")
            .unwrap();
        assert_eq!(nearest(&mut s), 3, "one enemy cycle, two party ones");
        s.run("RunMacroText('friend')").unwrap();
        assert_eq!(nearest(&mut s), 1, "a new run opens the bit again");
        s.run("TargetNearestEnemy() TargetNearestEnemy()").unwrap();
        assert_eq!(nearest(&mut s), 2, "outside a macro there is no limit");
    }
}
