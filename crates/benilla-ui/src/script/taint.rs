//! Taint: which code runs as the stock UI's and which as an addon's or a macro's, and the
//! protected-action gate it feeds.
//!
//! The reference's execution taint (`0xd4139c`) is the running owner of `lobject.h`'s owner tag
//! (`third_party/lua-src/BENILLA.md`): an addon's files run under its tag, a closure made under a
//! tag carries it, entering such a closure makes it the running one, and a call from the host
//! starts from the tag the host set. A tag names an addon by its place in
//! [`super::Model::addon_owners`]; `RunScript`'s macro taint and `forceinsecure`'s are two more
//! names there. What the reference also tags (every value written, so a read taints the reader)
//! is not carried: a value's taint is its object's owner.

use std::ffi::c_int;

use mlua::{Lua, MultiValue, Table, Value};

use super::ScriptValue;

unsafe extern "C" {
    fn lua_getgcowner() -> c_int;
    fn lua_getgcbaseowner() -> c_int;
    fn lua_setgcowner(owner: c_int);
    fn lua_setgcrunning(owner: c_int);
    fn lua_getobjowner(state: *mut mlua::ffi::lua_State, idx: c_int) -> c_int;
}

/// `RunScript`'s taint (`[0xac804c]`), an empty name no addon can hold.
pub(crate) const MACRO_TAINT: &str = "";
/// `forceinsecure`'s taint (`0x816f00`).
const FORCED_TAINT: &str = "*** TaintForced ***";

/// The running tag, 0 while the running code is secure.
pub(crate) fn running() -> u8 {
    // SAFETY: a plain load from the thread's owner cell.
    unsafe { lua_getgcowner() as u8 }
}

/// Make `tag` the running one, as the reference's stores to its taint global do.
pub(crate) fn set_running(tag: u8) {
    // SAFETY: a plain store to the thread's owner cell.
    unsafe { lua_setgcrunning(tag.into()) };
}

/// Run `f` as a dispatch under `tag` from the host or from a binding: running and base both, so a
/// call that enters Lua from outside starts there too, and both restored after.
pub(crate) fn run_as<R>(tag: u8, f: impl FnOnce() -> R) -> R {
    // SAFETY: plain loads and stores to the thread's owner cells.
    let (run, base) = unsafe { (lua_getgcowner(), lua_getgcbaseowner()) };
    unsafe { lua_setgcowner(tag.into()) };
    let out = f();
    unsafe {
        lua_setgcowner(base);
        lua_setgcrunning(run);
    }
    out
}

/// The tag for owner `name`, allotting one past the last on first use; 255 is shared by every
/// owner past the 254th.
pub(crate) fn tag_of(model: &mut super::Model, name: &str) -> u8 {
    let owners = &mut model.addon_owners;
    let at = owners.iter().position(|n| n.eq_ignore_ascii_case(name));
    let at = at.unwrap_or_else(|| {
        owners.push(name.to_string());
        owners.len() - 1
    });
    (at + 1).min(255) as u8
}

/// The name tag `tag` stands for, `None` for 0.
fn name_of(model: &super::Model, tag: u8) -> Option<String> {
    let at = usize::from(tag).checked_sub(1)?;
    let owners = &model.addon_owners;
    owners.get(at).or_else(|| owners.last()).cloned()
}

/// A collectable value's owner tag, 0 for none or a plain value.
fn owner_of(lua: &Lua, value: Value) -> mlua::Result<u8> {
    if !matches!(
        value,
        Value::Function(_) | Value::Table(_) | Value::UserData(_) | Value::Thread(_)
    ) {
        return Ok(0);
    }
    // SAFETY: the value is pushed by `exec_raw`; the callback reads its header and pushes one int,
    // which comes back after the value.
    let (_, tag): (Value, i64) = unsafe {
        lua.exec_raw(value, |state| {
            let tag = lua_getobjowner(state, -1);
            mlua::ffi::lua_pushinteger(state, tag as mlua::ffi::lua_Integer);
        })?
    };
    Ok(tag as u8)
}

/// `0x488540`: region `id`'s protected verbs are open when it is not protected (`0x489bb0`), the
/// running code is secure, or protected actions are allowed (`[+0x124c]`).
pub(crate) fn allowed(lua: &Lua, id: u32) -> bool {
    if running() == 0 {
        return true;
    }
    let model = lua
        .app_data_ref::<super::ModelCell>()
        .expect("model app_data");
    model.protected_actions_allowed || !model.protection_cache.borrow_mut().contains(&model, id)
}

