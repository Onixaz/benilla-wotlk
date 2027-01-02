//! The world in the world frame's rect, on the whole client's schedules and frames: the lens, the
//! viewport, the pick and an overlay follow a `SetPoint` on the frame that draws it, in a target
//! the window sizes.

use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use benilla_world::camera_step::{set_camera, window_info, WorldRect, WorldViewRect};
use benilla_world::ffx_glow::FfxBackdrop;
use benilla_world::view::WorldCamera;
use bevy::camera::primitives::Frustum;
use bevy::camera::{Camera, ClearColorConfig, Projection};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use super::{RenderScale, WorldBackdrop};
use crate::ui_host::pass::{overlay_z, PlayerUiCamera, UiQuads};
use crate::ui_host::script::characterization_tests::Rig;
use crate::ui_host::script::live::with_live_world;
use crate::units::combat_text::CombatTextSpawn;

/// `OBJECT_FIELD_TYPE` as a server sends it for a player (object, unit, player).
pub(super) const OBJECT_TYPE_PLAYER: (u16, u32) = (2, 0x19);

/// The world as one frame drew and picked it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct World1 {
    aspect: f32,
    clip: Mat4,
    pub(super) active: bool,
    /// The world camera's target, its viewport's logical size and the viewport, `None` over all
    /// the target.
    target: UVec2,
    logical: Vec2,
    ground: Option<URect>,
    /// Whether the UI camera grounds on it.
    source: bool,
    pick: Option<Vec3>,
}

fn in_world() -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    lift_cover(&mut rig);
    // The stock interface out of the way of the hit test, as Alt-Z has it.
    lua(&mut rig, "UIParent:Hide()");
    rig.run(2);
    Some(rig)
}

/// The load in, as a live login's is by now (the rig streams no terrain), and the cover down: it
/// takes the pointer.
pub(super) fn lift_cover(rig: &mut Rig) {
    use benilla_world::terrain_stream::WorldLoadProgress;
    rig.app.add_systems(
        PostUpdate,
        (|mut progress: ResMut<WorldLoadProgress>| {
            *progress = WorldLoadProgress {
                ready: 1,
                total: 1,
                focus_resident: true,
                scene_ready: true,
                ..default()
            };
        })
        .before(crate::ui_host::loading_screen::LoadingCoverLayer),
    );
    rig.app
        .world_mut()
        .insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
    rig.run(2);
}

