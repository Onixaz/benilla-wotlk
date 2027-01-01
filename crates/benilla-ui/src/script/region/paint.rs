//! The region paint methods: what a Texture shows and how it is tinted, blended, cropped and
//! layered.

use crate::script::binding_abi::as_f32;
use mlua::{Lua, MultiValue, Table, Value};

use crate::script::binding_abi::{colour_alpha, colour_channel, colour_rgba, number_of};
use crate::script::object::{draw_layer_from_str, draw_layer_name};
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

/// A region's alpha, 1 when never set: both Texture and FontString keep their alpha in
/// [`RegionData::vertex_color`] (`0x48c3e0`/`0x48c4c0`, `0x48d030`/`0x48cfc0`), while title
/// regions expose neither method (`0x49e500` → `0x49ca90`).
pub(crate) fn region_alpha(model: &crate::script::Model, rh: crate::widget::RegionHandle) -> f32 {
    model
        .region_data
        .get(&rh)
        .and_then(|d| d.vertex_color)
        .map_or(1.0, |c| c[3])
}

/// Writes a region's alpha, clamped to 0..1, into [`RegionData::vertex_color`] keeping its RGB
/// (white when never set) and leaving a FontString's font-object link intact (`0x48d030`). The
/// caller marks the paint.
pub(crate) fn write_region_alpha(
    model: &mut crate::script::Model,
    rh: crate::widget::RegionHandle,
    alpha: f32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    let d = model.region_data.entry(rh).or_default();
    let [r, g, b, _] = d.vertex_color.unwrap_or([1.0; 4]);
    d.vertex_color = Some([r, g, b, alpha]);
}

