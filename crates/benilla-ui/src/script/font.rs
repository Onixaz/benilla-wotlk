//! Font objects: a `<Font name=…>` or a `CreateFont` font is a Lua object, published as the global
//! of its name with its own method table. Stock FrameXML never calls this API; addons do.
//!
//! The reference's font class has a method table of 24 entries (`0xac1818`), and its lookup
//! has no base-class fallback, so a font object has no `GetParent`. All are here ([`install`]);
//! `CopyFontObject` is the one a FontString lacks. A named font is published by the reference
//! through its name setter and its Lua-handle create, which leaves a non-nil `_G[name]` alone.
//!
//! A setter repaints every FontString that inherits the font. The reference links dependents into
//! the font's list (`+0x74`/`+0x78`) and each setter ends in a dependents notice, calling each
//! dependent's font-changed handler; here each setter writes the [`FontObject`] and calls
//! [`propagate`]. A local setter clears its property's bit in the dependent's inherit mask
//! (`+0x2c`, FontString `+0xd4`) and nothing restores it, so a colour set on a FontString survives
//! a later `SetFontObject`: [`RegionData::font_explicit`] is that mask. `+0x38` is not it; its high
//! bits mark a held value, which the inheriting merge also sets.
//!
//! Not built: a `<Font inherits=…>` chain is flattened at load (`Loader::do_font`), so mutating
//! `MasterFont` does not reach `GameFontNormal`, where the reference links it live: its XML load
//! calls the `SetFontObject` link for `inherits=` and `font=`. No corpus addon mutates a declared
//! font object.

use mlua::{Lua, Table, Value};

use super::binding_abi;
use super::object::publish_global;
use crate::justify;

use super::{FontObject, FontShadow, Model, Outline, RegionData};

/// The shared metatable of every font-object handle.
const REG_FONT_META: &str = "__benilla_font_meta";
/// The font-object method table, which is the metatable's `__index`.
const REG_FONT_METHODS: &str = "__benilla_font_methods";
/// name → handle, so `GameFontNormal == GameFontNormal` and a re-declared `<Font>` keeps identity.
const REG_FONT_WRAPPERS: &str = "__benilla_font_wrappers";

// ── The handle ───────────────────────────────────────────────────────────────────────────────

/// Get or create the Lua handle for a named font object. Keyed by name, which every font has (an
/// unnamed `<Font>` is dropped at parse), so a re-declared `<Font>` updates its record in place.
///
/// `T[0]` holds the name, not a frame id, so a font handle passed where a frame is wanted is
/// rejected rather than decoded.
pub(crate) fn wrapper(lua: &Lua, name: &str) -> mlua::Result<Table> {
    let wrappers: Table = lua.named_registry_value(REG_FONT_WRAPPERS)?;
    if let Value::Table(t) = wrappers.get::<Value>(name)? {
        return Ok(t);
    }
    let t = lua.create_table()?;
    t.raw_set(0, name)?;
    let meta: Table = lua.named_registry_value(REG_FONT_META)?;
    t.set_metatable(Some(meta))?;
    wrappers.set(name, t.clone())?;
    Ok(t)
}

/// Publish the handle as `_G[name]`, leaving a non-nil global alone as [`publish_global`] does.
pub(crate) fn publish(lua: &Lua, name: &str) -> mlua::Result<()> {
    let t = wrapper(lua, name)?;
    publish_global(lua, name, &t)
}

/// The name a font handle holds in `T[0]`.
fn name_of(this: &Table) -> mlua::Result<String> {
    match this.raw_get::<Value>(0)? {
        Value::String(s) => Ok(s.to_str()?.to_string()),
        _ => Err(mlua::Error::runtime(
            "not a font object (missing T[0] name identity)",
        )),
    }
}

/// A font argument as a registry name, `None` for nil: an object, a name or nil, the three forms of
/// the reference's usage `SetFontObject(font or "font" or nil)`. Anything else raises, as the
/// reference's `luaL_error` does.
pub(super) fn resolve(verb: &str, v: &Value) -> mlua::Result<Option<String>> {
    match v {
        Value::Nil => Ok(None),
        Value::Table(t) => name_of(t).map(Some).map_err(|_| {
            mlua::Error::runtime(format!(
                "{verb}: the argument is a table but not a font object \
                 (a frame or region cannot be a font)"
            ))
        }),
        Value::String(s) => Ok(Some(s.to_str()?.to_string())),
        other => Err(mlua::Error::runtime(format!(
            "{verb}: expected a font object, a font name, or nil, got {}",
            other.type_name()
        ))),
    }
}

