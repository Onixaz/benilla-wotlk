//! The Region method map: the names of the reference's Region table, each one callable that works
//! on a Frame, a Texture or a FontString.
//!
//! Each widget class owns a flat method table whose lookup, on a miss, tail-calls its base's:
//!
//! ```text
//! Region      (21)  lookup, the root
//! Frame       (68)  lookup → Region
//! Texture     (22)  lookup → Region
//! FontString  (32)  lookup → Region
//! ```
//!
//! Frame re-registers none of them, so `WorldFrame.GetHeight` is the function
//! `someTexture:GetHeight()` resolves to, and addons pull a method off one widget to apply to
//! another. Each name is one function that resolves the receiver and hands the call to that kind's
//! arm, as the reference calls a vtable slot the font string class overrides; it goes into every
//! table the chain reaches, so `WorldFrame.GetHeight == someTexture.GetHeight` holds.
//!
//! Exactly these: `Show`, `Hide`, `SetAlpha` and the like are per class (`SetAlpha` is on Frame),
//! so `WorldFrame.Show(someTexture)` fails, as in the reference.

use std::collections::HashMap;
use std::rc::Rc;

use mlua::{FromLuaMulti, IntoLuaMulti, Lua, MultiValue, Table, Value};

use super::object::decode_id;
use super::{
    REGION_MAP_METHODS, REG_FONTSTRING_METHODS, REG_FRAME_METHODS, REG_REGION_METHODS,
    REG_TEXTURE_METHODS, REG_TITLE_METHODS,
};

/// Which side of the object model a wrapper's `T[0]` id names; ids share one counter
/// ([`Model::next_id`]), so a region id is never a frame's.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Side {
    Frame,
    Region,
}

/// `Err` for a table that is no widget wrapper; `Ok(None)` for a wrapper whose widget is gone.
fn side_of(lua: &Lua, this: &Table) -> mlua::Result<Option<Side>> {
    let id = decode_id(this)?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    Ok(if model.id_to_frame.contains_key(&id) {
        Some(Side::Frame)
    } else if model.id_to_region.contains_key(&id) {
        Some(Side::Region)
    } else {
        None
    })
}

/// One side's implementation of one Region-map name, erased to the variadic ABI so dispatch is a plain
/// Rust call: a `Function::call` would re-enter Lua through a `lua_pcall` on the hottest verbs.
/// Built only by [`set_shared`], it converts arguments exactly as `create_function` does.
pub(super) type Arm = Rc<dyn Fn(&Lua, MultiValue) -> mlua::Result<MultiValue>>;

