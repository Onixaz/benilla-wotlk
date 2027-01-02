//! `MouselookStart`/`MouselookStop` against the look session: each button message, the pass's
//! head and the session run as the frame runs them, with the VM's calls in between.

use benilla_ui::script::UiScript;
use bevy::ecs::system::RunSystemOnce;
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::math::DVec2;

use super::super::camera_dynamics::{CameraOptions, SubjectState};
use super::*;

/// What the session's caller keeps between frames.
#[derive(Resource, Default)]
struct Hand {
    face_yaw: f32,
}

/// The frame's motion as one relative move the input pass takes (`0x5fba60`) with the look as
/// the bit sets left it, charging the armed press first, then `control`'s call of
/// [`run_look_session`].
fn look_frame(
    motion: Res<AccumulatedMouseMotion>,
    mut rig: ResMut<CameraControl>,
    cam: Single<&mut FlyCam>,
    window: Single<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut hand: ResMut<Hand>,
    binds: Res<crate::runtime::bindings::BindingsState>,
    mut tests: ResMut<WorldClickTests>,
) {
    let (mut window, mut opts) = window.into_inner();
    let focused = window.focused;
    let mut cam = cam.into_inner();
    let any = binds.control_word() != 0 || rig.world_mouse.scripted();
    if any && rig.look.is_some() && look_holds_cursor(&rig, focused) {
        charge_click_tests(
            &mut tests,
            motion.delta,
            LookConfig::default(),
            window.size(),
        );
    }
    // The mouse bits as the bindings leave them, as the handler reads them (`0x5fba69`).
    let word = binds.control_word() & 0x3 | u32::from(rig.world_mouse.scripted());
    let held = word != 0 && look_holds_cursor(&rig, focused);
    if rig.look.is_some() && held {
        let channel = if word & 0x1 != 0 {
            LookButton::Right
        } else {
            LookButton::Left
        };
        let m = crate::runtime::async_clock::LookMove {
            delta: motion.delta,
            at: 0,
        };
        let subject = SubjectState::default();
        let options = CameraOptions::default();
        let pivot = (&subject, &options);
        let turned = turn_by_move(
            &m,
            (channel, false),
            &mut rig,
            &mut cam,
            LookConfig::default(),
            pivot,
            false,
        );
        if let Some(sync) = turned {
            hand.face_yaw = sync.facing;
        }
    }
    let word = binds.control_word();
    run_look_session(word, &mut rig, &mut window, &mut opts, focused);
}

/// A world with the camera, the window, a VM and nothing held; `over_ui` says where the cursor is.
fn world(over_ui: bool) -> World {
    let mut world = World::new();
    world.init_resource::<ButtonInput<MouseButton>>();
    world.init_resource::<AccumulatedMouseMotion>();
    world.insert_resource(crate::ui_host::script::PointerOverUi(over_ui));
    world.init_resource::<CameraControl>();
    world.init_resource::<Hand>();
    world.init_resource::<crate::ui_host::script::PlayerUiClickConsumed>();
    world.init_resource::<LookConfig>();
    world.init_resource::<WorldClickTests>();
    world.init_resource::<crate::target::WorldFrameRelative>();
    world.init_resource::<crate::runtime::bindings::BindingsState>();
    world.init_resource::<crate::runtime::async_clock::InputEventTime>();
    world.init_resource::<Messages<WorldClick>>();
    world.init_resource::<Messages<WorldDropClick>>();
    world.init_resource::<Messages<WorldRightClick>>();
    world.spawn((
        Camera::default(),
        FlyCam {
            yaw: 0.0,
            pitch: 0.0,
            speed: 0.0,
        },
    ));
    let mut window = Window::default();
    window.set_physical_cursor_position(Some(DVec2::new(100.0, 100.0)));
    world.spawn((window, CursorOptions::default(), PrimaryWindow));
    world.insert_non_send_resource(UiScript::new().unwrap());
    world
}

/// The input pass's head for the world's buttons, the loading cover as it stands.
fn head(world: &mut World) {
    let covered = world
        .get_resource::<crate::ui_host::loading_screen::LoadingScreen>()
        .is_some_and(|c| c.covering());
    world_mouse_head(world, covered);
}

/// One frame with the mouse moved by `dx` pixels: the pass's head, then the session, then the
/// input planes age as bevy's do.
fn frame(world: &mut World, dx: f32) {
    world.resource_mut::<AccumulatedMouseMotion>().delta = Vec2::new(dx, 0.0);
    head(world);
    world.run_system_once(look_frame).unwrap();
    world.resource_mut::<ButtonInput<MouseButton>>().clear();
}

/// The OS gives the window focus or takes it.
fn focus(world: &mut World, focused: bool) {
    world
        .query::<&mut Window>()
        .single_mut(world)
        .unwrap()
        .focused = focused;
}

/// Where the OS pointer is, in logical window pixels.
fn pointer(world: &mut World) -> Option<Vec2> {
    world
        .query::<&Window>()
        .single(world)
        .unwrap()
        .cursor_position()
}

/// Run `chunk` with the `World` lent, so its calls act inside it.
fn lua(world: &mut World, chunk: &str) {
    crate::ui_host::script::safe_world::lend(world, |s| s.run(chunk))
        .expect("a VM")
        .unwrap();
}

fn is_mouselooking(world: &World) -> bool {
    world
        .non_send_resource::<UiScript>()
        .eval::<Option<i64>>("return IsMouselooking()")
        .unwrap()
        == Some(1)
}

fn yaw(world: &mut World) -> f32 {
    world.query::<&FlyCam>().single(world).unwrap().yaw
}

fn cursor(world: &mut World) -> CursorOptions {
    world
        .query::<&CursorOptions>()
        .single(world)
        .unwrap()
        .clone()
}