/// [`resolve`] refusing nil, for `CopyFontObject`, which has nothing to copy.
fn resolve_required(verb: &str, v: &Value) -> mlua::Result<String> {
    resolve(verb, v)?.ok_or_else(|| {
        mlua::Error::runtime(format!(
            "{verb}: expected a font object or a font name, got nil"
        ))
    })
}

// ── The live link: a font object to the regions that inherit it ──────────────────────────────

/// Per-axis dirty bits matching `0x4872f0` / `0x4963f0`: a font-object edit only pushes the axes
/// that changed, so an unrelated setter (e.g. `SetSpacing`) leaves a linked FontString's
/// `SetAlpha` untouched.
const UPDATE_FONT: u8 = 0x01;
const UPDATE_STYLE: u8 = 0x02;
const UPDATE_COLOR: u8 = 0x04;
const UPDATE_SHADOW: u8 = 0x08;
const UPDATE_SPACING: u8 = 0x10;
const UPDATE_ALL: u8 = 0x1f;

/// Copy all held axes of a font object onto one region (`0x485160` initial link).
pub(crate) fn repaint(d: &mut RegionData, fo: &FontObject) {
    repaint_axes(d, fo, UPDATE_ALL);
}

/// Copy a font object's changed axes (`mask`) onto one region, skipping each property the region
/// set itself ([`RegionData::font_explicit`]) and each the font does not hold (`0x4872f0`).
///
/// The outline is always copied with `UPDATE_FONT`, as [`Outline`] has no unset state; only an
/// empty `CreateFont` font on an outlined FontString differs from the reference, clearing the
/// outline.
fn repaint_axes(d: &mut RegionData, fo: &FontObject, mask: u8) {
    let ex = d.font_explicit;
    if mask & UPDATE_FONT != 0 {
        if !ex.face {
            if let Some(f) = &fo.font {
                d.font_path = Some(f.clone());
            }
        }
        if !ex.height {
            if let Some(h) = fo.height {
                d.font_height = Some(h);
            }
        }
        if !ex.outline {
            d.outline = fo.outline;
        }
    }
    if mask & UPDATE_SHADOW != 0 && !ex.shadow {
        if let Some(s) = fo.shadow {
            d.font_shadow = Some(s);
        }
    }
    if mask & UPDATE_COLOR != 0 && !ex.color {
        if let Some(c) = fo.color {
            d.vertex_color = Some(c);
        }
    }
    if mask & UPDATE_STYLE != 0 {
        if !ex.justify_h {
            if let Some(j) = fo.justify_h {
                d.justify.set_h(j);
            }
        }
        if !ex.justify_v {
            if let Some(j) = fo.justify_v {
                d.justify.set_v(j);
            }
        }
    }
    if mask & UPDATE_SPACING != 0 && !ex.spacing {
        if let Some(sp) = fo.spacing {
            d.font_spacing = sp;
        }
    }
}

/// Which axes changed between `before` and `after`, matching the dirty flags checked in `0x4872f0`
/// and cleared at the end of `0x4963f0`.
fn diff_axes(before: &FontObject, after: &FontObject) -> u8 {
    let mut mask = 0u8;
    if before.font != after.font || before.height != after.height || before.outline != after.outline
    {
        mask |= UPDATE_FONT;
    }
    if before.justify_h != after.justify_h
        || before.justify_v != after.justify_v
        || before.indented_word_wrap != after.indented_word_wrap
    {
        mask |= UPDATE_STYLE;
    }
    if before.color != after.color {
        mask |= UPDATE_COLOR;
    }
    if before.shadow != after.shadow {
        mask |= UPDATE_SHADOW;
    }
    if before.spacing != after.spacing {
        mask |= UPDATE_SPACING;
    }
    mask
}