/// A gated verb's prologue: refused, the game UI's blocked-action callback runs (`0x513640`) and the
/// verb does nothing.
pub(crate) fn gate(lua: &Lua, this: &Table) -> mlua::Result<bool> {
    if running() == 0 {
        return Ok(true);
    }
    if allowed(lua, super::object::decode_id(this)?) {
        return Ok(true);
    }
    blocked(lua, this);
    Ok(false)
}

/// [`gate`] over a method's argument list, whose first value is the receiver.
pub(crate) fn gate_args(lua: &Lua, args: &MultiValue) -> mlua::Result<bool> {
    match args.front() {
        Some(Value::Table(this)) if running() != 0 => gate(lua, this),
        _ => Ok(true),
    }
}

/// Run a handler the reference runs with the hardware-event flag up: a binding's command
/// (`0x5631b2` to `0x563423`), `OnEnterPressed` (`0x967a26` to `0x967a3c`), and a mouse button's
/// click or double click (`0x96fb10` to `0x96fb2a`, `0x96fbf5` to `0x96fc63`). Each writer stores
/// a constant, so the flag is down after the innermost handler, under an outer one too.
pub(crate) fn with_hardware_event<R>(lua: &Lua, f: impl FnOnce() -> R) -> R {
    super::model_mut_of(lua).hardware_event = true;
    let out = f();
    super::model_mut_of(lua).hardware_event = false;
    out
}

/// The check of `SetCurrentTitle` (`0x522e96`), `UninviteUnit` (`0x51a7cf`), `CancelLogout`
/// (`0x51ac90`), `ReloadUI` (`0x5222e0`) and `/console reloadUI` (`0x51d960`): secure code passes,
/// tainted code only inside a hardware event, else the blocked feedback (`0x513530`, type 1).
pub(crate) fn hardware_event_allows(lua: &Lua) -> bool {
    if running() == 0 {
        return true;
    }
    let allowed = super::model_mut_of(lua).hardware_event;
    if !allowed {
        feedback(lua, None, Refusal::Blocked);
    }
    allowed
}

/// A secure pass of a kind 0 protected action, the movement verbs', takes the hardware event
/// (`0x519241`).
pub(crate) fn consume_hardware_event(lua: &Lua) {
    if running() == 0 {
        super::model_mut_of(lua).hardware_event = false;
    }
}

/// `0x513530` with a blocked frame verb: once per nesting, `MACRO_ACTION_BLOCKED` with the calling
/// function under the macro taint, else `ADDON_ACTION_BLOCKED` with the taint and the function.
pub(crate) fn blocked(lua: &Lua, this: &Table) {
    feedback(lua, Some(this), Refusal::Lockdown);
}

/// `0x5191c0` for the kinds tainted code may never run (0 to 5, `0x10`, `0x11`: among them the
/// macro runner and `StopMacro`): secure code passes, tainted code is refused with the forbidden
/// feedback (`0x513530`, type 0) and the verb does nothing.
pub(crate) fn secure_only(lua: &Lua) -> bool {
    if running() == 0 {
        return true;
    }
    feedback(lua, None, Refusal::Forbidden);
    false
}

/// `0x5191c0` for the kinds tainted code may run only while protected actions are allowed
/// (`0xb` to `0xe`, `0x16`: the raid groups, the macro editors, the binding tables, the action bar
/// and the equip verbs): secure code always passes, tainted code passes unless protected actions
/// are barred (`[+0x124c]` clear), where the blocked feedback (`0x513530`, type 2) fires and the
/// verb does nothing.
pub(crate) fn lockdown_allows(lua: &Lua) -> bool {
    if running() == 0 {
        return true;
    }
    let allowed = lua
        .app_data_ref::<super::ModelCell>()
        .expect("model app_data")
        .protected_actions_allowed;
    if !allowed {
        feedback(lua, None, Refusal::Lockdown);
    }
    allowed
}

/// One taint event kind (`0x518920`): 1=Global, 2=Execution, 3=Blocked, 4=BlockedInCombat. Only
/// 3 and 4 are raised: 1 and 2 come from per-value taint, which benilla does not carry (#1228).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaintLogKind {
    Global,
    Execution,
    Blocked,
    BlockedInCombat,
}

