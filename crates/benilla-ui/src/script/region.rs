//! The region side of the object model ([`super::object`] is the frame side): the region wrapper
//! cache, the Region, Texture, FontString and title-region method tables, and the portrait globals.

use mlua::{Lua, MultiValue, Table, Value};

use super::object::anchor_args::{parse_set_point, resolve_rel_target, UNNAMED};
use super::object::{
    anchor_bits_eq, anchor_retarget_is_structural, decode_id, id_to_lud, NamedTarget,
};
use super::region_map::{set_shared, Side};
use super::{
    Model, REG_FONTSTRING_META, REG_FONTSTRING_METHODS, REG_REGION_META, REG_REGION_METHODS,
    REG_TEXTURE_META, REG_TEXTURE_METHODS, REG_TITLE_META, REG_TITLE_METHODS, REG_WRAPPERS, SCREEN,
};
use crate::layout::Anchor;
use crate::widget::{RegionHandle, RegionKind};

/// Resolve `self` (a region wrapper) to its live [`RegionHandle`].
pub(crate) fn region_handle_of(lua: &Lua, this: &Table) -> mlua::Result<RegionHandle> {
    let id = decode_id(this)?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    model
        .id_to_region
        .get(&id)
        .copied()
        .ok_or_else(|| mlua::Error::runtime("stale or invalid region handle"))
}

/// Argument 1 of a global that takes a Texture as its `this` (`SetLootPortrait`,
/// `SetInventoryPortraitTexture`), with the member prologue's three raises: a non-table, a table
/// with no object at `[0]`, and any object but a Texture, the `IsA` test against the Texture class
/// token.
pub(super) fn this_texture(lua: &Lua, this: &Value) -> mlua::Result<RegionHandle> {
    let Value::Table(t) = this else {
        return Err(mlua::Error::runtime(
            "Attempt to find 'this' in non-table object (used '.' instead of ':' ?)",
        ));
    };
    if decode_id(t).is_err() {
        return Err(mlua::Error::runtime(
            "Attempt to find 'this' in non-framescript object",
        ));
    }
    let wrong = || mlua::Error::runtime("Wrong object type for member function");
    let rh = region_handle_of(lua, t).map_err(|_| wrong())?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    if model.arena.region(rh).map(|r| r.kind) != Some(RegionKind::Texture) {
        return Err(wrong());
    }
    Ok(rh)
}

/// The Texture's set with no texture: the texture slot emptied, a file, a solid fill and a baked
/// unit portrait alike; the shader slot, and so the desaturation, stays.
pub(super) fn clear_texture(model: &mut Model, rh: RegionHandle) {
    let data = model.region_data.entry(rh).or_default();
    data.texture = None;
    data.fill = None;
    data.portrait_unit = None;
}

/// A region's `Show`/`Hide`; a real change counts as a visibility change, since a shown region in
/// a scroll child widens its range (`0x48fea0`).
pub(crate) fn set_region_hidden(lua: &Lua, rh: RegionHandle, hidden: bool) {
    let mut model = crate::script::model_mut_of(lua);
    let quiet = model.epoch();
    let data = model.region_data.entry(rh).or_default();
    if data.hidden != hidden {
        data.hidden = hidden;
        model.arena.note_visibility_change();
    } else {
        model.set_epoch(quiet);
    }
}

/// Apply the font parts an XML element supplies (`font=`, `<FontHeight>`, `outline=`), any of which
/// may be absent. Not the `SetFont` binding: the reference applies XML fonts in its XML load, and
/// its `SetFont` requires a path and a height. Each part is an explicit set, so it survives a
/// change to the inherited font object; an empty `font=` keeps the inherited face.
pub(crate) fn apply_font_parts(
    lua: &Lua,
    this: &Table,
    path: Option<String>,
    height: Option<f32>,
    flags: Option<String>,
) -> mlua::Result<()> {
    let rh = region_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    let d = model.region_data.entry(rh).or_default();
    if let Some(p) = path.filter(|p| !p.is_empty()) {
        d.font_path = Some(p);
        d.font_explicit.face = true;
    }
    if let Some(h) = height {
        d.font_height = Some(h);
        d.font_explicit.height = true;
    }
    if let Some(f) = flags {
        d.outline = super::Outline::flags(&f);
        d.font_explicit.outline = true;
    }
    model.touch_measure(rh);
    Ok(())
}

