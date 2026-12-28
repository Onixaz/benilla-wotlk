//! The in-game AddOn API, the `engine` addon globals of the reference `_G`
//! (`reference/3.3.5a-globals.tsv`), over a registry the host fills at discovery. A verb that names
//! an addon takes a 1-based index or a name. `reason` is a token the stock UI splices into
//! `getglobal("ADDON_"..reason)` (`UIParent.lua:642`), so its spelling is the contract. Verdicts
//! come from [`super::addon_gate`], the reference's load gate (`0x5f7e90`).

use std::path::PathBuf;

use mlua::{Lua, MultiValue, Value};

use super::addon_gate::{can_load, GateRow, Verdict};
use super::binding_abi::flag;
use super::Model;
use crate::status::Status;

/// Reads a chain-sourced addon's file by its path inside the patch chain.
pub type AddonChainReader = Box<dyn Fn(&str) -> Option<Vec<u8>>>;

/// [`AddonChainReader`], shared so a load can call it without holding the model.
pub(crate) type SharedChainReader = std::rc::Rc<dyn Fn(&str) -> Option<Vec<u8>>>;

/// One addon as the AddOn API sees it, filled by the host at discovery.
#[derive(Clone, Debug, Default)]
pub struct AddOnInfo {
    /// The folder name: `GetAddOnInfo`'s first return and `ADDON_LOADED`'s `arg1`.
    pub name: String,
    /// `## Title`; `None` when absent, which the reference returns as nil.
    pub title: Option<String>,
    pub notes: Option<String>,
    pub url: Option<String>,
    /// `## Secure: 1`, which Blizzard's own addons carry; drives the `security` token.
    pub secure: bool,
    pub load_on_demand: bool,
    /// `## Dependencies` / `## RequiredDeps`.
    pub dependencies: Vec<String>,
    /// Every `## Key: Value` in manifest order, for `GetAddOnMetadata`.
    pub directives: Vec<(String, String)>,
    /// The `.toc`'s file list in order: what `LoadAddOn` runs.
    pub files: Vec<String>,
    /// `## SavedVariables`: globals restored from and written to the account-wide file.
    pub saved_variables: Vec<String>,
    /// `## SavedVariablesPerCharacter`, loaded after the account file so its values win.
    pub saved_variables_per_character: Vec<String>,
    /// Enable state from `AddOns.txt`; an addon never disabled is enabled.
    pub enabled: bool,
    /// The last-saved `enabled`, which `ResetDisabledAddOns` reverts to; set by `register_addons`.
    pub saved_enabled: bool,
    pub loaded: bool,
    /// `## Interface`'s leading integer, 0 when absent: what the version gate compares.
    pub interface: u32,
    /// Left out of the Lua index: `[rec+0x29]`, set by the reference for a `SMSG_ADDON_INFO` status
    /// of 2 and otherwise only zeroed, so an addon the reply skips stays visible. A retail server
    /// answers 2 for all twelve `Blizzard_*` addons.
    pub hidden: bool,
    /// Banned, the record's status 2 once the server has replied (`0x5f79a0`): it does not load,
    /// its security token is `BANNED` and it shows no URL.
    pub banned: bool,
    /// The files live in the patch chain, not the AddOns folder: Blizzard's twelve LoadOnDemand
    /// addons, read at `Interface/AddOns/<Name>/<file>` and loaded as a player's addon is.
    pub chain: bool,
}

/// Each verb's `Usage:` string as the reference's `.data` holds it; an error handler prints it.
const USAGE_INFO: &str = "Usage: GetAddOnInfo(index or \"name\")";
const USAGE_METADATA: &str = "Usage: GetAddOnMetadata(index or \"name\", \"variable\")";
const USAGE_DEPENDENCIES: &str = "Usage: GetAddOnDependencies(index or \"name\")";
const USAGE_ENABLE: &str = "Usage: EnableAddOn(index or \"name\")";
const USAGE_DISABLE: &str = "Usage: DisableAddOn(index or \"name\")";
const USAGE_LOAD_ON_DEMAND: &str = "Usage: IsAddOnLoadOnDemand(index or \"name\")";
const USAGE_LOADED: &str = "Usage: IsAddOnLoaded(index or \"name\")";
const USAGE_LOAD: &str = "Usage: LoadAddOn(index or \"name\")";

unsafe extern "C" {
    fn lua_setgcowner(owner: std::ffi::c_int);
    fn lua_gcupdatesizes(
        state: *mut mlua::ffi::lua_State,
        usage: *mut usize,
        count: std::ffi::c_int,
    );
}

/// The tags `lobject.h`'s owner byte holds, 0 being nobody's.
const GC_OWNERS: usize = 256;

/// Run `f` with new Lua objects tagged for insecure addon `i`; a secure one runs untagged, as a
/// signed addon carries no taint.
fn owned<R>(lua: &Lua, i: usize, f: impl FnOnce() -> R) -> R {
    let (name, secure) = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        (model.addons[i].name.clone(), model.addons[i].secure)
    };
    if secure {
        return f();
    }
    with_owner(lua, &name, f)
}

