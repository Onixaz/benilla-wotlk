//! The `StatusBar` methods. The fill is a left-anchored crop, the art sliced and never squeezed:
//! `SetValue` sets the UV's `u1` to the fill fraction and the right edge with it, applied at
//! extract. Only StatusBar frames answer these, so a duck-typing addon sees nil on every other
//! kind.

use mlua::{Lua, MultiValue, Table, Value};

use super::object::{draw_layer_from_str, frame_handle_of};
use super::region::region_wrapper;
use super::{event, RegionData, TexCoords};
use crate::order::DrawLayer;
use crate::widget::{KindState, RegionKind, StatusBarState};

/// Registry key of the StatusBar method table.
pub(super) const REG_STATUSBAR_METHODS: &str = "__benilla_statusbar_methods";

/// Run `f` over a frame's StatusBar state; errors on any other receiver, since the method table
/// is a plain Lua value a caller can misapply.
fn with_bar<T>(
    lua: &Lua,
    this: &Table,
    f: impl FnOnce(&mut StatusBarState) -> T,
) -> mlua::Result<T> {
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    let frame = model
        .arena
        .frame_mut(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
    match &mut frame.kind_state {
        KindState::StatusBar(sb) => Ok(f(sb)),
        _ => Err(mlua::Error::runtime("not a StatusBar")),
    }
}

/// The value setter's write (`0x961890`): gated on a range, clamped, skipped only when equal to a set value; `Some` when stored.
fn store_value(sb: &mut StatusBarState, v: f32) -> Option<f32> {
    if !sb.range_set {
        return None;
    }
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    let clamped = if !(v <= sb.max) {
        sb.max
    } else if v < sb.min {
        sb.min
    } else {
        v
    };
    if sb.value_set && clamped == sb.value {
        return None;
    }
    sb.value = clamped;
    sb.value_set = true;
    Some(clamped)
}

/// A new range re-applies the held value only when one was set (`0x96185e`-`0x96187b`).
fn reapply_value(sb: &mut StatusBarState) -> Option<f32> {
    if sb.value_set {
        store_value(sb, sb.value)
    } else {
        None
    }
}

/// Get or create the bar texture region, `ARTWORK` by default as in the reference; `layer`
/// re-layers an existing one.
fn ensure_bar(lua: &Lua, this: &Table, layer: Option<DrawLayer>) -> mlua::Result<u32> {
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);

    let existing = match &model
        .arena
        .frame(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?
        .kind_state
    {
        KindState::StatusBar(sb) => sb.bar,
        _ => return Err(mlua::Error::runtime("not a StatusBar")),
    };

    let rh = match existing {
        Some(rh) => {
            if let (Some(l), Some(region)) = (layer, model.arena.region_mut(rh)) {
                region.draw_layer = l;
            }
            rh
        }
        None => {
            let rh = model
                .arena
                .create_region(
                    h,
                    RegionKind::Texture,
                    layer.unwrap_or(DrawLayer::Artwork),
                    0,
                )
                .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
            model.region_data.insert(rh, RegionData::default());
            model.region_id(rh); // unanchored, no layout node until something anchors it
            if let Some(frame) = model.arena.frame_mut(h) {
                if let KindState::StatusBar(sb) = &mut frame.kind_state {
                    sb.bar = Some(rh);
                }
            }
            rh
        }
    };
    Ok(model.region_id(rh))
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;

    m.set(
        "SetMinMaxValues",
        lua.create_function(|lua, (this, min, max): (Table, Value, Value)| {
            let (Some(min), Some(max)) = (lua.coerce_number(min)?, lua.coerce_number(max)?) else {
                return Err(usage_error(lua, &this));
            };
            // The binding (`0x9713c0`) bounds both and their spread; XML takes the same two lines.
            if let Some(message) = range_error(min, max) {
                return Err(mlua::Error::runtime(message));
            }
            set_min_max(lua, &this, min as f32, max as f32)
        })?,
    )?;
    m.set(
        "GetMinMaxValues",
        lua.create_function(|lua, this: Table| with_bar(lua, &this, |sb| (sb.min, sb.max)))?,
    )?;
    m.set(
        "SetValue",
        lua.create_function(|lua, (this, v): (Table, f32)| set_value(lua, &this, v))?,
    )?;
    m.set(
        "GetValue",
        lua.create_function(|lua, this: Table| with_bar(lua, &this, |sb| sb.value))?,
    )?;
    m.set(
        "SetOrientation",
        lua.create_function(|lua, (this, o): (Table, String)| {
            let vertical = match o.to_ascii_uppercase().as_str() {
                "HORIZONTAL" => false,
                "VERTICAL" => true,
                _ => {
                    return Err(mlua::Error::runtime(format!(
                        "SetOrientation: unknown orientation '{o}'"
                    )))
                }
            };
            with_bar(lua, &this, |sb| sb.vertical = vertical)
        })?,
    )?;
    // SetRotatesTexture(flag) (`0x9719d0` → `0x961d70`): the boolean argument (`0x815500`, an
    // absent one off) into bit `0x8`; on maps the bar texture a quarter turn (UL `(0,1)`, LL
    // `(1,1)`, UR `(0,0)`, LR `(1,0)`), off resets it to the whole texture. GetRotatesTexture
    // (`0x971970`) answers 1 or nil.
    m.set(
        "SetRotatesTexture",
        lua.create_function(|lua, args: MultiValue| {
            let Some(Value::Table(this)) = args.front() else {
                return Err(mlua::Error::runtime("expected a StatusBar"));
            };
            let on = crate::script::binding_abi::bool_or_default(args.get(1), false);
            let bar = with_bar(lua, this, |sb| {
                sb.rotates_texture = on;
                sb.bar
            })?;
            if let Some(rh) = bar {
                let coords = if on {
                    TexCoords::Corners([[0.0, 1.0], [0.0, 0.0], [1.0, 0.0], [1.0, 1.0]])
                } else {
                    TexCoords::Rect([0.0, 1.0, 0.0, 1.0])
                };
                let mut model = crate::script::model_mut_of(lua);
                model
                    .paint_mut(&[crate::order::ZTarget::Region(rh)])
                    .region_data
                    .entry(rh)
                    .or_default()
                    .tex_coords = Some(coords);
            }
            Ok(())
        })?,
    )?;
    m.set(
        "GetRotatesTexture",
        lua.create_function(|lua, this: Table| {
            let on = with_bar(lua, &this, |sb| sb.rotates_texture)?;
            Ok(crate::script::binding_abi::flag(on))
        })?,
    )?;
    m.set(
        "GetOrientation",
        lua.create_function(|lua, this: Table| {
            let v = with_bar(lua, &this, |sb| sb.vertical)?;
            Ok(if v { "VERTICAL" } else { "HORIZONTAL" }.to_string())
        })?,
    )?;

    // A region's two `SetTexture` forms, `(path [, layer])` and `(r, g, b [, a])`, on the bar.
    m.set(
        "SetStatusBarTexture",
        lua.create_function(
            |lua, (this, a1, a2, a3, a4): (Table, Value, Value, Value, Value)| {
                let layer = match &a2 {
                    Value::String(s) => s.to_str().ok().and_then(|l| draw_layer_from_str(&l)),
                    _ => None,
                };
                let id = ensure_bar(lua, &this, layer)?;
                let rh = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    *model.id_to_region.get(&id).expect("bar region id")
                };
                let mut model = crate::script::model_mut_of(lua);
                let data = model.region_data.entry(rh).or_default();
                match &a1 {
                    Value::String(s) => {
                        data.texture = Some(s.to_str()?.to_string());
                        data.fill = None;
                    }
                    // A solid fill and a path clear each other; `SetStatusBarColor` is a separate
                    // tint that multiplies either.
                    Value::Number(_) | Value::Integer(_) => {
                        data.texture = None;
                        data.fill = Some([
                            num_f32(&a1),
                            num_f32(&a2),
                            num_f32(&a3),
                            match &a4 {
                                Value::Nil => 1.0,
                                v => num_f32(v),
                            },
                        ]);
                    }
                    _ => {}
                }
                Ok(())
            },
        )?,
    )?;
    m.set(
        "GetStatusBarTexture",
        lua.create_function(|lua, this: Table| {
            let bar = with_bar(lua, &this, |sb| sb.bar)?;
            let id = {
                let mut model = crate::script::model_mut_of(lua);
                bar.map(|rh| model.region_id(rh))
            };
            match id {
                Some(id) => Ok(Value::Table(region_wrapper(lua, id)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    // The reference reads r, g, b by a bare `lua_tonumber`, so nil, a table or a non-numeric string
    // is 0.0 and the call never raises (a numeric string also reads 0.0 here). Stock hands colour
    // setters nils: `QuestLogFrame.lua:337` passes three to `SetVertexColor`.
    m.set(
        "SetStatusBarColor",
        lua.create_function(
            |lua, (this, r, g, b, a): (Table, Value, Value, Value, Option<f32>)| {
                let (r, g, b) = (
                    crate::script::object::as_f32(&r),
                    crate::script::object::as_f32(&g),
                    crate::script::object::as_f32(&b),
                );
                let id = ensure_bar(lua, &this, None)?;
                let mut model = crate::script::model_mut_of(lua);
                let rh = *model.id_to_region.get(&id).expect("bar region id");
                model.region_data.entry(rh).or_default().vertex_color =
                    Some([r, g, b, a.unwrap_or(1.0)]);
                Ok(())
            },
        )?,
    )?;
    m.set(
        "GetStatusBarColor",
        lua.create_function(|lua, this: Table| {
            let bar = with_bar(lua, &this, |sb| sb.bar)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let c = bar
                .and_then(|rh| model.region_data.get(&rh))
                .and_then(|d| d.vertex_color)
                .unwrap_or([1.0, 1.0, 1.0, 1.0]);
            Ok((c[0], c[1], c[2], c[3]))
        })?,
    )?;

    lua.set_named_registry_value(REG_STATUSBAR_METHODS, m)?;
    Ok(())
}

/// The binding's and the XML load's bound on a StatusBar's range.
pub(crate) fn range_error(min: f64, max: f64) -> Option<&'static str> {
    const LIMIT: f64 = 1.0e12;
    if !(-LIMIT..=LIMIT).contains(&min) || !(-LIMIT..=LIMIT).contains(&max) {
        Some("Min or Max out of range") // `0xaa1794`
    } else if max - min > LIMIT {
        Some("Min and Max too far apart") // `0xaa17ac`
    } else {
        None
    }
}

/// `Usage: <name>:SetMinMaxValues(min, max)` (`0xaa1770`), shared by the StatusBar and Slider.
pub(super) fn usage_error(lua: &Lua, this: &Table) -> mlua::Error {
    let name = frame_handle_of(lua, this).ok().and_then(|h| {
        let model = crate::script::model_mut_of(lua);
        model.arena.frame(h).and_then(|f| f.name.clone())
    });
    mlua::Error::runtime(format!(
        "Usage: {}:SetMinMaxValues(min, max)",
        name.as_deref().unwrap_or("<unnamed>")
    ))
}

/// The range setter's write (`0x961819`-`0x961853`): `false` when the bar already holds the pair.
fn store_range(sb: &mut StatusBarState, min: f32, max: f32) -> bool {
    if sb.range_set && (sb.min, sb.max) == (min, max) {
        return false;
    }
    (sb.min, sb.max) = (min, max);
    sb.range_set = true;
    true
}

/// The setter (`0x961800`) past the binding's checks: a reversed pair clamps to `min = max`; an
/// unchanged range (`0x961819`) fires nothing and leaves the value, a new one fires
/// `OnMinMaxChanged` (`0x961859`) with the value still as held, then re-sets the held value
/// (`0x96187b`), which fires `OnValueChanged` when the new range clamps it.
pub(crate) fn set_min_max(lua: &Lua, this: &Table, min: f32, max: f32) -> mlua::Result<()> {
    let min = min.min(max);
    if !with_bar(lua, this, |sb| store_range(sb, min, max))? {
        return Ok(());
    }
    fire_min_max_changed(lua, this, Some((min, max)))?;
    let changed = with_bar(lua, this, reapply_value)?;
    fire_value_changed(lua, this, changed)
}

/// The setter (`0x961890`): [`store_value`], then `OnValueChanged` when it stored (`0x96192c`).
fn set_value(lua: &Lua, this: &Table, v: f32) -> mlua::Result<()> {
    let changed = with_bar(lua, this, |sb| store_value(sb, v))?;
    fire_value_changed(lua, this, changed)
}

/// An engine caller's `SetMinMaxValues` on `bar` (`0x961800`): the range lands at once and its
/// scripts ([`range_scripts`]) run right after, or at the raise while a host step holds the VM in
/// turn.
pub(crate) fn engine_set_min_max(lua: &Lua, bar: crate::widget::FrameHandle, min: f32, max: f32) {
    let min = min.min(max);
    if engine_bar(lua, bar, |sb| store_range(sb, min, max)) == Some(true) {
        super::world_loan::lua_in_turn_or_now(lua, move |lua| range_scripts(lua, bar, min, max));
    }
}

/// A new range's scripts on an engine-moved bar: `OnMinMaxChanged` with the value still as held
/// (`0x961859`), then the held value re-set and its `OnValueChanged` when the range clamps it
/// (`0x96185e`-`0x96187b`).
fn range_scripts(lua: &Lua, bar: crate::widget::FrameHandle, min: f32, max: f32) {
    let id = crate::script::model_mut_of(lua).frame_id(bar);
    if let Err(e) = event::fire_widget_handler(
        lua,
        id,
        "OnMinMaxChanged",
        vec![Value::Number(f64::from(min)), Value::Number(f64::from(max))],
    ) {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
    if let Some(value) = engine_bar(lua, bar, reapply_value).flatten() {
        fire_engine_value_changed(lua, bar, value);
    }
}

/// An engine caller's `SetValue` on `bar` (`0x961890`): [`store_value`] at once, its `OnValueChanged` right after or at the raise.
pub(crate) fn engine_set_value(lua: &Lua, bar: crate::widget::FrameHandle, v: f32) {
    if let Some(value) = engine_bar(lua, bar, |sb| store_value(sb, v)).flatten() {
        super::world_loan::lua_in_turn_or_now(lua, move |lua| {
            fire_engine_value_changed(lua, bar, value);
        });
    }
}

/// An engine step's range then value on `bar`, each script run in the call with no model borrow held: the plate bar's load, the range set at `0x9902e4` (`0x961800`, [`range_scripts`]) and the value set at `0x990300` (`0x961890`), silent when the bar already holds the clamped value (`0x9618dd`-`0x9618ea`); the plate cast bar's reset (`0x98f648`, `0x98f661`) and write (`0x98f071`, `0x98f08b`) are the same pair.
pub(super) fn engine_load(lua: &Lua, bar: crate::widget::FrameHandle, min: f32, max: f32, v: f32) {
    let min = min.min(max);
    if engine_bar(lua, bar, |sb| store_range(sb, min, max)) == Some(true) {
        range_scripts(lua, bar, min, max);
    }
    engine_value(lua, bar, v);
}

/// An engine step's value on `bar`, its script run in the call with no model borrow held (`0x961890`): the plate cast bar's per-frame value (`0x98edfe`).
pub(super) fn engine_value(lua: &Lua, bar: crate::widget::FrameHandle, v: f32) {
    if let Some(value) = engine_bar(lua, bar, |sb| store_value(sb, v)).flatten() {
        fire_engine_value_changed(lua, bar, value);
    }
}

/// Run `f` over `bar`'s StatusBar state, `None` when it is no StatusBar.
fn engine_bar<T>(
    lua: &Lua,
    bar: crate::widget::FrameHandle,
    f: impl FnOnce(&mut StatusBarState) -> T,
) -> Option<T> {
    let mut model = crate::script::model_mut_of(lua);
    match &mut model.arena.frame_mut(bar)?.kind_state {
        KindState::StatusBar(sb) => Some(f(sb)),
        _ => None,
    }
}

/// Fire `OnMinMaxChanged(min, max)` when `range` carries a new range: the StatusBar's (slot
/// `+0x2bc`, `0x961560`) and the Slider's (`+0x2c0`, `0x96bbb0`), each run by its
/// `SetMinMaxValues` only when the pair changed or was never set (`0x961819`, `0x96c484`), and
/// with no load guard. Errors are recorded in [`Model::errors`].
pub(super) fn fire_min_max_changed(
    lua: &Lua,
    this: &Table,
    range: Option<(f32, f32)>,
) -> mlua::Result<()> {
    let Some((min, max)) = range else {
        return Ok(());
    };
    let id = {
        let h = frame_handle_of(lua, this)?;
        let mut model = crate::script::model_mut_of(lua);
        model.frame_id(h)
    };
    if let Err(e) = event::fire_widget_handler(
        lua,
        id,
        "OnMinMaxChanged",
        vec![Value::Number(f64::from(min)), Value::Number(f64::from(max))],
    ) {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
    Ok(())
}

/// Fire `OnValueChanged` (the StatusBar's script slot, `+0x32c`) for a changed value, outside any
/// model borrow.
fn fire_value_changed(lua: &Lua, this: &Table, changed: Option<f32>) -> mlua::Result<()> {
    let Some(value) = changed else { return Ok(()) };
    let id = {
        let h = frame_handle_of(lua, this)?;
        let mut model = crate::script::model_mut_of(lua);
        model.frame_id(h)
    };
    if let Err(e) = event::fire_widget_handler(
        lua,
        id,
        "OnValueChanged",
        vec![Value::Number(f64::from(value))],
    ) {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
    Ok(())
}

/// `OnValueChanged` for a bar the engine moved, the nameplate health bars: the reference re-sets
/// them from a GUID-watch callback on every server update, and that `SetValue` fires the script as
/// any other does.
pub(super) fn fire_engine_value_changed(lua: &Lua, bar: crate::widget::FrameHandle, value: f32) {
    let id = {
        let mut model = crate::script::model_mut_of(lua);
        model.frame_id(bar)
    };
    if let Err(e) = event::fire_widget_handler(
        lua,
        id,
        "OnValueChanged",
        vec![Value::Number(f64::from(value))],
    ) {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
}

fn num_f32(v: &Value) -> f32 {
    match v {
        Value::Number(n) => *n as f32,
        Value::Integer(i) => *i as f32,
        _ => 0.0,
    }
}