/// Get or create the wrapper table for a region id, with its kind's metatable.
pub(super) fn region_wrapper(lua: &Lua, id: u32) -> mlua::Result<Table> {
    let wrappers: Table = lua.named_registry_value(REG_WRAPPERS)?;
    if let Value::Table(t) = wrappers.get::<Value>(id)? {
        return Ok(t);
    }
    let t = lua.create_table()?;
    t.raw_set(0, Value::LightUserData(id_to_lud(id)))?;
    // The metatable is chosen once, here, not per call: a title region (`CreateTitleRegion`)
    // answers only the Region-map methods.
    let kind = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        model
            .id_to_region
            .get(&id)
            .and_then(|rh| model.arena.region(*rh))
            .map(|r| r.kind)
    };
    let meta: Table = lua.named_registry_value(match kind {
        Some(RegionKind::Texture) => REG_TEXTURE_META,
        Some(RegionKind::FontString) => REG_FONTSTRING_META,
        Some(RegionKind::Title) => REG_TITLE_META,
        // No live region: the full table, harmless since every method raises on a dead handle.
        None => REG_REGION_META,
    })?;
    t.set_metatable(Some(meta))?;
    wrappers.set(id, t.clone())?;
    Ok(t)
}

/// Install the region method tables.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    install_region_methods(lua)?;

    // `__index` is the method table itself, here and on the leaf metatables, not a function
    // (~9 ns against ~195 ns per method access); sound while nothing replaces these tables.
    let region_meta = lua.create_table()?;
    region_meta.set(
        "__index",
        lua.named_registry_value::<Table>(REG_REGION_METHODS)?,
    )?;
    lua.set_named_registry_value(REG_REGION_META, region_meta)?;
    Ok(())
}

/// The two portrait globals, which only the in-game state registers (`SetPortraitTexture` in table,
/// `SetPortraitToTexture`).
pub(super) fn install_in_game(lua: &Lua) -> mlua::Result<()> {
    // SetPortraitTexture(texture, unit) (`UnitFrame.lua:26`): binds the region to a unit whose
    // model the app bakes off-screen, drawn masked to its inscribed circle; a later `SetTexture`
    // or `SetPortraitToTexture` clears it.
    lua.globals().set(
        "SetPortraitTexture",
        lua.create_function(|lua, (region, unit): (Table, Value)| {
            // A non-string unit raises this exact error, which stock `Blizzard_InspectUI.lua:49`
            // hits on a re-open; a token that resolves to nothing only blanks the portrait.
            let unit = crate::script::binding_abi::string_arg(
                lua,
                unit,
                r#"Usage: SetPortraitTexture(texture, "unit")"#,
            )?;
            let rh = region_handle_of(lua, &region)?;
            let mut model = crate::script::model_mut_of(lua);
            let data = model.region_data.entry(rh).or_default();
            // Lowercased: the reference resolves the token case-insensitively, stock
            // `MerchantFrame.lua:68` passes `"NPC"`, and the app's bakes are keyed lowercase.
            data.portrait_unit = Some(unit.to_ascii_lowercase());
            data.texture = None;
            data.fill = None;
            data.circular = true;
            Ok(())
        })?,
    )?;

    // SetPortraitToTexture(texture, path) (`0x516970`): takes either a Texture table or a global
    // name resolving to a Texture, raising on a missing/non-Texture target. When `path` is a
    // non-empty string or number (`0x619330`), sets the texture masked to its inscribed circle and
    // drops any solid fill or unit portrait binding; a missing, non-string or empty path is a
    // silent no-op.
    lua.globals().set(
        "SetPortraitToTexture",
        lua.create_function(|lua, (target, path): (Value, Value)| {
            let rh = match &target {
                Value::Table(t) => {
                    let id = decode_id(t).map_err(|_| {
                        mlua::Error::runtime(
                            "SetPortraitToTexture(): Couldn't find 'this' in texture object",
                        )
                    })?;
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    let rh = model.id_to_region.get(&id).copied().filter(|&rh| {
                        model.arena.region(rh).map(|r| r.kind) == Some(RegionKind::Texture)
                    });
                    rh.ok_or_else(|| {
                        mlua::Error::runtime(
                            "SetPortraitToTexture(): Wrong object type, expected texture",
                        )
                    })?
                }
                other => {
                    let name = crate::script::binding_abi::optional_string(lua, other);
                    let hit = name.as_deref().and_then(|n| {
                        let nt = super::object::prefetch_named_target(lua, n, None);
                        let model = lua
                            .app_data_ref::<crate::script::ModelCell>()
                            .expect("model app_data");
                        super::object::resolve_named_target(&model, &nt)
                            .and_then(|id| model.id_to_region.get(&id).copied())
                            .filter(|&rh| {
                                model.arena.region(rh).map(|r| r.kind) == Some(RegionKind::Texture)
                            })
                    });
                    hit.ok_or_else(|| {
                        mlua::Error::runtime(format!(
                            "SetPortraitToTexture(): Couldn't find texture named '{}'",
                            name.as_deref().unwrap_or("(null)")
                        ))
                    })?
                }
            };
            if let Some(path) = crate::script::binding_abi::optional_string(lua, &path) {
                if !path.is_empty() {
                    let mut model = crate::script::model_mut_of(lua);
                    let data = model.region_data.entry(rh).or_default();
                    data.texture = Some(path);
                    data.fill = None;
                    data.circular = true;
                    data.portrait_unit = None;
                }
            }
            Ok(())
        })?,
    )?;
    Ok(())
}