/// Direct `Region:SetAlpha` on a region handle, shared by the XML loader.
pub(crate) fn set_region_alpha_direct(
    model: &mut crate::script::ModelGuard<'_>,
    rh: crate::widget::RegionHandle,
    alpha: f32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    let set = model.region_data.contains_key(&rh);
    // A gradient reads as alpha 1 and is still replaced by writing it (`0x487a10`).
    let gradient = |d: &RegionData| d.live_gradient().is_some();
    if set && !model.region_data.get(&rh).is_some_and(gradient) && region_alpha(model, rh) == alpha
    {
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
/// It writes the vertex colour's slots (`0x487b00`), so it replaces a colour set before it.
pub(crate) fn set_region_gradient_direct(
    model: &mut crate::script::ModelGuard<'_>,
    rh: crate::widget::RegionHandle,
    vertical: bool,
    start: [f32; 4],
    end: [f32; 4],
) {
    let target = crate::order::ZTarget::Region(rh);
    let d = model
        .paint_mut(&[target])
        .region_data
        .entry(rh)
        .or_default();
    // Packed to bytes by the client, so a stop stays inside 0..1.
    let clamp = |c: [f32; 4]| c.map(|v| v.clamp(0.0, 1.0));
    d.gradient = Some(crate::script::Gradient {
        vertical,
        start: clamp(start),
        end: clamp(end),
    });
    d.vertex_color = None;
}

/// Direct `Texture:SetTexture(path)` + XML wrap on a region handle (`0x4859e0`); `false` when the
/// probe refuses the path, leaving the slot untouched.
pub(crate) fn set_texture_file_direct(
    lua: &Lua,
    rh: crate::widget::RegionHandle,
    path: &str,
    xml_wrap: (bool, bool),
) -> bool {
    if path.is_empty() {
        let derived = {
            let mut model = crate::script::model_mut_of(lua);
            let data = model.region_data.entry(rh).or_default();
            data.circular = false;
            data.portrait_unit = None;
            data.desaturated = false;
            let derived =
                !data.anchors.is_empty() && data.size.is_none_or(|(w, h)| w == 0.0 || h == 0.0);
            data.texture = None;
            data.fill = None;
            derived
        };
        if derived {
            crate::script::model_mut_of(lua).touch_layout_region(rh);
        }
        return true;
    }
    // Same path returns before creating (`0x4859e0`); a refused probe returns 0 before touching any
    // slot state or notifying layout.
    {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        if model
            .region_data
            .get(&rh)
            .is_some_and(|d| d.texture.as_deref() == Some(path))
        {
            return true;
        }
        if !model.texture_probe.as_ref().is_none_or(|probe| probe(path)) {
            return false;
        }
    }
    let derived = {
        let mut model = crate::script::model_mut_of(lua);
        let data = model.region_data.entry(rh).or_default();
        data.circular = false;
        data.portrait_unit = None;
        data.desaturated = false;
        let derived =
            !data.anchors.is_empty() && data.size.is_none_or(|(w, h)| w == 0.0 || h == 0.0);
        data.wrap = xml_wrap;
        data.texture = Some(path.to_string());
        data.fill = None;
        derived
    };
    if derived {
        crate::script::model_mut_of(lua).touch_layout_region(rh);
    }
    true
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

    // SetVertexColor (`0x48c1c0`, FontString's `0x48cf30`): the colour read `0x960420`, each
    // channel a clamped `lua_tonumber`, and a non-number alpha keeps the current one (`0x48c218`).
    m.set(
        "SetVertexColor",
        lua.create_function(
            |lua, (this, r, g, b, a): (Table, Value, Value, Value, Value)| {
                let (r, g, b) = (
                    colour_channel(lua, &r),
                    colour_channel(lua, &g),
                    colour_channel(lua, &b),
                );
                let alpha = colour_alpha(lua, &a);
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

    // SetGradientAlpha(orientation, r1, g1, b1, a1, r2, g2, b2, a2) (`0x48c310`) and SetGradient
    // without the alphas (`0x48c240`): the four vertex colours. The orientation is `HORIZONTAL` or
    // `VERTICAL` in any case (`0x815110`); anything else raises the usage error. Each end is one
    // colour read from argument 3 and then 7 (`0x960420`: an alpha that is no number is 1) or 3
    // and then 6 (`0x61be50`: opaque).
    for (name, with_alpha, args_usage) in [
        (
            "SetGradientAlpha",
            true,
            "minR, minG, minB, minA, maxR, maxG, maxB, maxA",
        ),
        ("SetGradient", false, "minR, minG, minB, maxR, maxG, maxB"),
    ] {
        m.set(
            name,
            lua.create_function(move |lua, args: mlua::MultiValue| {
                let mut it = args.into_iter();
                let this: Table = match it.next() {
                    Some(Value::Table(t)) => t,
                    _ => return Err(mlua::Error::runtime("expected a region")),
                };
                let rh = region_handle_of(lua, &this)?;
                let vertical = match it.next() {
                    Some(Value::String(s)) if s.to_str()?.eq_ignore_ascii_case("VERTICAL") => true,
                    Some(Value::String(s)) if s.to_str()?.eq_ignore_ascii_case("HORIZONTAL") => {
                        false
                    }
                    _ => {
                        let region = {
                            let model = lua
                                .app_data_ref::<crate::script::ModelCell>()
                                .expect("model");
                            crate::script::object::decode_id(&this)
                                .ok()
                                .and_then(|id| super::region_name_of(&model, id))
                        };
                        return Err(mlua::Error::runtime(format!(
                            "Usage: {}:{name}(\"orientation\", {args_usage})",
                            region.as_deref().unwrap_or("<unnamed>")
                        )));
                    }
                };
                let mut end_colour = || {
                    let mut next = || it.next().unwrap_or(Value::Nil);
                    let (r, g, b) = (next(), next(), next());
                    let a = if with_alpha { next() } else { Value::Nil };
                    // SetGradient has no alpha stops: both ends are opaque.
                    colour_rgba(lua, &r, &g, &b, &a)
                };
                let start = end_colour();
                let end = end_colour();
                let mut model = crate::script::model_mut_of(lua);
                set_region_gradient_direct(&mut model, rh, vertical, start, end);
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
                    // The colour form is the one whose first argument passes `is-number`
                    // (`0x48c71f`), so a numeric string is a colour, not a path.
                    let colour_form = number_of(lua, &arg)?.is_some();
                    if !same_path && !colour_form {
                        data.desaturated = false;
                    }
                    // An anchored region with an axis sized 0 takes that span from its art, so a
                    // new texture moves it; an anchorless region never resolves, so for it this
                    // is only a paint.
                    let derived = !data.anchors.is_empty()
                        && data.size.is_none_or(|(w, h)| w == 0.0 || h == 0.0);
                    // Both forms write the one texture slot (`+0xd4`), a file or an 8×8 solid, so
                    // each clears the other; neither touches the vertex colours (`+0xac`), so a
                    // tint or a gradient outlives its art.
                    let loaded = match &arg {
                        // The colour form, the only one to read the trailing three, through the
                        // colour read `0x960420` (`0x48c73e`): a non-number g or b is 0, as a
                        // missing one is, and an alpha that is no number 1.
                        _ if colour_form => {
                            data.fill = Some(colour_rgba(lua, &arg, &g, &b, &a));
                            data.texture = None;
                            true
                        }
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
    // so this answers 1. The flag is the boolean argument (`0x815500`, an absent one on,
    // `0x48c9d0`).
    m.set(
        "SetDesaturated",
        lua.create_function(|lua, args: MultiValue| {
            let mut args = args.into_iter();
            let this: Table = match args.next() {
                Some(Value::Table(t)) => t,
                _ => return Ok(Value::Nil),
            };
            let on = crate::script::binding_abi::bool_or_default(args.next().as_ref(), true);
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
