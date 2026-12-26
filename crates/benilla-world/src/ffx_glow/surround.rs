//! The black about a world drawn in part of its target. The reference clears the whole screen black
//! ahead of such a world (`0x4f8f7e`), and the scene's own clear takes the viewport alone
//! (`0x79ab9a`); ours takes the whole target, so the rest of it is drawn black behind the scene and
//! ahead of the effect, which reads it (`0x8c1069`).

use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_resource::*;
use bevy::render::renderer::RenderContext;

/// What of its target `camera` leaves outside its viewport under its own clear: nothing for a view
/// over all of it, or for one whose own clear is its surround, as the glue scene's (`0x4e61ad`).
pub(super) fn strips(camera: &ExtractedCamera) -> Vec<URect> {
    let (Some(viewport), Some(size), ClearColorConfig::Default) = (
        &camera.viewport,
        camera.physical_target_size,
        &camera.clear_color,
    ) else {
        return Vec::new();
    };
    let at = viewport.physical_position;
    around(at, at + viewport.physical_size, size)
}

/// The target outside `min` to `max`: above and below it across the whole target, then the sides
/// between.
fn around(min: UVec2, max: UVec2, size: UVec2) -> Vec<URect> {
    [
        (UVec2::ZERO, UVec2::new(size.x, min.y)),
        (UVec2::new(0, max.y), size),
        (UVec2::new(0, min.y), UVec2::new(min.x, max.y)),
        (UVec2::new(max.x, min.y), UVec2::new(size.x, max.y)),
    ]
    .into_iter()
    .filter(|(min, max)| min.cmplt(*max).all())
    .map(|(min, max)| URect { min, max })
    .collect()
}

/// Draws `strips` of `view` black.
pub(super) fn draw(
    context: &mut RenderContext,
    pipeline: &RenderPipeline,
    view: &TextureView,
    strips: &[URect],
) {
    const LABEL: &str = "world_surround";
    let diagnostics = context.diagnostic_recorder();
    let mut pass = context
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some(LABEL),
            color_attachments: &[Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
    let span = diagnostics.pass_span(&mut pass, LABEL);
    pass.set_pipeline(pipeline);
    for strip in strips {
        let size = strip.size();
        pass.set_scissor_rect(strip.min.x, strip.min.y, size.x, size.y);
        pass.draw(0..3, 0..1);
    }
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::{CameraOutputMode, MsaaWriteback, Viewport};
    use bevy::render::render_graph::RenderSubGraph;

    const SIZE: UVec2 = UVec2::new(16, 9);

    fn camera(viewport: Option<URect>, clear_color: ClearColorConfig) -> ExtractedCamera {
        ExtractedCamera {
            target: None,
            physical_viewport_size: None,
            physical_target_size: Some(SIZE),
            viewport: viewport.map(|r| Viewport {
                physical_position: r.min,
                physical_size: r.size(),
                ..default()
            }),
            render_graph: bevy::core_pipeline::core_3d::graph::Core3d.intern(),
            order: 0,
            output_mode: CameraOutputMode::Skip,
            msaa_writeback: MsaaWriteback::Off,
            clear_color,
            sorted_camera_index_for_target: 0,
            exposure: 1.0,
            hdr: true,
        }
    }

    /// Every pixel outside the world's viewport once, and none inside it.
    #[test]
    fn all_but_the_worlds_viewport_is_black() {
        for inner in [
            URect::new(3, 2, 10, 7),
            URect::new(0, 0, 8, 9),
            URect::new(8, 0, 16, 9),
            URect::new(0, 3, 16, 9),
            URect::new(15, 8, 16, 9),
        ] {
            let strips = strips(&camera(Some(inner), ClearColorConfig::Default));
            for (x, y) in (0..SIZE.x).flat_map(|x| (0..SIZE.y).map(move |y| (x, y))) {
                let within =
                    |r: &URect| (r.min.x..r.max.x).contains(&x) && (r.min.y..r.max.y).contains(&y);
                let drawn = strips.iter().filter(|r| within(r)).count();
                assert_eq!(
                    drawn,
                    usize::from(!within(&inner)),
                    "({x}, {y}) of {inner:?}"
                );
            }
        }
    }

    /// The stock world, over all of its target, draws no surround, and neither does a pillarboxed
    /// glue scene, whose own clear is black.
    #[test]
    fn a_whole_world_and_a_glue_scene_draw_no_surround() {
        let part = Some(URect::new(3, 2, 10, 7));
        let whole = Some(URect::new(0, 0, SIZE.x, SIZE.y));
        assert_eq!(strips(&camera(None, ClearColorConfig::Default)), []);
        assert_eq!(strips(&camera(whole, ClearColorConfig::Default)), []);
        let black = ClearColorConfig::Custom(Color::BLACK);
        assert_eq!(strips(&camera(part, black)), []);
    }
}