pub(super) fn lua(rig: &mut Rig, chunk: &str) {
    with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// The world frame at `(left, top)` to `(right, bottom)`, in fractions of the screen, y down.
pub(super) fn place(rig: &mut Rig, left: f32, top: f32, right: f32, bottom: f32) {
    lua(
        rig,
        &format!(
            r#"local w, h = GetScreenWidth() * UIParent:GetEffectiveScale(), 768
               CharzWorld = CharzWorld or WorldFrame
               CharzWorld:ClearAllPoints()
               CharzWorld:SetPoint("TOPLEFT", nil, "TOPLEFT", {left} * w, ({top}) * -h)
               CharzWorld:SetPoint("BOTTOMRIGHT", nil, "TOPLEFT", {right} * w, ({bottom}) * -h)"#
        ),
    );
}

pub(super) fn point_at(rig: &mut Rig, at: Vec2) {
    let world = rig.app.world_mut();
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    let mut window = windows.single_mut(world).expect("one window");
    window.set_cursor_position(Some(at));
}

fn view(rig: &mut Rig) -> World1 {
    let world = rig.app.world_mut();
    let (camera, lens, entity) = world
        .query_filtered::<(&Camera, &Projection, Entity), With<WorldCamera>>()
        .single(world)
        .expect("one world camera");
    let Projection::Perspective(p) = lens else {
        panic!("a perspective world")
    };
    let mut seen = World1 {
        aspect: p.aspect_ratio,
        clip: camera.clip_from_view(),
        active: camera.is_active,
        target: camera.physical_target_size().expect("a target"),
        logical: camera.logical_viewport_size().expect("a target"),
        ground: camera.viewport.as_ref().map(|v| URect {
            min: v.physical_position,
            max: v.physical_position + v.physical_size,
        }),
        source: false,
        pick: world
            .resource::<crate::target::PickOcclusion>()
            .ray
            .map(|d| *d),
    };
    assert_eq!(
        seen.target,
        world.resource::<WorldBackdrop>().render_size(),
        "the camera is on the size-carrier's size"
    );
    let backdrop = world
        .query_filtered::<&FfxBackdrop, With<PlayerUiCamera>>()
        .single(world)
        .expect("one UI camera");
    seen.source = backdrop.source == Some(entity);
    seen
}

pub(super) fn frame(rig: &mut Rig) -> World1 {
    rig.run(1);
    view(rig)
}

fn rect(rig: &Rig) -> WorldRect {
    rig.app
        .world()
        .resource::<WorldViewRect>()
        .0
        .expect("a window")
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// The direction the world camera looks and the ray `at` casts through its drawn lens.
fn cast(rig: &mut Rig, at: Vec2) -> Option<Vec3> {
    let rect = rect(rig);
    let world = rig.app.world_mut();
    let (camera, global) = world
        .query_filtered::<(&Camera, &GlobalTransform), With<WorldCamera>>()
        .single(world)
        .unwrap();
    rect.ray(camera, global, at).map(|r| *r.direction)
}

/// The stock world frame: the window's own size, lens, target and picks, bit for bit, at any render
/// scale, with no viewport of the camera's own.
#[test]
fn the_stock_world_frame_draws_and_picks_as_the_whole_window() {
    let Some(mut rig) = in_world() else {
        return;
    };
    let at = Vec2::new(401.5, 222.25);
    point_at(&mut rig, at);
    for scale in [1.0, 0.5, 0.67] {
        rig.app.insert_resource(RenderScale(scale));
        rig.run(1);
        let seen = frame(&mut rig);
        let world = rig.app.world_mut();
        let window = world
            .query_filtered::<&Window, With<PrimaryWindow>>()
            .single(world)
            .unwrap();
        let info = window_info(window);
        let want = (info.physical_size.as_vec2() * scale).round().as_uvec2();
        assert_eq!(seen.target, want, "{scale}");
        assert!(rect(&rig).is_whole());
        assert_eq!((seen.source, seen.ground), (true, None), "{scale}");
        // The plain window's lens and ray, as Bevy has them.
        let world = rig.app.world_mut();
        let (camera, lens, global) = world
            .query_filtered::<(&Camera, &Projection, &GlobalTransform), With<WorldCamera>>()
            .single(world)
            .unwrap();
        let (mut plain, mut lens) = (camera.clone(), lens.clone());
        set_camera(
            &mut plain,
            &mut lens,
            global,
            &mut Frustum::default(),
            Some(info),
        );
        assert_eq!(seen.clip, plain.clip_from_view(), "{scale}");
        let ray = plain.viewport_to_world(global, at).unwrap();
        assert_eq!(seen.pick, Some(*ray.direction), "{scale}");
    }
}

/// `SetPoint` on the world frame moves the lens, the viewport and the pick on the frame that lays it
/// out.
#[test]
fn a_set_point_moves_the_world_on_the_frame_that_lays_it_out() {
    let Some(mut rig) = in_world() else {
        return;
    };
    let at = Vec2::new(320.0, 360.0);
    point_at(&mut rig, at);
    let before = frame(&mut rig);
    place(&mut rig, 0.0, 0.25, 0.5, 0.75);
    let seen = frame(&mut rig);
    // 1280 by 720: (0, 180) to (640, 540).
    assert!(near(seen.aspect, 640.0 / 360.0), "{seen:?}");
    assert_eq!(seen.target, UVec2::new(1280, 720), "the window's");
    assert_eq!(seen.logical, Vec2::new(640.0, 360.0));
    assert_eq!(seen.ground, Some(URect::new(0, 180, 640, 540)));
    assert!(seen.source && seen.active);
    // The rect's middle looks along the camera, where the window's left half did not.
    let ahead = {
        let world = rig.app.world_mut();
        let mut cams = world.query_filtered::<&GlobalTransform, With<WorldCamera>>();
        *cams.single(world).unwrap().forward()
    };
    let pick = seen.pick.expect("inside the rect");
    assert!(pick.distance(ahead) < 1e-3, "{pick} against {ahead}");
    assert_eq!(cast(&mut rig, at), seen.pick, "the draw's lens casts it");
    assert_ne!(before.pick, seen.pick);

    place(&mut rig, 0.0, 0.0, 0.25, 1.0);
    let seen = frame(&mut rig);
    assert!(near(seen.aspect, 320.0 / 720.0), "{seen:?}");
    assert_eq!(seen.ground, Some(URect::new(0, 0, 320, 720)));
}

/// A point off the rect is no pick, and one on its edge is (`0x4f6490`-`0x4f64b9`).
#[test]
fn a_pick_off_the_rect_is_refused() {
    let Some(mut rig) = in_world() else {
        return;
    };
    place(&mut rig, 0.25, 0.25, 0.75, 0.75);
    for (at, taken) in [
        (Vec2::new(640.0, 360.0), true),
        (Vec2::new(321.0, 181.0), true),
        (Vec2::new(300.0, 360.0), false),
        (Vec2::new(980.0, 360.0), false),
        (Vec2::new(640.0, 170.0), false),
        (Vec2::new(640.0, 560.0), false),
    ] {
        point_at(&mut rig, at);
        assert_eq!(frame(&mut rig).pick.is_some(), taken, "{at}");
    }
}

/// The hit test runs in the world frame's walk slot, on the drain ahead of the walk; what an
/// `OnUpdate` after it lays out is the lens's on that frame and the pick's on the next.
#[test]
fn an_on_updates_rect_is_the_lens_now_and_the_pick_next() {
    let Some(mut rig) = in_world() else {
        return;
    };
    point_at(&mut rig, Vec2::new(100.0, 100.0));
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame", nil, nil)
           f:SetFrameStrata("HIGH")
           f:SetScript("OnUpdate", function()
               if CHARZ_MOVE then
                   CHARZ_MOVE = nil
                   WorldFrame:ClearAllPoints()
                   WorldFrame:SetPoint("BOTTOMRIGHT")
                   WorldFrame:SetWidth(600) WorldFrame:SetHeight(300)
               end
           end)"#,
    );
    frame(&mut rig);
    lua(&mut rig, "CHARZ_MOVE = true");
    let seen = frame(&mut rig);
    assert!(near(seen.aspect, 2.0), "{seen:?}");
    assert!(seen.pick.is_some(), "the hit test ran ahead of the write");
    assert!(frame(&mut rig).pick.is_none(), "and behind it a frame on");
}

/// A rect past the screen is clamped to it (`0x4f5acc`-`0x4f5b3d`).
#[test]
fn a_rect_past_the_screen_is_the_screens_part_of_it() {
    let Some(mut rig) = in_world() else {
        return;
    };
    let stock = frame(&mut rig);
    place(&mut rig, -0.5, -0.5, 1.5, 1.25);
    let seen = frame(&mut rig);
    assert_eq!(
        (seen.clip, seen.target, seen.ground),
        (stock.clip, stock.target, None)
    );
    place(&mut rig, 0.5, -0.5, 1.5, 0.5);
    let seen = frame(&mut rig);
    assert!(near(seen.aspect, 640.0 / 360.0), "{seen:?}");
    assert_eq!(seen.ground, Some(URect::new(640, 0, 1280, 360)));
}

/// No width or height draws no world (`0x4f8f0d`, `0x4f8f1e`) and moves neither the lens nor the
/// target; the world is back, on its ground, on the frame the rect is.
#[test]
fn an_empty_rect_draws_no_world_and_the_next_one_does() {
    let Some(mut rig) = in_world() else {
        return;
    };
    point_at(&mut rig, Vec2::new(640.0, 360.0));
    place(&mut rig, 0.25, 0.25, 0.75, 0.75);
    let drawn = frame(&mut rig);
    assert!(drawn.source && drawn.active && drawn.pick.is_some());
    for (left, top, right, bottom) in [
        (0.5, 0.0, 0.5, 1.0),
        (0.0, 0.5, 1.0, 0.5),
        (0.75, 0.0, 0.25, 1.0),
        (1.25, 0.0, 1.5, 1.0),
    ] {
        place(&mut rig, left, top, right, bottom);
        for _ in 0..2 {
            let seen = frame(&mut rig);
            assert!(!seen.active, "{seen:?}");
            assert_eq!(seen.pick, None);
            assert_eq!((seen.clip, seen.target), (drawn.clip, drawn.target));
            assert!(seen.clip.is_finite());
        }
        place(&mut rig, 0.25, 0.25, 0.75, 0.75);
        let back = frame(&mut rig);
        assert!(back.active && back.source, "{back:?}");
        assert_eq!(back.ground, drawn.ground);
        assert!(back.pick.is_some());
    }
}

/// A window with no size draws no world either (`0x4f8edc`, `0x4f8eef`).
#[test]
fn a_window_with_no_size_draws_no_world() {
    let Some(mut rig) = in_world() else {
        return;
    };
    let drawn = frame(&mut rig);
    let size = |rig: &mut Rig, w: u32, h: u32| {
        let world = rig.app.world_mut();
        let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = windows.single_mut(world).unwrap();
        window.resolution.set_physical_resolution(w, h);
    };
    size(&mut rig, 0, 0);
    let seen = frame(&mut rig);
    assert!(!seen.active, "{seen:?}");
    assert_eq!((seen.clip, seen.target), (drawn.clip, drawn.target));
    size(&mut rig, 1280, 720);
    rig.run(1);
    let back = frame(&mut rig);
    assert!(back.active && back.source);
    assert_eq!((back.clip, back.target), (drawn.clip, drawn.target));
}

/// The frame is found by its kind: neither the global's name nor the frame's methods lead to it.
#[test]
fn a_replaced_world_frame_global_changes_nothing() {
    let Some(mut rig) = in_world() else {
        return;
    };
    let stock = frame(&mut rig);
    lua(
        &mut rig,
        r#"CharzWorld = WorldFrame
           CharzWorld.GetRect = function() return 0, 0, 10, 10 end
           WorldFrame = CreateFrame("Frame", nil, nil)
           WorldFrame:SetPoint("CENTER") WorldFrame:SetWidth(50) WorldFrame:SetHeight(50)"#,
    );
    let seen = frame(&mut rig);
    assert_eq!(
        (seen.clip, seen.target, seen.ground),
        (stock.clip, stock.target, None)
    );
    place(&mut rig, 0.0, 0.0, 0.5, 0.5);
    let seen = frame(&mut rig);
    assert_eq!(seen.ground, Some(URect::new(0, 0, 640, 360)));
}

/// A window resize, the UI scale and the render scale under a rect of an addon's own: the target
/// follows the window and the render scale, the viewport its part of the target, and the lens only
/// the rect.
#[test]
fn a_rect_holds_through_a_resize_a_ui_scale_and_a_render_scale() {
    let Some(mut rig) = in_world() else {
        return;
    };
    lua(
        &mut rig,
        r#"WorldFrame:ClearAllPoints()
           WorldFrame:SetPoint("TOPLEFT", 96, -192)
           WorldFrame:SetPoint("BOTTOMRIGHT", -96, 96)"#,
    );
    // The root is 768 units tall: 96 of them are an eighth of the window's height.
    let expect = |rig: &mut Rig, what: &str, w: f32, h: f32, scale: f32| {
        let seen = frame(rig);
        let u = h / 768.0;
        let (left, top) = (96.0 * u, 192.0 * u);
        let (right, bottom) = (w - 96.0 * u, h - 96.0 * u);
        let target = (Vec2::new(w, h) * scale).round();
        assert_eq!(seen.target, target.as_uvec2(), "{what}");
        let of = target / Vec2::new(w, h);
        let min = (Vec2::new(left, top) * of + 0.5).trunc();
        let size = (Vec2::new(right, bottom) * of - min + 0.5).trunc();
        let ground = URect {
            min: min.as_uvec2(),
            max: (min + size).as_uvec2(),
        };
        assert_eq!(seen.ground, Some(ground), "{what}");
        let aspect = (right - left) / (bottom - top);
        assert!(near(seen.aspect, aspect), "{what}: {seen:?}, not {aspect}");
        seen
    };
    let full = expect(&mut rig, "at rest", 1280.0, 720.0, 1.0);
    rig.app.insert_resource(RenderScale(0.67));
    let scaled = expect(&mut rig, "the render scale", 1280.0, 720.0, 0.67);
    assert_eq!(
        scaled.clip, full.clip,
        "the lens is the rect's, not the target's"
    );
    lua(
        &mut rig,
        r#"SetCVar("useUiScale", "1") SetCVar("uiScale", "0.7")"#,
    );
    rig.run(1);
    expect(&mut rig, "the UI scale", 1280.0, 720.0, 0.67);
    let world = rig.app.world_mut();
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    let mut window = windows.single_mut(world).unwrap();
    window.resolution.set(1000.0, 900.0);
    expect(&mut rig, "the resize", 1000.0, 900.0, 0.67);
}

/// A rect an addon shakes every frame moves the viewport alone (`0x4f905a`): the target, with every
/// texture of the frame's sized by it, is the window's and stands (`0x8c17dd`).
#[test]
fn a_shaking_rect_makes_no_new_target() {
    let Some(mut rig) = in_world() else {
        return;
    };
    let image = |rig: &Rig| rig.app.world().resource::<WorldBackdrop>().image.id();
    let stock = (frame(&mut rig).target, image(&rig));
    let mut last = None;
    for shake in 1..12_u16 {
        let off = f32::from(shake) / 200.0;
        // Moved, then moved and stretched.
        let wide = if shake % 2 == 0 { 1.0 } else { 1.0 + off };
        place(&mut rig, off, off, wide, 1.0 - off);
        let seen = frame(&mut rig);
        assert!(seen.ground.is_some() && seen.ground != last, "{seen:?}");
        assert_eq!((seen.target, image(&rig)), stock, "{seen:?}");
        last = seen.ground;
    }
}

/// With no world drawn, what the UI draws on is black: the camera of its own clears to it. A world
/// in part of its target has the rest drawn black in the target, for the effect to read, which its
/// own clear asks for.
#[test]
fn the_screen_without_a_world_is_black() {
    let Some(mut rig) = in_world() else {
        return;
    };
    place(&mut rig, 0.5, 0.25, 0.5, 0.75);
    assert!(!frame(&mut rig).active);
    let world = rig.app.world_mut();
    let own = world
        .query_filtered::<&Camera, With<WorldCamera>>()
        .single(world)
        .unwrap();
    assert!(matches!(own.clear_color, ClearColorConfig::Default));
    let camera = world
        .query_filtered::<&Camera, With<PlayerUiCamera>>()
        .single(world)
        .unwrap();
    let ClearColorConfig::Custom(clear) = camera.clear_color else {
        panic!("its own clear: {:?}", camera.clear_color)
    };
    let clear = clear.to_srgba();
    assert_eq!((clear.red, clear.green, clear.blue), (0.0, 0.0, 0.0));
}

/// A creature's guid.
const NPC: u64 = 0xF130_0000_0000_0101;

/// The point `ahead` of the world camera, `right` and `up` of its axis, in yards.
fn off_camera(rig: &mut Rig, right: f32, up: f32, ahead: f32) -> Vec3 {
    let world = rig.app.world_mut();
    let mut cams = world.query_filtered::<&Transform, With<WorldCamera>>();
    let pose = *cams.single(world).unwrap();
    pose.translation + pose.right() * right + pose.up() * up + pose.forward() * ahead
}

/// A damage number over a unit of the test's own at `at`.
fn number(rig: &mut Rig, at: Vec3) {
    let world = rig.app.world_mut();
    let anchor = world.spawn(Transform::from_translation(at)).id();
    world.write_message(CombatTextSpawn {
        anchor,
        text: "1234".into(),
        category: 1,
        color: None,
    });
}

/// The box of the overlays drawn at `keys`.
fn drawn(rig: &Rig, keys: std::ops::Range<u64>) -> Option<Rect> {
    let quads = &rig.app.world().resource::<UiQuads>().overlays;
    quads
        .iter()
        .filter(|q| {
            q.layer == crate::ui_host::screen_layer::ScreenLayer::Ui && keys.contains(&q.z_key)
        })
        .map(|q| q.rect)
        .reduce(|a, b| a.union(b))
}

const NUMBERS: std::ops::Range<u64> = overlay_z::WORLD_TEXT..overlay_z::BUBBLE;
const BUBBLES: std::ops::Range<u64> = overlay_z::BUBBLE..overlay_z::VPLATE;

/// The shown nameplate's top centre in the window, y down.
fn plate(rig: &mut Rig) -> Option<Vec2> {
    let at = with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<f32>>(
            r#"for _, f in ipairs({(CharzWorld or WorldFrame):GetChildren()}) do
                   if f:IsShown() and not f:GetName() and f:GetObjectType() == "Frame" then
                       local x, k = f:GetCenter(), f:GetEffectiveScale() / 768
                       return {x * k, 1 - f:GetTop() * k}
                   end
               end
               return {}"#,
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    // Both axes in 768ths of the window's height.
    (at.len() == 2).then(|| Vec2::new(at[0], at[1]) * 720.0)
}

/// A creature 12 yards ahead of the camera and `right` of its axis, on the frame that streams it.
fn creature(rig: &mut Rig, right: f32) {
    let at = benilla_assets::coords::bevy_to_wow(off_camera(rig, right, 0.0, 12.0));
    let fields = [
        (2, 0x9),
        (FIELD_UNIT_HEALTH, 500),
        (FIELD_UNIT_MAXHEALTH, 500),
        (FIELD_UNIT_LEVEL, 30),
    ];
    rig.send(SessionEvent::ObjectCreate {
        guid: NPC,
        kind: EntityKind::Unit,
        display_id: None,
        position: at,
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&fields).into_created(ObjectType::Unit),
    });
    rig.run(3);
    // The model's box and sphere, which the culls judge a unit by (`0x780240`).
    let world = rig.app.world_mut();
    let mut units = world.query::<(Entity, &benilla_session::net::Guid)>();
    let (npc, _) = units
        .iter(world)
        .find(|(_, guid)| guid.0 == NPC)
        .expect("the creature");
    world
        .entity_mut(npc)
        .insert(benilla_world::scene_list::SceneBounds {
            bbox: [Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 2.0, 0.5)],
            radius: 1.0,
        });
}

