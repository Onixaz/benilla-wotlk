//! Each helper against the Bevy pass it stands for: the helper sets the value, the pass then runs
//! on the same input, and the two agree.

use std::any::TypeId;

use bevy::camera::primitives::{Aabb, Frustum};
use bevy::camera::visibility::{
    RenderLayers, ViewVisibility, VisibilityClass, VisibilityPlugin, VisibilitySystems,
    VisibleEntities,
};
use bevy::camera::{
    Camera, ImageRenderTarget, PerspectiveProjection, Projection, RenderTarget, Viewport,
};
use bevy::ecs::system::RunSystemOnce;
use bevy::transform::{TransformPlugin, TransformSystems};

use super::*;

/// Bevy's transform and visibility passes, with the frusta, on their own.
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
    settle_tree_in(world, root);
    let ours: Vec<GlobalTransform> = [root, child, leaf, other]
        .iter()
        .map(|e| *app.world().get::<GlobalTransform>(*e).unwrap())
        .collect();
    app.update();
    for (e, mine) in [root, child, leaf, other].iter().zip(ours) {
        assert_eq!(mine, *app.world().get::<GlobalTransform>(*e).unwrap());
    }
}

/// The subtree's inherited flags equal the visibility propagation's for the same switches, on a
/// twin the helper never touches (the propagation only walks below a flag that moved).
#[test]
fn the_flag_walk_matches_the_visibility_propagation() {
    fn tree(world: &mut World) -> [Entity; 6] {
        let root = world.spawn(Visibility::Visible).id();
        let child = world.spawn((Visibility::Inherited, ChildOf(root))).id();
        let leaf = world.spawn((Visibility::Inherited, ChildOf(child))).id();
        let pinned = world.spawn((Visibility::Visible, ChildOf(child))).id();
        let off = world.spawn((Visibility::Hidden, ChildOf(root))).id();
        let under_off = world.spawn((Visibility::Inherited, ChildOf(off))).id();
        [root, child, leaf, pinned, off, under_off]
    }
    let mut app = pass_app();
    let ours = tree(app.world_mut());
    let twin = tree(app.world_mut());
    app.update();
    let flags = |w: &World, t: [Entity; 6]| t.map(|e| *w.get::<InheritedVisibility>(e).unwrap());
    for (at, to) in [
        (0, Visibility::Hidden),
        (0, Visibility::Inherited),
        (1, Visibility::Hidden),
        (4, Visibility::Inherited),
        (1, Visibility::Inherited),
    ] {
        let world = app.world_mut();
        *world.get_mut::<Visibility>(ours[at]).unwrap() = to;
        *world.get_mut::<Visibility>(twin[at]).unwrap() = to;
        let root = ours[0];
        world
            .run_system_once(move |mut nodes: Query<ShowNode>| {
                inherit_subtree(&mut nodes, root, None)
            })
            .unwrap();
        let mine = flags(app.world(), ours);
        app.update();
        assert_eq!(mine, flags(app.world(), twin), "after {at} -> {to:?}");
        assert_eq!(mine, flags(app.world(), ours));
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

fn class() -> VisibilityClass {
    {
        let mut c = VisibilityClass::default();
        c.push(TypeId::of::<Mesh3d>());
        c
    }
}

fn subject(app: &mut App, at: Vec3, layer: usize, vis: Visibility) -> Entity {
    app.world_mut()
        .spawn((
            Transform::from_translation(at),
            vis,
            class(),
            Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5)),
            RenderLayers::layer(layer),
        ))
        .id()
}

fn view_camera(app: &mut App, layer: usize) -> Entity {
    app.world_mut()
        .spawn((
            Camera::default(),
            Projection::from(PerspectiveProjection {
                fov: 0.8,
                aspect_ratio: 1.0,
                near: 0.1,
                far: 50.0,
                ..default()
            }),
            Transform::from_xyz(0.0, 0.0, 10.0),
            Frustum::default(),
            VisibleEntities::default(),
            RenderLayers::layer(layer),
        ))
        .id()
}

fn seen_set(w: &World, cam: Entity) -> Vec<Entity> {
    let mut set = w
        .get::<VisibleEntities>(cam)
        .unwrap()
        .get(TypeId::of::<Mesh3d>())
        .to_vec();
    set.sort();
    set
}

