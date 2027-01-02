//! The model-pane widgets' Lua methods, `Model` and `PlayerModel`. The engine holds the scene the
//! Lua API reads and writes ([`ModelState`]); the app draws it.
//!
//! Each 1.12 model-pane class has its own method table that never repeats its base's entries; a
//! derived pane reaches its base's methods on a miss (`__index` meta), never the reverse, so a
//! plain `<Model>` has no `SetUnit`:
//!
//! ```text
//! Frame
//! └─ Model   table (23)   <Model>          ← here
//!    └─ PlayerModel  table (3)   <PlayerModel>    ← here
//!       ├─ DressUpModel  table (3)   <DressUpModel>   ← `dressup`
//!       └─ TabardModel  table (10)  <TabardModel>    ← `tabard`
//! ```
//!
//! The pane's clock is the engine's, since Lua sees it through `OnUpdateModel`, fired at the top of
//! every paint, and `OnAnimFinished`. What only the file knows arrives from the host once the asset
//! is resident ([`crate::script::UiScript::set_model_facts`]).

use std::sync::Arc;

use mlua::{Lua, MultiValue, Table, Value};

use super::object::frame_handle_of;
use super::Model;
use crate::widget::{model_key, FrameHandle, KindState, ModelFileFacts, ModelLight, ModelState};

impl Model {
    /// FrameXML units per layout unit, `768 · √(a²+1)` for the screen aspect `a` (the reference
    /// holds `1/√(a²+1)`): the unit of `SetPosition` and of the implicit rect. `a` is 4/3 before a
    /// screen exists.
    pub(crate) fn layout_unit(&self) -> f32 {
        let (w, h) = (self.screen.width(), self.screen.height());
        let a = if h > 0.0 && w > 0.0 { w / h } else { 4.0 / 3.0 };
        768.0 * (a * a + 1.0).sqrt()
    }

    /// `SetModel` on the pane `h`: the file, seeded now if its facts are held (else asked for), and
    /// the implicit rect it may give a size-less pane. A frame that is no model pane is left as it
    /// is.
    pub(crate) fn set_pane_model(&mut self, h: FrameHandle, path: String) {
        // The reference's asset-resident test: the loader's Stand seed runs now, or when the file
        // lands.
        let facts = self.model_facts_for(&path);
        let instance = self.model_instances + 1;
        let Some(KindState::Model(m)) = self.arena.frame_mut(h).map(|f| &mut f.kind_state) else {
            return;
        };
        m.set_file(path, facts.as_deref());
        m.instance = instance;
        self.model_instances = instance;
        // A size-less pane takes the file's rect as soon as the file is known.
        self.apply_implicit_rect(h);
    }

    /// `SetCamera(idx)` on the pane `h`, against the facts of the file it holds.
    pub(crate) fn set_pane_camera(&mut self, h: FrameHandle, idx: i32) {
        let path = match self.arena.frame(h).map(|f| &f.kind_state) {
            Some(KindState::Model(m)) => m.path.clone(),
            _ => return,
        };
        let facts = path.and_then(|p| self.model_facts_for(&p));
        if let Some(KindState::Model(m)) = self.arena.frame_mut(h).map(|f| &mut f.kind_state) {
            m.install_camera(idx, facts.as_deref());
        }
    }

    /// The implicit rect: a pane with no authored size takes its file's bounding-box extent, in
    /// layout units, as the reference's geometry overrides answer it.
    pub(crate) fn apply_implicit_rect(&mut self, h: FrameHandle) {
        let unit = self.layout_unit();
        let extent = {
            let Some(f) = self.arena.frame(h) else { return };
            let KindState::Model(m) = &f.kind_state else {
                return;
            };
            let Some(path) = m.path.as_deref() else {
                return;
            };
            let Some(facts) = self.model_facts.get(&model_key(path)) else {
                return;
            };
            let authored = !m.implicit_size
                && self
                    .layout_inputs
                    .get(&h)
                    .is_some_and(|i| i.width != 0.0 || i.height != 0.0);
            if authored {
                return;
            }
            facts.extent()
        };
        let (w, ht) = (extent.0 * unit, extent.1 * unit);
        let input = self.layout_inputs.entry(h).or_default();
        let changed =
            input.width.to_bits() != w.to_bits() || input.height.to_bits() != ht.to_bits();
        input.width = w;
        input.height = ht;
        if changed {
            self.touch_layout_frame(h);
        }
        if let Some(KindState::Model(m)) = self.arena.frame_mut(h).map(|f| &mut f.kind_state) {
            m.implicit_size = true;
        }
    }

    /// A size was authored on `h` (`SetWidth`, `SetHeight`, or XML `<Size>` through them): the
    /// implicit rect yields to it for good, as the reference's override does.
    pub(crate) fn note_authored_size(&mut self, h: FrameHandle) {
        if let Some(KindState::Model(m)) = self.arena.frame_mut(h).map(|f| &mut f.kind_state) {
            m.implicit_size = false;
        }
    }

    /// The facts of `path`'s file. The first pane to name a file has the host create its model
    /// inside the call (`0x95f9c2` -> `0x81f8f0`): a resident file answers at once, as its loaded
    /// callback runs in the registration (`0x960178` -> `0x8251b0`), and any other is loading
    /// from then on, its facts handed over when it lands ([`UiScript::set_model_facts`]). With no
    /// view lent nothing starts the load, and a fixture records the ask; a view that lends no
    /// loader leaves it loading.
    pub(crate) fn model_facts_for(&mut self, path: &str) -> Option<Arc<ModelFileFacts>> {
        let key = model_key(path);
        if let Some(facts) = self.model_facts.get(&key) {
            return Some(facts.clone());
        }
        if self.model_files_loading.contains(&key) {
            return None;
        }
        match super::live::write_live(|l| l.model_file(&key)) {
            Some(Some(Some(facts))) => {
                let facts = Arc::new(facts);
                self.model_facts.insert(key, facts.clone());
                return Some(facts);
            }
            Some(_) => {}
            None => unlent!(self, super::ScriptCall::ModelFile(key.clone())),
        }
        self.model_files_loading.insert(key);
        None
    }
}