/// The creature's place, after `to` moves it.
fn creature_at(rig: &mut Rig, to: Option<Vec3>) -> Vec3 {
    let world = rig.app.world_mut();
    let mut units = world.query::<(&benilla_session::net::Guid, &mut Transform)>();
    let (_, mut at) = units
        .iter_mut(world)
        .find(|(guid, _)| guid.0 == NPC)
        .expect("the creature");
    if let Some(to) = to {
        at.translation = to;
    }
    at.translation
}

/// A clock of `ms` a frame, whatever the frame takes.
fn clock(rig: &mut Rig, ms: u64) {
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(ms),
        ));
}

/// A line of the creature's, its bubble in whole, on a clock of 50 ms a frame.
fn say_shown(rig: &mut Rig) {
    clock(rig, 50);
    let say = benilla_ui::frames::chat::event::ChatEventKind::MonsterSay;
    let line = "one two three four five six seven eight nine ten";
    crate::units::chat_bubble::spawn_bubble(rig.app.world_mut(), NPC, say, line);
    rig.run(8);
    assert_eq!(bubble_alpha(rig), 1.0, "a bubble in whole");
}

/// The drawn bubble's alpha, its text's: 0 with none drawn.
fn bubble_alpha(rig: &Rig) -> f32 {
    let quads = &rig.app.world().resource::<UiQuads>().overlays;
    quads
        .iter()
        .find(|q| BUBBLES.contains(&q.z_key))
        .map_or(0.0, |q| q.color[3])
}

