//! Frame methods: anchors, size, and the resolved geometry readers.

use mlua::{Lua, MultiValue, Table, Value};

use crate::layout::{Anchor, Point, Rect};
use crate::script::region_map::{set_shared, Side};
use crate::script::{Model, SCREEN};
use crate::widget::FrameHandle;

use super::anchor_args::{parse_set_all_points, parse_set_point, resolve_rel_target, UNNAMED};
use super::{frame_handle_of, frame_parent_token_base, frame_wrapper, point_name};

/// The receiver's name for the error strings and its `$parent` base, read under one short `Model`
/// borrow that ends before the ladder's `_G` read.
fn frame_ladder_context(lua: &Lua, h: FrameHandle) -> (String, String) {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model");
    let who = model
        .arena
        .frame(h)
        .and_then(|f| f.name.clone())
        .unwrap_or_else(|| UNNAMED.to_string());
    (who, frame_parent_token_base(&model, h))
}

/// Populate `m`'s anchor and size methods.
/// `SetSize(width, height)` (`0x49d7a0`): after the protected gate (`0x49d7d3`) and the usage
/// check that both are numbers, both axes natively (one virtual call, slot `+0x24`), never
/// through a Lua override of `SetWidth` or `SetHeight`.
pub(crate) fn set_size(lua: &Lua, (this, args): (Table, MultiValue)) -> mlua::Result<()> {
    let num = |v: Option<&Value>| -> mlua::Result<Option<f64>> {
        match v {
            Some(v @ (Value::Integer(_) | Value::Number(_) | Value::String(_))) => {
                lua.coerce_number(v.clone())
            }
            _ => Ok(None),
        }
    };
    let (Some(w), Some(h)) = (num(args.front())?, num(args.get(1))?) else {
        let get_name: mlua::Function = this.get("GetName")?;
        let name: Option<String> = get_name.call(this.clone())?;
        return Err(mlua::Error::runtime(format!(
            "Usage: {}:SetSize(width, height)",
            name.as_deref().unwrap_or(UNNAMED)
        )));
    };
    crate::script::region_map::set_size_axes(lua, &this, w, h)
}

/// `GetSize()` (`0x49d6f0`): the object's own `GetWidth` and `GetHeight`.
pub(crate) fn get_size(_: &Lua, this: Table) -> mlua::Result<(f64, f64)> {
    let w: f64 = this.get::<mlua::Function>("GetWidth")?.call(this.clone())?;
    let h: f64 = this
        .get::<mlua::Function>("GetHeight")?
        .call(this.clone())?;
    Ok((w, h))
}