/// The facts of the file `this` pane holds, if it holds one the host has loaded.
fn facts_of_pane(lua: &Lua, this: &Table) -> mlua::Result<Option<Arc<ModelFileFacts>>> {
    let path = with_model(lua, this, |m| m.path.clone())?;
    Ok(path.and_then(|p| crate::script::model_mut_of(lua).model_facts_for(&p)))
}

/// Registry key of the `Model` method table (the MAXCSTACK discipline: a Lua-side root).
pub(super) const REG_MODEL_METHODS: &str = "__benilla_model_methods";

/// Registry key of the `PlayerModel` table, its own three methods only: `Model`'s 23 are reached on
/// a miss, as the reference's lookup falls through to the base table.
pub(super) const REG_PLAYERMODEL_METHODS: &str = "__benilla_playermodel_methods";

/// Run `f` on a frame's Model state under one short write borrow. Errors on a receiver that is not
/// a live Model: a method taken off the table can be called on anything.
pub(super) fn with_model<T>(
    lua: &Lua,
    this: &Table,
    f: impl FnOnce(&mut ModelState) -> T,
) -> mlua::Result<T> {
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    let frame = model
        .arena
        .frame_mut(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
    match &mut frame.kind_state {
        KindState::Model(m) => Ok(f(m)),
        _ => Err(mlua::Error::runtime("not a Model")),
    }
}

/// `lua_tonumber`, which the reference's coordinate and angle setters read through: a number or a
/// numeric string, anything else 0.0.
fn num(v: &Value) -> f32 {
    match v {
        Value::Number(n) => *n as f32,
        Value::Integer(i) => *i as f32,
        Value::String(s) => s.to_str().ok().and_then(|t| t.parse().ok()).unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Same, as an integer (sequence and camera indices).
fn int(v: &Value) -> i32 {
    num(v) as i32
}

/// `lua_isnumber`: a number or a string that converts. Separate from [`num`] because `SetLight`
/// raises on a non-number where the coordinate setters read 0.
fn number(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) => Some(*n as f32),
        Value::Integer(i) => Some(*i as f32),
        Value::String(s) => s.to_str().ok().and_then(|t| t.trim().parse().ok()),
        _ => None,
    }
}

/// The client's float-zero epsilon: `SetLight`'s intensity gate, the light's direction normalise
/// and the paint's degenerate-rect test.
const FLOAT_EPS: f32 = 2.384_185_8e-7;

/// `Model:SetLight`'s usage error. The reference's string names the receiver through `%s` and ends
/// in `)`; this one names `Model` and drops the `)`.
const SET_LIGHT_USAGE: &str = "Usage: Model:SetLight(enabled[, omni, dirX, dirY, dirZ, \
     ambIntensity[, ambR, ambG, ambB], dirIntensity[, dirR, dirG, dirB]]";

/// What [`parse_set_light`] decided.
enum SetLight {
    /// A non-number where one is required: `luaL_error(SET_LIGHT_USAGE)`.
    Raise,
    /// The light, copied whole over the widget's.
    Set(ModelLight),
}

/// `Model:SetLight`'s argument walk over the arguments after `self` (`a[0]` is Lua index 2), into a
/// local light whose colours start black, not the widget's white. A colour triple is read only when
/// its intensity is nonzero and all three are numbers; otherwise it is white and the cursor does
/// not advance, so `SetLight(1, 0, x, y, z, ambI, dirI)` reads the second intensity at index 8,
/// not 11.
fn parse_set_light(a: &[Value]) -> SetLight {
    let Some(enabled) = a.first().and_then(number) else {
        return SetLight::Raise;
    };
    // 0 ends the walk with success (`0x960a55`), so the block is copied as built (`0x834a40`).
    if enabled as i32 == 0 {
        return SetLight::Set(ModelLight {
            enabled: false,
            omni: true,
            vector: [0.0; 3],
            ambient: [0.0; 3],
            diffuse: [0.0; 3],
        });
    }
    // Lua indices 3..=7 (omni, x, y, z, ambient intensity) are required once enabled.
    let mut head = [0.0f32; 5];
    for (i, slot) in head.iter_mut().enumerate() {
        match a.get(i + 1).and_then(number) {
            Some(v) => *slot = v,
            None => return SetLight::Raise,
        }
    }
    let omni = head[0] as i32 != 0;
    let mut vector = [head[1], head[2], head[3]];
    if !omni {
        // A direction is normalised on write; a position is stored raw.
        let len = (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt();
        if len > FLOAT_EPS {
            vector = vector.map(|v| v / len);
        }
    }
    // Each colour goes through the colour read (`0x61be50`, `0x960bde`): clamped, NaN 1, and packed
    // to 8 bits a channel (`0x48bd20`), then back, so a round trip is lossy.
    let quantize = |v: f32| {
        use crate::script::binding_abi::{clamp_channel, colour_byte};
        f32::from(colour_byte(clamp_channel(f64::from(v)))) / 255.0
    };
    let block = |at: usize| -> Option<[f32; 3]> {
        let c: Vec<f32> = (at..at + 3)
            .filter_map(|k| a.get(k).and_then(number))
            .collect();
        (c.len() == 3).then(|| [quantize(c[0]), quantize(c[1]), quantize(c[2])])
    };
    let ambient_i = head[4];
    let (ambient_rgb, next) = match block(6).filter(|_| ambient_i.abs() > FLOAT_EPS) {
        Some(rgb) => (rgb, 9), // the cursor advanced: Lua index 11
        None => ([1.0; 3], 6), // white, and the cursor stayed: Lua index 8
    };
    let mut light = ModelLight {
        enabled: true,
        omni,
        vector,
        ambient: ambient_rgb.map(|c| c * ambient_i),
        diffuse: [0.0; 3],
    };
    if let Some(diffuse_i) = a.get(next).and_then(number) {
        let rgb = block(next + 1)
            .filter(|_| diffuse_i.abs() > FLOAT_EPS)
            .unwrap_or([1.0; 3]);
        light.diffuse = rgb.map(|c| c * diffuse_i);
    }
    SetLight::Set(light)
}

/// A string argument as `lua_isstring` gates it: a string or a number (tags 3 and 4), the number
/// rendered as decimal text.
fn string_arg(v: &Value) -> Option<std::borrow::Cow<'_, str>> {
    match v {
        Value::String(s) => s
            .to_str()
            .ok()
            .map(|t| std::borrow::Cow::Owned(t.to_string())),
        Value::Number(n) => Some(std::borrow::Cow::Owned(n.to_string())),
        Value::Integer(i) => Some(std::borrow::Cow::Owned(i.to_string())),
        _ => None,
    }
}

/// The client's `Usage:` error, naming the receiver by `GetName()` or `<unnamed>`.
fn usage(lua: &Lua, this: &Table, call: &str) -> mlua::Error {
    let name = this
        .get::<mlua::Function>("GetName")
        .and_then(|f| f.call::<Option<String>>(this.clone()))
        .ok()
        .flatten()
        .unwrap_or_else(|| "<unnamed>".to_string());
    let _ = lua;
    mlua::Error::runtime(format!("Usage: {name}:{call}"))
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;

    // ── Content: the model, and clearing ────────────────────────────────────────────────────
    //
    // `SetModel` and `PlayerModel:SetUnit` are alternative contents: setting one clears the other.
    // `SetModel` raises `Usage: %s:SetModel("file")` on anything `lua_isstring` refuses, nil
    // included; `ClearModel` is the clear.
    //
    // Deviation: a path that does not resolve is stored, where the reference raises
    // `Invalid model file: %s`, because the file loads asynchronously here and the call cannot know
    // yet.
    m.set(
        "SetModel",
        lua.create_function(|lua, (this, path): (Table, Value)| {
            let path = string_arg(&path)
                .ok_or_else(|| usage(lua, &this, "SetModel(\"file\")"))?
                .to_string();
            // A pane of this kind, or the error.
            with_model(lua, &this, |_| ())?;
            let h = frame_handle_of(lua, &this)?;
            crate::script::model_mut_of(lua).set_pane_model(h, path);
            Ok(())
        })?,
    )?;
    m.set(
        "GetModel",
        lua.create_function(|lua, this: Table| with_model(lua, &this, |m| m.path.clone()))?,
    )?;
    m.set(
        "ClearModel",
        lua.create_function(|lua, this: Table| with_model(lua, &this, ModelState::clear_file))?,
    )?;
    // ── Animation ───────────────────────────────────────────────────────────
    //
    // Both verbs are one arm, `(model, -1, id, 0, ms, 1.0f, 0, 1)`: `SetSequence` with `ms = 0`,
    // `SetSequenceTime` with the caller's. It anchors the play head at `clock − trunc(ms)`, re-read
    // every frame. The id is an `AnimationData` id, not a file slot.
    m.set(
        "SetSequence",
        lua.create_function(|lua, (this, seq): (Table, Value)| {
            let seq = int(&seq);
            let facts = facts_of_pane(lua, &this)?;
            with_model(lua, &this, |m| m.arm(seq, 0, facts.as_deref()))
        })?,
    )?;
    m.set(
        "SetSequenceTime",
        lua.create_function(|lua, (this, seq, ms): (Table, Value, Value)| {
            let (seq, ms) = (int(&seq), int(&ms));
            let facts = facts_of_pane(lua, &this)?;
            with_model(lua, &this, |m| m.arm(seq, i64::from(ms), facts.as_deref()))
        })?,
    )?;

    // ── The pane's view: yaw, scale, camera, position ───────────────────────────────────────
    //
    // `SetFacing` writes the yaw at `+0x39c`, the field `PlayerModel:SetRotation` also writes.
    m.set(
        "SetFacing",
        lua.create_function(|lua, (this, rad): (Table, Value)| {
            let rad = num(&rad);
            with_model(lua, &this, |m| m.facing = rad)
        })?,
    )?;
    m.set(
        "GetFacing",
        lua.create_function(|lua, this: Table| with_model(lua, &this, |m| m.facing))?,
    )?;
    m.set(
        "SetModelScale",
        lua.create_function(|lua, (this, s): (Table, Value)| {
            let s = num(&s);
            with_model(lua, &this, |m| m.scale = s)
        })?,
    )?;
    m.set(
        "GetModelScale",
        lua.create_function(|lua, this: Table| with_model(lua, &this, |m| m.scale))?,
    )?;
    // `SetCamera(n)` picks a camera by raw table index, not through `cameraLookup`; past the table
    // it installs the NULL (orthographic) camera, and until the facts arrive the pane draws
    // nothing.
    m.set(
        "SetCamera",
        lua.create_function(|lua, (this, c): (Table, Value)| {
            let c = int(&c);
            with_model(lua, &this, |_| ())?;
            let h = frame_handle_of(lua, &this)?;
            crate::script::model_mut_of(lua).set_pane_camera(h, c);
            Ok(())
        })?,
    )?;
    m.set(
        "SetPosition",
        lua.create_function(|lua, (this, x, y, z): (Table, Value, Value, Value)| {
            let p = (num(&x), num(&y), num(&z));
            with_model(lua, &this, |m| m.position = p)
        })?,
    )?;
    m.set(
        "GetPosition",
        lua.create_function(|lua, this: Table| {
            let (x, y, z) = with_model(lua, &this, |m| m.position)?;
            Ok((x, y, z))
        })?,
    )?;

    // ── The scene: light and fog ────────────────────────────────────────────────────────────
    m.set(
        "SetLight",
        lua.create_function(|lua, args: MultiValue| {
            let mut it = args.into_iter();
            let this = match it.next() {
                Some(Value::Table(t)) => t,
                _ => return Err(mlua::Error::runtime("expected a Model")),
            };
            let a: Vec<Value> = it.collect();
            match parse_set_light(&a) {
                SetLight::Raise => Err(mlua::Error::runtime(SET_LIGHT_USAGE)),
                SetLight::Set(l) => with_model(lua, &this, |m| m.light = l),
            }
        })?,
    )?;
    m.set(
        "GetLight",
        lua.create_function(|lua, this: Table| {
            let l = with_model(lua, &this, |m| m.light)?;
            let mut out: Vec<Value> = vec![
                Value::Number(f64::from(u8::from(l.enabled))),
                Value::Number(f64::from(u8::from(l.omni))),
                Value::Number(f64::from(l.vector[0])),
                Value::Number(f64::from(l.vector[1])),
                Value::Number(f64::from(l.vector[2])),
            ];
            // A colour comes back as `1.0, r, g, b` if any component is above 0, else as a lone 0,
            // so the arity is 7, 10 or 13.
            for c in [l.ambient, l.diffuse] {
                if c.iter().any(|&v| v > 0.0) {
                    out.push(Value::Number(1.0));
                    out.extend(c.iter().map(|&v| Value::Number(f64::from(v))));
                } else {
                    out.push(Value::Number(0.0));
                }
            }
            Ok(MultiValue::from_vec(out))
        })?,
    )?;
    // `SetGlow(value)` (`0x9614b0`): a number or `Usage: %s:SetGlow(value)`.
    m.set(
        "SetGlow",
        lua.create_function(|lua, (this, v): (Table, Value)| {
            let Some(glow) = lua.coerce_number(v)? else {
                return Err(usage(lua, &this, "SetGlow(value)"));
            };
            with_model(lua, &this, |m| m.glow = Some(glow as f32))
        })?,
    )?;
    m.set(
        "SetFogColor",
        lua.create_function(
            |lua, (this, r, g, b, a): (Table, Value, Value, Value, Value)| {
                // The colour read `0x960420` (`0x9611df`): r, g and b a clamped `lua_tonumber`, so
                // an absent one reads 0.0, and the fifth argument the alpha, clamped like the rest
                // but 1.0 when it is no number: `SetFogColor(r, g, b)` is opaque. Packed as the
                // read's bytes (`0x48bd20`).
                use crate::script::binding_abi::{colour_byte, colour_rgba};
                let c = colour_rgba(lua, &r, &g, &b, &a).map(|c| u32::from(colour_byte(c)));
                let packed = (c[3] << 24) | (c[0] << 16) | (c[1] << 8) | c[2];
                // Setting the colour arms the fog, the only verb that does.
                with_model(lua, &this, |m| {
                    m.fog_color = packed;
                    m.fog = true;
                })
            },
        )?,
    )?;
    m.set(
        "GetFogColor",
        lua.create_function(|lua, this: Table| {
            // Always four values; never set reads `1, 1, 1, 1`, the ctor's `0xffffffff`.
            let packed = with_model(lua, &this, |m| m.fog_color)?;
            let ch = |shift: u32| f64::from((packed >> shift) & 0xff) / 255.0;
            Ok((ch(16), ch(8), ch(0), ch(24)))
        })?,
    )?;

    // `SetFogNear` and `SetFogFar` store raw, with no clamp or order check (the `≥ 0` clamp is
    // XML-only), and do not arm the fog.
    m.set(
        "SetFogNear",
        lua.create_function(|lua, (this, v): (Table, Value)| {
            let v = num(&v);
            with_model(lua, &this, |m| m.fog_near = v)
        })?,
    )?;
    m.set(
        "GetFogNear",
        lua.create_function(|lua, this: Table| with_model(lua, &this, |m| m.fog_near))?,
    )?;
    m.set(
        "SetFogFar",
        lua.create_function(|lua, (this, v): (Table, Value)| {
            let v = num(&v);
            with_model(lua, &this, |m| m.fog_far = v)
        })?,
    )?;
    m.set(
        "GetFogFar",
        lua.create_function(|lua, this: Table| with_model(lua, &this, |m| m.fog_far))?,
    )?;
    // `ClearFog` clears the armed bit alone: colour, near and far stay.
    m.set(
        "ClearFog",
        lua.create_function(|lua, this: Table| with_model(lua, &this, |m| m.fog = false))?,
    )?;

    // ── AdvanceTime and ReplaceIconTexture ─────────────────────────────────────────────────

    // `AdvanceTime()` does nothing: it reads no argument, returns nothing, writes no field, and its
    // one call, is `mov eax,1; ret`.
    m.set(
        "AdvanceTime",
        lua.create_function(|lua, this: Table| with_model(lua, &this, |_| ()))?,
    )?;

    // `ReplaceIconTexture(path)`: `(0xe, path)` → retextures every type-14 texture of the model
    // instance and of its ribbon and particle emitters, so `SetModel` and `ClearModel` drop it with
    // the instance. With no instance (`[widget+0x318] == 0`) the call is dropped; with one not yet
    // resident it is replayed on load, so the pane stores the override for the host to apply.
    m.set(
        "ReplaceIconTexture",
        lua.create_function(|lua, (this, path): (Table, Value)| {
            let Some(path) = string_arg(&path) else {
                return Err(usage(lua, &this, "ReplaceIconTexture(\"texture\")"));
            };
            let path = path.to_string();
            with_model(lua, &this, |m| {
                if m.path.is_some() {
                    m.icon = Some(path);
                }
            })
        })?,
    )?;

    lua.set_named_registry_value(REG_MODEL_METHODS, m)
}

/// `PlayerModel`'s own three methods; the rest are `Model`'s, reached on a miss. Only the in-game
/// state registers it, where `Model`'s is in the widget set both states install.
pub(super) fn install_player_model(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;

    // `SetUnit(unit)` (`0x5978e0`): anything `lua_isstring` refuses raises the usage error
    // (`0x59790e`-`0x597920`); a number is its text. The token resolves to a guid now
    // (`0x597939`): one that names nobody changes nothing at all (`0x597943`-`0x597945`), the pane
    // keeping its unit, path, creature and model. Else the setter ([`run_setter`]) stores the guid
    // (`0x5977f3`) with the token, and the `SetModel` path and the drawn creature give way to the
    // unit; the show override copies the stored unit again ([`copy_on_show`]).
    m.set(
        "SetUnit",
        lua.create_function(|lua, (this, unit): (Table, Value)| {
            let token = match &unit {
                Value::String(s) => s.to_str()?.to_string(),
                Value::Integer(n) => n.to_string(),
                Value::Number(n) => n.to_string(),
                _ => return Err(mlua::Error::runtime("Usage: SetUnit(\"unit\")")),
            };
            let guid = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .token_guid(&token)
                .filter(|&g| g != 0);
            let Some(guid) = guid else {
                // Still a model pane's call: a stale handle errors as any verb's.
                return with_model(lua, &this, |_| ());
            };
            with_model(lua, &this, |m| {
                m.unit = Some(token);
                m.unit_guid = Some(guid);
                m.path = None;
                m.creature = None;
            })?;
            run_setter(lua, &this)
        })?,
    )?;

    // `SetCreature(creatureID)` (`0x597960`): the id is a number or `Usage:`; a creature whose
    // record is cached takes the pane, which drops its unit (`0x5979e4`-`0x5979f0`); one with no
    // cached record changes nothing and asks nothing, the cache read with no callback (`0x5979d5`,
    // `0x5979dc`).
    m.set(
        "SetCreature",
        lua.create_function(|lua, (this, id): (Table, Value)| {
            let id = super::binding_abi::tointeger_arg(lua, id, "Usage: SetCreature(creatureID)")?;
            let entry = u32::try_from(id).ok().filter(|&id| id != 0);
            let cached = entry
                .is_some_and(|e| super::read_live(|l| l.creature_record_cached(e)) == Some(true));
            with_model(lua, &this, |m| {
                if cached {
                    m.unit = None;
                    m.unit_guid = None;
                    m.path = None;
                    m.creature = entry;
                    m.creature_stored = true;
                    m.creature_set = m.creature_set.wrapping_add(1);
                }
            })
        })?,
    )?;

    // `RefreshUnit()` (`0x597b00`) runs the setter on the stored guid (`0x597b28`-`0x597b3b`), not
    // the token, the stored zero included ([`run_setter`]).
    m.set(
        "RefreshUnit",
        lua.create_function(|lua, this: Table| run_setter(lua, &this))?,
    )?;

    // `SetRotation(rad)` writes the yaw `SetFacing` writes. Not built: the reference also plays a
    // turn animation, ShuffleRight (`0xc`) when the facing grows, ShuffleLeft (`0xb`) when it
    // shrinks, else Stand (0), unless already armed on bone slot 0, and holds the turn 100 ms
    // (`[+0x3e8]`, `[+0x3ec]`).
    m.set(
        "SetRotation",
        lua.create_function(|lua, (this, rad): (Table, Value)| {
            let rad = num(&rad);
            with_model(lua, &this, |m| m.facing = rad)
        })?,
    )?;

    lua.set_named_registry_value(REG_PLAYERMODEL_METHODS, m)
}

impl crate::script::UiScript {
    /// The scene state of the model pane named `name`, for the host that draws it, which knows the
    /// pane by its stock name (`CharacterModelFrame`).
    pub fn model_pane(&self, name: &str) -> Option<ModelState> {
        self.model_ref()
            .arena
            .frames_named(name)
            .find_map(|(_, f)| match &f.kind_state {
                KindState::Model(m) => Some(m.clone()),
                _ => None,
            })
    }

    /// A model pane's stored unit guid by its handle bits (`+0x368`, set by `SetUnit`), `None` before one is stored.
    pub fn model_pane_unit(&self, pane: u64) -> Option<u64> {
        self.model_ref()
            .arena
            .iter_frames()
            .find_map(|(h, f)| match &f.kind_state {
                KindState::Model(m) if h.bits() == pane => m.unit_guid,
                _ => None,
            })
    }

    /// A named model pane's kind, `None` before the pane exists: its vtable, which picks the
    /// `SetModel` a creature's build hands its model to (`0x597794`).
    pub fn model_pane_kind(&self, name: &str) -> Option<crate::widget::FrameKind> {
        self.model_ref()
            .arena
            .frames_named(name)
            .find_map(|(_, f)| matches!(f.kind_state, KindState::Model(_)).then_some(f.kind))
    }

    /// A named pane's yaw in radians, 0.0 before the pane exists; the stock `Model_OnLoad` sets
    /// 0.61 (`UIParent.lua:1422`).
    pub fn model_pane_facing(&self, name: &str) -> f32 {
        self.model_pane(name).map_or(0.0, |m| m.facing)
    }

    /// A named pane's handle and yaw while it is effectively visible: the host draws a shown pane's own model.
    pub fn shown_model_pane(&self, name: &str) -> Option<(crate::widget::FrameHandle, f32)> {
        self.model_ref()
            .arena
            .frames_named(name)
            .find_map(|(h, f)| match &f.kind_state {
                KindState::Model(m) if f.effective_visible => Some((h, m.facing)),
                _ => None,
            })
    }

    /// The model files this VM asked for and has not been answered: a pane named each while it
    /// was loading, and its facts are owed to this VM when it lands.
    pub fn model_files_awaited(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .model_ref()
            .model_files_loading
            .iter()
            .cloned()
            .collect();
        keys.sort();
        keys
    }

    /// The host's facts for a model file, read off the loaded asset: every pane holding it runs the
    /// reference's load completion ([`ModelState::seed_from_facts`]) and takes its implicit rect.
    pub fn set_model_facts(&mut self, path: &str, facts: ModelFileFacts) {
        let key = model_key(path);
        let facts = Arc::new(facts);
        let mut model = self.model_mut();
        model.model_facts.insert(key.clone(), facts.clone());
        model.model_files_loading.remove(&key);
        // The panes holding this file: the waiters the reference links on its streaming drain.
        let handles: Vec<_> = model
            .arena
            .iter_frames()
            .filter_map(|(h, f)| match &f.kind_state {
                KindState::Model(m) if m.path.as_deref().is_some_and(|p| model_key(p) == key) => {
                    Some(h)
                }
                _ => None,
            })
            .collect();
        for h in handles {
            if let Some(KindState::Model(m)) = model.arena.frame_mut(h).map(|f| &mut f.kind_state) {
                m.seed_from_facts(&facts);
            }
            model.apply_implicit_rect(h);
        }
    }

    /// The screen aspect changed: re-derive every implicit rect, whose unit scales with `√(a²+1)`.
    pub(crate) fn reapply_implicit_rects(&mut self) {
        let mut model = self.model_mut();
        let panes: Vec<FrameHandle> = model
            .arena
            .ticked_kinds()
            .iter()
            .copied()
            .filter(|&h| {
                model.arena.frame(h).is_some_and(
                    |f| matches!(&f.kind_state, KindState::Model(m) if m.implicit_size),
                )
            })
            .collect();
        for h in panes {
            model.apply_implicit_rect(h);
        }
    }

    /// The model files a fixture recorded as named where no view was lent, as
    /// [`crate::widget::model_key`]s, in call order.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn waiting_model_files(&self) -> Vec<String> {
        self.model_ref()
            .unlent_calls
            .iter()
            .filter_map(|c| match c {
                super::ScriptCall::ModelFile(key) => Some(key.clone()),
                _ => None,
            })
            .collect()
    }

    /// Whether the engine holds facts for `path`'s file.
    pub fn has_model_facts(&self, path: &str) -> bool {
        self.model_ref().model_facts.contains_key(&model_key(path))
    }

    /// The paint list: every visible model pane whose file's facts are known, with its clock and
    /// play head, in the arena's registry order, which is stable across frames.
    pub fn visible_model_panes(&self) -> Vec<ModelPaneFrame> {
        let model = self.model_ref();
        model
            .arena
            .ticked_kinds()
            .iter()
            .filter_map(|&h| {
                let f = model.arena.frame(h)?;
                if !f.effective_visible {
                    return None;
                }
                let KindState::Model(m) = &f.kind_state else {
                    return None;
                };
                let path = m.path.as_deref()?;
                let facts = model.model_facts.get(&model_key(path))?;
                // A pane whose camera is still pending paints nothing, not even its
                // `OnUpdateModel`.
                if m.camera_pending.is_some() {
                    return None;
                }
                Some(ModelPaneFrame {
                    handle: h,
                    clock_ms: m.clock_ms,
                    play: m.play_head(facts),
                })
            })
            .collect()
    }
}

