//! The frame-end check on every camera a draw reads: the target size, viewport, projection, clip
//! matrix and frustum its own step left are the ones Bevy's camera and frustum passes derive from
//! the same target, viewport and pose, but for the world camera's aspect, which is its rect's and
//! not its rounded target's (`0x607cfe`). The passes run on copies in a world of their own, so the
//! check changes nothing it reads.
//!
//! Test-only, installed with [`super::frame_check`].

use bevy::app::MainScheduleOrder;
use bevy::camera::primitives::Frustum;
use bevy::camera::{Camera, Projection, RenderTarget};
use bevy::ecs::schedule::ScheduleLabel;
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowCreated, WindowResized, WindowScaleFactorChanged};

use benilla_world::camera_step::WorldViewRect;
use benilla_world::view::WorldCamera;

/// Between `PostUpdate`, whose cameras the draw extracts, and `Last`, whose window writes are the
/// next frame's.
#[derive(ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CheckCameras;

/// Installs the check in every frame of `app`.
pub(crate) fn install(app: &mut App) {
    app.init_schedule(CheckCameras)
        .add_systems(CheckCameras, check_cameras);
    app.world_mut()
        .resource_mut::<MainScheduleOrder>()
        .insert_after(PostUpdate, CheckCameras);
}

/// Panics on a drawing camera that differs from what the passes derive.
fn check_cameras(world: &mut World) {
    let bad = camera_misses(world);
    assert!(
        bad.is_empty(),
        "cameras drawn with values Bevy's camera and frustum passes do not derive:\n{}",
        bad.join("\n")
    );
}

