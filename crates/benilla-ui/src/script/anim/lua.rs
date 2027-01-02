//! The Lua face of [`super`]: the object wrappers (`T[0]` the id, as frames'), the script slots,
//! and the AnimationGroup and Animation method tables, plus the region verbs
//! `CreateAnimationGroup`, `GetAnimationGroups` and `StopAnimating` (`0x49e350`).

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::run;
use super::{
    set_max_framerate, set_smoothing, Kind, OriginPoint, Owner, LOOP_STATES, LOOP_TYPES, NONE,
    PAUSED, PENDING_FINISH, SMOOTHING,
};
use crate::loader::anims::{
    apply_anim_template, apply_group_template, apply_point_template, HeldTemplate,
};
use crate::script::object::{decode_id, frame_wrapper, id_to_lud, parent_token_base};
use crate::script::Model;

const REG_WRAPPERS: &str = "__benilla_anim_wrappers";
const REG_SCRIPTS: &str = "__benilla_anim_scripts";
const REG_GROUP_META: &str = "__benilla_anim_group_meta";
const REG_ANIM_META: &str = "__benilla_anim_meta";

/// The scripts an AnimationGroup holds (`0x497800`) and an Animation (`0x497500`).
const GROUP_SCRIPTS: [&str; 7] = [
    "OnLoad",
    "OnPlay",
    "OnPause",
    "OnStop",
    "OnFinished",
    "OnUpdate",
    "OnLoop",
];
const ANIM_SCRIPTS: [&str; 6] = [
    "OnLoad",
    "OnPlay",
    "OnPause",
    "OnStop",
    "OnFinished",
    "OnUpdate",
];

/// The compiled parameter list of an XML handler (the reference's per-handler wrappers): an
/// Animation's `OnFinished` takes `self` alone, a group's `self,requested`.
pub(crate) fn script_parameters(script: &str, group: bool) -> &'static str {
    match script {
        "OnStop" => "self,requested",
        "OnFinished" if group => "self,requested",
        "OnUpdate" => "self,elapsed",
        "OnLoop" => "self,loopState",
        _ => "self",
    }
}

fn is_group(lua: &Lua, id: u32) -> bool {
    crate::script::model_mut_of(lua)
        .anims
        .groups
        .contains_key(&id)
}

/// The wrapper table for a group or animation id, created on first use.
pub(crate) fn wrapper(lua: &Lua, id: u32) -> mlua::Result<Table> {
    let wrappers: Table = lua.named_registry_value(REG_WRAPPERS)?;
    if let Value::Table(t) = wrappers.get::<Value>(id)? {
        return Ok(t);
    }
    let t = lua.create_table()?;
    t.raw_set(0, Value::LightUserData(id_to_lud(id)))?;
    let is_point = crate::script::model_mut_of(lua)
        .anims
        .points
        .contains_key(&id);
    let meta: Table = if is_group(lua, id) {
        lua.named_registry_value(REG_GROUP_META)?
    } else if is_point {
        lua.named_registry_value(super::path::REG_POINT_META)?
    } else {
        let kind = crate::script::model_mut_of(lua)
            .anims
            .anims
            .get(&id)
            .map(|a| a.kind.type_name());
        let metas: Table = lua.named_registry_value(REG_ANIM_META)?;
        metas.get(kind.unwrap_or("Animation"))?
    };
    t.set_metatable(Some(meta))?;
    wrappers.set(id, t.clone())?;
    Ok(t)
}

/// A named object's global, non-overwriting, as frames publish theirs.
fn publish(lua: &Lua, name: Option<&str>, t: &Table) -> mlua::Result<()> {
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        if lua.globals().raw_get::<Value>(name)?.is_nil() {
            lua.globals().raw_set(name, t.clone())?;
        }
    }
    Ok(())
}

/// The owner's wrapper.
pub(crate) fn owner_wrapper(lua: &Lua, owner: Owner) -> mlua::Result<Table> {
    match owner {
        Owner::Frame(h) => {
            let cached = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .frame_to_id
                .get(&h)
                .copied();
            let id = match cached {
                Some(id) => id,
                None => {
                    let mut model = crate::script::model_mut_of(lua);
                    let quiet = model.epoch();
                    let id = model.frame_id(h);
                    model.set_epoch(quiet);
                    id
                }
            };
            frame_wrapper(lua, id)
        }
        Owner::Region(r) => {
            let cached = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .region_to_id
                .get(&r)
                .copied();
            let id = match cached {
                Some(id) => id,
                None => {
                    let mut model = crate::script::model_mut_of(lua);
                    let quiet = model.epoch();
                    let id = model.region_id(r);
                    model.set_epoch(quiet);
                    id
                }
            };
            crate::script::region::region_wrapper(lua, id)
        }
    }
}

/// The owner a frame or region wrapper names.
pub(crate) fn owner_of(lua: &Lua, this: &Table) -> mlua::Result<Owner> {
    let id = decode_id(this)?;
    let model = crate::script::model_mut_of(lua);
    if let Some(&h) = model.id_to_frame.get(&id) {
        return Ok(Owner::Frame(h));
    }
    if let Some(&r) = model.id_to_region.get(&id) {
        return Ok(Owner::Region(r));
    }
    Err(mlua::Error::runtime("stale or invalid region handle"))
}

fn scripts_of(lua: &Lua, id: u32) -> mlua::Result<Option<Table>> {
    let all: Table = lua.named_registry_value(REG_SCRIPTS)?;
    match all.get::<Value>(id)? {
        Value::Table(t) => Ok(Some(t)),
        _ => Ok(None),
    }
}

/// An animation's key in the script-taint map, apart from the frame ids.
const ANIM_TAINT_KEY: u32 = 1 << 31;