/// A floating number, a chat bubble and a nameplate over a unit land where the rect's projection
/// puts it, on the frame the rect moves (`0x7e71fe`, `0x56c3be`, `0x71574a`).
#[test]
fn the_overlays_land_in_the_rect_on_its_frame() {
    let Some(mut rig) = in_world() else {
        return;
    };
    // Each overlay's middle across and its foot, with the rect over the whole window and over two
    // quarters of it: the quarters' aspect is the window's, so each shows the same world.
    let seen = |rig: &mut Rig, at: &dyn Fn(&mut Rig) -> Option<Vec2>| {
        [(0.0, 0.0, 1.0), (0.0, 0.0, 0.5), (0.5, 0.5, 1.0)].map(|(left, top, end)| {
            place(rig, left, top, end, end);
            rig.run(1);
            at(rig).expect("the overlay is drawn")
        })
    };
    let check = |what: &str, [whole, first, last]: [Vec2; 3], slack: f32| {
        assert!(whole.x > 660.0, "{what}: {whole}, right of the middle");
        assert!(
            (first.x - whole.x / 2.0).abs() < 1.5,
            "{what}: {first} for {whole}"
        );
        let shift = last - first - Vec2::new(640.0, 360.0);
        assert!(
            shift.x.abs() < 1.5 && shift.y.abs() < slack,
            "{what}: {first}, then {last}"
        );
    };
    let foot = |r: Rect| Vec2::new(r.center().x, r.max.y);
    clock(&mut rig, 10);
    creature(&mut rig, 1.0);
    let say = benilla_ui::frames::chat::event::ChatEventKind::MonsterSay;
    crate::units::chat_bubble::spawn_bubble(rig.app.world_mut(), NPC, say, "one two three");
    let bubble = seen(&mut rig, &|rig| drawn(rig, BUBBLES).map(foot));
    check("the bubble", bubble, 1.5);
    let at = off_camera(&mut rig, 1.0, 0.0, 12.0);
    number(&mut rig, at);
    // Past the 150 ms its shadow fades in over, which widens the box.
    rig.run(20);
    let number = seen(&mut rig, &|rig| drawn(rig, NUMBERS).map(foot));
    // It rises on the clock between two frames.
    check("the number", number, 12.0);
    lua(
        &mut rig,
        "SetCVar('nameplateShowFriends', '1') SetCVar('nameplateShowEnemies', '1')",
    );
    rig.run(2);
    let plate = seen(&mut rig, &plate);
    check("the plate", plate, 1.5);
}