/// Repaint the changed axes (`mask`) on every region that inherits `name` (`0x4963f0` →
/// `0x4872f0`). Linear in regions: font-object setters are addon configuration, never per frame.
pub(crate) fn propagate_axes(model: &mut Model, name: &str, mask: u8) {
    if mask == 0 {
        return;
    }
    let Some(fo) = model.font_object(name).cloned() else {
        return;
    };
    for d in model.region_data.values_mut() {
        if d.font_object
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
        {
            repaint_axes(d, &fo, mask);
        }
    }
    // A fan-out cannot name its regions without a second pass, so every region is re-measured.
    model.touch_measure_all();
}

/// Run `f` on the named font object's record, then propagate only the changed axes (`0x4963f0`).
fn edit<R>(lua: &Lua, this: &Table, f: impl FnOnce(&mut FontObject) -> R) -> mlua::Result<R> {
    let name = name_of(this)?;
    let mut model = crate::script::model_mut_of(lua);
    let fo = model
        .font_objects_by_lower
        .entry(name.to_ascii_lowercase())
        .or_default();
    let before = fo.clone();
    let out = f(fo);
    let mask = diff_axes(&before, fo);
    propagate_axes(&mut model, &name, mask);
    Ok(out)
}

/// Writes `color` into the named font object and repaints its users' colour axis, as the button's
/// XML colours do (`0x96f8d0`).
pub(crate) fn set_object_color(model: &mut Model, name: &str, color: [f32; 4]) {
    let changed = if let Some(fo) = model
        .font_objects_by_lower
        .get_mut(&name.to_ascii_lowercase())
    {
        let changed = fo.color != Some(color);
        fo.color = Some(color);
        changed
    } else {
        false
    };
    if changed {
        propagate_axes(model, name, UPDATE_COLOR);
    }
}

/// A copy of the named font object's record.
fn read(lua: &Lua, this: &Table) -> mlua::Result<FontObject> {
    let name = name_of(this)?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model");
    Ok(model.font_object(&name).cloned().unwrap_or_default())
}

/// `SetIndentedWordWrap`/`GetIndentedWordWrap` on a frame class with fonts of its own (a message
/// frame's, an edit box's, a SimpleHTML's), each pair handing the call to that font's helpers
/// (`0x4a4a50`, `0x4a40e0`): the setter reads the boolean argument (`0x815500`, an absent one on)
/// and answers nothing, the getter answers 1 or nil. A SimpleHTML first takes an optional `"P"`,
/// `"H1"`, `"H2"` or `"H3"` off the stack (`0x9748f0`), choosing one of its four fonts, `P` when
/// absent.
pub(super) fn install_frame_indented_wrap(lua: &Lua, m: &Table, html: bool) -> mlua::Result<()> {
    /// The receiver, the font slot and the rest of the arguments.
    fn split(
        lua: &Lua,
        args: mlua::MultiValue,
        html: bool,
    ) -> mlua::Result<(crate::widget::FrameHandle, u8, mlua::MultiValue)> {
        let mut args = args.into_iter();
        let Some(Value::Table(this)) = args.next() else {
            return Err(mlua::Error::runtime("expected a frame"));
        };
        let h = super::object::frame_handle_of(lua, &this)?;
        let mut rest: mlua::MultiValue = args.collect();
        let mut slot = 0;
        if html {
            if let Some(Value::String(s)) = rest.front() {
                let pick = ["P", "H1", "H2", "H3"]
                    .iter()
                    .position(|t| s.as_bytes().eq_ignore_ascii_case(t.as_bytes()));
                if let Some(i) = pick {
                    slot = i as u8;
                    rest.pop_front();
                }
            }
        }
        Ok((h, slot, rest))
    }
    m.set(
        "SetIndentedWordWrap",
        lua.create_function(move |lua, args: mlua::MultiValue| {
            let (h, slot, rest) = split(lua, args, html)?;
            let on = binding_abi::bool_or_default(rest.front(), true);
            let mut model = crate::script::model_mut_of(lua);
            if on {
                model.frame_indented_wrap.insert((h, slot));
            } else {
                model.frame_indented_wrap.remove(&(h, slot));
            }
            Ok(())
        })?,
    )?;
    m.set(
        "GetIndentedWordWrap",
        lua.create_function(move |lua, args: mlua::MultiValue| {
            let (h, slot, _) = split(lua, args, html)?;
            let model = crate::script::model_mut_of(lua);
            Ok(binding_abi::flag(
                model.frame_indented_wrap.contains(&(h, slot)),
            ))
        })?,
    )?;
    Ok(())
}

