//! The EditBox Lua method table (`REG_EDITBOX_METHODS`), consulted before the shared frame
//! table; each method routes through the parent module's primitives.

use crate::script::binding_abi::NumArg;
use mlua::{Lua, Table, Value};

use crate::script::object::frame_handle_of;
use crate::widget::EditBoxState;

use super::{
    clear_focus_handle, highlight_text, insert, reseat_text_region, set_focus_handle, set_text,
    set_text_insets, with_eb, REG_EDITBOX_METHODS,
};

fn with_editbox<T>(
    lua: &Lua,
    this: &Table,
    f: impl FnOnce(&mut EditBoxState) -> T,
) -> mlua::Result<T> {
    let h = frame_handle_of(lua, this)?;
    with_eb(lua, h, f).ok_or_else(|| mlua::Error::runtime("not an EditBox"))
}

pub(in crate::script) fn install(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;

    m.set(
        "SetText",
        lua.create_function(|lua, (this, s): (Table, Option<mlua::Value>)| {
            let s = crate::script::binding_abi::text_arg(lua, s)?;
            let h = frame_handle_of(lua, &this)?;
            // SetText keeps a history browse going: the chat parser rewrites each recalled slash
            // line, and ending the browse there would send every Up back to the newest entry.
            // Typed edits, AddHistoryLine and focus gain end it.
            set_text(lua, h, &s.unwrap_or_default());
            Ok(())
        })?,
    )?;
    m.set(
        "GetText",
        lua.create_function(|lua, this: Table| with_editbox(lua, &this, |eb| eb.text.clone()))?,
    )?;
    // SetNumber is SetText: the two bindings are byte-identical but for the usage string. Its gate
    // is `lua_isstring`, so a string is set verbatim, never parsed, and nil, a boolean, a table or
    // no argument raises the usage string. On a numeric box `-5` or `0.8` leaves it empty: the sign
    // or point fails the digit test after the clear has run.
    m.set(
        "SetNumber",
        lua.create_function(|lua, (this, v): (Table, Value)| {
            let text = match &v {
                Value::Integer(i) => crate::script::binding_abi::lua_number_text(*i as f64),
                Value::Number(n) => crate::script::binding_abi::lua_number_text(*n),
                Value::String(s) => s.to_str()?.to_string(),
                _ => return Err(mlua::Error::runtime("Usage: EditBox:SetNumber(number)")),
            };
            let h = frame_handle_of(lua, &this)?;
            set_text(lua, h, &text);
            Ok(())
        })?,
    )?;
    // GetNumber: the real text as a number, else 0. The reference is atof, which also reads the
    // leading number of a text like "12abc".
    m.set(
        "GetNumber",
        lua.create_function(|lua, this: Table| {
            let text = with_editbox(lua, &this, |eb| eb.text.clone())?;
            Ok(text.trim().parse::<f64>().unwrap_or(0.0))
        })?,
    )?;
    // Insert: a nil is a no-op, not an error, since the reference reads the argument through
    // `lua_tostring`, which answers NULL for nil; stock `LootFrame.lua:152` inserts a coin row's
    // nil link unguarded. A number inserts its digits.
    m.set(
        "Insert",
        lua.create_function(|lua, (this, s): (Table, Option<mlua::Value>)| {
            let s = crate::script::binding_abi::text_arg(lua, s)?;
            let h = frame_handle_of(lua, &this)?;
            if let Some(s) = s {
                insert(lua, h, &s);
            }
            Ok(())
        })?,
    )?;

    m.set(
        "SetFocus",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            set_focus_handle(lua, h);
            Ok(())
        })?,
    )?;
    m.set(
        "ClearFocus",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            clear_focus_handle(lua, h);
            Ok(())
        })?,
    )?;
    // HasFocus() (`0x976490`): whether this is the focused edit box (`[0xdce474]`), a boolean.
    m.set(
        "HasFocus",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.focused_editbox == Some(h))
        })?,
    )?;

    crate::script::font::install_frame_indented_wrap(lua, &m, false)?;
    // IsInIMECompositionMode (`0x976940`): 1 while an IME composition is open (`+0x354`), else
    // nil; with no IME, as here, never.
    m.set(
        "IsInIMECompositionMode",
        lua.create_function(|lua, this: Table| {
            frame_handle_of(lua, &this)?;
            Ok(Value::Nil)
        })?,
    )?;

    // GetInputLanguage/ToggleInputLanguage: the IME's input language, not the chat language. With
    // no IME, as here, the answer is "ROMAN" and the toggle does nothing.
    m.set(
        "GetInputLanguage",
        lua.create_function(|lua, this: Table| {
            frame_handle_of(lua, &this)?;
            Ok("ROMAN")
        })?,
    )?;
    m.set(
        "ToggleInputLanguage",
        lua.create_function(|lua, this: Table| {
            frame_handle_of(lua, &this)?;
            Ok(())
        })?,
    )?;

    // HighlightText([start [, end]]): the defaults (0, -1) select all.
    m.set(
        "HighlightText",
        lua.create_function(
            |lua, (this, start, end): (Table, Option<i64>, Option<i64>)| {
                let h = frame_handle_of(lua, &this)?;
                highlight_text(lua, h, start.unwrap_or(0), end.unwrap_or(-1));
                Ok(())
            },
        )?,
    )?;

    // SetCursorPosition(position) (`0x9769a0` → `0x963350`): a number or raise, through `_ftol2`
    // (`0x9769e5`), a negative to 0 and past the end to the length, raising the caret dirty bit.
    // NaN or a number past the i32 range is `0x8000_0000`, a negative, so 0.
    m.set(
        "SetCursorPosition",
        lua.create_function(|lua, (this, position): (Table, Value)| {
            let Some(n) = lua.coerce_number(position)? else {
                return Err(mlua::Error::runtime(
                    "Usage: <unnamed>:SetCursorPosition(position)",
                ));
            };
            with_editbox(lua, &this, |eb| {
                eb.cursor = usize::try_from(crate::script::binding_abi::ftol(n))
                    .map_or(0, |p| p.min(eb.text.len()));
                eb.dirty |= EditBoxState::DIRTY_CURSOR;
            })
        })?,
    )?;
    // GetCursorPosition() (`0x976a20`): the caret's byte offset.
    m.set(
        "GetCursorPosition",
        lua.create_function(|lua, this: Table| with_editbox(lua, &this, |eb| eb.cursor as i64))?,
    )?;
    // GetUTF8CursorPosition() (`0x976a70`): the characters before the caret, counted as UTF-8.
    m.set(
        "GetUTF8CursorPosition",
        lua.create_function(|lua, this: Table| {
            with_editbox(lua, &this, |eb| {
                String::from_utf8_lossy(&eb.text.as_bytes()[..eb.cursor.min(eb.text.len())])
                    .chars()
                    .count() as i64
            })
        })?,
    )?;

    m.set(
        // `GetMaxLetters` reads the field `SetMaxLetters` writes.
        "GetMaxLetters",
        lua.create_function(|lua, this: Table| {
            with_editbox(lua, &this, |eb| i64::from(eb.max_letters))
        })?,
    )?;
    m.set(
        // `SetMaxBytes` has `SetMaxLetters`'s exact count gate and raw coercion, but its no-limit
        // value is -1: a non-positive argument is unlimited, a positive one caps the bytes.
        "SetMaxBytes",
        lua.create_function(|lua, (this, args): (Table, mlua::MultiValue)| {
            let args: Vec<Value> = args.into_iter().collect();
            if args.len() != 1 {
                return Err(mlua::Error::runtime(
                    "Usage: <unnamed>:SetMaxBytes(maxBytes)",
                ));
            }
            let n = crate::script::binding_abi::coerced_number(lua, args.first().cloned());
            let n = n as i64;
            with_editbox(lua, &this, |eb| {
                eb.max_bytes = (n > 0).then_some(n as usize);
            })
        })?,
    )?;
    m.set(
        // -1 while unlimited, the reference's stored sentinel.
        "GetMaxBytes",
        lua.create_function(|lua, this: Table| {
            with_editbox(lua, &this, |eb| eb.max_bytes.map_or(-1, |n| n as i64))
        })?,
    )?;
    m.set(
        // `SetMaxLetters` checks the count exactly, `lua_gettop` against 2, and not the type: no
        // argument or two raise `Usage:`, nil or `{}` store 0, `"12"` stores 12. 0 is no limit: the
        // insert skips its trim on zero.
        "SetMaxLetters",
        lua.create_function(|lua, (this, args): (Table, mlua::MultiValue)| {
            let args: Vec<Value> = args.into_iter().collect();
            if args.len() != 1 {
                return Err(mlua::Error::runtime(
                    "Usage: <unnamed>:SetMaxLetters(maxLetters)",
                ));
            }
            let n = crate::script::binding_abi::coerced_number(lua, args.first().cloned());
            // `_ftol2` (`0x97663b`) stored as it is (`0x976640`): a negative, NaN or a number past
            // the i32 range stays negative, which `GetMaxLetters` answers. The reference's trim
            // (`0x965b1a`) acts on any cap but 0 and compares signed (`0x965b4e`), so toward a
            // negative cap it deletes what it can and never leaves its loop (`0x965c09`); Benilla
            // reads a negative cap as no cap instead.
            let n = crate::script::binding_abi::ftol(n);
            with_editbox(lua, &this, |eb| eb.max_letters = n)
        })?,
    )?;
    // The sent-line history (`historyLines`): `ChatEdit_AddHistory` pushes each line, Up and Down
    // recall them.
    m.set(
        "AddHistoryLine",
        lua.create_function(|lua, (this, line): (Table, Option<String>)| {
            with_editbox(lua, &this, |eb| {
                eb.add_history_line(line.as_deref().unwrap_or(""));
            })
        })?,
    )?;
    // ClearHistory() (`0x9761a0`): drops every line and the recall cursor.
    m.set(
        "ClearHistory",
        lua.create_function(|lua, this: Table| {
            with_editbox(lua, &this, |eb| {
                eb.history.clear();
                eb.history_pos = None;
                eb.history_draft = None;
            })
        })?,
    )?;
    m.set(
        "SetHistoryLines",
        lua.create_function(|lua, (this, n): (Table, NumArg)| {
            // `is-number` and `_ftol2` (`0x9767b5`) above 0, else the usage error (`0x9767cc`).
            let n = super::positive_lines(lua, &this, n, "SetHistoryLines(numLines)")?;
            with_editbox(lua, &this, |eb| eb.set_history_lines(n as usize))
        })?,
    )?;
    m.set(
        "GetHistoryLines",
        lua.create_function(|lua, this: Table| {
            with_editbox(lua, &this, |eb| eb.history_max as i64)
        })?,
    )?;
    // SetBlinkSpeed/GetBlinkSpeed: the caret half-period (XML `blinkSpeed`, 0.5 s by default).
    m.set(
        "SetBlinkSpeed",
        lua.create_function(|lua, (this, s): (Table, f32)| {
            with_editbox(lua, &this, |eb| eb.blink_period = s)
        })?,
    )?;
    m.set(
        "GetBlinkSpeed",
        lua.create_function(|lua, this: Table| with_editbox(lua, &this, |eb| eb.blink_period))?,
    )?;
    m.set(
        "SetTextInsets",
        lua.create_function(
            |lua,
             (this, l, r, t, b): (
                Table,
                Option<f32>,
                Option<f32>,
                Option<f32>,
                Option<f32>,
            )| {
                let h = frame_handle_of(lua, &this)?;
                set_text_insets(
                    lua,
                    h,
                    l.unwrap_or(0.0),
                    r.unwrap_or(0.0),
                    t.unwrap_or(0.0),
                    b.unwrap_or(0.0),
                );
                Ok(())
            },
        )?,
    )?;
    // GetTextInsets copies the four out, then re-seats the text region, so the getter puts a
    // script-moved region back.
    m.set(
        "GetTextInsets",
        lua.create_function(|lua, this: Table| {
            let ins = with_editbox(lua, &this, |eb| eb.text_insets)?;
            reseat_text_region(lua, frame_handle_of(lua, &this)?);
            Ok((ins[0], ins[1], ins[2], ins[3]))
        })?,
    )?;
    // GetNumLetters: the class array's letters, classes 2, 3 and 6 only, so escapes are free and a
    // 43-byte item link counts 9; with `countInvisibleLetters` it counts all 43.
    m.set(
        "GetNumLetters",
        lua.create_function(|lua, this: Table| {
            with_editbox(lua, &this, |eb| eb.num_letters() as i64)
        })?,
    )?;

    // The XML's fifth flag, `ignoreArrows`, is `SetAltArrowKeyMode` in Lua; 12340 has no
    // `SetIgnoreArrows`.
    //
    // SetAltArrowKeyMode reads its argument as a boolean with default 1: no argument enables, nil
    // disables, a number truncates (0 and 0.5 off, -1 on), `""` takes the default and `"0"`
    // disables. GetAltArrowKeyMode answers the number 1 or nil, never a boolean.
    m.set(
        "SetAltArrowKeyMode",
        lua.create_function(|lua, (this, args): (Table, mlua::MultiValue)| {
            // `MultiValue`, since a `Value` cannot tell no argument (on) from nil (off).
            let args: Vec<Value> = args.into_iter().collect();
            let on = crate::script::binding_abi::bool_or_default(args.first(), true);
            with_editbox(lua, &this, |eb| eb.alt_arrow_key_mode = on)?;
            Ok(())
        })?,
    )?;
    m.set(
        "GetAltArrowKeyMode",
        lua.create_function(|lua, this: Table| {
            let on = with_editbox(lua, &this, |eb| eb.alt_arrow_key_mode)?;
            Ok(if on { Value::Integer(1) } else { Value::Nil })
        })?,
    )?;

    // The flag setters read their argument as SetAltArrowKeyMode does, a boolean with default 1
    // (`0x975b60`): `SetMultiLine()` enables, `SetMultiLine(0)` disables.
    for (name, set) in flag_setters() {
        let refresh_text = name == "SetMultiLine";
        m.set(
            name,
            lua.create_function(move |lua, (this, args): (Table, mlua::MultiValue)| {
                let args: Vec<Value> = args.into_iter().collect();
                let on = crate::script::binding_abi::bool_or_default(args.first(), true);
                with_editbox(lua, &this, |eb| set(eb, on))?;
                if refresh_text {
                    // A multi-line box seats its text TOP and as tall as the text, a single-line
                    // one MIDDLE between the inset corners, and the loader wires the
                    // `<FontString>` before the flags, so re-seat it.
                    super::refresh_text_region(lua, &this)?;
                }
                Ok(())
            })?,
        )?;
    }

    // The flag readers return 1 or nil, reading the same five bits as their setters.
    for (name, get) in flag_getters() {
        m.set(
            name,
            lua.create_function(move |lua, this: Table| {
                with_editbox(lua, &this, |eb| crate::script::binding_abi::flag(get(eb)))
            })?,
        )?;
    }

    install_font_block(lua, &m)?;

    lua.set_named_registry_value(REG_EDITBOX_METHODS, m)?;
    Ok(())
}

