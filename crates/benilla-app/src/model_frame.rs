//! A model frame's camera: the view whose scene the UI pass draws in place at the frame's
//! [`ModelSlot`] (`0x960240` -> `0x95fc30`), onto the UI's own target between the quads before and
//! after it, with no image of its own.
//!
//! The camera's render graph ([`InlineViewGraph`]) runs only its meshes' preprocess: Bevy extracts
//! it, prepares its view and depth and queues its phases, and the UI camera's main pass draws them
//! ([`benilla_world::inline_view`]). It targets the window with the UI camera's key (not HDR, no
//! MSAA), so its pipelines write the UI's target format; the scene's shaders already write gamma
//! bytes, as the UI composites.

use bevy::camera::primitives::Frustum;
use bevy::camera::visibility::{NoCpuCulling, RenderLayers};
use bevy::camera::{CameraOutputMode, MsaaWriteback, RenderTargetInfo, Viewport};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::prelude::*;
use bevy::render::camera::CameraRenderGraph;
use bevy::render::view::Msaa;
use bevy::window::{PrimaryWindow, Window};

use benilla_world::inline_view::InlineViewGraph;

use crate::ui_pass::ModelSlot;

/// Each model frame's rect this frame, in logical window px (y down), as the extract converted it:
/// the frame's camera aims at it ([`frame_viewport`]). Kept while the converted quads are, as the
/// pane geometry is.
#[derive(Resource, Default)]
pub(crate) struct ModelFrameRects(pub(crate) std::collections::HashMap<ModelSlot, Rect>);

/// Each model frame's effective alpha this frame, in `0..=1`: the frame's own alpha times its
/// inherited alpha (`0x95fb40`, `0x95fb57`..`0x95fb7b`), scaled (`0x95fb84`) into the model's
/// `+0x178` (`0x95fb8a`), which its animate folds into the model's `+0x19c` (`0x82f1ad`,
/// `0x82f288`) and `+0x198` (`0x82f26e`). Kept while the converted quads are, beside
/// [`ModelFrameRects`].
#[derive(Resource, Default)]
pub(crate) struct ModelFrameAlphas(pub(crate) std::collections::HashMap<ModelSlot, f32>);

/// A model frame view's pipeline key: not HDR, no MSAA, no tonemap or dither, the UI camera's.
/// The warm pass's twins spawn it too, so they compile what the frames draw with.
pub(crate) fn model_frame_shape() -> impl Bundle {
    (
        Camera3d::default(),
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        // The inline graph runs only the early preprocess node, with no indirect parameter pass.
        bevy::render::view::NoIndirectDrawing,
        // No Bevy light reaches a model frame, so skip the per-view cluster rebuild.
        bevy::light::cluster::ClusterConfig::None,
        // The frame draws its own scene, never the world's shadows.
        bevy::light::NoDirectionalLightCascades,
    )
}

/// A model frame camera's shape, inactive until its frame draws; the caller names its
/// [`crate::ui_pass::ModelSlotView`]. `order` only keeps cameras on the window distinct: the view draws inside the
/// UI camera's pass, not at its order.
pub(crate) fn model_frame_view(order: isize) -> impl Bundle {
    (
        // Depth clears on the view's first use: the frame's depth clear (`0x6813b0` at
        // `0x95ff0a`, mask 2), its colour kept.
        model_frame_shape(),
        CameraRenderGraph::new(InlineViewGraph),
        Camera {
            order,
            clear_color: ClearColorConfig::None,
            output_mode: CameraOutputMode::Skip,
            msaa_writeback: MsaaWriteback::Off,
            is_active: false,
            ..default()
        },
        // The scene is the frame's alone, on its own layer: its view culls nothing by frustum, so
        // its seen set is its layer's.
        NoCpuCulling,
    )
}

/// The frame's viewport: its rect in physical px, each edge clamped to the screen (`0x95fe13`,
/// `0x95fe37`, `0x95fe57`, `0x95fe77`), or `None` when the rect is empty and draws nothing
/// (`0x95fea2`, `0x95feb5`). The projection is not refitted to the clamp.
pub(crate) fn frame_viewport(rect: Rect, scale_factor: f32, screen: UVec2) -> Option<Viewport> {
    let screen = screen.as_vec2();
    let min = (rect.min * scale_factor).round().clamp(Vec2::ZERO, screen);
    let max = (rect.max * scale_factor).round().clamp(Vec2::ZERO, screen);
    let size = (max - min).max(Vec2::ZERO);
    (size.x >= 1.0 && size.y >= 1.0).then(|| Viewport {
        physical_position: min.as_uvec2(),
        physical_size: size.as_uvec2(),
        ..default()
    })
}

