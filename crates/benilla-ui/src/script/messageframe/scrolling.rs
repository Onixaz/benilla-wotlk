//! The `ScrollingMessageFrame` methods over [`ScrollingMessageState`], the chat window's class. A
//! ring of `maxLines` that drops the oldest, colours quantized `trunc(x*255+0.5)` with alpha forced
//! opaque, a fade that ticks only at the bottom, and every scroll call re-arming the displayed
//! lines' fade, which is what brings a faded chat back.

use crate::script::binding_abi::NumArg;
use mlua::{Lua, Table, Value};

use crate::script::object::frame_handle_of;
use crate::script::UiScript;
use crate::widget::{InsertMode, KindState, LineTags, ScrollingMessageState};

/// Registry key of the ScrollingMessageFrame method table (the MAXCSTACK discipline).
pub(crate) const REG_SCROLLINGMESSAGEFRAME_METHODS: &str =
    "__benilla_scrollingmessageframe_methods";

/// Run `f` over a ScrollingMessageFrame's state under one short borrow; any other frame, reachable
/// only through a misapplied method table, is an error.
fn with_smf<T>(
    lua: &Lua,
    this: &Table,
    f: impl FnOnce(&mut ScrollingMessageState) -> T,
) -> mlua::Result<T> {
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    let frame = model
        .arena
        .frame_mut(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
    match &mut frame.kind_state {
        KindState::ScrollingMessage(smf) => Ok(f(smf)),
        _ => Err(mlua::Error::runtime("not a ScrollingMessageFrame")),
    }
}

/// `lua_isnumber`: a number or a numeric string. The rgb presence test is three of these.
fn is_number(v: &Value) -> bool {
    match v {
        Value::Integer(_) | Value::Number(_) => true,
        Value::String(s) => s.to_str().is_ok_and(|s| s.trim().parse::<f64>().is_ok()),
        _ => false,
    }
}

/// `lua_tointeger` (`0x84e070`): 0 for anything but a number or numeric string, else a `fistp` to
/// a dword at the default round-to-nearest-even, the integer indefinite out of range.
fn tointeger(lua: &Lua, v: Value) -> i32 {
    match lua.coerce_number(v) {
        Ok(Some(n)) => crate::script::binding_abi::tointeger(n),
        _ => 0,
    }
}

/// One channel of the colour read (`0x61be50`, both callers of which are here): `lua_tonumber`, so
/// a numeric string counts, then clamped to 0..1 before the dword store. Both compares are
/// unordered for NaN, which therefore reads as 1.
fn colour_channel(lua: &Lua, v: &Value) -> f32 {
    let x = crate::script::binding_abi::bare_number(lua, v);
    if x < 0.0 {
        0.0
    } else if x < 1.0 {
        x as f32
    } else {
        1.0
    }
}

/// Run a scroll call with the viewport's row count, which every scroll needs: each re-arms the
/// fade of the lines on display ([`ScrollingMessageState::reset_all_fade_times`]).
fn scroll(
    lua: &Lua,
    this: &Table,
    op: impl FnOnce(&mut ScrollingMessageState, usize),
) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    let viewport_rows = UiScript::message_viewport_rows(&model, h);
    let frame = model
        .arena
        .frame_mut(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
    match &mut frame.kind_state {
        KindState::ScrollingMessage(smf) => {
            op(smf, viewport_rows);
            Ok(())
        }
        _ => Err(mlua::Error::runtime("not a ScrollingMessageFrame")),
    }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;

    // The justify quartet, on both classes ([`super::install_justify`]).
    super::install_justify(lua, &m, "ScrollingMessageFrame")?;
    crate::script::font::install_frame_indented_wrap(lua, &m, false)?;

    // GetCurrentLine (`0x973750`): the newest line's ring slot, -1 with none.
    m.set(
        "GetCurrentLine",
        lua.create_function(|lua, this: Table| with_smf(lua, &this, |s| s.head as f64))?,
    )?;
    // GetCurrentScroll (`0x9736f0`): the lines scrolled back from the newest, 0 with none.
    m.set(
        "GetCurrentScroll",
        lua.create_function(|lua, this: Table| {
            with_smf(lua, &this, |s| {
                if s.lines.is_empty() || s.head < 0 {
                    0.0
                } else {
                    s.scroll_offset as f64
                }
            })
        })?,
    )?;
    // GetNumLinesDisplayed (`0x9736a0`): how many messages the view shows.
    m.set(
        "GetNumLinesDisplayed",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let model = crate::script::model_mut_of(lua);
            let rows = UiScript::message_viewport_rows(&model, h);
            Ok(match model.arena.frame(h).map(|f| &f.kind_state) {
                Some(KindState::ScrollingMessage(s)) => s.displayed_count(rows) as f64,
                _ => return Err(mlua::Error::runtime("not a ScrollingMessageFrame")),
            })
        })?,
    )?;
    // SetInsertMode("TOP" or "BOTTOM") (`0x973b10`), case-insensitive, anything else the named
    // Usage; GetInsertMode (`0x973bd0`) answers the name.
    m.set(
        "SetInsertMode",
        lua.create_function(|lua, (this, mode): (Table, Value)| {
            let mode = match &mode {
                Value::String(s) if s.as_bytes().eq_ignore_ascii_case(b"TOP") => InsertMode::Top,
                Value::String(s) if s.as_bytes().eq_ignore_ascii_case(b"BOTTOM") => {
                    InsertMode::Bottom
                }
                _ => {
                    let who: Option<String> =
                        this.get::<mlua::Function>("GetName")?.call(this.clone())?;
                    return Err(mlua::Error::runtime(format!(
                        "Usage: {}:SetInsertMode(\"TOP\" or \"BOTTOM\")",
                        who.as_deref()
                            .unwrap_or(crate::script::object::anchor_args::UNNAMED)
                    )));
                }
            };
            with_smf(lua, &this, |s| {
                if s.insert_mode != mode {
                    s.insert_mode = mode;
                    s.lines_gen = s.lines_gen.wrapping_add(1);
                }
            })
        })?,
    )?;
    m.set(
        "GetInsertMode",
        lua.create_function(|lua, this: Table| {
            with_smf(lua, &this, |s| match s.insert_mode {
                InsertMode::Top => "TOP",
                InsertMode::Bottom => "BOTTOM",
            })
        })?,
    )?;

    // AddMessage(text [, r, g, b,] id, backFill, accessID, extraData): white without rgb; the state
    // quantizes the colour and makes the line opaque. The rgb test is three `lua_isnumber` checks;
    // the id is stack index 6 when they pass and index 3, `r`'s, when they fail, which makes
    // `AddMessage(text, id)` work and gives `AddMessage(text, nil, nil, nil, nil, 5)` id 0. A
    // missing id is 0, which `UpdateColorByID` never matches. `backFill` is stack index 7 or 4 and
    // counts only as a boolean; the access id and extra data are indices 8 and 9 or 5 and 6, each
    // `lua_isnumber`-gated and truncated (`0x972f20`). The text gate is the plain class's
    // ([`super::message_text`]).
    m.set(
        "AddMessage",
        lua.create_function(
            |lua,
             (this, text, r, g, b, id, back_fill, access, extra): (
                Table,
                Value,
                Value,
                Value,
                Value,
                Value,
                Value,
                Value,
                Value,
            )| {
                let Some(text) = super::message_text(lua, &text) else {
                    return Ok(());
                };
                // The line's font string takes it through the grammar pass.
                let text = crate::language::process_owned(text);
                let has_rgb = is_number(&r) && is_number(&g) && is_number(&b);
                // Without rgb every slot after the text moves down three: the type id, `backFill`,
                // the access id and the extra data sit at 3 to 6 (`0x9730ac`).
                let (id, back_fill, access, extra) = if has_rgb {
                    (&id, &back_fill, &access, &extra)
                } else {
                    (&r, &g, &b, &id)
                };
                // The type id, the access id and the extra data are each `is-number`-gated, then
                // `_ftol2` (`0x97301b`, `0x97305b`, `0x97307d`; `0x9730d2`, `0x973112`,
                // `0x973138` without rgb): truncation, 0x80000000 past the i32 range, 0 when the
                // test fails.
                let tag = |v: &Value| -> mlua::Result<i32> {
                    Ok(crate::script::binding_abi::number_of(lua, v)?
                        .map_or(0, crate::script::binding_abi::ftol))
                };
                // The chat-type index (`ChatFrame.lua` passes `info.id`), kept as its dword.
                let id = tag(id)? as u32;
                // The combat log's refilter passes it (`COMBATLOG:AddMessage`).
                let back_fill = matches!(back_fill, Value::Boolean(true));
                let tags = LineTags {
                    id,
                    access_id: tag(access)?,
                    extra: tag(extra)?,
                };
                let (r, g, b) = if has_rgb {
                    (
                        colour_channel(lua, &r),
                        colour_channel(lua, &g),
                        colour_channel(lua, &b),
                    )
                } else {
                    (1.0, 1.0, 1.0)
                };
                with_smf(lua, &this, |smf| {
                    if back_fill {
                        smf.add_back_fill(text, r, g, b, tags);
                    } else {
                        smf.add_tagged(text, r, g, b, tags);
                    }
                })
            },
        )?,
    )?;

    // UpdateColorByID(id, r, g, b) recolours the lines printed under `id`; stock
    // `ChatFrame_OnEvent` calls it on `UPDATE_CHAT_COLOR`. All four must pass `is-number`, else
    // nothing changes (`0x9735c1`-`0x9735f8`); the id is `_ftol2` (`0x973604`), kept as its dword.
    m.set(
        "UpdateColorByID",
        lua.create_function(
            |lua, (this, id, r, g, b): (Table, Value, Value, Value, Value)| {
                use crate::script::binding_abi::number_of;
                let Some(id) = number_of(lua, id)? else {
                    return Ok(());
                };
                for v in [&r, &g, &b] {
                    if number_of(lua, v)?.is_none() {
                        return Ok(());
                    }
                }
                let id = crate::script::binding_abi::ftol(id) as u32;
                let (r, g, b) = (
                    colour_channel(lua, &r),
                    colour_channel(lua, &g),
                    colour_channel(lua, &b),
                );
                with_smf(lua, &this, |smf| {
                    smf.update_color_by_id(id, r, g, b);
                })
            },
        )?,
    )?;

    m.set(
        "Clear",
        lua.create_function(|lua, this: Table| {
            with_smf(lua, &this, ScrollingMessageState::clear)?;
            super::free_line_strings(lua, frame_handle_of(lua, &this)?);
            Ok(())
        })?,
    )?;
    m.set(
        "ScrollUp",
        lua.create_function(|lua, this: Table| {
            scroll(lua, &this, ScrollingMessageState::scroll_up)
        })?,
    )?;
    m.set(
        "ScrollDown",
        lua.create_function(|lua, this: Table| {
            scroll(lua, &this, ScrollingMessageState::scroll_down)
        })?,
    )?;
    m.set(
        "ScrollToTop",
        lua.create_function(|lua, this: Table| {
            scroll(lua, &this, ScrollingMessageState::scroll_to_top)
        })?,
    )?;
    m.set(
        "ScrollToBottom",
        lua.create_function(|lua, this: Table| {
            scroll(lua, &this, ScrollingMessageState::scroll_to_bottom)
        })?,
    )?;
    // SetScrollOffset(offset) (`0x973470`): a non-number is ignored; a number goes through
    // `_ftol2` (`0x9734b5`).
    m.set(
        "SetScrollOffset",
        lua.create_function(|lua, (this, offset): (Table, Value)| {
            let Some(offset) = lua.coerce_number(offset)? else {
                return Ok(());
            };
            let offset = crate::script::binding_abi::ftol(offset);
            scroll(lua, &this, |smf, rows| smf.set_scroll_offset(offset, rows))
        })?,
    )?;
    m.set(
        "PageUp",
        lua.create_function(|lua, this: Table| scroll(lua, &this, ScrollingMessageState::page_up))?,
    )?;
    m.set(
        "PageDown",
        lua.create_function(|lua, this: Table| {
            scroll(lua, &this, ScrollingMessageState::page_down)
        })?,
    )?;
    m.set(
        "AtTop",
        lua.create_function(|lua, this: Table| {
            with_smf(lua, &this, |smf| {
                crate::script::binding_abi::flag(smf.at_top())
            })
        })?,
    )?;
    m.set(
        "AtBottom",
        lua.create_function(|lua, this: Table| {
            let h = frame_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            match model.arena.frame(h).map(|f| &f.kind_state) {
                Some(KindState::ScrollingMessage(smf)) => {
                    Ok(crate::script::binding_abi::flag(smf.at_bottom()))
                }
                _ => Err(mlua::Error::runtime("not a ScrollingMessageFrame")),
            }
        })?,
    )?;

    // SetMaxLines wipes the ring.
    m.set(
        "SetMaxLines",
        lua.create_function(|lua, (this, n): (Table, NumArg)| {
            // `is-number` and `_ftol2` (`0x973835`) above 0, else the usage error (`0x97384c`).
            let n = crate::script::editbox::positive_lines(lua, &this, n, "SetMaxLines(maxLines)")?;
            with_smf(lua, &this, |smf| smf.set_max_lines(n as usize))?;
            super::free_line_strings(lua, frame_handle_of(lua, &this)?);
            Ok(())
        })?,
    )?;
    m.set(
        "GetMaxLines",
        lua.create_function(|lua, this: Table| with_smf(lua, &this, |smf| smf.max_lines as i64))?,
    )?;
    // GetNumMessages([accessID]) (`0x973640`): the id through `lua_tointeger`, so nil is 0 and
    // counts every line (`0x969300`).
    m.set(
        "GetNumMessages",
        lua.create_function(|lua, (this, access): (Table, Value)| {
            let access = tointeger(lua, access);
            with_smf(lua, &this, |smf| smf.count_access(access) as i64)
        })?,
    )?;
    // GetMessageInfo(index[, accessID]) (`0x973150`): a non-number index raises the usage; the
    // index truncates and counts from the oldest line, only the id's lines for a non-zero id
    // (`0x969670`). A missing line raises, naming the index less one as the reference formats it
    // (`0x973210`). Answers the text, the access id, the type id and the extra data.
    m.set(
        "GetMessageInfo",
        lua.create_function(|lua, (this, index, access): (Table, Value, Value)| {
            let h = frame_handle_of(lua, &this)?;
            let index = match is_number(&index).then(|| lua.coerce_number(index)) {
                Some(Ok(Some(n))) => crate::script::binding_abi::chop(n),
                _ => {
                    return Err(mlua::Error::runtime(format!(
                        "Usage: {}:GetMessageInfo(index[, accessID])",
                        crate::script::tooltip::display_name(lua, h)
                    )))
                }
            };
            let access = tointeger(lua, access);
            let found = with_smf(lua, &this, |smf| {
                smf.line_by_access(index.wrapping_sub(1), access)
                    .map(|l| (l.text.clone(), l.access_id, l.id, l.extra))
            })?;
            let Some((text, access_id, id, extra)) = found else {
                return Err(mlua::Error::runtime(format!(
                    "{}:GetMessageInfo - A line with accessID {access} and index {} does not exist.",
                    crate::script::tooltip::display_name(lua, h),
                    index.wrapping_sub(1)
                )));
            };
            Ok((text, f64::from(access_id), f64::from(id), f64::from(extra)))
        })?,
    )?;
    // RemoveMessagesByAccessID(accessID) (`0x973270`): a non-number raises the usage; otherwise
    // every line holding the id goes (`0x96a510`).
    m.set(
        "RemoveMessagesByAccessID",
        lua.create_function(|lua, (this, access): (Table, Value)| {
            if !is_number(&access) {
                let h = frame_handle_of(lua, &this)?;
                return Err(mlua::Error::runtime(format!(
                    "Usage: {}:RemoveMessagesByAccessID(accessID)",
                    crate::script::tooltip::display_name(lua, h)
                )));
            }
            let access = tointeger(lua, access);
            with_smf(lua, &this, |smf| smf.remove_access(access))
        })?,
    )?;

    // SetFading([on]): the boolean argument (`0x815500`, an absent one on, `0x9745a0`).
    m.set(
        "SetFading",
        lua.create_function(|lua, (this, args): (Table, mlua::MultiValue)| {
            let on = crate::script::binding_abi::bool_or_default(args.front(), true);
            with_smf(lua, &this, |smf| smf.fading_enabled = on)
        })?,
    )?;
    // 1 or nil, the 1.12 predicate shape.
    m.set(
        "GetFading",
        lua.create_function(|lua, this: Table| {
            with_smf(lua, &this, |smf| {
                crate::script::binding_abi::flag(smf.fading_enabled)
            })
        })?,
    )?;
    // SetHyperlinksEnabled([enable]) (`0x973c40`): the flag through `Lua_GetBoolOrDefault`,
    // default on; GetHyperlinksEnabled (`0x973ca0`) answers 1 or nil.
    m.set(
        "SetHyperlinksEnabled",
        lua.create_function(|lua, (this, rest): (Table, mlua::MultiValue)| {
            let on = crate::script::binding_abi::bool_or_default(rest.front(), true);
            with_smf(lua, &this, |smf| smf.hyperlinks_enabled = on)
        })?,
    )?;
    m.set(
        "GetHyperlinksEnabled",
        lua.create_function(|lua, this: Table| {
            with_smf(lua, &this, |smf| {
                crate::script::binding_abi::flag(smf.hyperlinks_enabled)
            })
        })?,
    )?;
    // XML's `displayDuration` is the Lua `TimeVisible`.
    m.set(
        "SetTimeVisible",
        lua.create_function(|lua, (this, s): (Table, f32)| {
            with_smf(lua, &this, |smf| smf.time_visible = s.max(0.0))
        })?,
    )?;
    m.set(
        "GetTimeVisible",
        lua.create_function(|lua, this: Table| with_smf(lua, &this, |smf| smf.time_visible))?,
    )?;
    m.set(
        "SetFadeDuration",
        lua.create_function(|lua, (this, s): (Table, f32)| {
            with_smf(lua, &this, |smf| smf.fade_duration = s.max(0.0))
        })?,
    )?;
    m.set(
        "GetFadeDuration",
        lua.create_function(|lua, this: Table| with_smf(lua, &this, |smf| smf.fade_duration))?,
    )?;

    // ── the shared font block ───────────────────────────────────────────────────────────────
    // The ten font verbs are on this class's own table (`GetShadowColor`), as on FontString, Font,
    // EditBox, MessageFrame and SimpleHTML; Button's has none.
    let resolve: crate::script::font_block::ResolveRegion = |lua, this| {
        let h = frame_handle_of(lua, this)?;
        super::ensure_font_region(lua, h)
            .ok_or_else(|| mlua::Error::runtime("not a ScrollingMessageFrame"))
    };
    crate::script::font_block::install(lua, &m, resolve, "ScrollingMessageFrame", None)?;
    crate::script::font_block::install_spacing(lua, &m, resolve, None)?;

    lua.set_named_registry_value(REG_SCROLLINGMESSAGEFRAME_METHODS, m)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::UiScript;
    use crate::widget::ScrollingMessageState;

    fn white(text: &str) -> (String, f32, f32, f32) {
        (text.to_string(), 1.0, 1.0, 1.0)
    }

    #[test]
    fn ring_drops_oldest_past_max_lines() {
        let mut s = ScrollingMessageState {
            max_lines: 3,
            ..Default::default()
        };
        for n in 0..5 {
            let (t, r, g, b) = white(&format!("line {n}"));
            s.add(t, r, g, b);
        }
        assert_eq!(s.lines.len(), 3);
        let texts: Vec<&str> = s.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["line 2", "line 3", "line 4"]);
    }

    #[test]
    fn set_max_lines_is_destructive() {
        let mut s = ScrollingMessageState::default();
        for n in 0..4 {
            s.add(format!("m{n}"), 1.0, 1.0, 1.0);
        }
        assert_eq!(s.lines.len(), 4);
        s.set_max_lines(128);
        assert!(s.lines.is_empty(), "SetMaxLines wipes the ring");
        assert_eq!(s.max_lines, 128);
        assert!(s.at_bottom());
    }

    #[test]
    fn color_is_quantized_round_half_up() {
        let mut s = ScrollingMessageState::default();
        // trunc(0.5 * 255 + 0.5) = 128; 1.0 is 255, and past 1.0 clamps.
        s.add("q".into(), 0.5, 1.0, 2.0);
        assert_eq!(s.lines[0].color, [128, 255, 255]);
        // EMOTE's FF8040 survives the byte round trip.
        s.add("e".into(), 1.0, 128.0 / 255.0, 64.0 / 255.0);
        assert_eq!(s.lines[1].color, [255, 128, 64]);
    }

    #[test]
    fn fade_holds_then_ramps_then_retires() {
        let mut s = ScrollingMessageState {
            time_visible: 1.0,
            fade_duration: 2.0,
            ..Default::default()
        };
        s.add("x".into(), 1.0, 1.0, 1.0);
        // Phase 1: full alpha while timeVisible remains.
        s.tick(0.5);
        assert_eq!(s.lines[0].alpha, 1.0);
        // 0.5 more spends timeVisible; the ticks after ramp over fadeDuration.
        s.tick(0.5);
        assert_eq!(s.lines[0].alpha, 1.0, "phase 1 just expired, ramp not yet");
        s.tick(1.0); // fade_left 2.0 → 1.0 → alpha = trunc(1.0/2.0*255)/255 = 127/255
        assert!((s.lines[0].alpha - 127.0 / 255.0).abs() < 1e-6);
        s.tick(1.0); // fade_left → 0 → retired
        assert_eq!(s.lines[0].alpha, 0.0);
    }

    #[test]
    fn fade_duration_zero_vanishes_instantly() {
        let mut s = ScrollingMessageState {
            time_visible: 0.5,
            fade_duration: 0.0,
            ..Default::default()
        };
        s.add("x".into(), 1.0, 1.0, 1.0);
        s.tick(0.6); // spends timeVisible, still full this tick
        assert_eq!(s.lines[0].alpha, 1.0);
        s.tick(0.1); // past phase 1 with no ramp: straight to 0
        assert_eq!(s.lines[0].alpha, 0.0);
    }

    /// With a one-row viewport the scroll re-arms one line; the lines either side show the freeze.
    #[test]
    fn scrolled_up_freezes_the_fade() {
        let mut s = ScrollingMessageState {
            max_lines: 8,
            time_visible: 0.0, // straight into phase 2
            fade_duration: 4.0,
            ..Default::default()
        };
        for n in 0..3 {
            s.add(format!("l{n}"), 1.0, 1.0, 1.0);
        }
        s.tick(2.0); // half-way down the ramp: trunc(2.0/4.0*255) = 127
        let half = 127.0 / 255.0;
        assert_eq!(s.lines[0].alpha, half);
        // Scrolled up, ticks stop; the scroll re-arms only l1, the line now in view.
        s.scroll_up(1);
        assert!(!s.at_bottom());
        assert_eq!(s.lines[1].alpha, 1.0, "the displayed line was re-armed");
        s.tick(2.0);
        assert_eq!(s.lines[0].alpha, half, "frozen while scrolled up");
        assert_eq!(s.lines[2].alpha, half);
        assert_eq!(s.lines[1].alpha, 1.0);
        // Back at the bottom, the fade resumes.
        s.scroll_to_bottom(1);
        s.tick(2.0);
        assert!(s.lines[2].alpha < 1.0);
    }

    /// Every scroll call re-arms the displayed lines, even one that moves no cursor, as clicking
    /// the arrows on a chat already at the bottom does.
    /// `SetScrollOffset` counts back from the newest line modulo the line count (`0x96a970`): the
    /// cursor slot is `(count - offset + head) % count` with a C remainder, slot 0 for one not
    /// above 0, and the scroll read back is `(count - cursor + head) % count` (`0x9690c0`).
    #[test]
    fn set_scroll_offset_wraps_modulo_the_line_count() {
        let mut s = ScrollingMessageState {
            max_lines: 8,
            ..Default::default()
        };
        s.set_scroll_offset(3, 4);
        assert_eq!(s.scroll_offset, 0, "an empty frame ignores it");
        for n in 0..5 {
            s.add(format!("l{n}"), 1.0, 1.0, 1.0);
        }
        // Five lines in slots 0..4, head 4.
        for (offset, scroll) in [
            (0, 0),
            (2, 2),
            (4, 4),
            (5, 0),
            (7, 2),
            (12, 4),
            (99, 4),
            (-1, 4),
            (-2, 3),
            (-6, 4),
            (i32::MAX, 4),
            (i32::MIN, 4),
        ] {
            s.set_scroll_offset(offset, 4);
            assert_eq!(s.scroll_offset, scroll, "offset {offset}");
        }
        // A full ring that has wrapped: eight lines, head at slot 3 (the oldest in slot 4).
        for n in 5..12 {
            s.add(format!("l{n}"), 1.0, 1.0, 1.0);
        }
        assert_eq!((s.lines.len(), s.head), (8, 3));
        for (offset, scroll) in [
            (1, 1),
            (7, 7),
            (8, 0),
            (11, 3),
            (12, 3),
            (-1, 7),
            (-4, 4),
            (-5, 3),
        ] {
            s.set_scroll_offset(offset, 4);
            assert_eq!(s.scroll_offset, scroll, "full ring, offset {offset}");
        }
    }

    /// A line back-filled into an empty frame takes slot 0 as the newest (`0x96aa38`), so the
    /// frame scrolls as a filled one: three back-filled lines, offset 1 is scroll 1 (slot 2), and a
    /// line added at the bottom then steps the head to 1.
    #[test]
    fn back_fill_into_an_empty_frame_sets_the_head_to_slot_0() {
        let mut s = ScrollingMessageState {
            max_lines: 8,
            ..Default::default()
        };
        for n in 0..3 {
            s.add_back_fill(format!("b{n}"), 1.0, 1.0, 1.0, Default::default());
        }
        assert_eq!(s.head, 0);
        s.set_scroll_offset(1, 4);
        assert_eq!(s.scroll_offset, 1);
        s.set_scroll_offset(2, 4);
        assert_eq!(s.scroll_offset, 2);
        s.set_scroll_offset(4, 4);
        assert_eq!(s.scroll_offset, 0, "a remainder below 1 is slot 0");
        s.set_scroll_offset(0, 4);
        s.add("l".into(), 1.0, 1.0, 1.0);
        assert_eq!((s.lines.len(), s.head), (4, 1));
    }

    /// The binding casts with `_ftol2` (`0x9734b5`): truncation, and 0x8000_0000 past the i32
    /// range, where a 64-bit cast saturated; a non-number leaves the view.
    #[test]
    fn set_scroll_offset_takes_ftol() {
        let s = crate::script::UiScript::new().unwrap();
        s.run(
            r#"
            local f = CreateFrame("ScrollingMessageFrame")
            f:SetMaxLines(8)
            for i = 1, 5 do f:AddMessage("l" .. i) end
            local function at(v) f:SetScrollOffset(v) return f:GetCurrentScroll() end
            assert(at(2.9) == 2, "truncates")
            assert(at("3") == 3, "a numeric string is a number")
            assert(at({}) == 3, "a non-number is ignored")
            assert(at(-1.5) == 4, "-1 counts from the oldest")
            assert(at(2 ^ 31) == 4, "past i32 is 0x80000000")
            assert(at(0 / 0) == 4, "NaN is 0x80000000")
            assert(at(2 ^ 32 + 2) == 4, "not the low dword of a 64-bit cast")
            assert(at(7) == 2, "wraps modulo the count")
            "#,
        )
        .unwrap();
    }

    #[test]
    fn any_scroll_brings_faded_lines_back() {
        let armed = |op: fn(&mut ScrollingMessageState, usize)| {
            let mut s = ScrollingMessageState {
                max_lines: 8,
                time_visible: 1.0,
                fade_duration: 1.0,
                ..Default::default()
            };
            for n in 0..3 {
                s.add(format!("l{n}"), 1.0, 1.0, 1.0);
            }
            s.tick(1.5); // spend phase 1
            s.tick(1.5); // spend phase 2: all gone
            assert!(s.lines.iter().all(|l| l.alpha == 0.0), "faded out first");
            op(&mut s, 8);
            s
        };
        for (name, op) in [
            (
                "ScrollUp",
                ScrollingMessageState::scroll_up as fn(&mut _, usize),
            ),
            ("ScrollDown", ScrollingMessageState::scroll_down),
            ("ScrollToTop", ScrollingMessageState::scroll_to_top),
            ("ScrollToBottom", ScrollingMessageState::scroll_to_bottom),
            ("PageUp", ScrollingMessageState::page_up),
            ("PageDown", ScrollingMessageState::page_down),
        ] {
            let s = armed(op);
            // The re-armed set is what the op left in view, not the whole ring.
            let shown = s.displayed_range(8);
            assert!(!shown.is_empty(), "{name} displayed nothing");
            for i in shown {
                let line = &s.lines[i];
                assert_eq!(line.alpha, 1.0, "{name} left line {i} invisible");
                assert_eq!(line.time_left, 1.0, "{name} left line {i} un-armed");
                assert_eq!(line.fade_left, 1.0, "{name} left line {i} un-armed");
            }
        }
    }

    /// The fade re-arm walks the lines on display, not the ring.
    #[test]
    fn the_re_arm_reaches_only_the_displayed_lines() {
        let mut s = ScrollingMessageState {
            max_lines: 8,
            time_visible: 1.0,
            fade_duration: 1.0,
            ..Default::default()
        };
        for n in 0..3 {
            s.add(format!("l{n}"), 1.0, 1.0, 1.0);
        }
        s.tick(1.5);
        s.tick(1.5);
        s.scroll_down(1); // a no-op scroll at the bottom, one row of viewport
        assert_eq!(s.lines[2].alpha, 1.0, "the one displayed line came back");
        assert_eq!(s.lines[1].alpha, 0.0, "off-screen lines are untouched");
        assert_eq!(s.lines[0].alpha, 0.0);
    }

    #[test]
    fn scroll_clamps_at_both_ends() {
        let mut s = ScrollingMessageState {
            max_lines: 8,
            ..Default::default()
        };
        for n in 0..3 {
            s.add(format!("l{n}"), 1.0, 1.0, 1.0);
        }
        assert!(s.at_bottom());
        s.scroll_down(8); // already at the bottom: no move
        assert!(s.at_bottom());
        // 3 lines → max_scroll = 2; scroll past it clamps.
        for _ in 0..10 {
            s.scroll_up(8);
        }
        assert!(s.at_top());
        assert_eq!(s.scroll_offset, 2);
        s.scroll_to_bottom(8);
        assert!(s.at_bottom());
    }

    #[test]
    fn scrolled_view_stays_anchored_as_the_ring_grows() {
        let mut s = ScrollingMessageState {
            max_lines: 8,
            ..Default::default()
        };
        for n in 0..4 {
            s.add(format!("l{n}"), 1.0, 1.0, 1.0);
        }
        s.scroll_up(8); // viewing one line back (bottom row = l2)
        let off = s.scroll_offset;
        s.add("l4".into(), 1.0, 1.0, 1.0);
        assert_eq!(
            s.scroll_offset,
            off + 1,
            "offset tracks so the same lines stay in view"
        );
    }

    #[test]
    fn displayed_count_and_paging_respect_wrapped_rows() {
        let mut s = ScrollingMessageState {
            max_lines: 8,
            ..Default::default()
        };
        for n in 0..3 {
            s.add(format!("l{n}"), 1.0, 1.0, 1.0);
        }
        s.lines[1].rows = 3;
        // 4 rows: the newest (1) and the middle (3) fill it; a partly fitting message counts.
        assert_eq!(s.displayed_count(4), 2);
        assert_eq!(s.displayed_count(3), 2, "partial middle line still counts");
        assert_eq!(s.displayed_count(1), 1);
        // A page is displayed − 1, one message of overlap, never 0.
        s.page_up(4);
        assert_eq!(s.scroll_offset, 1);
        s.page_up(1); // displayed 1 → page clamps to 1 message
        assert_eq!(s.scroll_offset, 2);
        s.page_down(4);
        assert_eq!(s.scroll_offset, 1);
        s.page_down(4);
        assert!(s.at_bottom());
    }

    #[test]
    fn emit_stacks_wrapped_rows_and_clips_partial_top() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run(
            "local f = CreateFrame('ScrollingMessageFrame', 'CF')\n\
             f:SetPoint('BOTTOMLEFT', 32, 90)\n\
             f:SetWidth(430)\n\
             f:SetHeight(34)",
        )
        .unwrap();
        s.run("CF:AddMessage('old', 1, 1, 1)").unwrap();
        s.run("CF:AddMessage('wrapped', 1, 1, 1)").unwrap();
        s.run("CF:AddMessage('new', 1, 1, 1)").unwrap();
        s.resolve();
        let reqs = s.message_lines_needing_measure();
        assert_eq!(reqs.len(), 3);
        assert!(reqs.iter().all(|r| (r.wrap_width - 430.0).abs() < 0.5));
        let answers: Vec<(u32, u32, u16, u64)> = reqs
            .iter()
            .map(|r| (r.frame, r.index, if r.index == 1 { 2 } else { 1 }, r.key))
            .collect();
        s.set_message_line_rows(&answers);
        assert!(
            s.message_lines_needing_measure().is_empty(),
            "answered keys satisfy the cache"
        );
        // Default font, pitch 14. Frame [90, 124): 'new' is [90, 104), 'wrapped' [104, 132)
        // overflows and draws clipped, and 'old' would start at 132, outside, so does not draw.
        let quads = s.extract();
        let texts: Vec<(String, f32, f32)> = quads
            .iter()
            .filter_map(|q| match (&q.content, q.rect) {
                (crate::script::QuadContent::Text { text: Some(t), .. }, Some(r)) => {
                    Some((t.clone(), r.bottom, r.top))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            texts.len(),
            2,
            "partial top line draws, off-top line doesn't"
        );
        assert_eq!(texts[0].0, "new");
        assert!((texts[0].1 - 90.0).abs() < 0.01 && (texts[0].2 - 104.0).abs() < 0.01);
        assert_eq!(texts[1].0, "wrapped");
        assert!((texts[1].1 - 104.0).abs() < 0.01 && (texts[1].2 - 132.0).abs() < 0.01);
        let clip = quads
            .iter()
            .find_map(|q| match &q.content {
                crate::script::QuadContent::Text { text: Some(t), .. } if t == "wrapped" => q.clip,
                _ => None,
            })
            .expect("wrapped line carries a clip");
        assert!((clip.top - 124.0).abs() < 0.01 && (clip.bottom - 90.0).abs() < 0.01);
    }

    /// The lines draw at the frame's ARTWORK layer: a BACKGROUND texture, such as the chat
    /// window's hover box, behind them, an OVERLAY one in front.
    #[test]
    fn ring_lines_draw_above_the_frames_background_and_below_its_overlay() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run(
            "local f = CreateFrame('ScrollingMessageFrame', 'CF')\n\
             f:SetPoint('BOTTOMLEFT', 32, 90)\n\
             f:SetWidth(430)\n\
             f:SetHeight(60)\n\
             local bg = f:CreateTexture('CFBg', 'BACKGROUND')\n\
             bg:SetTexture('Interface\\\\Bg')\n\
             bg:SetAllPoints(f)\n\
             local over = f:CreateTexture('CFOver', 'OVERLAY')\n\
             over:SetTexture('Interface\\\\Over')\n\
             over:SetAllPoints(f)\n\
             f:AddMessage('hello', 1, 1, 1)",
        )
        .unwrap();
        s.resolve();
        let quads = s.extract();
        let z_of = |path: &str| {
            quads
                .iter()
                .find_map(|q| match &q.content {
                    crate::script::QuadContent::Texture { path: Some(p), .. } if p == path => {
                        Some(q.z)
                    }
                    _ => None,
                })
                .expect("texture drew")
        };
        let line_z = quads
            .iter()
            .find_map(|q| match &q.content {
                crate::script::QuadContent::Text { text: Some(t), .. } if t == "hello" => Some(q.z),
                _ => None,
            })
            .expect("the ring line drew");
        let slot_z = quads
            .iter()
            .find(|q| matches!(q.content, crate::script::QuadContent::Frame))
            .map(|q| q.z)
            .expect("the frame slot drew");
        let (bg_z, over_z) = (z_of("Interface\\Bg"), z_of("Interface\\Over"));
        assert!(slot_z < bg_z, "the frame's own slot still leads");
        assert!(
            bg_z < line_z,
            "a BACKGROUND texture draws behind the messages"
        );
        assert!(line_z < over_z, "an OVERLAY texture draws in front of them");
    }

    #[test]
    fn width_change_invalidates_row_measures() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run(
            "local f = CreateFrame('ScrollingMessageFrame', 'CF')\n\
             f:SetPoint('BOTTOMLEFT', 0, 0)\n\
             f:SetWidth(430)\n\
             f:SetHeight(120)",
        )
        .unwrap();
        s.run("CF:AddMessage('x', 1, 1, 1)").unwrap();
        s.resolve();
        let reqs = s.message_lines_needing_measure();
        assert_eq!(reqs.len(), 1);
        let answers: Vec<(u32, u32, u16, u64)> =
            reqs.iter().map(|r| (r.frame, r.index, 1, r.key)).collect();
        s.set_message_line_rows(&answers);
        assert!(s.message_lines_needing_measure().is_empty());
        s.run("CF:SetWidth(300)").unwrap();
        s.resolve();
        assert_eq!(
            s.message_lines_needing_measure().len(),
            1,
            "a width change re-requests the row count"
        );
    }

    #[test]
    fn faded_line_holds_its_rows_without_drawing() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run(
            "local f = CreateFrame('ScrollingMessageFrame', 'CF')\n\
             f:SetPoint('BOTTOMLEFT', 0, 0)\n\
             f:SetWidth(430)\n\
             f:SetHeight(120)\n\
             f:SetTimeVisible(0)\n\
             f:SetFadeDuration(0)",
        )
        .unwrap();
        s.run("CF:AddMessage('doomed', 1, 1, 1)").unwrap();
        // Two ticks retire 'doomed' (phase 1, then the snap with no ramp); then fresh lines land.
        s.tick(0.1);
        s.tick(0.1);
        s.run("CF:SetTimeVisible(120)").unwrap();
        s.run("CF:AddMessage('a', 1, 1, 1)").unwrap();
        s.run("CF:AddMessage('b', 1, 1, 1)").unwrap();
        s.resolve();
        let quads = s.extract();
        let texts: Vec<(String, f32)> = quads
            .iter()
            .filter_map(|q| match (&q.content, q.rect) {
                (crate::script::QuadContent::Text { text: Some(t), .. }, Some(r)) => {
                    Some((t.clone(), r.bottom))
                }
                _ => None,
            })
            .collect();
        // 'doomed' draws nothing but keeps its band at the top; the live lines hold the bottom two.
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0].0, "b");
        assert!((texts[0].1 - 0.0).abs() < 0.01);
        assert_eq!(texts[1].0, "a");
        assert!((texts[1].1 - 14.0).abs() < 0.01);
    }

    #[test]
    fn hyperlink_span_release_fires_on_hyperlink_click() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run(
            "local f = CreateFrame('ScrollingMessageFrame', 'CF')\n\
             f:SetPoint('BOTTOMLEFT', 0, 0)\n\
             f:SetWidth(430)\n\
             f:SetHeight(120)\n\
             f:SetScript('OnHyperlinkClick', function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9)\n\
                 local link, text, button = arg1, arg2, arg3\n\
                 CLICKED = link .. '#' .. text .. '#' .. button\n\
             end)",
        )
        .unwrap();
        s.run("CF:AddMessage('x', 1, 1, 1)").unwrap();
        s.resolve();
        let fh = s
            .extract()
            .iter()
            .find_map(|q| match (&q.content, q.target) {
                (
                    crate::script::QuadContent::Text { text: Some(t), .. },
                    crate::order::ZTarget::Frame(fh),
                ) if t == "x" => Some(fh),
                _ => None,
            })
            .expect("the ring line extracts");
        // The app feeds a span (a y-up rect) over [10..60]x[20..34]; a release inside fires the
        // handler with (link, markup, button), one outside does not.
        s.set_link_spans(vec![(
            fh,
            crate::layout::Rect::new(20.0, 10.0, 34.0, 60.0),
            "item:7073".to_string(),
            "|Hitem:7073|h[Broken Fang]|h".to_string(),
        )]);
        s.mouse_button(30.0, 25.0, "LeftButton", true);
        s.mouse_button(30.0, 25.0, "LeftButton", false);
        assert_eq!(
            s.eval::<String>("return CLICKED or ''").unwrap(),
            "item:7073#|Hitem:7073|h[Broken Fang]|h#LeftButton"
        );
        // Outside the span: no new fire.
        s.run("CLICKED = nil").unwrap();
        s.mouse_button(200.0, 100.0, "LeftButton", true);
        s.mouse_button(200.0, 100.0, "LeftButton", false);
        assert_eq!(
            s.eval::<String>("return CLICKED or 'none'").unwrap(),
            "none"
        );
        // Links off (`FCF_SetUninteractable`): the span takes no click; back on, it does.
        assert_eq!(
            s.eval::<i64>("return CF:GetHyperlinksEnabled()").unwrap(),
            1
        );
        s.run("CF:SetHyperlinksEnabled(false)").unwrap();
        assert!(s
            .eval::<bool>("return CF:GetHyperlinksEnabled() == nil")
            .unwrap());
        s.mouse_button(30.0, 25.0, "LeftButton", true);
        s.mouse_button(30.0, 25.0, "LeftButton", false);
        assert_eq!(
            s.eval::<String>("return CLICKED or 'none'").unwrap(),
            "none"
        );
        s.run("CF:SetHyperlinksEnabled(true)").unwrap();
        s.mouse_button(30.0, 25.0, "LeftButton", true);
        s.mouse_button(30.0, 25.0, "LeftButton", false);
        assert_ne!(
            s.eval::<String>("return CLICKED or 'none'").unwrap(),
            "none"
        );
    }

    #[test]
    fn add_chat_message_targets_the_named_scroll_frame() {
        let mut s = UiScript::new().unwrap();
        s.run("CreateFrame('ScrollingMessageFrame', 'ChatTest')")
            .unwrap();
        assert!(s.add_chat_message("ChatTest", "hello", 1.0, 1.0, 1.0));
        assert_eq!(
            s.eval::<i64>("return ChatTest:GetNumMessages()").unwrap(),
            1
        );
        // A missing frame or a non-message frame is a no-op.
        assert!(!s.add_chat_message("Nope", "x", 1.0, 1.0, 1.0));
        s.run("CreateFrame('Frame', 'PlainFrame')").unwrap();
        assert!(!s.add_chat_message("PlainFrame", "x", 1.0, 1.0, 1.0));
    }

    /// The id is stack index 6 with rgb and index 3 without, so `AceConsole-2.0`'s
    /// `AddMessage(text, nil, nil, nil, nil, 5)` stores 0.
    #[test]
    fn the_addmessage_id_index_follows_the_rgb_leg() {
        let s = UiScript::new().unwrap();
        s.run(
            "BenillaMF = CreateFrame('ScrollingMessageFrame') \
             BenillaMF:AddMessage('shorthand', 5) \
             BenillaMF:AddMessage('aceconsole', nil, nil, nil, nil, 5) \
             BenillaMF:AddMessage('coloured', 1, 1, 1, 7)",
        )
        .unwrap();
        let frame: mlua::Table = s.eval("return BenillaMF").unwrap();
        let ids: Vec<u32> = super::with_smf(s.lua(), &frame, |smf| {
            smf.lines.iter().map(|l| l.id).collect()
        })
        .unwrap();
        assert_eq!(
            ids,
            vec![5, 0, 7],
            "shorthand id from index 3; AceConsole's nils are id 0; the coloured line's id 7"
        );
    }

    /// The type id is an `is-number`-gated `_ftol2` kept as its dword (`0x97301b`, `0x9730d2`): 5.9
    /// is 5, -1 is 0xffffffff, a numeric string passes, and 2^31, 2^32 + 3 and NaN are
    /// 0x80000000. `UpdateColorByID` acts only when all four arguments pass `is-number`
    /// (`0x9735c1`-`0x9735f8`), its id the same `_ftol2` (`0x973604`).
    #[test]
    fn the_message_type_id_is_ftol_and_the_recolour_needs_four_numbers() {
        let s = UiScript::new().unwrap();
        s.run(
            "BX_MF = CreateFrame('ScrollingMessageFrame') \
             BX_MF:AddMessage('a', 5.9) BX_MF:AddMessage('b', -1) BX_MF:AddMessage('c', '7') \
             BX_MF:AddMessage('d', 2 ^ 31) BX_MF:AddMessage('e', 0 / 0) \
             BX_MF:AddMessage('f', 1, 1, 1, 2 ^ 32 + 3) BX_MF:AddMessage('g', 1, 1, 1, 'x')",
        )
        .unwrap();
        let frame: mlua::Table = s.eval("return BX_MF").unwrap();
        let lines = || -> Vec<(u32, [u8; 3])> {
            super::with_smf(s.lua(), &frame, |smf| {
                smf.lines.iter().map(|l| (l.id, l.color)).collect()
            })
            .unwrap()
        };
        let ids: Vec<u32> = lines().into_iter().map(|(id, _)| id).collect();
        assert_eq!(
            ids,
            [5, 0xffff_ffff, 7, 0x8000_0000, 0x8000_0000, 0x8000_0000, 0]
        );
        let white = [255, 255, 255];
        s.run(
            "BX_MF:UpdateColorByID(5.5, 0, 1, 0) BX_MF:UpdateColorByID(-1.5, 1, 0, 0) \
             BX_MF:UpdateColorByID('7', 0, 0, 1) BX_MF:UpdateColorByID(2 ^ 31, nil, 0, 0) \
             BX_MF:UpdateColorByID(2 ^ 31, 'x', 0, 0) BX_MF:UpdateColorByID(nil, 0, 0, 0)",
        )
        .unwrap();
        let colors: Vec<[u8; 3]> = lines().into_iter().map(|(_, c)| c).collect();
        assert_eq!(
            colors,
            [
                [0, 255, 0],
                [255, 0, 0],
                [0, 0, 255],
                white,
                white,
                white,
                white
            ],
            "5.5 is 5, -1.5 is -1, '7' passes; a nil or non-numeric colour changes nothing"
        );
        s.run("BX_MF:UpdateColorByID(2 ^ 32 + 3, '0', 0, 0)")
            .unwrap();
        let colors: Vec<[u8; 3]> = lines().into_iter().map(|(_, c)| c).collect();
        assert_eq!(colors[3..6], [[0, 0, 0]; 3], "0x80000000 matches all three");
    }

    /// Each colour channel of `AddMessage` and `UpdateColorByID` is `lua_tonumber`, clamped to 0..1
    /// with NaN as 1 (`0x61be50`), then quantized: a numeric string is its number, not black.
    #[test]
    fn the_colour_channels_take_numeric_strings_and_clamp_nan_to_one() {
        let s = UiScript::new().unwrap();
        s.run(
            "BX_MF = CreateFrame('ScrollingMessageFrame') \
             BX_MF:AddMessage('a', '0.5', '1', 0, 9) BX_MF:AddMessage('b', 2, -3, 0 / 0, 10) \
             BX_MF:AddMessage('c', ' 1 ', '-0.5', '2', 11) BX_MF:AddMessage('d', 0, 0, 0, 12)",
        )
        .unwrap();
        let frame: mlua::Table = s.eval("return BX_MF").unwrap();
        let colors = || -> Vec<[u8; 3]> {
            super::with_smf(s.lua(), &frame, |smf| {
                smf.lines.iter().map(|l| l.color).collect()
            })
            .unwrap()
        };
        assert_eq!(
            colors(),
            [[128, 255, 0], [255, 0, 255], [255, 0, 255], [0, 0, 0]],
            "strings are their numbers; past 1 is 1, below 0 is 0, NaN is 1"
        );
        s.run(
            "BX_MF:UpdateColorByID(12, '0.2', 0 / 0, '-1') BX_MF:UpdateColorByID(9, 1, '0', -0.0)",
        )
        .unwrap();
        assert_eq!(
            colors(),
            [[255, 0, 0], [255, 0, 255], [255, 0, 255], [51, 255, 0]]
        );
    }

    /// A backfilled line goes in before the oldest and leaves the view where it is (`0x96a9f0`):
    /// the combat log's refilter walks newest to oldest, so the newest stays at the bottom and
    /// the history lands above it in order; on a full ring it overwrites the oldest line.
    #[test]
    fn a_back_filled_line_goes_above_the_oldest_and_never_moves_the_view() {
        let mut smf = ScrollingMessageState {
            max_lines: 4,
            ..Default::default()
        };
        smf.add("newest".into(), 1.0, 1.0, 1.0);
        for n in 1..=2 {
            smf.add_back_fill(
                format!("older {n}"),
                1.0,
                1.0,
                1.0,
                crate::widget::LineTags::default(),
            );
            assert!(smf.at_bottom(), "the view stays at the bottom");
            assert_eq!(smf.lines.back().unwrap().text, "newest");
        }
        let texts: Vec<&str> = smf.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["older 2", "older 1", "newest"]);

        // Scrolled back one line, the same lines stay in view.
        smf.scroll_up(1);
        let before = smf.displayed_range(1);
        let gen = smf.lines_gen;
        smf.add_back_fill(
            "older 3".into(),
            1.0,
            1.0,
            1.0,
            crate::widget::LineTags::default(),
        );
        assert_ne!(smf.lines_gen, gen, "a backfill is a redraw");
        assert_eq!(smf.scroll_offset, 1);
        assert_eq!(smf.lines[smf.displayed_range(1).start].text, "older 1");
        assert_eq!(before.len(), smf.displayed_range(1).len());

        // Full: the slot before the oldest is the oldest's, overwritten in place.
        smf.add_back_fill(
            "older 4".into(),
            1.0,
            1.0,
            1.0,
            crate::widget::LineTags::default(),
        );
        let texts: Vec<&str> = smf.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["older 4", "older 2", "older 1", "newest"]);
    }

    /// `backFill` is stack index 7 with rgb and 4 without, and only a boolean counts (`0x972f20`).
    #[test]
    fn the_addmessage_back_fill_index_follows_the_rgb_leg() {
        let s = UiScript::new().unwrap();
        s.run(
            "BenillaBF = CreateFrame('ScrollingMessageFrame') \
             BenillaBF:AddMessage('newest', 1, 1, 1) \
             BenillaBF:AddMessage('rgb', 1, 1, 1, nil, true) \
             BenillaBF:AddMessage('bare', nil, true) \
             BenillaBF:AddMessage('number', 1, 1, 1, nil, 1) \
             BenillaBF:AddMessage('false', nil, false)",
        )
        .unwrap();
        let frame: mlua::Table = s.eval("return BenillaBF").unwrap();
        let texts: Vec<String> = super::with_smf(s.lua(), &frame, |smf| {
            smf.lines.iter().map(|l| l.text.clone()).collect()
        })
        .unwrap();
        assert_eq!(texts, ["bare", "rgb", "newest", "number", "false"]);
    }

    #[test]
    fn update_color_by_id_recolours_only_that_ids_lines() {
        let mut smf = ScrollingMessageState::default();
        smf.add_with_id("a".into(), 1.0, 1.0, 1.0, 11);
        smf.add_with_id("b".into(), 1.0, 1.0, 1.0, 1);
        smf.add_with_id("c".into(), 1.0, 1.0, 1.0, 11);
        smf.add("d".into(), 1.0, 1.0, 1.0);
        let gen = smf.lines_gen;
        assert_eq!(smf.update_color_by_id(11, 0.0, 0.5, 1.0), 2);
        let colors: Vec<[u8; 3]> = smf.lines.iter().map(|l| l.color).collect();
        assert_eq!(
            colors,
            vec![
                [0, 128, 255],
                [255, 255, 255],
                [0, 128, 255],
                [255, 255, 255]
            ]
        );
        assert_ne!(smf.lines_gen, gen, "a recolour is a redraw");
        assert_eq!(smf.update_color_by_id(11, 0.0, 0.5, 1.0), 0, "idempotent");
        assert_eq!(smf.update_color_by_id(99, 0.0, 0.0, 0.0), 0, "no such id");
        // Id 0 matches nothing. REPLY's chat type has id 0 and `UPDATE_CHAT_COLOR` mirrors WHISPER
        // into it, so without the guard every id-less line turns whisper pink.
        assert_eq!(
            smf.update_color_by_id(0, 1.0, 0.5, 1.0),
            0,
            "id 0 never reaches the record walk"
        );
        assert_eq!(
            smf.lines[3].color,
            [255, 255, 255],
            "the colourless line stays the frame's own colour"
        );

        // Through Lua: argument 5 tags the line, and a bad id is silent.
        let s = UiScript::new().unwrap();
        s.run(
            "local f = CreateFrame('ScrollingMessageFrame') \
             f:AddMessage('a', 1, 1, 1, 11) f:AddMessage('b') \
             f:UpdateColorByID(11, 0, 0.5, 1) f:UpdateColorByID('x', 0, 0, 0)",
        )
        .unwrap();
    }

    #[test]
    fn lua_addmessage_and_scroll_surface() {
        let s = UiScript::new().unwrap();
        s.run("CreateFrame('ScrollingMessageFrame', 'CF')").unwrap();
        s.run("CF:SetMaxLines(128)").unwrap();
        assert_eq!(s.eval::<i64>("return CF:GetMaxLines()").unwrap(), 128);
        s.run("CF:AddMessage('one', 1, 1, 1)").unwrap();
        s.run("CF:AddMessage('two')").unwrap(); // rgb-less form defaults white
        assert_eq!(s.eval::<i64>("return CF:GetNumMessages()").unwrap(), 2);
        assert!(s.eval::<bool>("return CF:AtBottom()").unwrap());
        s.run("CF:ScrollUp()").unwrap();
        assert!(!s.eval::<bool>("return CF:AtBottom()").unwrap());
        s.run("CF:ScrollToBottom()").unwrap();
        assert!(s.eval::<bool>("return CF:AtBottom()").unwrap());
        s.run("CF:Clear()").unwrap();
        assert_eq!(s.eval::<i64>("return CF:GetNumMessages()").unwrap(), 0);
    }

    /// A settled frame's sweep hashes no lines; a text change reopens it through the line
    /// generation, a width change through the environment hash.
    #[test]
    fn a_settled_message_frame_hashes_no_lines_until_something_moves() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run(
            "local f = CreateFrame('ScrollingMessageFrame', 'CF')\n\
             f:SetPoint('BOTTOMLEFT', 32, 90)\n\
             f:SetWidth(430)\n\
             f:SetHeight(34)",
        )
        .unwrap();
        s.run("CF:AddMessage('one', 1, 1, 1)").unwrap();
        s.run("CF:AddMessage('two', 1, 1, 1)").unwrap();
        s.resolve();
        // Unanswered requests re-request: no token may be stored while keys mismatch.
        let first = s.message_lines_needing_measure();
        assert_eq!(first.len(), 2);
        let again = s.message_lines_needing_measure();
        assert_eq!(again.len(), 2, "unanswered lines must keep re-requesting");
        let answers: Vec<(u32, u32, u16, u64)> =
            again.iter().map(|r| (r.frame, r.index, 1, r.key)).collect();
        s.set_message_line_rows(&answers);
        assert!(s.message_lines_needing_measure().is_empty());
        // Settled: the next sweep skips the frame whole.
        let hashed_before = s.model_mut().msg_lines_hashed;
        assert!(s.message_lines_needing_measure().is_empty());
        assert_eq!(
            s.model_mut().msg_lines_hashed,
            hashed_before,
            "a settled frame's sweep must hash no lines"
        );
        // A text change reopens through the generation.
        s.run("CF:AddMessage('three', 1, 1, 1)").unwrap();
        let reqs = s.message_lines_needing_measure();
        assert_eq!(reqs.len(), 1, "the new line re-surfaces");
        assert_eq!(reqs[0].text, "three");
        let answers: Vec<(u32, u32, u16, u64)> =
            reqs.iter().map(|r| (r.frame, r.index, 1, r.key)).collect();
        s.set_message_line_rows(&answers);
        assert!(s.message_lines_needing_measure().is_empty());
        // A width change reopens through the environment: every line re-keys.
        s.run("CF:SetWidth(300)").unwrap();
        s.resolve();
        let reqs = s.message_lines_needing_measure();
        assert_eq!(reqs.len(), 3, "a new wrap width re-measures every line");
        assert!(reqs.iter().all(|r| (r.wrap_width - 300.0).abs() < 0.5));
    }

    /// The access id and extra data are stack indices 8 and 9 with rgb and 5 and 6 without, each
    /// truncated (`0x972f20`); `GetMessageInfo` answers the text, the access id, the type id and
    /// the extra data, counting from the oldest line (`0x973150`).
    #[test]
    fn get_message_info_reads_the_tags_addmessage_stored_from_the_oldest_line() {
        let s = UiScript::new().unwrap();
        s.run(
            "BenillaMI = CreateFrame('ScrollingMessageFrame') BenillaMI:SetMaxLines(16) \
             BenillaMI:AddMessage('coloured', 1, 1, 1, 7, nil, 3, 9.9) \
             BenillaMI:AddMessage('bare', 4, nil, 2, -5.7) \
             BenillaMI:AddMessage('plain')",
        )
        .unwrap();
        let rows: Vec<(String, f64, f64, f64)> = (1..=3)
            .map(|i| {
                s.eval::<(String, f64, f64, f64)>(&format!("return BenillaMI:GetMessageInfo({i})"))
                    .unwrap()
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("coloured".into(), 3.0, 7.0, 9.0),
                ("bare".into(), 2.0, 4.0, -5.0),
                ("plain".into(), 0.0, 0.0, 0.0),
            ]
        );
        // The Warden check's walk: every index up to the count answers.
        s.run(
            "for i = 1, BenillaMI:GetNumMessages() do \
                 local text = BenillaMI:GetMessageInfo(i) assert(text) \
             end",
        )
        .unwrap();
    }

    /// A non-zero access id counts and indexes only its own lines (`0x969300`, `0x969670`); 0, or
    /// none, reads every line.
    #[test]
    fn an_access_id_filters_the_count_and_the_index() {
        let s = UiScript::new().unwrap();
        s.run(
            "BenillaAF = CreateFrame('ScrollingMessageFrame') BenillaAF:SetMaxLines(16) \
             BenillaAF:AddMessage('a1', 1, 1, 1, 0, nil, 1) \
             BenillaAF:AddMessage('b1', 1, 1, 1, 0, nil, 2) \
             BenillaAF:AddMessage('a2', 1, 1, 1, 0, nil, 1)",
        )
        .unwrap();
        let counts: (i64, i64, i64, i64) = s
            .eval(
                "return BenillaAF:GetNumMessages(), BenillaAF:GetNumMessages(0), \
                 BenillaAF:GetNumMessages(1), BenillaAF:GetNumMessages(3)",
            )
            .unwrap();
        assert_eq!(counts, (3, 3, 2, 0));
        let second: String = s.eval("return (BenillaAF:GetMessageInfo(2, 1))").unwrap();
        assert_eq!(second, "a2", "the second line holding access id 1");
        let any: String = s.eval("return (BenillaAF:GetMessageInfo(2))").unwrap();
        assert_eq!(any, "b1", "the second line of all");
    }

    /// A missing line raises naming the index less one, as the reference formats it (`0x973210`),
    /// and a non-number index raises the usage (`0x9731a0`).
    #[test]
    fn get_message_info_raises_on_a_missing_line_and_a_bad_index() {
        let s = UiScript::new().unwrap();
        s.run(
            "BenillaME = CreateFrame('ScrollingMessageFrame', 'BenillaME') \
             BenillaME:AddMessage('only', 1, 1, 1)",
        )
        .unwrap();
        let err = |chunk: &str| s.run(chunk).unwrap_err().to_string();
        let past = err("BenillaME:GetMessageInfo(2)");
        assert!(
            past.contains(
                "BenillaME:GetMessageInfo - A line with accessID 0 and index 1 does not exist."
            ),
            "{past}"
        );
        for chunk in [
            "BenillaME:GetMessageInfo(0)",
            "BenillaME:GetMessageInfo(1, 4)",
        ] {
            assert!(err(chunk).contains("does not exist"), "{chunk}");
        }
        // The index is cast inline (`0x9731ba`): 2^32 + 1 keeps its low dword, line 1, where
        // `_ftol2` would read -2147483648.
        s.run("BenillaME:GetMessageInfo(4294967297)").unwrap();
        let usage = err("BenillaME:GetMessageInfo('x')");
        assert!(
            usage.contains("Usage: BenillaME:GetMessageInfo(index[, accessID])"),
            "{usage}"
        );
    }

    /// `RemoveMessagesByAccessID` drops the id's lines and keeps the rest in order, landing the
    /// view on the newest line; removing the last line clears the frame, and a non-number raises
    /// the usage (`0x973270`, `0x96a510`).
    #[test]
    fn remove_messages_by_access_id_drops_the_ids_lines() {
        let s = UiScript::new().unwrap();
        s.run(
            "BenillaRM = CreateFrame('ScrollingMessageFrame', 'BenillaRM') BenillaRM:SetMaxLines(16) \
             BenillaRM:AddMessage('a1', 1, 1, 1, 0, nil, 1) \
             BenillaRM:AddMessage('b1', 1, 1, 1, 0, nil, 2) \
             BenillaRM:AddMessage('a2', 1, 1, 1, 0, nil, 1) \
             BenillaRM:AddMessage('b2', 1, 1, 1, 0, nil, 2) \
             BenillaRM:ScrollUp() \
             BenillaRM:RemoveMessagesByAccessID(1)",
        )
        .unwrap();
        let frame: mlua::Table = s.eval("return BenillaRM").unwrap();
        let (texts, offset, head) = super::with_smf(s.lua(), &frame, |smf| {
            let texts: Vec<String> = smf.lines.iter().map(|l| l.text.clone()).collect();
            (texts, smf.scroll_offset, smf.head)
        })
        .unwrap();
        assert_eq!(texts, vec!["b1", "b2"]);
        assert_eq!(offset, 0, "the view lands on the newest line");
        assert_eq!(
            head, 1,
            "the newest slot steps back by the two dropped lines"
        );
        s.run("BenillaRM:RemoveMessagesByAccessID(2)").unwrap();
        let (empty, head) =
            super::with_smf(s.lua(), &frame, |smf| (smf.lines.is_empty(), smf.head)).unwrap();
        assert!(empty);
        assert_eq!(head, -1, "an emptied frame clears");
        let usage = s
            .run("BenillaRM:RemoveMessagesByAccessID('x')")
            .unwrap_err()
            .to_string();
        assert!(
            usage.contains("Usage: BenillaRM:RemoveMessagesByAccessID(accessID)"),
            "{usage}"
        );
    }
}
