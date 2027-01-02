//! The script object model, frame side: `CreateFrame`, the frame wrappers and metatables, and the
//! shared frame methods; the region side is [`super::region`].
//!
//! A frame's Lua value is a table `T` with `T[0] = lightuserdata(id)`, cached by id and published
//! to `_G` by name without overwriting; its metatable is its kind's ([`frame_meta_for`]). Every
//! table lives in the Lua registry under a named key, and Rust holds none across calls (the
//! MAXCSTACK discipline).

use std::ffi::c_void;

use mlua::{LightUserData, Lua, ObjectLike, Table, Value};

use super::binding_abi::optional_string;
use super::glue::VmKind;
use super::{Model, REG_FRAME_META, REG_FRAME_METHODS, REG_SCRIPTS, REG_WRAPPERS};
use crate::layout::Point;
use crate::order::{DrawLayer, Strata};
use crate::widget::{FrameHandle, FrameKind, KindState};

// The frame method clusters, split out for size.
pub(crate) mod anchor_args;
pub(crate) mod attributes;
pub(crate) mod events_regions;
mod frame_state;
pub(crate) mod layout_methods;
pub(crate) mod mouse_over;
pub(crate) mod protection;
pub(crate) use layout_methods::eff_scale;
pub(crate) mod movable;
pub(crate) mod toplevel;
pub(crate) use layout_methods::{anchor_bits_eq, anchor_retarget_is_structural};
pub(crate) use movable::{advance_move, advance_size, FrameMove, FrameSizing};

// ─────────────────────────────────────────────────────────────────────────────────────────────
// id ↔ lightuserdata
// ─────────────────────────────────────────────────────────────────────────────────────────────

pub(super) fn id_to_lud(id: u32) -> LightUserData {
    LightUserData(id as usize as *mut c_void)
}

/// Read the id out of a wrapper table's `T[0]` lightuserdata.
pub(crate) fn decode_id(this: &Table) -> mlua::Result<u32> {
    match this.raw_get::<Value>(0)? {
        Value::LightUserData(l) => Ok(l.0 as usize as u32),
        _ => Err(mlua::Error::runtime(
            "not a benilla frame/region object (missing T[0] identity)",
        )),
    }
}

/// Resolve `self` (a frame wrapper) to its live [`FrameHandle`].
pub(crate) fn frame_handle_of(lua: &Lua, this: &Table) -> mlua::Result<FrameHandle> {
    let id = decode_id(this)?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    model
        .id_to_frame
        .get(&id)
        .copied()
        .ok_or_else(|| mlua::Error::runtime("stale or invalid frame handle"))
}

// ─────────────────────────────────────────────────────────────────────────────────────────────
// Wrapper cache
// ─────────────────────────────────────────────────────────────────────────────────────────────

/// The wrapper table for a frame id, created and cached on first use and published to `_G` under
/// the frame's name if that global is free. Call it with no model borrow alive.
pub(crate) fn frame_wrapper(lua: &Lua, id: u32) -> mlua::Result<Table> {
    let wrappers: Table = lua.named_registry_value(REG_WRAPPERS)?;
    if let Value::Table(t) = wrappers.get::<Value>(id)? {
        return Ok(t);
    }
    let t = lua.create_table()?;
    t.raw_set(0, Value::LightUserData(id_to_lud(id)))?;
    // The kind picks the metatable once, here: a frame's kind never changes and `id_to_frame`
    // never loses an entry, so the choice cannot go stale.
    let (kind, name, ffx): (Option<FrameKind>, Option<String>, bool) = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let frame = model
            .id_to_frame
            .get(&id)
            .and_then(|h| model.arena.frame(*h));
        let ffx = frame.is_some_and(|f| matches!(&f.kind_state, KindState::Model(m) if m.ffx));
        (
            frame.map(|f| f.kind),
            frame.and_then(|f| f.name.clone()),
            ffx,
        )
    };
    let meta = if ffx {
        frame_meta_chain(
            lua,
            &[
                super::modelframe::REG_MODELFFX_METHODS,
                super::modelframe::REG_MODEL_METHODS,
            ],
        )?
    } else {
        frame_meta_for(lua, kind)?
    };
    t.set_metatable(Some(meta))?;
    wrappers.set(id, t.clone())?;
    if let Some(name) = name {
        publish_global(lua, &name, &t)?;
    }
    Ok(t)
}

/// Publish a wrapper to `_G[name]`, non-overwriting.
pub(super) fn publish_global(lua: &Lua, name: &str, wrapper: &Table) -> mlua::Result<()> {
    let g = lua.globals();
    if g.get::<Value>(name)?.is_nil() {
        g.set(name, wrapper.clone())?;
    }
    Ok(())
}

