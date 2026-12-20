//! The world map's arrow frames, the seven bindings `WorldMapFrame.lua` and
//! `Blizzard_BattlefieldMinimap.lua` call. 12340 keeps two pairs per UI session, the world map's
//! (`0x544750`: `PlayerArrowFrame`, `PlayerArrowEffectFrame`) and the battlefield minimap's
//! (`0x5448a0`: `PlayerMiniArrowFrame`, `PlayerMiniArrowEffectFrame`): named `Model` frames made by
//! the first `Create`, never freed, their rect the arrow file's bounding box and their facing the
//! player's. Each binding moves, shows or turns both of a pair.

use mlua::{Lua, MultiValue, ObjectLike, Table, Value};

use super::binding_abi::bool_or_default;
use super::object::{create_frame, decode_id, frame_handle_of, frame_wrapper, point_from_str};
use super::Model;

/// The arrow's model, not `Rotating-MinimapArrow`.
pub const ARROW_MODEL: &str = "Interface\\Minimap\\MinimapArrow.mdx";

/// Half the file's bounding box, which is the size-less pane's rect in layout units (33.5 x 33.7
/// FrameXML units at 4:3); centres the model there.
fn centre_of(facts: Option<&crate::widget::ModelFileFacts>) -> (f32, f32, f32) {
    facts.map_or((0.0, 0.0, 0.0), |f| {
        let (x, y) = f.extent();
        (x * 0.5, y * 0.5, 0.0)
    })
}

/// Which of the two pairs a binding addresses.
#[derive(Clone, Copy)]
enum Arrow {
    World,
    Mini,
}

impl Arrow {
    fn slot(self, model: &Model) -> Option<(u32, u32)> {
        match self {
            Arrow::World => model.worldmap.arrow_world,
            Arrow::Mini => model.worldmap.arrow_mini,
        }
    }
    fn set_slot(self, model: &mut Model, ids: (u32, u32)) {
        match self {
            Arrow::World => model.worldmap.arrow_world = Some(ids),
            Arrow::Mini => model.worldmap.arrow_mini = Some(ids),
        }
    }
    /// The pair's names (`0x544750`, `0x5448a0`).
    fn names(self) -> [&'static str; 2] {
        match self {
            Arrow::World => ["PlayerArrowFrame", "PlayerArrowEffectFrame"],
            Arrow::Mini => ["PlayerMiniArrowFrame", "PlayerMiniArrowEffectFrame"],
        }
    }
    /// The model scale over `G48`: `5/3` for the world map, `10/9` for the mini, so the arrow keeps
    /// its apparent size as the window's shape changes.
    fn scale_over_g48(self) -> f32 {
        match self {
            Arrow::World => 5.0 / 3.0,
            Arrow::Mini => 10.0 / 9.0,
        }
    }
    fn usage_create(self) -> &'static str {
        match self {
            Arrow::World => "Usage: CreateWorldMapArrowFrame(parent)",
            Arrow::Mini => "Usage: CreateMiniWorldMapArrowFrame(parent)",
        }
    }
    fn no_this(self) -> &'static str {
        match self {
            Arrow::World => "CreateWorldMapArrowFrame(): Couldn't find 'this' in parent object",
            Arrow::Mini => "CreateMiniWorldMapArrowFrame(): Couldn't find 'this' in parent object",
        }
    }
    fn not_a_frame(self) -> &'static str {
        match self {
            Arrow::World => "CreateWorldMapArrowFrame(): Wrong object type, expected frame",
            Arrow::Mini => "CreateMiniWorldMapArrowFrame(): Wrong object type, expected frame",
        }
    }
    fn usage_position(self) -> &'static str {
        match self {
            Arrow::World => {
                "Usage: PositionWorldMapArrowFrame(\"point\" \"frame\" [, relativePoint] [, offsetX, offsetY])"
            }
            Arrow::Mini => {
                "Usage: PositionMiniWorldMapArrowFrame(\"point\" \"frame\" [, relativePoint] [, offsetX, offsetY])"
            }
        }
    }
}

/// `G48`, the Y half-extent of the reference's layout space: `1/√(A² + 1)` for the screen's aspect
/// `A`, 0.6 at 4:3.
fn g48(model: &Model) -> f32 {
    let (w, h) = (model.screen.width(), model.screen.height());
    let a = if h > 0.0 { w / h } else { 4.0 / 3.0 };
    1.0 / (a * a + 1.0).sqrt()
}