pub(crate) mod layout;
pub(crate) mod paint;
pub use paint::rotation_corners;
pub(crate) mod text;

pub(crate) use text::store_text;

fn install_region_methods(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;

    // GetName(): the global name, or nil for an anonymous region.
    set_shared(lua, &m, Side::Region, "GetName", |lua, this: Table| {
        let id = decode_id(&this)?;
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        match region_name_of(&model, id) {
            Some(n) => Ok(Value::String(lua.create_string(&n)?)),
            None => Ok(Value::Nil),
        }
    })?;

    // ── GetObjectType / IsObjectType ─────────────────────────────────────────────────────────
    //
    // GetObjectType: a per-class string through `vtable[+0x1c]`, one value, extra arguments
    // ignored.
    set_shared(
        lua,
        &m,
        Side::Region,
        "GetObjectType",
        |lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(region_type_name(&model, rh))
        },
    )?;

    // IsObjectType(name): a case-insensitive whole-string match against the leaf or "Region" only,
    // as 1.12 has no LayoutFrame, ScriptObject or Object type; a hit is the number 1, a miss nil. A
    // number is stringified and compared; anything else raises the usage error, naming the region
    // or `<unnamed>`.
    set_shared(
        lua,
        &m,
        Side::Region,
        "IsObjectType",
        |lua, (this, want): (Table, Value)| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let want = match &want {
                Value::String(s) => s.to_str()?.to_string(),
                Value::Number(n) => n.to_string(),
                Value::Integer(i) => i.to_string(),
                _ => {
                    let who = region_name_of(&model, decode_id(&this)?)
                        .unwrap_or_else(|| "<unnamed>".to_string());
                    return Err(mlua::Error::runtime(format!(
                        "Usage: {who}:IsObjectType(\"TYPE\")"
                    )));
                }
            };
            let leaf = region_type_name(&model, rh);
            let hit = want.eq_ignore_ascii_case(leaf) || want.eq_ignore_ascii_case("Region");
            Ok(if hit { Value::Number(1.0) } else { Value::Nil })
        },
    )?;

    // SetParent(frame) lives in the Region table, which Texture and FontString lookups fall back
    // to; `FuBar_FuXPFu.lua:210` calls it on a texture. A non-frame raises; no argument raises
    // where nil detaches, hence the `MultiValue`. Anchors are untouched, and nothing is returned.
    set_shared(
        lua,
        &m,
        Side::Region,
        "SetParent",
        |lua, args: mlua::MultiValue| {
            let mut it = args.into_iter();
            let Some(Value::Table(this)) = it.next() else {
                return Err(mlua::Error::runtime("SetParent: expected a region"));
            };
            let rh = region_handle_of(lua, &this)?;
            let Some(parent) = it.next() else {
                return Err(mlua::Error::runtime(
                    "SetParent(): Couldn't find region named '' (no argument)",
                ));
            };
            let wrong_type =
                || mlua::Error::runtime("SetParent(): Wrong parent object type, expected frame");
            // `_G[name]` is read before the model borrow, with no `$parent` expansion.
            let named = match &parent {
                Value::String(s) => Some(match s.to_str() {
                    Ok(n) => super::object::prefetch_named_target(lua, n.as_ref(), None),
                    Err(_) => NamedTarget::unreadable(),
                }),
                _ => None,
            };
            let mut model = crate::script::model_mut_of(lua);
            let new_owner = match &parent {
                Value::Nil => None,
                // A region or font-object wrapper is no frame: the same "expected frame" raise.
                Value::Table(t) => Some(
                    decode_id(t)
                        .ok()
                        .and_then(|id| model.id_to_frame.get(&id).copied())
                        .ok_or_else(wrong_type)?,
                ),
                // A name resolves through `_G[name]` and the Frame tag check.
                Value::String(_) => {
                    let nt = named.as_ref().expect("a String argument is prefetched");
                    let hit = super::object::resolve_named_target(&model, nt)
                        .and_then(|id| model.id_to_frame.get(&id).copied());
                    Some(hit.ok_or_else(|| {
                        mlua::Error::runtime(format!(
                            "SetParent(): Couldn't find region named '{}'",
                            nt.name
                        ))
                    })?)
                }
                _ => return Err(wrong_type()),
            };
            let old_owner = model.arena.region(rh).map(|r| r.owner);
            if model.arena.set_region_owner(rh, new_owner) {
                // A re-link takes the new owner's scale (0x4906c0); a detach moves nothing.
                if let (Some(old), Some(new)) = (old_owner, new_owner) {
                    let old_id = model.frame_id(old);
                    let new_id = model.frame_id(new);
                    let id = model.region_id(rh);
                    let naming = model.layout_touched.is_some();
                    if naming && !model.layout_scope.has_node(id) {
                        // No node: nothing reads it and no owner edge to re-point. The touch
                        // adopts it under the new owner if it is anchored, as the derivation would.
                        model.touch_layout_region(rh);
                    } else if naming && model.layout_scope.reparent_region(id, new, old_id, new_id)
                    {
                        model.touch_layout_region(rh);
                    } else {
                        model.touch_layout();
                    }
                }
            }
            Ok(())
        },
    )?;

    // A hidden region draws nothing; `IsVisible` also needs the owner frame visible.
    m.set(
        "Show",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            set_region_hidden(lua, rh, false);
            Ok(())
        })?,
    )?;

    m.set(
        "Hide",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            set_region_hidden(lua, rh, true);
            Ok(())
        })?,
    )?;

    m.set(
        "IsShown",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let shown = !model.region_data.get(&rh).is_some_and(|d| d.hidden);
            Ok(if shown { Value::Integer(1) } else { Value::Nil })
        })?,
    )?;

    m.set(
        "IsVisible",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let shown = !model.region_data.get(&rh).is_some_and(|d| d.hidden);
            let owner_visible = model
                .arena
                .region(rh)
                .and_then(|r| model.arena.frame(r.owner))
                .is_some_and(|f| f.effective_visible);
            Ok(if shown && owner_visible {
                Value::Integer(1)
            } else {
                Value::Nil
            })
        })?,
    )?;

    // In any order: each only adds to the same method table.
    paint::install(lua, &m)?;
    super::object::mouse_over::install_region(lua, &m)?;
    text::install(lua, &m)?;
    layout::install(lua, &m)?;

    super::anim::lua::install_region_verbs(lua, &m, Side::Region)?;

    // ── The title region's table ─────────────────────────────────────────────────────────────
    //
    // Exactly the Region map, copied from the full table so both share one implementation; the
    // reference's title region has no `Show`, `Hide` or texture methods.
    let title = lua.create_table()?;
    for name in super::REGION_MAP_METHODS {
        let f: Value = m.get(name)?;
        title.set(name, f)?;
    }
    // ── The leaf tables ──────────────────────────────────────────────────────────────────────
    //
    // Texture's map (22 entries) and FontString's (32) each fall back to the Region map and nothing
    // else. Copied from the full table; a name both leaves list (one `const char*` in the client,
    // e.g. `GetDrawLayer`) goes into both.
    for (key, extra) in [
        (REG_TEXTURE_METHODS, &super::TEXTURE_ONLY_METHODS[..]),
        (REG_FONTSTRING_METHODS, &super::FONTSTRING_ONLY_METHODS[..]),
    ] {
        let leaf = lua.create_table()?;
        for name in super::REGION_MAP_METHODS
            .iter()
            .chain(super::REGION_LEAF_SHARED.iter())
            .chain(extra.iter())
        {
            let f: Value = m.get(*name)?;
            leaf.set(*name, f)?;
        }
        if key == REG_FONTSTRING_METHODS {
            text::install_formatted(lua, &leaf)?;
        }
        lua.set_named_registry_value(key, leaf)?;
    }
    for (meta_key, methods_key) in [
        (REG_TEXTURE_META, REG_TEXTURE_METHODS),
        (REG_FONTSTRING_META, REG_FONTSTRING_METHODS),
    ] {
        let meta = lua.create_table()?;
        meta.set("__index", lua.named_registry_value::<Table>(methods_key)?)?;
        lua.set_named_registry_value(meta_key, meta)?;
    }

    let title_meta = lua.create_table()?;
    title_meta.set("__index", title.clone())?;
    lua.set_named_registry_value(REG_TITLE_METHODS, title)?;
    lua.set_named_registry_value(REG_TITLE_META, title_meta)?;

    lua.set_named_registry_value(REG_REGION_METHODS, m)?;
    Ok(())
}

