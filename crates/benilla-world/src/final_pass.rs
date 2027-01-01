//! Where a colour lane's final pass lands, for the FFXGlow combine ([`crate::ffx_glow`]) and the UI
//! gamma decode (`benilla_app::ui_host::gamma`). A [`CameraOutputMode::Write`] camera keeps bevy's
//! ping-pong and `upscaling` blit, which honours a bake's clear colour and viewport; a
//! [`CameraOutputMode::Skip`] camera's final pass renders straight into the target, in its format,
//! clearing it rather than loading it, since the fullscreen triangle covers the viewport either
//! way. A world view the UI camera claims (`ffx_glow::FfxBackdrop`) resolves none: its combine is
//! the first draw of that camera's main pass. A `Skip` camera whose final pass never ran presents
//! a target nothing wrote, which is why `$WOW_NO_FFX` keeps the combine.

use bevy::camera::{CameraOutputMode, Viewport};
use bevy::color::LinearRgba;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::{
    BindGroup, Operations, RenderPassColorAttachment, TextureFormat, TextureView, TextureViewId,
};
use bevy::render::view::ViewTarget;
use std::sync::{Mutex, PoisonError};

/// One final pass's source and destination for one view: [`Self::format`] at prepare for the
/// pipeline, [`Self::resolve`] in the node for the pass.
pub struct FinalPassTarget<'a> {
    /// The finished main texture the pass reads.
    pub source: &'a TextureView,
    /// The output texture (`Skip`) or the other main texture (`Write`).
    pub destination: RenderPassColorAttachment<'a>,
    /// A `Skip` camera's viewport, as the pass's scissor; `None` covers the whole target.
    pub scissor: Option<&'a Viewport>,
}

impl<'a> FinalPassTarget<'a> {
    /// The format the final pass renders in, which its pipeline is specialised on.
    pub fn format(output_mode: &CameraOutputMode, target: &ViewTarget) -> TextureFormat {
        match output_mode {
            CameraOutputMode::Skip => target.out_texture_view_format(),
            CameraOutputMode::Write { .. } => target.main_texture_format(),
        }
    }

    /// The format of a `Skip` camera's output through its plain view, which writes the bytes a pass
    /// returns with no sRGB conversion; `None` where the output has none and the pass must decode.
    pub fn plain_format(
        output_mode: &CameraOutputMode,
        target: &ViewTarget,
    ) -> Option<TextureFormat> {
        match output_mode {
            CameraOutputMode::Skip => target.out_texture_plain_format(),
            CameraOutputMode::Write { .. } => None,
        }
    }

    /// [`Self::resolve`] into the plain view where [`Self::plain_format`] has one.
    pub fn resolve_plain(camera: &'a ExtractedCamera, target: &'a ViewTarget) -> Self {
        if Self::plain_format(&camera.output_mode, target).is_some() {
            if let Some(destination) = target.out_texture_plain_attachment(Some(LinearRgba::NONE)) {
                return Self {
                    source: target.main_texture_view(),
                    destination,
                    scissor: camera.viewport.as_ref(),
                };
            }
        }
        Self::resolve(camera, target)
    }

    /// Resolve a view's final pass target. Call once per view per frame: the `Write` arm takes the
    /// view's post-process write, which flips the main texture.
    pub fn resolve(camera: &'a ExtractedCamera, target: &'a ViewTarget) -> Self {
        match camera.output_mode {
            CameraOutputMode::Skip => Self {
                source: target.main_texture_view(),
                destination: target.out_texture_color_attachment(Some(LinearRgba::NONE)),
                scissor: camera.viewport.as_ref(),
            },
            CameraOutputMode::Write { .. } => {
                let post = target.post_process_write();
                Self {
                    source: post.source,
                    destination: RenderPassColorAttachment {
                        view: post.destination,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations::default(),
                    },
                    scissor: None,
                }
            }
        }
    }

    /// The pass's scissor rect, `(x, y, width, height)` in physical pixels.
    pub fn scissor_rect(&self) -> Option<(u32, u32, u32, u32)> {
        self.scissor.map(|viewport| {
            (
                viewport.physical_position.x,
                viewport.physical_position.y,
                viewport.physical_size.x,
                viewport.physical_size.y,
            )
        })
    }
}

/// A pass's bind groups by the main texture they read, kept from frame to frame. A view reads one
/// or two of them in turn; a resize or a new sample count replaces them, and an entry that
/// [`IDLE_LOOKUPS`] lookups in a row passed over goes, so none holds a texture no longer drawn.
pub struct SourceBinds<K = TextureViewId, V = BindGroup>(Mutex<Vec<SourceBind<K, V>>>);

/// How many lookups an entry of [`SourceBinds`] outlives its last use by.
const IDLE_LOOKUPS: u8 = 4;

struct SourceBind<K, V> {
    source: K,
    bind: V,
    idle: u8,
}

impl<K, V> Default for SourceBinds<K, V> {
    fn default() -> Self {
        Self(Mutex::new(Vec::new()))
    }
}

impl<K: PartialEq, V: Clone> SourceBinds<K, V> {
    /// The bind group that reads `source`, built by `build` the first time it is asked for.
    pub fn get_or_insert(&self, source: K, build: impl FnOnce() -> V) -> V {
        let mut binds = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        binds.retain_mut(|b| {
            b.idle = if b.source == source { 0 } else { b.idle + 1 };
            b.idle < IDLE_LOOKUPS
        });
        if let Some(found) = binds.iter().find(|b| b.source == source) {
            return found.bind.clone();
        }
        let bind = build();
        binds.push(SourceBind {
            source,
            bind: bind.clone(),
            idle: 0,
        });
        bind
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bind group holds its texture, so one of a size the window no longer has must go.
    #[test]
    fn a_bind_group_is_kept_while_its_texture_is_read_and_dropped_after() {
        let binds = SourceBinds::<u32, u32>::default();
        let built = std::cell::Cell::new(0);
        let get = |source: u32| {
            binds.get_or_insert(source, || {
                built.set(built.get() + 1);
                source * 10
            })
        };
        for _ in 0..50 {
            assert_eq!((get(1), get(2)), (10, 20), "a view that reads two in turn");
        }
        assert_eq!(built.get(), 2);

        for _ in 0..50 {
            assert_eq!(get(3), 30, "after a resize");
        }
        assert_eq!(built.get(), 3);
        assert_eq!(binds.0.lock().unwrap().len(), 1, "the old size's are gone");
    }
}