// ── install: the method table, the metatable and CreateFont ──────────────────────────────────

/// Build the font-object method table and metatable, and register `CreateFont`.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.set_named_registry_value(REG_FONT_WRAPPERS, lua.create_table()?)?;

    let m = lua.create_table()?;

    // ── identity ────────────────────────────────────────────────────────────────────────────
    m.set(
        "GetObjectType",
        lua.create_function(|_, _this: Table| Ok("Font"))?,
    )?;
    // `1` or nil, never a boolean, like the Region's: the Font's own `IsObjectType` answers a
    // number. Its argument handling is untraced; mlua's coercion applies.
    m.set(
        "IsObjectType",
        lua.create_function(|_, (_this, ty): (Table, String)| {
            Ok(binding_abi::flag(ty.eq_ignore_ascii_case("font")))
        })?,
    )?;
    m.set(
        "GetName",
        lua.create_function(|_, this: Table| name_of(&this))?,
    )?;

    // ── the font-object-on-font-object pair ─────────────────────────────────────────────────
    // SetFontObject(other): on a Font, the same copy as CopyFontObject, since Font chains are
    // flattened (module doc); nil is a no-op, with no link to sever.
    m.set(
        "SetFontObject",
        lua.create_function(|lua, (this, other): (Table, Value)| {
            match resolve("SetFontObject", &other)? {
                Some(_) => copy_from(lua, &this, &other, "SetFontObject"),
                None => Ok(()),
            }
        })?,
    )?;
    // CopyFontObject(other): refuses nil.
    m.set(
        "CopyFontObject",
        lua.create_function(|lua, (this, other): (Table, Value)| {
            resolve_required("CopyFontObject", &other)?;
            copy_from(lua, &this, &other, "CopyFontObject")
        })?,
    )?;
    // GetFontObject(): always nil; with Font chains flattened, a Font has no parent link.
    m.set(
        "GetFontObject",
        lua.create_function(|_, _this: Table| Ok(Value::Nil))?,
    )?;

    // ── face ────────────────────────────────────────────────────────────────────────────────
    // SetFont(path, height [, flags]) → 1, or nil when the font file fails to load, which does not
    // raise. Deviation: any non-empty path answers 1, because the atlas falls back per face and no
    // load fails; an empty one answers nil.
    m.set(
        "SetFont",
        lua.create_function(
            |lua, (this, file, height, flags): (Table, Value, Value, Option<String>)| {
                // The argument gate the FontString and EditBox tables share; a missing argument
                // raises.
                let (path, height) = super::font_block::set_font_args(&file, &height, "Font")?;
                let ok = !path.is_empty();
                edit(lua, &this, |fo| {
                    if ok {
                        fo.font = Some(path);
                    }
                    fo.height = Some(height);
                    if let Some(f) = flags {
                        // The Lua flag spelling (`OUTLINE`, `THICKOUTLINE`), not the XML
                        // attribute's (`NORMAL`, `THICK`).
                        fo.outline = Outline::flags(&f);
                    }
                })?;
                Ok(if ok { Value::Number(1.0) } else { Value::Nil })
            },
        )?,
    )?;
    // GetFont() → path, height, flags. An unset Font answers nil, 0, "": the constructor zeroes the
    // height and stores a NULL path, which pushes as nil.
    m.set(
        "GetFont",
        lua.create_function(|lua, this: Table| {
            let fo = read(lua, &this)?;
            let path = match fo.font {
                Some(p) => Value::String(lua.create_string(&p)?),
                None => Value::Nil,
            };
            Ok((path, fo.height.unwrap_or(0.0), fo.outline.as_str()))
        })?,
    )?;

    // ── colour, and the alpha that is its fourth channel ────────────────────────────────────
    // Shape C on r, g, b (`SetTextColor`): nil or a non-number is 0, never a raise.
    m.set(
        "SetTextColor",
        lua.create_function(
            |lua, (this, r, g, b, a): (Table, Value, Value, Value, Option<f32>)| {
                let (r, g, b) = (
                    super::binding_abi::as_f32(&r),
                    super::binding_abi::as_f32(&g),
                    super::binding_abi::as_f32(&b),
                );
                edit(lua, &this, |fo| {
                    // Missing alpha defaults to 1.0 (`0x4a3c50`), not the previous alpha.
                    fo.color = Some([r, g, b, a.unwrap_or(1.0)]);
                })
            },
        )?,
    )?;
    m.set(
        "GetTextColor",
        lua.create_function(|lua, this: Table| {
            let c = read(lua, &this)?.color.unwrap_or([1.0, 1.0, 1.0, 1.0]);
            Ok((c[0], c[1], c[2], c[3]))
        })?,
    )?;
    // SetAlpha/GetAlpha are the text colour's alpha: a FontInstance has one packed colour
    // (`+0x58`) and no alpha of its own.
    m.set(
        "SetAlpha",
        lua.create_function(|lua, (this, a): (Table, f32)| {
            edit(lua, &this, |fo| {
                let c = fo.color.unwrap_or([1.0, 1.0, 1.0, 1.0]);
                fo.color = Some([c[0], c[1], c[2], a]);
            })
        })?,
    )?;
    m.set(
        "GetAlpha",
        lua.create_function(|lua, this: Table| Ok(read(lua, &this)?.color.map_or(1.0, |c| c[3])))?,
    )?;

    // ── shadow ──────────────────────────────────────────────────────────────────────────────
    m.set(
        "SetShadowColor",
        lua.create_function(
            // Shape C on r, g, b (`Font:SetShadowColor`): never raises.
            |lua, (this, r, g, b, a): (Table, Value, Value, Value, Option<f32>)| {
                let (r, g, b) = (
                    crate::script::binding_abi::as_f32(&r),
                    crate::script::binding_abi::as_f32(&g),
                    crate::script::binding_abi::as_f32(&b),
                );
                edit(lua, &this, |fo| {
                    let offset = fo.shadow.map_or([0.0, 0.0], |s| s.offset);
                    fo.shadow = Some(FontShadow {
                        offset,
                        color: [r, g, b, a.unwrap_or(1.0)],
                    });
                })
            },
        )?,
    )?;
    m.set(
        "GetShadowColor",
        lua.create_function(|lua, this: Table| {
            let c = read(lua, &this)?
                .shadow
                .map_or([0.0, 0.0, 0.0, 1.0], |s| s.color);
            Ok((c[0], c[1], c[2], c[3]))
        })?,
    )?;
    m.set(
        "SetShadowOffset",
        lua.create_function(|lua, (this, x, y): (Table, f32, f32)| {
            edit(lua, &this, |fo| {
                let color = fo.shadow.map_or([0.0, 0.0, 0.0, 1.0], |s| s.color);
                fo.shadow = Some(FontShadow {
                    offset: [x, y],
                    color,
                });
            })
        })?,
    )?;
    m.set(
        "GetShadowOffset",
        lua.create_function(|lua, this: Table| {
            let o = read(lua, &this)?.shadow.map_or([0.0, 0.0], |s| s.offset);
            Ok((o[0], o[1]))
        })?,
    )?;

    // ── spacing ─────────────────────────────────────────────────────────────────────────────
    // SetSpacing(spacing) (`0x4a4720` → `0x4a3f90`): a number, else the named Usage; held from then
    // on, so the inheriting FontStrings take it. GetSpacing (`0x4a4040`) answers 0 before any.
    m.set(
        "SetSpacing",
        lua.create_function(|lua, (this, sp): (Table, Value)| {
            let Some(sp) = lua.coerce_number(sp)? else {
                return Err(mlua::Error::runtime(format!(
                    "Usage: {}:SetSpacing(spacing)",
                    name_of(&this)?
                )));
            };
            edit(lua, &this, |fo| fo.spacing = Some(sp as f32))
        })?,
    )?;
    m.set(
        "GetSpacing",
        lua.create_function(|lua, this: Table| {
            Ok(f64::from(read(lua, &this)?.spacing.unwrap_or(0.0)))
        })?,
    )?;

    // ── justification ───────────────────────────────────────────────────────────────────────
    // Parsing is [`crate::justify`]'s, shared with the FontString pair: a case-insensitive compare
    // over the whole string, no trim. `None` means the font does not specify the axis
    // (inheritance), not a cleared axis; a fresh object reads CENTER/MIDDLE, the constructor
    // default `0x212`.
    m.set(
        "SetJustifyH",
        lua.create_function(|lua, (this, j): (Table, String)| {
            let jh = match justify::parse_h(&j) {
                justify::Set::To(jh) => jh,
                justify::Set::Clears => return Ok(()),
                justify::Set::NoMatch => return Err(justify::usage_h("Font")),
            };
            edit(lua, &this, |fo| fo.justify_h = Some(jh))
        })?,
    )?;
    m.set(
        "GetJustifyH",
        lua.create_function(|lua, this: Table| {
            Ok(justify::name_h(
                read(lua, &this)?.justify_h.unwrap_or_default(),
            ))
        })?,
    )?;
    m.set(
        "SetJustifyV",
        lua.create_function(|lua, (this, j): (Table, String)| {
            let jv = match justify::parse_v(&j) {
                justify::Set::To(jv) => jv,
                justify::Set::Clears => return Ok(()),
                justify::Set::NoMatch => return Err(justify::usage_v("Font")),
            };
            edit(lua, &this, |fo| fo.justify_v = Some(jv))
        })?,
    )?;
    m.set(
        "GetJustifyV",
        lua.create_function(|lua, this: Table| {
            Ok(justify::name_v(
                read(lua, &this)?.justify_v.unwrap_or_default(),
            ))
        })?,
    )?;
    // SetIndentedWordWrap(flag) (`0x4a4b50`): the boolean argument (`0x815500`, an absent one on)
    // into style bit `0x20000`, then the dependents notice; GetIndentedWordWrap (`0x4a48a0`)
    // answers 1 or nil.
    m.set(
        "SetIndentedWordWrap",
        lua.create_function(|lua, args: mlua::MultiValue| {
            let Some(Value::Table(this)) = args.front() else {
                return Err(mlua::Error::runtime("expected a font object"));
            };
            let on = crate::script::binding_abi::bool_or_default(args.get(1), true);
            edit(lua, this, |fo| fo.indented_word_wrap = on)
        })?,
    )?;
    m.set(
        "GetIndentedWordWrap",
        lua.create_function(|lua, this: Table| {
            Ok(binding_abi::flag(read(lua, &this)?.indented_word_wrap))
        })?,
    )?;

    let meta = lua.create_table()?;
    // `__index` is the method table itself, not a function: a table index costs ~9 ns against
    // ~200 ns through a Rust dispatcher, and nothing mutates the table after this point.
    meta.set("__index", m.clone())?;
    lua.set_named_registry_value(REG_FONT_METHODS, m)?;
    lua.set_named_registry_value(REG_FONT_META, meta)?;

    lua.globals()
        .set("CreateFont", lua.create_function(create_font)?)?;
    Ok(())
}