/// Set one script slot under the running taint, `None` clearing it.
pub(crate) fn set_script(
    lua: &Lua,
    id: u32,
    name: &'static str,
    func: Option<Function>,
) -> mlua::Result<()> {
    set_script_tainted(lua, id, name, func, crate::script::taint::running())
}

/// Set one script slot, `None` clearing it, recording the taint its dispatch runs with.
fn set_script_tainted(
    lua: &Lua,
    id: u32,
    name: &'static str,
    func: Option<Function>,
    taint: u8,
) -> mlua::Result<()> {
    crate::script::taint::note_script_taint(lua, id | ANIM_TAINT_KEY, name, taint);
    let all: Table = lua.named_registry_value(REG_SCRIPTS)?;
    let per = match scripts_of(lua, id)? {
        Some(t) => t,
        None => {
            let t = lua.create_table()?;
            all.set(id, t.clone())?;
            t
        }
    };
    per.set(name, func)
}

/// Run a script with `self` and `args`, `this` set around it; an error is recorded.
pub(crate) fn fire(lua: &Lua, id: u32, name: &str, args: Vec<Value>) {
    let func = match scripts_of(lua, id).and_then(|s| match s {
        Some(t) => t.get::<Option<Function>>(name),
        None => Ok(None),
    }) {
        Ok(Some(f)) => f,
        _ => return,
    };
    let taint = crate::script::taint::script_taint(lua, id | ANIM_TAINT_KEY, name);
    let outcome = wrapper(lua, id).and_then(|w| {
        crate::script::taint::run_as(taint, || {
            crate::script::event::invoke_with_globals(lua, w, &func, None, args)
        })
    });
    if let Err(e) = outcome {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
}

/// The receiver's id, checked to be a live group or animation.
pub(super) fn this_id(lua: &Lua, this: &Table, group: bool) -> mlua::Result<u32> {
    let id = decode_id(this)?;
    let model = crate::script::model_mut_of(lua);
    let live = if group {
        model.anims.groups.contains_key(&id)
    } else {
        model.anims.anims.contains_key(&id)
    };
    if live {
        Ok(id)
    } else {
        Err(mlua::Error::runtime("not an animation object"))
    }
}

pub(super) fn name_of(lua: &Lua, id: u32) -> String {
    let model = crate::script::model_mut_of(lua);
    model
        .anims
        .groups
        .get(&id)
        .and_then(|g| g.name.clone())
        .or_else(|| model.anims.anims.get(&id).and_then(|a| a.name.clone()))
        .or_else(|| model.anims.points.get(&id).and_then(|p| p.name.clone()))
        .unwrap_or_else(|| "<unnamed>".into())
}

fn number(lua: &Lua, v: Value) -> mlua::Result<Option<f64>> {
    lua.coerce_number(v)
}

pub(super) fn usage(lua: &Lua, id: u32, text: &str) -> mlua::Error {
    mlua::Error::RuntimeError(format!("Usage: {}:{text}", name_of(lua, id)))
}

/// What a leading `$parent` takes in a name under `owner` (`0x48b540`): the first non-empty name at
/// or above it.
fn owner_name_base(model: &Model, owner: Owner) -> String {
    let frame = match owner {
        Owner::Frame(h) => Some(h),
        Owner::Region(r) => {
            let name = model
                .region_to_id
                .get(&r)
                .and_then(|id| model.region_name_by_id.get(id));
            if let Some(name) = name.filter(|n| !n.is_empty()) {
                return name.clone();
            }
            model.arena.region(r).map(|r| r.owner)
        }
    };
    parent_token_base(model, frame)
}

/// [`owner_name_base`] under a group or an animation.
pub(crate) fn name_base(model: &Model, id: u32) -> String {
    let named = |name: &Option<String>| name.clone().filter(|n| !n.is_empty());
    let anim = model.anims.anims.get(&id);
    if let Some(name) = anim.and_then(|a| named(&a.name)) {
        return name;
    }
    match model.anims.groups.get(&anim.map_or(id, |a| a.group)) {
        Some(g) => named(&g.name).unwrap_or_else(|| owner_name_base(model, g.owner)),
        None => crate::framexml::DEFAULT_PARENT_NAME.to_string(),
    }
}

/// A create call's name: a string or a number, not empty, its leading `$parent` the name `base`
/// gives (`0x48b540`).
pub(super) fn name_arg(
    lua: &Lua,
    name: &Value,
    base: impl FnOnce(&Model) -> String,
) -> Option<String> {
    let raw = crate::script::binding_abi::optional_string(lua, name).filter(|n| !n.is_empty())?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    Some(crate::framexml::resolve_name(&raw, &base(&model)))
}

/// The template a create call's `inherits` names, looked up before anything is made: only a string
/// is read (`0x49e350`, `0x4a7e00`, `0x4a7bf0`), and a name that gives none raises, naming the receiver.
pub(super) fn template_arg<'a>(
    lua: &'a Lua,
    this: &Table,
    call: &str,
    inherits: &Value,
) -> mlua::Result<Option<HeldTemplate<'a>>> {
    let Value::String(name) = inherits else {
        return Ok(None);
    };
    let name = name.to_string_lossy();
    HeldTemplate::acquire(lua, &name).map(Some).map_err(|why| {
        let who = crate::script::object::events_regions::name_or_unnamed(this);
        mlua::Error::RuntimeError(format!("{who}:{call}(): {why} \"{name}\""))
    })
}

/// A new group on `owner` (`0x499eb0`), under its name.
pub(crate) fn create_group(lua: &Lua, owner: Owner, name: Option<String>) -> mlua::Result<Table> {
    let id = crate::script::model_mut_of(lua)
        .anims
        .new_group(owner, name.clone());
    let t = wrapper(lua, id)?;
    publish(lua, name.as_deref(), &t)?;
    Ok(t)
}