/// A view moved, switched on, and its subjects moved, hidden and shown after the check: its set
/// and each subject's flag equal the check's own.
#[test]
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn the_view_check_matches_the_visibility_check() {
    let mut app = pass_app();
    let cam = view_camera(&mut app, 3);
    let other = view_camera(&mut app, 0);
    let a = subject(&mut app, Vec3::ZERO, 3, Visibility::Inherited);
    let b = subject(
        &mut app,
        Vec3::new(30.0, 0.0, 0.0),
        3,
        Visibility::Inherited,
    );
    let c = subject(&mut app, Vec3::new(1.0, 1.0, 0.0), 3, Visibility::Hidden);
    let d = subject(
        &mut app,
        Vec3::new(0.0, -1.0, 0.0),
        0,
        Visibility::Inherited,
    );
    // In the moved view's frustum, off its layer.
    let _off_layer = subject(
        &mut app,
        Vec3::new(25.0, -1.0, 0.0),
        0,
        Visibility::Inherited,
    );
    app.world_mut().get_mut::<Camera>(cam).unwrap().is_active = false;
    app.update();
    let world = app.world_mut();
    world.get_mut::<Camera>(cam).unwrap().is_active = true;
    *world.get_mut::<Transform>(cam).unwrap() = Transform::from_xyz(25.0, 0.0, 10.0);
    *world.get_mut::<Visibility>(c).unwrap() = Visibility::Inherited;
    *world.get_mut::<Visibility>(a).unwrap() = Visibility::Hidden;
    *world.get_mut::<Transform>(b).unwrap() = Transform::from_xyz(26.0, 1.0, 0.0);
    for e in [cam, a, b, c, d] {
        settle_tree_in(world, e);
    }
    world
        .run_system_once(
            move |mut views: Query<(
                &Camera,
                &Projection,
                &GlobalTransform,
                &mut Frustum,
                Option<&RenderLayers>,
                &mut VisibleEntities,
            )>,
                  mut subjects: Query<Subject, (With<RenderLayers>, Without<Camera>)>| {
                let (camera, projection, global, mut frustum, layers, mut visible) =
                    views.get_mut(cam).unwrap();
                *frustum = frustum_of(projection, global);
                let view = View {
                    frustum: &frustum,
                    layers,
                    no_cpu_culling: false,
                };
                check_view(camera, &view, &mut visible, &mut subjects);
            },
        )
        .unwrap();
    let flags = |w: &World| [a, b, c, d].map(|e| w.get::<ViewVisibility>(e).unwrap().get());
    let ours = (
        seen_set(app.world(), cam),
        seen_set(app.world(), other),
        flags(app.world()),
    );
    app.update();
    let bevy = (
        seen_set(app.world(), cam),
        seen_set(app.world(), other),
        flags(app.world()),
    );
    assert_eq!(ours.0, bevy.0);
    assert_eq!(ours.1, bevy.1);
    // A subject only the moved view sees: its flag is the check's.
    assert_eq!([ours.2[1], ours.2[2]], [bevy.2[1], bevy.2[2]]);
    assert_eq!(ours.2[0], bevy.2[0], "the hidden subject's flag drops");
}

/// One subject moved into and out of every active view: its place in each set and its flag equal
/// the check's own.
#[test]
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn the_subject_check_matches_the_visibility_check() {
    let mut app = pass_app();
    let near = view_camera(&mut app, 0);
    let far = view_camera(&mut app, 0);
    app.world_mut()
        .get_mut::<Transform>(far)
        .unwrap()
        .translation
        .x = 40.0;
    // Over the subject, on another layer.
    let off_layer = view_camera(&mut app, 5);
    let s = subject(&mut app, Vec3::ZERO, 0, Visibility::Inherited);
    let _fixed = subject(&mut app, Vec3::new(0.5, 0.0, 0.0), 0, Visibility::Inherited);
    app.update();
    for to in [
        Vec3::new(40.0, 0.0, 0.0),
        Vec3::new(400.0, 0.0, 0.0),
        Vec3::ZERO,
    ] {
        let world = app.world_mut();
        world.get_mut::<Transform>(s).unwrap().translation = to;
        world
            .run_system_once(
                move |mut views: Query<ViewNode>,
                      mut subjects: Query<
                    (
                        &Transform,
                        &mut GlobalTransform,
                        &InheritedVisibility,
                        &mut ViewVisibility,
                        Option<&VisibilityClass>,
                        Option<&RenderLayers>,
                        Option<&Aabb>,
                    ),
                    Without<Camera>,
                >| {
                    let (local, mut global, flag, mut seen, class, layers, aabb) =
                        subjects.get_mut(s).unwrap();
                    *global = propagated(None, local);
                    let subject = Seen {
                        inherited: flag.get(),
                        layers,
                        aabb,
                        global: &global,
                        no_frustum_culling: false,
                    };
                    check_subject(&mut views, s, &subject, class, &mut seen);
                },
            )
            .unwrap();
        let w = app.world();
        let ours = (
            seen_set(w, near),
            seen_set(w, far),
            seen_set(w, off_layer),
            w.get::<ViewVisibility>(s).unwrap().get(),
        );
        app.update();
        let w = app.world();
        let bevy = (
            seen_set(w, near),
            seen_set(w, far),
            seen_set(w, off_layer),
            w.get::<ViewVisibility>(s).unwrap().get(),
        );
        assert_eq!(ours, bevy, "at {to}");
    }
}