/// The arrow's model scale for this screen.
fn arrow_scale(model: &Model, which: Arrow) -> f32 {
    g48(model) * which.scale_over_g48()
}

/// `lua_isstring`: a string, or a number (which `lua_tostring` would print).
fn is_string(v: &Value) -> bool {
    matches!(v, Value::String(_) | Value::Integer(_) | Value::Number(_))
}

fn as_string(v: &Value) -> mlua::Result<String> {
    match v {
        Value::String(s) => Ok(s.to_str()?.to_string()),
        Value::Integer(i) => Ok(i.to_string()),
        Value::Number(n) => Ok(super::binding_abi::lua_number_text(*n)),
        _ => Ok(String::new()),
    }
}

/// `lua_isnumber`: a number, or a string that parses as one.
fn as_number(lua: &Lua, v: &Value) -> Option<f64> {
    lua.coerce_number(v.clone()).ok().flatten()
}

fn create(lua: &Lua, which: Arrow, parent: Value) -> mlua::Result<()> {
    let Value::Table(t) = parent else {
        return Err(mlua::Error::runtime(which.usage_create()));
    };
    if decode_id(&t).is_err() {
        return Err(mlua::Error::runtime(which.no_this()));
    }
    if frame_handle_of(lua, &t).is_err() {
        return Err(mlua::Error::runtime(which.not_a_frame()));
    }
    {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        if which.slot(&model).is_some() {
            return Ok(()); // the pair exists: the parent is not even read (`0x544750`)
        }
    }
    let scale = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        arrow_scale(&model, which)
    };
    let mut ids = [0u32; 2];
    for (slot, name) in ids.iter_mut().zip(which.names()) {
        let wrapper = create_frame(
            lua,
            (
                "Model".to_string(),
                Some(Value::String(lua.create_string(name)?)),
                Some(Value::Table(t.clone())),
                None,
                None,
            ),
        )?;
        *slot = decode_id(&wrapper)?;
        // `SetModel` with no authored size: the rect is the file's bounding box, and the model
        // sits centred on it (`0x5446f0`).
        let facts = crate::script::model_mut_of(lua).model_facts_for(ARROW_MODEL);
        super::modelframe::with_model(lua, &wrapper, |m| {
            m.set_file(ARROW_MODEL.to_string(), facts.as_deref());
            m.scale = scale;
            m.position = centre_of(facts.as_deref());
        })?;
        let h = frame_handle_of(lua, &wrapper)?;
        crate::script::model_mut_of(lua).apply_implicit_rect(h);
    }
    which.set_slot(&mut crate::script::model_mut_of(lua), (ids[0], ids[1]));
    Ok(())
}

fn arrow_wrappers(lua: &Lua, which: Arrow) -> mlua::Result<Option<[Table; 2]>> {
    let ids = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        which.slot(&model)
    };
    ids.map(|(a, e)| Ok([frame_wrapper(lua, a)?, frame_wrapper(lua, e)?]))
        .transpose()
}

/// `UpdateWorldMapArrowFrames()` (`0x545fe0`, `0x5449f0`): re-centre all four frames and copy
/// the held camera target's facing; with no held target the facing stays.
fn update(lua: &Lua) -> mlua::Result<()> {
    let facing = super::live::read_live(|l| l.world_map_arrow_facing()).flatten();
    for which in [Arrow::World, Arrow::Mini] {
        let Some(wrappers) = arrow_wrappers(lua, which)? else {
            continue;
        };
        let facts = crate::script::model_mut_of(lua).model_facts_for(ARROW_MODEL);
        for wrapper in &wrappers {
            super::modelframe::with_model(lua, wrapper, |m| {
                m.position = centre_of(facts.as_deref());
                if let Some(facing) = facing {
                    m.facing = facing;
                }
            })?;
        }
    }
    Ok(())
}