/// Run `f` with new Lua objects tagged for addon `name`.
fn with_owner<R>(lua: &Lua, name: &str, f: impl FnOnce() -> R) -> R {
    let (tag, outer) = {
        let mut model = crate::script::model_mut_of(lua);
        let tag = super::taint::tag_of(&mut model, name);
        (tag, std::mem::replace(&mut model.addon_owner, tag))
    };
    // SAFETY: a plain store to the thread's owner cells.
    unsafe { lua_setgcowner(tag.into()) };
    let out = f();
    crate::script::model_mut_of(lua).addon_owner = outer;
    // SAFETY: as above.
    unsafe { lua_setgcowner(outer.into()) };
    out
}

/// The `index or "name"` argument, read by the prologue all eight in-game verbs share
/// (`GetAddOnInfo`, `GetAddOnMetadata`, `GetAddOnDependencies`, `EnableAddOn`, `DisableAddOn`,
/// `IsAddOnLoadOnDemand`, `IsAddOnLoaded`, `LoadAddOn`). A numeric string is an index. An index out
/// of range, or a non-string, raises through `luaL_error`, which does not return; a name passes
/// unchecked, and each verb answers a miss its own way.
enum AddonKey {
    /// A bounds-checked 0-based position in the registry.
    Index(usize),
    Name(String),
}

/// The prologue; `usage` is the verb's own `.data` string.
fn addon_key(lua: &Lua, model: &Model, key: &Value, usage: &'static str) -> mlua::Result<AddonKey> {
    // `coerce_number` is `lua_isnumber`, numeric strings included.
    if let Some(n) = lua.coerce_number(key.clone())? {
        // `_ftol` truncates; minus one, compared unsigned, so 0 raises like count + 1.
        let index0 = (n as i64 as i32).wrapping_sub(1) as u32 as usize;
        // An index into the sorted, filtered name array, not the registry (the reference reads
        // the array's base plus `4*idx`); the message is the reference's.
        return match model.addon_index.get(index0) {
            Some(&row) => Ok(AddonKey::Index(row)),
            None => Err(mlua::Error::RuntimeError(format!(
                "AddOn index must be in the range of 1 to {}",
                model.addon_index.len()
            ))),
        };
    }
    // `lua_isstring`, `lua_tostring`; lossy, as a Lua string is bytes.
    match key {
        Value::String(s) => Ok(AddonKey::Name(s.to_string_lossy())),
        _ => Err(mlua::Error::RuntimeError(usage.into())),
    }
}

/// Rebuild the Lua index array as the addon-info reply's handler does in its tail, the array's only
/// builder: hidden records dropped, the rest sorted case-insensitively by `## Title`, else folder
/// name. Empty until the server replies. The reference's `qsort` is unstable, which a stable sort
/// refines.
fn rebuild_index(model: &mut Model) {
    let Some(hidden) = model.addon_info_hidden.as_ref() else {
        model.addon_index = Vec::new(); // no reply yet, as in the reference
        return;
    };
    let hidden: std::collections::HashSet<&str> = hidden.iter().map(String::as_str).collect();
    for a in &mut model.addons {
        a.hidden = hidden.contains(a.name.to_ascii_lowercase().as_str());
    }
    let mut index: Vec<usize> = (0..model.addons.len())
        .filter(|&i| !model.addons[i].hidden)
        .collect();
    index.sort_by_key(|&i| {
        let a = &model.addons[i];
        a.title.as_deref().unwrap_or(&a.name).to_ascii_lowercase()
    });
    model.addon_index = index;
}

/// A name's registry row, case-insensitive: a `.toc` may spell a name any way.
fn by_name(model: &Model, name: &str) -> Option<usize> {
    model
        .addons
        .iter()
        .position(|a| a.name.eq_ignore_ascii_case(name))
}

/// A key's registry row, for the verbs that answer an unknown name rather than raise.
fn row_of(model: &Model, key: &AddonKey) -> Option<usize> {
    match key {
        AddonKey::Index(i) => Some(*i),
        AddonKey::Name(n) => by_name(model, n),
    }
}

/// The enable setter, the one write every enable verb makes, for the current character's row: the
/// registry bit the gate reads, and the character's enable hash, which the setter dirties only when
/// the row changes or is new.
fn set_enabled(model: &mut Model, i: usize, on: bool) {
    model.addons[i].enabled = on;
    let name = model.addons[i].name.clone();
    model.addon_enable.set(&name, on);
}

/// The registry as [`super::addon_gate`] rows, the one input every verb's verdict reads.
fn gate_rows(model: &Model) -> Vec<GateRow<'_>> {
    model
        .addons
        .iter()
        .map(|a| GateRow {
            name: &a.name,
            enabled: a.enabled,
            banned: a.banned,
            interface: a.interface,
            load_on_demand: a.load_on_demand,
            loaded: a.loaded,
            dependencies: a.dependencies.iter().map(String::as_str).collect(),
        })
        .collect()
}