/// A unit off the rect: no nameplate (`0x71574a`) and no floating number across (`0x7e7208`,
/// `0x7e7210`), and a number above it over the rect's edge, which only the screen bounds
/// (`0x7e7292`-`0x7e72ea`). Its bubble is seated where it stands (`0x56c3c3`) and fades there, the
/// scene cull having left the speaker out (`0x56c5d4`, `0x79310e`).
#[test]
fn an_overlay_off_the_rect_is_its_callers_to_refuse() {
    let Some(mut rig) = in_world() else {
        return;
    };
    creature(&mut rig, 4.0);
    say_shown(&mut rig);
    place(&mut rig, 0.0, 0.0, 0.125, 1.0);
    let beside = off_camera(&mut rig, 4.0, 0.0, 12.0);
    number(&mut rig, beside);
    rig.run(1);
    assert_eq!(drawn(&rig, NUMBERS), None, "off its side");
    let bubble = drawn(&rig, BUBBLES).expect("a bubble");
    assert!(bubble.center().x > 160.0, "{bubble:?}, past the rect");
    let mut last = 1.0;
    // The cull of the render behind the first frame, then 250 ms at 50 a frame.
    for _ in 0..4 {
        rig.run(1);
        let alpha = bubble_alpha(&rig);
        assert!(alpha < last, "{alpha} behind {last}");
        assert_eq!(drawn(&rig, BUBBLES), Some(bubble), "where it stands");
        last = alpha;
    }
    rig.run(2);
    assert_eq!(drawn(&rig, BUBBLES), None, "faded out");
    // A new line of a speaker the scene leaves out never shows (`0x56c5fd`).
    let say = benilla_ui::frames::chat::event::ChatEventKind::MonsterSay;
    crate::units::chat_bubble::spawn_bubble(rig.app.world_mut(), NPC, say, "one two three");
    for _ in 0..8 {
        rig.run(1);
        assert_eq!(drawn(&rig, BUBBLES), None, "never in");
    }
    place(&mut rig, 0.0, 0.0, 1.0, 1.0);
    rig.run(8);
    assert_eq!(bubble_alpha(&rig), 1.0, "back with the rect");
    place(&mut rig, 0.0, 0.0, 0.125, 1.0);
    lua(
        &mut rig,
        "SetCVar('nameplateShowFriends', '1') SetCVar('nameplateShowEnemies', '1')",
    );
    rig.run(2);
    assert_eq!(plate(&mut rig), None);
    place(&mut rig, 0.0, 0.0, 1.0, 1.0);
    rig.run(1);
    assert!(plate(&mut rig).is_some(), "back with the rect");

    place(&mut rig, 0.0, 0.25, 1.0, 1.0);
    let above = off_camera(&mut rig, 0.0, 14.0, 12.0);
    number(&mut rig, above);
    rig.run(1);
    let number = drawn(&rig, NUMBERS).expect("a number above the rect");
    assert!(number.max.y < 180.0, "{number:?}, over the rect's top");
}

