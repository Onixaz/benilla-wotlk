//! The `Minimap` methods: zoom, the mask, the ping, the player texture and the model attributes.
//! The reference has six levels, a live index per mode and the `minimapZoom`/`minimapInsideZoom`
//! CVars (default `"3"`) that re-seed it; the app maps the index to a radius and holds the ping as
//! a world point.

use mlua::{Lua, Table, Value};

use super::object::{frame_handle_of, layout_methods};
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

/// The minimap's indoor flag at the call, which picks the zoom index (`0x7f3b40`).
fn inside() -> bool {
    super::live::read_live(|l| l.minimap_inside()).unwrap_or(false)
}

/// `rotateMinimap`'s int (`[0xbd093c]+0x30`), which turns the ping offsets by the minimap's facing.
fn rotates(model: &super::Model) -> bool {
    model
        .cvars
        .get("rotateminimap")
        .is_some_and(|c| super::cvars::sstr_to_int(&c.value) != 0)
}

/// The live zoom indices `[outdoor, indoor]` at the call (`0xaf4e4c`, `0xaf4e50`): the lent
/// view's statics, else the VM's own pair.
fn zoom_indices(model: &super::Model) -> [u8; 2] {
    super::live::read_live(|l| l.minimap_zoom())
        .flatten()
        .unwrap_or(model.minimap_zoom)
}

/// The view radius in yards (`0x7f3b90`): the live index for the indoor flag at the call.
fn view_radius(model: &super::Model) -> f32 {
    let [zoom, inside_zoom] = zoom_indices(model);
    crate::widget::minimap_view_radius(zoom, inside_zoom, inside())
}

/// The ping's offsets from the player as fractions of the view diameter, x right and y up
/// (`0x57efe0`, `0x57eb80`): turned back by the minimap's facing while it rotates.
fn ping_offsets(model: &super::Model, radius: f32, player: (f32, f32)) -> (f32, f32) {
    let point = super::live::read_live(|l| l.minimap_ping_point()).unwrap_or((0.0, 0.0));
    let (ox, oy) = (point.0 - player.0, point.1 - player.1);
    let turn = if rotates(model) {
        model.minimap_facing
    } else {
        0.0
    };
    let (s, c) = turn.sin_cos();
    let k = 1.0 / (radius + radius);
    (k * (ox * s - oy * c), k * (ox * c + oy * s))
}

/// The ping seat (`0x57eb80`): nothing without the player object; else the point is stored, and
/// `MINIMAP_PING` fires inside the caller with the pinger's token, `player` unless a party slot
/// (`partyN`) or then a raid row (`raidN`) holds the guid, and the offsets measured now.
pub(crate) fn seat_ping(lua: &Lua, guid: u64, point: (f32, f32)) {
    let Some(player) = super::live::read_live(|l| l.player_world_xy()).flatten() else {
        return;
    };
    let me = super::live::read_live(|l| l.active_player()).flatten();
    let token = if Some(guid) == me {
        "player".to_string()
    } else {
        match super::live::read_live(|l| l.group_membership(guid)).flatten() {
            Some(super::GroupMembership {
                party_slot: Some(i),
                ..
            }) => format!("party{}", i + 1),
            Some(super::GroupMembership {
                raid_row: Some(j), ..
            }) => format!("raid{}", j + 1),
            _ => "player".to_string(),
        }
    };
    super::live::write_live(|l| l.set_minimap_ping_point(point));
    let (x, y) = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let radius = view_radius(&model);
        ping_offsets(&model, radius, player)
    };
    super::tick::fire_event_into(
        lua,
        "MINIMAP_PING",
        vec![
            super::ScriptValue::Str(token),
            super::ScriptValue::Number(f64::from(x)),
            super::ScriptValue::Number(f64::from(y)),
        ],
    );
}