/// `CreateAnimation([type [, name [, inherits]]])` (`0x4a7e00`): the template loads, its `OnLoad`
/// included, before the animation has an order or a list; one still unordered then joins the last
/// order (`0x4a7f8b`).
fn create_anim(
    lua: &Lua,
    group: u32,
    kind: Kind,
    name: Option<String>,
    template: Option<HeldTemplate>,
) -> mlua::Result<Table> {
    let (id, t) = xml_anim(lua, group, kind, name)?;
    if let Some(template) = template {
        apply_anim_template(lua, id, &t, &template).publish(lua);
    }
    let mut model = crate::script::model_mut_of(lua);
    let s = &mut model.anims;
    let max = s.max_order(group);
    // An `OnLoad` that moved it to another group listed it there.
    if let Some(a) = s.anims.get_mut(&id).filter(|a| a.group == group) {
        if a.order == -1 {
            a.order = if (0..=99).contains(&max) { max } else { 0 };
        }
        s.notify_added(group, id);
    }
    drop(model);
    Ok(t)
}

/// A new control point on `path`, unordered, published under its name.
pub(crate) fn new_point(lua: &Lua, path: u32, name: Option<String>) -> mlua::Result<(u32, Table)> {
    let id = crate::script::model_mut_of(lua)
        .anims
        .new_point(path, name.clone());
    let t = wrapper(lua, id)?;
    publish(lua, name.as_deref(), &t)?;
    Ok((id, t))
}

/// `Path:CreateControlPoint` (`0x4a7bf0`): the point, its template loaded, then its order set.
pub(super) fn create_point(
    lua: &Lua,
    path: u32,
    path_table: &Table,
    name: Option<String>,
    template: Option<HeldTemplate>,
    order: Option<i32>,
) -> mlua::Result<Table> {
    let (id, t) = new_point(lua, path, name)?;
    if let Some(template) = template {
        apply_point_template(lua, path_table, id, &t, &template).publish(lua);
    }
    let mut model = crate::script::model_mut_of(lua);
    let s = &mut model.anims;
    let at = super::path::new_point_order(s, path, order);
    if let Some(p) = s.points.get_mut(&id) {
        p.order = at;
    }
    drop(model);
    Ok(t)
}

/// A new animation, not yet in an order list: [`create_anim`] lists it, or for an XML-built one the
/// animation sort at the group's post-load (`0x49c2a0`).
pub(crate) fn xml_anim(
    lua: &Lua,
    group: u32,
    kind: Kind,
    name: Option<String>,
) -> mlua::Result<(u32, Table)> {
    let id = crate::script::model_mut_of(lua)
        .anims
        .new_anim(group, kind, name.clone());
    let t = wrapper(lua, id)?;
    publish(lua, name.as_deref(), &t)?;
    Ok((id, t))
}

/// The animation sort (`0x49b1c0`): stop, then rebuild the order lists.
pub(crate) fn sort(lua: &Lua, group: u32) {
    run::group_stop(lua, group, false);
    crate::script::model_mut_of(lua).anims.sort(group);
}

/// The scripts trio every object kind shares: Has/Get/Set/HookScript.
fn install_script_methods(lua: &Lua, m: &Table, group: bool) -> mlua::Result<()> {
    let known = move |n: &str| -> Option<&'static str> {
        let names: &[&'static str] = if group { &GROUP_SCRIPTS } else { &ANIM_SCRIPTS };
        names.iter().copied().find(|k| k.eq_ignore_ascii_case(n))
    };
    // HasScript: a group's (`0x4a7480`) and an animation's (`0x4a5af0`).
    m.set(
        "HasScript",
        lua.create_function(move |lua, (this, n): (Table, Value)| {
            let id = this_id(lua, &this, group)?;
            let Value::String(n) = n else {
                return Err(usage(lua, id, "HasScript(\"type\")"));
            };
            Ok(known(&n.to_str()?).map(|_| 1))
        })?,
    )?;
    // GetScript: a group's (`0x4a7540`) and an animation's (`0x4a5bb0`).
    m.set(
        "GetScript",
        lua.create_function(move |lua, (this, n): (Table, Value)| {
            let id = this_id(lua, &this, group)?;
            let Value::String(n) = n else {
                return Err(usage(lua, id, "GetScript(\"type\")"));
            };
            let n = n.to_str()?.to_string();
            let Some(k) = known(&n) else {
                return Err(mlua::Error::RuntimeError(format!(
                    "{} doesn't have a \"{n}\" script",
                    name_of(lua, id)
                )));
            };
            // Reading a tainted script taints the reader (`0x49eb70`).
            let taint = crate::script::taint::script_taint(lua, id | ANIM_TAINT_KEY, k);
            if taint != 0 {
                crate::script::taint::set_running(taint);
            }
            Ok(match scripts_of(lua, id)? {
                Some(t) => t.get::<Option<Function>>(k)?,
                None => None,
            })
        })?,
    )?;
    // SetScript: a group's (`0x4a7650`) and an animation's (`0x4a5cc0`).
    m.set(
        "SetScript",
        lua.create_function(move |lua, (this, n, f): (Table, Value, Value)| {
            let id = this_id(lua, &this, group)?;
            let (Value::String(n), func) = (n, f) else {
                return Err(usage(lua, id, "SetScript(\"type\", function)"));
            };
            let func = match func {
                Value::Function(f) => Some(f),
                Value::Nil => None,
                _ => return Err(usage(lua, id, "SetScript(\"type\", function)")),
            };
            let n = n.to_str()?.to_string();
            let Some(k) = known(&n) else {
                return Err(mlua::Error::RuntimeError(format!(
                    "{} doesn't have a \"{n}\" script",
                    name_of(lua, id)
                )));
            };
            set_script(lua, id, k, func)
        })?,
    )?;
    // HookScript: a group's (`0x4a7780`) and an animation's (`0x4a5df0`).
    m.set(
        "HookScript",
        lua.create_function(move |lua, (this, n, f): (Table, Value, Value)| {
            let id = this_id(lua, &this, group)?;
            let (Value::String(n), Value::Function(hook)) = (n, f) else {
                return Err(usage(lua, id, "HookScript(\"type\", function)"));
            };
            let n = n.to_str()?.to_string();
            let Some(k) = known(&n) else {
                return Err(mlua::Error::RuntimeError(format!(
                    "{} doesn't have a \"{n}\" script",
                    name_of(lua, id)
                )));
            };
            let current = match scripts_of(lua, id)? {
                Some(t) => t.get::<Option<Function>>(k)?,
                None => None,
            };
            // A hooked script keeps the taint it was set with (`0x49edb0`).
            match current {
                None => set_script(lua, id, k, Some(hook)),
                Some(orig) => {
                    let taint = crate::script::taint::script_taint(lua, id | ANIM_TAINT_KEY, k);
                    let func = crate::script::secure_call::hook_wrapper(lua, orig, hook)?;
                    set_script_tainted(lua, id, k, Some(func), taint)
                }
            }
        })?,
    )?;
    Ok(())
}