/// `checkAddonVersion`, read per query as `IsAddonVersionCheckEnabled` does; unset, it is the
/// registered default `"1"`, check on.
fn version_check(model: &Model) -> bool {
    model
        .cvars
        .get("checkaddonversion")
        .is_none_or(|s| s.value != "0")
}

/// [`can_load`] in the in-game flavour, the demand arm skipped (`0x51138b`, `0x528a6d` push 1). A
/// loaded addon is loadable before the gate runs, as in the reference, so disabling it mid-session
/// does not mark it unloadable.
fn verdict(model: &Model, i: usize) -> Verdict {
    if model.addons[i].loaded {
        return Verdict::Loadable;
    }
    can_load(&gate_rows(model), i, false, version_check(model))
}

/// The security token (`0x5f4c90`).
fn security(a: &AddOnInfo) -> &'static str {
    match (a.banned, a.secure) {
        (true, _) => "BANNED",
        (false, true) => "SECURE",
        (false, false) => "INSECURE",
    }
}

fn lua_str(lua: &Lua, s: &str) -> mlua::Result<Value> {
    Ok(Value::String(lua.create_string(s)?))
}

fn opt_str(lua: &Lua, s: &Option<String>) -> mlua::Result<Value> {
    match s {
        Some(s) => lua_str(lua, s),
        None => Ok(Value::Nil),
    }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    g.set(
        "GetNumAddOns",
        lua.create_function(|lua, ()| {
            // The sorted array's count, not the registry's.
            Ok(lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model")
                .addon_index
                .len())
        })?,
    )?;

    // In-game returns seven: `name, title, notes, enabled, loadable, reason, security`, the flags
    // the number 1 or nil (`lua_pushnumber`). The glue's returns eight, `url` fourth; in-game the
    // URL is `GetAddOnMetadata(name, "URL")`.
    g.set(
        "GetAddOnInfo",
        lua.create_function(|lua, key: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let i = match addon_key(lua, &model, &key, USAGE_INFO)? {
                AddonKey::Index(i) => i,
                AddonKey::Name(name) => match by_name(&model, &name) {
                    Some(i) => i,
                    // An unknown name answers placeholders, the caller's own string first.
                    None => {
                        return Ok(MultiValue::from_vec(vec![
                            lua_str(lua, &name)?,
                            Value::Nil,
                            Value::Nil,
                            Value::Nil,
                            Value::Nil,
                            lua_str(lua, "MISSING")?,
                            lua_str(lua, "INSECURE")?,
                        ]))
                    }
                },
            };
            let reason = verdict(&model, i).token();
            let a = &model.addons[i];
            Ok(MultiValue::from_vec(vec![
                lua_str(lua, &a.name)?,
                opt_str(lua, &a.title)?,
                opt_str(lua, &a.notes)?,
                flag(a.enabled),
                flag(reason.is_none()),
                match &reason {
                    Some(r) => lua_str(lua, r)?,
                    None => Value::Nil,
                },
                lua_str(lua, security(a))?,
            ]))
        })?,
    )?;

    g.set(
        "IsAddOnLoaded",
        lua.create_function(|lua, key: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let key = addon_key(lua, &model, &key, USAGE_LOADED)?;
            // The reference answers the record's loaded byte `[rec+0x18]`; an unknown name pushes
            // nil.
            Ok(flag(
                row_of(&model, &key).is_some_and(|i| model.addons[i].loaded),
            ))
        })?,
    )?;

    g.set(
        "IsAddOnLoadOnDemand",
        lua.create_function(|lua, key: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let key = addon_key(lua, &model, &key, USAGE_LOAD_ON_DEMAND)?;
            Ok(flag(
                row_of(&model, &key).is_some_and(|i| model.addons[i].load_on_demand),
            ))
        })?,
    )?;

    // One return per dependency, none for none (the glue's `AddonList.lua:137` takes varargs).
    g.set(
        "GetAddOnDependencies",
        lua.create_function(|lua, key: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let key = addon_key(lua, &model, &key, USAGE_DEPENDENCIES)?;
            // An unknown name comes back NULL from the reference and answers nothing.
            let Some(i) = row_of(&model, &key) else {
                return Ok(MultiValue::new());
            };
            let mut out = Vec::new();
            for dep in &model.addons[i].dependencies {
                out.push(lua_str(lua, dep)?);
            }
            Ok(MultiValue::from_iter(out))
        })?,
    )?;

    // The raw `## Key: Value` by key, as an addon reads its own `## Version`.
    g.set(
        "GetAddOnMetadata",
        lua.create_function(|lua, (key, field): (Value, Value)| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let key = addon_key(lua, &model, &key, USAGE_METADATA)?;
            // A missing or non-string argument 2 raises the same `Usage:`.
            let field = super::binding_abi::string_arg(lua, field, USAGE_METADATA)?;
            let Some(i) = row_of(&model, &key) else {
                return Ok(Value::Nil);
            };
            match model.addons[i]
                .directives
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&field))
            {
                Some((_, v)) => lua_str(lua, v),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // One argument, keyed on the logged-in character; the `(character, index)` form is the glue's.
    // Deviation: an unknown name is a no-op, where the reference adds an enable-hash entry for it,
    // so that a typo leaves no row behind.
    for (name, on, usage) in [
        ("EnableAddOn", true, USAGE_ENABLE),
        ("DisableAddOn", false, USAGE_DISABLE),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, key: Value| {
                let mut model = crate::script::model_mut_of(lua);
                let key = addon_key(lua, &model, &key, usage)?;
                if let Some(i) = row_of(&model, &key) {
                    set_enabled(&mut model, i, on);
                }
                Ok(())
            })?,
        )?;
    }

    // No arguments read. The loop runs over the Lua index array, not the registry: bound, each
    // name, into the setter. The array leaves out what `SMSG_ADDON_INFO` hid, which is every
    // `Blizzard_*` addon on a server that hides them (vmangos `AddonHandler.cpp:129`), so their
    // state is never touched.
    for (name, on) in [("EnableAllAddOns", true), ("DisableAllAddOns", false)] {
        g.set(
            name,
            lua.create_function(move |lua, _: MultiValue| {
                let mut model = crate::script::model_mut_of(lua);
                for k in 0..model.addon_index.len() {
                    let i = model.addon_index[k];
                    set_enabled(&mut model, i, on);
                }
                Ok(())
            })?,
        )?;
    }

    // The reference reloads the enable hash from `AddOns.txt`, clean, and the file is unchanged
    // until the shutdown write, so reverting to the state as registered is the same.
    g.set(
        "ResetDisabledAddOns",
        lua.create_function(|lua, ()| {
            let mut model = crate::script::model_mut_of(lua);
            for a in &mut model.addons {
                a.enabled = a.saved_enabled;
            }
            model.addon_enable = model.addon_enable_saved.clone();
            Ok(())
        })?,
    )?;

    // UpdateAddOnMemoryUsage() (`0x511510`).
    g.set(
        "UpdateAddOnMemoryUsage",
        lua.create_function(|lua, ()| update_memory_usage(lua))?,
    )?;

    // GetAddOnMemoryUsage(index or "name") (`0x511530`): 0 for a name that holds nothing.
    g.set(
        "GetAddOnMemoryUsage",
        lua.create_function(|lua, key: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let name = match addon_key(
                lua,
                &model,
                &key,
                "Usage: GetAddOnMemoryUsage(index or \"name\")",
            )? {
                AddonKey::Index(i) => model.addons[i].name.clone(),
                AddonKey::Name(name) => name,
            };
            Ok(memory_usage(&model, &name))
        })?,
    )?;

    // UpdateAddOnCPUUsage() (`0x511640`): refreshes the per-addon times, which accrue only under
    // `scriptProfile` (see `debug_verbs`), so there is nothing to refresh.
    g.set(
        "UpdateAddOnCPUUsage",
        lua.create_function(|_, _: MultiValue| Ok(()))?,
    )?;
    // GetAddOnCPUUsage(index or "name") (`0x511660`): the addon's milliseconds at the last update,
    // 0 with profiling off; an index out of range raises as `GetAddOnMemoryUsage` does.
    g.set(
        "GetAddOnCPUUsage",
        lua.create_function(|lua, key: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            addon_key(
                lua,
                &model,
                &key,
                "Usage: GetAddOnCPUUsage(index or \"name\")",
            )?;
            Ok(0.0)
        })?,
    )?;

    g.set(
        "LoadAddOn",
        lua.create_function(|lua, key: Value| {
            let index = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model");
                let key = addon_key(lua, &model, &key, USAGE_LOAD)?;
                row_of(&model, &key)
            };
            let Some(i) = index else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    lua_str(lua, "MISSING")?,
                ]));
            };
            // One record for the call and the calls inside it (`ds:` counts them), drained when the
            // outermost returns.
            crate::script::model_mut_of(lua).load_log.demand_depth += 1;
            let result = load_addon(lua, i);
            {
                let mut model = crate::script::model_mut_of(lua);
                let log = &mut model.load_log;
                log.demand_depth -= 1;
                if log.demand_depth == 0 && !log.demand.is_empty() {
                    let lines = log.demand.take_lines();
                    log.writes.push(crate::status::LogWrite::Append(lines));
                }
            }
            match result {
                Ok(()) => Ok(MultiValue::from_vec(vec![Value::Integer(1), Value::Nil])),
                Err(reason) => Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    lua_str(lua, &reason)?,
                ])),
            }
        })?,
    )?;

    Ok(())
}