/// The minimap's layer update after its `OnUpdate` (`0x57c6a0`): the facing of what the camera
/// follows, read now, turns it (`0x57bcc0`): its own facing and the shared one the ping verbs read
/// (`0xbeba70`), and its player arrow, held at 0 while the map rotates. Nothing with no camera.
pub(super) fn update(lua: &Lua, h: crate::widget::FrameHandle) {
    let Some(facing) = super::live::read_live(|l| l.camera_target_facing()).flatten() else {
        return;
    };
    let mut model = crate::script::model_mut_of(lua);
    let quiet = model.epoch();
    let rotates = rotates(&model);
    let (arrow, turned) = match model.arena.frame_mut(h).map(|f| &mut f.kind_state) {
        Some(KindState::Minimap(m)) => {
            let turned = m.facing != facing;
            m.facing = facing;
            (m.player_arrow, turned)
        }
        _ => return,
    };
    model.minimap_facing = facing;
    let turn = if rotates { 0.0 } else { facing };
    let mut moved = false;
    // The draw turns the map and arrow by the stored facing (`0x5820af`, `0x5820e5`): a new one
    // re-reads the Minimap's own entry, and an unanchored arrow pane's.
    let mut marks = [crate::order::ZTarget::Frame(h); 2];
    let mut n = usize::from(turned);
    if let Some(a) = arrow {
        // The arrow draws in the minimap's overlay; its pane paints only if an addon anchors it.
        let paints = model.resolved.contains_key(&a);
        if let Some(KindState::Model(state)) = model.arena.frame_mut(a).map(|f| &mut f.kind_state) {
            if state.facing != turn {
                state.facing = turn;
                moved |= paints;
                marks[n] = crate::order::ZTarget::Frame(a);
                n += 1;
            }
        }
    }
    if !moved {
        model.set_epoch(quiet);
        if n > 0 {
            model.paint_mut(&marks[..n]);
        }
    }
}

/// The minimap draw's compass turn (`0x581e80`): each shown minimap turns a visible
/// `MinimapCompassTexture` by minus its facing while the map rotates, else back to 0 (`0x57d5b0`),
/// its corners written when the angle moves.
pub(super) fn paint(lua: &Lua) {
    let angles: Vec<f32> = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let rotates = rotates(&model);
        model
            .arena
            .minimap_kinds()
            .iter()
            .filter(|&&h| model.arena.glance(h).is_some_and(|g| g.visible))
            .filter_map(|&h| match model.arena.frame(h).map(|f| &f.kind_state) {
                Some(KindState::Minimap(m)) => Some(if rotates { -m.facing } else { 0.0 }),
                _ => None,
            })
            .collect()
    };
    if angles.is_empty() {
        return;
    }
    let Ok(mlua::Value::Table(t)) = lua.globals().get::<mlua::Value>("MinimapCompassTexture")
    else {
        return;
    };
    let Ok(rh) = super::region::region_handle_of(lua, &t) else {
        return;
    };
    let visible = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        !model.region_data.get(&rh).is_some_and(|d| d.hidden)
            && model
                .arena
                .region(rh)
                .and_then(|r| model.arena.frame(r.owner))
                .is_some_and(|f| f.effective_visible)
    };
    if !visible {
        return;
    }
    // With no disc mask the draw returns before either turn (`0x581e89`): the corners stay put.
    // Checked after compass visibility: with `rotateMinimap` off (default), `MinimapCompassTexture`
    // is hidden, so steady-state frames skip the live world view lookup altogether.
    if !super::live::read_live(|l| l.minimap_has_mask()).unwrap_or(true) {
        return;
    }
    let mut model = crate::script::model_mut_of(lua);
    for radians in angles {
        let coords = Some(super::region::rotation_corners(radians, 0.5, 0.5));
        if model.region_data.get(&rh).map(|d| d.tex_coords) != Some(coords) {
            model.region_data.entry(rh).or_default().tex_coords = coords;
        }
    }
}

/// `lua_isnumber` then `lua_tonumber`: a number, or a string Lua reads as one.
fn lua_number(lua: &Lua, v: &mlua::Value) -> mlua::Result<Option<f64>> {
    Ok(match v {
        mlua::Value::Integer(i) => Some(*i as f64),
        mlua::Value::Number(n) => Some(*n),
        mlua::Value::String(_) => lua.coerce_number(v.clone())?,
        _ => None,
    })
}