/// One button message as the input pass takes it: the world frame's handler, then, when the world
/// owns the press, the binding's verb half; a release's Stop runs the default action in its call.
fn binding(world: &mut World, b: MouseButton, down: bool) {
    use benilla_ui::script::{BindingInput, HeldInput};
    let owned = crate::player::mover_sync::mouse_bits(world)
        || !world.resource::<crate::ui_host::script::PointerOverUi>().0;
    world_button(world, b, down, owned);
    let held = match b {
        MouseButton::Right => HeldInput::TurnOrAction,
        _ => HeldInput::CameraOrSelectOrMove,
    };
    if down && owned {
        crate::player::mover_sync::start(world, held);
    } else if !down {
        crate::player::mover_sync::stop(world, BindingInput::Stop(held, false));
    }
}

fn press(world: &mut World, b: MouseButton) {
    world.resource_mut::<ButtonInput<MouseButton>>().press(b);
    binding(world, b, true);
}

fn release(world: &mut World, b: MouseButton) {
    world.resource_mut::<ButtonInput<MouseButton>>().release(b);
    binding(world, b, false);
}

/// The UI claims the next left press for a cursor-payload drop, or not.
fn claimed(world: &mut World, consumed: bool) {
    world
        .resource_mut::<crate::ui_host::script::PlayerUiClickConsumed>()
        .0 = consumed;
}