/// The reference's addon load, dependencies first; `Err` is the reason token. Synchronous inside
/// the Lua call, as stock callers use the addon on the next line (`UIParent.lua:577`).
/// `UpdateAddOnMemoryUsage` (`0x511510`): every owner's bytes, from a walk of the whole heap.
fn update_memory_usage(lua: &Lua) -> mlua::Result<()> {
    let mut usage = vec![0usize; GC_OWNERS];
    // SAFETY: the walk reads the heap of the state it is handed and writes `GC_OWNERS` cells.
    unsafe {
        lua.exec_raw::<()>((), |state| {
            lua_gcupdatesizes(state, usage.as_mut_ptr(), GC_OWNERS as std::ffi::c_int);
        })?;
    }
    crate::script::model_mut_of(lua).addon_memory = usage;
    Ok(())
}

/// `GetAddOnMemoryUsage` (`0x511530`): the kilobytes `name` held at the last update.
fn memory_usage(model: &Model, name: &str) -> f64 {
    let owners = &model.addon_owners;
    let tag = owners.iter().position(|n| n.eq_ignore_ascii_case(name));
    let bytes = tag.and_then(|t| model.addon_memory.get((t + 1).min(GC_OWNERS - 1)));
    bytes.map_or(0.0, |&b| b as f64 * 0.0009765625)
}