/// A widget name argument already looked up in `_G` ([`prefetch_named_target`], then
/// [`resolve_named_target`]). The globals table is the client's only widget namespace, so a global
/// alias of a frame (`Bar8Button1 = CharacterBag3Slot`) resolves like its name. The read is
/// `lua_gettable`, which honours an `__index` on `_G` that may call back into a widget binding, so
/// it runs with no `Model` borrow alive and the decode comes after.
pub(crate) struct NamedTarget {
    /// The name as looked up, after any `$parent` expansion: the spelling a diagnostic quotes.
    pub(crate) name: String,
    /// `_G[name]` if it is a table (Lua type 5); its identity is decoded later.
    wrapper: Option<Table>,
}

impl NamedTarget {
    /// A name that is not UTF-8: it names nothing, and the miss path quotes `<non-utf8>`.
    pub(crate) fn unreadable() -> Self {
        Self {
            name: "<non-utf8>".into(),
            wrapper: None,
        }
    }
}

/// Read `_G[name]` for a name argument, with no `Model` borrow alive. `parent_base` is what a
/// leading `$parent` expands to, `None` where the binding does not expand: the reference's
/// expansion is called only from the name set and the anchor resolver, so
/// `SetPoint`/`SetAllPoints`' `relativeTo` expands, and `SetParent`, `SetScrollChild` and XML
/// `parent=`, which call directly, do not.
pub(crate) fn prefetch_named_target(
    lua: &Lua,
    name: &str,
    parent_base: Option<&str>,
) -> NamedTarget {
    let name = match parent_base {
        Some(base) => crate::framexml::resolve_name(name, base),
        None => name.to_string(),
    };
    let wrapper = match lua.globals().get::<Value>(name.as_str()) {
        Ok(Value::Table(t)) => Some(t),
        _ => None,
    };
    NamedTarget { name, wrapper }
}

/// Decode a [`NamedTarget`] to a live frame's or region's id: `SetPoint` accepts any widget (the
/// script region's type id), while `SetParent` and `SetScrollChild` check the Frame id and narrow
/// the result themselves.
pub(crate) fn resolve_named_target(model: &Model, target: &NamedTarget) -> Option<u32> {
    let id = decode_id(target.wrapper.as_ref()?).ok()?;
    (model.id_to_frame.contains_key(&id) || model.id_to_region.contains_key(&id)).then_some(id)
}

/// What a leading `$parent` expands to: the first non-empty name at or above `start` (the
/// reference's `+0x9c` walk), else [`crate::framexml::DEFAULT_PARENT_NAME`]. `start` is the
/// anchoring widget's parent: a frame's enclosing frame, a region's owner.
pub(crate) fn parent_token_base(model: &Model, start: Option<FrameHandle>) -> String {
    let mut cur = start;
    while let Some(p) = cur {
        let Some(f) = model.arena.frame(p) else { break };
        if let Some(n) = f.name.as_deref().filter(|n| !n.is_empty()) {
            return n.to_string();
        }
        cur = f.parent;
    }
    crate::framexml::DEFAULT_PARENT_NAME.to_string()
}

/// [`parent_token_base`] for a frame's own anchors: the walk starts at its parent.
pub(crate) fn frame_parent_token_base(model: &Model, h: FrameHandle) -> String {
    parent_token_base(model, model.arena.frame(h).and_then(|f| f.parent))
}

// ─────────────────────────────────────────────────────────────────────────────────────────────
// String → enum parsing
// ─────────────────────────────────────────────────────────────────────────────────────────────

pub(crate) fn point_from_str(s: &str) -> Option<Point> {
    Some(match s.to_ascii_uppercase().as_str() {
        "TOPLEFT" => Point::TopLeft,
        "TOP" => Point::Top,
        "TOPRIGHT" => Point::TopRight,
        "LEFT" => Point::Left,
        "CENTER" => Point::Center,
        "RIGHT" => Point::Right,
        "BOTTOMLEFT" => Point::BottomLeft,
        "BOTTOM" => Point::Bottom,
        "BOTTOMRIGHT" => Point::BottomRight,
        _ => return None,
    })
}

/// The inverse of [`point_from_str`]: the names of the client's point table. `GetPoint(n)`'s
/// anchor: the `n`th set point in `FRAMEPOINT` order, `TOPLEFT` first, not in the order the points
/// were set (`GetPoint` `0x49d950` walks the region's point slots).
pub(crate) fn nth_point<A>(anchors: &[A], n: usize, point: impl Fn(&A) -> Point) -> Option<&A> {
    let mut by_point: Vec<&A> = anchors.iter().collect();
    by_point.sort_by_key(|a| point(a).id());
    by_point.get(n).copied()
}