/// A world frame whose anchors give it no rect draws the world in its last one, and refuses every
/// floating number, which is deleted (`0x7e71cf`, `0x7e5214`).
#[test]
fn a_world_frame_with_no_rect_deletes_the_numbers() {
    let Some(mut rig) = in_world() else {
        return;
    };
    place(&mut rig, 0.0, 0.0, 1.0, 0.75);
    let stood = frame(&mut rig).ground;
    let at = off_camera(&mut rig, 0.0, 0.0, 12.0);
    number(&mut rig, at);
    rig.run(1);
    assert!(drawn(&rig, NUMBERS).is_some(), "a number");
    // One corner and no size of its own.
    lua(
        &mut rig,
        "CharzWorld:ClearAllPoints() CharzWorld:SetPoint('TOPLEFT', 10, -10)",
    );
    let seen = frame(&mut rig);
    assert!(seen.active, "the world stands: {seen:?}");
    assert_eq!(seen.ground, stood);
    assert_eq!(drawn(&rig, NUMBERS), None, "refused");
    place(&mut rig, 0.0, 0.0, 1.0, 0.75);
    rig.run(1);
    assert_eq!(drawn(&rig, NUMBERS), None, "and deleted");
}

/// A window with no size draws no number and deletes none: the text's step is ahead of the render
/// that returns (`0x4fb036`, `0x4fb03d`), and asks for no window.
#[test]
fn a_window_with_no_size_keeps_the_numbers() {
    let Some(mut rig) = in_world() else {
        return;
    };
    let at = off_camera(&mut rig, 0.0, 0.0, 12.0);
    number(&mut rig, at);
    rig.run(1);
    assert!(drawn(&rig, NUMBERS).is_some(), "a number");
    let size = |rig: &mut Rig, w: u32, h: u32| {
        let world = rig.app.world_mut();
        let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = windows.single_mut(world).unwrap();
        window.resolution.set_physical_resolution(w, h);
        rig.run(1);
    };
    size(&mut rig, 0, 0);
    assert_eq!(drawn(&rig, NUMBERS), None, "nowhere to draw");
    size(&mut rig, 1280, 720);
    assert!(drawn(&rig, NUMBERS).is_some(), "the number again");
}