/// This region's global name, or `None` when anonymous.
pub(super) fn region_name_of(model: &Model, id: u32) -> Option<String> {
    model.region_name_by_id.get(&id).cloned()
}

/// Publish a region's name into the registry a named `relativeTo` resolves through, first name
/// winning as for frames. For sub-textures a setter creates and the XML loader names later
/// (`SetThumbTexture`, `SetColorWheelTexture`); `CreateTexture(name)` publishes its own.
pub(crate) fn publish_region_name(lua: &Lua, name: &str, region: &Table) {
    let Ok(id) = super::object::decode_id(region) else {
        return;
    };
    let mut model = crate::script::model_mut_of(lua);
    model.name_region(name.to_string(), id);
}

/// The type `GetObjectType()` answers and `IsObjectType` matches; `"Region"` for a dead handle.
pub(super) fn region_type_name(model: &Model, rh: RegionHandle) -> &'static str {
    match model.arena.region(rh).map(|r| r.kind) {
        Some(RegionKind::Texture) => "Texture",
        Some(RegionKind::FontString) => "FontString",
        // A title region is a bare Region (`CreateTitleRegion`).
        Some(RegionKind::Title) => "Region",
        None => "Region",
    }
}

/// Free a region and every trace of its identity (arena slot, paint, rect, name, id), so a held
/// wrapper raises as stale; the reference frees too, as the Button's font-string set (`0x96f7b0`)
/// deletes the label it replaces.
pub(crate) fn free_region(model: &mut Model, rh: RegionHandle) {
    // The edges the cached graph holds for it: its anchor targets and its owner.
    let mut targets: Vec<u32> = model
        .region_data
        .get(&rh)
        .map(|d| d.anchors.iter().map(|a| a.relative_to).collect())
        .unwrap_or_default();
    if let Some(owner) = model.arena.region(rh).map(|r| r.owner) {
        targets.extend(model.frame_to_id.get(&owner).copied());
    }
    model.region_data.remove(&rh);
    model.region_resolved.remove(&rh);
    let id = model.region_to_id.remove(&rh);
    if let Some(id) = id {
        model.id_to_region.remove(&id);
        if let Some(name) = model.region_name_by_id.remove(&id) {
            model.region_names.remove(&name);
        }
        model.region_names.retain(|_, v| *v != id);
    }
    model.arena.destroy_region(rh);
    // A node nothing reads retires from the cached graph in place; one that others anchor to
    // moves their rects too, a structural change, so the full touch.
    match id {
        Some(id) if model.layout_touched.is_some() && model.layout_scope.retire(id, &targets) => {
            model.bump_layout_epoch();
        }
        Some(_) => model.touch_layout(),
        None => {}
    }
}