pub(crate) fn point_name(p: Point) -> &'static str {
    match p {
        Point::TopLeft => "TOPLEFT",
        Point::Top => "TOP",
        Point::TopRight => "TOPRIGHT",
        Point::Left => "LEFT",
        Point::Center => "CENTER",
        Point::Right => "RIGHT",
        Point::BottomLeft => "BOTTOMLEFT",
        Point::Bottom => "BOTTOM",
        Point::BottomRight => "BOTTOMRIGHT",
    }
}

/// An enum token, trimmed and uppercased; trimmed here rather than at the attribute read, since a
/// `text=` value's spaces count. The reference's strata lookup compares the whole token,
/// case-insensitively, so a padded `"BACKGROUND "` misses there.
fn enum_token(s: &str) -> String {
    s.trim().to_ascii_uppercase()
}

/// A strata name, from the reference's eight-row table, `BACKGROUND`..`TOOLTIP`, walked. Stratum 0,
/// `WORLD`, has no name: only the WorldFrame's constructor sets it.
pub(crate) fn strata_from_str(s: &str) -> Option<Strata> {
    Some(match enum_token(s).as_str() {
        "BACKGROUND" => Strata::Background,
        "LOW" => Strata::Low,
        "MEDIUM" => Strata::Medium,
        "HIGH" => Strata::High,
        "DIALOG" => Strata::Dialog,
        "FULLSCREEN" => Strata::Fullscreen,
        "FULLSCREEN_DIALOG" => Strata::FullscreenDialog,
        "TOOLTIP" => Strata::Tooltip,
        _ => return None,
    })
}

pub(super) fn draw_layer_from_str(s: &str) -> Option<DrawLayer> {
    Some(match enum_token(s).as_str() {
        "BACKGROUND" => DrawLayer::Background,
        "BORDER" => DrawLayer::Border,
        "ARTWORK" => DrawLayer::Artwork,
        "OVERLAY" => DrawLayer::Overlay,
        "HIGHLIGHT" => DrawLayer::Highlight,
        _ => return None,
    })
}

/// The inverse of [`draw_layer_from_str`]: the uppercase token `GetDrawLayer` answers.
pub(super) fn draw_layer_name(l: DrawLayer) -> &'static str {
    match l {
        DrawLayer::Background => "BACKGROUND",
        DrawLayer::Border => "BORDER",
        DrawLayer::Artwork => "ARTWORK",
        DrawLayer::Overlay => "OVERLAY",
        DrawLayer::Highlight => "HIGHLIGHT",
    }
}

/// A widget tag or `CreateFrame` type → its [`FrameKind`] ([`enum_token`]), whichever registration
/// makes it known. Public so the app asks this one mapping rather than keeping a copy.
pub fn frame_kind_from_tag(s: &str) -> Option<FrameKind> {
    frame_type(s).map(|t| t.kind)
}

/// The type registry lookup `CreateFrame` and the XML loader share: the tag's [`FrameKind`] if a
/// factory is registered for it now. The WorldFrame's record is released once the first one is
/// made, so a second one misses. On a miss Lua raises and XML logs `Unknown frame type: %s` and
/// skips the node.
pub(crate) fn registered_frame_kind(lua: &Lua, kind: &str) -> Option<FrameKind> {
    let t = frame_type(kind)?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let registered = match t.factory {
        Factory::Startup => true,
        Factory::InGame => model.vm == VmKind::InGame,
    };
    let one_shot_spent = t.kind == FrameKind::WorldFrame && model.world_frame_made;
    (registered && !one_shot_spent).then_some(t.kind)
}

/// `ModelFFX`, the glue's FFX model: a model widget answering as `Model`, with `Model`'s methods
/// and its own four light methods (table `0xac465c`).
pub(crate) fn is_model_ffx(kind: &str) -> bool {
    enum_token(kind) == "MODELFFX"
}

/// When a frame type's factory is registered into the process-wide registry, which nothing clears
/// before shutdown.
#[derive(Clone, Copy)]
enum Factory {
    /// Before any script state is built: the 13 base types, and `ModelFFX`, which the glue
    /// manager's init registers before its first build, so the in-game state has it too.
    Startup,
    /// The world frame's registration's eight. They stay registered after a logout, so only a glue
    /// state that never entered the world lacks them, which is the one benilla builds.
    InGame,
}

/// A registered type: the [`FrameKind`] its factory builds, and its registration.
struct FrameType {
    kind: FrameKind,
    factory: Factory,
}