/// `GetObjectType`, `IsObjectType`, `GetName`, `GetParent` (the script object base, `0xac1520`'s).
fn install_object_methods(lua: &Lua, m: &Table, type_name: &'static str) -> mlua::Result<()> {
    let group = type_name == "AnimationGroup";
    let chain: &'static [&'static str] = match type_name {
        "AnimationGroup" => &["AnimationGroup"],
        "Animation" => &["Animation"],
        "Alpha" => &["Alpha", "Animation"],
        "Translation" => &["Translation", "Animation"],
        "Rotation" => &["Rotation", "Animation"],
        "Scale" => &["Scale", "Animation"],
        _ => &["Path", "Animation"],
    };
    m.set(
        "GetObjectType",
        lua.create_function(move |_, _this: Table| Ok(type_name))?,
    )?;
    m.set(
        "IsObjectType",
        lua.create_function(move |_, (_this, t): (Table, String)| {
            Ok(chain.iter().any(|c| c.eq_ignore_ascii_case(&t))
                || t.eq_ignore_ascii_case("ScriptObject"))
        })?,
    )?;
    m.set(
        "GetName",
        lua.create_function(move |lua, this: Table| {
            let id = this_id(lua, &this, group)?;
            let model = crate::script::model_mut_of(lua);
            Ok(if group {
                model.anims.groups.get(&id).and_then(|g| g.name.clone())
            } else {
                model.anims.anims.get(&id).and_then(|a| a.name.clone())
            })
        })?,
    )?;
    m.set(
        "GetParent",
        lua.create_function(move |lua, this: Table| {
            let id = this_id(lua, &this, group)?;
            if group {
                let owner = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data")
                    .anims
                    .groups
                    .get(&id)
                    .map(|g| g.owner);
                return owner.map(|o| owner_wrapper(lua, o)).transpose();
            }
            let g = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .anims
                .anims
                .get(&id)
                .map(|a| a.group);
            g.map(|g| wrapper(lua, g)).transpose()
        })?,
    )?;
    Ok(())
}

