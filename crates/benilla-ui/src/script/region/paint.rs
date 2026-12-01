//! The region paint methods: what a Texture shows and how it is tinted, blended, cropped and
//! layered.

use mlua::{Lua, MultiValue, Table, Value};

use crate::script::object::{as_f32, draw_layer_from_str, draw_layer_name};
use crate::script::{BlendMode, RegionData, TexCoords};

use super::region_handle_of;

/// The Texture's rotation (`0x483120`): the corners on a unit radius about `(cx, cy)` from `angle -
/// π/4`, UL, LL, UR then LR, stored in screen order.
pub fn rotation_corners(angle: f32, cx: f32, cy: f32) -> TexCoords {
    let (s, c) = (angle - std::f32::consts::FRAC_PI_4).sin_cos();
    let ul = [s + cx, cy - c];
    let ll = [cx - c, cy - s];
    let ur = [c + cx, s + cy];
    let lr = [cx - s, cy + c];
    TexCoords::Corners([ul, ur, lr, ll])
}

/// The Texture region's file, for the XML load to tell a newly created texture from a kept one.
pub(crate) fn texture_path_of(lua: &Lua, this: &Table) -> Option<String> {
    let rh = region_handle_of(lua, this).ok()?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    model.region_data.get(&rh).and_then(|d| d.texture.clone())
}

/// The XML load's wrap for the file its `SetTexture` just created: the load (`0x485f40`) passes
/// `horizTile`/`vertTile` and its `<TexCoords>` overhang as the create's per-axis wrap, which the
/// Lua binding cannot carry.
pub(crate) fn set_texture_wrap(lua: &Lua, this: &Table, wrap: (bool, bool)) -> mlua::Result<()> {
    let rh = region_handle_of(lua, this)?;
    crate::script::model_mut_of(lua)
        .region_data
        .entry(rh)
        .or_default()
        .wrap = wrap;
    Ok(())
}

/// Whether `rh` keeps its alpha in its vertex colour: a Texture's and a FontString's
/// `SetAlpha`/`GetAlpha` write and read that alpha (`0x48c3e0`, `0x48c4c0`; `0x48d030`,
/// `0x48cfc0`), the channel `<Color>` and `SetVertexColor` also set. A FontString's `SetAlpha`
/// keeps it linked to its font object, whose next colour push rewrites the alpha (`0x4872f0`).
fn alpha_is_vertex_alpha(model: &crate::script::Model, rh: crate::widget::RegionHandle) -> bool {
    model.arena.region(rh).is_some_and(|r| {
        matches!(
            r.kind,
            crate::widget::RegionKind::Texture | crate::widget::RegionKind::FontString
        )
    })
}

/// A region's alpha, 1 when never set: a Texture's or FontString's vertex alpha, another region's
/// own.
pub(crate) fn region_alpha(model: &crate::script::Model, rh: crate::widget::RegionHandle) -> f32 {
    let data = model.region_data.get(&rh);
    if alpha_is_vertex_alpha(model, rh) {
        data.and_then(|d| d.vertex_color).map_or(1.0, |c| c[3])
    } else {
        data.and_then(|d| d.alpha).unwrap_or(1.0)
    }
}

/// Writes a region's alpha, clamped to 0..1, where [`region_alpha`] reads it: a Texture's vertex
/// colour keeps its RGB (white when never set). The caller marks the paint.
pub(crate) fn write_region_alpha(
    model: &mut crate::script::Model,
    rh: crate::widget::RegionHandle,
    alpha: f32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    let vertex = alpha_is_vertex_alpha(model, rh);
    let d = model.region_data.entry(rh).or_default();
    if vertex {
        let [r, g, b, _] = d.vertex_color.unwrap_or([1.0; 4]);
        d.vertex_color = Some([r, g, b, alpha]);
    } else {
        d.alpha = Some(alpha);
    }
}