fn frame_type(s: &str) -> Option<FrameType> {
    use Factory::{InGame, Startup};
    let (kind, factory) = match enum_token(s).as_str() {
        "FRAME" => (FrameKind::Frame, Startup),
        // Registered, the one row passing `1` (unique) as its third argument.
        "WORLDFRAME" => (FrameKind::WorldFrame, InGame),
        // A plain frame: factory allocates `0x314` like `<Frame>`'s, the ctor adds no field, and
        // its paint does nothing, so `GetObjectType()` is "Frame" and
        // `IsObjectType("TaxiRouteFrame")` false. The flight lines are the FrameXML's own rotated
        // textures.
        "TAXIROUTEFRAME" => (FrameKind::Frame, InGame),
        "BUTTON" => (FrameKind::Button, Startup),
        "CHECKBUTTON" => (FrameKind::CheckButton, Startup),
        "EDITBOX" => (FrameKind::EditBox, Startup),
        "STATUSBAR" => (FrameKind::StatusBar, Startup),
        "SLIDER" => (FrameKind::Slider, Startup),
        "SCROLLFRAME" => (FrameKind::ScrollFrame, Startup),
        "MODEL" => (FrameKind::Model, Startup),
        "MODELFFX" => (FrameKind::Model, Startup),
        "PLAYERMODEL" => (FrameKind::PlayerModel, InGame),
        "DRESSUPMODEL" => (FrameKind::DressUpModel, InGame),
        "TABARDMODEL" => (FrameKind::TabardModel, InGame),
        "MESSAGEFRAME" => (FrameKind::MessageFrame, Startup),
        "SCROLLINGMESSAGEFRAME" => (FrameKind::ScrollingMessageFrame, Startup),
        "COLORSELECT" => (FrameKind::ColorSelect, Startup),
        "SIMPLEHTML" => (FrameKind::SimpleHtml, Startup),
        "MOVIEFRAME" => (FrameKind::MovieFrame, Startup),
        "GAMETOOLTIP" => (FrameKind::GameTooltip, InGame),
        "MINIMAP" => (FrameKind::Minimap, InGame),
        "COOLDOWN" => (FrameKind::Cooldown, InGame),
        // `IsObjectType` `0x58fb00`.
        "QUESTPOIFRAME" => (FrameKind::QuestPoiFrame, InGame),
        _ => return None,
    };
    Some(FrameType { kind, factory })
}

/// [`as_f32`] in `f64`, for `ColorSelect:SetColorRGB`, whose quantizer an `f32` detour could push
/// across a rounding boundary.
pub(super) fn as_f64(v: &Value) -> f64 {
    match v {
        Value::Number(n) => *n,
        Value::Integer(i) => *i as f64,
        _ => 0.0,
    }
}

// ─────────────────────────────────────────────────────────────────────────────────────────────
// install
// ─────────────────────────────────────────────────────────────────────────────────────────────

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    // The wrapper cache and the per-frame script tables, as registry roots.
    lua.set_named_registry_value(REG_WRAPPERS, lua.create_table()?)?;
    lua.set_named_registry_value(REG_SCRIPTS, lua.create_table()?)?;

    // Opened before any method table is built; `region_map::install` below closes it.
    super::region_map::open_arms(lua);
    super::anim::lua::install(lua)?;
    install_frame_methods(lua)?;
    super::region::install(lua)?;
    super::statusbar::install(lua)?;
    super::button::install(lua)?;
    super::editbox::install(lua)?;
    // After every table above exists: each Region-map name gets one shared
    // implementation, so a method taken off a frame works on a texture.
    super::region_map::install(lua)?;

    // The per-kind metatable cache, holding the plain `Frame`'s, whose `__index` is the frame
    // method table.
    lua.set_named_registry_value(REG_KIND_METAS, lua.create_table()?)?;
    let frame_meta = frame_meta_for(lua, None)?;
    lua.set_named_registry_value(REG_FRAME_META, frame_meta.clone())?;
    // The script layer's init publishes it as `_G["__framescript_meta"]`.
    lua.globals().set("__framescript_meta", frame_meta)?;

    let create_frame = lua.create_function(create_frame)?;
    lua.globals().set("CreateFrame", create_frame)?;
    Ok(())
}

/// `UIParent`'s effective scale at `+0x7c`, 1 before it exists.
fn ui_parent_scale(model: &crate::script::Model) -> f32 {
    model
        .arena
        .lookup("UIParent")
        .map_or(1.0, |h| layout_methods::eff_scale(model, h))
}

