//! The rect's arithmetic against the reference's, and against the plain window it replaces.

use bevy::camera::primitives::Frustum;
use bevy::camera::{PerspectiveProjection, Projection};
use bevy::prelude::Transform;

use super::*;
use crate::camera_step::{keep_world_camera, pick_camera, set_camera};

fn window(w: u32, h: u32, factor: f32) -> RenderTargetInfo {
    RenderTargetInfo {
        physical_size: UVec2::new(w, h),
        scale_factor: factor,
    }
}

/// A frame at `(left, top, right, bottom)` in fractions of the window, y down.
fn frame(left: f32, top: f32, right: f32, bottom: f32) -> Rect {
    Rect {
        min: Vec2::new(left, top),
        max: Vec2::new(right, bottom),
    }
}

fn lens() -> Projection {
    Projection::Perspective(PerspectiveProjection {
        fov: 0.9,
        near: 0.2,
        ..Default::default()
    })
}

fn seat() -> GlobalTransform {
    Transform::from_xyz(3.0, 5.0, -7.0)
        .looking_at(Vec3::new(40.0, 1.0, 25.0), Vec3::Y)
        .into()
}

/// The rect's viewport in a target of `size`.
fn drawn(rect: &WorldRect, size: UVec2) -> Option<URect> {
    let v = rect.viewport(size)?;
    let (min, size) = (v.physical_position, v.physical_size);
    Some(URect {
        min,
        max: min + size,
    })
}

fn aspect(clip: bevy::math::Mat4) -> f32 {
    clip.y_axis.y / clip.x_axis.x
}

/// Each edge rounds to the nearest pixel, the far ones from the near ones (`0x6a99e0`).
#[test]
fn the_viewport_rounds_as_the_devices_does() {
    let size = UVec2::new(1601, 901);
    let r = WorldRect::new(&window(1601, 901, 1.0), frame(0.1, 0.2, 0.9, 0.75));
    // 160.1, 180.2; 1440.9 - 160 = 1280.9; 675.75 - 180 = 495.75.
    let at = URect::new(160, 180, 160 + 1281, 180 + 496);
    assert_eq!(drawn(&r, size), Some(at), "{r:?}");
    assert!(!r.is_whole());
    let whole = WorldRect::whole(&window(1601, 901, 1.5));
    assert_eq!(drawn(&whole, size), None, "all of it");
    assert!(whole.is_whole() && !whole.is_empty());
}

/// A target at a render scale of its own takes the rect's part of itself, inside its bounds and
/// never without a pixel of a rect that has one.
#[test]
fn the_viewport_is_the_rects_part_of_a_scaled_target() {
    let w = window(1000, 500, 2.0);
    let half = WorldRect::new(&w, frame(0.25, 0.5, 0.75, 1.0));
    for (target, at) in [
        (UVec2::new(1000, 500), URect::new(250, 250, 750, 500)),
        (UVec2::new(500, 250), URect::new(125, 125, 375, 250)),
        (UVec2::new(2000, 1000), URect::new(500, 500, 1500, 1000)),
        (UVec2::new(333, 167), URect::new(83, 84, 250, 167)),
    ] {
        assert_eq!(drawn(&half, target), Some(at), "{target}");
    }
    let sliver = WorldRect::new(&w, frame(0.999, 0.0, 1.0, 1.0));
    let thin = drawn(&sliver, UVec2::new(250, 125));
    assert_eq!(thin, Some(URect::new(249, 0, 250, 125)));
    let none = WorldRect::new(&w, frame(0.5, 0.0, 0.5, 1.0));
    assert_eq!(drawn(&none, UVec2::new(1000, 500)), None);
}

/// The world camera's step sets the viewport and keeps the lens on the rect, so a pick and a
/// projection are the same whatever part of whatever target the rect rounds to.
#[test]
fn the_drawn_camera_picks_and_projects_in_the_rect() {
    let info = window(1600, 900, 1.0);
    let rect = WorldRect::new(&info, frame(0.1, 0.25, 0.6, 0.75));
    let pick = pick_camera(&Camera::default(), &lens(), &rect);
    let mut world = bevy::prelude::World::new();
    let cam = world.spawn((Camera::default(), lens(), Frustum::default()));
    let cam = cam.id();
    for scale in [1.0, 0.5, 2.0] {
        let target = RenderTargetInfo {
            physical_size: (UVec2::new(1600, 900).as_vec2() * scale).as_uvec2(),
            scale_factor: scale,
        };
        let mut e = world.query::<(&mut Camera, &mut Projection, &mut Frustum)>();
        let (mut camera, mut lens, mut frustum) = e.get_mut(&mut world, cam).unwrap();
        keep_world_camera(&mut camera, &mut lens, &seat(), &mut frustum, target, &rect);
        assert!(camera.viewport.is_some(), "{scale}");
        assert_eq!(camera.clip_from_view(), pick.clip_from_view(), "{scale}");
        for at in [Vec2::new(200.0, 300.0), Vec2::new(900.0, 600.0)] {
            let ray = rect.ray(&camera, &seat(), at).expect("inside");
            let want = rect.ray(&pick, &seat(), at).expect("inside");
            let off = ray.direction.distance(*want.direction);
            assert!(off < 1e-5, "{scale}: {at}");
            let point = ray.origin + *ray.direction * 50.0;
            let back = rect.project(&camera, &seat(), point).expect("ahead");
            assert!(
                back.distance(at) < 0.05,
                "{scale}: {at} came back at {back}"
            );
        }
    }
    // The whole window again: no viewport left behind.
    let mut e = world.query::<(&mut Camera, &mut Projection, &mut Frustum)>();
    let (mut camera, mut lens, mut frustum) = e.get_mut(&mut world, cam).unwrap();
    let whole = WorldRect::whole(&info);
    keep_world_camera(&mut camera, &mut lens, &seat(), &mut frustum, info, &whole);
    assert!(camera.viewport.is_none());
}

