//! Where each camera is set, on the whole client's schedules and frames: the world camera's lens
//! and view in the world update behind its seat (`0x5fe880` at `0x4fa812`), its viewport in the
//! world render ahead of the scene (`0x681f60` at `0x4f905a`, `0x77eff0` at `0x4f909f`), every
//! other camera by its own step. Every frame of the rig also ends in the check that each drawing
//! camera holds what its target, lens and pose derive (`drawn_frame::camera_check`).

use bevy::camera::primitives::Frustum;
use bevy::camera::{Camera, Projection, RenderTarget};
use bevy::ecs::schedule::Schedules;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowResized, WindowScaleFactorChanged};

use crate::game_loop::{PaintStep, PostPaint};
use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
use crate::ui_host::script::characterization_tests::Rig;
use benilla_world::view::{WorldCamera, CAM_FOVY};

/// The rig's character.
const ME: u64 = 0x10;

/// `OBJECT_FIELD_TYPE` as a server sends it for a player (object, unit, player).
const OBJECT_TYPE_PLAYER: (u16, u32) = (2, 0x19);

/// The world camera as one point of the frame reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Seen {
    /// The window's aspect then.
    window: f32,
    aspect: f32,
    /// The near plane the clip matrix clips at.
    near: f32,
    fov: f32,
    /// Its clip matrix is its lens's.
    clip: bool,
    /// Its frustum is its lens at its pose.
    frustum: bool,
    /// Its target's physical size.
    target: Option<UVec2>,
    /// The size of the image it draws into.
    image: Option<UVec2>,
}

/// The world camera behind the world update, then at the scene's head, of each frame.
#[derive(Resource, Default)]
struct Frames {
    updated: Vec<Seen>,
    scene: Vec<Seen>,
}

type WorldView = (
    &'static Camera,
    &'static Projection,
    &'static GlobalTransform,
    &'static Frustum,
    &'static RenderTarget,
);

fn seen(
    cams: &Query<WorldView, With<WorldCamera>>,
    windows: &Query<&Window, With<PrimaryWindow>>,
    images: &Assets<Image>,
) -> Seen {
    let (camera, lens, global, frustum, target) = cams.single().expect("one world camera");
    let window = windows.single().expect("one window");
    let Projection::Perspective(p) = lens else {
        panic!("a perspective world")
    };
    let planes = |f: &Frustum| f.half_spaces.map(|h| h.normal_d());
    Seen {
        window: window.width() / window.height(),
        aspect: p.aspect_ratio,
        near: camera.computed.clip_from_view.w_axis.z,
        fov: p.fov,
        clip: camera.computed.clip_from_view == lens.get_clip_from_view(),
        frustum: planes(frustum) == planes(&lens.compute_frustum(global)),
        target: camera.physical_target_size(),
        image: match target {
            RenderTarget::Image(t) => images.get(&t.handle).map(Image::size),
            _ => None,
        },
    }
}

fn after_update(
    cams: Query<WorldView, With<WorldCamera>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    images: Res<Assets<Image>>,
    mut frames: ResMut<Frames>,
) {
    frames.updated.push(seen(&cams, &windows, &images));
}

fn at_scene(
    cams: Query<WorldView, With<WorldCamera>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    images: Res<Assets<Image>>,
    mut frames: ResMut<Frames>,
) {
    frames.scene.push(seen(&cams, &windows, &images));
}

/// The client in the world, its world camera read behind the world update and at the scene's head.
fn watched() -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    rig.app
        .init_resource::<Frames>()
        .add_systems(Update, after_update.after(PaintStep::WorldUpdate))
        .add_systems(
            PostUpdate,
            at_scene
                .in_set(benilla_world::schedule::SceneModels)
                .in_set(PostPaint::Scene),
        );
    rig.run(1);
    Some(rig)
}

/// One more frame, and the world camera at both points of it.
fn frame(rig: &mut Rig) -> (Seen, Seen) {
    rig.run(1);
    let frames = rig.app.world().resource::<Frames>();
    (
        *frames.updated.last().expect("a frame ran"),
        *frames.scene.last().expect("a frame ran"),
    )
}

fn window(rig: &mut Rig) -> (Entity, Mut<'_, Window>) {
    let world = rig.app.world_mut();
    let e = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(world)
        .expect("one window");
    (e, world.get_mut::<Window>(e).unwrap())
}

/// The lens is fitted, and its clip matrix and frustum follow it, behind the world update; the
/// target follows the window ahead of the scene.
fn assert_set(what: &str, (updated, scene): (Seen, Seen)) {
    assert!(
        (updated.aspect - updated.window).abs() < 2e-3,
        "{what}: the world update's lens is the window's: {updated:?}"
    );
    assert!(updated.clip, "{what}: the clip matrix: {updated:?}");
    assert!(updated.frustum, "{what}: the frustum: {updated:?}");
    assert_eq!(
        scene.target, scene.image,
        "{what}: the target ahead of the scene: {scene:?}"
    );
    assert!(scene.clip && scene.frustum, "{what}: {scene:?}");
    assert_eq!(updated.aspect, scene.aspect, "{what}: one lens a frame");
}