/// Bevy's camera pass, once.
fn run_camera_pass(world: &mut World) -> Result<(), String> {
    let ran: Result<Result<(), BevyError>, _> =
        world.run_system_once(bevy::render::camera::camera_system);
    ran.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

/// The size the world camera's lens is fitted to, where a host lays the world's rect out.
pub(crate) fn world_lens_size(world: &World) -> Option<Vec2> {
    let rect = world.get_resource::<WorldViewRect>()?.0?;
    (!rect.is_empty()).then(|| rect.size())
}

/// What a draw reads of one camera.
#[derive(Debug, PartialEq)]
struct Drawn {
    target: Option<(UVec2, f32)>,
    viewport: Option<(UVec2, UVec2)>,
    /// The fitted projection, by its matrix and its depth range's far end.
    lens: (Mat4, f32),
    clip: Mat4,
    frustum: [Vec4; 6],
}

fn drawn(e: EntityRef) -> Option<Drawn> {
    let camera = e.get::<Camera>()?;
    let lens = e.get::<Projection>()?;
    Some(Drawn {
        target: camera
            .computed
            .target_info
            .as_ref()
            .map(|t| (t.physical_size, t.scale_factor)),
        viewport: camera
            .viewport
            .as_ref()
            .map(|v| (v.physical_position, v.physical_size)),
        lens: (lens.get_clip_from_view(), lens.far()),
        clip: camera.computed.clip_from_view,
        frustum: e.get::<Frustum>()?.half_spaces.map(|h| h.normal_d()),
    })
}

/// Every drawing camera of `world` that differs from what the passes derive for its copy.
pub(crate) fn camera_misses(world: &mut World) -> Vec<String> {
    let mut scratch = World::new();
    scratch.init_resource::<Assets<Image>>();
    scratch.init_resource::<bevy::render::texture::ManualTextureViews>();
    scratch.init_resource::<Messages<WindowResized>>();
    scratch.init_resource::<Messages<WindowCreated>>();
    scratch.init_resource::<Messages<WindowScaleFactorChanged>>();
    scratch.init_resource::<Messages<AssetEvent<Image>>>();
    let mut windows = world.query_filtered::<&Window, With<PrimaryWindow>>();
    if let Some(window) = windows.iter(world).next() {
        scratch.spawn((window.clone(), PrimaryWindow));
    }
    let mut cameras = world.query::<(
        Entity,
        &Camera,
        &RenderTarget,
        &Projection,
        &GlobalTransform,
    )>();
    let pairs: Vec<(Entity, Entity)> = cameras
        .iter(world)
        // Nothing draws into a target with no size.
        .filter(|(_, camera, ..)| {
            camera.is_active
                && camera
                    .physical_target_size()
                    .is_none_or(|s| s.min_element() > 0)
        })
        .map(|(e, camera, target, lens, global)| {
            // What the pass derives starts empty, so nothing of ours is taken for its own.
            let mut camera = camera.clone();
            camera.computed = default();
            let copy = scratch
                .spawn((
                    camera,
                    target.clone(),
                    lens.clone(),
                    *global,
                    Frustum::default(),
                ))
                .id();
            (e, copy)
        })
        .collect();
    // The images themselves, lent for the passes' run and given back unmarked.
    let lend = |world: &mut World, scratch: &mut World| {
        if let Some(mut images) = world.get_resource_mut::<Assets<Image>>() {
            std::mem::swap(
                images.bypass_change_detection(),
                scratch
                    .resource_mut::<Assets<Image>>()
                    .bypass_change_detection(),
            );
        }
    };
    lend(world, &mut scratch);
    let passed = run_camera_pass(&mut scratch);
    lend(world, &mut scratch);
    let world_size = world_lens_size(world);
    for (ours, copy) in &pairs {
        if let Some(size) = world_size.filter(|_| world.get::<WorldCamera>(*ours).is_some()) {
            let mut e = scratch.entity_mut(*copy);
            let mut lens = e.get_mut::<Projection>().expect("the copy's lens");
            lens.update(size.x, size.y);
            let clip = lens.get_clip_from_view();
            e.get_mut::<Camera>()
                .expect("the copy")
                .computed
                .clip_from_view = clip;
        }
    }
    scratch
        .run_system_once(bevy::camera::visibility::update_frusta)
        .expect("the frustum pass runs");
    let mut bad: Vec<String> = passed.err().into_iter().collect();
    for (ours, copy) in pairs {
        let (got, want) = (drawn(world.entity(ours)), drawn(scratch.entity(copy)));
        if got != want {
            let name = world.get::<Name>(ours).map_or("", Name::as_str);
            bad.push(format!(
                "{ours} {name:?}: {got:?}\n    the passes give {want:?}"
            ));
        }
    }
    bad
}

/// The check fails a camera whose target, viewport, lens or frustum is not the passes', and passes
/// one that is.
#[test]
fn the_check_fails_each_value_the_passes_derive() {
    let mut world = World::new();
    world.init_resource::<Assets<Image>>();
    world.spawn((
        Window {
            resolution: UVec2::new(1600, 900).into(),
            ..default()
        },
        PrimaryWindow,
    ));
    let cam = world
        .spawn((
            Camera::default(),
            RenderTarget::default(),
            Projection::default(),
            GlobalTransform::from(Transform::from_xyz(1.0, 2.0, 3.0)),
        ))
        .id();
    assert_eq!(camera_misses(&mut world).len(), 1, "nothing derived yet");
    let derive = |world: &mut World| {
        world.init_resource::<bevy::render::texture::ManualTextureViews>();
        world.init_resource::<Messages<WindowResized>>();
        world.init_resource::<Messages<WindowCreated>>();
        world.init_resource::<Messages<WindowScaleFactorChanged>>();
        world.init_resource::<Messages<AssetEvent<Image>>>();
        run_camera_pass(world).unwrap();
        world
            .run_system_once(bevy::camera::visibility::update_frusta)
            .unwrap();
    };
    derive(&mut world);
    assert_eq!(camera_misses(&mut world), Vec::<String>::new());
    let breaks: [fn(&mut Camera, &mut Projection, &mut Frustum); 5] = [
        |c, _, _| c.computed.target_info.as_mut().unwrap().scale_factor = 2.0,
        |c, _, _| {
            c.viewport = Some(bevy::camera::Viewport {
                physical_size: UVec2::new(9000, 9000),
                ..default()
            });
        },
        |_, p, _| p.update(10.0, 400.0),
        |c, _, _| c.computed.clip_from_view = Mat4::IDENTITY,
        |_, _, f| *f = Frustum::default(),
    ];
    for (i, spoil) in breaks.into_iter().enumerate() {
        let kept = {
            let e = world.entity(cam);
            (
                e.get::<Camera>().unwrap().clone(),
                e.get::<Projection>().unwrap().clone(),
                *e.get::<Frustum>().unwrap(),
            )
        };
        let mut q = world.query::<(&mut Camera, &mut Projection, &mut Frustum)>();
        let (mut c, mut p, mut f) = q.get_mut(&mut world, cam).unwrap();
        spoil(&mut c, &mut p, &mut f);
        assert_eq!(camera_misses(&mut world).len(), 1, "break {i}");
        world.entity_mut(cam).insert(kept);
        assert_eq!(camera_misses(&mut world), Vec::<String>::new(), "after {i}");
    }
}