/// Point a model frame's camera at this frame's draw: on with its viewport while the frame draws,
/// off otherwise. Writes only on a change; whether it changed.
pub(crate) fn aim_frame(camera: &mut Camera, viewport: Option<Viewport>) -> bool {
    let active = viewport.is_some();
    let mut changed = false;
    if camera.is_active != active {
        camera.is_active = active;
        changed = true;
    }
    if let Some(v) = viewport {
        let same = camera.viewport.as_ref().is_some_and(|o| {
            o.physical_position == v.physical_position
                && o.physical_size == v.physical_size
                && o.depth == v.depth
        });
        if !same {
            camera.viewport = Some(v);
            changed = true;
        }
    }
    changed
}

// --- The frame's scene, set in the paint. ---

/// What Bevy's camera and frustum passes derive for a model scene's view the paint moved
/// (`0x4a8720`, after the passes): its lens fitted to its viewport, and its frustum. `target` is
/// its target's size now, `None` to keep the one it has.
pub(crate) fn fit_view(
    camera: &mut Camera,
    lens: &mut Projection,
    global: &GlobalTransform,
    frustum: &mut Frustum,
    target: Option<RenderTargetInfo>,
) {
    crate::pass_now::frame_camera(camera, lens, target);
    *frustum = crate::pass_now::frustum_of(lens, global);
}

/// What [`pose_scene_in`] reads: the views off the world's layer, and the frame's
/// window raster for a window-target view's target size.
type SceneNow = (
    Query<
        'static,
        'static,
        (
            &'static mut Camera,
            &'static mut Projection,
            &'static Transform,
            &'static mut GlobalTransform,
            &'static mut Frustum,
        ),
        With<RenderLayers>,
    >,
    Query<'static, 'static, &'static Window, With<PrimaryWindow>>,
    Option<Res<'static, crate::ui_script::UiPassState>>,
);

/// A window-target camera's target info from this frame's raster, so settling a view and its
/// render target are the same frame's window size (`pass_now::frame_camera`).
pub(crate) fn window_target(
    pass: Option<&crate::ui_script::UiPassState>,
    window: Option<&Window>,
) -> Option<RenderTargetInfo> {
    let raster = crate::ui_script::frame_raster(pass, window)?;
    Some(RenderTargetInfo {
        physical_size: raster.physical,
        scale_factor: raster.scale_factor,
    })
}

/// The model scenes the paint built or moved after Bevy's passes: each tree's transforms and
/// bounds set and its rigs posed, and each of `views` fitted ([`fit_view`]). What each view draws
/// is its whole layer (`0x823cb0` at `0x95ff49`), listed after the frame's last writer
/// ([`benilla_world::scene_draw::LayerFill`]).
pub(crate) fn pose_scene_in(world: &mut World, trees: &[Entity], views: &[Entity]) {
    for &tree in trees {
        let walked = crate::pass_now::place_tree_in(world, tree);
        benilla_world::rig_anim::repose_now(world, &walked);
    }
    benilla_world::held_state::with_held::<SceneNow, _>(world, |state, world| {
        let (mut cams, windows, pass) = state.get_mut(world);
        let target = window_target(pass.as_deref(), windows.single().ok());
        for &view in views {
            let Ok((mut cam, mut lens, local, mut global, mut frustum)) = cams.get_mut(view) else {
                continue;
            };
            global.set_if_neq(crate::pass_now::propagated(None, local));
            fit_view(&mut cam, &mut lens, &global, &mut frustum, target.clone());
        }
    });
    // The rigs posed above wrote palette rows after the world render's own publish (WorldWork::
    // Render runs before the UI steps): hand them to extraction now, so this frame's draw takes
    // the pose the camera settled against, as 12340 animates and draws a model frame's scene in
    // one call (`0x95fc30`: `0x821a20` at `0x95ff39`, `0x823cb0` at `0x95ff49`).
    benilla_world::rig_palette::publish_now(world);
}

