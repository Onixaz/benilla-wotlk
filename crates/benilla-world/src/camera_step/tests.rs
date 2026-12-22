//! The camera steps against Bevy's `camera_system` and `update_frusta`: the step sets a camera, the
//! passes then derive the same camera from the same input, and the two agree.

use bevy::camera::visibility::update_frusta;
use bevy::camera::{SubCameraView, Viewport};
use bevy::ecs::system::RunSystemOnce;
use bevy::render::camera::camera_system;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::transform::TransformPlugin;
use bevy::window::{WindowCreated, WindowResized, WindowScaleFactorChanged};

use super::*;
use crate::schedule::{order_stages, WorldStage};

/// The camera steps on a 1600×900 window, with neither of Bevy's camera passes scheduled.
fn step_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin));
    app.init_asset::<Image>()
        .init_resource::<ViewDistance>()
        .init_resource::<bevy::render::texture::ManualTextureViews>()
        .add_message::<WindowResized>()
        .add_message::<WindowCreated>()
        .add_message::<WindowScaleFactorChanged>();
    order_stages(&mut app);
    plugin(&mut app);
    app.world_mut().spawn((
        Window {
            resolution: UVec2::new(1600, 900).into(),
            ..default()
        },
        PrimaryWindow,
    ));
    app
}

/// The world camera over the whole window.
fn world_camera(app: &mut App) -> Entity {
    app.world_mut()
        .spawn((
            Camera3d::default(),
            WorldCamera,
            FullWindowView,
            Projection::from(PerspectiveProjection {
                fov: 0.9,
                far: 500.0,
                ..default()
            }),
            Transform::from_xyz(3.0, -2.0, 1.0).looking_to(Vec3::X, Vec3::Y),
        ))
        .id()
}

/// What the passes derive for a camera.
type Derived = (
    Option<(UVec2, f32)>,
    Option<(UVec2, UVec2)>,
    Mat4,
    Mat4,
    [Vec4; 6],
);

fn derived(world: &World, cam: Entity) -> Derived {
    let camera = world.get::<Camera>(cam).unwrap();
    (
        camera
            .computed
            .target_info
            .as_ref()
            .map(|t| (t.physical_size, t.scale_factor)),
        camera
            .viewport
            .as_ref()
            .map(|v| (v.physical_position, v.physical_size)),
        world.get::<Projection>(cam).unwrap().get_clip_from_view(),
        camera.computed.clip_from_view,
        world
            .get::<Frustum>(cam)
            .unwrap()
            .half_spaces
            .map(|h| h.normal_d()),
    )
}

/// `cam` as it stands is what Bevy's passes derive from it: a system run once sees every camera
/// changed, so both passes derive the whole of it again.
#[track_caller]
fn assert_set(app: &mut App, cam: Entity, case: &str) -> Derived {
    let ours = derived(app.world(), cam);
    let run: Result<Result<(), BevyError>, _> = app.world_mut().run_system_once(camera_system);
    run.unwrap().unwrap();
    app.world_mut().run_system_once(update_frusta).unwrap();
    assert_eq!(ours, derived(app.world(), cam), "{case}");
    ours
}

fn window(app: &mut App) -> Mut<'_, Window> {
    let world = app.world_mut();
    let entity = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(world)
        .unwrap();
    world.get_mut::<Window>(entity).unwrap()
}

/// A camera is whole on the frame it is spawned, ahead of any step that moves it.
#[test]
fn a_spawned_camera_is_whole_at_once() {
    let mut app = step_app();
    let cam = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            Transform::from_xyz(1.0, 2.0, 3.0).looking_to(Vec3::X, Vec3::Y),
        ))
        .id();
    let got = assert_set(&mut app, cam, "spawned on the window");
    assert_eq!(got.0, Some((UVec2::new(1600, 900), 1.0)));
    let global = app.world().get::<GlobalTransform>(cam).unwrap();
    assert_eq!(global.translation(), Vec3::new(1.0, 2.0, 3.0));

    let image = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(image(300, 200));
    let cam = app
        .world_mut()
        .spawn((Camera2d, RenderTarget::Image(image.into())))
        .id();
    let got = assert_set(&mut app, cam, "spawned on an image");
    assert_eq!(got.0, Some((UVec2::new(300, 200), 1.0)));
}

fn image(w: u32, h: u32) -> Image {
    Image::new_fill(
        Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0; 4],
        TextureFormat::Rgba8UnormSrgb,
        default(),
    )
}