fn install_group_methods(lua: &Lua) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    install_object_methods(lua, &m, "AnimationGroup")?;
    install_script_methods(lua, &m, true)?;
    let g = |lua: &Lua, this: &Table| this_id(lua, this, true);
    // Play (`0x4a6ea0`).
    m.set(
        "Play",
        lua.create_function(move |lua, this: Table| {
            run::group_play(lua, g(lua, &this)?);
            Ok(())
        })?,
    )?;
    // Pause (`0x4a6ee0`).
    m.set(
        "Pause",
        lua.create_function(move |lua, this: Table| {
            run::group_pause(lua, g(lua, &this)?);
            Ok(())
        })?,
    )?;
    // Stop (`0x4a6f20`).
    m.set(
        "Stop",
        lua.create_function(move |lua, this: Table| {
            run::group_stop(lua, g(lua, &this)?, true);
            Ok(())
        })?,
    )?;
    // Finish (`0x4a6f60`).
    m.set(
        "Finish",
        lua.create_function(move |lua, this: Table| {
            run::group_finish(lua, g(lua, &this)?);
            Ok(())
        })?,
    )?;
    let read = |f: fn(&super::Group) -> Value| {
        move |lua: &Lua, this: Table| -> mlua::Result<Value> {
            let id = this_id(lua, &this, true)?;
            let model = crate::script::model_mut_of(lua);
            Ok(model.anims.groups.get(&id).map_or(Value::Nil, f))
        }
    };
    // GetProgress (`0x4a6fa0`): elapsed over duration, unclamped.
    m.set(
        "GetProgress",
        lua.create_function(read(|x| {
            Value::Number(f64::from(x.elapsed) / f64::from(x.duration))
        }))?,
    )?;
    // IsPlaying (`0x4a7aa0`): a loop state set and not paused.
    m.set(
        "IsPlaying",
        lua.create_function(read(|x| {
            Value::Boolean(x.loop_state != NONE && x.flags & PAUSED == 0)
        }))?,
    )?;
    // IsPaused (`0x4a7040`).
    m.set(
        "IsPaused",
        lua.create_function(read(|x| Value::Boolean(x.flags & PAUSED != 0)))?,
    )?;
    // IsPendingFinish (`0x4a7090`).
    m.set(
        "IsPendingFinish",
        lua.create_function(read(|x| Value::Boolean(x.flags & PENDING_FINISH != 0)))?,
    )?;
    // GetDuration (`0x4a70e0`).
    m.set(
        "GetDuration",
        lua.create_function(read(|x| Value::Number(f64::from(x.duration))))?,
    )?;
    // IsDone (`0x4a6ff0`).
    m.set(
        "IsDone",
        lua.create_function(|lua, this: Table| {
            let id = this_id(lua, &this, true)?;
            Ok(crate::script::model_mut_of(lua).anims.is_done(id))
        })?,
    )?;
    // SetLooping (`0x4a7130`).
    m.set(
        "SetLooping",
        lua.create_function(|lua, (this, v): (Table, Value)| {
            let id = this_id(lua, &this, true)?;
            let Value::String(s) = v else {
                return Err(usage(lua, id, "SetLooping(\"loopType\")"));
            };
            let s = s.to_str()?.to_string();
            let Some(t) = LOOP_TYPES.iter().position(|k| k.eq_ignore_ascii_case(&s)) else {
                return Err(mlua::Error::RuntimeError(format!(
                    "{}:SetLooping(): Unknown loop type specified",
                    name_of(lua, id)
                )));
            };
            if let Some(x) = crate::script::model_mut_of(lua).anims.groups.get_mut(&id) {
                x.loop_type = t as u8;
            }
            Ok(())
        })?,
    )?;
    // GetLooping/GetLoopState (`0x4a71f0`, `0x4a7240`): the names, "UNKNOWN" off the table.
    let names = |state: bool| {
        move |lua: &Lua, this: Table| -> mlua::Result<&'static str> {
            let id = this_id(lua, &this, true)?;
            let model = crate::script::model_mut_of(lua);
            let (v, table) = match model.anims.groups.get(&id) {
                Some(x) if state => (x.loop_state, &LOOP_STATES),
                Some(x) => (x.loop_type, &LOOP_TYPES),
                None => (u8::MAX, &LOOP_TYPES),
            };
            Ok(table.get(usize::from(v)).copied().unwrap_or("UNKNOWN"))
        }
    };
    m.set("GetLooping", lua.create_function(names(false))?)?;
    m.set("GetLoopState", lua.create_function(names(true))?)?;
    // GetMaxOrder (`0x4a7290`): 1-based, so 0 with no animation.
    m.set(
        "GetMaxOrder",
        lua.create_function(|lua, this: Table| {
            let id = this_id(lua, &this, true)?;
            Ok(crate::script::model_mut_of(lua).anims.max_order(id) + 1)
        })?,
    )?;
    // SetInitialOffset (`0x4a72f0`): a near-zero offset is zero (`0x4985a0`).
    m.set(
        "SetInitialOffset",
        lua.create_function(|lua, (this, x, y): (Table, Value, Value)| {
            let id = this_id(lua, &this, true)?;
            let (Some(x), Some(y)) = (number(lua, x)?, number(lua, y)?) else {
                return Err(usage(lua, id, "SetInitialOffset(x, y)"));
            };
            let (x, y) = (x as f32, y as f32);
            let mut model = crate::script::model_mut_of(lua);
            let offset = super::kept_offset(&model, x, y);
            if let Some(g) = model.anims.groups.get_mut(&id) {
                g.initial_offset = offset;
            }
            Ok(())
        })?,
    )?;
    // GetInitialOffset (`0x4a73e0`).
    m.set(
        "GetInitialOffset",
        lua.create_function(|lua, this: Table| {
            let id = this_id(lua, &this, true)?;
            let o = crate::script::model_mut_of(lua)
                .anims
                .groups
                .get(&id)
                .map_or((0.0, 0.0), |g| g.initial_offset);
            Ok((f64::from(o.0), f64::from(o.1)))
        })?,
    )?;
    // GetAnimations (`0x4a7b00`).
    m.set(
        "GetAnimations",
        lua.create_function(|lua, this: Table| {
            let id = this_id(lua, &this, true)?;
            let anims = crate::script::model_mut_of(lua)
                .anims
                .groups
                .get(&id)
                .map(|g| g.anims.clone())
                .unwrap_or_default();
            anims
                .into_iter()
                .map(|a| wrapper(lua, a).map(Value::Table))
                .collect::<mlua::Result<MultiValue>>()
        })?,
    )?;
    m.set(
        "CreateAnimation",
        lua.create_function(
            |lua, (this, kind, name, inherits): (Table, Value, Value, Value)| {
                let id = this_id(lua, &this, true)?;
                let kind = match &kind {
                    Value::String(s) => Kind::from_name(&s.to_str()?),
                    _ => Kind::Plain,
                };
                let name = name_arg(lua, &name, |model| name_base(model, id));
                let template = template_arg(lua, &this, "CreateAnimation", &inherits)?;
                create_anim(lua, id, kind, name, template)
            },
        )?,
    )?;
    Ok(m)
}