/// One taint log entry for `Logs\taint.log` (`0x518920`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaintLogEvent {
    pub kind: TaintLogKind,
    pub target: String,
    pub taint: String,
    pub stack: Vec<String>,
}

/// Capture Lua call stack contexts for `Logs\taint.log` (`0x518920`).
fn capture_stack(lua: &Lua, head: &str) -> Vec<String> {
    let mut stack = vec![head.to_owned()];
    for level in 1..16 {
        let frame = lua.inspect_stack(level, |d| {
            let src = d.source();
            let what = src.short_src.map(|s| s.into_owned()).unwrap_or_default();
            let line = d.current_line().unwrap_or(0);
            let name = d.names().name.map(|s| format!("{s}()")).unwrap_or_default();
            if what.is_empty() && name.is_empty() {
                String::new()
            } else if line > 0 && !name.is_empty() {
                format!("{what}:{line} {name}")
            } else if line > 0 {
                format!("{what}:{line}")
            } else if !name.is_empty() {
                name
            } else {
                what
            }
        });
        match frame {
            Some(s) if !s.is_empty() => stack.push(s),
            Some(_) => {}
            None => break,
        }
    }
    stack
}

/// `0x513530`'s type argument.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// 0: the `_FORBIDDEN` pair.
    Forbidden,
    /// 1, no hardware event: the `_BLOCKED` pair.
    Blocked,
    /// 2, protected actions barred: the `_BLOCKED` pair, logged as blocked in combat.
    Lockdown,
}

/// The feedback for the running function, `this` its receiver when it is a method.
fn feedback(lua: &Lua, this: Option<&Table>, refusal: Refusal) {
    let forbidden = refusal == Refusal::Forbidden;
    let tag = running();
    let (taint, in_combat, log_on) = {
        let mut model = super::model_mut_of(lua);
        if model.blocked_feedback_showing {
            return;
        }
        model.blocked_feedback_showing = true;
        (
            name_of(&model, tag).unwrap_or_default(),
            !model.protected_actions_allowed,
            model.taint_log_on,
        )
    };
    let function = format!("{}()", current_function(lua, this));
    if log_on {
        let log_taint = if taint.is_empty() {
            "UNKNOWN".to_owned()
        } else {
            taint.clone()
        };
        let stack = capture_stack(lua, &function);
        super::model_mut_of(lua).taint_log.push(TaintLogEvent {
            kind: if in_combat && refusal == Refusal::Lockdown {
                TaintLogKind::BlockedInCombat
            } else {
                TaintLogKind::Blocked
            },
            target: function.clone(),
            taint: log_taint,
            stack,
        });
    }
    if taint == MACRO_TAINT {
        let event = match forbidden {
            true => "MACRO_ACTION_FORBIDDEN",
            false => "MACRO_ACTION_BLOCKED",
        };
        super::event::fire_global(lua, event, &[ScriptValue::Str(function)]);
    } else {
        let event = match forbidden {
            true => "ADDON_ACTION_FORBIDDEN",
            false => "ADDON_ACTION_BLOCKED",
        };
        super::event::fire_global(
            lua,
            event,
            &[ScriptValue::Str(taint), ScriptValue::Str(function)],
        );
    }
    super::model_mut_of(lua).blocked_feedback_showing = false;
}

/// `0x817ee0`: the running function's name as its caller spelled it, `Object:name` for a method
/// call, `UNKNOWN` when the caller gave none.
fn current_function(lua: &Lua, this: Option<&Table>) -> String {
    let named = lua.inspect_stack(0, |d| {
        let n = d.names();
        (
            n.name.map(|s| s.into_owned()),
            n.name_what.is_some_and(|w| w == "method"),
        )
    });
    match (named, this) {
        (Some((Some(name), true)), Some(this)) => {
            let object = this
                .get::<mlua::Function>("GetName")
                .and_then(|f| f.call::<Option<String>>(this.clone()))
                .ok()
                .flatten()
                .unwrap_or_else(|| "<unnamed>".to_string());
            format!("{object}:{name}")
        }
        (Some((Some(name), _)), _) => name,
        _ => "UNKNOWN".to_string(),
    }
}