/// The frame globals only the in-game state registers (table `0xac80b0`): the glue state's
/// `GetScreenWidth`/`GetScreenHeight` are other bindings (`0x4dcc20`/`0x4dcc70`).
pub(super) fn install_in_game(lua: &Lua) -> mlua::Result<()> {
    // `GetScreenWidth` (`0x51aef0`) and `GetScreenHeight` (`0x51af50`): the root's size over
    // `UIParent`'s effective scale, in the units of a frame directly under it.
    lua.globals().set(
        "GetScreenWidth",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(model.screen.width() / ui_parent_scale(&model))
        })?,
    )?;
    lua.globals().set(
        "GetScreenHeight",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(model.screen.height() / ui_parent_scale(&model))
        })?,
    )?;

    // `SetupFullscreenScale(frame)` sets only the frame's scale, through `SetScale`:
    // `min(0.75 · a, 1.0)` for the configured aspect `a`, the `gxResolution` width over height,
    // which is the window's here (the reference's `widescreen` CVar at 0 would make it 4:3).
    // `UIParent`'s scale does not enter.
    lua.globals().set(
        "SetupFullscreenScale",
        lua.create_function(|lua, frame: Value| {
            let Value::Table(frame) = frame else {
                return Err(mlua::Error::runtime("Usage: SetupFullscreenScale(frame)"));
            };
            if decode_id(&frame).is_err() {
                return Err(mlua::Error::runtime(
                    "SetupFullscreenScale(): Couldn't find 'this' in frame object",
                ));
            }
            if frame_handle_of(lua, &frame).is_err() {
                return Err(mlua::Error::runtime(
                    "SetupFullscreenScale(): Wrong object type, expected frame",
                ));
            }
            let scale = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model");
                fullscreen_scale(model.screen.width() / model.screen.height())
            };
            // A window of no width gives 0, which the scale set leaves without raising (`0x48f580`).
            if scale > 0.0 {
                frame.call_method::<()>("SetScale", scale)?;
            }
            Ok(())
        })?,
    )?;

    // `GetCursorPosition()`: the last cursor position the host fed, in screen UI units, y up, as
    // the reference returns it; a caller in a scaled frame divides by its `GetEffectiveScale()`.
    lua.globals().set(
        "GetCursorPosition",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(model.cursor_pos)
        })?,
    )?;

    // The modifier keys the app feeds each frame before any mouse event
    // ([`UiScript::set_modifiers`]), answered 1 or nil as in 1.12, never a boolean: an addon
    // testing `IsShiftKeyDown() == 1` (`ColorPickerPlus.lua:121`) reads `true` as not held.
    for (name, pick) in [
        ("IsShiftKeyDown", 0usize),
        ("IsControlKeyDown", 1),
        ("IsAltKeyDown", 2),
    ] {
        lua.globals().set(
            name,
            lua.create_function(move |lua, ()| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model");
                let m = [model.modifiers.0, model.modifiers.1, model.modifiers.2];
                Ok(crate::script::binding_abi::flag(m[pick]))
            })?,
        )?;
    }
    // One side of a modifier (`0x5144c0`..`0x5147c0`): the key word's bit, 1 or nil.
    for (name, bit) in [
        ("IsLeftShiftKeyDown", 0x1u8),
        ("IsRightShiftKeyDown", 0x2),
        ("IsLeftControlKeyDown", 0x4),
        ("IsRightControlKeyDown", 0x8),
        ("IsLeftAltKeyDown", 0x10),
        ("IsRightAltKeyDown", 0x20),
    ] {
        lua.globals().set(
            name,
            lua.create_function(move |lua, _: mlua::MultiValue| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model");
                Ok(crate::script::binding_abi::flag(
                    model.modifier_keys & bit != 0,
                ))
            })?,
        )?;
    }
    // GetMouseButtonClicked() (`0x50f950`): the button of the click whose handler is running,
    // nil outside one.
    lua.globals().set(
        "GetMouseButtonClicked",
        lua.create_function(|lua, _: mlua::MultiValue| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(model.click_button.clone())
        })?,
    )?;
    // GetMouseButtonName(button) (`0x514ba0`): a number is a button index, truncated, mapped to
    // its name (`0x5eec20`, `0x96f530`): 1 `LeftButton`, 2 `RightButton`, 3 `MiddleButton`, 4-31
    // `ButtonN`, anything else `UNKNOWN`. A string comes back as it is, anything else as nil.
    lua.globals().set(
        "GetMouseButtonName",
        lua.create_function(|lua, args: mlua::MultiValue| {
            let first = args.into_iter().next().unwrap_or(Value::Nil);
            if let Some(n) = lua.coerce_number(first.clone())? {
                // Through `_ftol2` (`0x514bbe`): 2^32 + 1 is past the i32 range, not button 1.
                let name = match super::binding_abi::ftol(n) {
                    1 => "LeftButton".to_string(),
                    2 => "RightButton".to_string(),
                    3 => "MiddleButton".to_string(),
                    i @ 4..=31 => format!("Button{i}"),
                    _ => "UNKNOWN".to_string(),
                };
                return Ok(Value::String(lua.create_string(&name)?));
            }
            Ok(match first {
                Value::String(s) => Value::String(s),
                _ => Value::Nil,
            })
        })?,
    )?;

    Ok(())
}