fn load_addon(lua: &Lua, i: usize) -> Result<(), String> {
    let (name, root, files, deps, already, chain, chain_reader) = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        let a = &model.addons[i];
        (
            a.name.clone(),
            model.addons_root.clone(),
            a.files.clone(),
            a.dependencies.clone(),
            a.loaded,
            a.chain,
            model.addons_chain_reader.clone(),
        )
    };
    if already {
        return Ok(()); // a redundant load succeeds, as in the reference
    }
    // `LoadAddOn` refuses through the load gate and takes the reason from the same gate; an
    // out-of-date addon loads only with the version check off.
    {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        if let refused @ Verdict::Refused { .. } = verdict(&model, i) {
            return Err(refused.token().expect("a refusal always carries a token"));
        }
    }
    // An absent source (a capture has no folder, a bare VM no chain) is `MISSING`.
    let read: Reader = if chain {
        let Some(reader) = chain_reader else {
            return Err("MISSING".into());
        };
        Box::new(move |req: &str| reader(&format!("Interface/AddOns/{req}")))
    } else {
        let Some(root) = root else {
            return Err("MISSING".into());
        };
        Box::new(move |req: &str| read_under(&root, req))
    };

    // Loaded is stamped after the gate, so a refusal stays retryable, and before the dependencies,
    // which is what ends a cycle: the reference's load has no re-entrancy guard, but its store
    // precedes both dependency loops, so a re-entry takes the loaded early-out. Inside a cycle,
    // then, `IsAddOnLoaded("A")` is 1 while B runs and `ADDON_LOADED` fires B before A, as in the
    // reference.
    {
        let mut model = crate::script::model_mut_of(lua);
        model.addons[i].loaded = true;
    }

    // Past the gate, a dependency that fails to load maps to its `DEP_` reason.
    for dep in &deps {
        let d = {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            model
                .addons
                .iter()
                .position(|a| a.name.eq_ignore_ascii_case(dep))
        };
        match d {
            None => return Err("DEP_MISSING".into()),
            Some(d) => {
                let loaded = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model");
                    model.addons[d].loaded
                };
                if !loaded {
                    load_addon(lua, d).map_err(|r| {
                        if r.starts_with("DEP_") {
                            // `DEP_` applies once at any depth.
                            r
                        } else {
                            format!("DEP_{r}")
                        }
                    })?;
                }
            }
        }
    }

    let mut toc = crate::status::Status::default();
    owned(lua, i, || run_files(lua, &name, &read, &files, &mut toc));
    // The toc's record under its banner, then the add-on's.
    let debug = framexml_debug(lua);
    let mut own = crate::status::Status::default();
    let toc_path = crate::status::addon_toc_path(&name);
    toc.close_into(&mut own, debug, crate::status::toc_banner(&toc_path));
    {
        let mut model = crate::script::model_mut_of(lua);
        let banner = crate::status::addon_banner(&name);
        own.close_into(&mut model.load_log.demand, debug, banner);
    }
    // `Bindings.xml` loads between the files and the saved variables.
    load_bindings(lua, &name, &read);
    load_saved_variables(lua, i);
    // `ADDON_LOADED` closes the addon's load.
    super::event::fire_global(lua, "ADDON_LOADED", &[super::ScriptValue::Str(name)]);
    Ok(())
}

/// Register the addon's `Bindings.xml` where the reference loads it: after the addon's files, whose
/// functions its bindings call, and before its saved variables. A missing file is the normal case
/// and silent; it reads through the same sandbox as the other files.
fn load_bindings(lua: &Lua, name: &str, read: &Reader) {
    let path = crate::loader::join_ref(name, "Bindings.xml");
    let Some(bytes) = read(&path) else {
        return;
    };
    let text = crate::source::decode(&bytes);
    // Its `<ModifiedClick>` rows too, after the core's (`0x562dd0` from the same loader).
    if let Ok(clicks) = crate::bindings_xml::parse_modified_clicks(&text) {
        super::modified_click::register(&mut crate::script::model_mut_of(lua), &clicks);
    }
    match crate::bindings_xml::parse(&text) {
        Ok(bindings) => super::keybind::register_addon_bindings(lua, name, &bindings),
        // Reported, not swallowed: otherwise a broken binding file leaves keys dead silently.
        Err(e) => {
            let host = format!("{name}/Bindings.xml: {e}");
            log_error(lua, &host, Some(&host));
        }
    }
}