/// A subtree spawned after the passes and settled: its transforms, flags, bounds and places in
/// the views equal the passes' own.
#[test]
fn a_settled_spawn_matches_the_passes() {
    let mut app = pass_app();
    let cam = view_camera(&mut app, 0);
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
            commands.entity(root).queue(settle);
            [root, a, b, c]
        })
        .unwrap();
    let snap = |w: &World| {
        let per: Vec<_> = spawned
            .iter()
            .map(|e| {
                let n = w.entity(*e);
                (
                    *n.get::<GlobalTransform>().unwrap(),
                    *n.get::<InheritedVisibility>().unwrap(),
                    n.get::<ViewVisibility>().unwrap().get(),
                    n.get::<Aabb>().copied(),
                )
            })
            .collect();
        (per, seen_set(w, cam))
    };
    let ours = snap(app.world());
    app.update();
    assert_eq!(ours, snap(app.world()));
}

/// Bevy's UI layout on its own, over one window-sized target.
fn ui_app(scale: f32) -> App {
    use bevy::app::{HierarchyPropagatePlugin, PropagateSet};
    use bevy::ui::update::propagate_ui_target_cameras;
    use bevy::ui::{ui_layout_system, ComputedUiRenderTargetInfo, ComputedUiTargetCamera};
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(
        PostUpdate,
    ));
    app.add_plugins(HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(
        PostUpdate,
    ));
    app.init_resource::<UiScale>()
        .init_resource::<bevy::ui::ui_surface::UiSurface>()
        .init_resource::<bevy::text::TextPipeline>()
        .init_resource::<bevy::text::CosmicFontSystem>()
        .init_resource::<bevy::text::SwashCache>()
        .init_resource::<bevy::transform::StaticTransformOptimizations>();
    app.add_systems(
        PostUpdate,
        (ApplyDeferred, propagate_ui_target_cameras, ui_layout_system).chain(),
    );
    app.configure_sets(
        PostUpdate,
        (
            PropagateSet::<ComputedUiTargetCamera>::default()
                .after(propagate_ui_target_cameras)
                .before(ui_layout_system),
            PropagateSet::<ComputedUiRenderTargetInfo>::default()
                .after(propagate_ui_target_cameras)
                .before(ui_layout_system),
        ),
    );
    app.world_mut().spawn((
        Camera2d,
        Camera {
            computed: bevy::camera::ComputedCameraValues {
                target_info: Some(RenderTargetInfo {
                    physical_size: UVec2::new(1366, 768),
                    scale_factor: scale,
                }),
                ..default()
            },
            ..default()
        },
    ));
    app
}

/// A full-window root with an aspect-fitted area and percent-placed parts, and a pointer-placed
/// square: each re-laid-out after its styles move equals the layout pass's own.
#[test]
fn the_ui_lay_out_matches_the_layout_pass() {
    for scale in [1.0, 1.25] {
        let mut app = ui_app(scale);
        let world = app.world_mut();
        let root = world
            .spawn(Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            })
            .id();
        let area = world
            .spawn((
                Node {
                    position_type: PositionType::Relative,
                    width: Val::Vh(100.0 * 4.0 / 3.0),
                    height: Val::Vh(100.0),
                    max_width: Val::Vw(100.0),
                    max_height: Val::Vw(75.0),
                    ..default()
                },
                ChildOf(root),
            ))
            .id();
        let fill = world
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Percent(23.75),
                    bottom: Val::Percent(6.25),
                    width: Val::Percent(0.0),
                    height: Val::Percent(2.5),
                    ..default()
                },
                ChildOf(area),
            ))
            .id();
        let cursor = world
            .spawn(Node {
                position_type: PositionType::Absolute,
                display: Display::None,
                ..default()
            })
            .id();
        app.update();
        let all = [root, area, fill, cursor];
        let world = app.world_mut();
        {
            let mut n = world.get_mut::<Node>(area).unwrap();
            n.width = Val::Vh(160.0);
            n.max_height = Val::Vw(62.5);
        }
        world.get_mut::<Node>(fill).unwrap().width = Val::Percent(37.3);
        {
            let mut n = world.get_mut::<Node>(cursor).unwrap();
            n.display = Display::Flex;
            n.left = Val::Px(511.2);
            n.top = Val::Px(300.8);
            n.width = Val::Px(32.0 / scale);
            n.height = Val::Px(32.0 / scale);
        }
        world
            .run_system_once(move |mut ui: UiNow| {
                ui.lay_out(root, &[area, fill], &[]);
                ui.lay_out(cursor, &[cursor], &[]);
            })
            .unwrap();
        let snap = |w: &World| {
            all.map(|e| {
                let n = w.get::<ComputedNode>(e).unwrap();
                (
                    n.size,
                    n.unrounded_size,
                    n.inverse_scale_factor,
                    n.content_size,
                    **w.get::<UiGlobalTransform>(e).unwrap(),
                )
            })
        };
        let ours = snap(app.world());
        app.update();
        assert_eq!(ours, snap(app.world()), "at scale {scale}");
    }
}