/// `SetFontObject`/`CopyFontObject` on a Font: take the other object's paint wholesale.
fn copy_from(lua: &Lua, this: &Table, other: &Value, verb: &str) -> mlua::Result<()> {
    let src = resolve_required(verb, other)?;
    let paint = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        model.font_object(&src).cloned().ok_or_else(|| {
            mlua::Error::runtime(format!(
                "{verb}: no font object named '{src}' is registered"
            ))
        })?
    };
    edit(lua, this, |fo| *fo = paint)
}

/// `CreateFont(name)`: mint a font object, publish it as the global `name` and return it; addons
/// use both. An existing name returns that object unchanged and unrepublished.
///
/// The reference's gate takes a number or any string, the empty one included, and raises on
/// anything else. A fresh object holds nothing, so it copies nothing ([`repaint`]).
fn create_font(lua: &Lua, name: Option<String>) -> mlua::Result<Table> {
    let name = name.ok_or_else(|| {
        mlua::Error::runtime("CreateFont: a font name is required (it becomes a global)")
    })?;
    {
        let mut model = crate::script::model_mut_of(lua);
        model
            .font_objects_by_lower
            .entry(name.to_ascii_lowercase())
            .or_default();
    }
    let t = wrapper(lua, &name)?;
    publish_global(lua, &name, &t)?;
    Ok(t)
}