/// Registry key of the per-kind frame metatables, each keyed by its kind's first method-table key,
/// `""` for a kind with none.
const REG_KIND_METAS: &str = "__benilla_frame_meta_by_kind";

/// The metatable a frame of `kind` wears, built once per kind and cached in [`REG_KIND_METAS`].
/// Its `__index` is a table, so a method lookup never leaves `luaV_gettable` for Rust. The kind's
/// method tables are linked, not merged, in the reference's probe order, each class's lookup
/// tail-calling its base's (`CheckButton`, `Button`, `Frame`): a later write to a table shows
/// through, and a plain Frame never reaches `StatusBar`'s methods, so `frame.SetValue` stays nil.
fn frame_meta_for(lua: &Lua, kind: Option<FrameKind>) -> mlua::Result<Table> {
    frame_meta_chain(lua, kind_method_registries(kind))
}

/// [`frame_meta_for`] over an explicit chain of method registries, own table first.
fn frame_meta_chain(lua: &Lua, chain: &[&'static str]) -> mlua::Result<Table> {
    let key = chain.first().copied().unwrap_or("");
    let metas: Table = lua.named_registry_value(REG_KIND_METAS)?;
    if let Value::Table(meta) = metas.raw_get::<Value>(key)? {
        return Ok(meta);
    }
    // Link `own -> base -> ... -> Frame`; relinking a base several kinds share is idempotent.
    let frame_methods: Table = lua.named_registry_value(REG_FRAME_METHODS)?;
    let mut below = frame_methods.clone();
    for reg in chain.iter().rev() {
        let own: Table = lua.named_registry_value(reg)?;
        let link = lua.create_table()?;
        link.set("__index", below)?;
        own.set_metatable(Some(link))?;
        below = own;
    }
    let meta = lua.create_table()?;
    meta.set("__index", below)?;
    metas.raw_set(key, meta.clone())?;
    Ok(meta)
}

/// The registry keys of a kind's own method tables in the client's lookup order (`CheckButton`'s
/// tail-calls `Button`'s); empty for a plain kind or no live frame. Each chain must be its own
/// table followed by its base's whole chain, or [`frame_meta_for`] cannot link it.
fn kind_method_registries(kind: Option<FrameKind>) -> &'static [&'static str] {
    match kind {
        Some(FrameKind::StatusBar) => &[super::statusbar::REG_STATUSBAR_METHODS],
        Some(FrameKind::EditBox) => &[super::editbox::REG_EDITBOX_METHODS],
        Some(FrameKind::ScrollingMessageFrame) => {
            &[super::messageframe::REG_SCROLLINGMESSAGEFRAME_METHODS]
        }
        // A sibling of `ScrollingMessageFrame` with its own table, not a fallthrough to it.
        Some(FrameKind::MessageFrame) => &[super::messageframe::REG_MESSAGEFRAME_METHODS],
        Some(FrameKind::ScrollFrame) => &[super::scrollframe::REG_SCROLLFRAME_METHODS],
        Some(FrameKind::SimpleHtml) => &[super::simplehtml::REG_SIMPLEHTML_METHODS],
        Some(FrameKind::Slider) => &[super::slider::REG_SLIDER_METHODS],
        Some(FrameKind::ColorSelect) => &[super::colorselect::REG_COLORSELECT_METHODS],
        Some(FrameKind::Button) => &[super::button::REG_BUTTON_METHODS],
        Some(FrameKind::CheckButton) => &[
            super::button::REG_CHECKBUTTON_METHODS,
            super::button::REG_BUTTON_METHODS,
        ],
        Some(FrameKind::Model) => &[super::modelframe::REG_MODEL_METHODS],
        // Its 3 methods, then `Model`'s 23: a miss in its own table falls through to `Model`'s.
        Some(FrameKind::PlayerModel) => &[
            super::modelframe::REG_PLAYERMODEL_METHODS,
            super::modelframe::REG_MODEL_METHODS,
        ],
        // 3 of its own, then `PlayerModel`'s 3, then `Model`'s 23.
        Some(FrameKind::DressUpModel) => &[
            super::dressup::REG_DRESSUPMODEL_METHODS,
            super::modelframe::REG_PLAYERMODEL_METHODS,
            super::modelframe::REG_MODEL_METHODS,
        ],
        // 10 of its own, then `PlayerModel`'s 3, then `Model`'s 23.
        Some(FrameKind::TabardModel) => &[
            super::tabard::REG_TABARDMODEL_METHODS,
            super::modelframe::REG_PLAYERMODEL_METHODS,
            super::modelframe::REG_MODEL_METHODS,
        ],
        Some(FrameKind::Minimap) => &[super::minimap::REG_MINIMAP_METHODS],
        // Its three (`0xb2cd30`) over the frame table.
        Some(FrameKind::MovieFrame) => &[super::movieframe::REG_MOVIEFRAME_METHODS],
        Some(FrameKind::GameTooltip) => &[super::tooltip::REG_TOOLTIP_METHODS],
        // Its five (`0xad13a4`, `0x5ebe10`) over the frame table.
        Some(FrameKind::Cooldown) => &[super::cooldown_widget::REG_COOLDOWN_METHODS],
        // Its fourteen (`0xacf180`) over the frame table.
        Some(FrameKind::QuestPoiFrame) => &[super::quest_poi_frame::REG_QUEST_POI_METHODS],
        _ => &[],
    }
}

