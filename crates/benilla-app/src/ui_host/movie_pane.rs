//! The playing movie as the quad conversion draws it, where the MovieFrame's ARTWORK callback sits:
//! a black clear over the whole screen (`0x95eed0`), then the movie across the full width at the
//! height its tile layout gives (`0x95e350`, [`Layout`]). The player ([`crate::frames::movie`])
//! sets it.

use std::sync::{Arc, Mutex};

use bevy::prelude::*;

use benilla_assets::LockRecover;
use benilla_ui::widget::FrameHandle;

use crate::ui_host::pass::UiQuad;

/// One of `0x95e350`'s six tile layouts: the decoded frame sits `offset` rows up a
/// `buffer_h`-row buffer, drawn across the full width between `y_min` and `y_max` of an ortho
/// space `−0.5..0.5` tall, each scaled by the aspect compensation (`s_textureRects`, `0xa9e900`;
/// `s_frameOffset`; `s_frameHeight`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    buffer_h: f32,
    y_min: f32,
    y_max: f32,
    offset: f32,
}

/// The layout for a `width`×`height` video, or `None` for a width the client has no layout for,
/// which fails `StartMovie`.
pub(crate) fn layout(width: u32, height: u32) -> Option<Layout> {
    let (buffer_h, y, offset) = match (width, height) {
        (1024, 576) => (576.0, 0.42, 0.0),
        (1024, 436) => (512.0, 0.333, 38.0),
        (1024, _) => (512.0, 0.333, 24.0),
        (800, 448) => (512.0, 0.42, 32.0),
        (800, 342 | 340) => (384.0, 0.33, 21.0),
        (800, _) => (384.0, 0.33, 6.0),
        _ => return None,
    };
    Some(Layout {
        buffer_h,
        y_min: -y,
        y_max: y,
        offset,
    })
}

impl Layout {
    /// The movie's rect on a `w`×`h` screen, y down: the frame's rows mapped through the buffer's
    /// span, `y·(w/h)·0.75` in a space whose `−0.5..0.5` is the screen's height, bottom up.
    pub(crate) fn screen_rect(&self, movie_h: u32, w: f32, h: f32) -> Rect {
        let aspect = w / h * 0.75;
        let span = (self.y_max - self.y_min) * aspect;
        let y0 = self.y_min * aspect;
        let bottom = y0 + span * self.offset / self.buffer_h;
        let top = y0 + span * (self.offset + movie_h as f32) / self.buffer_h;
        Rect::new(0.0, (0.5 - top) * h, w, (0.5 - bottom) * h)
    }
}

/// The playing movie's frame and size, which the quad conversion draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MovieDraw {
    pub(crate) frame: FrameHandle,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) layout: Layout,
}

/// The movie to draw, which the player sets, and the one texture every movie draws from.
#[derive(Resource, Clone)]
pub(crate) struct MoviePicture {
    draw: Arc<Mutex<Option<MovieDraw>>>,
    pub(crate) image: Handle<Image>,
}

impl MoviePicture {
    pub(crate) fn new(image: Handle<Image>) -> Self {
        Self {
            draw: Arc::default(),
            image,
        }
    }

    /// Draw `movie` from here on, or nothing.
    pub(crate) fn show(&self, movie: Option<MovieDraw>) {
        *self.draw.lock_recover() = movie;
    }

    /// The movie to draw for `frame`'s quad, if it is the playing one.
    pub(crate) fn draw_for(&self, frame: FrameHandle) -> Option<MovieDraw> {
        self.draw.lock_recover().filter(|d| d.frame == frame)
    }
}

/// The black clear and the movie, for the MovieFrame quad at `z` on a `w`×`h` screen.
pub(crate) fn emit_quads(
    draw: MovieDraw,
    image: &Handle<Image>,
    z: u64,
    w: f32,
    h: f32,
) -> [UiQuad; 2] {
    [
        UiQuad {
            rect: Rect::new(0.0, 0.0, w, h),
            z_key: z,
            color: [0.0, 0.0, 0.0, 1.0],
            ..Default::default()
        },
        UiQuad {
            rect: draw.layout.screen_rect(draw.height, w, h),
            z_key: z,
            texture: Some(image.clone()),
            ..Default::default()
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each layout puts the movie across the full width at its own aspect within a few percent,
    /// centred where the reference centres it: on a 4:3 screen the 1024×436 frame stands
    /// `0.666·436/512` of the screen tall, and the 1024×576 one, whose layout stretches it,
    /// `0.84` of it.
    #[test]
    fn layouts_place_the_movie_across_the_width() {
        let (w, h) = (1024.0, 768.0);
        let r = layout(1024, 436).unwrap().screen_rect(436, w, h);
        assert_eq!((r.min.x, r.max.x), (0.0, w));
        assert!(
            (r.height() - 0.666 * 436.0 / 512.0 * h).abs() < 0.01,
            "{r:?}"
        );
        assert!((r.min.y - (h - r.max.y)).abs() < 0.01, "centred: {r:?}");
        let r = layout(1024, 576).unwrap().screen_rect(576, w, h);
        assert!((r.height() - 0.84 * h).abs() < 0.01, "{r:?}");
        // 800×368: six rows up a 384-row buffer, two rows below centre.
        let r = layout(800, 368).unwrap().screen_rect(368, w, h);
        let row = 0.66 * h / 384.0;
        assert!(
            ((h - r.max.y) - r.min.y - (-4.0 * row)).abs() < 0.01,
            "{r:?}"
        );
        // Widescreen keeps the movie's shape: 16:9 at 1024×436 is 436/1024 of the width tall.
        let (w, h) = (1600.0, 900.0);
        let r = layout(1024, 436).unwrap().screen_rect(436, w, h);
        assert!(
            (r.height() / w - 0.666 * 0.75 * 436.0 / 512.0).abs() < 1e-4,
            "{r:?}"
        );
        assert!(layout(640, 480).is_none());
    }
}