/// Delete a region a button gave up, as the reference's destructor does
/// (`FrameScript_Object::UnregisterScriptObject`, `0x8199c0`): its name leaves `_G` whatever the
/// global holds now, then [`free_region`].
pub(crate) fn delete_region(lua: &mlua::Lua, rh: RegionHandle) {
    unregister_region_name(lua, rh);
    free_region(&mut crate::script::model_mut_of(lua), rh);
}

/// The `_G` half of [`delete_region`], for a caller that frees under its own model borrow.
pub(crate) fn unregister_region_name(lua: &mlua::Lua, rh: RegionHandle) {
    let name = {
        let model = crate::script::model_mut_of(lua);
        model
            .region_to_id
            .get(&rh)
            .and_then(|id| model.region_name_by_id.get(id).cloned())
    };
    if let Some(name) = name {
        // Best effort, as the reference's `lua_setglobal` is: a failing write leaves the name.
        let _ = lua.globals().set(name, mlua::Value::Nil);
    }
}

pub(crate) fn region_owner_id(model: &mut Model, rh: RegionHandle) -> u32 {
    match model.arena.region(rh).map(|r| r.owner) {
        Some(owner) => model.frame_id(owner),
        None => SCREEN,
    }
}

/// The reference's implicit anchor for a region with a parent and no anchors, run after its XML
/// loads, and from Lua `CreateTexture` or `CreateFontString` only on a template hit. A Texture gets
/// `SetAllPoints(parent)`, so an authored `<Size>` goes unread; a FontString gets one middle-row
/// point picked by its justify word (`[+0x120]`, our [`RegionData::justify`]) and keeps its size; a
/// title region gets none. They are ordinary anchors after: re-applying authored ones needs
/// `ClearAllPoints` first.
pub(crate) fn implicit_creation_anchor(model: &mut Model, rh: RegionHandle) {
    let Some((kind, owner)) = model.arena.region(rh).map(|r| (r.kind, r.owner)) else {
        return;
    };
    let owner_id = model.frame_id(owner);
    let data = model.region_data.entry(rh).or_default();
    if !data.anchors.is_empty() {
        return;
    }
    use crate::layout::Point;
    match kind {
        RegionKind::Texture => {
            data.anchors = vec![
                Anchor::new(Point::TopLeft, owner_id, Point::TopLeft, 0.0, 0.0),
                Anchor::new(Point::BottomRight, owner_id, Point::BottomRight, 0.0, 0.0),
            ];
        }
        RegionKind::FontString => {
            let point = justify_anchor_point(data.justify.0);
            data.anchors = vec![Anchor::new(point, owner_id, point, 0.0, 0.0)];
        }
        RegionKind::Title => return,
    }
    anchored_from_none(model, rh);
}