/// The world camera over the window, through each input its lens, viewport and frustum take: one
/// frame after each change it is what the passes derive.
#[test]
fn the_window_cameras_steps_match_the_camera_and_frustum_passes() {
    let mut app = step_app();
    let cam = world_camera(&mut app);
    app.update();
    let mut last = assert_set(&mut app, cam, "at rest");
    type Change = fn(&mut App, Entity);
    let changes: [(&str, Change); 9] = [
        ("a resize through the event", |app, _| {
            window(app).resolution.set(1200.0, 700.0);
            let world = app.world_mut();
            let entity = world
                .query_filtered::<Entity, With<PrimaryWindow>>()
                .single(world)
                .unwrap();
            world.write_message(WindowResized {
                window: entity,
                width: 1200.0,
                height: 700.0,
            });
        }),
        ("a resolution written into the window", |app, _| {
            window(app).resolution.set(900.0, 900.0);
        }),
        ("a scale factor", |app, _| {
            window(app).resolution.set_scale_factor(1.5);
        }),
        ("a field of view", |app, cam| {
            if let Projection::Perspective(p) =
                &mut *app.world_mut().get_mut::<Projection>(cam).unwrap()
            {
                p.fov = 0.4;
            }
        }),
        ("a near plane", |app, _| {
            app.world_mut().resource_mut::<ViewDistance>().nearclip = 0.3;
        }),
        ("a viewport past the target", |app, cam| {
            app.world_mut().get_mut::<Camera>(cam).unwrap().viewport = Some(Viewport {
                physical_position: UVec2::new(40, 20),
                physical_size: UVec2::new(9000, 120),
                ..default()
            });
        }),
        ("a viewport changed", |app, cam| {
            app.world_mut().get_mut::<Camera>(cam).unwrap().viewport = Some(Viewport {
                physical_position: UVec2::new(10, 20),
                physical_size: UVec2::new(300, 500),
                ..default()
            });
        }),
        ("a sub view", |app, cam| {
            app.world_mut()
                .get_mut::<Camera>(cam)
                .unwrap()
                .sub_camera_view = Some(SubCameraView {
                full_size: UVec2::new(600, 1000),
                offset: Vec2::new(300.0, 0.0),
                size: UVec2::new(300, 500),
            });
        }),
        ("a pose", |app, cam| {
            *app.world_mut().get_mut::<Transform>(cam).unwrap() =
                Transform::from_xyz(-9.0, 4.0, 2.0);
        }),
    ];
    for (case, change) in changes {
        change(&mut app, cam);
        app.update();
        let set = assert_set(&mut app, cam, case);
        assert_ne!(set, last, "{case} moves the camera's values");
        last = set;
    }
}

/// An image target's size is the image's now, resized in place or swapped, at its own scale.
#[test]
fn an_image_targets_size_is_the_images_now() {
    let mut app = step_app();
    let handle = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(image(64, 64));
    let cam = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            RenderTarget::Image(handle.clone().into()),
        ))
        .id();
    app.world_mut()
        .resource_mut::<Assets<Image>>()
        .get_mut(&handle)
        .unwrap()
        .resize(Extent3d {
            width: 320,
            height: 100,
            depth_or_array_layers: 1,
        });
    let info = target_in(app.world_mut(), cam);
    app.world_mut()
        .run_system_once(
            move |mut cams: Query<(
                &mut Camera,
                &mut Projection,
                &GlobalTransform,
                &mut Frustum,
            )>| {
                for (mut camera, mut lens, global, mut frustum) in &mut cams {
                    keep_camera(&mut camera, &mut lens, global, &mut frustum, info.clone());
                }
            },
        )
        .unwrap();
    let got = assert_set(&mut app, cam, "an image target resized");
    assert_eq!(got.0, Some((UVec2::new(320, 100), 1.0)));
}

/// The world camera as an `Update` reader behind [`CameraPoseSet`] saw it.
#[derive(Resource, Default)]
struct Seen(Vec3, Mat4);

fn read_the_camera(
    cam: Query<(&GlobalTransform, &Camera), With<WorldCamera>>,
    mut seen: ResMut<Seen>,
) {
    for (g, c) in &cam {
        *seen = Seen(g.translation(), c.clip_from_view());
    }
}