/// The arms the method-table installers register, held in `app_data` from [`open_arms`] until
/// [`install`] consumes them.
#[derive(Default)]
pub(super) struct Arms(HashMap<(Side, &'static str), Arm>);

/// Register one of the [`REGION_MAP_METHODS`] into its side's table and record its arm; [`install`]
/// fails if a name lacks either arm. The entry written here keeps the tables complete until
/// [`install`] replaces it, since the leaf tables are copied from the region table meanwhile.
pub(super) fn set_shared<A, R, F>(
    lua: &Lua,
    m: &Table,
    side: Side,
    name: &'static str,
    f: F,
) -> mlua::Result<()>
where
    A: FromLuaMulti + 'static,
    R: IntoLuaMulti + 'static,
    F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
{
    // The layout verbs behind the protected gate (`0x49cbd0`, `0x49d480`, `0x49d620`, `0x49d7a0`,
    // `0x49db10`, `0x49de40`, `0x49e010`): refused, nothing runs and nothing returns.
    let gated = matches!(
        name,
        "SetParent"
            | "SetWidth"
            | "SetHeight"
            | "SetSize"
            | "SetPoint"
            | "SetAllPoints"
            | "ClearAllPoints"
    );
    let arm: Arm = Rc::new(move |lua, args| {
        if gated && !super::taint::gate_args(lua, &args)? {
            return Ok(MultiValue::new());
        }
        f(lua, A::from_lua_multi(args, lua)?)?.into_lua_multi(lua)
    });
    let entry = arm.clone();
    m.set(
        name,
        lua.create_function(move |lua, args: MultiValue| entry(lua, args))?,
    )?;
    lua.app_data_mut::<Arms>()
        .expect("Region-map arms — installed by `super::object::install`")
        .0
        .insert((side, name), arm);
    Ok(())
}

/// Each side's `SetWidth` and `SetHeight` arms, kept past [`install`] for `SetSize`, which sets
/// both axes natively, as `0x49d7a0` does with one virtual call on the object (slot `+0x24`, base
/// `0x489fc0`), never through a Lua override on the wrapper, and with no lookup back through Lua.
pub(super) struct SizeArms {
    frame: (Arm, Arm),
    region: (Arm, Arm),
}

/// `SetSize`'s two axes on `this`: its kind's `SetWidth(this, w)`, then `SetHeight(this, h)`.
pub(super) fn set_size_axes(lua: &Lua, this: &Table, w: f64, h: f64) -> mlua::Result<()> {
    let (set_w, set_h) = {
        let arms = lua
            .app_data_ref::<SizeArms>()
            .expect("size arms — kept by `install`");
        match side_of(lua, this)? {
            Some(Side::Frame) => arms.frame.clone(),
            Some(Side::Region) => arms.region.clone(),
            None => return Err(mlua::Error::runtime("stale or invalid widget handle")),
        }
    };
    let args = |v: f64| MultiValue::from_iter([Value::Table(this.clone()), Value::Number(v)]);
    set_w(lua, args(w))?;
    set_h(lua, args(h))?;
    Ok(())
}

/// Open the arm collection, before either method table is built.
pub(super) fn open_arms(lua: &Lua) {
    lua.set_app_data(Arms::default());
}

/// Replace each Region-map name in every table the chain reaches with one function that dispatches on
/// the receiver. Runs after `region::install` and `install_frame_methods` have built the tables.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let frame: Table = lua.named_registry_value(REG_FRAME_METHODS)?;
    let region: Table = lua.named_registry_value(REG_REGION_METHODS)?;
    let leaves: Vec<Table> = [
        REG_TEXTURE_METHODS,
        REG_FONTSTRING_METHODS,
        REG_TITLE_METHODS,
    ]
    .into_iter()
    .map(|k| lua.named_registry_value::<Table>(k))
    .collect::<mlua::Result<_>>()?;

    let arms = lua
        .remove_app_data::<Arms>()
        .expect("Region-map arms — opened by `open_arms`");
    let size_arm = |side: Side, name: &'static str| -> mlua::Result<Arm> {
        arms.0
            .get(&(side, name))
            .cloned()
            .ok_or_else(|| mlua::Error::runtime(format!("Region map: no {name} arm")))
    };
    lua.set_app_data(SizeArms {
        frame: (
            size_arm(Side::Frame, "SetWidth")?,
            size_arm(Side::Frame, "SetHeight")?,
        ),
        region: (
            size_arm(Side::Region, "SetWidth")?,
            size_arm(Side::Region, "SetHeight")?,
        ),
    });

    for name in REGION_MAP_METHODS {
        // The reference gives every widget all of them, so a missing arm fails here, not at an addon.
        let arm = |side: Side, which: &str| -> mlua::Result<Arm> {
            arms.0.get(&(side, name)).cloned().ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "Region map: the {which} side never registered {name} through `set_shared`"
                ))
            })
        };
        let on_frame = arm(Side::Frame, "FRAME")?;
        let on_region = arm(Side::Region, "REGION")?;
        let shared = lua.create_function(move |lua, args: MultiValue| {
            // The receiver is argument 1, borrowed: a `Value::Table` clone would register a second
            // ref-thread reference on the hottest verbs.
            let side = {
                let Some(Value::Table(this)) = args.iter().next() else {
                    return Err(mlua::Error::runtime(
                        "expected a frame or region as the first argument",
                    ));
                };
                side_of(lua, this)?
            };
            match side {
                Some(Side::Frame) => on_frame(lua, args),
                Some(Side::Region) => on_region(lua, args),
                // A wrapper whose widget is gone: one message, since its kind is unknown.
                None => Err(mlua::Error::runtime("stale or invalid widget handle")),
            }
        })?;
        frame.set(name, shared.clone())?;
        region.set(name, shared.clone())?;
        for leaf in &leaves {
            leaf.set(name, shared.clone())?;
        }
    }
    Ok(())
}
