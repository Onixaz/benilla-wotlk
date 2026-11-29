//! The `Minimap` methods: zoom, the mask, the ping, the player texture and the model attributes.
//! The reference has six levels, a live index per mode and the `minimapZoom`/`minimapInsideZoom`
//! CVars (default `"3"`) that re-seed it; the app maps the index to a radius and holds the ping as
//! a world point.

use mlua::{Lua, Table};

use super::object::frame_handle_of;
use crate::widget::{KindState, MinimapState, MINIMAP_ZOOM_LEVELS};

/// Registry key of the Minimap method table.
pub(super) const REG_MINIMAP_METHODS: &str = "__benilla_minimap_methods";

/// Run `f` over a frame's Minimap state; errors on any other receiver, since the method table is
/// a plain Lua value a caller can misapply.
fn with_minimap<T>(
    lua: &Lua,
    this: &Table,
    f: impl FnOnce(&mut MinimapState) -> T,
) -> mlua::Result<T> {
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    let frame = model
        .arena
        .frame_mut(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
    match &mut frame.kind_state {
        KindState::Minimap(m) => Ok(f(m)),
        _ => Err(mlua::Error::runtime("not a Minimap")),
    }
}

/// The model half of the minimap's XML load: `minimapArrowModel` to engine children 1 to 8,
/// `minimapPlayerModel` to child 9 alone. Runs before the `<Frames>` descent, as the reference
/// chains to the base frame's XML load after.
pub(crate) fn apply_model_attrs(
    lua: &Lua,
    this: &Table,
    arrow: &str,
    player: &str,
) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    let Some(children) = model.arena.frame(h).map(|f| f.children.clone()) else {
        return Ok(());
    };
    for (i, child) in children
        .into_iter()
        .take(crate::widget::MINIMAP_ENGINE_CHILDREN)
        .enumerate()
    {
        let path = if i + 1 == crate::widget::MINIMAP_ENGINE_CHILDREN {
            player
        } else {
            arrow
        };
        if let Some(frame) = model.arena.frame_mut(child) {
            if let KindState::Model(state) = &mut frame.kind_state {
                state.path = Some(path.to_string());
            }
        }
    }
    Ok(())
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    // GetPlayerFacing (`0x60a490`): the facing of the object the active camera follows, 0 with no
    // camera, as the host pushes it ([`super::UiScript::set_camera_target_facing`]).
    lua.globals().set(
        "GetPlayerFacing",
        lua.create_function(|lua, ()| {
            Ok(lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .camera_facing
                .get()
                .unwrap_or(0.0))
        })?,
    )?;
    let m = lua.create_table()?;

    m.set(
        "GetZoom",
        // The indoor index while inside a WMO, else the outdoor one, as the reference routes.
        lua.create_function(|lua, this: Table| with_minimap(lua, &this, |m| m.active_zoom()))?,
    )?;
    m.set(
        "SetZoom",
        lua.create_function(|lua, (this, zoom): (Table, f64)| {
            // Truncated and clamped to 0..=5, into the current mode's index.
            let clamped = (zoom.max(0.0) as u8).min(MINIMAP_ZOOM_LEVELS - 1);
            let inside = with_minimap(lua, &this, |m| {
                m.set_active_zoom(clamped);
                m.inside
            })?;
            // The reference also sets the mode's CVar, which is what survives a restart. The borrow
            // above is released first: both reach the same `Model`.
            super::cvars::set_from_engine(
                &mut crate::script::model_mut_of(lua),
                if inside {
                    "minimapInsideZoom"
                } else {
                    "minimapZoom"
                },
                clamped.to_string(),
            );
            Ok(())
        })?,
    )?;
    m.set(
        // The disc's mask art, write-only as in the reference. An absent or empty path restores the
        // default circle rather than unmasking the map; what the reference's does with one is
        // untraced.
        "SetMaskTexture",
        lua.create_function(|lua, (this, path): (Table, Option<String>)| {
            let path = path.filter(|p| !p.is_empty());
            with_minimap(lua, &this, |m| m.mask_texture = path)
        })?,
    )?;
    m.set(
        "GetZoomLevels",
        lua.create_function(|lua, this: Table| {
            // The reference's constant, with the receiver still validated.
            with_minimap(lua, &this, |_| MINIMAP_ZOOM_LEVELS)
        })?,
    )?;
    m.set(
        "PingLocation",
        // Centre-relative offsets in the widget's own units, x right and y up, a fraction of its
        // size (`0x57ed70`), parked in root units for the app to resolve in the frame it draws the
        // map; one pending click, not one per widget.
        lua.create_function(|lua, (this, x, y): (Table, f32, f32)| {
            with_minimap(lua, &this, |_| ())?;
            let h = frame_handle_of(lua, &this)?;
            let mut model = crate::script::model_mut_of(lua);
            let scale = crate::script::object::layout_methods::eff_scale(&model, h);
            model.minimap_ping_request = Some((x * scale, y * scale));
            Ok(())
        })?,
    )?;
    m.set(
        "GetPingPosition",
        // Fractions of the widget side from its centre (`MINIMAP_PING`'s arg2/arg3 space), which
        // the app recomputes from the world point each frame. Always two numbers: the stock
        // `Minimap_OnUpdate` multiplies them for 5 s, so a nil would error every frame.
        lua.create_function(|lua, this: Table| {
            with_minimap(lua, &this, |_| ())?;
            let (x, y) = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .minimap_ping;
            Ok((x, y))
        })?,
    )?;
    // SetPlayerTextureHeight/Width (`0x57e1c0`/`0x57e280`): frame units, else the named Usage.
    for (name, axis, usage) in [
        ("SetPlayerTextureWidth", 0, "SetPlayerTextureWidth(Width)"),
        (
            "SetPlayerTextureHeight",
            1,
            "SetPlayerTextureHeight(height)",
        ),
    ] {
        m.set(
            name,
            lua.create_function(move |lua, (this, size): (Table, mlua::Value)| {
                let Some(size) = lua.coerce_number(size)? else {
                    let who: Option<String> =
                        this.get::<mlua::Function>("GetName")?.call(this.clone())?;
                    return Err(mlua::Error::runtime(format!(
                        "Usage: {}:{usage}",
                        who.as_deref()
                            .unwrap_or(super::object::anchor_args::UNNAMED)
                    )));
                };
                with_minimap(lua, &this, |m| m.player_texture_size[axis] = size as f32)
            })?,
        )?;
    }
    // The art setters: a string, else the named Usage, and a file that does not load raises. The
    // six blip and arrow arts are each one texture every minimap shares (`0x583980`..`0x583f60`),
    // the player arrow's is the frame's own (`0x57e100`); the usage and load-error texts are the
    // reference's, its `SetCorspePOITexture` spelling included. Stored, not drawn: the app's
    // minimap paints its stock art.
    for (name, usage, load) in [
        ("SetIconTexture", "SetIconTexture", "SetIconTexture"),
        ("SetBlipTexture", "SetBlipTexture", "SetBlipTexture"),
        (
            "SetClassBlipTexture",
            "SetClassBlipTexture",
            "SetClassBlipTexture",
        ),
        ("SetPOIArrowTexture", "SetPOITexture", "SetPOITexture"),
        (
            "SetStaticPOIArrowTexture",
            "SetStaticPOITexture",
            "SetStaticPOITexture",
        ),
        (
            "SetCorpsePOIArrowTexture",
            "SetCorpsePOITexture",
            "SetCorspePOITexture",
        ),
        ("SetPlayerTexture", "SetPlayerTexture", "SetPlayerTexture"),
    ] {
        m.set(
            name,
            lua.create_function(move |lua, (this, file): (Table, mlua::Value)| {
                let who = || -> mlua::Result<String> {
                    let n: Option<String> =
                        this.get::<mlua::Function>("GetName")?.call(this.clone())?;
                    Ok(n.unwrap_or_else(|| super::object::anchor_args::UNNAMED.to_string()))
                };
                let file = match &file {
                    mlua::Value::String(s) => s.to_str()?.to_string(),
                    mlua::Value::Integer(_) | mlua::Value::Number(_) => lua
                        .coerce_string(file.clone())?
                        .map(|s| s.to_string_lossy())
                        .unwrap_or_default(),
                    _ => {
                        return Err(mlua::Error::runtime(format!(
                            "Usage: {}:{usage}(\"file\")",
                            who()?
                        )))
                    }
                };
                // The blip setter alone also refuses an empty name.
                if name == "SetBlipTexture" && file.is_empty() {
                    return Err(mlua::Error::runtime(format!(
                        "Usage: {}:{usage}(\"file\")",
                        who()?
                    )));
                }
                with_minimap(lua, &this, |_| ())?;
                // The player setter's loader takes an empty name as a clear: it frees the texture
                // and answers success (`0x485a21` to `0x485ac0`, `1` at `0x485ae2`), so no arrow
                // draws and nothing raises. Carbonite hides the stock arrow this way.
                if name == "SetPlayerTexture" && file.is_empty() {
                    return with_minimap(lua, &this, |m| m.player_texture = Some(file));
                }
                let loads = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    model
                        .texture_size_probe
                        .as_ref()
                        .is_none_or(|probe| probe(&file).is_some())
                };
                if !loads {
                    return Err(mlua::Error::runtime(format!(
                        "{}:{load}(): Couldn't load the file {file}",
                        who()?
                    )));
                }
                if name == "SetPlayerTexture" {
                    with_minimap(lua, &this, |m| m.player_texture = Some(file))
                } else {
                    crate::script::model_mut_of(lua)
                        .minimap_art
                        .insert(name, file);
                    Ok(())
                }
            })?,
        )?;
    }
    lua.set_named_registry_value(REG_MINIMAP_METHODS, m)?;
    Ok(())
}
