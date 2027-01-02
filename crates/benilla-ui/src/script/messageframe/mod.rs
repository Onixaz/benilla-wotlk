//! The two message-frame classes and the display code they share. In 1.12 they are siblings, not
//! parent and child, each with its own method table, so a method only one carries is nil on the
//! other:
//!
//! - [`scrolling`]: `ScrollingMessageFrame`, the chat window's class.
//! - [`plain`]: `MessageFrame`, `UIErrorsFrame`'s class.
//!
//! Both display a stack of [`MessageLine`] records, so the row measure, the band emit and the font
//! read are shared here.

use crate::layout::Rect;
use crate::order::ZTarget;
use crate::script::object::frame_handle_of;
use crate::widget::{FrameHandle, InsertMode, KindState, MessageLine};

use super::layout::FramePaint;
use super::{
    ExtractedQuad, FontShadow, JustifyH, JustifyV, LineMeasureRequest, Model, Outline, QuadContent,
    UiScript,
};

mod plain;
mod scrolling;

pub(super) use plain::REG_MESSAGEFRAME_METHODS;
pub(super) use scrolling::REG_SCROLLINGMESSAGEFRAME_METHODS;

/// `AddMessage`'s text; `None` means the whole call does nothing, no line and no error. Both
/// bindings jump to their epilogue when `lua_isstring` fails, `lua_tostring` gives NULL or the
/// string is empty. Stock `ContainerFrame.lua:753` passes the undefined `NO_EMPTY_KEYRING_SLOTS` on
/// a full keyring and gets a silent click. Only the text is gated so: a bad colour still adds the
/// line in white, and the receiver checks still raise. A number becomes its decimal text.
pub(super) fn message_text(lua: &mlua::Lua, v: &mlua::Value) -> Option<String> {
    super::binding_abi::optional_string(lua, v).filter(|s| !s.is_empty())
}

/// Install `SetJustifyH`, `GetJustifyH`, `SetJustifyV` and `GetJustifyV`, which both classes carry,
/// under [`crate::justify`]'s rules: an unknown token raises the usage line, and a token of the
/// other axis clears this one, so `GetJustifyH()` then answers `"UNKNOWN"`.
pub(super) fn install_justify(
    lua: &mlua::Lua,
    m: &mlua::Table,
    widget: &'static str,
) -> mlua::Result<()> {
    use crate::justify::{self, Justify};

    fn slot(ks: &mut KindState) -> Option<&mut Option<Justify>> {
        match ks {
            KindState::ScrollingMessage(s) => Some(&mut s.justify),
            KindState::Message(s) => Some(&mut s.justify),
            _ => None,
        }
    }
    fn own(ks: &KindState) -> Option<Justify> {
        match ks {
            KindState::ScrollingMessage(s) => s.justify,
            KindState::Message(s) => s.justify,
            _ => None,
        }
    }

    for (name, mask, horizontal) in [
        ("SetJustifyH", justify::H_MASK, true),
        ("SetJustifyV", justify::V_MASK, false),
    ] {
        m.set(
            name,
            lua.create_function(move |lua, (this, token): (mlua::Table, mlua::Value)| {
                let parsed = token
                    .as_string()
                    .and_then(|t| t.to_str().ok().and_then(|t| justify::parse_bits(&t)))
                    .ok_or_else(|| {
                        if horizontal {
                            justify::usage_h(widget)
                        } else {
                            justify::usage_v(widget)
                        }
                    })?;
                let h = frame_handle_of(lua, &this)?;
                let mut model = crate::script::model_mut_of(lua);
                let frame = model
                    .arena
                    .frame_mut(h)
                    .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
                let cur = own(&frame.kind_state).unwrap_or_default();
                let next = Justify(justify::set_axis(cur.0, mask, parsed));
                *slot(&mut frame.kind_state)
                    .ok_or_else(|| mlua::Error::runtime("not a message frame"))? = Some(next);
                Ok(())
            })?,
        )?;
    }

    // On an untouched frame `GetJustifyH` answers its font's `justifyH`, what the lines draw with,
    // and `GetJustifyV` the ctor default, as each line sits at the top of its own band.
    m.set(
        "GetJustifyH",
        lua.create_function(move |lua, this: mlua::Table| {
            let h = frame_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let bits = match model.arena.frame(h).and_then(|f| own(&f.kind_state)) {
                Some(j) => j.0,
                None => {
                    let font = UiScript::message_frame_font(&model, h);
                    justify::parse_bits(justify::name_h(font.justify_h)).unwrap_or(0)
                }
            };
            Ok(justify::name_of(bits, justify::H_MASK).to_string())
        })?,
    )?;
    m.set(
        "GetJustifyV",
        lua.create_function(move |lua, this: mlua::Table| {
            let h = frame_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let j = model
                .arena
                .frame(h)
                .and_then(|f| own(&f.kind_state))
                .unwrap_or_default();
            Ok(justify::name_of(j.0, justify::V_MASK).to_string())
        })?,
    )?;
    Ok(())
}