/// The middle-row point a justify word selects, as the FontString post-step (`0x4836d0`) and the
/// button label adopter (`0x96f7b0`) both compute it: LEFT for 1, RIGHT for 4, else CENTER.
pub(crate) fn justify_anchor_point(word: u32) -> crate::layout::Point {
    use crate::layout::Point;
    match word & crate::justify::H_MASK {
        0x01 => Point::Left,
        0x04 => Point::Right,
        _ => Point::Center,
    }
}

/// Anchor `point` to the owner's same point at (0, 0), only when the region has no anchor at all.
pub(crate) fn anchor_unanchored_at(
    model: &mut Model,
    rh: RegionHandle,
    point: crate::layout::Point,
) {
    let Some(owner) = model.arena.region(rh).map(|r| r.owner) else {
        return;
    };
    let owner_id = model.frame_id(owner);
    let data = model.region_data.entry(rh).or_default();
    if !data.anchors.is_empty() {
        return;
    }
    data.anchors = vec![Anchor::new(point, owner_id, point, 0.0, 0.0)];
    anchored_from_none(model, rh);
}

/// Name a region whose first anchors were just written, so the cached graph adopts it.
fn anchored_from_none(model: &mut Model, rh: RegionHandle) {
    model.region_id(rh);
    let targets: Vec<u32> = model
        .region_data
        .get(&rh)
        .map(|d| d.anchors.iter().map(|a| a.relative_to).collect())
        .unwrap_or_default();
    model.touch_layout_retarget_region(rh, &[], &targets);
}