/// `Position...("point", "frame" [, relativePoint] [, offsetX, offsetY])` (`0x5430a0`,
/// `0x5432c0`): `SetPoint` on both of the pair, the frame named as the arrow resolves it; silent
/// with no pair. A non-string third argument means the same point and zero offsets, with no
/// error; offsets apply only when both are numbers.
fn position(lua: &Lua, which: Arrow, args: [Value; 5]) -> mlua::Result<()> {
    let Some([arrow, effect]) = arrow_wrappers(lua, which)? else {
        return Ok(());
    };
    let [point, frame, rel, x, y] = args;
    if !is_string(&point) || !is_string(&frame) {
        return Err(mlua::Error::runtime(which.usage_position()));
    }
    let point_name = as_string(&point)?;
    if point_from_str(&point_name).is_none() {
        return Err(mlua::Error::runtime("Unknown frame point"));
    }
    let frame_name = as_string(&frame)?;
    let resolved = if let Some(rest) = frame_name.strip_prefix("$parent") {
        // The reference matches `$parent` in any case and takes the first named ancestor's name,
        // else "Top"; here the prefix matches as spelled and only the direct parent's name is
        // tried.
        let parent_name: Option<String> = arrow
            .call_method::<Option<Table>>("GetParent", ())?
            .and_then(|p| {
                p.call_method::<Option<String>>("GetName", ())
                    .ok()
                    .flatten()
            });
        parent_name.map(|p| format!("{p}{rest}"))
    } else {
        Some(frame_name.clone())
    };
    let target: Option<Table> = resolved
        .as_deref()
        .and_then(|n| lua.globals().get::<Option<Table>>(n).ok().flatten())
        .filter(|t| frame_handle_of(lua, t).is_ok());
    let Some(target) = target else {
        return Err(mlua::Error::runtime(format!(
            "Couldn't find frame named '{}'",
            resolved.unwrap_or(frame_name)
        )));
    };
    if decode_id(&target)? == decode_id(&arrow)? {
        return Err(mlua::Error::runtime(format!(
            "Error: {} is anchored to itself",
            resolved.unwrap_or(frame_name)
        )));
    }
    let (rel_point, ox, oy) = if is_string(&rel) {
        let r = as_string(&rel)?;
        if point_from_str(&r).is_none() {
            return Err(mlua::Error::runtime("Unknown frame point"));
        }
        match (as_number(lua, &x), as_number(lua, &y)) {
            (Some(x), Some(y)) => (r, x, y),
            _ => (r, 0.0, 0.0),
        }
    } else {
        (point_name.clone(), 0.0, 0.0)
    };
    for frame in [&arrow, &effect] {
        frame.call_method::<()>(
            "SetPoint",
            (
                point_name.clone(),
                Value::Table(target.clone()),
                rel_point.clone(),
                ox,
                oy,
            ),
        )?;
    }
    Ok(())
}

/// `Show...([shown])` (`0x5434e0`, `0x543540`): both of the pair, silent with no pair; the
/// never-raising boolean coercion, true by default.
fn show(lua: &Lua, which: Arrow, args: MultiValue) -> mlua::Result<()> {
    let Some(wrappers) = arrow_wrappers(lua, which)? else {
        return Ok(());
    };
    // An absent argument is `LUA_TNONE`, which the binding's nil test does not match, so a bare
    // call shows and an explicit nil hides.
    let on = match args.front() {
        None => true,
        Some(Value::Nil) => false,
        Some(v) => bool_or_default(Some(v), true),
    };
    for frame in &wrappers {
        frame.call_method::<()>(if on { "Show" } else { "Hide" }, ())?;
    }
    Ok(())
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    for (which, create_name, position_name, show_name) in [
        (
            Arrow::World,
            "CreateWorldMapArrowFrame",
            "PositionWorldMapArrowFrame",
            "ShowWorldMapArrowFrame",
        ),
        (
            Arrow::Mini,
            "CreateMiniWorldMapArrowFrame",
            "PositionMiniWorldMapArrowFrame",
            "ShowMiniWorldMapArrowFrame",
        ),
    ] {
        g.set(
            create_name,
            lua.create_function(move |lua, parent: Value| create(lua, which, parent))?,
        )?;
        g.set(
            position_name,
            lua.create_function(
                move |lua, (p, f, r, x, y): (Value, Value, Value, Value, Value)| {
                    position(lua, which, [p, f, r, x, y])
                },
            )?,
        )?;
        g.set(
            show_name,
            lua.create_function(move |lua, args: MultiValue| show(lua, which, args))?,
        )?;
    }
    g.set(
        "UpdateWorldMapArrowFrames",
        lua.create_function(|lua, ()| update(lua))?,
    )?;
    g.set(
        "InitWorldMapPing",
        lua.create_function(|lua, parent: Value| init_ping(lua, parent))?,
    )?;
    Ok(())
}