/// `CreateFrame(kind, name?, parent?, inherits?, id?)` (`0x81bb20`), the runtime frame factory;
/// `id` is the node's `id=` attribute, so the template's `OnLoad` already reads it. `inherits`
/// names one template, applied after the frame is made ([`crate::loader::apply_template`]) so its
/// `OnLoad` sees the frame's real name and its `$parent` resolves against the caller's name. An
/// unknown template raises `Couldn't find inherited node` and creates nothing; a known but unusable
/// one (not virtual, or the wrong shape) only warns, since the lookup itself succeeded.
pub(super) fn create_frame(
    lua: &Lua,
    (kind, name, parent, inherits, frame_id): (
        String,
        Option<Value>,
        Option<Value>,
        Option<Value>,
        Option<Value>,
    ),
) -> mlua::Result<Table> {
    // An unknown type raises. The reference's message capitalises `Unknown`, and it tests the
    // template first, raising for the type only.
    let frame_kind = registered_frame_kind(lua, &kind)
        .ok_or_else(|| mlua::Error::runtime(format!("CreateFrame: unknown frame type '{kind}'")))?;
    // `name` and `inherits` go through `lua_tostring` unguarded, so a number is a string:
    // `CreateFrame("Frame", 5)` names the frame "5". For `inherits` the conversion runs before the
    // string-type gate and retags the slot, so a number there raises as a missing template, where
    // `CreateTexture` ignores one.
    let name: Option<String> = name.as_ref().and_then(|v| optional_string(lua, v));
    let template: Option<String> = inherits.as_ref().and_then(|v| optional_string(lua, v));

    // A table is the parent and a name string is looked up; anything else is no parent. The
    // reference raises `Usage: CreateFrame(...)` for anything but a table or nil.
    let parent_handle: Option<FrameHandle> = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        match &parent {
            Some(Value::Table(t)) => decode_id(t)
                .ok()
                .and_then(|id| model.id_to_frame.get(&id).copied()),
            Some(Value::String(s)) => s.to_str().ok().and_then(|n| model.arena.lookup(n.as_ref())),
            _ => None,
        }
    };

    // The reference silently ignores a fourth argument that is neither string nor number; the
    // warning is ours and changes nothing.
    if template.is_none() {
        if let Some(v) = inherits.as_ref().filter(|v| !v.is_nil()) {
            let mut model = crate::script::model_mut_of(lua);
            model.record_warning(format!(
                "CreateFrame: the 4th argument (inherits) must be a template-name string, got {}; \
                 ignored for '{}'",
                v.type_name(),
                name.as_deref().unwrap_or("<unnamed>")
            ));
        }
    }

    // The template lookup comes before anything is built: a miss raises, before the node build and
    // the name store, so it leaves no partial widget and no global. The raise never returns and
    // `pcall` catches it, as the widget dispatcher does for every handler.
    if let Some(t) = template.as_deref().filter(|t| !t.is_empty()) {
        let missing = {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let templates = model.framexml_templates.borrow();
            // Each name case-folded, as `framexml::expand` resolves it.
            crate::framexml::inherit_names(t)
                .into_iter()
                .find(|n| {
                    !(templates.contains_key(*n)
                        || templates.keys().any(|k| k.eq_ignore_ascii_case(n)))
                })
                .map(str::to_string)
        };
        if let Some(t) = missing {
            return Err(mlua::Error::runtime(format!(
                "CreateFrame(): Couldn't find inherited node \"{t}\""
            )));
        }
    }

    // A leading `$parent` in the name expands as in XML: `CreateFrame` sets `name=` on a synthetic
    // node for the XML builder, so the name reaches the name set, whose expansion resolves it
    // against the parent's first named ancestor.
    let name = name.map(|n| {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        crate::framexml::resolve_name(&n, &parent_token_base(&model, parent_handle))
    });

    // Create in the arena, mint the id, seed a default layout input. All under one write borrow.
    let id = {
        let mut model = crate::script::model_mut_of(lua);
        let h = model.arena.create(frame_kind, name, parent_handle);
        if frame_kind == FrameKind::WorldFrame {
            model.world_frame_made = true;
        }
        // The QuestPOIFrame constructor (`0x58ff50`) marks itself explicitly protected.
        if frame_kind == FrameKind::QuestPoiFrame {
            model.mark_protected(h);
        }
        if is_model_ffx(&kind) {
            if let Some(KindState::Model(m)) = model.arena.frame_mut(h).map(|f| &mut f.kind_state) {
                m.ffx = true;
            }
        }
        // A child enters its parent's stratum at the parent's level + 1; an explicit
        // `frameStrata` or `frameLevel` still overrides it afterwards.
        if let Some(p) = parent_handle {
            if let Some((pstrata, plevel)) = model.arena.frame(p).map(|f| (f.strata, f.level)) {
                model.arena.set_frame_strata(h, pstrata);
                model.arena.set_frame_level(h, plevel + 1, false);
            }
        }
        // A string or a number, as `id=` text (`0x81bd7a`); anything else sets none.
        if let Some(n) = frame_id
            .as_ref()
            .and_then(|v| optional_string(lua, v))
            .and_then(|t| t.trim().parse::<f64>().ok())
        {
            if let Some(f) = model.arena.frame_mut(h) {
                f.wow_id = n as i64;
            }
        }
        let id = model.frame_id(h);
        model.layout_inputs.entry(h).or_default();
        id
    };

    // The wrapper exists, published under its name, before the template's `OnLoad` runs inside
    // this call, so the handler can reach the frame by name.
    let wrapper = frame_wrapper(lua, id)?;
    if let Some(template) = template {
        crate::loader::apply_template(lua, &wrapper, &kind, &template).publish(lua);
    }
    Ok(wrapper)
}

