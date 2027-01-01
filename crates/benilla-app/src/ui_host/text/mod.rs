//! Text rendering for `QuadContent::Text`: an on-demand glyph cache over the client's own TTFs,
//! shaped through `cosmic-text` 0.16 and emitted as [`crate::ui_host::pass::UiQuad`]s.
//!
//! Glyphs are shaped one character at a time ([`engine::TextEngine::ensure_char`]) and the pen
//! steps by the reference's law: `floor(advance) + 1` px per glyph (`(FT_advance>>6)+1.0`), plus 1
//! more under a THICK outline. The four client faces have no ligature or contextual substitution,
//! which `engine::differential_tests` asserts.
//!
//! Kerning is dropped, where the reference applies negative pair kerns only, rounded up, about 0 px
//! at UI sizes. A width is then a pure function of its characters, so one table answers a measure
//! and a draw, even inside a Lua call.
//!
//! Glyph bitmaps are swash's unhinted coverage, where the reference runs FreeType with hinting
//! (load flags `0x208a`/`0x20c2`), so stems are slightly slimmer at small sizes.

mod engine;
mod layout;
mod measurer;
mod pack;

pub(crate) use engine::{ensure_atlas, GlyphSheetPublish, UiFontAtlas, UiTextPlugin};

pub(crate) use measurer::{editbox_advances, measure_request, AtlasMeasurer};

pub(crate) use layout::{
    ellipsize_to_fit, layout_text_quads, layout_text_quads_full, line_advances, line_origin,
    line_rows, measure_text, measure_wrapped_rows, Justify, TextSeat, UI_SEAT_NUDGE,
};

// Line pitch has no line-height factor: the reference's line layout steps `px(size) + spacing`, XML
// `spacing` defaulting to 0. Cosmic buffers take `size` as their line height too, unused: every run
// shapes single-line (`Wrap::None`).