/// Run the addon's saved-variables files, account then per-character, as chunks in the shared
/// globals with no `setfenv`, between its files and `ADDON_LOADED` so saved values win; a missing
/// file is skipped.
fn load_saved_variables(lua: &Lua, i: usize) {
    let (name, account, character, has_account, has_character) = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        let a = &model.addons[i];
        (
            a.name.clone(),
            model.addons_saved_account.clone(),
            model.addons_saved_character.clone(),
            !a.saved_variables.is_empty(),
            !a.saved_variables_per_character.is_empty(),
        )
    };
    for (dir, declared) in [(account, has_account), (character, has_character)] {
        if !declared {
            continue; // declares none: no file is read, even if one exists
        }
        let Some(dir) = dir else { continue };
        let path = dir.join(format!("{name}.lua"));
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue, // the first-run case
            Err(e) => {
                // Present but unreadable is held, like a file that will not run.
                let host = format!("{}: {e}", path.display());
                log_error(lua, &host, Some(&host));
                let mut model = crate::script::model_mut_of(lua);
                if !model.held_saved_files.contains(&path) {
                    model.held_saved_files.push(path);
                }
                continue;
            }
        };
        if let Err(e) = run_chunk(
            lua,
            &bytes,
            &crate::script::addon_chunk_name(&name.to_string(), &format!("{name}.lua")),
        ) {
            // Deviation: the reference fails silently; we report it, as a player needs to know,
            // and hold the file so the shutdown write keeps it.
            log_error(
                lua,
                &format!("{}: {e}", path.display()),
                Some(&super::stdlib::lua_message(&e)),
            );
            let mut model = crate::script::model_mut_of(lua);
            if !model.held_saved_files.contains(&path) {
                model.held_saved_files.push(path);
            }
        }
    }
}

/// One addon's byte source by path under the AddOns root (`<Name>/<file>`): the folder for a
/// player's addon, the patch chain for a Blizzard LoadOnDemand one.
type Reader = Box<dyn Fn(&str) -> Option<Vec<u8>>>;

/// `FrameXML_Debug` above 0, which puts every banner in the load log.
fn framexml_debug(lua: &Lua) -> bool {
    lua.app_data_ref::<crate::script::ModelCell>()
        .expect("model")
        .framexml_debug
        .get()
        > 0
}

/// Where the reader's paths sit in the install's, for the load log's lines.
const ADDONS_ROOT: &str = "Interface/AddOns/";

/// Run the addon's `.toc` files in order, by the startup walk's rules: `.lua` is a chunk, anything
/// else FrameXML, each path resolved against the including file's directory. `toc` is the `.toc`'s
/// load record. One fresh private table is shared by every `.lua` file in this load (`0x5f8200`).
fn run_files(lua: &Lua, name: &str, read: &Reader, files: &[String], toc: &mut Status) {
    let provider = |req: &str| -> Option<Vec<u8>> { read(req) };
    let addon_table = lua.create_table().expect("addon private table");
    for file in files {
        let path = crate::loader::join_ref(name, file);
        let install = format!("{ADDONS_ROOT}{path}");
        let lua_file = crate::status::runs_as_lua(&path);
        let Some(bytes) = read(&path) else {
            // The reference logs `Couldn't open %s` and carries on, so the addon still loads and
            // `IsAddOnLoaded` answers 1; the miss is warned, never a script error.
            toc.report(
                crate::status::FAILURE,
                crate::status::missing(&install, lua_file),
            );
            load_miss(lua, name, file);
            continue;
        };
        if lua_file {
            if let Err(e) = run_chunk_with_addon(
                lua,
                &bytes,
                &crate::script::addon_chunk_name(name, file),
                name,
                &addon_table,
            ) {
                log_error(
                    lua,
                    &format!("{name}/{file}: {e}"),
                    Some(&super::stdlib::lua_message(&e)),
                );
            }
            continue;
        }
        let doc = match crate::framexml::parse(&crate::source::decode(&bytes)) {
            Ok(d) => d,
            Err(e) => {
                // A document that will not parse is a load failure, not a raise: the reference logs
                // `Couldn't parse XML in %s` to `FrameXML.log` and goes on.
                toc.report(crate::status::FAILURE, crate::status::unparsed(&install));
                load_failure(lua, &format!("{name}/{file}: {e}"));
                continue;
            }
        };
        let report = crate::loader::load_into_under_addon(
            lua,
            &doc,
            &path,
            &provider,
            ADDONS_ROOT,
            name,
            &addon_table,
        );
        let banner = crate::status::file_banner(&install);
        report.status.close_into(toc, framexml_debug(lua), banner);
        // Warnings take the `<Addon>/<file>` prefix; a bare loader warning names no document.
        for w in report.warnings {
            crate::script::diagnostics::record_warning(lua, &format!("{name}/{file}: {w}"));
        }
        for (e, bare) in report.errors.into_iter().zip(report.bare_errors) {
            log_error(lua, &format!("{name}/{file}: {e}"), bare.as_deref());
        }
    }
}