pub(super) fn install(lua: &Lua, m: &Table) -> mlua::Result<()> {
    // Layout: SetPoint / ClearAllPoints / SetWidth / SetHeight / GetWidth / GetHeight
    set_shared(
        lua,
        m,
        Side::Frame,
        "SetPoint",
        |lua, (this, rest): (Table, MultiValue)| set_point(lua, &this, &rest),
    )?;
    set_shared(lua, m, Side::Frame, "ClearAllPoints", |lua, this: Table| {
        let h = frame_handle_of(lua, &this)?;
        let mut model = crate::script::model_mut_of(lua);
        // Every layout setter mutates only on a real change, so a per-frame caller setting the
        // same value never reopens the layout gate. Clearing is a retarget to no targets.
        let old: Option<Vec<u32>> = match model.layout_inputs.get_mut(&h) {
            Some(input) if !input.anchors.is_empty() => {
                let old = input.anchors.iter().map(|a| a.relative_to).collect();
                input.anchors.clear();
                Some(old)
            }
            _ => None,
        };
        if let Some(old) = old {
            model.touch_layout_retarget_frame(h, &old, &[]);
        }
        Ok(())
    })?;
    // GetPoint([n]) → point, relativeTo, relativePoint, x, y of the n-th anchor (default 1);
    // relativeTo is nil for a screen-root anchor, since `SCREEN` has no wrapper.
    set_shared(
        lua,
        m,
        Side::Frame,
        "GetPoint",
        |lua, (this, n): (Table, Option<i64>)| {
            let h = frame_handle_of(lua, &this)?;
            let anchor = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model");
                let idx = (n.unwrap_or(1).max(1) - 1) as usize;
                model
                    .layout_inputs
                    .get(&h)
                    .and_then(|i| super::nth_point(&i.anchors, idx, |a| a.point))
                    .cloned()
            };
            let Some(a) = anchor else {
                return Ok((Value::Nil, Value::Nil, Value::Nil, Value::Nil, Value::Nil));
            };
            let rel = if a.relative_to == SCREEN {
                Value::Nil
            } else {
                Value::Table(frame_wrapper(lua, a.relative_to)?)
            };
            Ok((
                Value::String(lua.create_string(point_name(a.point))?),
                rel,
                Value::String(lua.create_string(point_name(a.relative_point))?),
                Value::Number(f64::from(a.x_off)),
                Value::Number(f64::from(a.y_off)),
            ))
        },
    )?;
    // GetNumPoints(): on the Region method table, so every widget answers it.
    set_shared(lua, m, Side::Frame, "GetNumPoints", |lua, this: Table| {
        let h = frame_handle_of(lua, &this)?;
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        Ok(model
            .layout_inputs
            .get(&h)
            .map_or(0, |i| i.anchors.len() as i64))
    })?;
    // SetAllPoints([relativeTo]): pins TOPLEFT and BOTTOMRIGHT to the target, default the parent,
    // as XML `setAllPoints="true"` does.
    set_shared(
        lua,
        m,
        Side::Frame,
        "SetAllPoints",
        |lua, (this, rest): (Table, MultiValue)| {
            let h = frame_handle_of(lua, &this)?;
            // `who` and `$parent`, then the `_G` read, then the model guard, as in `set_point`.
            let (who, base) = frame_ladder_context(lua, h);
            let target = parse_set_all_points(lua, rest.front(), &base);
            let mut model = crate::script::model_mut_of(lua);
            let me = model.frame_id(h);
            let parent = default_parent_id(&mut model, h);
            let rel_id: u32 =
                resolve_rel_target(&model, &target, &who, "SetAllPoints", me, parent)?;
            let pair = [
                Anchor::new(Point::TopLeft, rel_id, Point::TopLeft, 0.0, 0.0),
                Anchor::new(Point::BottomRight, rel_id, Point::BottomRight, 0.0, 0.0),
            ];
            let input = model.layout_inputs.entry(h).or_default();
            let same = input.anchors.len() == 2
                && input
                    .anchors
                    .iter()
                    .zip(&pair)
                    .all(|(a, b)| anchor_bits_eq(a, b));
            if !same {
                let old: Vec<u32> = input.anchors.iter().map(|a| a.relative_to).collect();
                input.anchors.clear();
                input.anchors.extend_from_slice(&pair);
                model.touch_layout_retarget_frame(h, &old, &[rel_id, rel_id]);
            }
            Ok(())
        },
    )?;
    set_shared(
        lua,
        m,
        Side::Frame,
        "SetWidth",
        |lua, (this, w): (Table, f32)| {
            let h = frame_handle_of(lua, &this)?;
            let mut model = crate::script::model_mut_of(lua);
            let input = model.layout_inputs.entry(h).or_default();
            let changed = input.width.to_bits() != w.to_bits();
            input.width = w;
            if changed {
                // A size write moves no edge and no roster membership.
                model.touch_layout_frame(h);
            }
            model.note_authored_size(h);
            Ok(())
        },
    )?;
    set_shared(
        lua,
        m,
        Side::Frame,
        "SetHeight",
        |lua, (this, ht): (Table, f32)| {
            let h = frame_handle_of(lua, &this)?;
            let mut model = crate::script::model_mut_of(lua);
            let input = model.layout_inputs.entry(h).or_default();
            let changed = input.height.to_bits() != ht.to_bits();
            input.height = ht;
            if changed {
                model.touch_layout_frame(h);
            }
            model.note_authored_size(h);
            Ok(())
        },
    )?;
    // SetSize(width, height) (`0x49d7a0`) and GetSize() (`0x49d6f0`), the region table's pair.
    set_shared(lua, m, Side::Frame, "SetSize", set_size)?;
    set_shared(lua, m, Side::Frame, "GetSize", get_size)?;
    set_shared(
        lua,
        m,
        Side::Frame,
        "GetWidth",
        |lua, (this, ignore_rect): (Table, Value)| size_get(lua, &this, &ignore_rect, true),
    )?;
    set_shared(
        lua,
        m,
        Side::Frame,
        "GetHeight",
        |lua, (this, ignore_rect): (Table, Value)| size_get(lua, &this, &ignore_rect, false),
    )?;

    // GetCenter(): the resolved rect's centre in the frame's own units (screen ÷ effective scale,
    // y-up), as the reference's coordinate getters report; nil before the first resolve.
    set_shared(lua, m, Side::Frame, "GetCenter", |lua, this: Table| {
        let h = frame_handle_of(lua, &this)?;
        settle(lua);
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        let inv = 1.0 / eff_scale(&model, h);
        Ok(match model.resolved.get(&h) {
            Some(r) => (
                Value::Number(f64::from((r.left + r.right) * 0.5 * inv)),
                Value::Number(f64::from((r.bottom + r.top) * 0.5 * inv)),
            ),
            None => (Value::Nil, Value::Nil),
        })
    })?;

    // GetEffectiveScale(): parent scale times own scale, from a root of 1. The UI scale is
    // `UIParent`'s own scale (`0x513240`), so it reaches every frame under it and none outside it.
    m.set(
        "GetEffectiveScale",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(f64::from(eff_scale(&model, h)))
        })?,
    )?;

    // GetLeft/GetRight/GetTop/GetBottom: the resolved edges in the frame's own units, y-up from the
    // screen bottom (`GetRect`); nil before the first resolve.
    for (name, pick) in [
        ("GetLeft", 0u8),
        ("GetRight", 1u8),
        ("GetTop", 2u8),
        ("GetBottom", 3u8),
    ] {
        set_shared(lua, m, Side::Frame, name, move |lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            settle(lua);
            let model = crate::script::model_mut_of(lua);
            let inv = 1.0 / eff_scale(&model, h);
            Ok(model.resolved.get(&h).map(|r| {
                inv * match pick {
                    0 => r.left,
                    1 => r.right,
                    2 => r.top,
                    _ => r.bottom,
                }
            }))
        })?;
    }

    // GetRect() (`0x49ce50`): left, bottom, width, height in the frame's own units; nothing
    // before the first resolve.
    set_shared(lua, m, Side::Frame, "GetRect", |lua, this: Table| {
        let h = frame_handle_of(lua, &this)?;
        settle(lua);
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        let inv = 1.0 / eff_scale(&model, h);
        Ok(match model.resolved.get(&h) {
            Some(r) => MultiValue::from_vec(
                [r.left, r.bottom, r.right - r.left, r.top - r.bottom]
                    .map(|v| Value::Number(f64::from(v * inv)))
                    .to_vec(),
            ),
            None => MultiValue::new(),
        })
    })?;

    // GetBoundsRect() (`0x49e700`): left, bottom, width, height of the union of the frame's rect,
    // its shown regions' and its shown children's, walked down (`0x4913c0`); nothing when empty.
    set_shared(lua, m, Side::Frame, "GetBoundsRect", |lua, this: Table| {
        let h = frame_handle_of(lua, &this)?;
        // Each pending region is sized first, as the walk's resize of a pending one does.
        let mut text = Vec::new();
        bounds_regions(&crate::script::model_mut_of(lua), h, &mut text);
        for rh in text {
            crate::script::measure::ensure_measured(lua, rh);
        }
        settle(lua);
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        let mut b = Rect::new(f32::MAX, f32::MAX, 0.0, 0.0);
        bounds_walk(&model, h, &mut b);
        if !(b.top > b.bottom && b.right > b.left) {
            return Ok(MultiValue::new());
        }
        let inv = 1.0 / eff_scale(&model, h);
        Ok(MultiValue::from_vec(
            [b.left, b.bottom, b.right - b.left, b.top - b.bottom]
                .map(|v| Value::Number(f64::from(v * inv)))
                .to_vec(),
        ))
    })?;
    Ok(())
}