/// One left press held `held` seconds with `dx` of travel: the clicks and drops it settled as.
fn left_click(consumed: bool, held: f32, dx: f32) -> (usize, usize) {
    let mut w = world(false);
    frame(&mut w, 0.0);
    claimed(&mut w, consumed);
    press(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    claimed(&mut w, false);
    frame(&mut w, dx);
    w.resource_mut::<crate::runtime::async_clock::InputEventTime>()
        .0 = (held * 1000.0).round() as u32;
    release(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    (
        w.resource::<Messages<WorldClick>>().len(),
        w.resource::<Messages<WorldDropClick>>().len(),
    )
}

/// A claimed press settles on the same drag test as a plain one (`0x5f9600`), as a drop.
#[test]
fn a_payload_press_settles_on_the_click_test_as_a_drop() {
    assert_eq!(left_click(false, 0.1, 0.0), (1, 0), "a plain click selects");
    assert_eq!(left_click(true, 0.1, 0.0), (0, 1), "a claimed one drops");
    assert_eq!(
        left_click(true, 0.5, 0.0),
        (0, 1),
        "still short of the ceiling"
    );
    assert_eq!(
        left_click(true, 0.8, 0.0),
        (0, 0),
        "800 ms is always a drag"
    );
    assert_eq!(
        left_click(true, 0.5, 40.0),
        (0, 0),
        "as is travel from 200 ms"
    );
    assert_eq!(
        left_click(true, 0.1, 40.0),
        (0, 1),
        "under 200 ms travel is free"
    );
}

/// A drop keeps the look: the claimed press still orbits.
#[test]
fn a_payload_press_still_turns_the_camera() {
    let mut w = world(false);
    frame(&mut w, 0.0);
    claimed(&mut w, true);
    press(&mut w, MouseButton::Left);
    frame(&mut w, 40.0);
    assert_eq!(w.resource::<CameraControl>().look, Some(LookButton::Left));
}

/// A press the UI took arms no click, so a frame's press never drops into the world.
#[test]
fn a_press_on_the_ui_settles_as_nothing() {
    let mut w = world(true);
    frame(&mut w, 0.0);
    press(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    release(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    assert_eq!(w.resource::<Messages<WorldClick>>().len(), 0);
    assert_eq!(w.resource::<Messages<WorldDropClick>>().len(), 0);
}

/// The right button's session, entered with no button: the mouse turns the camera and the body
/// together, the cursor is locked and hidden, and `IsMouselooking` answers 1.
#[test]
fn mouselook_start_turns_the_camera_and_the_character_with_no_button_held() {
    let mut w = world(false);
    frame(&mut w, 0.0);
    assert!(!is_mouselooking(&w));

    lua(&mut w, "MouselookStart()");
    frame(&mut w, 40.0);
    let rig = w.resource::<CameraControl>();
    assert_eq!(
        rig.look,
        Some(LookButton::Right),
        "the right button's session"
    );
    let turned = yaw(&mut w);
    assert!(turned < 0.0, "the mouse turns the camera: {turned}");
    assert_eq!(
        w.resource::<Hand>().face_yaw,
        turned,
        "and the character with it"
    );
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::Locked);
    assert!(!c.visible);
    assert!(is_mouselooking(&w));

    // It holds with no button while the mouse keeps moving.
    frame(&mut w, 40.0);
    assert!(yaw(&mut w) < turned);
    assert!(w.resource::<CameraControl>().is_looking());
}

/// Starting a mouse-look ends the turn that a dive began, with either button or `MouselookStart` and
/// before the mouse moves (`0x601ff0`); the turn stays ended after the look.
#[test]
fn starting_a_look_ends_a_dive_s_turn() {
    use super::super::camera_water::WaterBand::{Submerged, Surface};
    let from = -50_f32.to_radians();
    let step = |w: &mut World, band, pitch, dt| {
        let mut rig = w.resource_mut::<CameraControl>();
        rig.turned_pitch(band, &CameraOptions::default(), pitch, dt)
    };
    // A camera half way through its turn.
    let turning = || {
        let mut w = world(false);
        frame(&mut w, 0.0);
        step(&mut w, Surface, from, 0.1);
        let half = step(&mut w, Submerged, from, 0.5);
        assert!(half > from + 0.1, "turning: {half}");
        (w, half)
    };
    let (mut w, half) = turning();
    assert!(step(&mut w, Submerged, half, 0.1) > half, "it turns on");
    for button in [None, Some(MouseButton::Left), Some(MouseButton::Right)] {
        let (mut w, half) = turning();
        match button {
            Some(b) => press(&mut w, b),
            None => lua(&mut w, "MouselookStart()"),
        }
        frame(&mut w, 0.0);
        assert!(w.resource::<CameraControl>().is_looking(), "{button:?}");
        assert_eq!(step(&mut w, Submerged, half, 0.1), half, "{button:?}");
        match button {
            Some(b) => release(&mut w, b),
            None => lua(&mut w, "MouselookStop()"),
        }
        frame(&mut w, 0.0);
        assert!(!w.resource::<CameraControl>().is_looking(), "{button:?}");
        assert_eq!(step(&mut w, Submerged, half, 0.1), half, "{button:?}");
    }
}

/// A relative move under the look turns our body only past the free look's gate (`0x5fa110` at
/// `0x5fbb03`), which reads the far-sight bit (`0x5fa0ad`), not the view's subject: with the bit
/// set the camera turns and the body keeps its facing.
#[test]
fn a_relative_move_turns_the_body_only_off_the_far_sight_bit() {
    let mut seen = Vec::new();
    for engaged in [false, true] {
        let mut w = world(false);
        lua(&mut w, "MouselookStart()");
        frame(&mut w, 0.0);
        w.init_resource::<crate::player::Player>();
        w.init_resource::<CameraOptions>();
        w.insert_resource(crate::player::ViewSubject::default());
        w.insert_resource(crate::spell::auto_combat::CombatModeFlags(
            u32::from(engaged) * crate::spell::auto_combat::MODE_FAR_SIGHT,
        ));
        crate::player::take_relative_move(
            &mut w,
            crate::runtime::async_clock::LookMove {
                delta: Vec2::new(40.0, 0.0),
                at: 0,
            },
        );
        let turned = yaw(&mut w);
        let face = w.resource::<crate::player::Player>().face_yaw;
        seen.push((turned < 0.0, face == turned));
    }
    assert_eq!(seen, [(true, true), (true, false)]);
}

/// The free look sync hands the mover its pitch under `cameraDive`'s limit (`0x6024c6`-`0x6025a8`),
/// which the CVar off, a follow or Click to Move walk and a drunk player skip; the camera keeps
/// its own pitch.
#[test]
fn a_relative_move_pitches_the_mover_under_the_dive_limit() {
    use super::super::camera_water::WaterBand;
    use benilla_protocol::field::{FIELD_PLAYER_BYTES_3, FIELD_PLAYER_FAKE_INEBRIATION};
    let down = -10_f32.to_radians();
    let pitched = |band, dive, walking: (bool, bool), field: Option<(u16, u32)>| {
        let mut w = world(false);
        lua(&mut w, "MouselookStart()");
        frame(&mut w, 0.0);
        w.insert_resource(crate::player::Player {
            active: true,
            auto_forward: walking.0,
            auto_turning: walking.1,
            ..Default::default()
        });
        w.insert_resource(CameraOptions {
            dive,
            ..Default::default()
        });
        w.insert_resource(crate::player::ViewSubject::default());
        let store = benilla_protocol::ObjectFields::from_pairs(field.as_slice());
        w.spawn((
            benilla_session::net::Embodied,
            benilla_session::net::ObjectStore(store),
        ));
        w.resource_mut::<CameraControl>().water_band = band;
        w.query::<&mut FlyCam>().single_mut(&mut w).unwrap().pitch = down;
        crate::player::take_relative_move(
            &mut w,
            crate::runtime::async_clock::LookMove {
                delta: Vec2::new(40.0, 0.0),
                at: 0,
            },
        );
        let camera = w.query::<&FlyCam>().single(&w).unwrap().pitch;
        assert_eq!(camera, down, "the camera's pitch stands");
        w.resource::<crate::player::Player>().mover_pitch
    };
    let still = (false, false);
    assert_eq!(pitched(WaterBand::Surface, true, still, None), 0.0);
    for (band, dive, walking, field) in [
        (WaterBand::Clear, true, still, None),
        (WaterBand::Submerged, true, still, None),
        (WaterBand::Surface, false, still, None),
        (WaterBand::Surface, true, (true, false), None),
        (WaterBand::Surface, true, (false, true), None),
        (
            WaterBand::Surface,
            true,
            still,
            Some((FIELD_PLAYER_BYTES_3, 1 << 8)),
        ),
        (
            WaterBand::Surface,
            true,
            still,
            Some((FIELD_PLAYER_FAKE_INEBRIATION, 60)),
        ),
    ] {
        assert_eq!(
            pitched(band, dive, walking, field),
            down,
            "{band:?}, dive {dive}, walking {walking:?}, drunk {field:?}"
        );
    }
}

/// A long right drag keeps the camera's yaw, and the facing it syncs, inside one turn: the mouse
/// step lands wrapped (`0x6020b0` → `0x5fe5f0`), so neither loses resolution as turns pile up.
#[test]
fn a_long_right_drag_keeps_the_yaw_inside_one_turn() {
    let mut w = world(false);
    frame(&mut w, 0.0);
    press(&mut w, MouseButton::Right);
    let (mut turned, mut last) = (0.0, yaw(&mut w));
    while turned < 20.0 * std::f32::consts::TAU {
        frame(&mut w, 400.0);
        let now = yaw(&mut w);
        let step = wrap_pi(now - last);
        assert!(step < 0.0, "the drag turns the camera every frame: {step}");
        turned -= step;
        last = now;
        let pi = std::f32::consts::PI;
        assert!(
            now > -pi && now <= pi,
            "the camera yaw left one turn: {now}"
        );
        assert_eq!(w.resource::<Hand>().face_yaw, now, "the facing syncs to it");
    }
}

/// Each invert CVar flips its own axis alone, under either button (`0x60218a`-`0x6021e8`), and the
/// right button's sync hands the body the yaw flipped once.
#[test]
fn each_invert_cvar_flips_its_own_axis_under_either_button() {
    let turn = |button: LookButton, invert_yaw: bool, invert_pitch: bool| {
        let mut rig = CameraControl::default();
        let mut cam = FlyCam {
            yaw: 0.0,
            pitch: 0.0,
            speed: 0.0,
        };
        let look = LookConfig {
            invert_yaw,
            invert_pitch,
            ..LookConfig::default()
        };
        let m = crate::runtime::async_clock::LookMove {
            delta: Vec2::new(100.0, 40.0),
            at: 0,
        };
        let sync = turn_by_move(
            &m,
            (button, false),
            &mut rig,
            &mut cam,
            look,
            (&SubjectState::default(), &CameraOptions::default()),
            false,
        );
        let facing = sync.map(|s| s.facing);
        assert_eq!(facing, (button == LookButton::Right).then_some(cam.yaw));
        (cam.yaw, cam.pitch)
    };
    for button in [LookButton::Left, LookButton::Right] {
        let (yaw, pitch) = turn(button, false, false);
        assert!(yaw < 0.0 && pitch < 0.0, "{yaw} {pitch}");
        assert_eq!(turn(button, true, false), (-yaw, pitch));
        assert_eq!(turn(button, false, true), (yaw, -pitch));
        assert_eq!(turn(button, true, true), (-yaw, -pitch));
    }
}

/// `MouselookStop` ends the session: the cursor comes back and the mouse turns nothing, and
/// `IsMouselooking` answers nil.
#[test]
fn mouselook_stop_ends_the_session() {
    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    frame(&mut w, 40.0);
    let turned = yaw(&mut w);

    lua(&mut w, "MouselookStop()");
    frame(&mut w, 40.0);
    assert_eq!(w.resource::<CameraControl>().look, None);
    assert_eq!(yaw(&mut w), turned, "the mouse turns nothing");
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None);
    assert!(c.visible);
    assert!(!is_mouselooking(&w));
}

/// CustomNameplates' steer: a right press a plate took calls `MouselookStart`, and the button's
/// release ends it (the release routes to `TurnOrActionStop`) without a world click.
#[test]
fn the_right_release_ends_a_mouselook_its_press_started_on_the_ui() {
    let mut w = world(true);
    press(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    assert_eq!(
        w.resource::<CameraControl>().look,
        None,
        "the plate's press alone starts no look"
    );

    lua(&mut w, "MouselookStart()");
    frame(&mut w, 40.0);
    assert_eq!(w.resource::<CameraControl>().look, Some(LookButton::Right));
    assert!(is_mouselooking(&w));

    release(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    assert_eq!(w.resource::<CameraControl>().look, None);
    assert!(!is_mouselooking(&w));
    assert!(
        w.resource::<Messages<WorldRightClick>>().is_empty(),
        "no click was armed"
    );
}

/// The right release that clears `MouselookStart`'s bit is that bit's last clear, which returns
/// the mouse to normal mode and arms the hover repick (`0x512dc0` at `0x5fa569`, `0x512dd8`).
#[test]
fn the_right_release_that_ends_a_mouselook_repicks_the_hover() {
    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    frame(&mut w, 0.0);
    w.non_send_resource_mut::<UiScript>().tick(0.0);
    assert!(!w.non_send_resource::<UiScript>().hover_repick_armed());
    release(&mut w, MouseButton::Right);
    assert!(!crate::player::mover_sync::mouse_bits(&w));
    assert!(
        w.non_send_resource::<UiScript>().hover_repick_armed(),
        "the release's clear arms the repick"
    );
}

/// The clear of the word's last mouse bit runs the free-look disable and the normal mode whole
/// inside its call (`0x604850` at `0x5fa538`, `0x512dc0` at `0x5fa569`): the session ends, the
/// world frame's relative bit clears (`0x4f5d20` at `0x512dca`), the cursor shows (`0x512dfd`) and
/// is freed where the look took it (`0x47d690` at `0x512e03`), all before the frame's movement idle.
#[test]
fn mouselook_stop_returns_the_cursor_inside_its_call() {
    let mut w = world(false);
    let start = pointer(&mut w).expect("a pointer");
    lua(&mut w, "MouselookStart()");
    assert!(
        w.resource::<crate::target::WorldFrameRelative>().0,
        "the start sets the bit"
    );
    frame(&mut w, 40.0);
    w.query::<&mut Window>()
        .single_mut(&mut w)
        .unwrap()
        .set_cursor_position(Some(Vec2::new(10.0, 10.0)));

    lua(&mut w, "MouselookStop()");
    assert_eq!(
        w.resource::<CameraControl>().look,
        None,
        "the session ended in the call"
    );
    assert!(!w.resource::<crate::target::WorldFrameRelative>().0);
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None);
    assert!(c.visible);
    assert_eq!(pointer(&mut w), Some(start), "back where the look took it");
}

/// The normal mode shows the cursor only while the input control's cursor bit holds
/// (`0x512de7`), which a cinematic clears (`0x528be5`): the look's end frees it and leaves it hidden.
#[test]
fn a_look_ending_under_a_cinematic_leaves_the_cursor_hidden() {
    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    frame(&mut w, 0.0);
    w.insert_resource(crate::game_world::cinematic::Cinematic::playing_for_test());
    lua(&mut w, "MouselookStop()");
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None);
    assert!(!c.visible, "the cinematic keeps the cursor hidden");
}

/// The bit stands from the cinematic's start, ahead of its first shot (`0x528be5`): a look that
/// ends in the start's fade leaves the cursor hidden.
#[test]
fn a_look_ending_in_a_cinematics_fade_leaves_the_cursor_hidden() {
    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    frame(&mut w, 0.0);
    w.insert_resource(crate::game_world::cinematic::Cinematic::started_for_test());
    lua(&mut w, "MouselookStop()");
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None);
    assert!(!c.visible, "the start keeps the cursor hidden");
}

/// A look engages only in the bit set (`0x6047e0` at `0x5fa264`): a right press whose bit a
/// `MouselookStop` cleared in the same pass leaves the movement idle no look to engage, so the
/// cursor stays free and the world frame out of relative mode.
#[test]
fn a_press_whose_bit_a_stop_cleared_leaves_the_idle_no_look() {
    let mut w = world(false);
    frame(&mut w, 0.0);
    head(&mut w);
    press(&mut w, MouseButton::Right);
    assert_eq!(w.resource::<CameraControl>().look, Some(LookButton::Right));
    lua(&mut w, "MouselookStop()");
    w.run_system_once(look_frame).unwrap();
    assert_eq!(w.resource::<CameraControl>().look, None);
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None);
    assert!(c.visible);
    assert!(!w.resource::<crate::target::WorldFrameRelative>().0);
}