/// One row of [`UiScript::visible_model_panes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelPaneFrame {
    pub handle: crate::widget::FrameHandle,
    /// The pane's scene clock in ms, which also drives the file's global sequences.
    pub clock_ms: u64,
    /// The armed sequence's play head; `None` draws the rest pose.
    pub play: Option<crate::widget::ModelPlayHead>,
}

/// The registry key of `ModelFFX`'s own method table (`0xac465c`), chained over `Model`'s.
pub(super) const REG_MODELFFX_METHODS: &str = "__benilla_modelffx_methods";

/// `ModelFFX`'s four light methods (`0x4e6d60`): `ResetLights` clears the three sets; `AddLight`,
/// `AddCharacterLight` and `AddPetLight` take an optional array index (nonzero picks the second)
/// and `SetLight`'s arguments, and append the light to the background's, the character's or the
/// pet's set while it holds fewer than four. A disabled light is appended too (the light helper
/// `0x960a10` returns success for it), so it still marks the set custom while adding no light.
pub(super) fn install_ffx(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;
    m.set(
        "ResetLights",
        lua.create_function(|lua, this: Table| {
            with_model(lua, &this, |m| m.ffx_lights = Default::default())
        })?,
    )?;
    for (name, set) in [
        ("AddLight", 0usize),
        ("AddCharacterLight", 1),
        ("AddPetLight", 2),
    ] {
        m.set(
            name,
            lua.create_function(move |lua, args: MultiValue| {
                let mut it = args.into_iter();
                let this = match it.next() {
                    Some(Value::Table(t)) => t,
                    _ => return Err(mlua::Error::runtime("expected a Model")),
                };
                let index = match it.next() {
                    Some(v) => lua.coerce_number(v)?.is_some_and(|n| n as i64 != 0),
                    None => false,
                };
                let a: Vec<Value> = it.collect();
                let light = match parse_set_light(&a) {
                    SetLight::Set(l) => Some(l),
                    SetLight::Raise => None,
                };
                match light {
                    Some(l) => with_model(lua, &this, |m| {
                        let lights = &mut m.ffx_lights[set][usize::from(index)];
                        if lights.len() < 4 {
                            lights.push(l);
                        }
                    }),
                    None => Err(usage(lua, &this, &format!("{name}(index, enabled[,omni,dirX,dirY,dirZ,ambIntensity[,ambR,ambG,ambB],dirIntensity[,dirR,dirG,dirB]])"))),
                }
            })?,
        )?;
    }
    lua.set_named_registry_value(REG_MODELFFX_METHODS, m)
}