/// Resolve the layout now if anything moved, as the reference answers a geometry query against
/// current layout; a settled tree costs one epoch compare. Deviation: `OnSizeChanged` fires at the
/// next `UiScript::resolve`, a tick after the reference's (in its rect apply), because running Lua
/// handlers inside a binding risks a borrow panic or unbounded recursion.
pub(in crate::script) fn settle(lua: &Lua) {
    let mut model = crate::script::model_mut_of(lua);
    // A settle that solved nothing moved no rect: the mutation count stands (`ModelCell`).
    let quiet = model.epoch();
    let solves = model.layout_solves;
    crate::script::UiScript::resolve_layout(&mut model);
    if model.layout_solves == solves {
        model.set_epoch(quiet);
    }
}

/// The shown linked regions under `h` that `GetBoundsRect` walks, collected into `out`.
fn bounds_regions(model: &Model, h: FrameHandle, out: &mut Vec<crate::widget::RegionHandle>) {
    let Some(f) = model.arena.frame(h) else {
        return;
    };
    out.extend(
        f.regions
            .iter()
            .copied()
            .filter(|&rh| bounds_counts(model, f, rh)),
    );
    for &c in &f.children {
        if model.arena.frame(c).is_some_and(|cf| cf.shown) {
            bounds_regions(model, c, out);
        }
    }
}