pub(super) fn install(lua: &mlua::Lua) -> mlua::Result<()> {
    scrolling::install(lua)?;
    plain::install(lua)
}

/// The font a message frame's lines draw with: its declared `<FontString>` child, as the stock
/// chat frames and `UIErrorsFrame.xml` declare it, else the default face at 14 px.
#[derive(Clone)]
pub(super) struct MessageFont {
    pub(super) path: Option<String>,
    pub(super) height: Option<f32>,
    pub(super) shadow: Option<FontShadow>,
    pub(super) outline: Outline,
    /// The child's `justifyH`, which centres `UIErrorsFrame`'s lines and keeps chat flush left;
    /// LEFT without a declared FontString, not the FontString default of CENTER.
    pub(super) justify_h: JustifyH,
    /// The font's line gap (`SetSpacing`): lines step `height + spacing` (`0x968790`).
    pub(super) spacing: f32,
    /// The frame font's indented word wrap (style bit `0x20000`), which each line's string
    /// inherits from the frame font it is given (`0x969fa0`).
    pub(super) indented: bool,
}

/// The FontString region holding a message frame's font, made on the first font-block call when
/// the frame declared none. It is made LEFT, not CENTER, so styling a frame never re-justifies it.
pub(super) fn ensure_font_region(
    lua: &mlua::Lua,
    fh: FrameHandle,
) -> Option<crate::widget::RegionHandle> {
    let mut model = crate::script::model_mut_of(lua);
    let existing = model.arena.frame(fh).and_then(|frame| {
        frame
            .regions
            .iter()
            .find(|&&rh| {
                matches!(
                    model.arena.region(rh).map(|r| r.kind),
                    Some(crate::widget::RegionKind::FontString)
                )
            })
            .copied()
    });
    if existing.is_some() {
        return existing;
    }
    let rh = model.arena.create_region(
        fh,
        crate::widget::RegionKind::FontString,
        crate::order::DrawLayer::Overlay,
        0,
    )?;
    let mut data = crate::script::RegionData::default();
    data.justify.set_h(JustifyH::Left);
    model.region_data.insert(rh, data);
    model.touch_layout();
    Some(rh)
}

/// A ScrollingMessageFrame's line strings, as 12340's layout (`0x969fa0`) keeps them: a pool of
/// FontStrings, one per line it has ever displayed at once, each linked to the frame as a shown
/// ARTWORK region when first needed (`0x969b80`, `0x96a0c7`) and kept, so `GetRegions` lists the
/// whole pool in link order. `None` for any other frame.
///
/// Each layout walks back from the anchored line, newest first, placing a line only if its whole
/// height fits in what the frame has left, at its height over its scale (`0x96a03a`); the first
/// always fits (`0x96a207`-`0x96a215`). A placed line's string takes its text and is shown, or
/// hidden while the line has faded (`0x96a21a`-`0x96a237`); every string past the placed ones is
/// hidden and keeps its last text (`0x96a290`). The frame's font holder ([`ensure_font_region`])
/// is the frame's own font, not a region.
pub(crate) struct LineStrings {
    /// The FontString holding the frame's font, left out of the list.
    pub(crate) font_holder: Option<crate::widget::RegionHandle>,
}