/// The setter (`0x5977e0`; called by `SetUnit` `0x59794b`, `RefreshUnit` `0x597b3b` and
/// `DressUpModel:Dress` `0x597f0b`) on the guid the pane stores: it always drops the creature
/// record (`0x5977ff`), so a later show rebuilds no creature, and only while the frame is visible
/// (`[+0xe0]`, `0x5977e9`) with the unit held (`0x597823`) copies it (`0x5975e0`): the unit's alpha
/// ([`take_unit_alpha`]) and a dress-up pane's new outfit ([`super::dressup::redress`]).
pub(super) fn run_setter(lua: &Lua, this: &Table) -> mlua::Result<()> {
    with_model(lua, this, |m| m.creature_stored = false)?;
    let h = frame_handle_of(lua, this)?;
    let visible = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data")
        .arena
        .frame(h)
        .is_some_and(|f| f.effective_visible);
    if let Some(alpha) = visible.then(|| stored_unit_copy(lua, h)).flatten() {
        take_unit_alpha(lua, h, alpha);
        super::dressup::redress(lua, h);
    }
    Ok(())
}

/// The copy of the pane's stored unit (`0x5975e0`), when it copies: the unit's alpha. `None`
/// copies nothing, no alpha, no model and no redress, for:
/// - a guid out of view: the lookup (`0x4d4db0`, by the setter at `0x597819`/`0x597823` and the
///   show at `0x59789c`/`0x5978a6`) misses;
/// - a unit whose world model isn't there, on every kind (`0x617a60` → `0x5975f8`);
/// - on a `DressUpModel`, a unit whose native display has no model: its getter (`0x597e10`,
///   slot `+0xfc`) is null (`0x597610`). `PlayerModel` and `TabardModel` take the world model
///   (`0x5975b0`), which the first test already holds.
fn stored_unit_copy(lua: &Lua, h: FrameHandle) -> Option<f32> {
    let (guid, dressup) = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let frame = model.arena.frame(h)?;
        match &frame.kind_state {
            KindState::Model(m) => (
                m.unit_guid?,
                frame.kind == crate::widget::FrameKind::DressUpModel,
            ),
            _ => return None,
        }
    };
    let unit = crate::script::read_live(|live| live.unit_model(guid)).flatten()?;
    (!dressup || unit.native_model).then_some(unit.alpha)
}