/// Whether region `rh` of frame `f` counts in `GetBoundsRect`: linked and shown; the title region
/// never reaches the linker.
fn bounds_counts(model: &Model, f: &crate::widget::Frame, rh: crate::widget::RegionHandle) -> bool {
    Some(rh) != f.title_region
        && model.arena.region(rh).is_some_and(|reg| !reg.detached)
        && !model.region_data.get(&rh).is_some_and(|d| d.hidden)
}

/// `GetBoundsRect`'s walk: grow `b` by the frame's rect, then each counted region's, then each shown
/// child's walk.
fn bounds_walk(model: &Model, h: FrameHandle, b: &mut Rect) {
    let grow = |b: &mut Rect, r: &Rect| {
        b.left = b.left.min(r.left);
        b.right = b.right.max(r.right);
        b.bottom = b.bottom.min(r.bottom);
        b.top = b.top.max(r.top);
    };
    let Some(f) = model.arena.frame(h) else {
        return;
    };
    if let Some(r) = model.resolved.get(&h) {
        grow(b, r);
    }
    for &rh in &f.regions {
        if let (true, Some(r)) = (bounds_counts(model, f, rh), model.region_resolved.get(&rh)) {
            grow(b, r);
        }
    }
    for &c in &f.children {
        if model.arena.frame(c).is_some_and(|cf| cf.shown) {
            bounds_walk(model, c, b);
        }
    }
}

pub(crate) fn eff_scale(model: &Model, h: FrameHandle) -> f32 {
    let s = model
        .arena
        .frame(h)
        .map(|f| f.effective_scale)
        .unwrap_or(1.0);
    if s.abs() < 1e-6 {
        1.0
    } else {
        s
    }
}

/// `GetWidth`/`GetHeight`: the resolved span in the frame's own units (screen ÷ effective scale),
/// else the size it was given, where 0 means derived, as in the reference. `GetWidth`/`GetHeight`
/// (`0x49d3b0`/`0x49d550`): the set size when it is nonzero, read with no resolve, even where
/// anchors stretch the frame past it; only a zero size, unless `ignoreRect` (the boolean argument,
/// `0x815500`, an absent one off, `0x49d402`/`0x49d5a2`), resolves and answers from the rect.
fn size_get(lua: &Lua, this: &Table, ignore_rect: &Value, width: bool) -> mlua::Result<f32> {
    let h = frame_handle_of(lua, this)?;
    let ignore = crate::script::binding_abi::bool_or_default(Some(ignore_rect), false);
    Ok(frame_size(lua, h, width, ignore))
}

/// The frame's size slot (read at `0x49d3e2`/`0x49d582`) in its own units, else, unless
/// `ignore_rect`, its resolved span.
pub(in crate::script) fn frame_size(
    lua: &Lua,
    h: FrameHandle,
    width: bool,
    ignore_rect: bool,
) -> f32 {
    let set = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        model
            .layout_inputs
            .get(&h)
            .map_or(0.0, |i| if width { i.width } else { i.height })
    };
    if set != 0.0 || ignore_rect {
        return set;
    }
    settle(lua);
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model");
    size_read(&model, h, width)
}

fn size_read(model: &Model, h: FrameHandle, width: bool) -> f32 {
    if let Some(r) = model.resolved.get(&h) {
        let span = if width { r.width() } else { r.height() };
        return span / eff_scale(model, h);
    }
    model
        .layout_inputs
        .get(&h)
        .map(|i| if width { i.width } else { i.height })
        .unwrap_or(0.0)
}

/// Direct `SetWidth` on a frame handle, shared by the Lua binding and the XML loader.
pub(crate) fn set_frame_width_direct(model: &mut Model, h: FrameHandle, w: f32) {
    let input = model.layout_inputs.entry(h).or_default();
    let changed = input.width.to_bits() != w.to_bits();
    input.width = w;
    if changed {
        // A size write moves no edge and no roster membership.
        model.touch_layout_frame(h);
    }
    model.note_authored_size(h);
}

/// Direct `SetHeight` on a frame handle, shared by the Lua binding and the XML loader.
pub(crate) fn set_frame_height_direct(model: &mut Model, h: FrameHandle, ht: f32) {
    let input = model.layout_inputs.entry(h).or_default();
    let changed = input.height.to_bits() != ht.to_bits();
    input.height = ht;
    if changed {
        model.touch_layout_frame(h);
    }
    model.note_authored_size(h);
}

