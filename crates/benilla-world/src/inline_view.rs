//! A 3D view drawn inside a 2D view's main pass: a UI model frame's scene. 12340 draws a model
//! frame (`0x95fc30`, queued by `0x960240` from the strata batches in the UI render `0x495410`)
//! onto the back buffer between the UI quads before and after it: the viewport set to the frame's
//! rect (`0x681f60` at `0x95feef`), depth cleared (`0x6813b0` at `0x95ff0a`, mask 2), the scene
//! drawn, the viewport put back (`0x95ffb8`). It never switches render target.
//!
//! Such a view's camera runs [`InlineViewGraph`], which runs only Bevy's per-view mesh preprocess:
//! Bevy extracts it, culls, prepares its view and depth and queues its phases, and the host 2D
//! view's main pass draws them at [`InlineView::after_key`] into its own colour target.

use bevy::core_pipeline::core_3d::{AlphaMask3d, Opaque3d, Transparent3d};
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_graph::RenderSubGraph;
use bevy::render::render_phase::{ViewBinnedRenderPhases, ViewSortedRenderPhases};
use bevy::render::render_resource::{RenderPassColorAttachment, RenderPassDescriptor, StoreOp};
use bevy::render::renderer::RenderContext;
use bevy::render::view::{ExtractedView, ViewDepthTexture};
use std::sync::Arc;

/// The render graph of an inline view's camera: its meshes' per-view preprocess alone, as its draw
/// is its host pass's.
#[derive(Debug, Hash, PartialEq, Eq, Clone, RenderSubGraph)]
pub struct InlineViewGraph;

/// The 3D views a 2D view's main pass draws between its phase items, ascending by key. A
/// render-world component on the host view, shared by every host view this frame.
#[derive(Component, Default, Clone)]
pub struct InlineViews(pub Arc<Vec<InlineView>>);

/// One 3D view drawn inside a 2D main pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineView {
    /// Drawn after every phase item whose sort key is at most this, before the rest.
    pub after_key: f32,
    /// The 3D view's render-world entity.
    pub view: Entity,
}

/// How many of `keys` (ascending) a break at `after_key` draws before it.
pub fn items_before(keys: impl Iterator<Item = f32>, after_key: f32) -> usize {
    keys.take_while(|k| *k <= after_key).count()
}

/// Whether a segment from `next` to `end` opens a render pass: it has items to draw, or it is
/// segment 0 with the ground to draw. An empty segment draws nothing and opens no pass.
pub fn segment_opens_pass(next: usize, end: usize, segment: usize, ground: bool) -> bool {
    end > next || (segment == 0 && ground)
}

/// Draw `view`'s opaque, alpha-mask and transparent phases into `color` at its viewport, over a
/// depth cleared for it (`0x95fc30`). A view not prepared this frame draws nothing.
pub fn draw_inline_view<'w>(
    render_context: &mut RenderContext<'w>,
    color: RenderPassColorAttachment<'w>,
    world: &'w World,
    view: Entity,
) {
    let Ok(entity) = world.get_entity(view) else {
        return;
    };
    let (Some(camera), Some(extracted), Some(depth)) = (
        entity.get::<ExtractedCamera>(),
        entity.get::<ExtractedView>(),
        entity.get::<ViewDepthTexture>(),
    ) else {
        return;
    };
    let id = &extracted.retained_view_entity;
    let opaque = world
        .get_resource::<ViewBinnedRenderPhases<Opaque3d>>()
        .and_then(|p| p.get(id));
    let alpha_mask = world
        .get_resource::<ViewBinnedRenderPhases<AlphaMask3d>>()
        .and_then(|p| p.get(id));
    let transparent = world
        .get_resource::<ViewSortedRenderPhases<Transparent3d>>()
        .and_then(|p| p.get(id));
    let diagnostics = render_context.diagnostic_recorder();
    // Depth is the frame's own, cleared on this first use (`Camera3dDepthLoadOp::Clear`) and read
    // by nothing after.
    let mut pass = render_context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("inline_view_3d"),
        color_attachments: &[Some(color)],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Discard)),
        timestamp_writes: None,
        occlusion_query_set: None,
    });
    let span = diagnostics.pass_span(&mut pass, "inline_view_3d");
    if let Some(viewport) = camera.viewport.as_ref() {
        pass.set_camera_viewport(viewport);
    }
    if let Some(phase) = opaque.filter(|p| !p.is_empty()) {
        if let Err(err) = phase.render(&mut pass, world, view) {
            error!("inline view: opaque phase {err:?}");
        }
    }
    if let Some(phase) = alpha_mask.filter(|p| !p.is_empty()) {
        if let Err(err) = phase.render(&mut pass, world, view) {
            error!("inline view: alpha-mask phase {err:?}");
        }
    }
    if let Some(phase) = transparent.filter(|p| !p.items.is_empty()) {
        if let Err(err) = phase.render(&mut pass, world, view) {
            error!("inline view: transparent phase {err:?}");
        }
    }
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A break draws every item at or under its key first, so a frame shares the order of the
    /// segment it follows.
    #[test]
    fn a_break_splits_the_items_after_its_key() {
        let keys = [0.0_f32, 1.0, 2.0, 3.0];
        assert_eq!(items_before(keys.iter().copied(), -1.0), 0);
        assert_eq!(items_before(keys.iter().copied(), 0.0), 1);
        assert_eq!(items_before(keys.iter().copied(), 1.5), 2);
        assert_eq!(items_before(keys.iter().copied(), 3.0), 4);
    }

    /// A segment with items opens a pass; an empty one skips it, except segment 0 for the ground.
    #[test]
    fn an_empty_segment_skips_its_pass_except_the_ground() {
        assert!(segment_opens_pass(0, 1, 0, false));
        assert!(!segment_opens_pass(1, 1, 1, false));
        assert!(segment_opens_pass(0, 0, 0, true), "the ground draws here");
        assert!(!segment_opens_pass(0, 0, 1, true), "only segment 0");
        assert!(segment_opens_pass(0, 1, 1, false));
    }
}