/// The frame's own alpha from its unit's copy, as `0x5975e0` sets it past both exits: the unit's
/// alpha getter (vtable `+0xe8` = `0x715b50`) reads `CreatureModelAlpha / 255` off the display row
/// at `[unit+0x968]`, 1.0 with none; `× 255` rounded at `0x597667` and stored as the frame's alpha
/// byte by `0x48ea10` at `0x597673`.
fn take_unit_alpha(lua: &Lua, h: FrameHandle, alpha: f32) {
    let alpha = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
    let mut model = crate::script::model_mut_of(lua);
    // Paint only, as `SetAlpha`'s: the alpha carries down the subtree.
    let targets = model.arena.subtree_targets(h);
    model.paint_mut(&targets).arena.set_alpha(h, alpha);
}

/// The show override of `PlayerModel`, `DressUpModel` and `TabardModel` (`0x597870`, slot `+0xcc`
/// of all three vtables), run on each show step that reaches the frame, before the base show
/// (`0x4918f0`, jumped to at `0x5978b3`): a frame not yet visible (`[+0xe0]` clear, `0x597873`)
/// copies its stored unit again (`0x5978ab`), so each show takes the display's alpha anew, over a
/// `SetAlpha` made in between. It runs before the base's gate, so a hidden frame that its parent's
/// show reaches takes it too. `shown` names a frame an engine-side cascade already made visible,
/// whose override ran before that. The copy is of the stored guid's unit while it is held
/// (`0x59787c`-`0x5978ab`), never the token again; on a `DressUpModel` it is its new model, its
/// outfit dressed again from the unit ([`super::dressup::redress`]).
pub(super) fn copy_on_show(lua: &Lua, h: FrameHandle, shown: bool) {
    let reached = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data")
        .arena
        .frame(h)
        .is_some_and(|f| {
            (shown || !f.effective_visible)
                && matches!(
                    f.kind,
                    crate::widget::FrameKind::PlayerModel
                        | crate::widget::FrameKind::DressUpModel
                        | crate::widget::FrameKind::TabardModel
                )
        });
    if !reached {
        return;
    }
    if let Some(alpha) = stored_unit_copy(lua, h) {
        take_unit_alpha(lua, h, alpha);
        super::dressup::redress(lua, h);
        return;
    }
    // No stored unit and no creature record: the hide dropped the drawn model (`0x597210`) and
    // the show builds none (`0x5978b8`-`0x5978c0`), so a creature the setter left drawn goes.
    let mut model = crate::script::model_mut_of(lua);
    if let Some(KindState::Model(m)) = model.arena.frame_mut(h).map(|f| &mut f.kind_state) {
        if m.unit_guid.is_none() && !m.creature_stored {
            m.creature = None;
        }
    }
}