/// A `.toc` file the package does not ship: a load failure at warning severity, as the startup
/// walk records it, and never in [`Model::errors`], since nothing raised.
fn load_miss(lua: &Lua, name: &str, file: &str) {
    load_failure(lua, &format!("{name}/{file}: not found"));
}

/// Record a load failure that did not raise, and warn on the host channel the app drains at
/// `warn!` (`benilla-ui` has no logger).
fn load_failure(lua: &Lua, msg: &str) {
    let msg = format!("LoadAddOn: {msg}");
    crate::script::diagnostics::record_load_failure(lua, &msg);
    // `warn_host_only`, not `record_warning`: the line above already kept it as a `Load` row.
    crate::script::model_mut_of(lua).warn_host_only(msg);
}

use crate::source::read_under;

/// Run a chunk read off disk, BOM stripped: [`crate::script::UiScript::run_chunk`] for the
/// demand-load path, which has no `UiScript` (used for `SavedVariables`, which get no varargs).
fn run_chunk(lua: &Lua, bytes: &[u8], name: &str) -> mlua::Result<()> {
    lua.load(crate::source::chunk(bytes))
        .set_name(name)
        .set_mode(mlua::ChunkMode::Text)
        .exec()
}

/// Run an addon `.lua` file chunk with `(addon_name, addon_table)` varargs (`0x818ed8`).
fn run_chunk_with_addon(
    lua: &Lua,
    bytes: &[u8],
    name: &str,
    addon_name: &str,
    addon_table: &mlua::Table,
) -> mlua::Result<()> {
    lua.load(crate::source::chunk(bytes))
        .set_name(name)
        .set_mode(mlua::ChunkMode::Text)
        .call::<()>((addon_name, addon_table.clone()))
}

/// Record a demand-load error as the startup walk does ([`super::UiScript::report_script_error`]):
/// a `Load` row and the host drain carry `host`, the player's error handler `bare` when not already
/// dispatched synchronously.
fn log_error(lua: &Lua, host: &str, bare: Option<&str>) {
    let host = format!("LoadAddOn: {host}");
    super::diagnostics::record_load_failure(lua, &host);
    let mut model = crate::script::model_mut_of(lua);
    if let Some(bare) = bare {
        model.pending_error_dispatch.push(bare.to_string());
    }
    model.errors.push(host);
}

/// The glue's AddOn verbs (table `0xac3e00`) over the same registry the in-game ones read: the
/// array the server's `SMSG_ADDON_INFO` builds, keyed by its 1-based index. The per-character
/// enable verbs are [`super::glue_addons`]'s.
pub(super) fn install_glue(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // `GetNumAddOns` (`0x511200`), the in-game binding: the array's count.
    g.set(
        "GetNumAddOns",
        lua.create_function(|lua, _: MultiValue| {
            Ok(lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model")
                .addon_index
                .len())
        })?,
    )?;

    // `GetAddOnInfo(index)` (`0x4dc560`): eight values, `name, title, notes, url, loadable,
    // reason, security, newVersion`. The loadable test passes the demand arm (`false` at
    // `0x4dc66b`), so a LoadOnDemand addon reads `DEMAND_LOADED`. No server answers a newer
    // version, so `newVersion` is nil.
    g.set(
        "GetAddOnInfo",
        lua.create_function(|lua, index: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let i = glue_index(lua, &model, index, "Usage: GetAddOnInfo(index)")?;
            let verdict = if model.addons[i].loaded {
                Verdict::Loadable
            } else {
                can_load(&gate_rows(&model), i, true, version_check(&model))
            };
            let reason = verdict.token();
            let a = &model.addons[i];
            Ok(MultiValue::from_vec(vec![
                lua_str(lua, &a.name)?,
                opt_str(lua, &a.title)?,
                opt_str(lua, &a.notes)?,
                // None for a banned addon (`0x5f74b0`).
                opt_str(lua, if a.banned { &None } else { &a.url })?,
                flag(reason.is_none()),
                match &reason {
                    Some(r) => lua_str(lua, r)?,
                    None => Value::Nil,
                },
                lua_str(lua, security(a))?,
                Value::Nil,
            ]))
        })?,
    )?;

    // `GetAddOnDependencies(index)` (`0x4ddac0`): one return per dependency.
    g.set(
        "GetAddOnDependencies",
        lua.create_function(|lua, index: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let i = glue_index(lua, &model, index, "Usage: GetAddOnDependencies(index)")?;
            let mut out = Vec::new();
            for dep in &model.addons[i].dependencies {
                out.push(lua_str(lua, dep)?);
            }
            Ok(MultiValue::from_iter(out))
        })?,
    )?;

    // `IsAddonVersionCheckEnabled` (`0x4dcae0`) and `SetAddonVersionCheck` (`0x4dcb20`):
    // `checkAddonVersion`, 1 or nil, set from the argument's truth (default on).
    g.set(
        "IsAddonVersionCheckEnabled",
        lua.create_function(|lua, _: MultiValue| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(flag(version_check(&model)))
        })?,
    )?;
    g.set(
        "SetAddonVersionCheck",
        lua.create_function(|lua, v: Option<Value>| {
            let on = super::binding_abi::bool_or_default(v.as_ref(), true);
            let mut model = crate::script::model_mut_of(lua);
            super::cvars::write_cvar(
                &mut model,
                "checkAddonVersion",
                if on { "1" } else { "0" }.to_string(),
            );
            Ok(())
        })?,
    )?;
    Ok(())
}

