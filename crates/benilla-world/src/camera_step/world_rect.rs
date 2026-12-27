//! The world's rect in the window: the world frame's laid-out rect, as every reader of the frame's
//! own copies takes it. The lens, the pick, the draw and the overlays read one [`WorldRect`].

use bevy::camera::{Camera, RenderTargetInfo, Viewport};
use bevy::math::{Rect, URect, UVec2, Vec2, Vec3};
use bevy::prelude::{GlobalTransform, Ray3d, Resource};

/// Where the world is drawn this frame, set ahead of [`super::set_world_camera`] and of the pick by
/// the host that lays the world frame out. `None`, the world camera's own target whole.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub struct WorldViewRect(pub Option<WorldRect>);

impl WorldViewRect {
    /// The rect a world-anchored overlay lands in: the host's, else `camera`'s target whole; `None`
    /// with neither.
    pub fn on(&self, camera: &Camera) -> Option<WorldRect> {
        self.0
            .or_else(|| camera.computed.target_info.as_ref().map(WorldRect::whole))
    }
}

/// The world frame's rect in a window, as the fractions the size-changed handler leaves
/// (`0x4f5a90`): the frame's own, and it clamped to the screen (`[frame+0x320]`, normalised at
/// `[frame+0x330]`). Pixels here are the window's logical ones, y down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldRect {
    /// The window, in physical pixels, and its scale factor.
    window: UVec2,
    factor: f32,
    /// The frame's rect as laid out, past the window where its anchors put it there.
    frame: Rect,
    /// It clamped to the window (`0x4f5bc6`, `0x4f5bd7`, `0x4f5bee`, `0x4f5c02`).
    part: Rect,
    /// Whether the frame's anchors give it a rect now ([`Self::unlaid`]).
    laid: bool,
}

impl WorldRect {
    /// A frame at `frame`, in fractions of the window, y down.
    pub fn new(window: &RenderTargetInfo, frame: Rect) -> Self {
        Self {
            window: window.physical_size,
            factor: window.scale_factor,
            frame,
            // A literal: `Rect::new` would turn a turned-round frame's corners back.
            part: Rect {
                min: frame.min.max(Vec2::ZERO),
                max: frame.max.min(Vec2::ONE),
            },
            laid: true,
        }
    }

    /// The last rect of a frame whose anchors give it none now: the world stays in it, but a reader
    /// that asks the frame itself is told it has none (bit `0x100`, cleared at `0x489597`).
    pub fn unlaid(self) -> Self {
        Self {
            laid: false,
            ..self
        }
    }

    /// Whether the frame has a rect of its own to give (`0x489233`).
    pub fn is_laid(&self) -> bool {
        self.laid
    }

    /// The whole window.
    pub fn whole(window: &RenderTargetInfo) -> Self {
        let all = Rect {
            min: Vec2::ZERO,
            max: Vec2::ONE,
        };
        Self::new(window, all)
    }

    /// Whether the world covers the window: the render clears the screen black behind any other
    /// rect (`0x4f8f5c`, `0x4f8f7e`).
    pub fn is_whole(&self) -> bool {
        self.part.min == Vec2::ZERO && self.part.max == Vec2::ONE
    }

    /// Whether no world is drawn: a window with no width or height (`0x4f8edc`, `0x4f8eef`), a rect
    /// with none (`0x4f8f0d`, `0x4f8f1e`), or one under half a pixel, whose viewport has none.
    pub fn is_empty(&self) -> bool {
        let size = self.size();
        !(size.x > 0.0 && size.y > 0.0) || self.pixels(self.window).size().min_element() == 0
    }

    /// The window's size.
    pub fn window(&self) -> Vec2 {
        self.window.as_vec2() / self.factor
    }

    /// The window, as a camera on it takes it.
    pub fn window_info(&self) -> RenderTargetInfo {
        RenderTargetInfo {
            physical_size: self.window,
            scale_factor: self.factor,
        }
    }

    /// The clamped rect's size, unrounded.
    pub fn size(&self) -> Vec2 {
        self.part.size() * self.window()
    }

    /// Its width over its height, which the reference leaves on the camera as the frame's size
    /// changes (`0x607c90` at `0x4f5b66`); `None` for an empty rect, which has none.
    pub fn aspect(&self) -> Option<f32> {
        let size = self.lens_size();
        (size != Vec2::ZERO).then(|| size.x / size.y)
    }

