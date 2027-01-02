//! Whose a mouse press and a wheel notch are with the world frame in part of the window, on the
//! whole client's input pass: over the black outside it no world binding runs.

use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
use bevy::input::mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel};
use bevy::input::ButtonState;
use bevy::prelude::*;
use crossbeam_channel::Receiver;

use super::world_frame_tests::{frame, lift_cover, lua, place, point_at, OBJECT_TYPE_PLAYER};
use crate::player::CameraControl;
use crate::runtime::bindings::BindingsState;
use crate::ui_host::script::characterization_tests::Rig;
use crate::ui_host::script::live::with_live_world;
use benilla_session::net::{ClientCommand, MoveKind};

/// Where the world is under [`inset`], and where the black is.
const WORLD: Vec2 = Vec2::new(800.0, 300.0);
const BLACK: Vec2 = Vec2::new(100.0, 300.0);

/// In the world with the stock mouse bindings, ourselves the target and the interface out of the
/// pointer's way; BUTTON3 is `MoveForwardStart` and `MoveForwardStop`, which leave the mouse free.
fn in_world() -> Option<(Rig, Receiver<ClientCommand>)> {
    let (mut rig, rx) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER])?;
    lift_cover(&mut rig);
    lua(
        &mut rig,
        r#"UIParent:Hide()
           SetBinding("BUTTON1", "CAMERAORSELECTORMOVE") SetBinding("BUTTON2", "TURNORACTION")
           SetBinding("BUTTON3", "MOVEFORWARD") SetBinding("A", "TURNLEFT")
           SetBinding("MOUSEWHEELUP", "CAMERAZOOMIN")
           TargetUnit("player")
           CHARZ_RAN = ""
           hooksecurefunc("MoveForwardStart", function() CHARZ_RAN = CHARZ_RAN .. "d" end)
           hooksecurefunc("MoveForwardStop", function() CHARZ_RAN = CHARZ_RAN .. "u" end)"#,
    );
    rig.run(2);
    // The rig streams no ground: let go of the settle hold, which holds every move.
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .settling = false;
    assert!(targeted(&mut rig));
    Some((rig, rx))
}

/// The world frame off the window's left quarter: [`BLACK`] outside it, [`WORLD`] inside.
fn inset(rig: &mut Rig) {
    place(rig, 0.25, 0.0, 1.0, 1.0);
    rig.run(2);
}

fn to(rig: &mut Rig, at: Vec2) {
    point_at(rig, at);
    rig.run(1);
}

/// A button message for the next frame.
fn queue(rig: &mut Rig, button: MouseButton, state: ButtonState) {
    rig.app.world_mut().write_message(MouseButtonInput {
        button,
        state,
        window: Entity::PLACEHOLDER,
    });
}

fn button(rig: &mut Rig, button: MouseButton, state: ButtonState) {
    queue(rig, button, state);
    rig.run(1);
}

fn press(rig: &mut Rig, b: MouseButton) {
    button(rig, b, ButtonState::Pressed);
}

fn release(rig: &mut Rig, b: MouseButton) {
    button(rig, b, ButtonState::Released);
}

fn key(rig: &mut Rig, key_code: KeyCode, state: ButtonState) {
    rig.app.world_mut().write_message(KeyboardInput {
        key_code,
        logical_key: Key::Unidentified(NativeKey::Unidentified),
        state,
        text: None,
        repeat: false,
        window: Entity::PLACEHOLDER,
    });
    rig.run(1);
}