/// A glue AddOn verb's 1-based index into the array (`lua_isnumber`, then the by-index lookup): the
/// usage error for a non-number, the range error for an index off the array.
pub(super) fn glue_index(
    lua: &Lua,
    model: &Model,
    index: Value,
    usage: &'static str,
) -> mlua::Result<usize> {
    let Some(n) = lua.coerce_number(index)? else {
        return Err(mlua::Error::RuntimeError(usage.into()));
    };
    let index0 = (n as i64 as i32).wrapping_sub(1) as u32 as usize;
    model.addon_index.get(index0).copied().ok_or_else(|| {
        mlua::Error::RuntimeError(format!(
            "AddOn index must be in the range of 1 to {}",
            model.addon_index.len()
        ))
    })
}

/// The host's side: the registry, where its files live, and what to write back.
impl super::UiScript {
    /// Seat the reader chain-sourced addons (`AddOnInfo::chain`) are read through.
    pub fn set_addon_chain_reader(&self, reader: AddonChainReader) {
        self.model_mut().addons_chain_reader = Some(std::rc::Rc::from(reader));
    }
    /// Replace the AddOn registry; called once at world entry, after discovery.
    pub fn register_addons(
        &mut self,
        mut addons: Vec<AddOnInfo>,
        root: Option<PathBuf>,
        saved_account: Option<PathBuf>,
        saved_character: Option<PathBuf>,
    ) {
        // The enable state as registered is the last-saved one, `ResetDisabledAddOns`'s target.
        for a in &mut addons {
            a.saved_enabled = a.enabled;
        }
        let mut model = self.model_mut();
        model.addons = addons;
        model.addons_root = root;
        model.addons_saved_account = saved_account;
        model.addons_saved_character = saved_character;
        // The reference builds the array when the server's reply lands, before world entry, so
        // the rebuild runs here; with no reply the array stays empty, as there.
        rebuild_index(&mut model);
    }

    /// Record the `SMSG_ADDON_INFO` (`0x2ef`) verdict, the addons answered status 2; the caller
    /// pairs the nameless records with `CMSG_AUTH_SESSION`'s order. An empty slice is a reply that
    /// hid nothing, unlike no call at all.
    pub fn note_addon_info_reply(&mut self, hidden: &[String]) {
        let mut model = self.model_mut();
        model.addon_info_hidden = Some(hidden.iter().map(|n| n.to_ascii_lowercase()).collect());
        rebuild_index(&mut model);
    }

    /// Run `f`, a third-party addon's load at the startup walk, with its objects tagged for it.
    pub fn with_addon_owner<R>(&self, name: &str, f: impl FnOnce() -> R) -> R {
        with_owner(self.lua(), name, f)
    }

    /// Run one addon's saved-variables files at the startup walk's position, as `LoadAddOn` does.
    pub fn load_addon_saved_variables(&mut self, name: &str) {
        let i = self
            .model_ref()
            .addons
            .iter()
            .position(|a| a.name.eq_ignore_ascii_case(name));
        if let Some(i) = i {
            owned(self.lua(), i, || load_saved_variables(self.lua(), i));
        }
    }

    /// `(name, account names, per-character names)` for each loaded addon, what the shutdown
    /// writes or deletes: the reference gates both on the loaded byte (`0x5f56e4`).
    pub fn addon_saved_variable_sets(&self) -> Vec<(String, Vec<String>, Vec<String>)> {
        self.model_ref()
            .addons
            .iter()
            .filter(|a| a.loaded)
            .map(|a| {
                (
                    a.name.clone(),
                    a.saved_variables.clone(),
                    a.saved_variables_per_character.clone(),
                )
            })
            .collect()
    }

    /// Mark an addon the startup walk ran as loaded, for `IsAddOnLoaded`.
    pub fn mark_addon_loaded(&mut self, name: &str) {
        if let Some(a) = self
            .model_mut()
            .addons
            .iter_mut()
            .find(|a| a.name.eq_ignore_ascii_case(name))
        {
            a.loaded = true;
        }
    }

    /// Seat the current character's enable hash as the loader read it from `AddOns.txt` (re-read at
    /// every UI boot).
    pub fn set_addon_enable_hash(&mut self, hash: super::EnableHash) {
        let mut model = self.model_mut();
        model.addon_enable_saved = hash.clone();
        model.addon_enable = hash;
    }

    /// The shutdown writer's rows: the current character's whole enable hash when a verb changed it
    /// this session, else `None`, and nothing is written.
    pub fn take_addon_enable_rows(&self) -> Option<Vec<(String, bool)>> {
        self.model_mut().addon_enable.take_dirty()
    }
}