/// Direct `Region:SetAlpha` on a region handle, shared by the XML loader.
pub(crate) fn set_region_alpha_direct(
    model: &mut crate::script::ModelGuard<'_>,
    rh: crate::widget::RegionHandle,
    alpha: f32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    let set = model.region_data.contains_key(&rh);
    if set && region_alpha(model, rh) == alpha {
        return;
    }
    let target = crate::order::ZTarget::Region(rh);
    write_region_alpha(model.paint_mut(&[target]), rh, alpha);
}

/// Direct `Region:SetVertexColor` on a region handle, shared by the XML loader.
pub(crate) fn set_region_vertex_color_direct(
    model: &mut crate::script::ModelGuard<'_>,
    rh: crate::widget::RegionHandle,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) {
    let color = Some([r, g, b, a]);
    if model
        .region_data
        .get(&rh)
        .is_some_and(|d| d.vertex_color == color && d.font_explicit.color)
    {
        return;
    }
    let target = crate::order::ZTarget::Region(rh);
    let d = model
        .paint_mut(&[target])
        .region_data
        .entry(rh)
        .or_default();
    d.vertex_color = color;
    d.font_explicit.color = true;
}

/// Direct `Texture:SetGradient` / `SetGradientAlpha` on a region handle, shared by the XML loader.
pub(crate) fn set_region_gradient_direct(
    model: &mut crate::script::Model,
    rh: crate::widget::RegionHandle,
    vertical: bool,
    start: [f32; 4],
    end: [f32; 4],
) {
    let d = model.region_data.entry(rh).or_default();
    d.gradient = Some(crate::script::Gradient {
        vertical,
        start,
        end,
    });
}

/// Direct `Texture:SetTexture(path)` + XML wrap on a region handle; `false` when the probe
/// refuses the path, which leaves the slot as it was.
pub(crate) fn set_texture_file_direct(
    lua: &Lua,
    rh: crate::widget::RegionHandle,
    path: &str,
    xml_wrap: (bool, bool),
) -> bool {
    let (derived, loaded) = {
        let mut model = crate::script::model_mut_of(lua);
        let data = model.region_data.entry(rh).or_default();
        data.circular = false;
        data.portrait_unit = None;
        let same_path = data.texture.as_deref() == Some(path);
        if !same_path {
            data.desaturated = false;
        }
        let derived =
            !data.anchors.is_empty() && data.size.is_none_or(|(w, h)| w == 0.0 || h == 0.0);
        let mut loaded = true;
        if path.is_empty() {
            data.texture = None;
            data.fill = None;
        } else {
            let before = data.texture.clone();
            drop(model);
            let resolvable = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model");
                model.texture_probe.as_ref().is_none_or(|probe| probe(path))
            };
            let mut model = crate::script::model_mut_of(lua);
            if resolvable {
                let data = model.region_data.entry(rh).or_default();
                let created = before.as_deref() != Some(path);
                if created {
                    data.wrap = xml_wrap;
                }
                data.texture = Some(path.to_string());
                data.fill = None;
            }
            loaded = resolvable;
        }
        (derived, loaded)
    };
    if derived {
        crate::script::model_mut_of(lua).touch_layout_region(rh);
    }
    loaded
}

/// Direct `Texture:SetTexture(r, g, b, a)` solid fill on a region handle.
pub(crate) fn set_texture_color_direct(
    model: &mut crate::script::Model,
    rh: crate::widget::RegionHandle,
    rgba: [f32; 4],
) {
    let data = model.region_data.entry(rh).or_default();
    data.circular = false;
    data.portrait_unit = None;
    let derived = !data.anchors.is_empty() && data.size.is_none_or(|(w, h)| w == 0.0 || h == 0.0);
    data.fill = Some(rgba);
    data.texture = None;
    if derived {
        model.touch_layout_region(rh);
    }
}

/// Direct `SetNonBlocking` / `SetHorizTile` / `SetVertTile` on a region handle.
pub(crate) fn set_texture_non_blocking_direct(
    model: &mut crate::script::ModelGuard<'_>,
    rh: crate::widget::RegionHandle,
    on: bool,
) {
    model
        .paint_mut(&[crate::order::ZTarget::Region(rh)])
        .region_data
        .entry(rh)
        .or_default()
        .non_blocking = on;
}