/// [`implicit_creation_anchor`] for the loader, which holds region wrappers.
pub(crate) fn implicit_creation_anchor_lua(lua: &Lua, wrapper: &Table) -> mlua::Result<()> {
    let rh = region_handle_of(lua, wrapper)?;
    let mut model = crate::script::model_mut_of(lua);
    implicit_creation_anchor(&mut model, rh);
    Ok(())
}

/// The receiver's name for error strings and what a leading `$parent` expands to, the owner frame
/// (`+0x9c`), read under a borrow dropped before the ladder reads `_G`.
pub(super) fn region_ladder_context(lua: &Lua, rh: RegionHandle) -> (String, String) {
    let mut model = crate::script::model_mut_of(lua);
    let id = model.region_id(rh);
    let who = model
        .region_name_by_id
        .get(&id)
        .cloned()
        .unwrap_or_else(|| UNNAMED.to_string());
    let owner = model.arena.region(rh).map(|r| r.owner);
    let base = super::object::parent_token_base(&model, owner);
    (who, base)
}

/// Bit-exact size equality, the layout gate's own test, so a setter's no-op check agrees with it.
pub(super) fn size_bits_eq(a: Option<(f32, f32)>, b: Option<(f32, f32)>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some((aw, ah)), Some((bw, bh))) => {
            aw.to_bits() == bw.to_bits() && ah.to_bits() == bh.to_bits()
        }
        _ => false,
    }
}

/// Direct `Region:SetPoint` once the target id is resolved, shared by the Lua binding and the XML
/// loader. Returns `false` when the anchor was already bit-identical at the tail.
pub(crate) fn set_region_point_direct(
    model: &mut Model,
    rh: RegionHandle,
    point: crate::layout::Point,
    rel_to_id: u32,
    rel_point: crate::layout::Point,
    x: f32,
    y: f32,
) -> bool {
    let data = model.region_data.entry(rh).or_default();
    let new = Anchor::new(point, rel_to_id, rel_point, x, y);
    // A no-op only when the bit-identical anchor is already the tail and no earlier entry has
    // this point, as for frames.
    let same_at_tail = data.anchors.last().is_some_and(|a| anchor_bits_eq(a, &new))
        && !data.anchors[..data.anchors.len() - 1]
            .iter()
            .any(|a| a.point == point);
    if same_at_tail {
        return false;
    }
    // The same targets are a value change on this node; a moved target set is a retarget.
    let structural = anchor_retarget_is_structural(&data.anchors, &new);
    let old_targets: Option<Vec<u32>> =
        structural.then(|| data.anchors.iter().map(|a| a.relative_to).collect());
    data.anchors.retain(|a| a.point != point);
    data.anchors.push(new);
    match old_targets {
        None => model.touch_layout_region(rh),
        Some(old) => {
            let new_targets: Vec<u32> = model.region_data[&rh]
                .anchors
                .iter()
                .map(|a| a.relative_to)
                .collect();
            model.touch_layout_retarget_region(rh, &old, &new_targets);
        }
    }
    true
}