/// With no world to draw the render returns ahead of the walk that seats the bubbles (`0x4f8f0d`,
/// `0x4f9248`): each stays drawn where the last one anchored it, by the world frame's bottom left
/// corner (`0x56c4bb`), and one never seated is not drawn.
#[test]
fn a_bubble_keeps_its_seat_through_an_empty_rect() {
    let Some(mut rig) = in_world() else {
        return;
    };
    creature(&mut rig, 1.0);
    let say = benilla_ui::frames::chat::event::ChatEventKind::MonsterSay;
    // No height, on the window's bottom edge.
    place(&mut rig, 0.0, 1.0, 1.0, 1.0);
    crate::units::chat_bubble::spawn_bubble(rig.app.world_mut(), NPC, say, "one two three");
    rig.run(2);
    assert_eq!(drawn(&rig, BUBBLES), None, "never seated");
    place(&mut rig, 0.0, 0.0, 1.0, 1.0);
    rig.run(1);
    let seated = drawn(&rig, BUBBLES).expect("a bubble");
    place(&mut rig, 0.0, 1.0, 1.0, 1.0);
    for _ in 0..3 {
        assert!(!frame(&mut rig).active);
        assert_eq!(drawn(&rig, BUBBLES), Some(seated), "where it was");
    }
    // The corner it is anchored to, a quarter across and up.
    place(&mut rig, 0.25, 0.75, 0.25, 0.75);
    rig.run(1);
    let moved = drawn(&rig, BUBBLES).expect("a bubble");
    let shift = moved.min - seated.min - Vec2::new(320.0, -180.0);
    assert!(
        shift.abs().max_element() < 1.0,
        "{seated:?}, then {moved:?}"
    );
    place(&mut rig, 0.0, 0.0, 1.0, 1.0);
    rig.run(1);
    assert_eq!(drawn(&rig, BUBBLES), Some(seated), "seated again");
}

/// A speaker behind the camera is given no new seat (`0x56c3c7`): its bubble fades where the last
/// render put it, over 250 ms, and is seated again ahead of it.
#[test]
fn a_bubble_behind_the_camera_fades_at_its_last_seat() {
    let Some(mut rig) = in_world() else {
        return;
    };
    creature(&mut rig, 1.0);
    say_shown(&mut rig);
    let seated = drawn(&rig, BUBBLES).expect("a bubble");
    let ahead = creature_at(&mut rig, None);
    let behind = off_camera(&mut rig, 0.0, 0.0, -4.0);
    let mut last = 1.0;
    // The cull of the render behind the first frame, then 250 ms at 50 a frame.
    for frame in 0..5 {
        creature_at(&mut rig, Some(behind));
        rig.run(1);
        assert_eq!(drawn(&rig, BUBBLES), Some(seated), "frame {frame}");
        let alpha = bubble_alpha(&rig);
        assert!(alpha < last || frame == 0, "{alpha} behind {last}");
        last = alpha;
    }
    for _ in 0..2 {
        creature_at(&mut rig, Some(behind));
        rig.run(1);
    }
    assert_eq!(drawn(&rig, BUBBLES), None, "faded out");
    creature_at(&mut rig, Some(ahead));
    rig.run(8);
    assert_eq!(drawn(&rig, BUBBLES), Some(seated), "seated again");
}

/// A render projects the point the world step stored (`0x56c3b5`) and never the unit's own place: a
/// speaker walking on while its model loads leaves its bubble behind (`0x56c546`).
#[test]
fn a_loading_speaker_walks_away_from_its_bubble() {
    #[derive(Resource)]
    struct Loading(bool);
    let Some(mut rig) = in_world() else {
        return;
    };
    creature(&mut rig, 0.0);
    rig.app.insert_resource(Loading(false)).add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
        |loading: Res<Loading>,
         units: Query<(Entity, &benilla_session::net::Guid)>,
         mut c: Commands| {
            for (unit, _) in units.iter().filter(|u| loading.0 && u.1 .0 == NPC) {
                c.entity(unit)
                    .remove::<crate::units::entities::VisualAttached>();
            }
        },
    );
    say_shown(&mut rig);
    let seated = drawn(&rig, BUBBLES).expect("a bubble");
    let aside = off_camera(&mut rig, 1.0, 0.0, 12.0);
    rig.app.insert_resource(Loading(true));
    for _ in 0..3 {
        creature_at(&mut rig, Some(aside));
        rig.run(1);
        assert_eq!(drawn(&rig, BUBBLES), Some(seated), "where it was");
    }
    rig.app.insert_resource(Loading(false));
    rig.run(3);
    let after = drawn(&rig, BUBBLES).expect("a bubble");
    assert!(after.min.x > seated.min.x + 20.0, "{seated:?}, {after:?}");
}