    /// The size the lens takes its aspect from (`0x607cfe`-`0x607d17`): [`Self::size`], and none
    /// for an empty rect, whose aspect is no number and which draws nothing.
    pub(super) fn lens_size(&self) -> Vec2 {
        if self.is_empty() {
            Vec2::ZERO
        } else {
            self.size()
        }
    }

    /// The pixels of a target of `size` the world is drawn into: the clamped rect as the device
    /// rounds a viewport (`0x6a99e0`), its corner first and its size from there.
    fn pixels(&self, size: UVec2) -> URect {
        let target = size.as_vec2();
        let min = (self.part.min * target + 0.5).trunc();
        let size = (self.part.max * target - min + 0.5).trunc();
        URect {
            min: min.as_uvec2(),
            max: min.as_uvec2() + size.as_uvec2(),
        }
    }

    /// The world camera's viewport in a target of `size` standing for the whole window, as the world
    /// render sets it (`0x4f905a`): `None` over all of it. A target smaller than the window keeps a
    /// pixel of a rect that has one.
    pub fn viewport(&self, size: UVec2) -> Option<Viewport> {
        if self.is_whole() || self.is_empty() {
            return None;
        }
        let at = self.pixels(size);
        let mut viewport = Viewport {
            physical_position: at.min,
            physical_size: at.size().max(UVec2::ONE),
            ..Default::default()
        };
        viewport.clamp_to_size(size);
        Some(viewport)
    }

    /// The ray `camera` casts through the window's point `cursor`: the point mapped into the
    /// clamped rect (`0x4f645c`-`0x4f6485`), refused outside it and taken on its edges (`0x4f6490`,
    /// `0x4f649d`, `0x4f64ac`, `0x4f64b9`). An empty rect, with no world in it, refuses every point:
    /// the reference refuses all but one on the edge a rect of no width or height collapsed to,
    /// whose 0 / 0 fails none of its tests, or between the swapped edges of a turned-round one.
    pub fn ray(&self, camera: &Camera, global: &GlobalTransform, cursor: Vec2) -> Option<Ray3d> {
        if self.is_empty() {
            return None;
        }
        let window = self.window();
        let within = (cursor / window - self.part.min) / self.part.size();
        if !(within.cmpge(Vec2::ZERO) & within.cmple(Vec2::ONE)).all() {
            return None;
        }
        // Into the camera's own viewport, exactly `cursor` where the rect and the target are the
        // window's.
        let view = camera.logical_viewport_rect()?;
        let own = (cursor - self.part.min * window) / self.part.size() * (view.size() / window)
            + view.min;
        camera.viewport_to_world(global, own).ok()
    }

    /// Where `camera` puts a world point in the window (`0x4f6d20`), inside the rect or not:
    /// `None` behind the near plane (`0x4f6db8`) and in an empty rect, whose lens has no aspect
    /// (`0x607d12`).
    pub fn project(&self, camera: &Camera, global: &GlobalTransform, world: Vec3) -> Option<Vec2> {
        if self.is_empty() {
            return None;
        }
        let mut ndc = camera.world_to_ndc(global, world)?;
        if !(0.0..=1.0).contains(&ndc.z) {
            return None;
        }
        ndc.y = -ndc.y;
        let within = (ndc.truncate() + Vec2::ONE) / 2.0;
        // Scaled by the clamped rect's size and put at its corner (`0x4f6e22`-`0x4f6e6c`).
        Some((within * self.part.size() + self.part.min) * self.window())
    }

    /// Whether the window's point `p` is in the frame's own rect, its edges included, not in the
    /// clamped one: the four tests behind `0x4f6e86`.
    pub fn holds(&self, p: Vec2) -> bool {
        let window = self.window();
        self.spans(p) && p.y >= self.frame.min.y * window.y && p.y <= self.frame.max.y * window.y
    }

    /// [`Self::holds`] across alone, the two of the four the world text reads (`0x7e7208`,
    /// `0x7e7210`).
    pub fn spans(&self, p: Vec2) -> bool {
        let width = self.window().x;
        p.x >= self.frame.min.x * width && p.x <= self.frame.max.x * width
    }

    /// The frame's own bottom left corner from the window's, y up: what a frame anchored to it is
    /// placed from.
    pub fn corner(&self) -> Vec2 {
        Vec2::new(self.frame.min.x, 1.0 - self.frame.max.y) * self.window()
    }
}

#[cfg(test)]
mod tests;