fn install_anim_methods(lua: &Lua, type_name: &'static str) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    install_object_methods(lua, &m, type_name)?;
    install_script_methods(lua, &m, false)?;
    let a = |lua: &Lua, this: &Table| this_id(lua, this, false);
    // Play (`0x4a4f40`).
    m.set(
        "Play",
        lua.create_function(move |lua, this: Table| {
            run::anim_play(lua, a(lua, &this)?);
            Ok(())
        })?,
    )?;
    // Pause (`0x4a4f80`).
    m.set(
        "Pause",
        lua.create_function(move |lua, this: Table| {
            run::anim_pause(lua, a(lua, &this)?);
            Ok(())
        })?,
    )?;
    // Stop (`0x4a4fc0`).
    m.set(
        "Stop",
        lua.create_function(move |lua, this: Table| {
            run::anim_stop(lua, a(lua, &this)?, true);
            Ok(())
        })?,
    )?;
    let read = |f: fn(&super::Anim) -> f64| {
        move |lua: &Lua, this: Table| -> mlua::Result<f64> {
            let id = this_id(lua, &this, false)?;
            let model = crate::script::model_mut_of(lua);
            Ok(model.anims.anims.get(&id).map_or(0.0, f))
        }
    };
    let flag = |f: fn(&super::Anim) -> bool| {
        move |lua: &Lua, this: Table| -> mlua::Result<bool> {
            let id = this_id(lua, &this, false)?;
            let model = crate::script::model_mut_of(lua);
            Ok(model.anims.anims.get(&id).is_some_and(f))
        }
    };
    // IsDone (`0x4a5000`).
    m.set(
        "IsDone",
        lua.create_function(flag(|x| x.progress_with_delay >= 1.0))?,
    )?;
    // IsPlaying (`0x4a5060`).
    m.set(
        "IsPlaying",
        lua.create_function(flag(|x| x.play_state == 1))?,
    )?;
    // IsPaused (`0x4a50b0`).
    m.set(
        "IsPaused",
        lua.create_function(flag(|x| x.play_state == 2))?,
    )?;
    // IsStopped (`0x4a5100`).
    m.set(
        "IsStopped",
        lua.create_function(flag(|x| x.play_state == 0))?,
    )?;
    // IsDelaying (`0x4a5150`).
    m.set(
        "IsDelaying",
        lua.create_function(|lua, this: Table| {
            let id = this_id(lua, &this, false)?;
            Ok(run::delaying(lua, id))
        })?,
    )?;
    // GetElapsed (`0x4a5610`).
    m.set(
        "GetElapsed",
        lua.create_function(read(|x| f64::from(x.elapsed)))?,
    )?;
    // GetStartDelay (`0x4a5220`).
    m.set(
        "GetStartDelay",
        lua.create_function(read(|x| f64::from(x.start_delay)))?,
    )?;
    // GetEndDelay (`0x4a52e0`).
    m.set(
        "GetEndDelay",
        lua.create_function(read(|x| f64::from(x.end_delay)))?,
    )?;
    // GetDuration (`0x4a53a0`).
    m.set(
        "GetDuration",
        lua.create_function(read(|x| f64::from(x.duration)))?,
    )?;
    // GetSmoothProgress (`0x4a53e0`).
    m.set(
        "GetSmoothProgress",
        lua.create_function(read(|x| f64::from(x.smooth_progress)))?,
    )?;
    // GetProgress (`0x4a54b0`).
    m.set(
        "GetProgress",
        lua.create_function(read(|x| f64::from(x.progress)))?,
    )?;
    // GetProgressWithDelay (`0x4a5500`).
    m.set(
        "GetProgressWithDelay",
        lua.create_function(read(|x| f64::from(x.progress_with_delay)))?,
    )?;
    // GetMaxFramerate (`0x4a55d0`).
    m.set(
        "GetMaxFramerate",
        lua.create_function(read(|x| f64::from(x.max_framerate)))?,
    )?;
    // GetOrder (`0x4a56f0`): 1-based.
    m.set(
        "GetOrder",
        lua.create_function(|lua, this: Table| {
            let id = this_id(lua, &this, false)?;
            let model = crate::script::model_mut_of(lua);
            Ok(model.anims.anims.get(&id).map_or(0, |x| x.order + 1))
        })?,
    )?;
    // The numeric setters, each re-totalling the group (`0x49ae20`, `0x49ae60`, `0x49aea0`):
    // `0x4a51a0`, `0x4a5260`, `0x4a5320`, `0x4a5430` and `0x4a5550`, in the table's order.
    type Setter = fn(&mut super::Anim, f32);
    let setters: [(&str, &str, Setter); 5] = [
        ("SetStartDelay", "SetStartDelay(delaySec)", |x, v| {
            x.start_delay = v.max(0.0)
        }),
        ("SetEndDelay", "SetEndDelay(delaySec)", |x, v| {
            x.end_delay = v.max(0.0)
        }),
        ("SetDuration", "SetDuration(durationSec)", |x, v| {
            x.duration = v
        }),
        (
            "SetSmoothProgress",
            "SetSmoothProgress(smoothProgress)",
            |x, v| x.smooth_progress = v,
        ),
        (
            "SetMaxFramerate",
            "SetMaxFramerate(framesPerSec)",
            |x, v| set_max_framerate(x, v),
        ),
    ];
    for (method, text, set) in setters {
        m.set(
            method,
            lua.create_function(move |lua, (this, v): (Table, Value)| {
                let id = this_id(lua, &this, false)?;
                let Some(v) = number(lua, v)? else {
                    return Err(usage(lua, id, text));
                };
                let mut model = crate::script::model_mut_of(lua);
                let s = &mut model.anims;
                let group = s.anims.get_mut(&id).map(|x| {
                    set(x, v as f32);
                    x.group
                });
                if let Some(g) = group {
                    s.compute_duration_pub(g);
                }
                Ok(())
            })?,
        )?;
    }
    // SetOrder(order) (`0x4a5660`): 1-based, clamped to 1-100, re-listed on a change (`0x49aec0`).
    m.set(
        "SetOrder",
        lua.create_function(|lua, (this, v): (Table, Value)| {
            let id = this_id(lua, &this, false)?;
            let Some(v) = number(lua, v)? else {
                return Err(usage(lua, id, "SetOrder(order)"));
            };
            let order = v as i64 as i32 - 1;
            let emptied = {
                let mut model = crate::script::model_mut_of(lua);
                let s = &mut model.anims;
                let Some(anim) = s.anims.get_mut(&id) else {
                    return Ok(());
                };
                let old = anim.order;
                anim.order = order.clamp(0, 99);
                let g = anim.group;
                (old != order).then(|| (g, s.relist(g, id)))
            };
            if let Some((g, true)) = emptied {
                sort(lua, g);
            }
            Ok(())
        })?,
    )?;
    // SetSmoothing (`0x4a5740`).
    m.set(
        "SetSmoothing",
        lua.create_function(|lua, (this, v): (Table, Value)| {
            let id = this_id(lua, &this, false)?;
            let Value::String(s) = v else {
                return Err(usage(lua, id, "SetSmoothing(\"smoothingType\")"));
            };
            let s = s.to_str()?.to_string();
            let Some(&(_, i, o)) = SMOOTHING.iter().find(|k| k.0.eq_ignore_ascii_case(&s)) else {
                return Err(mlua::Error::RuntimeError(format!(
                    "{}:SetSmoothing(): Unknown smoothing type specified",
                    name_of(lua, id)
                )));
            };
            if let Some(x) = crate::script::model_mut_of(lua).anims.anims.get_mut(&id) {
                set_smoothing(x, (i, o));
            }
            Ok(())
        })?,
    )?;
    // GetSmoothing (`0x4a5810`): the name of the weights, "UNKNOWN" off the table.
    m.set(
        "GetSmoothing",
        lua.create_function(|lua, this: Table| {
            let id = this_id(lua, &this, false)?;
            let w = crate::script::model_mut_of(lua)
                .anims
                .anims
                .get(&id)
                .and_then(|x| x.smoothing)
                .unwrap_or((0.0, 0.0));
            let name = SMOOTHING
                .iter()
                .find(|k| (w.0 - k.1).abs() < 0.001 && (w.1 - k.2).abs() < 0.001)
                .map_or("UNKNOWN", |k| k.0);
            Ok(name)
        })?,
    )?;
    // GetRegionParent (`0x4a5a70`): the group's owner.
    m.set(
        "GetRegionParent",
        lua.create_function(|lua, this: Table| {
            let id = this_id(lua, &this, false)?;
            let owner = {
                let model = crate::script::model_mut_of(lua);
                model
                    .anims
                    .anims
                    .get(&id)
                    .and_then(|a| model.anims.groups.get(&a.group))
                    .map(|g| g.owner)
            };
            owner.map(|o| owner_wrapper(lua, o)).transpose()
        })?,
    )?;
    super::path::install_anim_set_parent(lua, &m)?;
    match type_name {
        "Path" => super::path::install_path_methods(lua, &m)?,
        "Alpha" => install_alpha(lua, &m)?,
        "Translation" => install_translation(lua, &m)?,
        "Rotation" => install_rotation(lua, &m)?,
        "Scale" => install_scale(lua, &m)?,
        _ => {}
    }
    Ok(m)
}