/// `SetZoom`'s index: truncated to an int64 whose low dword is passed (`0x57c003`), then compared
/// unsigned against 5 (`0x7f3afb`-`0x7f3b02`), so a negative level clamps to 5. An out-of-range
/// or NaN level is the x87 integer indefinite, whose low dword is 0.
fn zoom_index(level: f64) -> u8 {
    // 2^63: `fistp` stores a truncated value in `[-2^63, 2^63)`; NaN fails both tests.
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    let t = level.trunc();
    let low = if (-TWO_63..TWO_63).contains(&t) {
        t as i64 as u32
    } else {
        0
    };
    low.min(u32::from(MINIMAP_ZOOM_LEVELS - 1)) as u8
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    // GetPlayerFacing (`0x60a490`): the facing of the object the active camera follows, else the
    // camera's own facing when that object is not held (`0x60a4ea`), 0 with no camera (`0x60a49f`);
    // read at the call.
    lua.globals().set(
        "GetPlayerFacing",
        lua.create_function(|_, ()| {
            Ok(super::live::read_live(|l| l.camera_target_facing())
                .flatten()
                .unwrap_or(0.0))
        })?,
    )?;
    let m = lua.create_table()?;

    m.set(
        "GetZoom",
        // The index of the side last drawn (`0x7f3b40`); `self` is never read (`0x57bf90`).
        lua.create_function(|lua, _: mlua::Value| {
            let inside = inside();
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(zoom_indices(&model)[usize::from(inside)])
        })?,
    )?;
    m.set(
        "SetZoom",
        lua.create_function(|lua, (_, zoom): (mlua::Value, mlua::Value)| {
            // Only argument 2 is read, a non-number the usage error (`0x57bfdd`, `0x57c01c`).
            let Some(zoom) = lua_number(lua, &zoom)? else {
                return Err(mlua::Error::runtime("Usage: SetZoom(level)"));
            };
            let index = zoom_index(zoom);
            let inside = inside();
            // The mode's static is written (`0x7f3b09`), in the lent view and the VM's stand-in.
            let mut model = crate::script::model_mut_of(lua);
            let changed = zoom_indices(&model)[usize::from(inside)] != index;
            model.minimap_zoom[usize::from(inside)] = index;
            super::live::write_live(|l| l.set_minimap_zoom(inside, index));
            // Only a changed index sets the mode's CVar, which is what survives a restart
            // (`0x7f3b07`-`0x7f3b2d`).
            if changed {
                super::cvars::set_from_engine(
                    &mut model,
                    if inside {
                        "minimapInsideZoom"
                    } else {
                        "minimapZoom"
                    },
                    index.to_string(),
                );
            }
            Ok(())
        })?,
    )?;
    m.set(
        // The disc's mask art, loaded in the call (`0x583860`): a non-string is the usage error;
        // the old mask is closed first, so a file that does not load raises over the solid stand-in.
        "SetMaskTexture",
        lua.create_function(|lua, (this, path): (Table, mlua::Value)| {
            with_minimap(lua, &this, |_| ())?;
            let who = || -> mlua::Result<String> {
                let n: Option<String> =
                    this.get::<mlua::Function>("GetName")?.call(this.clone())?;
                Ok(n.unwrap_or_else(|| super::object::anchor_args::UNNAMED.to_string()))
            };
            let path = match &path {
                mlua::Value::String(s) => s.to_str()?.to_string(),
                mlua::Value::Integer(_) | mlua::Value::Number(_) => lua
                    .coerce_string(path.clone())?
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default(),
                _ => {
                    return Err(mlua::Error::runtime(format!(
                        "Usage: {}:SetMaskTexture(\"file\")",
                        who()?
                    )))
                }
            };
            if !super::live::write_live(|l| l.set_minimap_mask(&path)).unwrap_or(true) {
                return Err(mlua::Error::runtime(format!(
                    "{}:SetMaskTexture(): Couldn't load the file {path}",
                    who()?
                )));
            }
            Ok(())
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
        // `PingLocation(x, y)` (`0x57ed70`): nothing without the player object; the offsets, in the
        // frame's own units from its centre (x right, y up), are fractions of the view diameter (y of
        // the frame's width, x of its height), turned by the minimap's facing while it rotates, and added to the
        // player's point. In a party or raid `MSG_MINIMAP_PING` goes out (`0x57ef25`), then the
        // seat stores it and fires `MINIMAP_PING`, all inside the call.
        lua.create_function(|lua, (this, x, y): (Value, Value, Value)| {
            let Some(player) = super::live::read_live(|l| l.player_world_xy()).flatten() else {
                return Ok(());
            };
            let (mut dx, mut dy) = (0.0_f32, 0.0_f32);
            // Both offsets `lua_isnumber`, numeric strings included (`0x57edbb`, `0x57edce`);
            // otherwise the ping seats at the player's own point, receiver unread (`0x57eefd`).
            let (x, y) = (lua.coerce_number(x)?, lua.coerce_number(y)?);
            if let (Some(x), Some(y)) = (x, y) {
                let (x, y) = (x as f32, y as f32);
                // The receiver only on this path (`0x57edfa`).
                let this = match this {
                    Value::Table(t) => t,
                    _ => return Err(mlua::Error::runtime(
                        "Attempt to find 'this' in non-table object (used '.' instead of ':' ?)",
                    )),
                };
                with_minimap(lua, &this, |_| ())?;
                let h = frame_handle_of(lua, &this)?;
                // The size slots, in the same own units as the Lua offsets: no effective scale
                // enters (`0x57ee20` and `0x49d45d` are the one NDC/DDC factor, both ways).
                let width = layout_methods::frame_size(lua, h, true, false);
                let height = layout_methods::frame_size(lua, h, false, false);
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let diameter = 2.0 * view_radius(&model);
                // A zero slot divides by zero in 12340; the resolved span stands in (DEVIATIONS.md).
                if width > 0.0 && height > 0.0 {
                    // Screen right is world -y, screen up world +x; y over the width (`0x57ee5f`),
                    // x over the height (`0x57ee71`), as 12340 pairs them.
                    let east = x / height * diameter;
                    let north = y / width * diameter;
                    (dx, dy) = (north, -east);
                }
                if rotates(&model) {
                    let (s, c) = model.minimap_facing.sin_cos();
                    (dx, dy) = (dx * c - dy * s, dx * s + dy * c);
                }
            }
            let point = (player.0 + dx, player.1 + dy);
            let grouped = super::live::read_live(|l| l.group_cells())
                .flatten()
                .is_some_and(|c| c.first_slot != 0 || c.raid_count != 0);
            if grouped {
                super::live::write_live(|l| l.minimap_ping_send(point.0, point.1));
            }
            let me = super::live::read_live(|l| l.active_player())
                .flatten()
                .unwrap_or(0);
            // The seat, inside the call (`0x57efcd`).
            seat_ping(lua, me, point);
            Ok(())
        })?,
    )?;
    m.set(
        "GetPingPosition",
        // `GetPingPosition()` (`0x57efe0`): the stored point's offsets from the player now, as
        // fractions of the view diameter (x right, y up); 0, 0 without the player object.
        lua.create_function(|lua, this: Table| {
            with_minimap(lua, &this, |_| ())?;
            let Some(player) = super::live::read_live(|l| l.player_world_xy()).flatten() else {
                return Ok((0.0_f32, 0.0_f32));
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(ping_offsets(&model, view_radius(&model), player))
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
                    // The blip setter has already freed the drawn atlas and stored the failed
                    // load (`0x583eee`) when it raises (`0x583f0f`): the old atlas draws no more.
                    if name == "SetBlipTexture" {
                        super::live::write_live(|l| l.set_minimap_blips(&file));
                    }
                    return Err(mlua::Error::runtime(format!(
                        "{}:{load}(): Couldn't load the file {file}",
                        who()?
                    )));
                }
                if name == "SetPlayerTexture" {
                    with_minimap(lua, &this, |m| m.player_texture = Some(file))
                } else {
                    if name == "SetBlipTexture" {
                        super::live::write_live(|l| l.set_minimap_blips(&file));
                    }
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