pub(crate) fn set_texture_horiz_tile_direct(
    model: &mut crate::script::ModelGuard<'_>,
    rh: crate::widget::RegionHandle,
    on: bool,
) {
    model
        .paint_mut(&[crate::order::ZTarget::Region(rh)])
        .region_data
        .entry(rh)
        .or_default()
        .tile
        .0 = on;
}

pub(crate) fn set_texture_vert_tile_direct(
    model: &mut crate::script::ModelGuard<'_>,
    rh: crate::widget::RegionHandle,
    on: bool,
) {
    model
        .paint_mut(&[crate::order::ZTarget::Region(rh)])
        .region_data
        .entry(rh)
        .or_default()
        .tile
        .1 = on;
}

/// Direct `SetBlendMode` on a region handle.
pub(crate) fn set_blend_mode_direct(
    model: &mut crate::script::Model,
    rh: crate::widget::RegionHandle,
    mode: &str,
) {
    if let Some(blend) = BlendMode::parse(mode) {
        model.region_data.entry(rh).or_default().blend = blend;
    }
}

/// Direct `SetTexCoord(left, right, top, bottom)` on a region handle.
pub(crate) fn set_tex_coords_rect_direct(
    model: &mut crate::script::Model,
    rh: crate::widget::RegionHandle,
    rect: [f32; 4],
) {
    model.region_data.entry(rh).or_default().tex_coords = Some(TexCoords::Rect(rect));
}