/// `InitWorldMapPing(parent)` (`0x545ff0`): the parent checked as the arrow's create checks it,
/// then the `WorldMapPing` model's position set to half its size, so the ping model sits on the
/// pane's centre and not its bottom-left corner. The name has no `$parent`, so it resolves as the
/// global; with no such region the call does nothing.
fn init_ping(lua: &Lua, parent: Value) -> mlua::Result<()> {
    let Value::Table(t) = parent else {
        return Err(mlua::Error::runtime("Usage: InitWorldMapPing(parent)"));
    };
    if decode_id(&t).is_err() {
        return Err(mlua::Error::runtime(
            "InitWorldMapPing(): Couldn't find 'this' in parent object",
        ));
    }
    if frame_handle_of(lua, &t).is_err() {
        return Err(mlua::Error::runtime(
            "InitWorldMapPing(): Wrong object type, expected frame",
        ));
    }
    let Some(ping) = lua
        .globals()
        .get::<Option<Table>>("WorldMapPing")?
        .filter(|t| frame_handle_of(lua, t).is_ok())
    else {
        return Ok(());
    };
    let h = frame_handle_of(lua, &ping)?;
    // `m_width`, `m_height` over the layout unit: the size in `SetPosition`'s units.
    let centre = {
        let model = crate::script::model_mut_of(lua);
        let unit = model.layout_unit();
        model.layout_inputs.get(&h).map_or((0.0, 0.0, 0.0), |i| {
            (i.width * 0.5 / unit, i.height * 0.5 / unit, 0.0)
        })
    };
    // The reference casts the region to a model unchecked; a non-model here is left alone.
    let _ = super::modelframe::with_model(lua, &ping, |m| m.position = centre);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::UiScript;

    /// The arrow file's facts as the host hands them over: the header box the rect and the
    /// centring read.
    fn arrow_facts(s: &mut UiScript) {
        s.set_model_facts(
            ARROW_MODEL,
            crate::widget::ModelFileFacts {
                sequences: vec![crate::widget::SequenceFacts {
                    anim_id: 0,
                    duration_ms: 3333,
                    looping: true,
                }],
                bbox: ([-0.0127, -0.0118, 0.0], [0.0135, 0.0145, 0.0]),
                cameras: 0,
            },
        );
    }

    fn vm() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(1024.0, 768.0);
        s.run(
            r#"WM = CreateFrame("Frame", "WM") WM:SetWidth(1024); WM:SetHeight(768) WM:SetPoint("CENTER", 0, 0)
               Detail = CreateFrame("Frame", "WorldMapDetailFrame", WM)
               Detail:SetWidth(1002); Detail:SetHeight(668) Detail:SetPoint("CENTER", 0, 0)"#,
        )
        .unwrap();
        s
    }

    /// The stock `WorldMapPing` is a 50 x 50 `<Model>`; the call puts its model on the pane's centre,
    /// 25 FrameXML units in on each axis, 25/1280 layout units at 4:3.
    #[test]
    fn init_ping_centres_the_ping_model_on_its_pane() {
        let s = vm();
        for (call, want) in [
            ("InitWorldMapPing(5)", "Usage: InitWorldMapPing(parent)"),
            (
                "InitWorldMapPing({})",
                "InitWorldMapPing(): Couldn't find 'this' in parent object",
            ),
            (
                "InitWorldMapPing(WM:CreateTexture())",
                "InitWorldMapPing(): Wrong object type, expected frame",
            ),
        ] {
            let err = s.run(call).unwrap_err().to_string();
            assert!(err.contains(want), "{call}: {err}");
        }
        s.run("InitWorldMapPing(WM)").unwrap(); // no `WorldMapPing` yet: nothing to do
        s.run(
            r#"local p = CreateFrame("Model", "WorldMapPing", WM)
               p:SetWidth(50); p:SetHeight(50); p:SetPoint("CENTER", WM)
               InitWorldMapPing(WM)"#,
        )
        .unwrap();
        let (x, y, z) = s
            .eval::<(f32, f32, f32)>("return WorldMapPing:GetPosition()")
            .unwrap();
        let want = 25.0 / 1280.0;
        assert!(
            (x - want).abs() < 1e-6 && (y - want).abs() < 1e-6 && z == 0.0,
            "half the pane in layout units: {x} {y} {z}"
        );
    }

    #[test]
    fn create_validates_its_parent_and_makes_one_pair_per_session() {
        let mut s = vm();
        for (call, want) in [
            (
                "CreateWorldMapArrowFrame(5)",
                "Usage: CreateWorldMapArrowFrame(parent)",
            ),
            (
                "CreateWorldMapArrowFrame({})",
                "CreateWorldMapArrowFrame(): Couldn't find 'this' in parent object",
            ),
            (
                "CreateWorldMapArrowFrame(WM:CreateTexture())",
                "CreateWorldMapArrowFrame(): Wrong object type, expected frame",
            ),
        ] {
            let err = s.run(call).unwrap_err().to_string();
            assert!(err.contains(want), "{call}: {err}");
        }
        s.run("CreateWorldMapArrowFrame(WM)").unwrap();
        let before = s
            .eval::<i64>("return table.getn({WM:GetChildren()})")
            .unwrap();
        s.run("CreateWorldMapArrowFrame(Detail)").unwrap();
        let after = s
            .eval::<i64>("return table.getn({WM:GetChildren()})")
            .unwrap();
        assert_eq!(
            before, after,
            "a second create is a no-op, whatever the parent"
        );
        assert_eq!(after, 3, "the detail frame and the pair");
        assert!(s
            .eval::<bool>(
                "return PlayerArrowEffectFrame:GetObjectType() == 'Model' \
                 and PlayerArrowEffectFrame:GetParent() == WM",
            )
            .unwrap());
        let (kind, shown, w) = s
            .eval::<(String, bool, f32)>(
                "local a = PlayerArrowFrame \
                 return a:GetObjectType(), a:IsShown(), a:GetWidth()",
            )
            .unwrap();
        assert_eq!(kind, "Model");
        assert!(shown, "born shown");
        assert_eq!(w, 0.0, "no authored size, no facts yet: no rect");
        // The rect is the box in layout units, 0.0262 x 1280 at 4:3, with the model centred on it.
        arrow_facts(&mut s);
        // Facts that land after the create are picked up by the next update, which re-centres.
        s.run("UpdateWorldMapArrowFrames()").unwrap();
        s.resolve();
        let w: f32 = s.eval("return PlayerArrowFrame:GetWidth()").unwrap();
        assert!((w - 0.0262 * 1280.0).abs() < 0.05, "the box at 4:3: {w}");
        let pos = {
            let model = s
                .lua()
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let (id, _) = model.worldmap.arrow_world.expect("the pair");
            let fh = model.id_to_frame.get(&id).copied().expect("live");
            match &model.arena.frame(fh).expect("frame").kind_state {
                crate::widget::KindState::Model(m) => m.position,
                _ => panic!("not a Model"),
            }
        };
        assert!(
            (pos.0 - 0.0131).abs() < 1e-5 && (pos.1 - 0.01315).abs() < 1e-5 && pos.2 == 0.0,
            "centred on the box: {pos:?}"
        );
        assert_eq!(
            s.arity("CreateWorldMapArrowFrame(WM)").unwrap(),
            0,
            "zero values"
        );
    }

    #[test]
    fn position_show_and_update_drive_the_arrow() {
        let mut s = vm();
        // No arrow yet: every one of the three is silent, whatever the arguments.
        s.run("PositionWorldMapArrowFrame(1, 2) ShowWorldMapArrowFrame('x') UpdateWorldMapArrowFrames()")
            .unwrap();
        s.run("CreateWorldMapArrowFrame(WM)").unwrap();
        // The file's facts: a size-less pane has no rect to anchor until its box is known.
        arrow_facts(&mut s);
        s.run("arrow = PlayerArrowFrame").unwrap();
        for (call, want) in [
            (
                "PositionWorldMapArrowFrame(nil, 'WorldMapDetailFrame')",
                "Usage: PositionWorldMapArrowFrame",
            ),
            (
                "PositionWorldMapArrowFrame('NOWHERE', 'WorldMapDetailFrame')",
                "Unknown frame point",
            ),
            (
                "PositionWorldMapArrowFrame('CENTER', 'NoSuchFrame')",
                "Couldn't find frame named 'NoSuchFrame'",
            ),
            (
                "PositionWorldMapArrowFrame('CENTER', 'WorldMapDetailFrame', 'BOGUS', 1, 2)",
                "Unknown frame point",
            ),
        ] {
            let err = s.run(call).unwrap_err().to_string();
            assert!(err.contains(want), "{call}: {err}");
        }
        s.run("PositionWorldMapArrowFrame('CENTER', 'WorldMapDetailFrame', 'TOPLEFT', 100, -50)")
            .unwrap();
        s.resolve();
        let (cx, cy, dl, dt) = s
            .eval::<(f32, f32, f32, f32)>(
                "local cx, cy = arrow:GetCenter() \
                 return cx, cy, WorldMapDetailFrame:GetLeft(), WorldMapDetailFrame:GetTop()",
            )
            .unwrap();
        assert!(
            (cx - (dl + 100.0)).abs() < 0.01 && (cy - (dt - 50.0)).abs() < 0.01,
            "{cx} {cy}"
        );
        // A non-string third argument: the same point, offsets ignored, no error.
        s.run("PositionWorldMapArrowFrame('TOPLEFT', 'WorldMapDetailFrame', nil, 100, -50)")
            .unwrap();
        s.resolve();
        let (l, t, dl, dt) = s
            .eval::<(f32, f32, f32, f32)>(
                "return arrow:GetLeft(), arrow:GetTop(), WorldMapDetailFrame:GetLeft(), WorldMapDetailFrame:GetTop()",
            )
            .unwrap();
        assert!((l - dl).abs() < 0.01 && (t - dt).abs() < 0.01, "{l} {t}");
        // The name resolver expands $parent against the arrow's parent.
        s.run("PositionWorldMapArrowFrame('CENTER', '$parent')")
            .unwrap();

        s.run("ShowWorldMapArrowFrame(nil)").unwrap();
        assert!(
            !s.eval::<bool>("return arrow:IsShown() or PlayerArrowEffectFrame:IsShown()")
                .unwrap(),
            "nil hides both"
        );
        s.run("ShowWorldMapArrowFrame()").unwrap();
        assert!(
            s.eval::<bool>("return arrow:IsShown()").unwrap(),
            "absent shows"
        );
        s.run("ShowWorldMapArrowFrame('off')").unwrap();
        assert!(!s.eval::<bool>("return arrow:IsShown()").unwrap());
        s.run("ShowWorldMapArrowFrame(1)").unwrap();
        assert!(s.eval::<bool>("return arrow:IsShown()").unwrap());

        struct Facing(Option<f32>);
        impl crate::script::LiveState for Facing {
            fn unit_flags(&self, _: u64) -> Option<u32> {
                None
            }
            fn unit_health(&self, _: u64) -> Option<u32> {
                None
            }
            fn active_player(&self) -> Option<u64> {
                None
            }
            fn has_control(&self) -> bool {
                true
            }
            fn far_sight(&self) -> bool {
                false
            }
            fn world_map_arrow_facing(&self) -> Option<f32> {
                self.0
            }
        }
        s.with_live(&mut Facing(Some(1.25)), |s| {
            s.run("UpdateWorldMapArrowFrames()").unwrap();
            let (facing, effect) = s
                .eval::<(f32, f32)>("return arrow:GetFacing(), PlayerArrowEffectFrame:GetFacing()")
                .unwrap();
            assert!(
                (facing - 1.25).abs() < 1e-6 && facing == effect,
                "the tracked object's facing, on both: {facing} {effect}"
            );
        });
        s.with_live(&mut Facing(None), |s| {
            s.run("UpdateWorldMapArrowFrames()").unwrap();
            assert!(
                (s.eval::<f32>("return arrow:GetFacing()").unwrap() - 1.25).abs() < 1e-6,
                "no tracked object: the facing does not move"
            );
        });
    }
}
