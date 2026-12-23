//! Each helper against the Bevy pass it stands for: the helper sets the value, the pass then runs
//! on the same input, and the two agree.

use bevy::camera::primitives::{Aabb, Frustum};
use bevy::camera::visibility::{VisibilityPlugin, VisibilitySystems};
use bevy::camera::{
    Camera, ImageRenderTarget, PerspectiveProjection, Projection, RenderTarget, Viewport,
};
use bevy::ecs::system::RunSystemOnce;
use bevy::transform::{TransformPlugin, TransformSystems};

use super::*;

/// Bevy's transform, bounds and frustum passes, on their own.
fn pass_app() -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        TransformPlugin,
        VisibilityPlugin,
    ));
    app.init_asset::<Mesh>();
    app.add_systems(
        PostUpdate,
        bevy::camera::visibility::update_frusta.in_set(VisibilitySystems::UpdateFrusta),
    );
    app
}

fn tf(x: f32, y: f32, z: f32, yaw: f32, scale: f32) -> Transform {
    Transform {
        translation: Vec3::new(x, y, z),
        rotation: Quat::from_rotation_y(yaw) * Quat::from_rotation_x(yaw * 0.5),
        scale: Vec3::splat(scale),
    }
}

/// The subtree's propagated transforms equal the transform pass's for the same locals.
#[test]
fn the_pose_walk_matches_the_transform_pass() {
    let mut app = pass_app();
    let world = app.world_mut();
    let root = world.spawn(tf(1.0, 2.0, 3.0, 0.3, 1.0)).id();
    let child = world
        .spawn((tf(0.5, -1.0, 0.0, 1.1, 2.0), ChildOf(root)))
        .id();
    let leaf = world
        .spawn((tf(0.0, 0.0, 4.0, -0.7, 0.5), ChildOf(child)))
        .id();
    let other = world
        .spawn((tf(9.0, 0.0, 0.0, 0.2, 1.0), ChildOf(root)))
        .id();
    app.update();
    // The writer moves the root and the leaf after the pass.
    let world = app.world_mut();
    *world.get_mut::<Transform>(root).unwrap() = tf(-4.0, 0.5, 7.0, 2.0, 1.5);
    *world.get_mut::<Transform>(leaf).unwrap() = tf(1.0, 1.0, 1.0, 0.1, 3.0);
    place_tree_in(world, root);
    let ours: Vec<GlobalTransform> = [root, child, leaf, other]
        .iter()
        .map(|e| *app.world().get::<GlobalTransform>(*e).unwrap())
        .collect();
    app.update();
    for (e, mine) in [root, child, leaf, other].iter().zip(ours) {
        assert_eq!(mine, *app.world().get::<GlobalTransform>(*e).unwrap());
    }
}

/// Bevy's camera pass on its own, with the image targets it sizes from.
fn camera_app() -> App {
    let mut app = pass_app();
    app.init_asset::<Image>()
        .init_resource::<bevy::render::texture::ManualTextureViews>()
        .add_message::<bevy::window::WindowResized>()
        .add_message::<bevy::window::WindowCreated>()
        .add_message::<bevy::window::WindowScaleFactorChanged>()
        .add_systems(
            PostUpdate,
            bevy::render::camera::camera_system
                .before(VisibilitySystems::UpdateFrusta)
                .after(TransformSystems::Propagate),
        );
    app
}

fn target(app: &mut App, w: u32, h: u32) -> Handle<Image> {
    app.world_mut()
        .resource_mut::<Assets<Image>>()
        .add(crate::portrait::new_target_image_sized(w, h))
}