/// [`CameraPoseSet`]'s contract: a reader ordered after it in `Update` sees this frame's teleport
/// snap, field of view, near plane and world rect, as the world update sets them (`0x4fa812`).
#[test]
fn a_reader_after_the_pose_set_sees_this_frames_camera() {
    fn snap_the_camera(mut cam: Query<(&mut Transform, &mut Projection), With<WorldCamera>>) {
        for (mut t, mut lens) in &mut cam {
            t.translation = Vec3::new(500.0, 0.0, 0.0);
            if let Projection::Perspective(p) = &mut *lens {
                p.fov = 0.5;
            }
        }
    }
    let mut app = step_app();
    app.init_resource::<Seen>()
        .add_systems(Update, snap_the_camera.in_set(WorldStage::Input))
        .add_systems(Update, read_the_camera.after(CameraPoseSet));
    world_camera(&mut app);
    app.world_mut().resource_mut::<ViewDistance>().nearclip = 0.25;
    app.world_mut().resource_mut::<WorldViewSize>().0 = Some(RenderTargetInfo {
        physical_size: UVec2::new(800, 200),
        scale_factor: 1.0,
    });
    app.update();
    let seen = app.world().resource::<Seen>();
    assert_eq!(seen.0, Vec3::new(500.0, 0.0, 0.0), "the snapped pose");
    assert_eq!(
        seen.1,
        Mat4::perspective_infinite_reverse_rh(0.5, 4.0, 0.25),
        "the lens at the world's size"
    );
}

/// The near plane follows the `nearclip` CVar, and a camera at rest has nothing marked changed.
#[test]
fn a_camera_at_rest_is_not_marked_changed() {
    #[derive(Resource, Default)]
    struct Marked([usize; 4]);
    fn mark(
        mut marked: ResMut<Marked>,
        camera: Query<(), Changed<Camera>>,
        lens: Query<(), Changed<Projection>>,
        pose: Query<(), Changed<GlobalTransform>>,
        frustum: Query<(), Changed<Frustum>>,
    ) {
        marked.0 = [
            camera.iter().count(),
            lens.iter().count(),
            pose.iter().count(),
            frustum.iter().count(),
        ];
    }
    let mut app = step_app();
    app.init_resource::<Marked>().add_systems(Last, mark);
    let cam = world_camera(&mut app);
    app.world_mut().resource_mut::<ViewDistance>().nearclip = 0.3;
    app.update();
    let near = match app.world().get::<Projection>(cam).unwrap() {
        Projection::Perspective(p) => p.near,
        _ => unreachable!("spawned perspective"),
    };
    assert_eq!(near, 0.3, "the stamp is the reference's, every frame");
    app.update();
    assert_eq!(app.world().resource::<Marked>().0, [0; 4], "at rest");
    window(&mut app).resolution.set(1000.0, 500.0);
    app.update();
    assert_eq!(app.world().resource::<Marked>().0, [1, 1, 0, 1], "resized");
}

/// A parented camera's pose is left to Bevy: a child's local `Transform` is not a world pose.
#[test]
fn a_parented_cameras_pose_is_left_alone() {
    let mut app = step_app();
    let parent = app.world_mut().spawn(Transform::default()).id();
    let child = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            WorldCamera,
            Transform::from_xyz(7.0, 0.0, 0.0),
            ChildOf(parent),
        ))
        .id();
    app.world_mut().run_system_once(set_world_camera).unwrap();
    assert_eq!(
        app.world()
            .get::<GlobalTransform>(child)
            .unwrap()
            .translation(),
        Vec3::ZERO,
        "the child's local transform is not a world pose"
    );
}

/// A pick ahead of the world update unprojects through this frame's lens and size (`0x5fe880` at
/// `0x4f9e76`), not the ones the last frame drew at; with no window it keeps the camera's size.
#[test]
fn a_pick_reads_the_lens_at_this_frames_size() {
    let mut app = step_app();
    let cam = world_camera(&mut app);
    app.update();
    window(&mut app).resolution.set(500.0, 900.0);
    if let Projection::Perspective(p) = &mut *app.world_mut().get_mut::<Projection>(cam).unwrap() {
        p.fov = 0.3;
    }
    let info = window_info(&window(&mut app));
    let pick = |app: &App, size| {
        let world = app.world();
        pick_camera(
            world.get::<Camera>(cam).unwrap(),
            world.get::<Projection>(cam).unwrap(),
            size,
        )
    };
    let kept = pick(&app, None);
    let picked = pick(&app, Some(info));
    assert_eq!(kept.logical_viewport_size(), Some(Vec2::new(1600.0, 900.0)));
    app.update();
    let drawn = app.world().get::<Camera>(cam).unwrap();
    assert_eq!(picked.clip_from_view(), drawn.clip_from_view());
    assert_eq!(
        picked.logical_viewport_size(),
        drawn.logical_viewport_size()
    );
    assert_ne!(kept.clip_from_view(), drawn.clip_from_view());
}
