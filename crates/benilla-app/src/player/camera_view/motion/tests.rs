use bevy::ecs::system::RunSystemOnce;

use super::*;
use crate::player::camera::FollowRig;
use crate::player::camera_dynamics::CameraOptions;
use crate::player::camera_water::WaterBand;
use crate::player::camera_zoom::{apply_zoom_scroll, zoom_in_call, CAM_MOVE_SPEED};
use ViewMotion::{Down, In, Left, Out, Right, Up};

/// The reference's defaults.
const SPEEDS: Speeds = Speeds {
    distance: 8.33,
    yaw: 180.0,
    pitch: 90.0,
};
const BOUNDS: (f32, f32) = (0.0, 15.0);

fn rig(distance: f32) -> (CameraControl, FlyCam) {
    (
        CameraControl {
            distance,
            target_distance: distance,
            ..default()
        },
        FlyCam::test_default(),
    )
}

fn run(rig: &mut CameraControl, cam: &mut FlyCam, now: u32) {
    advance(rig, cam, now, SPEEDS, BOUNDS);
}

fn near(got: f32, want: f32) {
    assert!((got - want).abs() < 1e-4, "{got} for {want}");
}

/// One direction, on for half a second at `factor`, from 10 yd, level, yaw 0.
fn moved(motion: ViewMotion, factor: f32) -> (f32, f32, f32) {
    let (mut rig, mut cam) = rig(10.0);
    rig.move_view.start(motion, factor, 1000);
    run(&mut rig, &mut cam, 1500);
    assert_eq!(rig.distance, rig.target_distance, "no ease: live is goal");
    (rig.distance, cam.yaw(), cam.pitch)
}

#[test]
fn each_direction_moves_at_its_cvar_times_the_factor() {
    for factor in [1.0_f32, 0.5] {
        let (yd, yaw, pitch) = (
            8.33 * 0.5 * factor,
            (90.0 * factor).to_radians(),
            (45.0 * factor).to_radians(),
        );
        for (motion, want) in [
            (In, (10.0 - yd, 0.0, 0.0)),
            (Out, (10.0 + yd, 0.0, 0.0)),
            // Right turns the yaw counter-clockwise, left clockwise.
            (Right, (10.0, yaw, 0.0)),
            (Left, (10.0, -yaw, 0.0)),
            // Up looks further down, our pitch being up-positive.
            (Up, (10.0, 0.0, -pitch)),
            (Down, (10.0, 0.0, pitch)),
        ] {
            let got = moved(motion, factor);
            near(got.0, want.0);
            near(got.1, want.1);
            near(got.2, want.2);
        }
    }
}

#[test]
fn a_second_start_keeps_the_time_and_takes_the_factor() {
    let (mut rig, mut cam) = rig(10.0);
    rig.move_view.start(Right, 1.0, 1000);
    rig.move_view.start(Right, 0.1, 1400);
    run(&mut rig, &mut cam, 1500);
    near(cam.yaw(), 9.0_f32.to_radians());
    // Each step runs from the one before.
    run(&mut rig, &mut cam, 2500);
    near(cam.yaw(), 27.0_f32.to_radians());
}

#[test]
fn the_last_step_runs_up_to_the_stop() {
    let (mut rig, mut cam) = rig(10.0);
    rig.move_view.start(Right, 0.1, 1000);
    run(&mut rig, &mut cam, 1500);
    rig.move_view.stop(Right, 1800);
    // A start before the step does not take the stop back.
    rig.move_view.start(Right, 0.1, 1900);
    run(&mut rig, &mut cam, 5000);
    near(cam.yaw(), 14.4_f32.to_radians());
    run(&mut rig, &mut cam, 9000);
    near(cam.yaw(), 14.4_f32.to_radians());
    assert!(rig.move_view.idle(), "off after its last step");

    // A stop's time before the last step moves nothing.
    rig.move_view.start(Right, 0.1, 10_000);
    run(&mut rig, &mut cam, 11_000);
    let held = cam.yaw();
    rig.move_view.stop(Right, 10_500);
    run(&mut rig, &mut cam, 12_000);
    near(cam.yaw(), held);
}

#[test]
fn a_stop_without_a_start_does_nothing() {
    let (mut rig, mut cam) = rig(10.0);
    for motion in [In, Out, Right, Left, Up, Down] {
        rig.move_view.stop(motion, 500);
    }
    assert!(rig.move_view.idle());
    rig.move_view.start(Right, 1.0, 1000);
    run(&mut rig, &mut cam, 1500);
    near(cam.yaw(), 90.0_f32.to_radians());
}

#[test]
fn a_factor_that_is_no_number_moves_nothing() {
    let got = moved(Right, f32::INFINITY);
    assert_eq!(got, (10.0, 0.0, 0.0));
}

#[test]
fn each_direction_holds_its_limit_and_the_yaw_wraps() {
    let (mut rig, mut cam) = rig(10.0);
    let mut held = |motion, now| {
        rig.move_view.start(motion, 1.0, now);
        run(&mut rig, &mut cam, now + 10_000);
        rig.move_view.stop(motion, now + 10_000);
        run(&mut rig, &mut cam, now + 10_000);
        (rig.distance, cam.yaw(), cam.pitch)
    };
    assert_eq!(held(In, 0).0, BOUNDS.0);
    assert_eq!(held(Out, 20_000).0, BOUNDS.1);
    near(held(Up, 40_000).2, -CAM_PITCH_LIMIT);
    near(held(Down, 60_000).2, CAM_PITCH_LIMIT);
    // 1800 degrees: five whole turns.
    near(held(Right, 80_000).1, 0.0);
    near(held(Left, 100_000).1, 0.0);
}