/// A window resize, through the event or written straight into the window, and a scale-factor
/// change reach the lens in the world update and the target ahead of the scene, in their frame.
#[test]
fn a_resize_reaches_the_world_cameras_lens_and_target_in_its_frame() {
    let Some(mut rig) = watched() else {
        return;
    };
    assert_set("at rest", frame(&mut rig));

    let (e, mut w) = window(&mut rig);
    w.resolution.set(1000.0, 400.0);
    rig.app.world_mut().write_message(WindowResized {
        window: e,
        width: 1000.0,
        height: 400.0,
    });
    let (updated, scene) = frame(&mut rig);
    assert_eq!(updated.window, 2.5);
    assert_set("the resize event", (updated, scene));

    let (_, mut w) = window(&mut rig);
    w.resolution.set(900.0, 1200.0);
    let (updated, scene) = frame(&mut rig);
    assert_eq!(updated.window, 0.75);
    assert_set("the resolution written", (updated, scene));

    let (e, mut w) = window(&mut rig);
    w.resolution
        .set_scale_factor_and_apply_to_physical_size(1.5);
    rig.app.world_mut().write_message(WindowScaleFactorChanged {
        window: e,
        scale_factor: 1.5,
    });
    let (updated, scene) = frame(&mut rig);
    assert_eq!(scene.target, Some(UVec2::new(1350, 1800)));
    assert_set("the scale factor", (updated, scene));
}

/// `nearclip` never moves the near plane: its callback stores 0.2 whatever the value is
/// (`0x77f490`), and that is what the camera takes (`0x607b15`).
#[test]
fn nearclip_never_moves_the_near_plane() {
    let Some(mut rig) = watched() else {
        return;
    };
    assert_eq!(frame(&mut rig).0.near, 0.2);
    for value in ["0.3", "0.05", "9"] {
        crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
            s.run(&format!(
                r#"SetCVar("nearclip", "{value}"); assert(GetCVar("nearclip") == "{value}")"#
            ))
        })
        .expect("a VM")
        .expect("the chunk runs");
        let (updated, scene) = frame(&mut rig);
        assert_eq!(updated.near, 0.2, "{value}: {updated:?}");
        assert_set("the near plane", (updated, scene));
    }
}

/// Our spyglass aura (spell 12883, a misc value of 15) and its removal are on the lens in the frame
/// that takes them: the world update sets the lens behind the handlers (`0x4fa812`), its vertical
/// angle 0.6 of the camera's (`0x607d2f`).
#[test]
fn a_spyglass_aura_is_on_the_lens_in_its_frame() {
    let Some(mut rig) = watched() else {
        return;
    };
    let aura = |held: bool| {
        benilla_protocol::SessionEvent::AuraUpdate(benilla_protocol::messages::AuraUpdate {
            unit: ME,
            all: false,
            slots: vec![(
                0,
                held.then_some(benilla_protocol::messages::AuraRecord {
                    spell_id: 12883,
                    flags: 0x1,
                    level: 80,
                    stacks: 1,
                    caster: None,
                    duration_ms: None,
                }),
            )],
        })
    };
    for (held, fov) in [(true, 9.0_f32.to_radians()), (false, CAM_FOVY)] {
        rig.send(aura(held));
        let (updated, scene) = frame(&mut rig);
        assert!((updated.fov - fov).abs() < 1e-5, "{held}: {updated:?}");
        assert_set("the spyglass", (updated, scene));
    }
}

/// The drawing cameras a model frame aims into the window, with their viewports.
fn frame_cameras(rig: &mut Rig) -> Vec<(Entity, Option<(UVec2, UVec2)>)> {
    type Framed = (
        Without<WorldCamera>,
        Without<benilla_world::camera_step::FullWindowView>,
    );
    let world = rig.app.world_mut();
    let mut found: Vec<_> = world
        .query_filtered::<(Entity, &Camera, &RenderTarget), Framed>()
        .iter(world)
        .filter(|(_, c, t)| c.is_active && matches!(t, RenderTarget::Window(_)))
        .map(|(e, c, _)| {
            let v = c.viewport.as_ref();
            (e, v.map(|v| (v.physical_position, v.physical_size)))
        })
        .collect();
    found.sort_by_key(|(e, _)| *e);
    found
}

/// The model frames' cameras through a window resize, a resolution written and a scale factor:
/// the frame check fails a frame that draws one at last frame's window.
fn resize_under(rig: &mut Rig) {
    let before = frame_cameras(rig);
    assert!(!before.is_empty(), "a model frame draws");
    for (what, w, h, scale) in [
        ("a resize", 1000.0, 400.0, 1.0),
        ("a narrow window", 500.0, 900.0, 1.0),
        ("a scale factor", 500.0, 900.0, 1.5),
        ("the scale alone, its pixels kept", 750.0, 1350.0, 1.0),
    ] {
        let (_, mut window) = window(rig);
        window.resolution.set_scale_factor(scale);
        window.resolution.set(w, h);
        let size = window.physical_size();
        rig.run(1);
        for (e, _) in frame_cameras(rig) {
            let camera = rig.app.world().get::<Camera>(e).unwrap();
            assert_eq!(camera.physical_target_size(), Some(size), "{what}");
            let logical = Some(Vec2::new(w, h));
            assert_eq!(camera.logical_target_size(), logical, "{what}");
        }
        rig.run(2);
        assert!(!frame_cameras(rig).is_empty(), "{what}: it still draws");
    }
}