/// A frame whose anchors give it no rect keeps the world in its last one, and says it has none
/// (`0x489233`).
#[test]
fn an_unlaid_frame_keeps_its_last_rect() {
    let rect = WorldRect::new(&window(1000, 500, 1.0), frame(0.1, 0.2, 0.9, 0.75));
    let unlaid = rect.unlaid();
    assert!(rect.is_laid() && !unlaid.is_laid());
    assert_ne!(rect, unlaid);
    assert_eq!(
        (rect.size(), rect.corner()),
        (unlaid.size(), unlaid.corner())
    );
    assert!(!unlaid.is_empty());
}

/// A rect past the screen on every side is the screen (`0x4f5acc`-`0x4f5b3d`), whatever its own
/// aspect, and one past it on some is what the screen leaves of it.
#[test]
fn a_rect_past_the_screen_is_clamped_to_it() {
    let w = window(1000, 500, 1.0);
    let past = WorldRect::new(&w, frame(-0.5, -0.1, 1.2, 3.0));
    assert!(past.is_whole());
    assert_eq!(past.size(), Vec2::new(1000.0, 500.0));
    let half = WorldRect::new(&w, frame(-0.25, 0.5, 0.5, 1.5));
    let at = drawn(&half, UVec2::new(1000, 500));
    assert_eq!(at, Some(URect::new(0, 250, 500, 500)));
    assert_eq!(half.size(), Vec2::new(500.0, 250.0));
}

#[test]
fn an_empty_rect_draws_picks_and_projects_nothing() {
    let w = window(1000, 500, 1.0);
    for (what, rect) in [
        ("no width", WorldRect::new(&w, frame(0.5, 0.0, 0.5, 1.0))),
        ("no height", WorldRect::new(&w, frame(0.0, 0.5, 1.0, 0.5))),
        (
            "turned round",
            WorldRect::new(&w, frame(0.8, 0.0, 0.2, 1.0)),
        ),
        (
            "off the screen",
            WorldRect::new(&w, frame(1.2, 0.0, 1.5, 1.0)),
        ),
        (
            "under half a pixel",
            WorldRect::new(&w, frame(0.5, 0.0, 0.5004, 1.0)),
        ),
        (
            "never laid out",
            WorldRect::new(&w, frame(0.0, 0.0, 0.0, 0.0)),
        ),
        ("no window", WorldRect::whole(&window(0, 0, 1.0))),
        ("no window height", WorldRect::whole(&window(800, 0, 1.0))),
    ] {
        assert!(rect.is_empty(), "{what}");
        assert_eq!(rect.lens_size(), Vec2::ZERO, "{what}");
        let camera = Camera::default();
        let picked = pick_camera(&camera, &lens(), &rect);
        assert!(picked.clip_from_view().is_finite(), "{what}: the lens");
        assert_eq!(picked.clip_from_view(), camera.clip_from_view(), "{what}");
        for at in [Vec2::ZERO, Vec2::new(500.0, 250.0)] {
            assert!(rect.ray(&picked, &seat(), at).is_none(), "{what}: {at}");
        }
        assert_eq!(rect.project(&picked, &seat(), Vec3::ZERO), None, "{what}");
    }
}