#[test]
fn a_zoom_ease_has_only_its_goal_moved() {
    let (mut rig, mut cam) = rig(10.0);
    rig.target_distance = 14.0;
    rig.zoom_glide = Some(2.0);
    rig.move_view.start(In, 1.0, 1000);
    run(&mut rig, &mut cam, 1500);
    assert_eq!(rig.distance, 10.0);
    near(rig.target_distance, 14.0 - 8.33 * 0.5);
}

/// The wheel's glide is no ease: the distance moves with the goal, and a start the same way drops
/// what the wheel had left.
#[test]
fn a_wheel_glide_moves_along() {
    let mut world = World::new();
    world.insert_resource(InputEventTime(1000));
    let (mut rig, mut cam) = rig(10.0);
    rig.target_distance = 9.0;
    world.insert_resource(rig);
    start_in_call(&mut world, Out, 0.1);
    let mut rig = world.resource_mut::<CameraControl>();
    assert_eq!(rig.target_distance, 9.0, "the other way goes on");
    run(&mut rig, &mut cam, 1500);
    near(rig.distance, 10.0 + 8.33 * 0.05);
    near(rig.target_distance, 9.0 + 8.33 * 0.05);
    start_in_call(&mut world, In, 0.1);
    let rig = world.resource::<CameraControl>();
    assert_eq!(rig.target_distance, rig.distance, "the same way ends it");
}

#[test]
fn a_dive_s_turn_goes_on_from_the_moved_goal() {
    let (mut rig, mut cam) = rig(10.0);
    let options = CameraOptions::default();
    let dive = &mut rig.dive_tilt;
    dive.advance(WaterBand::Surface, false, &options, 0.0, 0.0);
    cam.pitch = dive.advance(WaterBand::Submerged, false, &options, 0.0, 0.001);
    let live = cam.pitch;
    rig.move_view.start(Up, 0.1, 1000);
    run(&mut rig, &mut cam, 2000);
    assert_eq!(cam.pitch, live, "only the goal moves");
    cam.pitch = rig
        .dive_tilt
        .advance(WaterBand::Submerged, false, &options, cam.pitch, 60.0);
    near(
        cam.pitch,
        -(options.submerge_final_pitch + 9.0).to_radians(),
    );
}

#[test]
fn a_return_under_way_has_only_its_goal_moved() {
    let (mut rig, mut cam) = rig(10.0);
    rig.follow = FollowRig::returning_for_test(1.0);
    cam.turn(1.0);
    rig.move_view.start(Left, 0.1, 1000);
    run(&mut rig, &mut cam, 2000);
    near(cam.yaw(), 1.0);
    near(rig.follow.goal_for_test().unwrap(), -18.0_f32.to_radians());
}

#[test]
fn a_vehicle_seat_s_zoom_ends_in_and_out_and_refuses_starts_until_it_lands() {
    use crate::player::camera_zoom::VehicleZoom;
    let mut world = World::new();
    world.insert_resource(InputEventTime(1000));
    world.init_resource::<ZoomLimit>();
    let (rig, mut cam) = rig(10.0);
    world.insert_resource(rig);
    start_in_call(&mut world, In, 1.0);
    let enter = VehicleZoom::Enter {
        preferred: Some(14.0),
        raise: true,
        lower: false,
    };
    world
        .resource_mut::<CameraControl>()
        .apply_vehicle_zoom((1, enter, 1.0), BOUNDS);
    start_in_call(&mut world, Left, 1.0);
    zoom_in_call(&mut world, 1.0);
    let mut rig = world.resource_mut::<CameraControl>();
    run(&mut rig, &mut cam, 2000);
    assert_eq!((rig.target_distance, cam.yaw()), (14.0, 0.0));
    apply_zoom_scroll(0.0, 2.0, &mut rig, BOUNDS, None, CAM_MOVE_SPEED);
    run(&mut rig, &mut cam, 2000);
    start_in_call(&mut world, Left, 1.0);
    let mut rig = world.resource_mut::<CameraControl>();
    run(&mut rig, &mut cam, 1500);
    near(cam.yaw(), -90.0_f32.to_radians());
}

/// From Lua to the camera, over the whole client.
#[test]
fn a_script_s_start_turns_the_camera_until_its_stop() {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let world = app.world_mut();
    world.init_resource::<CameraControl>();
    world.init_resource::<LookConfig>();
    world.init_resource::<ZoomLimit>();
    world.init_resource::<InputEventTime>();
    let cam = world.spawn((WorldCamera, FlyCam::test_default())).id();
    world.insert_non_send_resource(benilla_ui::script::UiScript::new().expect("a VM"));
    let script = |world: &mut World, lua: &str| {
        crate::ui_host::script::live::with_live_world(world, |s| {
            s.run(lua).expect("the script runs")
        })
        .expect("the VM");
    };
    let now = crate::runtime::async_clock::now(world);
    world.resource_mut::<InputEventTime>().0 = now.wrapping_sub(2000);
    script(world, "MoveViewLeftStart(0.1)");
    world.resource_mut::<InputEventTime>().0 = now.wrapping_sub(1000);
    script(world, "MoveViewLeftStop()");
    world.run_system_once(move_view).unwrap();
    near(
        world.get::<FlyCam>(cam).unwrap().yaw(),
        -18.0_f32.to_radians(),
    );

    // The wheel stops a held zoom.
    script(world, "MoveViewOutStart() CameraZoomIn(1)");
    world.run_system_once(move_view).unwrap();
    assert!(world.resource::<CameraControl>().move_view.idle());
}