// ─────────────────────────────────────────────────────────────────────────────────────────────
// Frame method surface
// ─────────────────────────────────────────────────────────────────────────────────────────────

/// Build the shared frame method table from its five clusters and publish it to the registry.
fn install_frame_methods(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;
    frame_state::install(lua, &m)?;
    layout_methods::install(lua, &m)?;
    events_regions::install(lua, &m)?;
    attributes::install(lua, &m)?;
    mouse_over::install(lua, &m)?;
    super::anim::lua::install_region_verbs(lua, &m, super::region_map::Side::Frame)?;
    movable::install(lua, &m)?;
    toplevel::install(lua, &m)?;
    lua.set_named_registry_value(REG_FRAME_METHODS, m)?;
    Ok(())
}

/// The reference's scale: `0.75 · aspect` below 1.0, else 1.0; NaN takes the 1.0 leg, as the
/// reference's `fcomp` fails every ordered test.
pub(crate) fn fullscreen_scale(aspect: f32) -> f32 {
    let g = 0.75 * aspect;
    if g < 1.0 {
        g
    } else {
        1.0
    }
}

#[cfg(test)]
mod fullscreen_scale_tests {
    use super::fullscreen_scale;
    use crate::script::UiScript;

    #[test]
    fn the_scale_is_three_quarters_of_the_aspect_capped_at_one() {
        assert_eq!(fullscreen_scale(4.0 / 3.0), 1.0);
        assert_eq!(fullscreen_scale(16.0 / 9.0), 1.0);
        assert!((fullscreen_scale(5.0 / 4.0) - 0.9375).abs() < 1e-6);
        assert_eq!(fullscreen_scale(f32::NAN), 1.0);
    }

    #[test]
    fn the_verb_scales_the_frame_and_raises_its_three_strings() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(1280.0, 1024.0);
        s.run(r#"f = CreateFrame("Frame", "FS") SetupFullscreenScale(f)"#)
            .unwrap();
        assert!((s.eval::<f64>("return f:GetScale()").unwrap() - 0.9375).abs() < 1e-6);
        s.set_screen_size(1600.0, 900.0);
        s.run("SetupFullscreenScale(f)").unwrap();
        assert_eq!(s.eval::<f64>("return f:GetScale()").unwrap(), 1.0);
        s.set_screen_size(0.0, 768.0);
        s.run("SetupFullscreenScale(f)").unwrap();
        assert_eq!(s.eval::<f64>("return f:GetScale()").unwrap(), 1.0);
        for (call, needle) in [
            (
                "SetupFullscreenScale()",
                "Usage: SetupFullscreenScale(frame)",
            ),
            (
                "SetupFullscreenScale(7)",
                "Usage: SetupFullscreenScale(frame)",
            ),
            (
                "SetupFullscreenScale({})",
                "Couldn't find 'this' in frame object",
            ),
            (
                "SetupFullscreenScale(f:CreateTexture())",
                "Wrong object type, expected frame",
            ),
        ] {
            let err = s.run(call).unwrap_err().to_string();
            assert!(err.contains(needle), "{call}: {err}");
        }
    }
}