/// Over the whole window a pick and a projection are Bevy's own on it, bit for bit.
#[test]
fn the_whole_window_picks_and_projects_as_the_window_does() {
    for (w, h, factor) in [(1280, 720, 1.0), (1601, 901, 1.0), (2560, 1440, 1.5)] {
        let info = window(w, h, factor);
        let rect = WorldRect::whole(&info);
        let camera = pick_camera(&Camera::default(), &lens(), &rect);
        let mut plain = Camera::default();
        set_camera(
            &mut plain,
            &mut lens(),
            &GlobalTransform::IDENTITY,
            &mut Frustum::default(),
            Some(info),
        );
        assert_eq!(camera.clip_from_view(), plain.clip_from_view());
        let logical = Vec2::new(w as f32, h as f32) / factor;
        for at in [
            Vec2::ZERO,
            Vec2::new(0.1, 333.3),
            logical * 0.37,
            logical - 0.3,
            logical,
        ] {
            let ours = rect.ray(&camera, &seat(), at).expect("on the window");
            let theirs = plain.viewport_to_world(&seat(), at).unwrap();
            assert_eq!(ours.origin, theirs.origin, "{at}");
            assert_eq!(*ours.direction, *theirs.direction, "{at}");
            let point = ours.origin + *ours.direction * 31.0;
            assert_eq!(
                rect.project(&camera, &seat(), point),
                plain.world_to_viewport(&seat(), point).ok(),
                "{at}"
            );
        }
    }
}

/// The lens is the rect's unrounded shape, a point in the rect is cast as its place in it, and the
/// projection takes the ray's points back to it.
#[test]
fn a_pick_in_a_rect_is_its_place_in_it() {
    let rect = WorldRect::new(&window(1601, 901, 1.0), frame(0.1, 0.2, 0.9, 0.75));
    let camera = pick_camera(&Camera::default(), &lens(), &rect);
    let size = rect.size();
    assert!((aspect(camera.clip_from_view()) - size.x / size.y).abs() < 1e-5);
    let middle = Vec2::new(1601.0 * 0.5, 901.0 * 0.475);
    let ray = rect.ray(&camera, &seat(), middle).expect("inside");
    assert!(
        ray.direction.dot(*seat().forward()) > 0.999_999,
        "the rect's middle looks ahead: {ray:?}"
    );
    for at in [
        middle,
        Vec2::new(200.0, 200.0),
        Vec2::new(1400.0, 600.0),
        Vec2::new(161.0, 670.0),
    ] {
        let ray = rect.ray(&camera, &seat(), at).expect("inside");
        let back = rect
            .project(&camera, &seat(), ray.origin + *ray.direction * 50.0)
            .expect("ahead");
        assert!(back.distance(at) < 0.05, "{at} came back at {back}");
    }
}

/// A point outside the rect is refused and one on an edge taken (`0x4f6490`-`0x4f64b9`).
#[test]
fn a_pick_outside_the_rect_is_refused_and_its_edges_taken() {
    let rect = WorldRect::new(&window(1000, 400, 1.0), frame(0.25, 0.25, 0.75, 0.75));
    let camera = pick_camera(&Camera::default(), &lens(), &rect);
    let cast = |x: f32, y: f32| rect.ray(&camera, &seat(), Vec2::new(x, y)).is_some();
    for (x, y) in [
        (250.0, 100.0),
        (750.0, 300.0),
        (250.0, 300.0),
        (500.0, 100.0),
    ] {
        assert!(cast(x, y), "the edge ({x}, {y})");
    }
    for (x, y) in [
        (249.9, 200.0),
        (750.1, 200.0),
        (500.0, 99.9),
        (500.0, 300.1),
        (0.0, 0.0),
        (1000.0, 400.0),
    ] {
        assert!(!cast(x, y), "outside at ({x}, {y})");
    }
}

/// A projected point is tested against the frame's own rect, past the window where that is
/// (`0x4f6eaa`-`0x4f6ec8`), and a frame anchored to its corner is placed from there.
#[test]
fn a_projected_point_is_held_by_the_unclamped_frame() {
    let rect = WorldRect::new(&window(1000, 400, 1.0), frame(-0.2, 0.5, 0.5, 1.25));
    assert!(rect.holds(Vec2::new(-200.0, 500.0)));
    assert!(rect.holds(Vec2::new(500.0, 200.0)));
    assert!(!rect.holds(Vec2::new(501.0, 300.0)));
    assert!(!rect.holds(Vec2::new(100.0, 199.0)));
    assert!(rect.spans(Vec2::new(100.0, 199.0)), "across alone");
    assert!(!rect.spans(Vec2::new(-201.0, 300.0)));
    assert_eq!(rect.corner(), Vec2::new(-200.0, -100.0));
    let whole = WorldRect::whole(&window(1000, 400, 1.0));
    assert_eq!(whole.corner(), Vec2::ZERO);
}

/// With no rect of a host's, an overlay takes the camera's own target whole.
#[test]
fn with_no_host_the_cameras_target_is_the_rect() {
    let mut camera = Camera::default();
    assert_eq!(WorldViewRect::default().on(&camera), None);
    camera.computed.target_info = Some(window(640, 480, 2.0));
    assert_eq!(
        WorldViewRect::default().on(&camera),
        Some(WorldRect::whole(&window(640, 480, 2.0)))
    );
    let own = WorldRect::new(&window(100, 100, 1.0), frame(0.0, 0.0, 0.5, 0.5));
    assert_eq!(WorldViewRect(Some(own)).on(&camera), Some(own));
}