/// The cinematic's end gives the cursor bit back and shows the cursor (`0x51d91f`, `0x5fa890` at
/// `0x51d926`): a look that ended under it left the cursor hidden, and the end shows it again.
#[test]
fn the_cinematic_end_shows_the_cursor_a_look_left_hidden() {
    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    frame(&mut w, 0.0);
    w.insert_resource(crate::game_world::cinematic::Cinematic::playing_for_test());
    lua(&mut w, "MouselookStop()");
    assert!(!cursor(&mut w).visible);
    w.insert_resource(crate::game_world::cinematic::Cinematic::default());
    cursor_bit_returned_in_call(&mut w);
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None);
    assert!(c.visible, "the end shows the cursor");
}

/// A look still on at a movie's or cinematic's stop ends there: the stop's world enter clears the
/// whole word (`0x5fac60` at `0x51d932`, `0x5188e5`), whose last mouse bit's normal mode frees and
/// shows the cursor (`0x5fa569`, `0x512de2`).
#[test]
fn the_stops_world_enter_ends_a_look_still_on() {
    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    frame(&mut w, 0.0);
    assert!(is_mouselooking(&w));
    cursor_bit_returned_in_call(&mut w);
    assert_eq!(w.resource::<CameraControl>().look, None);
    assert!(!crate::player::mover_sync::mouse_bits(&w));
    assert!(!is_mouselooking(&w));
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None);
    assert!(c.visible);
}

