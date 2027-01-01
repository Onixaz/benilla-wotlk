//! The font a laid-out string is set in, and the line breaks ([`wrap`]).

pub mod wrap;

use crate::script::{Outline, TextWrap};

/// The face and size a `FontString` draws with; `None`s fall back to Friz Quadrata at
/// [`super::DEFAULT_FONT_SIZE`].
#[derive(Clone, Copy)]
pub struct FontSpec<'a> {
    pub path: Option<&'a str>,
    /// The logical height, seam already folded in ([`super::drawn_px`]); the engine rounds it to
    /// whole device pixels ([`TextEngine::ppem`]).
    pub height: Option<f32>,
    /// The glyph outline: it picks the ring-and-fill cell and, for THICK only, the step law's extra
    /// `+1`, so it changes measured width too.
    pub outline: Outline,
    /// The `SetAlphaGradient` reveal `(start, length)`; on the spec, shadows fade with their fill.
    pub alpha_gradient: Option<(f32, f32)>,
    /// The line gap (`SetSpacing`), seam folded in like [`Self::height`]: lines step the font
    /// height plus it (the FontString's string update hands `+0xf8` to the text block).
    pub spacing: f32,
    /// The wrap style bits: word wrap off lays one line, and the indent narrows and steps in every
    /// row after the first ([`measure::layout_rows`]).
    pub wrap: TextWrap,
}