/// A camera whose projection, viewport, target and pose move after the camera pass: its clip
/// matrix, target size, fitted projection and frustum equal the passes' own.
#[test]
fn the_camera_frame_matches_the_camera_and_frustum_passes() {
    let mut app = camera_app();
    let first = target(&mut app, 512, 512);
    let second = target(&mut app, 300, 200);
    let cam = app
        .world_mut()
        .spawn((
            Camera::default(),
            RenderTarget::Image(first.into()),
            Projection::from(PerspectiveProjection {
                fov: 0.6,
                ..default()
            }),
            tf(0.0, 1.0, 5.0, 0.2, 1.0),
            Frustum::default(),
        ))
        .id();
    app.update();
    let world = app.world_mut();
    {
        let mut e = world.entity_mut(cam);
        e.insert(RenderTarget::Image(ImageRenderTarget {
            handle: second.clone(),
            scale_factor: 1.25,
        }));
        let mut camera = e.get_mut::<Camera>().unwrap();
        // Past the target: the pass clamps it.
        camera.viewport = Some(Viewport {
            physical_position: UVec2::new(40, 20),
            physical_size: UVec2::new(400, 120),
            ..default()
        });
        *e.get_mut::<Projection>().unwrap() = Projection::from(PerspectiveProjection {
            fov: 1.1,
            near: 0.02,
            far: 100.0,
            ..default()
        });
        *e.get_mut::<Transform>().unwrap() = tf(3.0, -2.0, 1.0, 1.4, 1.0);
    }
    world
        .run_system_once(
            move |images: Res<Assets<Image>>,
                  mut cams: Query<(
                &mut Camera,
                &mut Projection,
                &RenderTarget,
                &Transform,
                &mut GlobalTransform,
                &mut Frustum,
            )>| {
                let (mut camera, mut projection, target, local, mut global, mut frustum) =
                    cams.get_mut(cam).unwrap();
                *global = propagated(None, local);
                frame_camera(&mut camera, &mut projection, target_info(target, &images));
                *frustum = frustum_of(&projection, &global);
            },
        )
        .unwrap();
    let snap = |w: &World| {
        let e = w.entity(cam);
        let c = e.get::<Camera>().unwrap();
        let Projection::Perspective(p) = e.get::<Projection>().unwrap() else {
            unreachable!()
        };
        let f = e.get::<Frustum>().unwrap();
        (
            c.computed.clip_from_view,
            c.computed
                .target_info
                .clone()
                .map(|t| (t.physical_size, t.scale_factor)),
            c.viewport
                .clone()
                .map(|v| (v.physical_position, v.physical_size)),
            p.aspect_ratio,
            f.half_spaces.map(|h| h.normal_d()),
        )
    };
    let ours = snap(app.world());
    // The image's load event marks it changed for the pass, as a retarget does.
    app.update();
    assert_eq!(ours, snap(app.world()));
}

/// A camera targeting the primary window takes a resolution written straight into the `Window`
/// resource on the next update, with no `WindowResized` message: the camera pass and the window
/// are one frame's size.
#[test]
fn a_window_camera_takes_a_resolution_written_straight_into_the_window() {
    use bevy::window::{PrimaryWindow, Window};
    let mut app = camera_app();
    let win = app
        .world_mut()
        .spawn((
            Window {
                resolution: UVec2::new(1600, 900).into(),
                ..default()
            },
            PrimaryWindow,
        ))
        .id();
    let cam = app
        .world_mut()
        .spawn((
            Camera::default(),
            RenderTarget::default(),
            Projection::from(PerspectiveProjection::default()),
        ))
        .id();
    app.update();
    let size = |app: &App| {
        app.world()
            .entity(cam)
            .get::<Camera>()
            .and_then(|c| c.computed.target_info.as_ref().map(|t| t.physical_size))
    };
    assert_eq!(size(&app), Some(UVec2::new(1600, 900)));
    app.world_mut()
        .entity_mut(win)
        .get_mut::<Window>()
        .unwrap()
        .resolution
        .set(1200.0, 700.0);
    app.update();
    assert_eq!(
        size(&app),
        Some(UVec2::new(1200, 700)),
        "the window's own size moves the camera's target with no resize message"
    );
}

/// A subtree spawned after the passes and placed: its transforms and bounds equal the passes' own.
#[test]
fn a_placed_spawn_matches_the_passes() {
    let mut app = pass_app();
    let mesh = app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Cuboid::new(1.0, 2.0, 3.0));
    let parent = app.world_mut().spawn(tf(0.0, 0.0, 1.0, 0.4, 1.0)).id();
    app.update();
    let spawned = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            let root = commands
                .spawn((
                    tf(0.5, 0.0, 0.0, 0.1, 1.0),
                    Visibility::Inherited,
                    ChildOf(parent),
                ))
                .id();
            let a = commands
                .spawn((
                    Mesh3d(mesh.clone()),
                    tf(0.0, 1.0, 0.0, 0.3, 2.0),
                    ChildOf(root),
                ))
                .id();
            let b = commands
                .spawn((
                    Mesh3d(mesh.clone()),
                    tf(90.0, 0.0, 0.0, 0.0, 1.0),
                    ChildOf(root),
                ))
                .id();
            let c = commands
                .spawn((
                    Mesh3d(mesh.clone()),
                    Transform::default(),
                    Visibility::Hidden,
                    ChildOf(root),
                ))
                .id();
            commands.entity(root).queue(place);
            [root, a, b, c]
        })
        .unwrap();
    let snap = |w: &World| {
        spawned
            .iter()
            .map(|e| {
                let n = w.entity(*e);
                (
                    *n.get::<GlobalTransform>().unwrap(),
                    n.get::<Aabb>().copied(),
                )
            })
            .collect::<Vec<_>>()
    };
    let ours = snap(app.world());
    app.update();
    assert_eq!(ours, snap(app.world()));
}