/// `Region:SetPoint`, the same binding as the frame's (on the script region base): the shared
/// argument ladder ([`super::object::anchor_args`]), with the owner as layout parent.
pub(super) fn region_set_point(lua: &Lua, this: &Table, args: &MultiValue) -> mlua::Result<()> {
    let rh = region_handle_of(lua, this)?;
    let (who, base) = region_ladder_context(lua, rh);
    // No model borrow is alive across the ladder's `_G` read.
    let p = parse_set_point(lua, args, &who, &base)?;

    let mut model = crate::script::model_mut_of(lua);
    let quiet = model.epoch();
    let me = model.region_id(rh);
    let owner = region_owner_id(&mut model, rh);
    let rel_to_id = resolve_rel_target(&model, &p.target, &who, "SetPoint", me, owner)?;
    if !set_region_point_direct(&mut model, rh, p.point, rel_to_id, p.rel_point, p.x, p.y) {
        // The per-frame caller setting what is there: the mutation count stands too.
        model.set_epoch(quiet);
    }
    Ok(())
}

/// `Region:GetWidth()`/`GetHeight()`: the geometry-vtable call the rect resolver also makes, so the
/// Lua size is the rect's. Per axis, a Texture answers its authored size unless exactly 0, else its
/// texel extent. A FontString answers its authored size unless 0, else its measure, either floored
/// at one unit; the width is unwrapped, as `GetStringWidth` gives it, the height wrapped. A title
/// region answers its field.
pub(super) fn measured_wh(lua: &Lua, this: &Table) -> mlua::Result<(f32, f32)> {
    let rh = region_handle_of(lua, this)?;
    // Measures this tick when a host font engine is installed; a no-op for a Texture or a
    // current measure.
    super::measure::ensure_measured(lua, rh);
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model");
    Ok(virtual_span(&model, rh))
}

/// [`measured_wh`]'s body on a borrowed model, for the engine's own callers.
pub(super) fn virtual_span(model: &Model, rh: RegionHandle) -> (f32, f32) {
    let Some(d) = model.region_data.get(&rh) else {
        return (0.0, 0.0);
    };
    let (aw, ah) = d.size.unwrap_or((0.0, 0.0));
    match model.arena.region(rh).map(|r| r.kind) {
        Some(RegionKind::FontString) => {
            // The measure key carries the owner's effective scale, as the request loop stamps it.
            // Unlike the layout sweep, which keeps the last box, the getter refuses a stale
            // measure rather than answer with the previous string's.
            let scale = model
                .arena
                .region(rh)
                .and_then(|r| model.arena.frame(r.owner))
                .map(|f| f.effective_scale)
                .unwrap_or(1.0);
            let m = d
                .measured
                .filter(|m| m.key == d.measure_key(scale, model.text_wrap(d)));
            // The floor applies to a known extent. Empty text is a known zero and floors; a pending
            // measure, possible only in a VM with no measurer installed, answers 0, where the
            // reference measures inline and always knows.
            let floor = super::layout::FONTSTRING_MIN_SPAN;
            let known = |from_measure: fn(&crate::script::types::MeasuredText) -> f32| {
                if d.text.as_deref().is_none_or(str::is_empty) {
                    Some(0.0)
                } else {
                    m.as_ref().map(from_measure)
                }
            };
            let w = if aw != 0.0 {
                aw.max(floor)
            } else {
                known(|m| m.natural_w).map_or(0.0, |v| v.max(floor))
            };
            let h = if ah != 0.0 {
                ah.max(floor)
            } else {
                known(|m| m.h).map_or(0.0, |v| v.max(floor))
            };
            (w, h)
        }
        Some(RegionKind::Texture) => {
            let texel = (aw == 0.0 || ah == 0.0)
                .then(|| super::layout::content_span(d, model.texture_size_probe.as_ref()))
                .flatten();
            (
                if aw != 0.0 {
                    aw
                } else {
                    texel.map_or(0.0, |t| t.0)
                },
                if ah != 0.0 {
                    ah
                } else {
                    texel.map_or(0.0, |t| t.1)
                },
            )
        }
        // A title region: the flat field, like a frame (`+0x1c` =).
        _ => (aw, ah),
    }
}