/// The world step reads the unit where the frame's movement left it (`0x6f1490`, ahead of the
/// paint), so a walking speaker's bubble is over it in the frame that draws it.
#[test]
fn a_walking_speakers_bubble_keeps_up_with_it() {
    let Some(mut rig) = in_world() else {
        return;
    };
    creature(&mut rig, -3.0);
    say_shown(&mut rig);
    let from = creature_at(&mut rig, None);
    let to = off_camera(&mut rig, 3.0, 0.0, 12.0);
    let [start, end] = [from, to].map(benilla_assets::coords::bevy_to_wow);
    rig.send(SessionEvent::MonsterMove {
        guid: NPC,
        transport: None,
        seat: -1,
        exit_voluntary: false,
        start,
        spline_id: 9,
        path: vec![start, end],
        facing: benilla_protocol::MonsterMoveFacing::None,
        stop: false,
        duration_ms: 600,
        flying: true,
        run_mode: true,
        arc: None,
        facing_fixed: false,
        falling: false,
        animation: None,
        cycle: None,
        spline_flags: 0,
        waypoints: vec![end],
    });
    let mut last = from;
    let mut walked = 0;
    for frame in 0..8 {
        rig.run(1);
        let at = creature_at(&mut rig, None);
        walked += u32::from((at - last).length() > 0.3);
        last = at;
        let bubble = drawn(&rig, BUBBLES).expect("a bubble").center().x;
        let world = rig.app.world_mut();
        let (camera, pose) = world
            .query_filtered::<(&Camera, &GlobalTransform), With<WorldCamera>>()
            .single(world)
            .unwrap();
        // A model without the attachment: 2.5 yd up (`0x746c92`), and 0.7 more (`0x56c769`).
        let point = at + Vec3::Y * 3.2;
        let over = camera.world_to_viewport(pose, point).expect("ahead").x;
        assert!((bubble - over).abs() < 2.0, "{frame}: {bubble} for {over}");
    }
    assert!(walked >= 6, "{walked} frames of a walk");
}

/// Alt-Z hides the bubbles with the interface and shows them again (`0x56c559`), over the unit where
/// it is by then; a hidden one's fade runs on.
#[test]
fn a_hidden_interface_draws_no_bubble() {
    let Some(mut rig) = in_world() else {
        return;
    };
    creature(&mut rig, 0.0);
    say_shown(&mut rig);
    let seated = drawn(&rig, BUBBLES).expect("a bubble");
    lua(&mut rig, "SetUIVisibility(false)");
    let aside = off_camera(&mut rig, 1.0, 0.0, 12.0);
    for _ in 0..3 {
        creature_at(&mut rig, Some(aside));
        rig.run(1);
        assert_eq!(drawn(&rig, BUBBLES), None, "hidden");
    }
    lua(&mut rig, "SetUIVisibility(true)");
    rig.run(1);
    assert_eq!(bubble_alpha(&rig), 1.0, "shown in whole");
    let after = drawn(&rig, BUBBLES).expect("a bubble");
    assert!(after.min.x > seated.min.x + 20.0, "{seated:?}, {after:?}");

    let say = benilla_ui::frames::chat::event::ChatEventKind::MonsterSay;
    lua(&mut rig, "SetUIVisibility(false)");
    crate::units::chat_bubble::spawn_bubble(rig.app.world_mut(), NPC, say, "one two three");
    rig.run(8);
    assert_eq!(drawn(&rig, BUBBLES), None, "a new line's too");
    lua(&mut rig, "SetUIVisibility(true)");
    rig.run(1);
    assert_eq!(bubble_alpha(&rig), 1.0, "its fade ran hidden");
}

/// The nameplates' levels and colours flags wait for a walk: with no world to draw the render
/// returns ahead of it and of the clears behind it (`0x4f8f0d`, `0x4f8f1e`; `0x4f90bd`, `0x4f90c4`).
#[test]
fn the_nameplate_flags_outlive_an_empty_rect() {
    let Some(mut rig) = in_world() else {
        return;
    };
    creature(&mut rig, 1.0);
    lua(
        &mut rig,
        "SetCVar('nameplateShowFriends', '1') SetCVar('nameplateShowEnemies', '1')",
    );
    rig.run(2);
    assert!(plate(&mut rig).is_some(), "a plate");
    let flags = |rig: &mut Rig| {
        with_live_world(rig.app.world_mut(), |s| {
            (s.nameplate_levels(), s.nameplate_colours())
        })
        .expect("a VM")
    };
    assert_eq!(flags(&mut rig), (false, false), "at rest");
    place(&mut rig, 0.5, 0.0, 0.5, 1.0);
    rig.run(1);
    with_live_world(rig.app.world_mut(), |s| {
        s.set_nameplate_levels(true);
        s.set_nameplate_colours(true);
    })
    .expect("a VM");
    rig.run(2);
    assert_eq!(flags(&mut rig), (true, true), "no walk yet");
    assert!(plate(&mut rig).is_some(), "and the plate stands");
    place(&mut rig, 0.0, 0.0, 1.0, 1.0);
    rig.run(1);
    assert_eq!(flags(&mut rig), (false, false), "walked");
}