fn with_kind<R>(lua: &Lua, this: &Table, f: impl FnOnce(&mut Kind) -> R) -> mlua::Result<R> {
    let id = this_id(lua, this, false)?;
    let mut model = crate::script::model_mut_of(lua);
    let a = model
        .anims
        .anims
        .get_mut(&id)
        .ok_or_else(|| mlua::Error::runtime("not an animation object"))?;
    Ok(f(&mut a.kind))
}

/// `SetChange(change)`/`GetChange()` (`0x4982e0`): stored as a byte step, read back over 255.
fn install_alpha(lua: &Lua, m: &Table) -> mlua::Result<()> {
    m.set(
        "SetChange",
        lua.create_function(|lua, (this, v): (Table, Value)| {
            let id = this_id(lua, &this, false)?;
            let Some(v) = number(lua, v)? else {
                return Err(usage(lua, id, "SetChange(change)"));
            };
            let step = ((v as f32).clamp(-1.0, 1.0) * 255.0) as i16;
            with_kind(lua, &this, |k| *k = Kind::Alpha(step))
        })?,
    )?;
    m.set(
        "GetChange",
        lua.create_function(|lua, this: Table| {
            with_kind(lua, &this, |k| match k {
                Kind::Alpha(s) => f64::from(*s) / 255.0,
                _ => 0.0,
            })
        })?,
    )?;
    Ok(())
}

/// `SetOffset(x, y)`/`GetOffset()` (`0x497ff0`): a near-zero offset is zero.
fn install_translation(lua: &Lua, m: &Table) -> mlua::Result<()> {
    m.set(
        "SetOffset",
        lua.create_function(|lua, (this, x, y): (Table, Value, Value)| {
            let id = this_id(lua, &this, false)?;
            let (Some(x), Some(y)) = (number(lua, x)?, number(lua, y)?) else {
                return Err(usage(lua, id, "SetOffset(x, y)"));
            };
            let (x, y) = (x as f32, y as f32);
            let o = super::kept_offset(&crate::script::model_mut_of(lua), x, y);
            with_kind(lua, &this, |k| *k = Kind::Translation(o.0, o.1))
        })?,
    )?;
    m.set(
        "GetOffset",
        lua.create_function(|lua, this: Table| {
            with_kind(lua, &this, |k| match k {
                Kind::Translation(x, y) => (f64::from(*x), f64::from(*y)),
                _ => (0.0, 0.0),
            })
        })?,
    )?;
    Ok(())
}