/// [`pose_scene_in`] for one tree, queued on its root after the commands that build it.
pub(crate) fn pose_scene(mut root: EntityWorldMut) {
    let tree = root.id();
    root.world_scope(|world| pose_scene_in(world, &[tree], &[]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::visibility::{SetViewVisibility, VisibleEntities};

    const SCREEN: UVec2 = UVec2::new(1920, 1080);

    /// A frame inside the screen keeps its rect, scaled to physical px.
    #[test]
    fn a_frame_on_screen_is_its_rect_in_physical_px() {
        let v = frame_viewport(Rect::new(100.0, 50.0, 300.0, 250.0), 2.0, SCREEN).unwrap();
        assert_eq!(v.physical_position, UVec2::new(200, 100));
        assert_eq!(v.physical_size, UVec2::new(400, 400));
    }

    /// A frame over the screen's edge is clamped to it, as 12340 clamps each edge.
    #[test]
    fn a_frame_over_the_edge_is_clamped_to_the_screen() {
        let v = frame_viewport(Rect::new(-50.0, 1000.0, 150.0, 1200.0), 1.0, SCREEN).unwrap();
        assert_eq!(v.physical_position, UVec2::new(0, 1000));
        assert_eq!(v.physical_size, UVec2::new(150, 80));
    }

    /// A frame wholly off the screen, or with no area, draws nothing.
    #[test]
    fn a_frame_off_screen_or_empty_draws_nothing() {
        assert!(frame_viewport(Rect::new(2000.0, 0.0, 2100.0, 100.0), 1.0, SCREEN).is_none());
        assert!(frame_viewport(Rect::new(10.0, 10.0, 10.0, 90.0), 1.0, SCREEN).is_none());
    }

    /// A tile camera moved in the same frame is settled from its new local pose: its
    /// `GlobalTransform` and frustum match the new `Transform` inside the call.
    #[test]
    fn a_moved_view_settles_its_global_and_frustum_in_the_call() {
        use bevy::camera::PerspectiveProjection;
        let mut world = World::new();
        let local = Transform::from_xyz(3.0, 4.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y);
        let cam = world
            .spawn((
                Camera {
                    is_active: true,
                    ..default()
                },
                Projection::from(PerspectiveProjection {
                    fov: 1.0,
                    near: 0.1,
                    far: 50.0,
                    ..default()
                }),
                local,
                GlobalTransform::IDENTITY,
                Frustum::default(),
                RenderLayers::layer(3),
                VisibleEntities::default(),
            ))
            .id();
        pose_scene_in(&mut world, &[], &[cam]);
        let global = *world.get::<GlobalTransform>(cam).unwrap();
        assert_eq!(global, crate::pass_now::propagated(None, &local));
        let lens = world.get::<Projection>(cam).unwrap();
        let frustum = *world.get::<Frustum>(cam).unwrap();
        let expected = crate::pass_now::frustum_of(lens, &global);
        assert_eq!(format!("{frustum:?}"), format!("{expected:?}"));
    }

    /// Palette writes a render writer poses while settling a frame reach the render extract
    /// inside the same settle call (`publish_now`), so the skinned tile draws this frame's pose.
    #[test]
    fn pose_scene_publishes_palette_writes_in_the_call() {
        let mut world = World::new();
        world.init_resource::<benilla_world::rig_palette::RigPalettes>();
        benilla_world::rig_palette::init_rig_palette_extract(&mut world);
        {
            let mut palettes = world.resource_mut::<benilla_world::rig_palette::RigPalettes>();
            benilla_world::rig_palette::RigSkin::allocate_bones(
                &mut palettes,
                1,
                Handle::default(),
            )
            .expect("a free rig slot");
        }
        let unpublished = benilla_world::rig_palette::extract_table_generation(&world);
        pose_scene_in(&mut world, &[], &[]);
        let published = benilla_world::rig_palette::extract_table_generation(&world);
        assert_ne!(
            unpublished, published,
            "the slot table written after the world publish reached the extract in the call"
        );
    }

    /// A settled model-frame camera takes the window's current target size inside the call, so
    /// the viewport clamp, clip matrix and render target are one frame's window.
    #[test]
    fn a_settled_view_takes_the_windows_target_size_in_the_call() {
        use bevy::camera::PerspectiveProjection;
        let mut world = World::new();
        world.spawn((
            Window {
                resolution: UVec2::new(1200, 700).into(),
                ..default()
            },
            PrimaryWindow,
        ));
        let cam = world
            .spawn((
                model_frame_view(0),
                Projection::from(PerspectiveProjection {
                    fov: 1.0,
                    near: 0.1,
                    far: 50.0,
                    ..default()
                }),
                Transform::from_xyz(0.0, 0.0, 5.0),
                GlobalTransform::IDENTITY,
                Frustum::default(),
                RenderLayers::layer(3),
                VisibleEntities::default(),
            ))
            .id();
        {
            let mut camera = world.get_mut::<Camera>(cam).unwrap();
            camera.is_active = true;
            camera.computed.target_info = Some(RenderTargetInfo {
                physical_size: UVec2::new(1600, 900),
                scale_factor: 1.0,
            });
        }
        pose_scene_in(&mut world, &[], &[cam]);
        let info = world
            .get::<Camera>(cam)
            .unwrap()
            .computed
            .target_info
            .as_ref()
            .expect("target info");
        assert_eq!(
            info.physical_size,
            UVec2::new(1200, 700),
            "the camera's target is this frame's window, not the size it was born with"
        );
    }

    /// A model frame camera draws with no indirect parameters and takes no world shadow cascades.
    #[test]
    fn a_model_frame_camera_skips_indirect_drawing_and_world_shadow_cascades() {
        use bevy::camera::PerspectiveProjection;
        use bevy::ecs::system::RunSystemOnce;
        use bevy::light::{
            CascadeShadowConfig, Cascades, DirectionalLight, DirectionalLightShadowMap,
        };
        let mut world = World::new();
        let view = world
            .spawn((
                model_frame_view(0),
                bevy::camera::visibility::RenderLayers::layer(3),
                Projection::from(PerspectiveProjection::default()),
                GlobalTransform::IDENTITY,
            ))
            .id();
        assert!(
            world
                .entity(view)
                .contains::<bevy::render::view::NoIndirectDrawing>(),
            "the inline graph has no indirect parameter pass, so the view draws directly"
        );
        assert!(world
            .entity(view)
            .contains::<bevy::light::NoDirectionalLightCascades>());
        world.init_resource::<DirectionalLightShadowMap>();
        let light = world
            .spawn((
                Transform::IDENTITY,
                GlobalTransform::IDENTITY,
                DirectionalLight {
                    shadows_enabled: true,
                    ..default()
                },
                CascadeShadowConfig::default(),
                Cascades::default(),
                bevy::camera::primitives::CascadesFrusta::default(),
                Visibility::Visible,
            ))
            .id();
        world
            .get_mut::<ViewVisibility>(light)
            .unwrap()
            .set_visible();
        world.entity_mut(view).insert(Camera {
            is_active: true,
            ..default()
        });
        let world_view = world
            .spawn((
                Camera {
                    is_active: true,
                    ..default()
                },
                Projection::from(PerspectiveProjection::default()),
                GlobalTransform::IDENTITY,
            ))
            .id();
        world
            .run_system_once(bevy::light::cascade::build_directional_light_cascades)
            .expect("cascades build");
        let cascades = world
            .get::<Cascades>(light)
            .expect("the light has cascades");
        assert!(
            cascades.cascades.contains_key(&world_view),
            "an ordinary camera still takes world shadow cascades"
        );
        assert!(
            !cascades.cascades.contains_key(&view),
            "a model frame takes none"
        );
        world
            .run_system_once(bevy::light::update_directional_light_frusta)
            .expect("frusta update");
        let frusta = world
            .get::<bevy::camera::primitives::CascadesFrusta>(light)
            .expect("the light has frusta");
        assert!(frusta.frusta.contains_key(&world_view));
        assert!(
            !frusta.frusta.contains_key(&view),
            "and builds no shadow-caster frusta or visibility pass for it"
        );
    }

    /// The camera is on exactly while its frame draws, and keeps its last viewport when off.
    #[test]
    fn the_camera_is_on_while_its_frame_draws() {
        let mut camera = Camera {
            is_active: false,
            ..default()
        };
        let v = frame_viewport(Rect::new(0.0, 0.0, 10.0, 10.0), 1.0, SCREEN);
        aim_frame(&mut camera, v.clone());
        assert!(camera.is_active);
        assert_eq!(
            camera.viewport.as_ref().map(|v| v.physical_size),
            Some(UVec2::new(10, 10))
        );
        aim_frame(&mut camera, None);
        assert!(!camera.is_active);
        assert!(camera.viewport.is_some(), "the last viewport is kept");
    }
}