/// Install the taint family on the base table: `issecure`, `issecurevariable`, `forceinsecure`,
/// and the get and set `securecall`'s and the hook wrappers' Lua halves use.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // issecure() (`0x816da0`): 1 while the running code is secure, else nil.
    g.set(
        "issecure",
        lua.create_function(|_, ()| Ok((running() == 0).then_some(1i64)))?,
    )?;
    // issecurevariable([table,] "name") (`0x816de0`): 1 for a secure value, else nil and its taint.
    g.set(
        "issecurevariable",
        lua.create_function(|lua, args: MultiValue| {
            let mut it = args.into_iter();
            let first = it.next().unwrap_or(Value::Nil);
            let (t, name) = match first {
                Value::Table(t) => (t, it.next().unwrap_or(Value::Nil)),
                other => (lua.globals(), other),
            };
            if !matches!(
                name,
                Value::String(_) | Value::Integer(_) | Value::Number(_)
            ) {
                return Err(mlua::Error::runtime(
                    "Usage: issecurevariable([table,] \"variable\")",
                ));
            }
            let key = lua.coerce_string(name)?;
            let value: Value = t.get(key)?;
            let tag = owner_of(lua, value)?;
            if tag == 0 {
                return Ok((Some(1i64), None));
            }
            let model = lua
                .app_data_ref::<super::ModelCell>()
                .expect("model app_data");
            Ok((None, name_of(&model, tag)))
        })?,
    )?;
    // forceinsecure() (`0x816f00`): secure code becomes tainted with the forced taint.
    g.set(
        "forceinsecure",
        lua.create_function(|lua, ()| {
            if running() == 0 {
                let tag = tag_of(&mut super::model_mut_of(lua), FORCED_TAINT);
                set_running(tag);
            }
            Ok(())
        })?,
    )?;
    Ok(())
}

/// The running tag as a Lua value and its store, for the Lua halves of `securecall` and the hook
/// wrappers, which save the caller's taint around a call and put it back.
pub(super) fn accessors(lua: &Lua) -> mlua::Result<(mlua::Function, mlua::Function)> {
    let get = lua.create_function(|_, ()| Ok(i64::from(running())))?;
    let set = lua.create_function(|_, tag: i64| {
        set_running(tag.clamp(0, 255) as u8);
        Ok(())
    })?;
    Ok((get, set))
}

/// `RunScript`'s execute (`0x510b30`): `f` runs under the macro taint.
pub(crate) fn as_macro<R>(lua: &Lua, f: impl FnOnce() -> R) -> R {
    let tag = tag_of(&mut super::model_mut_of(lua), MACRO_TAINT);
    run_as(tag, f)
}

/// The taint a handler was set under, which its dispatch runs with (`0x81a2c0`).
pub(crate) fn script_taint(lua: &Lua, id: u32, kind: &str) -> u8 {
    let model = lua
        .app_data_ref::<super::ModelCell>()
        .expect("model app_data");
    if model.script_taint.is_empty() {
        return 0;
    }
    model.script_taint.get(&id).map_or(0, |kinds| {
        kinds
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(kind))
            .map_or(0, |&(_, tag)| tag)
    })
}