pub(crate) fn line_strings(lua: &mlua::Lua, fh: FrameHandle) -> Option<LineStrings> {
    let is_smf = {
        let model = crate::script::model_mut_of(lua);
        matches!(
            model.arena.frame(fh).map(|f| &f.kind_state),
            Some(KindState::ScrollingMessage(_))
        )
    };
    if !is_smf {
        return None;
    }
    // The font holder first, so a pooled string is never taken for it.
    let font_holder = ensure_font_region(lua, fh);
    let mut model = crate::script::model_mut_of(lua);
    let font = UiScript::message_frame_font(&model, fh);
    let scale = model.arena.frame(fh).map_or(1.0, |f| f.effective_scale);
    // The resolved rect is scaled and the font height is frame-local, as in the paint.
    let height = model.resolved.get(&fh).map_or(0.0, |r| r.top - r.bottom);
    let pitch = font.height.unwrap_or(14.0) * scale;
    let gap = font.spacing * scale;
    // (text, faded) per placed line, newest first.
    let placed: Vec<(String, bool)> = {
        let Some(KindState::ScrollingMessage(smf)) = model.arena.frame(fh).map(|f| &f.kind_state)
        else {
            return None;
        };
        let mut placed = Vec::new();
        if pitch > 0.0 && height > 0.0 && !smf.lines.is_empty() {
            let top_index = smf.lines.len().saturating_sub(1 + smf.scroll_offset);
            let mut left = height;
            for idx in (0..=top_index).rev() {
                let line = &smf.lines[idx];
                let rows = f32::from(line.rows.max(1));
                let line_h = rows * pitch + rows * gap;
                if line_h > left && !placed.is_empty() {
                    break;
                }
                left -= line_h;
                placed.push((line.text.clone(), line.alpha <= 0.0));
            }
        }
        placed
    };
    let mut pool = match model.arena.frame(fh).map(|f| &f.kind_state) {
        Some(KindState::ScrollingMessage(smf)) => smf.line_strings.clone(),
        _ => Vec::new(),
    };
    // A pooled string the frame lost (a `SetParent` away) is replaced.
    pool.retain(|&rh| {
        model
            .arena
            .region(rh)
            .is_some_and(|r| r.owner == fh && !r.detached)
    });
    while pool.len() < placed.len() {
        let Some(rh) = model.arena.create_region(
            fh,
            crate::widget::RegionKind::FontString,
            crate::order::DrawLayer::Artwork,
            0,
        ) else {
            break;
        };
        model
            .region_data
            .insert(rh, crate::script::RegionData::default());
        pool.push(rh);
    }
    for (i, &rh) in pool.iter().enumerate() {
        let Some(d) = model.region_data.get_mut(&rh) else {
            continue;
        };
        match placed.get(i) {
            Some((text, faded)) => {
                if d.text.as_deref() != Some(text.as_str()) {
                    d.text = Some(text.clone());
                }
                d.hidden = *faded;
            }
            None => d.hidden = true,
        }
    }
    if let Some(KindState::ScrollingMessage(smf)) =
        model.arena.frame_mut(fh).map(|f| &mut f.kind_state)
    {
        if smf.line_strings != pool {
            smf.line_strings = pool;
        }
    }
    Some(LineStrings { font_holder })
}

/// Free a ScrollingMessageFrame's line strings, as `Clear` (`0x969960`) and `SetMaxLines`
/// (`0x9698e0`) destroy the pool (`0x9694f0`): they leave its regions, and a held one is stale.
pub(crate) fn free_line_strings(lua: &mlua::Lua, fh: FrameHandle) {
    let mut model = crate::script::model_mut_of(lua);
    let pool = match model.arena.frame_mut(fh).map(|f| &mut f.kind_state) {
        Some(KindState::ScrollingMessage(smf)) => std::mem::take(&mut smf.line_strings),
        _ => return,
    };
    for rh in pool {
        crate::script::region::free_region(&mut model, rh);
    }
}

impl UiScript {
    pub(super) fn message_frame_font(model: &Model, fh: FrameHandle) -> MessageFont {
        model
            .arena
            .frame(fh)
            .and_then(|frame| {
                frame
                    .regions
                    .iter()
                    .find(|&&rh| {
                        matches!(
                            model.arena.region(rh).map(|r| r.kind),
                            Some(crate::widget::RegionKind::FontString)
                        )
                    })
                    .and_then(|rh| model.region_data.get(rh))
                    .map(|d| MessageFont {
                        path: d.font_path.clone(),
                        height: d.font_height,
                        shadow: d.font_shadow,
                        outline: d.outline,
                        justify_h: d.justify.paint_h(),
                        spacing: d.font_spacing,
                        indented: model.frame_indented_wrap.contains(&(fh, 0)),
                    })
            })
            .unwrap_or(MessageFont {
                path: None,
                height: None,
                shadow: None,
                outline: Outline::default(),
                justify_h: JustifyH::Left,
                spacing: 0.0,
                indented: model.frame_indented_wrap.contains(&(fh, 0)),
            })
    }

    /// How many rows frame `fh`'s resolved rect holds at its font's pitch, height plus spacing
    /// (`0x968790`), the client's `numLinesDisplayed`: the scrolling class's page size and the plain
    /// class's capacity.
    pub(super) fn message_viewport_rows(model: &Model, fh: FrameHandle) -> usize {
        let font = Self::message_frame_font(model, fh);
        let pitch = (font.height.unwrap_or(14.0) + font.spacing).max(1.0);
        model.resolved.get(&fh).map_or(0, |r| {
            ((r.top - r.bottom) / pitch).floor().max(0.0) as usize
        })
    }