/// The font block, entries #0-#15 of the EditBox's own 48-entry method table; 1.12 has no
/// `FontInstance` class, so each text-bearing kind declares it. Ten come from
/// [`super::super::font_block`], `SetSpacing`/`GetSpacing` (#10-#11) from its `install_spacing`.
/// The justify four (#12-#15) act on the box's own [`EditBoxState::justify`] word, not its text
/// region.
fn install_font_block(lua: &Lua, m: &Table) -> mlua::Result<()> {
    // Every font method acts on the box's implicit FontString (`E+0x2b0`, our
    // `text_region`), created on demand.
    let resolve: crate::script::font_block::ResolveRegion = |lua, this| {
        let h = frame_handle_of(lua, this)?;
        super::ensure_text_region(lua, h).ok_or_else(|| mlua::Error::runtime("not an EditBox"))
    };
    // The box listens on its font: a change of face or spacing (mask `0x11`) re-seats its text
    // region.
    let changed: crate::script::font_block::FontChanged = |lua, this| {
        reseat_text_region(lua, frame_handle_of(lua, this)?);
        Ok(())
    };
    crate::script::font_block::install(lua, m, resolve, "EditBox", Some(changed))?;
    crate::script::font_block::install_spacing(lua, m, resolve, Some(changed))?;

    // SetJustifyH/SetJustifyV return nothing. An unknown token raises `Usage:`; a token of the
    // other axis parses and masks to nothing, so `SetJustifyH("TOP")` clears justifyH and
    // `GetJustifyH()` answers "UNKNOWN".
    for (name, mask) in [
        ("SetJustifyH", EditBoxState::JUSTIFY_H_MASK),
        ("SetJustifyV", EditBoxState::JUSTIFY_V_MASK),
    ] {
        m.set(
            name,
            lua.create_function(move |lua, (this, token): (Table, String)| {
                let bits = EditBoxState::justify_bit(&token).ok_or_else(|| {
                    mlua::Error::runtime(format!("Usage: <EditBox>:{name}(\"justify\")"))
                })?;
                with_editbox(lua, &this, |eb| eb.set_justify_axis(mask, bits))
            })?,
        )?;
    }
    // GetJustifyH/GetJustifyV: one string, the first set bit's token in the reference's table
    // order, else "UNKNOWN".
    for (name, mask) in [
        ("GetJustifyH", EditBoxState::JUSTIFY_H_MASK),
        ("GetJustifyV", EditBoxState::JUSTIFY_V_MASK),
    ] {
        m.set(
            name,
            lua.create_function(move |lua, this: Table| {
                with_editbox(lua, &this, |eb| eb.justify_token(mask))
            })?,
        )?;
    }
    Ok(())
}

/// A `Set<Flag>` method name and the field write it drives.
type FlagSetter = (&'static str, fn(&mut EditBoxState, bool));

/// The five config-flag setters.
fn flag_setters() -> [FlagSetter; 5] {
    [
        ("SetAutoFocus", |eb, on| eb.auto_focus = on),
        ("SetCountInvisibleLetters", |eb, on| {
            eb.count_invisible_letters = on
        }),
        ("SetNumeric", |eb, on| eb.numeric = on),
        ("SetPassword", |eb, on| eb.password = on),
        ("SetMultiLine", |eb, on| eb.multi_line = on),
    ]
}

/// The five flag readers paired with the setters; false is nil in the 3.3.5a UI ABI.
type FlagGetter = (&'static str, fn(&EditBoxState) -> bool);

fn flag_getters() -> [FlagGetter; 5] {
    [
        ("IsAutoFocus", |eb| eb.auto_focus),
        ("IsCountInvisibleLetters", |eb| eb.count_invisible_letters),
        ("IsMultiLine", |eb| eb.multi_line),
        ("IsNumeric", |eb| eb.numeric),
        ("IsPassword", |eb| eb.password),
    ]
}