fn eval<T: mlua::FromLuaMulti>(rig: &mut Rig, chunk: &str) -> T {
    with_live_world(rig.app.world_mut(), |s| s.eval::<T>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

fn targeted(rig: &mut Rig) -> bool {
    eval(rig, "return UnitExists('target') == 1")
}

/// What BUTTON3's binding ran since the last read: `d` for its down leg, `u` for its up leg.
fn ran(rig: &mut Rig) -> String {
    eval(rig, "local r = CHARZ_RAN CHARZ_RAN = '' return r")
}

/// The mouse bits the bindings hold (`[ic+4] & 3`), and the world's own hold of TurnOrAction.
fn held(rig: &Rig) -> (u32, bool) {
    let world = rig.app.world();
    (
        world.resource::<BindingsState>().control_word() & 0x3,
        world.resource::<CameraControl>().turn_or_action(),
    )
}

/// One left click at `at`: whether the press set its bit, and whether the target outlives it.
fn left_click(rig: &mut Rig, at: Vec2) -> (bool, bool) {
    lua(rig, r#"TargetUnit("player")"#);
    to(rig, at);
    press(rig, MouseButton::Left);
    let armed = held(rig).0 != 0;
    release(rig, MouseButton::Left);
    assert_eq!(held(rig), (0, false), "the release ends it");
    rig.run(1);
    (armed, targeted(rig))
}

/// A press with no capture and no hovered frame is nobody's (`0x495533` -> `0x4955c1`): a left click
/// on the black arms no click and keeps the target, one on the empty world still lets it go.
#[test]
fn a_left_click_on_the_black_keeps_the_target() {
    let Some((mut rig, _rx)) = in_world() else {
        return;
    };
    // The whole window first: both points are the world.
    assert_eq!(left_click(&mut rig, BLACK), (true, false));
    assert_eq!(left_click(&mut rig, WORLD), (true, false));
    inset(&mut rig);
    assert_eq!(left_click(&mut rig, BLACK), (false, true), "the black");
    assert_eq!(left_click(&mut rig, WORLD), (true, false), "the world");
}

/// The moves A sends with the right button held from `at`.
fn right_and_a(rig: &mut Rig, rx: &Receiver<ClientCommand>, at: Vec2) -> Vec<MoveKind> {
    to(rig, at);
    press(rig, MouseButton::Right);
    rx.try_iter().count();
    key(rig, KeyCode::KeyA, ButtonState::Pressed);
    rig.run(1);
    let moves = rx.try_iter().filter_map(|c| match c {
        ClientCommand::Move { kind, .. } => Some(kind),
        _ => None,
    });
    let moves = moves
        .filter(|k| matches!(k, MoveKind::StartTurnLeft | MoveKind::StartStrafeLeft))
        .collect();
    key(rig, KeyCode::KeyA, ButtonState::Released);
    release(rig, MouseButton::Right);
    rig.run(1);
    assert_eq!(held(rig), (0, false));
    moves
}

/// The right button over the black starts no TURNORACTION, so A turns as with no button held; over
/// the world it strafes.
#[test]
fn a_right_press_on_the_black_leaves_a_turning() {
    let Some((mut rig, rx)) = in_world() else {
        return;
    };
    assert_eq!(
        right_and_a(&mut rig, &rx, BLACK),
        [MoveKind::StartStrafeLeft],
        "the whole window"
    );
    inset(&mut rig);
    assert_eq!(
        right_and_a(&mut rig, &rx, BLACK),
        [MoveKind::StartTurnLeft],
        "the black"
    );
    assert_eq!(
        right_and_a(&mut rig, &rx, WORLD),
        [MoveKind::StartStrafeLeft],
        "the world"
    );
}

/// Whether one notch up at the pointer's place zooms the camera in.
fn notch_zooms(rig: &mut Rig) -> bool {
    rig.app
        .world_mut()
        .resource_mut::<CameraControl>()
        .park_distance(10.0);
    rig.app.world_mut().write_message(MouseWheel {
        unit: MouseScrollUnit::Line,
        x: 0.0,
        y: 1.0,
        window: Entity::PLACEHOLDER,
    });
    rig.run(1);
    rig.app
        .world()
        .resource::<CameraControl>()
        .target_distance()
        < 10.0
}

/// The wheel's walk reaches a frame only where its hit rect holds the pointer (`0x494939`,
/// `0x494940`): a notch over the black zooms nothing, one over the world does.
#[test]
fn a_wheel_notch_on_the_black_zooms_nothing() {
    let Some((mut rig, _rx)) = in_world() else {
        return;
    };
    for at in [BLACK, WORLD] {
        to(&mut rig, at);
        assert!(notch_zooms(&mut rig), "the whole window, {at}");
    }
    inset(&mut rig);
    for (at, zooms) in [(BLACK, false), (WORLD, true), (BLACK, false)] {
        to(&mut rig, at);
        assert_eq!(notch_zooms(&mut rig), zooms, "{at}");
    }
}

/// In relative mode every press goes straight to the world frame (`0x51fac0`) wherever the pointer
/// was left, but the wheel's walk still asks the hit rect (`0x494939`): a look a key began over the
/// black takes the next press and no notch.
#[test]
fn a_look_begun_over_the_black_takes_a_press_and_no_notch() {
    let Some((mut rig, _rx)) = in_world() else {
        return;
    };
    lua(&mut rig, r#"SetBinding("F7", "TURNORACTION")"#);
    inset(&mut rig);
    to(&mut rig, BLACK);
    key(&mut rig, KeyCode::F7, ButtonState::Pressed);
    assert_eq!(held(&rig).0, 0x1);
    assert!(!notch_zooms(&mut rig));
    press(&mut rig, MouseButton::Left);
    assert_eq!(held(&rig).0, 0x3, "the press is the world's");
    release(&mut rig, MouseButton::Left);
    key(&mut rig, KeyCode::F7, ButtonState::Released);
    assert_eq!(held(&rig), (0, false));
    rig.run(1);
    // The mouse back in normal mode finds the black under it again.
    press(&mut rig, MouseButton::Left);
    assert_eq!(held(&rig).0, 0);
}

/// The frame holding the capture takes every press (`0x495527`): with the world's held by a button
/// that leaves the mouse free, a second press is the world's over the black and over another frame;
/// with a frame's held, a press over the world is that frame's.
#[test]
fn a_second_press_is_the_captures_wherever_it_lands() {
    let Some((mut rig, _rx)) = in_world() else {
        return;
    };
    lua(
        &mut rig,
        r#"CHARZ_BOX = 0
           local f = CreateFrame("Frame", "CharzBox", nil)
           f:SetPoint("TOPRIGHT", nil, "TOPRIGHT") f:SetWidth(100) f:SetHeight(100)
           f:EnableMouse(true)
           f:SetScript("OnMouseDown", function() CHARZ_BOX = CHARZ_BOX + 1 end)"#,
    );
    inset(&mut rig);
    let on_box = Vec2::new(1250.0, 30.0);
    for at in [BLACK, on_box] {
        to(&mut rig, WORLD);
        press(&mut rig, MouseButton::Middle);
        assert_eq!(ran(&mut rig), "d");
        to(&mut rig, at);
        press(&mut rig, MouseButton::Right);
        assert_eq!(held(&rig), (0x1, true), "{at}");
        release(&mut rig, MouseButton::Right);
        release(&mut rig, MouseButton::Middle);
        assert_eq!((held(&rig), ran(&mut rig)), ((0, false), "u".to_string()));
        rig.run(1);
    }
    assert_eq!(eval::<i64>(&mut rig, "return CHARZ_BOX"), 0);
    to(&mut rig, on_box);
    press(&mut rig, MouseButton::Middle);
    to(&mut rig, WORLD);
    press(&mut rig, MouseButton::Right);
    assert_eq!(held(&rig), (0, false), "the box's");
    assert_eq!(eval::<i64>(&mut rig, "return CHARZ_BOX"), 2);
    release(&mut rig, MouseButton::Right);
    release(&mut rig, MouseButton::Middle);
    assert_eq!(ran(&mut rig), "");
}

/// A release goes to the capture (`0x4947b1`, `0x494819`): the world's press ends over the black, a
/// look's and one's that left the mouse free, and a press nobody took ends nothing over the world.
#[test]
fn a_release_ends_the_worlds_press_and_no_other() {
    let Some((mut rig, _rx)) = in_world() else {
        return;
    };
    inset(&mut rig);
    for (b, bit) in [(MouseButton::Left, 0x2), (MouseButton::Right, 0x1)] {
        to(&mut rig, WORLD);
        press(&mut rig, b);
        assert_eq!(held(&rig).0, bit);
        to(&mut rig, BLACK);
        release(&mut rig, b);
        assert_eq!(held(&rig), (0, false));
        rig.run(1);
        assert!(!rig.app.world().resource::<CameraControl>().is_looking());
    }
    to(&mut rig, WORLD);
    press(&mut rig, MouseButton::Middle);
    to(&mut rig, BLACK);
    // Down again within the frame, so the release itself has to end the press: the button reads
    // down behind it. The capture went with it, and the new press is nobody's.
    queue(&mut rig, MouseButton::Middle, ButtonState::Released);
    press(&mut rig, MouseButton::Middle);
    assert_eq!(ran(&mut rig), "du");
    to(&mut rig, WORLD);
    release(&mut rig, MouseButton::Middle);
    assert_eq!(ran(&mut rig), "");
}

/// The hit test asks the frame's own hit rect (`0x48f736`, `0x48f80a`), not the part of it on the
/// screen: a rect past the screen holds the whole window, an empty one and one its anchors do not
/// give hold nothing, and one inset (`0x48fa20`) holds less than it draws.
#[test]
fn a_press_and_a_notch_ask_the_frames_own_hit_rect() {
    let Some((mut rig, _rx)) = in_world() else {
        return;
    };
    let worlds = |rig: &mut Rig, at: Vec2| {
        to(rig, at);
        press(rig, MouseButton::Middle);
        release(rig, MouseButton::Middle);
        let press = match ran(rig).as_str() {
            "du" => true,
            "" => false,
            ran => panic!("half a press: {ran}"),
        };
        assert_eq!(notch_zooms(rig), press, "a notch at {at}");
        press
    };
    place(&mut rig, -0.5, -0.5, 1.5, 1.5);
    rig.run(2);
    assert!(worlds(&mut rig, BLACK) && worlds(&mut rig, WORLD));
    for (left, top, right, bottom) in [(0.5, 0.0, 0.5, 1.0), (0.75, 0.0, 0.25, 1.0)] {
        place(&mut rig, left, top, right, bottom);
        rig.run(2);
        assert!(!worlds(&mut rig, BLACK) && !worlds(&mut rig, WORLD));
    }
    place(&mut rig, 0.0, 0.0, 1.0, 1.0);
    rig.run(2);
    lua(&mut rig, "CharzWorld:SetHitRectInsets(300, 0, 0, 0)");
    rig.run(2);
    assert!(!worlds(&mut rig, BLACK) && worlds(&mut rig, WORLD));
    lua(
        &mut rig,
        r#"CharzWorld:SetHitRectInsets(0, 0, 0, 0)
           CharzWorld:ClearAllPoints() CharzWorld:SetPoint("TOPLEFT")
           CharzWorld:SetWidth(0) CharzWorld:SetHeight(0)"#,
    );
    rig.run(2);
    assert!(frame(&mut rig).active, "the world stays in its last rect");
    assert!(!worlds(&mut rig, BLACK) && !worlds(&mut rig, WORLD));
}