/// Record `tag` as the taint frame `id`'s `kind` handler was set under (`0x49ec80`).
pub(crate) fn note_script_taint(lua: &Lua, id: u32, kind: &'static str, tag: u8) {
    let mut model = super::model_mut_of(lua);
    if tag == 0 && model.script_taint.is_empty() {
        return;
    }
    let kinds = model.script_taint.entry(id).or_default();
    kinds.retain(|(k, _)| *k != kind);
    if tag != 0 {
        kinds.push((kind, tag));
    }
    if kinds.is_empty() {
        model.script_taint.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use crate::script::UiScript;

    /// A protected header, a plain frame and a listener logging the blocked events, in combat.
    fn script() -> UiScript {
        let mut s = UiScript::new().unwrap();
        let doc = crate::framexml::parse(
            r#"<Ui><Frame name="ProtectedTemplate" virtual="true" protected="true"/></Ui>"#,
        )
        .unwrap();
        let report = crate::loader::load(&s, &doc, &|_| None);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.run(
            r#"
            Header = CreateFrame("Frame", "Header", nil, "ProtectedTemplate")
            Header:SetPoint("CENTER", 0, 0)
            Plain = CreateFrame("Frame", "Plain")
            Plain:SetPoint("CENTER", 0, 0)
            Blocked = {}
            local log = CreateFrame("Frame")
            log:RegisterEvent("ADDON_ACTION_BLOCKED")
            log:RegisterEvent("MACRO_ACTION_BLOCKED")
            log:SetScript("OnEvent", function(self, event, a, b)
                Blocked[#Blocked + 1] = event .. "|" .. tostring(a) .. "|" .. tostring(b)
            end)
            "#,
        )
        .unwrap();
        s.set_regen_enabled(false);
        s
    }

    fn blocked(s: &UiScript) -> Vec<String> {
        s.eval::<Vec<String>>("return Blocked").unwrap()
    }

    fn point_x(s: &UiScript, frame: &str) -> f64 {
        s.eval::<f64>(&format!("return select(4, {frame}:GetPoint())"))
            .unwrap()
    }

    #[test]
    fn a_tainted_move_or_show_of_a_protected_frame_in_combat_is_refused_and_reported() {
        let s = script();
        s.with_addon_owner("TaintTest", || {
            s.run(r#"Header:SetPoint("CENTER", 5, 0) Header:Hide()"#)
        })
        .unwrap();
        assert_eq!(point_x(&s, "Header"), 0.0);
        assert!(s.eval::<bool>("return Header:IsShown() == 1").unwrap());
        assert_eq!(
            blocked(&s),
            [
                "ADDON_ACTION_BLOCKED|TaintTest|Header:SetPoint()",
                "ADDON_ACTION_BLOCKED|TaintTest|Header:Hide()",
            ]
        );
        assert_eq!(s.eval::<i64>("return InCombatLockdown()").unwrap(), 1);
    }

    #[test]
    fn stock_code_and_code_out_of_combat_go_through() {
        let mut s = script();
        s.run(r#"Header:SetPoint("CENTER", 5, 0) Header:Hide() Header:Show()"#)
            .unwrap();
        assert_eq!(point_x(&s, "Header"), 5.0);
        s.set_regen_enabled(true);
        s.with_addon_owner("TaintTest", || {
            s.run(r#"Header:SetPoint("CENTER", 7, 0) Header:Hide()"#)
        })
        .unwrap();
        assert_eq!(point_x(&s, "Header"), 7.0);
        assert!(s.eval::<bool>("return Header:IsShown() == nil").unwrap());
        assert!(blocked(&s).is_empty());
    }

    #[test]
    fn an_unprotected_frame_is_never_gated() {
        let s = script();
        s.with_addon_owner("TaintTest", || {
            s.run(r#"Plain:SetPoint("CENTER", 3, 0) Plain:Hide() Plain:SetFrameStrata("HIGH")"#)
        })
        .unwrap();
        assert_eq!(point_x(&s, "Plain"), 3.0);
        assert!(blocked(&s).is_empty());
    }

    #[test]
    fn issecure_answers_from_the_running_code() {
        let s = script();
        assert_eq!(s.eval::<Option<i64>>("return issecure()").unwrap(), Some(1));
        s.with_addon_owner("TaintTest", || {
            s.run("AddonSecure = issecure() function AddonFunc() return 1 end")
        })
        .unwrap();
        assert_eq!(s.eval::<Option<i64>>("return AddonSecure").unwrap(), None);
        // A function an addon made is that addon's; a stock one is secure.
        let (secure, taint): (Option<i64>, Option<String>) =
            s.eval("return issecurevariable('AddonFunc')").unwrap();
        assert_eq!((secure, taint.as_deref()), (None, Some("TaintTest")));
        let (secure, taint): (Option<i64>, Option<String>) =
            s.eval("return issecurevariable('CreateFrame')").unwrap();
        assert_eq!((secure, taint), (Some(1), None));
        // forceinsecure taints secure code.
        let forced: (Option<i64>, Option<i64>) = s
            .eval("local a = issecure() forceinsecure() return a, issecure()")
            .unwrap();
        assert_eq!(forced, (Some(1), None));
    }

    #[test]
    fn calling_tainted_code_taints_the_caller_but_securecall_and_hooks_put_it_back() {
        let s = script();
        s.with_addon_owner("TaintTest", || {
            s.run("function AddonFunc() end function AddonHook() end")
        })
        .unwrap();
        let spread: Option<i64> = s.eval("AddonFunc() return issecure()").unwrap();
        assert_eq!(spread, None);
        let kept: Option<i64> = s
            .eval("securecall(AddonFunc) securecall('AddonFunc') return issecure()")
            .unwrap();
        assert_eq!(kept, Some(1));
        s.run("function StockFunc() end").unwrap();
        s.with_addon_owner("TaintTest", || {
            s.run("hooksecurefunc('StockFunc', AddonHook)")
        })
        .unwrap();
        let hooked: Option<i64> = s.eval("StockFunc() return issecure()").unwrap();
        assert_eq!(hooked, Some(1));
        // A stock handler an addon hooked still moves the protected frame.
        s.run(r#"Plain:SetScript("OnShow", function() Header:SetPoint("CENTER", 9, 0) end)"#)
            .unwrap();
        s.with_addon_owner("TaintTest", || {
            s.run(r#"Plain:HookScript("OnShow", AddonHook)"#)
        })
        .unwrap();
        s.run("Plain:Hide() Plain:Show()").unwrap();
        assert_eq!(point_x(&s, "Header"), 9.0);
        assert!(blocked(&s).is_empty());
    }

    #[test]
    fn a_handler_runs_under_the_taint_it_was_set_with() {
        let s = script();
        s.run(r#"function StockOnShow() Header:SetPoint("CENTER", 4, 0) end"#)
            .unwrap();
        // A stock handler an addon sets runs tainted, whoever shows the frame.
        s.with_addon_owner("TaintTest", || {
            s.run(r#"Plain:SetScript("OnShow", StockOnShow) Plain:Hide()"#)
        })
        .unwrap();
        s.run("Plain:Show()").unwrap();
        assert_eq!(point_x(&s, "Header"), 0.0);
        assert_eq!(
            blocked(&s),
            ["ADDON_ACTION_BLOCKED|TaintTest|Header:SetPoint()"]
        );
        // One stock code set runs secure, even when an addon shows the frame.
        s.run(r#"Plain:SetScript("OnShow", StockOnShow) Plain:Hide()"#)
            .unwrap();
        s.with_addon_owner("TaintTest", || s.run("Plain:Show()"))
            .unwrap();
        assert_eq!(point_x(&s, "Header"), 4.0);
    }

    /// Warden's executor runs secure, even under an addon's taint, and an error never raises.
    #[test]
    fn the_warden_executor_runs_secure_and_reports_without_raising() {
        let mut s = script();
        s.with_addon_owner("TaintTest", || {
            s.execute_secure("WardenSecure = issecure() forceinsecure() WardenForced = issecure()")
        });
        let ran: (Option<i64>, Option<i64>) = s.eval("return WardenSecure, WardenForced").unwrap();
        assert_eq!(ran, (Some(1), None));
        s.execute_secure("this is not lua");
        let errs = s.take_errors();
        assert!(
            errs.iter().any(|e| e.contains("[string \"?\"]:1:")),
            "{errs:?}"
        );
    }

    #[test]
    fn run_script_is_macro_tainted_and_a_nested_refusal_is_silent() {
        let s = script();
        s.run(r#"RunScript("Header:SetFrameLevel(9)")"#).unwrap();
        assert_eq!(
            blocked(&s),
            ["MACRO_ACTION_BLOCKED|Header:SetFrameLevel()|nil"]
        );
        assert_ne!(s.eval::<i64>("return Header:GetFrameLevel()").unwrap(), 9);
        // A listener whose own call is refused does not hear of it again.
        s.with_addon_owner("TaintTest", || {
            s.run(
                r#"
                local again = CreateFrame("Frame")
                again:RegisterEvent("ADDON_ACTION_BLOCKED")
                again:SetScript("OnEvent", function() Header:Raise() end)
                Header:SetScale(2)
                "#,
            )
        })
        .unwrap();
        assert_eq!(
            blocked(&s),
            [
                "MACRO_ACTION_BLOCKED|Header:SetFrameLevel()|nil",
                "ADDON_ACTION_BLOCKED|TaintTest|Header:SetScale()",
            ]
        );
    }

    /// With `taintLog` off a refusal queues nothing for the log; on, it queues the in-combat kind
    /// with the refused function and the addon's name (`0x518920`).
    #[test]
    fn a_refusal_is_queued_for_the_taint_log_only_while_it_is_on() {
        let mut s = script();
        s.with_addon_owner("TaintTest", || s.run("Header:SetScale(2)"))
            .unwrap();
        assert!(s.take_taint_log_events().is_empty());

        s.set_taint_log(true);
        s.with_addon_owner("TaintTest", || s.run("Header:SetScale(3)"))
            .unwrap();
        let events = s.take_taint_log_events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].kind, super::TaintLogKind::BlockedInCombat);
        assert_eq!(events[0].taint, "TaintTest");
        assert_eq!(events[0].target, "Header:SetScale()");
        assert_eq!(
            events[0].stack.first().map(String::as_str),
            Some("Header:SetScale()")
        );
    }

    #[test]
    fn attribute_changes_follow_the_gate_or_a_secure_allowance() {
        let s = script();
        s.with_addon_owner("TaintTest", || {
            s.run(r#"CanChange = Header:CanChangeAttribute() Header:SetAttribute("x", 1)"#)
        })
        .unwrap();
        assert_eq!(s.eval::<Option<i64>>("return CanChange").unwrap(), None);
        assert_eq!(
            s.eval::<Option<i64>>("return Header:GetAttribute('x')")
                .unwrap(),
            None
        );
        s.run("Header:AllowAttributeChanges()").unwrap();
        s.with_addon_owner("TaintTest", || s.run(r#"Header:SetAttribute("x", 2)"#))
            .unwrap();
        assert_eq!(
            s.eval::<Option<i64>>("return Header:GetAttribute('x')")
                .unwrap(),
            Some(2)
        );
    }
    /// The world frame's unit lookup on its mouse focus (`0x4fa147`-`0x4fa21d`): only an
    /// explicitly protected focus is asked (`0x4fa151`), with the running macro or binding's
    /// button (`[0xbeaf48]`, `0x4fa1d2`), and the answer counts as a string (`0x4fa1f5`) from a run
    /// that stayed secure (`0x4fa201`) naming a unit token (`0x4fa211`).
    #[test]
    fn the_mouse_focus_names_its_unit_only_from_a_secure_lookup() {
        const ME: u64 = 0x10;
        let mut s = script();
        s.set_screen_size(800.0, 600.0);
        s.set_unit_guids(&crate::script::UnitGuids {
            player: ME,
            ..Default::default()
        });
        s.run(
            r#"
            Asked = {}
            function SecureButton_GetModifiedUnit(self, button)
                Asked[#Asked + 1] = self:GetName() .. "|" .. tostring(button)
                return Answer
            end
            Header:SetWidth(100) Header:SetHeight(100) Header:EnableMouse(true)
            Plain:ClearAllPoints() Plain:SetPoint("TOPLEFT", 0, 0)
            Plain:SetWidth(100) Plain:SetHeight(100) Plain:EnableMouse(true)
            "#,
        )
        .unwrap();
        s.resolve();
        let asked = |s: &UiScript| s.eval::<Vec<String>>("return Asked").unwrap();

        // An unprotected focus is never asked.
        s.mouse_move(50.0, 550.0);
        assert_eq!(
            s.eval::<String>("return GetMouseFocus():GetName()")
                .unwrap(),
            "Plain"
        );
        s.run(r#"Answer = "player""#).unwrap();
        assert_eq!(s.mouse_focus_unit(), None);
        assert!(asked(&s).is_empty());

        // The protected focus is, and its token resolves.
        s.mouse_move(400.0, 300.0);
        assert_eq!(
            s.eval::<String>("return GetMouseFocus():GetName()")
                .unwrap(),
            "Header"
        );
        assert_eq!(s.mouse_focus_unit(), Some(Some(ME)));
        assert_eq!(asked(&s), ["Header|nil"]);
        // A token naming nobody is still a hit; no string, or no unit token, is none.
        s.run(r#"Answer = "target""#).unwrap();
        assert_eq!(s.mouse_focus_unit(), Some(None));
        s.run("Answer = nil").unwrap();
        assert_eq!(s.mouse_focus_unit(), None);
        s.run(r#"Answer = "no such unit""#).unwrap();
        assert_eq!(s.mouse_focus_unit(), None);

        // A lookup an addon replaced runs tainted, and its answer is dropped.
        s.with_addon_owner("TaintTest", || {
            s.run(r#"function SecureButton_GetModifiedUnit() return "player" end"#)
        })
        .unwrap();
        assert_eq!(s.mouse_focus_unit(), None);
        assert_eq!(s.eval::<Option<i64>>("return issecure()").unwrap(), Some(1));
    }
}