/// A left press held at a movie's or cinematic's stop, `ms` after it: the clicks the stop's world
/// enter and the later release settled as.
fn press_held_through_a_stop(ms: u64) -> usize {
    let mut w = world(false);
    let mut time = Time::<()>::default();
    w.insert_resource(time);
    frame(&mut w, 0.0);
    press(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    time.advance_by(std::time::Duration::from_millis(ms));
    w.insert_resource(time);
    cursor_bit_returned_in_call(&mut w);
    assert!(!crate::player::mover_sync::mouse_bits(&w));
    release(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    w.resource::<Messages<WorldClick>>().len()
}

/// The world enter's clear settles a held press as the release's would: with the last mouse bit
/// gone, the press no drag at the clear's own clock is the world frame's default action
/// (`0x86ae20` at `0x5fac64`, `0x5f9600` at `0x5fa668`, `0x4f7880` at `0x5fa68d`), and the arm
/// clears (`0x5fa695`), so the release clicks nothing more.
#[test]
fn the_stops_world_enter_clicks_a_press_still_held() {
    assert_eq!(press_held_through_a_stop(100), 1, "a short press selects");
    assert_eq!(press_held_through_a_stop(900), 0, "800 ms is a drag");
}

/// The loading cover's world enter clears the whole word.
#[test]
fn the_cover_ends_a_scripted_mouselook() {
    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    frame(&mut w, 0.0);
    w.insert_resource(crate::ui_host::loading_screen::LoadingScreen::test_covering());
    frame(&mut w, 0.0);
    assert_eq!(w.resource::<CameraControl>().look, None);
    assert!(!is_mouselooking(&w));
}

/// A session across a focus loss: the look state stays as the deactivate leaves it (the reference
/// keeps the mouse bits), the OS cursor is free and shown meanwhile and the mouse turns nothing,
/// and the focus takes it back locked and hidden, with no jolt on the frame it returns.
fn a_session_survives_focus_loss(start: impl Fn(&mut World)) {
    let mut w = world(false);
    start(&mut w);
    frame(&mut w, 40.0);
    assert_eq!(w.resource::<CameraControl>().look, Some(LookButton::Right));
    let before = yaw(&mut w);

    focus(&mut w, false);
    frame(&mut w, 40.0);
    assert_eq!(
        w.resource::<CameraControl>().look,
        Some(LookButton::Right),
        "the session outlives the focus"
    );
    assert!(is_mouselooking(&w));
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None, "the OS pointer is free");
    assert!(c.visible);
    assert!(!w.resource::<CameraControl>().holds_cursor());
    assert_eq!(
        yaw(&mut w),
        before,
        "the pointer in another app turns nothing"
    );

    focus(&mut w, true);
    frame(&mut w, 40.0);
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::Locked);
    assert!(!c.visible);
    assert!(w.resource::<CameraControl>().holds_cursor());
    assert_eq!(
        yaw(&mut w),
        before,
        "the returning frame's travel is not a turn"
    );
    frame(&mut w, 40.0);
    assert!(yaw(&mut w) < before, "and the mouse turns the view again");
    assert!(is_mouselooking(&w));
}

#[test]
fn a_scripted_mouselook_survives_focus_loss() {
    a_session_survives_focus_loss(|w| lua(w, "MouselookStart()"));
}

#[test]
fn a_right_drag_survives_focus_loss() {
    a_session_survives_focus_loss(|w| press(w, MouseButton::Right));
}