    /// Message lines whose wrapped row count needs a host measure. Call after
    /// [`UiScript::resolve`]; answer with [`UiScript::set_message_line_rows`] before extract.
    pub fn message_lines_needing_measure(&mut self) -> Vec<LineMeasureRequest> {
        use std::hash::{Hash, Hasher};
        let mut cell = self.model_mut();
        // An empty ask writes only sweep tokens: the mutation count stands.
        let quiet = cell.epoch();
        // A plain reborrow, so the arena reads and the sweep-token writes borrow disjoint fields.
        let model: &mut Model = &mut cell;
        let mut out = Vec::new();
        // The message kinds register in the arena's ticked list at creation, so the walk visits
        // those few frames, not every resolved one.
        let frames: Vec<(FrameHandle, Rect)> = model
            .arena
            .ticked_kinds()
            .iter()
            .filter(|&&fh| {
                model.arena.glance(fh).is_some_and(|g| {
                    g.visible
                        && matches!(
                            g.kind,
                            crate::widget::FrameKind::MessageFrame
                                | crate::widget::FrameKind::ScrollingMessageFrame
                        )
                })
            })
            .filter_map(|&fh| model.resolved.get(&fh).map(|&fr| (fh, fr)))
            .collect();
        for (fh, fr) in frames {
            let wrap_width = fr.right - fr.left;
            if wrap_width <= 1.0 {
                continue; // no width to wrap against
            }
            let scale = model
                .arena
                .frame(fh)
                .map(|f| f.effective_scale)
                .unwrap_or(1.0);
            let font = Self::message_frame_font(model, fh);
            let frame_id = model.frame_id(fh);
            let Some(frame) = model.arena.frame(fh) else {
                continue;
            };
            let Some(lines) = frame.kind_state.message_lines() else {
                continue;
            };
            // Skip a frame whose line generation and measure environment match its last clean
            // sweep. Only a sweep with no requests stores the token, so an unanswered request
            // keeps re-requesting.
            let lines_gen = frame.kind_state.lines_gen().unwrap_or(0);
            let env = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                font.path.hash(&mut h);
                font.height.map(f32::to_bits).hash(&mut h);
                wrap_width.to_bits().hash(&mut h);
                (font.outline as u8).hash(&mut h);
                scale.to_bits().hash(&mut h);
                font.indented.hash(&mut h);
                h.finish()
            };
            if model.msg_swept.get(&fh) == Some(&(lines_gen, env)) {
                continue;
            }
            let requests_before = out.len();
            for (index, line) in lines.iter().enumerate() {
                model.msg_lines_hashed += 1;
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                line.text.hash(&mut hasher);
                font.path.hash(&mut hasher);
                font.height.map(f32::to_bits).hash(&mut hasher);
                wrap_width.to_bits().hash(&mut hasher);
                (font.outline as u8).hash(&mut hasher);
                scale.to_bits().hash(&mut hasher);
                font.indented.hash(&mut hasher);
                let key = hasher.finish();
                if line.rows_key == key {
                    continue;
                }
                out.push(LineMeasureRequest {
                    frame: frame_id,
                    index: index as u32,
                    font: font.path.clone(),
                    height: font.height,
                    wrap_width,
                    indented: font.indented,
                    outline: font.outline,
                    scale,
                    text: line.text.clone(),
                    key,
                });
            }
            if out.len() == requests_before {
                model.msg_swept.insert(fh, (lines_gen, env));
            } else {
                model.msg_swept.remove(&fh);
            }
        }
        if out.is_empty() {
            cell.set_epoch(quiet);
        }
        out
    }

    /// Store host row counts, `(frame, index, rows, key)` echoed from each [`LineMeasureRequest`].
    /// The key is stored beside the rows, so a line that changed since its request re-requests.
    pub fn set_message_line_rows(&mut self, rows: &[(u32, u32, u16, u64)]) {
        let mut model = self.model_mut();
        for &(frame_id, index, n, key) in rows {
            let Some(&fh) = model.id_to_frame.get(&frame_id) else {
                continue;
            };
            let Some(frame) = model.arena.frame_mut(fh) else {
                continue;
            };
            let Some(lines) = frame.kind_state.message_lines_mut() else {
                continue;
            };
            if let Some(line) = lines.get_mut(index as usize) {
                line.rows = n.max(1);
                line.rows_key = key;
            }
        }
    }

    /// Push one [`QuadContent::Text`] per visible message of either class, its `rows` lines a block
    /// of `rows × height + (rows − 1) × spacing`, one spacing from the next: a MessageFrame steps
    /// `height + spacing` (`0x968790`), a scrolling frame anchors each message's string one spacing
    /// past the last and the string inherits the gap (`0x969fa0`). Either class stacks up from the
    /// bottom for `insertMode` BOTTOM, a scrolling frame's `scroll_offset` choosing the anchored
    /// message, and for TOP hangs the newest off the top edge (`UIErrorsFrame.xml:4`);
    /// the reference's anchor per mode is untraced, and this reading reproduces both stock uses. A
    /// message that partly fits draws clipped; a faded scrolling line keeps its rows, as the
    /// reference never re-packs chat.
    pub(super) fn emit_message_lines(
        model: &Model,
        fh: FrameHandle,
        fr: Rect,
        z: u64,
        paint: FramePaint,
        clip: Option<Rect>,
        out: &mut Vec<ExtractedQuad>,
    ) {
        let Some(frame) = model.arena.frame(fh) else {
            return;
        };
        // (lines, index of the message on the anchored row, which edge it hangs off).
        let (lines, top_index, from_top): (&std::collections::VecDeque<MessageLine>, usize, bool) =
            match &frame.kind_state {
                KindState::ScrollingMessage(smf) => (
                    &smf.lines,
                    smf.lines.len().saturating_sub(1 + smf.scroll_offset),
                    matches!(smf.insert_mode, InsertMode::Top),
                ),
                KindState::Message(mf) => (
                    &mf.lines,
                    mf.lines.len().saturating_sub(1),
                    matches!(mf.insert_mode, InsertMode::Top),
                ),
                _ => return,
            };
        if lines.is_empty() {
            return;
        }
        let font = Self::message_frame_font(model, fh);
        let own_justify = match &frame.kind_state {
            KindState::ScrollingMessage(s) => s.justify,
            KindState::Message(s) => s.justify,
            _ => None,
        };
        // The resolved rect is scaled and the font height is frame-local, so the pitch scales.
        let pitch = font.height.unwrap_or(14.0) * paint.scale;
        let gap = font.spacing * paint.scale;
        if pitch <= 0.0 || fr.top <= fr.bottom {
            return;
        }
        // Clip to the frame, intersected with any ScrollFrame ancestor's clip.
        let line_clip = Some(match clip {
            Some(c) => super::clip::intersect_rect(c, fr),
            None => fr,
        });
        let mut used = 0.0f32; // px used from the anchored edge
        for idx in (0..=top_index).rev() {
            if used >= fr.top - fr.bottom {
                break; // the next band starts outside the frame
            }
            let line = &lines[idx];
            let rows = f32::from(line.rows.max(1));
            let band_h = rows * pitch + (rows - 1.0) * gap;
            let (bottom, top) = if from_top {
                (fr.top - used - band_h, fr.top - used)
            } else {
                (fr.bottom + used, fr.bottom + used + band_h)
            };
            used += band_h + gap;
            if line.alpha <= 0.0 {
                continue; // faded: holds its rows, draws nothing
            }
            out.push(ExtractedQuad {
                target: ZTarget::Frame(fh),
                z,
                rect: Some(Rect::new(bottom, fr.left, top, fr.right)),
                corners: None,
                alpha: paint.alpha,
                clip: line_clip,
                content: QuadContent::Text {
                    text: Some(line.text.clone()),
                    color: Some([
                        f32::from(line.color[0]) / 255.0,
                        f32::from(line.color[1]) / 255.0,
                        f32::from(line.color[2]) / 255.0,
                        line.alpha,
                    ]),
                    // The frame's own justify once set, else its font's.
                    justify_h: match own_justify {
                        Some(j) => j.paint_h(),
                        None => font.justify_h,
                    },
                    // The band is exactly the wrapped block's height, so Top fills it.
                    justify_v: JustifyV::Top,
                    font: font.path.clone(),
                    // The font's own shadow, ChatFontNormal's black at `(1,-1)`.
                    shadow: font.shadow,
                    font_height: font.height,
                    text_height: None, // message lines have no SetTextHeight
                    spacing: font.spacing,
                    outline: font.outline,
                    alpha_gradient: None,
                    world_seat: false, // interface, not world
                    wrap: super::TextWrap {
                        indented: font.indented,
                        ..super::TextWrap::default()
                    },
                },
                scale: paint.scale,
            });
        }
    }
}