/// `SetOrigin`/`GetOrigin` of a rotation and a scale, the point by name or CENTER (`0x4a4ba0`).
fn origin_methods(lua: &Lua, m: &Table) -> mlua::Result<()> {
    m.set(
        "SetOrigin",
        lua.create_function(|lua, (this, p, x, y): (Table, Value, Value, Value)| {
            let id = this_id(lua, &this, false)?;
            // `0x4a61f0`: a string and two numbers, else the usage error.
            let (Some(p), Some(x), Some(y)) =
                (lua.coerce_string(p)?, number(lua, x)?, number(lua, y)?)
            else {
                return Err(usage(lua, id, "SetOrigin(point, offsetX, offsetY)"));
            };
            let point = crate::script::object::point_from_str(&p.to_string_lossy())
                .map(crate::script::object::point_name)
                .unwrap_or("CENTER");
            let (x, y) = (x as f32, y as f32);
            let origin = OriginPoint { point, x, y };
            with_kind(lua, &this, |k| match k {
                Kind::Rotation(_, o) | Kind::Scale(_, _, o) => *o = origin,
                _ => {}
            })
        })?,
    )?;
    m.set(
        "GetOrigin",
        lua.create_function(|lua, this: Table| {
            with_kind(lua, &this, |k| match k {
                Kind::Rotation(_, o) | Kind::Scale(_, _, o) => {
                    (o.point, f64::from(o.x), f64::from(o.y))
                }
                _ => ("CENTER", 0.0, 0.0),
            })
        })?,
    )?;
    Ok(())
}

fn install_rotation(lua: &Lua, m: &Table) -> mlua::Result<()> {
    origin_methods(lua, m)?;
    let set = |to_rad: fn(f64) -> f64, signature: &'static str| {
        move |lua: &Lua, (this, v): (Table, Value)| -> mlua::Result<()> {
            let id = this_id(lua, &this, false)?;
            let Some(v) = number(lua, v)? else {
                return Err(usage(lua, id, signature));
            };
            with_kind(lua, &this, |k| {
                if let Kind::Rotation(r, _) = k {
                    *r = to_rad(v) as f32;
                }
            })
        }
    };
    let get = |from_rad: fn(f64) -> f64| {
        move |lua: &Lua, this: Table| -> mlua::Result<f64> {
            with_kind(lua, &this, |k| match k {
                Kind::Rotation(r, _) => from_rad(f64::from(*r)),
                _ => 0.0,
            })
        }
    };
    // `0x4a6340`, `0x4a6410`.
    m.set(
        "SetDegrees",
        lua.create_function(set(f64::to_radians, "SetDegrees(degrees)"))?,
    )?;
    m.set(
        "SetRadians",
        lua.create_function(set(|v| v, "SetRadians(radians)"))?,
    )?;
    m.set("GetDegrees", lua.create_function(get(f64::to_degrees))?)?;
    m.set("GetRadians", lua.create_function(get(|v| v))?)?;
    Ok(())
}

fn install_scale(lua: &Lua, m: &Table) -> mlua::Result<()> {
    origin_methods(lua, m)?;
    m.set(
        "SetScale",
        lua.create_function(|lua, (this, x, y): (Table, Value, Value)| {
            let id = this_id(lua, &this, false)?;
            // `0x4a6650`.
            let (Some(x), Some(y)) = (number(lua, x)?, number(lua, y)?) else {
                return Err(usage(lua, id, "SetScale(x, y)"));
            };
            with_kind(lua, &this, |k| {
                if let Kind::Scale(sx, sy, _) = k {
                    (*sx, *sy) = (super::scale_factor(x as f32), super::scale_factor(y as f32));
                }
            })
        })?,
    )?;
    m.set(
        "GetScale",
        lua.create_function(|lua, this: Table| {
            with_kind(lua, &this, |k| match k {
                Kind::Scale(x, y, _) => (f64::from(*x), f64::from(*y)),
                _ => (1.0, 1.0),
            })
        })?,
    )?;
    Ok(())
}

/// The Region-map animation verbs (`0xac1520`), one arm per side of the shared map.
pub(in crate::script) fn install_region_verbs(
    lua: &Lua,
    m: &Table,
    side: crate::script::region_map::Side,
) -> mlua::Result<()> {
    use crate::script::region_map::set_shared;
    set_shared(
        lua,
        m,
        side,
        "CreateAnimationGroup",
        // `CreateAnimationGroup([name [, inherits]])` (`0x49e350`): the template's `OnLoad` runs
        // before the call returns.
        |lua, (this, name, inherits): (Table, Value, Value)| {
            let owner = owner_of(lua, &this)?;
            let name = name_arg(lua, &name, |model| owner_name_base(model, owner));
            let template = template_arg(lua, &this, "CreateAnimationGroup", &inherits)?;
            let group = create_group(lua, owner, name)?;
            if let Some(template) = template {
                apply_group_template(lua, &this, &group, &template)?.publish(lua);
            }
            Ok(group)
        },
    )?;
    set_shared(lua, m, side, "GetAnimationGroups", |lua, this: Table| {
        let owner = owner_of(lua, &this)?;
        let groups = crate::script::model_mut_of(lua).anims.groups_of(owner);
        groups
            .into_iter()
            .map(|g| wrapper(lua, g).map(Value::Table))
            .collect::<mlua::Result<MultiValue>>()
    })?;
    set_shared(lua, m, side, "StopAnimating", |lua, this: Table| {
        let owner = owner_of(lua, &this)?;
        run::stop_animating(lua, owner);
        Ok(())
    })?;
    Ok(())
}

/// Register the registry tables and the method tables (`__index` the table itself).
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.set_named_registry_value(REG_WRAPPERS, lua.create_table()?)?;
    lua.set_named_registry_value(REG_SCRIPTS, lua.create_table()?)?;
    let meta = |methods: Table| -> mlua::Result<Table> {
        let t = lua.create_table()?;
        t.set("__index", methods)?;
        Ok(t)
    };
    lua.set_named_registry_value(REG_GROUP_META, meta(install_group_methods(lua)?)?)?;
    let metas = lua.create_table()?;
    for kind in [
        "Animation",
        "Alpha",
        "Translation",
        "Rotation",
        "Scale",
        "Path",
    ] {
        metas.set(kind, meta(install_anim_methods(lua, kind)?)?)?;
    }
    lua.set_named_registry_value(REG_ANIM_META, metas)?;
    super::path::install_point_meta(lua)?;
    let _ = (LOOP_STATES, NONE);
    Ok(())
}