/// Install the paint methods into `m`.
pub(super) fn install(lua: &Lua, m: &Table) -> mlua::Result<()> {
    // SetAlpha/GetAlpha: the region's alpha ([`region_alpha`]), not the owner frame's; stock
    // `CastingBarFrame.lua:133` reads it back to ramp its flash.
    m.set(
        "SetAlpha",
        lua.create_function(|lua, (this, alpha): (Table, f32)| {
            let rh = region_handle_of(lua, &this)?;
            set_region_alpha_direct(&mut crate::script::model_mut_of(lua), rh, alpha);
            Ok(())
        })?,
    )?;

    m.set(
        "GetAlpha",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(region_alpha(&model, rh))
        })?,
    )?;

    // SetVertexColor (`0x48c1c0`): `lua_tonumber` colour, and a non-number alpha keeps the current one.
    m.set(
        "SetVertexColor",
        lua.create_function(
            |lua, (this, r, g, b, a): (Table, Value, Value, Value, Value)| {
                let (r, g, b) = (as_f32(&r), as_f32(&g), as_f32(&b));
                let alpha = lua.coerce_number(a).ok().flatten().map(|n| n as f32);
                let rh = region_handle_of(lua, &this)?;
                let mut model = crate::script::model_mut_of(lua);
                let held = model.region_data.get(&rh);
                let current = held.and_then(|d| d.vertex_color).map_or(1.0, |c| c[3]);
                let color = Some([r, g, b, alpha.unwrap_or(current)]);
                if held.is_some_and(|d| d.vertex_color == color && d.font_explicit.color) {
                    return Ok(());
                }
                // Paint only: the extract re-reads this region alone.
                let target = crate::order::ZTarget::Region(rh);
                let d = model
                    .paint_mut(&[target])
                    .region_data
                    .entry(rh)
                    .or_default();
                d.vertex_color = color;
                // The slot `SetTextColor` writes on a FontString, so it overrides the font object.
                d.font_explicit.color = true;
                Ok(())
            },
        )?,
    )?;

    // GetVertexColor: white when never set.
    m.set(
        "GetVertexColor",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let c = model
                .region_data
                .get(&rh)
                .and_then(|d| d.vertex_color)
                .unwrap_or([1.0, 1.0, 1.0, 1.0]);
            Ok((c[0], c[1], c[2], c[3]))
        })?,
    )?;

    // SetGradientAlpha(orientation, r1, g1, b1, a1, r2, g2, b2, a2) and SetGradient without the
    // alphas: a two-stop gradient the client generates into the texture slot (`+0xcc`); here it is
    // stored whole and drawn as its midpoint. Any orientation but "VERTICAL", in any case, is
    // horizontal.
    for (name, with_alpha) in [("SetGradientAlpha", true), ("SetGradient", false)] {
        m.set(
            name,
            lua.create_function(move |lua, args: mlua::MultiValue| {
                let mut it = args.into_iter();
                let this: Table = match it.next() {
                    Some(Value::Table(t)) => t,
                    _ => return Err(mlua::Error::runtime("expected a region")),
                };
                let orientation = match it.next() {
                    Some(Value::String(s)) => s.to_str()?.to_string(),
                    // A missing or non-string orientation is horizontal.
                    _ => String::new(),
                };
                let n = if with_alpha { 8 } else { 6 };
                let mut c = [0.0f32; 8];
                for slot in c.iter_mut().take(n) {
                    *slot = it.next().as_ref().map(as_f32).unwrap_or(0.0);
                }
                let (start, end) = if with_alpha {
                    ([c[0], c[1], c[2], c[3]], [c[4], c[5], c[6], c[7]])
                } else {
                    // SetGradient has no alpha stops: both ends are opaque.
                    ([c[0], c[1], c[2], 1.0], [c[3], c[4], c[5], 1.0])
                };
                let rh = region_handle_of(lua, &this)?;
                let mut model = crate::script::model_mut_of(lua);
                let d = model.region_data.entry(rh).or_default();
                d.gradient = Some(crate::script::Gradient {
                    vertical: orientation.eq_ignore_ascii_case("VERTICAL"),
                    start,
                    end,
                });
                Ok(())
            })?,
        )?;
    }

    m.set(
        "SetTexture",
        // The path form reads the path and `lua_toboolean` of the third argument, the wrap on both
        // axes (`0x48c6f0`); the colour form reads up to four. `SetTexture` answers 1, or nil when
        // the path form's file does not load, as the host's `Model::texture_probe` judges; with no
        // probe the path form answers nil.
        lua.create_function(
            |lua, (this, arg, g, b, a): (Table, Value, Value, Value, Value)| {
                let rh = region_handle_of(lua, &this)?;
                // Scoped so the model borrow ends before the layout touch; the path arm drops it
                // mid-way to call the host probe.
                let (loaded, derived) = {
                    let mut model = crate::script::model_mut_of(lua);
                    // SetTexture drops any portrait mask and live-unit binding.
                    let data = model.region_data.entry(rh).or_default();
                    data.circular = false;
                    data.portrait_unit = None;
                    // SetTexture clears the desaturation: the reference writes the shader slot
                    // (`+0x128`) from an argument the binding always passes NULL. The same path
                    // returns first and keeps it, nil or "" clear it, and the colour form never
                    // writes it.
                    let same_path = matches!((&arg, &data.texture),
                    (Value::String(s), Some(cur)) if s.to_str().is_ok_and(|s| *s == **cur));
                    let colour_form = matches!(&arg, Value::Number(_) | Value::Integer(_));
                    if !same_path && !colour_form {
                        data.desaturated = false;
                    }
                    // An anchored region with an axis sized 0 takes that span from its art, so a
                    // new texture moves it; an anchorless region never resolves, so for it this
                    // is only a paint.
                    let derived = !data.anchors.is_empty()
                        && data.size.is_none_or(|(w, h)| w == 0.0 || h == 0.0);
                    // Both forms write the one texture slot (`+0xcc`), a file or an 8×8 solid, so
                    // each clears the other; neither touches the vertex colour (`+0xb8`), so a
                    // tint outlives its art.
                    let loaded = match &arg {
                        // "" clears, as nil does (stock `QuestLogFrame.lua:166`), and answers nil
                        // like a failed load; the reference's answer for "" is untraced.
                        Value::String(s) if s.to_str()?.is_empty() => {
                            data.texture = None;
                            data.fill = None;
                            false
                        }
                        // Ask the probe before writing: on a failed load the reference returns 0
                        // and keeps the texture it had. With no probe the path is stored, though
                        // the answer is nil.
                        Value::String(s) => {
                            let path = s.to_str()?.to_string();
                            drop(model);
                            let resolvable = {
                                let model = lua
                                    .app_data_ref::<crate::script::ModelCell>()
                                    .expect("model");
                                model
                                    .texture_probe
                                    .as_ref()
                                    .is_none_or(|probe| probe(&path))
                            };
                            let mut model = crate::script::model_mut_of(lua);
                            let had_probe = model.texture_probe.is_some();
                            if resolvable {
                                let data = model.region_data.entry(rh).or_default();
                                // A new file is created with the call's wrap; the same file
                                // returns before creating (`0x4b53a0`) and keeps its own.
                                if data.texture.as_deref() != Some(path.as_str()) {
                                    let tile = !matches!(g, Value::Nil | Value::Boolean(false));
                                    data.wrap = (tile, tile);
                                }
                                data.texture = Some(path);
                                data.fill = None;
                            }
                            resolvable && had_probe
                        }
                        // The colour form, the only one to read the trailing three; a non-number
                        // there takes the default a missing one does.
                        Value::Number(_) | Value::Integer(_) => {
                            let chan = |v: &Value, dflt: f32| match v {
                                Value::Number(_) | Value::Integer(_) => as_f32(v),
                                Value::String(s) => s
                                    .to_str()
                                    .ok()
                                    .and_then(|s| s.parse::<f32>().ok())
                                    .unwrap_or(dflt),
                                _ => dflt,
                            };
                            data.fill =
                                Some([as_f32(&arg), chan(&g, 0.0), chan(&b, 0.0), chan(&a, 1.0)]);
                            data.texture = None;
                            true
                        }
                        // nil clears, so the region draws nothing, and answers 1.
                        Value::Nil => {
                            data.texture = None;
                            data.fill = None;
                            true
                        }
                        _ => false,
                    };
                    (loaded, derived)
                };
                // Only the art-sized shape can move; touching the layout on every repaint would
                // reopen the resolve's change gate each frame.
                if derived {
                    crate::script::model_mut_of(lua).touch_layout_region(rh);
                }
                Ok(if loaded {
                    Value::Number(1.0)
                } else {
                    Value::Nil
                })
            },
        )?,
    )?;

    // SetDesaturated(flag), Texture only, answers shaderSupported, which stock
    // `ItemButtonTemplate.lua:69` reads to fall back to a grey tint; the renderer greys the texel,
    // so this answers 1. The flag is the bool-or-default read (default 1): no argument is on, hence
    // the `MultiValue`, nil is off, a number truncating to 0 is off, and a table, function or
    // userdata is on. Every string is on here; the reference's string arm is not.
    m.set(
        "SetDesaturated",
        lua.create_function(|lua, args: MultiValue| {
            let mut args = args.into_iter();
            let this: Table = match args.next() {
                Some(Value::Table(t)) => t,
                _ => return Ok(Value::Nil),
            };
            let on = match args.next() {
                None => true,
                Some(Value::Nil) => false,
                Some(Value::Boolean(b)) => b,
                Some(Value::Integer(i)) => i != 0,
                Some(Value::Number(n)) => n.trunc() != 0.0,
                Some(_) => true,
            };
            let rh = region_handle_of(lua, &this)?;
            let mut model = crate::script::model_mut_of(lua);
            model.region_data.entry(rh).or_default().desaturated = on;
            // 1, not true: the reference pushes the number 1.
            Ok(Value::Number(1.0))
        })?,
    )?;

    // IsDesaturated (`0x48ca30`): 1 while the desaturating shader is on, else nil; benilla always has
    // it, so the flag `SetDesaturated` stored answers.
    m.set(
        "IsDesaturated",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = crate::script::model_mut_of(lua);
            Ok(crate::script::binding_abi::flag(
                model.region_data.get(&rh).is_some_and(|d| d.desaturated),
            ))
        })?,
    )?;

    // The three `+0x160` flag pairs: `SetHorizTile` (`0x48cb60`), `SetVertTile` (`0x48cc30`) and
    // `SetNonBlocking` (`0x48caa0`) read the boolean argument (`0x815500`, an absent one on) and
    // answer nothing; their getters (`0x48cbc0`, `0x48cc90`, `0x48cb00`) answer 1 or nil.
    type FlagOf = fn(&mut RegionData) -> &mut bool;
    let flags: [(&str, &str, FlagOf); 3] = [
        ("SetHorizTile", "GetHorizTile", |d| &mut d.tile.0),
        ("SetVertTile", "GetVertTile", |d| &mut d.tile.1),
        ("SetNonBlocking", "GetNonBlocking", |d| &mut d.non_blocking),
    ];
    for (set, get, field) in flags {
        m.set(
            set,
            lua.create_function(move |lua, args: MultiValue| {
                let this = match args.front() {
                    Some(Value::Table(t)) => t.clone(),
                    _ => return Err(mlua::Error::runtime("expected a texture")),
                };
                let on = crate::script::binding_abi::bool_or_default(args.get(1), true);
                let rh = region_handle_of(lua, &this)?;
                let mut model = crate::script::model_mut_of(lua);
                let d = model.paint_mut(&[crate::order::ZTarget::Region(rh)]);
                *field(d.region_data.entry(rh).or_default()) = on;
                Ok(())
            })?,
        )?;
        m.set(
            get,
            lua.create_function(move |lua, this: Table| {
                let rh = region_handle_of(lua, &this)?;
                let mut model = crate::script::model_mut_of(lua);
                let on = model.region_data.get_mut(&rh).is_some_and(|d| *field(d));
                Ok(crate::script::binding_abi::flag(on))
            })?,
        )?;
    }

    // GetTexture, Texture only, answers one value: "Solid Texture" for the colour form, not nil,
    // and a path cut at its last `.`, even a dot in a directory name, as the client cuts it.
    m.set(
        "GetTexture",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = crate::script::model_mut_of(lua);
            let Some(data) = model.region_data.get(&rh) else {
                return Ok(None);
            };
            if data.fill.is_some() {
                return Ok(Some("Solid Texture".to_string()));
            }
            Ok(data.texture.as_ref().map(|t| match t.rfind('.') {
                Some(i) => t[..i].to_string(),
                None => t.clone(),
            }))
        })?,
    )?;

    // SetAlphaGradient(start, length), a FontString's write-on reveal: answers whether `start` is
    // still inside the text in chars, and stock `QuestFrame.lua:558` advances until it is not.
    m.set(
        "SetAlphaGradient",
        lua.create_function(|lua, (this, start, length): (Table, f32, f32)| {
            let rh = region_handle_of(lua, &this)?;
            let mut model = crate::script::model_mut_of(lua);
            let data = model.region_data.entry(rh).or_default();
            data.alpha_gradient = Some((start, length));
            let chars = data.text.as_deref().map_or(0, |t| t.chars().count());
            Ok(super::super::binding_abi::flag(start < chars as f32))
        })?,
    )?;

    // SetBlendMode stores the mode as given; an unknown name leaves it alone, as the enum lookup
    // does. Only ADD draws differently here, the others as straight alpha.
    m.set(
        "SetBlendMode",
        lua.create_function(|lua, (this, mode): (Table, String)| {
            let rh = region_handle_of(lua, &this)?;
            let mut model = crate::script::model_mut_of(lua);
            if let Some(blend) = BlendMode::parse(&mode) {
                model.region_data.entry(rh).or_default().blend = blend;
            }
            Ok(())
        })?,
    )?;
    // GetBlendMode: one string, the enum's spelling, "BLEND" when never set (the ctor's
    // `[+0xd0] = 2`). The reference's nil, for a mode outside its table, cannot arise from the five
    // modes here.
    m.set(
        "GetBlendMode",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(model
                .region_data
                .get(&rh)
                .map_or(BlendMode::default(), |d| d.blend)
                .name())
        })?,
    )?;

    // SetTexCoordModifiesRect/GetTexCoordModifiesRect: the setter is the only writer of
    // `[texture+0x124]`, the getter answers 1 or nil. Stored, not applied: there a set flag makes
    // `SetTexCoord` re-derive the rect from the UV quad.
    m.set(
        "SetTexCoordModifiesRect",
        lua.create_function(|lua, (this, arg): (Table, Value)| {
            let rh = region_handle_of(lua, &this)?;
            // The bool-or-default read with default 1, but a missing argument arrives here as nil
            // and reads false, where the reference sets the flag.
            let on = crate::script::binding_abi::bool_or_default(Some(&arg), false);
            let mut model = crate::script::model_mut_of(lua);
            model
                .region_data
                .entry(rh)
                .or_default()
                .tex_coord_modifies_rect = on;
            Ok(())
        })?,
    )?;
    m.set(
        "GetTexCoordModifiesRect",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            Ok(crate::script::binding_abi::flag(
                model
                    .region_data
                    .get(&rh)
                    .is_some_and(|d| d.tex_coord_modifies_rect),
            ))
        })?,
    )?;

    // SetDrawLayer(layer) reads the layer name alone, against the five-row table; a further
    // argument is never read, as 1.12 has no sub-level within a layer. A name off the table, or no
    // name, raises the Usage line naming the region, and the layer stays.
    m.set(
        "SetDrawLayer",
        lua.create_function(|lua, (this, layer): (Table, Value)| {
            let rh = region_handle_of(lua, &this)?;
            let dl = match &layer {
                Value::String(s) => draw_layer_from_str(&s.to_str()?),
                _ => None,
            };
            let Some(dl) = dl else {
                let name = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model");
                    crate::script::object::decode_id(&this)
                        .ok()
                        .and_then(|id| super::region_name_of(&model, id))
                };
                return Err(mlua::Error::runtime(format!(
                    "Usage: {}:SetDrawLayer(\"layer\")",
                    name.as_deref().unwrap_or("<unnamed>")
                )));
            };
            let mut model = crate::script::model_mut_of(lua);
            if let Some(region) = model.arena.region_mut(rh) {
                region.draw_layer = dl;
            }
            Ok(())
        })?,
    )?;

    // GetDrawLayer: the layer name alone.
    m.set(
        "GetDrawLayer",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let dl = model
                .arena
                .region(rh)
                .map_or(crate::order::DrawLayer::Artwork, |r| r.draw_layer);
            Ok(draw_layer_name(dl))
        })?,
    )?;

    // SetRotation(angle[, cx, cy]) (`0x48c860`): the corners turned about the centre, 0.5 each
    // unless both are numbers; a non-number angle raises.
    m.set(
        "SetRotation",
        lua.create_function(|lua, (this, args): (Table, mlua::Variadic<Value>)| {
            let num = |i: usize| match args.get(i) {
                Some(Value::Number(n)) => Some(*n as f32),
                Some(Value::Integer(n)) => Some(*n as f32),
                Some(Value::String(s)) => s.to_str().ok().and_then(|s| s.trim().parse().ok()),
                _ => None,
            };
            let rh = region_handle_of(lua, &this)?;
            let Some(angle) = num(0) else {
                let name = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model");
                    crate::script::object::decode_id(&this)
                        .ok()
                        .and_then(|id| super::region_name_of(&model, id))
                };
                return Err(mlua::Error::runtime(format!(
                    "Usage: {}:SetRotation(angle, [cx, cy])",
                    name.as_deref().unwrap_or("<unnamed>")
                )));
            };
            let (cx, cy) = num(1).zip(num(2)).unwrap_or((0.5, 0.5));
            crate::script::model_mut_of(lua)
                .region_data
                .entry(rh)
                .or_default()
                .tex_coords = Some(rotation_corners(angle, cx, cy));
            Ok(())
        })?,
    )?;

    // SetTexCoord(left, right, top, bottom), XML `<TexCoords>`: a UV sub-rect in 0..1, origin top
    // left. SetTexCoord(ULx, ULy, LLx, LLy, URx, URy, LRx, LRy): any UV quad, as stock
    // `TaxiFrame.lua:223` draws route lines, stored per corner in screen winding.
    m.set(
        "SetTexCoord",
        // Each coordinate is a bare `lua_tonumber`, so nil or a table is 0; only the count is
        // gated, 4 or 8.
        lua.create_function(|lua, (this, args): (Table, mlua::Variadic<Value>)| {
            let rest: Vec<f32> = args.iter().map(as_f32).collect();
            let rh = region_handle_of(lua, &this)?;
            let coords = match rest.len() {
                4 => Some(TexCoords::Rect([rest[0], rest[1], rest[2], rest[3]])),
                // The arguments come UL, LL, UR, LR; `TexCoords::Corners` stores TL, TR, BR, BL.
                8 => Some(TexCoords::Corners([
                    [rest[0], rest[1]], // UL → TL
                    [rest[4], rest[5]], // UR → TR
                    [rest[6], rest[7]], // LR → BR
                    [rest[2], rest[3]], // LL → BL
                ])),
                // No arguments resets to the full texture, which is not 1.12's: its gate takes 4
                // or 8.
                0 => None,
                n => {
                    return Err(mlua::Error::runtime(format!(
                        "SetTexCoord: expected 4 (edges) or 8 (corner pairs) args, got {n}"
                    )))
                }
            };
            crate::script::model_mut_of(lua)
                .region_data
                .entry(rh)
                .or_default()
                .tex_coords = coords;
            Ok(())
        })?,
    )?;

    // GetTexCoord: the four corners, the full texture when never set.
    m.set(
        "GetTexCoord",
        lua.create_function(|lua, this: Table| {
            let rh = region_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            // Eight values in the order of `SetTexCoord`'s usage string: ULx, ULy, LLx, LLy, URx,
            // URy, LRx, LRy. The four-edge form is setter-only.
            let corners = model
                .region_data
                .get(&rh)
                .and_then(|d| d.tex_coords)
                .map_or([[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]], |tc| {
                    match tc {
                        // Stored as TL, TR, BR, BL; Lua wants UL, LL, UR, LR.
                        crate::script::types::TexCoords::Corners(c) => [c[0], c[3], c[1], c[2]],
                        crate::script::types::TexCoords::Rect(_) => {
                            let [l, r, t, b] = tc.edges();
                            [[l, t], [l, b], [r, t], [r, b]]
                        }
                    }
                });
            Ok((
                corners[0][0],
                corners[0][1],
                corners[1][0],
                corners[1][1],
                corners[2][0],
                corners[2][1],
                corners[3][0],
                corners[3][1],
            ))
        })?,
    )?;
    Ok(())
}

impl crate::script::UiScript {
    /// Install the host's texture-path check behind the path form of `SetTexture`'s 1-or-nil
    /// answer; without one every path answers nil.
    pub fn set_texture_probe(&mut self, probe: crate::script::TextureProbe) {
        self.model_mut().texture_probe = Some(probe);
    }

    /// Install the host's font-path check behind `SetFont`'s 1-or-nil answer; without one every
    /// non-empty path answers 1.
    pub fn set_font_probe(&mut self, probe: crate::script::FontProbe) {
        self.model_mut().font_probe = Some(probe);
    }

    /// Install the host's texel-size check, which lets an axis sized 0 take its span from the art
    /// as the Texture's width getter falls back to the texels; without one such a region stays
    /// where it was.
    pub fn set_texture_size_probe(&mut self, probe: crate::script::TextureSizeProbe) {
        self.model_mut().texture_size_probe = Some(probe);
    }
}