/// A shown model pane's camera follows the window on the frame it changes, its rect moved or not:
/// a model frame's draw sets its lens (`0x95fd9a` through the model's own camera, `0x95fdbe` with
/// none) and its viewport (`0x95feef`).
#[test]
fn a_model_panes_camera_follows_the_window_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(r#"ToggleCharacter("PaperDollFrame")"#)
    })
    .expect("a VM")
    .expect("the pane opens");
    rig.run(5);
    resize_under(&mut rig);
}

/// The login screen's scene camera follows the window on the frame it changes.
#[test]
fn the_glue_scenes_camera_follows_the_window_in_its_frame() {
    let Some(mut rig) = Rig::headless(None) else {
        return;
    };
    rig.run(2);
    crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(r#"SetGlueScreen("login")"#)
    })
    .expect("a VM")
    .expect("the login screen shows");
    rig.run(5);
    resize_under(&mut rig);
}

/// The lens and view are set behind the camera's seat (`0x607b00` at `0x4fa7bc`, `0x5fe880` at
/// `0x4fa812`) in the world update, and the target ahead of the scene's culls (`0x4f905a`,
/// `0x4f909f`).
#[test]
fn the_world_camera_is_set_behind_its_seat_and_ahead_of_the_scenes_culls() {
    let mut app = headless_client();
    let update = census(&mut app, Update, SyncPoints::Declared);
    if !update
        .systems
        .values()
        .any(|s| s.name.ends_with("::controller::seat"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let post = census(&mut app, PostUpdate, SyncPoints::Declared);
    let before = |c: &crate::game_plugins::schedule_tests::Census, a: &str, b: &str| {
        let key = |name: &str| {
            *c.systems
                .iter()
                .find(|(_, s)| s.name.ends_with(name))
                .unwrap_or_else(|| panic!("{name} runs"))
                .0
        };
        let (from, to) = (key(a), key(b));
        let (mut stack, mut done) = (vec![from], std::collections::HashSet::new());
        while let Some(n) = stack.pop() {
            if n == to {
                return true;
            }
            for (x, y) in &c.dependencies {
                if *x == n && done.insert(*y) {
                    stack.push(*y);
                }
            }
        }
        false
    };
    for writer in [
        "::player::controller::seat",
        "::player::camera_shake::apply_camera_shake",
        "::game_world::cinematic::drive",
        "::ui_host::world_backdrop::world_frame::size_world_view",
    ] {
        assert!(
            before(&update, writer, "::camera_step::set_world_camera"),
            "{writer}"
        );
    }
    // The world's rect is on the camera ahead of its own trace (`0x605c34`).
    assert!(before(
        &update,
        "::ui_host::world_backdrop::world_frame::size_world_view",
        "::player::controller::seat"
    ));
    // The world update's readers of the camera follow it.
    assert!(before(
        &update,
        "::camera_step::set_world_camera",
        "::portal_walk::compute_wmo_pvs"
    ));
    for cull in [
        "::scene_cull::cull_scene_anim_list",
        "::occlusion::build_occlusion_queries",
        "::doodad_anim::gate_doodad_anim",
        "::wdl_cull::cull_horizon_areas",
        "::scene_draw::world_view::fill_world_views",
    ] {
        for step in [
            "::ui_host::world_backdrop::retarget_world_camera",
            "::camera_step::set_window_views",
        ] {
            assert!(before(&post, step, cull), "{step} ahead of {cull}");
        }
    }
}

/// Bevy's camera and frustum passes and its transform propagation run in no schedule of the client:
/// each camera's own step sets it, and a model's place is its parent's times its own, once, in the
/// animate (`0x82f30d`-`0x82f318`).
#[test]
fn the_engines_camera_and_transform_passes_are_in_no_schedule() {
    const GONE: [&str; 5] = [
        "camera::camera_system",
        "visibility::update_frusta",
        "::sync_simple_transforms",
        "::mark_dirty_trees",
        "::propagate_parent_transforms",
    ];
    let app = headless_client();
    let mut named = 0;
    let mut found = Vec::new();
    for (label, schedule) in app.world().resource::<Schedules>().iter() {
        for (_, system, _) in schedule.graph().systems.iter() {
            let name = system.name().to_string();
            named += usize::from(name.contains("::"));
            if GONE.iter().any(|gone| name.ends_with(gone)) {
                found.push(format!("{label:?}: {name}"));
            }
        }
    }
    if named == 0 {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    assert_eq!(found, Vec::<String>::new(), "schedules that run it");
}