#[cfg(test)]
mod set_unit_tests {
    use crate::script::live::TestView;
    use crate::script::{UiScript, UnitGuids};

    /// `PlayerModel:SetUnit` makes the frame's own alpha the unit's display's model alpha
    /// (`0x597652`-`0x597673`): a display at 102 draws its pane at 102/255, a unit at full alpha
    /// at 1, whatever the script set before; a token naming no held unit sets nothing
    /// (`0x5975f8`).
    #[test]
    fn set_unit_takes_the_frames_alpha_from_the_units_display() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.set_unit_guids(&UnitGuids {
            player: 10,
            target: 20,
            ..Default::default()
        });
        s.run(r#"pm = CreateFrame("PlayerModel", "PM", UIParent) pm:SetAlpha(0.5)"#)
            .unwrap();
        let mut view = TestView::default();
        view.unit_model_alphas.insert(20, 102.0 / 255.0);
        view.unit_model_alphas.insert(10, 1.0);
        s.with_live(&mut view, |s| {
            let byte = |s: &UiScript| {
                (s.eval::<f64>("return pm:GetAlpha()").unwrap() * 255.0).round() as u32
            };
            s.run(r#"pm:SetUnit("party1")"#).unwrap();
            assert_eq!(byte(s), 127, "no held unit: the script's alpha stays");
            s.run(r#"pm:SetUnit("target")"#).unwrap();
            assert_eq!(byte(s), 102, "the display's model alpha");
            s.run(r#"pm:SetUnit("player")"#).unwrap();
            assert_eq!(byte(s), 255);
        });
    }

    /// The setter copies the unit only into a visible frame (`0x5977e9`), and the show override
    /// copies it again on every show (`0x597870` → `0x5975e0` at `0x5978ab`): a hidden pane's
    /// `SetUnit` keeps the script's alpha until the pane shows, and each show takes the display's
    /// alpha over a `SetAlpha` made in between, a pane its parent's show reaches as well.
    #[test]
    fn a_hidden_panes_unit_takes_its_alpha_on_each_show() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.set_unit_guids(&UnitGuids {
            target: 20,
            ..Default::default()
        });
        s.run(
            r#"box = CreateFrame("Frame", "Box", UIParent)
               pm = CreateFrame("PlayerModel", "PM", box) pm:SetAlpha(0.5) pm:Hide()"#,
        )
        .unwrap();
        let mut view = TestView::default();
        view.unit_model_alphas.insert(20, 102.0 / 255.0);
        s.with_live(&mut view, |s| {
            let byte = |s: &UiScript| {
                (s.eval::<f64>("return pm:GetAlpha()").unwrap() * 255.0).round() as u32
            };
            s.run(r#"pm:SetUnit("target")"#).unwrap();
            assert_eq!(byte(s), 127, "hidden: nothing copied yet");
            s.run("pm:Show()").unwrap();
            assert_eq!(byte(s), 102, "the show copies");
            s.run("pm:SetAlpha(0.5) pm:Hide() pm:Show()").unwrap();
            assert_eq!(byte(s), 102, "every show copies again");
            s.run("pm:SetAlpha(0.5) box:Hide() box:Show()").unwrap();
            assert_eq!(byte(s), 102, "the parent's show reaches the pane");
            s.run("pm:SetAlpha(0.5) pm:Hide() box:Hide() box:Show()")
                .unwrap();
            assert_eq!(byte(s), 102, "a hidden pane the parent's show reaches");
            s.run("pm:Show() pm:SetAlpha(0.5) pm:Show()").unwrap();
            assert_eq!(byte(s), 127, "visible already: a show changes nothing");
        });
    }

    /// `SetUnit` (`0x5978e0`) resolves its token once and stores the guid (`0x5977f3`); a token
    /// naming nobody changes nothing (`0x597943`-`0x597945`), the model path, unit and alpha kept.
    /// Each later copy reads the stored guid, not the token: the show (`0x59787c`-`0x5978ab`) and
    /// `RefreshUnit` (`0x597b28`) take the stored unit's alpha after the token moved on, and
    /// `SetCreature` zeroes it (`0x5979e4`). The setter drops the creature record (`0x5977ff`), so
    /// after `RefreshUnit` a show builds no creature; a stored unit out of view is copied by
    /// neither (`0x597823`, `0x5978a6`); a non-string argument raises the usage error.
    #[test]
    fn set_unit_stores_its_units_guid_and_every_copy_reads_that_guid() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.set_unit_guids(&UnitGuids {
            target: 20,
            ..Default::default()
        });
        s.run(
            r#"pm = CreateFrame("PlayerModel", "PM", UIParent)
               pm:SetModel("Interface\\Buttons\\Other.mdx") pm:SetAlpha(0.5)"#,
        )
        .unwrap();
        let mut view = TestView::default();
        view.unit_model_alphas.insert(20, 102.0 / 255.0);
        view.unit_model_alphas.insert(30, 51.0 / 255.0);
        view.companions.critters.push(crate::script::CompanionView {
            creature_id: 7,
            name: Some("Kitten".into()),
            ..Default::default()
        });
        s.with_live(&mut view, |s| {
            let byte = |s: &UiScript| {
                (s.eval::<f64>("return pm:GetAlpha()").unwrap() * 255.0).round() as u32
            };
            let pane = |s: &UiScript| {
                let m = s.model_pane("PM").unwrap();
                (m.unit, m.unit_guid, m.path)
            };
            s.run(r#"pm:SetUnit("party1")"#).unwrap();
            assert_eq!(
                pane(s),
                (None, None, Some(r"Interface\Buttons\Other.mdx".to_string())),
                "a token naming nobody: the model path stays"
            );
            assert_eq!(byte(s), 127, "and the alpha");
            s.run(r#"pm:SetUnit("target")"#).unwrap();
            assert_eq!(pane(s), (Some("target".to_string()), Some(20), None));
            assert_eq!(byte(s), 102);
            s.run(r#"pm:SetUnit("party1")"#).unwrap();
            assert_eq!(
                pane(s),
                (Some("target".to_string()), Some(20), None),
                "the stored unit stays"
            );

            // The target moves on; the pane holds the unit it stored.
            s.set_unit_guids(&UnitGuids {
                target: 30,
                ..Default::default()
            });
            s.run("pm:SetAlpha(0.5) pm:Hide() pm:Show()").unwrap();
            assert_eq!(byte(s), 102, "the show copies the stored unit");
            s.run("pm:SetAlpha(0.5) pm:RefreshUnit()").unwrap();
            assert_eq!(byte(s), 102, "RefreshUnit copies the stored unit");
            s.run(r#"pm:SetUnit("target")"#).unwrap();
            assert_eq!(pane(s).1, Some(30), "a new SetUnit stores the new guid");
            assert_eq!(byte(s), 51);

            s.run("pm:SetCreature(7)").unwrap();
            assert_eq!(pane(s).1, None, "a creature zeroes it");
            s.run("pm:SetAlpha(0.5) pm:Hide() pm:Show()").unwrap();
            assert_eq!(byte(s), 127, "and a show then copies no unit");
            let creature = |s: &UiScript| s.model_pane("PM").unwrap().creature;
            s.run("pm:Hide() pm:Show()").unwrap();
            assert_eq!(
                creature(s),
                Some(7),
                "the record rebuilds the creature on a show"
            );

            // `RefreshUnit` runs the setter on the stored zero, which drops the creature record
            // (`0x597b3b` → `0x5977ff`): the drawn creature stays until the pane hides, and the
            // next show builds nothing.
            s.run("pm:RefreshUnit()").unwrap();
            assert_eq!(creature(s), Some(7), "still drawn");
            s.run("pm:Hide() pm:Show()").unwrap();
            assert_eq!(creature(s), None, "the show builds no creature");

            // A unit held out of view: stored, but neither the setter nor the show copies it
            // (`0x597823`, `0x5978a6`).
            s.set_unit_guids(&UnitGuids {
                target: 40,
                ..Default::default()
            });
            s.run(r#"pm:SetAlpha(0.5) pm:SetUnit("target")"#).unwrap();
            assert_eq!(pane(s).1, Some(40));
            assert_eq!(byte(s), 127, "no copy of a unit out of view");
            s.run("pm:Hide() pm:Show()").unwrap();
            assert_eq!(byte(s), 127);

            // `lua_isstring` gates the argument (`0x59790e`-`0x597920`); a number is a token
            // that names nobody.
            let err = s.run("pm:SetUnit(nil)").unwrap_err().to_string();
            assert!(err.contains(r#"Usage: SetUnit("unit")"#), "{err}");
            s.run("pm:SetUnit(5)").unwrap();
            assert_eq!(pane(s).1, Some(40), "a number changes nothing");
        });
    }

    /// `SetCreature` (`0x597960`) sets the pane only for a creature whose record is cached, and
    /// each such call builds a new model of its display (`0x597700`), the same creature again
    /// too, so each counts a set; a miss changes nothing and counts none (`0x5979dc`), and
    /// `SetUnit` drops the creature.
    #[test]
    fn a_cache_miss_set_creature_keeps_the_pane() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.set_unit_guids(&UnitGuids {
            player: 10,
            ..Default::default()
        });
        s.run(r#"pm = CreateFrame("PlayerModel", "PM", UIParent)"#)
            .unwrap();
        let mut view = TestView::default();
        view.companions.critters.push(crate::script::CompanionView {
            creature_id: 7,
            name: Some("Kitten".into()),
            ..Default::default()
        });
        s.with_live(&mut view, |s| {
            let pane = |s: &UiScript| {
                let m = s.model_pane("PM").unwrap();
                (m.creature, m.creature_set)
            };
            assert_eq!(pane(s), (None, 0));
            s.run("pm:SetCreature(7)").unwrap();
            assert_eq!(pane(s), (Some(7), 1), "a cached record sets the pane");
            s.run("pm:SetCreature(8)").unwrap();
            assert_eq!(pane(s), (Some(7), 1), "a miss keeps it and builds nothing");
            s.run("pm:SetCreature(7)").unwrap();
            assert_eq!(
                pane(s),
                (Some(7), 2),
                "the same creature again is a new model"
            );
            s.run(r#"pm:SetUnit("player")"#).unwrap();
            assert_eq!(pane(s).0, None, "SetUnit drops it");
        });
    }
}