/// Direct `SetAllPoints` to a resolved target id, shared by the Lua binding and the XML loader.
pub(crate) fn set_frame_all_points_direct(model: &mut Model, h: FrameHandle, rel_id: u32) {
    let pair = [
        Anchor::new(Point::TopLeft, rel_id, Point::TopLeft, 0.0, 0.0),
        Anchor::new(Point::BottomRight, rel_id, Point::BottomRight, 0.0, 0.0),
    ];
    let input = model.layout_inputs.entry(h).or_default();
    let same = input.anchors.len() == 2
        && input
            .anchors
            .iter()
            .zip(&pair)
            .all(|(a, b)| anchor_bits_eq(a, b));
    if !same {
        let old: Vec<u32> = input.anchors.iter().map(|a| a.relative_to).collect();
        input.anchors.clear();
        input.anchors.extend_from_slice(&pair);
        model.touch_layout_retarget_frame(h, &old, &[rel_id, rel_id]);
    }
}

/// Direct `SetPoint` on a frame handle once the target id is resolved, shared by the Lua binding
/// and the XML loader. Returns `false` when the anchor was already bit-identical at the tail.
pub(crate) fn set_frame_point_direct(
    model: &mut Model,
    h: FrameHandle,
    point: Point,
    rel_to_id: u32,
    rel_point: Point,
    x: f32,
    y: f32,
) -> bool {
    let input = model.layout_inputs.entry(h).or_default();
    let new = Anchor::new(point, rel_to_id, rel_point, x, y);
    // A no-op only when the identical anchor is already last and no earlier one has this point,
    // mirroring the retain and push below; bits compared, as the fingerprint tells -0.0 from 0.0.
    let same_at_tail = input
        .anchors
        .last()
        .is_some_and(|a| anchor_bits_eq(a, &new))
        && !input.anchors[..input.anchors.len() - 1]
            .iter()
            .any(|a| a.point == point);
    if same_at_tail {
        return false;
    }
    // Target lists are collected only for a retarget: the value-only change is the per-frame
    // idiom (a dragged window) and must stay allocation-free.
    let structural = anchor_retarget_is_structural(&input.anchors, &new);
    let old_targets: Option<Vec<u32>> =
        structural.then(|| input.anchors.iter().map(|a| a.relative_to).collect());
    input.anchors.retain(|a| a.point != point);
    input.anchors.push(new);
    match old_targets {
        None => model.touch_layout_frame(h),
        Some(old) => {
            let new_targets: Vec<u32> = model.layout_inputs[&h]
                .anchors
                .iter()
                .map(|a| a.relative_to)
                .collect();
            model.touch_layout_retarget_frame(h, &old, &new_targets);
        }
    }
    true
}

/// `SetPoint` for a frame: the argument ladder is [`super::anchor_args`], shared with regions; this
/// side supplies the default parent and commits the anchor.
fn set_point(lua: &Lua, this: &Table, args: &MultiValue) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    let (who, base) = frame_ladder_context(lua, h);
    // No model guard is alive across the ladder: its `_G` read is a `lua_gettable`, and an
    // `__index` can call back in.
    let p = parse_set_point(lua, args, &who, &base)?;

    let mut model = crate::script::model_mut_of(lua);
    let quiet = model.epoch();
    let me = model.frame_id(h);
    let parent = default_parent_id(&mut model, h);
    let rel_to_id = resolve_rel_target(&model, &p.target, &who, "SetPoint", me, parent)?;
    if !set_frame_point_direct(&mut model, h, p.point, rel_to_id, p.rel_point, p.x, p.y) {
        // The per-frame caller setting what is there: the mutation count stands too.
        model.set_epoch(quiet);
    }
    Ok(())
}

/// Whether this `SetPoint` changes the node's anchor targets, mirroring the setters' retain and
/// push: value-only exactly when one existing anchor has this point and keeps its target.
pub(crate) fn anchor_retarget_is_structural(anchors: &[Anchor], new: &Anchor) -> bool {
    let mut same_point = anchors.iter().filter(|a| a.point == new.point);
    match (same_point.next(), same_point.next()) {
        (Some(old), None) => old.relative_to != new.relative_to,
        _ => true,
    }
}

/// Bit-exact anchor equality, as the layout gate's fingerprint compares, so the two always agree.
pub(crate) fn anchor_bits_eq(a: &Anchor, b: &Anchor) -> bool {
    a.point == b.point
        && a.relative_to == b.relative_to
        && a.relative_point == b.relative_point
        && a.x_off.to_bits() == b.x_off.to_bits()
        && a.y_off.to_bits() == b.y_off.to_bits()
}

/// The default `relativeTo`: the parent, or [`SCREEN`] for a top-level frame.
pub(crate) fn default_parent_id(model: &mut Model, h: FrameHandle) -> u32 {
    match model.arena.frame(h).and_then(|f| f.parent) {
        Some(p) => model.frame_id(p),
        None => SCREEN,
    }
}