/// `MouselookStop` while unfocused ends the session; the pointer stays where the player left it
/// in the other app, and the focus coming back takes nothing.
#[test]
fn mouselook_stop_while_unfocused_ends_it_and_the_focus_takes_nothing_back() {
    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    frame(&mut w, 0.0);
    focus(&mut w, false);
    frame(&mut w, 0.0);
    let away = Vec2::new(300.0, 250.0);
    w.query::<&mut Window>()
        .single_mut(&mut w)
        .unwrap()
        .set_cursor_position(Some(away));

    lua(&mut w, "MouselookStop()");
    frame(&mut w, 0.0);
    assert_eq!(w.resource::<CameraControl>().look, None);
    assert!(!is_mouselooking(&w));
    assert_eq!(pointer(&mut w), Some(away), "no warp back to the stash");

    focus(&mut w, true);
    frame(&mut w, 0.0);
    let c = cursor(&mut w);
    assert_eq!(c.grab_mode, CursorGrabMode::None);
    assert!(c.visible);
    assert!(!w.resource::<CameraControl>().is_looking());
}

/// One bit, whoever set it: `MouselookStop` ends a right drag in flight and disarms its click, so
/// the release after it selects nothing.
#[test]
fn mouselook_stop_ends_a_right_drag_and_its_release_clicks_nothing() {
    let mut w = world(false);
    press(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    assert!(
        w.resource::<WorldClickTests>().right.is_some(),
        "the press armed a click"
    );

    lua(&mut w, "MouselookStop()");
    frame(&mut w, 0.0);
    assert_eq!(w.resource::<CameraControl>().look, None);
    assert!(!is_mouselooking(&w));
    release(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    assert!(w.resource::<Messages<WorldRightClick>>().is_empty());
    assert!(!is_mouselooking(&w));

    // The control: the same press and release with no stop is a click.
    let mut w = world(false);
    press(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    release(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    assert_eq!(w.resource::<Messages<WorldRightClick>>().len(), 1);
}

/// `MouselookStart` under a left drag sets the other primary channel: the both-button run, its
/// rise, and the left click disarmed; the left release hands the session to the mouselook.
#[test]
fn mouselook_start_under_a_left_drag_is_the_both_button_run() {
    let mut w = world(false);
    press(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    assert_eq!(w.resource::<CameraControl>().look, Some(LookButton::Left));
    assert!(w.resource::<WorldClickTests>().left.is_some());

    lua(&mut w, "MouselookStart()");
    w.resource_mut::<AccumulatedMouseMotion>().delta = Vec2::new(40.0, 0.0);
    head(&mut w);
    {
        let wm = &w.resource::<CameraControl>().world_mouse;
        assert!(wm.both(), "both channels held");
    }
    w.run_system_once(look_frame).unwrap();
    w.resource_mut::<ButtonInput<MouseButton>>().clear();
    assert!(
        w.resource::<WorldClickTests>().left.is_none(),
        "the left click disarmed"
    );
    let cam_yaw = yaw(&mut w);
    assert!(cam_yaw < 0.0);
    assert_eq!(
        w.resource::<Hand>().face_yaw,
        cam_yaw,
        "the body turns with the camera"
    );

    release(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    assert_eq!(w.resource::<CameraControl>().look, Some(LookButton::Right));
    assert!(w.resource::<Messages<WorldClick>>().is_empty());
}

/// `0x6023d0`: a right-drag from inside `vehicle_facing` clamps camera and body together at the
/// limit; starting outside (after a left orbit) clamps only the body until the camera re-enters.
#[test]
fn vehicle_facing_sync_clamps_camera_only_once_latched_inside_range() {
    let mut w = world(false);
    w.resource_mut::<CameraControl>().vehicle_facing = Some((-0.5, 0.5));
    // Start inside (yaw = 0.0), then drag right past -0.5: both camera and body stop at -0.5.
    press(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    frame(&mut w, 500.0);
    assert!((yaw(&mut w) - (-0.5)).abs() < 1e-5, "cam clamped at -0.5");
    assert!(
        (w.resource::<Hand>().face_yaw - (-0.5)).abs() < 1e-5,
        "body clamped at -0.5"
    );
    release(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);

    // Left-orbit outside the range (to yaw < -0.5), then start a right-drag: camera stays outside
    // while body clamps to -0.5.
    press(&mut w, MouseButton::Left);
    frame(&mut w, 400.0);
    let orbited = yaw(&mut w);
    assert!(orbited < -0.6, "left-orbited outside range: {orbited}");
    release(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);

    press(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    assert!(
        (yaw(&mut w) - orbited).abs() < 1e-5,
        "unlatched right-click does not snap camera: {} vs {orbited}",
        yaw(&mut w)
    );
    assert!(
        (w.resource::<Hand>().face_yaw - (-0.5)).abs() < 1e-5,
        "body still clamps to -0.5"
    );
}

/// `MouselookStart` raises the channel and disarms the pending click inside its call (`0x5fcc10`),
/// and `MouselookStop` drops it inside its call (`0x5fc890`): the latch after moves nothing.
#[test]
fn mouselook_start_and_stop_against_the_latch() {
    let mut w = world(false);
    frame(&mut w, 0.0);
    w.resource_mut::<WorldClickTests>().right = Some(PressGesture::new(0));
    lua(&mut w, "MouselookStart()");
    let in_call = {
        let wm = &w.resource::<CameraControl>().world_mouse;
        (wm.turn(), w.resource::<WorldClickTests>().right.is_some())
    };
    head(&mut w);
    let at_latch = {
        let wm = &w.resource::<CameraControl>().world_mouse;
        (wm.turn(), w.resource::<WorldClickTests>().right.is_some())
    };
    assert_eq!((in_call, at_latch), ((true, false), (true, false)));
    lua(&mut w, "MouselookStop()");
    let in_call = w.resource::<CameraControl>().world_mouse.turn();
    head(&mut w);
    let at_latch = w.resource::<CameraControl>().world_mouse.turn();
    assert_eq!((in_call, at_latch), (false, false));
}

/// A charmed player's left click is the sky's with no ray (`0x4f78b8` -> `0x4f7a0e` ->
/// `0x5278c0`): the settle turns the press pick every left leg reads to the sky, so the click
/// selects nothing; an uncharmed player's keeps the unit it pressed on.
#[test]
fn a_charmed_players_left_click_settles_on_the_sky() {
    for charm in [0u32, 0x77] {
        let mut w = world(false);
        let unit = w.spawn_empty().id();
        w.insert_resource(crate::target::PressPick {
            hovered: crate::target::Hovered {
                target: Some(unit),
                guid: Some(0x7),
                distance: 3.0,
                ..Default::default()
            },
            ..Default::default()
        });
        w.spawn((
            benilla_session::net::SelfPlayer,
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_CHARMEDBY,
                charm,
            )])),
        ));
        press(&mut w, MouseButton::Left);
        frame(&mut w, 0.0);
        w.resource_mut::<WorldClickTests>().left = Some(PressGesture::new(0));
        release(&mut w, MouseButton::Left);
        assert_eq!(w.resource::<Messages<WorldClick>>().len(), 1, "{charm}");
        let press = w.resource::<crate::target::PressPick>();
        let expect = (charm == 0).then_some(unit);
        assert_eq!(press.hovered.target, expect, "{charm}");
        assert!(press.occlusion.distance.is_infinite(), "{charm}");
    }
}

/// A right press whose binding runs in the same input pass as a mouselook call arms no click,
/// either way round: a `MouselookStop` after the press disarms it inside its call (`0x5fc890`),
/// and a `MouselookStart` ahead of it holds the word's turn bit, so the press's
/// `TurnOrActionStart` arms nothing (`0x5fc625`); the short release clicks nothing.
#[test]
fn a_press_beside_a_mouselook_call_in_one_pass_arms_no_click() {
    let mut w = world(false);
    press(&mut w, MouseButton::Right);
    lua(&mut w, "MouselookStop()");
    frame(&mut w, 0.0);
    release(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    let stopped = w.resource::<Messages<WorldRightClick>>().len();

    let mut w = world(false);
    lua(&mut w, "MouselookStart()");
    press(&mut w, MouseButton::Right);
    let armed = w.resource::<WorldClickTests>().right.is_some();
    frame(&mut w, 0.0);
    release(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    let started = w.resource::<Messages<WorldRightClick>>().len();
    assert_eq!((stopped, armed, started), (0, false, 0));
}

/// The set of one mouse bit while the other is held kills the pending click (`0x5fa3f7`-
/// `0x5fa406`): a right press arms its click, a key bound to `CameraOrSelectOrMoveStart` then sets
/// the left bit with no left button down, and the right's short release clicks nothing.
#[test]
fn the_other_mouse_bits_set_kills_the_pending_click() {
    let mut w = world(false);
    press(&mut w, MouseButton::Right);
    let armed = w.resource::<WorldClickTests>().right.is_some();
    crate::player::mover_sync::start(&mut w, benilla_ui::script::HeldInput::CameraOrSelectOrMove);
    let killed = w.resource::<WorldClickTests>().right.is_none();
    frame(&mut w, 0.0);
    release(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    let clicks = w.resource::<Messages<WorldRightClick>>().len();
    assert_eq!((armed, killed, clicks), (true, true, 0));
}

/// A key bound to `TurnOrActionStart` sets the turn bit with no button down, and the free look
/// lasts while the word holds it (`0x6047e0` at `0x5fa264`, disabled when the last mouse bit goes
/// at `0x5fa450`): the look holds through frames, the motion turns it, and its click waits for the
/// key's release.
#[test]
fn a_keys_turn_bit_holds_the_look_until_its_stop() {
    use benilla_ui::script::{BindingInput, HeldInput};
    let mut w = world(false);
    frame(&mut w, 0.0);
    crate::player::mover_sync::start(&mut w, HeldInput::TurnOrAction);
    frame(&mut w, 0.0);
    frame(&mut w, 0.0);
    let held = w.resource::<CameraControl>().look;
    let clicks = w.resource::<Messages<WorldRightClick>>().len();
    frame(&mut w, 40.0);
    let turned = yaw(&mut w) < 0.0;
    w.resource_mut::<crate::runtime::bindings::BindingsState>()
        .apply_script_input(BindingInput::Stop(HeldInput::TurnOrAction, false));
    frame(&mut w, 0.0);
    let ended = w.resource::<CameraControl>().look.is_none();
    assert_eq!(
        (held, clicks, turned, ended),
        (Some(LookButton::Right), 0, true, true)
    );
}

/// The pick readings the press latch copies, with `guid` under the cursor.
fn picks(world: &mut World, guid: u64) {
    world.init_resource::<crate::target::HoveredObject>();
    world.init_resource::<crate::target::PickOcclusion>();
    world.init_resource::<crate::target::cursor_mode::WorldCursor>();
    world.init_resource::<crate::target::cursor_mode::AttackFork>();
    world.init_resource::<crate::target::PressPick>();
    hover(world, guid);
}

fn hover(world: &mut World, guid: u64) {
    world.insert_resource(crate::target::Hovered {
        guid: Some(guid),
        ..Default::default()
    });
}

fn latched(world: &World) -> Option<u64> {
    world.resource::<crate::target::PressPick>().hovered.guid
}

/// The press's Start takes the pick under the cursor (`0x4fa570` at `0x5fc6ef`) and nothing
/// retakes it while the drag blanks the live hover, so the release still knows what the press
/// was over.
#[test]
fn the_press_latch_outlives_the_hover_a_drag_clears() {
    const BOAR: u64 = 0xB0A2;
    let mut w = world(false);
    picks(&mut w, BOAR);
    w.resource_mut::<crate::target::cursor_mode::WorldCursor>()
        .kind = crate::target::cursor_mode::CursorKind::Attack;
    press(&mut w, MouseButton::Left);
    assert_eq!(latched(&w), Some(BOAR));
    assert!(
        w.resource::<crate::target::PressPick>().attack(),
        "Attack rode along"
    );
    w.insert_resource(crate::target::Hovered::default());
    frame(&mut w, 40.0);
    frame(&mut w, 40.0);
    assert_eq!(latched(&w), Some(BOAR));
}

/// A second button's Start with the first held arms nothing and kills the pending click
/// (`0x5fc625`, `0x5fa3f7`-`0x5fa406`), so the chord's press neither retakes the pick nor leaves
/// either release a click to settle.
#[test]
fn a_chord_does_not_relatch_the_pick() {
    const FIRST: u64 = 0x1111;
    const SECOND: u64 = 0x2222;
    let mut w = world(false);
    picks(&mut w, FIRST);
    press(&mut w, MouseButton::Left);
    assert_eq!(latched(&w), Some(FIRST));
    hover(&mut w, SECOND);
    press(&mut w, MouseButton::Right);
    assert_eq!(
        latched(&w),
        Some(FIRST),
        "the chord's second press must not steal the latch"
    );
    let tests = w.resource::<WorldClickTests>();
    assert!(tests.left.is_none() && tests.right.is_none());
}

/// A Stop whose bit is not set returns at once (`0x5fa45d`-`0x5fa463`): with a right press armed
/// and its bit let go without its clear, a stray `TurnOrActionStop` from Lua runs no default
/// action, where the bit's own clear would (`0x5fa656`-`0x5fa68d`).
#[test]
fn a_stop_of_a_bit_not_set_runs_no_default_action() {
    use benilla_ui::script::{BindingInput, HeldInput};
    let mut w = world(false);
    press(&mut w, MouseButton::Right);
    let armed = w.resource::<WorldClickTests>().right.is_some();
    w.resource_mut::<crate::runtime::bindings::BindingsState>()
        .apply_script_input(BindingInput::Stop(HeldInput::TurnOrAction, false));
    crate::player::mover_sync::stop(&mut w, BindingInput::Stop(HeldInput::TurnOrAction, false));
    let clicks = w.resource::<Messages<WorldRightClick>>().len();
    assert_eq!((armed, clicks), (true, 0));
}

/// Our character in view and drivable, with `flags` on its unit.
fn with_body(world: &mut World, flags: u32) {
    use benilla_protocol::field::{FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH};
    const SELF: u64 = 1;
    let (tx, _rx) = crossbeam_channel::unbounded();
    world.insert_resource(benilla_session::net::NetCommands(tx));
    world.init_resource::<crate::items::Items>();
    world.init_resource::<Time>();
    world.init_resource::<CameraOptions>();
    world.init_resource::<crate::frames::loot::LootState>();
    world.insert_resource(benilla_session::net::SelfGuid(Some(SELF)));
    world.insert_resource(crate::player::Player {
        active: true,
        ..default()
    });
    world.spawn((
        benilla_session::net::ActiveMover,
        benilla_session::net::Embodied,
        benilla_session::net::Guid(SELF),
        benilla_session::net::ObjectStore(benilla_protocol::messages::ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_FLAGS, flags),
        ])),
    ));
}

fn open_loot(world: &mut World) {
    world
        .resource_mut::<crate::frames::loot::LootState>()
        .open_for_test(2, 1, 0, Vec::new());
}

fn loot_is_open(world: &World) -> bool {
    world
        .resource::<crate::frames::loot::LootState>()
        .source()
        .is_some()
}

fn look_move(world: &mut World, dx: f32) {
    crate::player::take_relative_move(
        world,
        crate::runtime::async_clock::LookMove {
            delta: Vec2::new(dx, 0.0),
            at: 0,
        },
    );
}

/// A move under the right button's look makes a pitch set, which closes the loot inside the move
/// (`0x72eb53`), the pitch unchanged and the mouse still or not; the left button's orbit reaches
/// no set.
#[test]
fn a_look_move_closes_the_loot_and_an_orbit_move_does_not() {
    for (button, dx, closes) in [
        (MouseButton::Right, 40.0, true),
        (MouseButton::Right, 0.0, true),
        (MouseButton::Left, 40.0, false),
    ] {
        let mut w = world(false);
        with_body(&mut w, 0);
        press(&mut w, button);
        frame(&mut w, 0.0);
        open_loot(&mut w);
        look_move(&mut w, dx);
        assert_eq!(!loot_is_open(&w), closes, "{button:?} {dx}");
    }
}

/// The mover's extra flag that pitches it at full speed.
const FULL_SPEED_PITCHING: u16 = 0x10;

/// A body the look may not turn (`0x5fa110`: stunned) and a full-speed pitcher, whose set is
/// another one (`0x5fb426`), leave the loot open.
#[test]
fn a_look_move_with_no_pitch_set_leaves_the_loot_open() {
    let mut w = world(false);
    with_body(&mut w, crate::player::UNIT_FLAG_STUNNED);
    press(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    open_loot(&mut w);
    look_move(&mut w, 40.0);
    assert!(loot_is_open(&w), "stunned");

    let mut w = world(false);
    with_body(&mut w, 0);
    w.resource_mut::<crate::player::Player>()
        .set_move_flags2(FULL_SPEED_PITCHING);
    press(&mut w, MouseButton::Right);
    frame(&mut w, 0.0);
    open_loot(&mut w);
    look_move(&mut w, 40.0);
    assert!(loot_is_open(&w), "full-speed pitching");
}

/// The sync outside a move makes the same pitch set: the bit set that first holds both mouse
/// channels, here `MouselookStart` under a left drag, closes the loot (`0x5fa2bc`). Rooted, so
/// that the both-button run starts no walk, whose own start closes it.
#[test]
fn starting_the_both_button_run_closes_the_loot() {
    let mut w = world(false);
    with_body(&mut w, 0);
    w.resource_mut::<crate::player::Player>().modes.rooted = true;
    press(&mut w, MouseButton::Left);
    frame(&mut w, 0.0);
    open_loot(&mut w);
    assert!(loot_is_open(&w));
    lua(&mut w, "MouselookStart()");
    assert!(!loot_is_open(&w));
}
