//! Tests for the motion kernels: the spline sampler, dead-reckoning, jump ballistics, the relay
//! chain, facing and gameobject placement.

use crate::units::creature_anim::move_flags::MoveFlags;
use std::time::{Duration, Instant};

use benilla_protocol::{JumpInfo, MonsterMoveFacing};
use bevy::prelude::Quat;

use crate::player::{GRAVITY, TERMINAL_VELOCITY};
use crate::units::creature_anim::move_flags;

use super::facing::resolve_facing;
use super::relay::RelayChain;
use super::remote::{fall_arc_step, jump_seed};
use super::spline::{monster_move_spline, next_lap_modifier, Cycle};
use super::{RemoteMotion, Spline};

#[test]
fn remote_fall_arc_reports_height_only_on_the_landing_edge() {
    assert_eq!(fall_arc_step(false, true, None, 100.0), (Some(100.0), None));
    assert_eq!(
        fall_arc_step(true, true, Some(100.0), 80.0),
        (Some(100.0), None)
    );
    assert_eq!(
        fall_arc_step(true, false, Some(100.0), 70.0),
        (None, Some(30.0))
    );
    // Entered view mid-fall: no takeoff, no prediction.
    assert_eq!(fall_arc_step(true, false, None, 70.0), (None, None));
    assert_eq!(fall_arc_step(false, false, None, 70.0), (None, None));
}

fn motion(flags: MoveFlags, orientation: f32) -> RemoteMotion {
    RemoteMotion {
        wow_pos: [0.0, 0.0, 0.0],
        pending: std::collections::VecDeque::new(),
        orientation,
        flags,
        pitch: 0.0,
        speed: 0.0,
        base_speed: None,
        vertical_velocity: 0.0,
        air: None,
        jump_xy_vel: [0.0, 0.0],
        fall_start_z: None,
        fall: None,
        relay: Default::default(),
        last_apply_ms: 0.0,
        last_apply_pos: [0.0, 0.0, 0.0],
    }
}

/// The swim body-pitch render law on a relayed swimmer, and the three cases that render level.
#[test]
fn a_relayed_swimmer_renders_pitched_and_the_gates_render_level() {
    use bevy::math::EulerRot;

    use crate::units::creature_anim::swim_body_rotation;

    // (yaw, pitch, roll).
    let decompose = |flags: MoveFlags, pitch: f32, yaw: f32| {
        swim_body_rotation(yaw, flags, pitch).to_euler(EulerRot::YXZ)
    };

    // A swimmer nose-down 0.6 rad on a 1.2 rad heading.
    let mut rm = motion(move_flags::SWIMMING | move_flags::FORWARD, 1.2);
    rm.pitch = -0.6;

    let (yaw, pitch, roll) = decompose(rm.flags, rm.pitch, rm.orientation);
    assert!((yaw - 1.2).abs() < 1e-5, "the heading is untouched: {yaw}");
    assert!(
        (pitch + 0.6).abs() < 1e-5,
        "nose-down 0.6 rad renders: {pitch}"
    );
    assert!(roll.abs() < 1e-5, "a swimmer never banks: {roll}");

    let (_, up, _) = decompose(rm.flags, 0.6, 0.0);
    assert!((up - 0.6).abs() < 1e-5, "nose-up 0.6 rad renders: {up}");

    for (name, flags) in [
        ("an idle floater", move_flags::SWIMMING),
        (
            "a strafe-only swim",
            move_flags::SWIMMING | move_flags::STRAFE_LEFT,
        ),
        ("a walker on dry land", move_flags::FORWARD),
    ] {
        let (yaw, pitch, roll) = decompose(flags, 0.9, 1.2);
        assert!((yaw - 1.2).abs() < 1e-5, "{name} keeps its heading");
        assert_eq!(pitch, 0.0, "{name} renders level");
        assert_eq!(roll, 0.0, "{name} never banks");
    }

    // Another unit's climb or strafe keeps its reported pitch (`0x719a90`): ±π/4 is the active
    // mover's own.
    let fly = move_flags::FLYING | move_flags::FORWARD;
    for flags in [
        fly | move_flags::ASCENDING,
        fly | move_flags::DESCENDING,
        fly | move_flags::ASCENDING | move_flags::STRAFE_LEFT,
    ] {
        let (_, pitch, _) = decompose(flags, 0.2, 0.0);
        assert!((pitch - 0.2).abs() < 1e-5, "reported pitch kept: {pitch}");
    }
}

#[test]
fn resolve_facing_angle_spot_and_target() {
    let none = |_g: u64| None;
    assert_eq!(
        resolve_facing(MonsterMoveFacing::Angle(1.25), [0.0; 3], none),
        Some(1.25)
    );
    // WoW +X is north: orientation 0.
    assert_eq!(
        resolve_facing(MonsterMoveFacing::Spot([5.0, 0.0, 0.0]), [0.0; 3], none),
        Some(0.0)
    );
    // WoW +Y is west: orientation +pi/2.
    assert_eq!(
        resolve_facing(MonsterMoveFacing::Spot([0.0, 5.0, 0.0]), [0.0; 3], none),
        Some(std::f32::consts::FRAC_PI_2)
    );
    assert_eq!(
        resolve_facing(MonsterMoveFacing::Target(0x42), [1.0, 1.0, 0.0], |g| {
            (g == 0x42).then_some([1.0, 6.0, 0.0])
        }),
        Some(std::f32::consts::FRAC_PI_2)
    );
    assert_eq!(
        resolve_facing(MonsterMoveFacing::None, [0.0; 3], none),
        None
    );
    assert_eq!(
        resolve_facing(MonsterMoveFacing::Target(0x1), [0.0; 3], none),
        None
    );
    assert_eq!(
        resolve_facing(
            MonsterMoveFacing::Spot([0.0, 0.0, 9.0]),
            [0.0, 0.0, 0.0],
            none
        ),
        None,
        "a point directly above (no horizontal delta) is degenerate"
    );
}

#[test]
fn jump_seed_derives_velocity_and_clamps() {
    // The wire zspeed is down-positive: the 1.12 client sends -7.955547 for a rising jump.
    let j = JumpInfo {
        zspeed: -7.955_547,
        cos_angle: 1.0,
        sin_angle: 0.0,
        xy_speed: 7.0,
    };
    let (vz, xy) = jump_seed(Some(j), 0, false);
    assert!(
        (vz - 7.955_547).abs() < 1e-3,
        "take-off up-speed = -zspeed (positive, rising): {vz}"
    );
    assert!(
        (xy[0] - 7.0).abs() < 1e-3 && xy[1].abs() < 1e-3,
        "horizontal +X: {xy:?}"
    );
    // 1 s in: -zspeed - g * t.
    let (vz1, _) = jump_seed(Some(j), 1000, false);
    assert!(
        (vz1 - (7.955_547 - GRAVITY)).abs() < 1e-3,
        "vertical decays by gravity: {vz1}"
    );
    let (vzt, _) = jump_seed(Some(j), 10_000, false);
    assert!(
        (vzt + TERMINAL_VELOCITY).abs() < 1e-3,
        "clamped to −terminal: {vzt}"
    );
    assert_eq!(jump_seed(None, 0, false), (0.0, [0.0, 0.0]));
}

#[test]
fn spline_interpolates_constant_speed_and_faces_travel() {
    // Two 10 yd legs over 4 s: 2 s each at constant speed.
    let start = Instant::now();
    let s = Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        points: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]],
        start,
        duration: Duration::from_secs(4),
        id: 0,
        grounded: true,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    let close = |a: [f32; 3], b: [f32; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 0.05);

    let (p0, f0, pitch0) = s.sample(start);
    assert!(
        close(p0, [0.0, 0.0, 0.0]),
        "start at first point, got {p0:?}"
    );
    assert!(f0.unwrap().abs() < 1e-3, "faces +X, got {f0:?}");
    assert_eq!(pitch0, 0.0, "a level segment has no travel pitch");

    let (p1, _, _) = s.sample(start + Duration::from_secs(1));
    assert!(close(p1, [5.0, 0.0, 0.0]), "mid leg 1, got {p1:?}");

    let (p3, f3, _) = s.sample(start + Duration::from_secs(3));
    assert!(close(p3, [10.0, 5.0, 0.0]), "mid leg 2, got {p3:?}");
    assert!(
        (f3.unwrap() - std::f32::consts::FRAC_PI_2).abs() < 1e-3,
        "faces +Y, got {f3:?}"
    );

    let (pe, _, _) = s.sample(start + Duration::from_secs(10));
    assert!(
        close(pe, [10.0, 10.0, 0.0]),
        "clamps to last point, got {pe:?}"
    );
}

/// A 4-point square lap, closed on its first point, over `secs`.
fn lap(secs: u64, enter: bool, start: Instant) -> Spline {
    Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        points: vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
        ],
        start,
        duration: Duration::from_secs(secs),
        id: 0,
        grounded: false,
        catmull_rom: true,
        end_facing: MonsterMoveFacing::None,
        cycle: Some(Cycle {
            enter,
            lead: None,
            tail: Some([10.0, 10.0, 0.0]),
            duration_mod: 1.0,
            duration_mod_next: 1.0,
        }),
        backward: false,
    }
}

/// `0x98cad5`: a wrap takes the lap off the elapsed time and hands the next modifier over.
#[test]
fn a_cyclic_wrap_takes_the_lap_off_and_adopts_the_next_modifier() {
    let start = Instant::now();
    let mut s = lap(10, false, start);
    let points = s.points.clone();
    s.cycle.as_mut().unwrap().duration_mod_next = 0.5;

    s.wrap(start + Duration::from_secs(9));
    assert_eq!(s.start, start, "the lap still runs");
    assert_eq!(s.cycle.unwrap().duration_mod, 1.0);

    s.wrap(start + Duration::from_secs(12));
    let c = s.cycle.unwrap();
    assert_eq!(s.start, start + Duration::from_secs(10), "2 s into lap two");
    assert_eq!(c.duration_mod, 0.5, "the next lap's modifier lands");
    assert_eq!(c.duration_mod_next, 1.0, "and the one after is back at 1");
    assert_eq!(s.lap(), Duration::from_secs(5), "the modified lap");
    assert_eq!(s.points, points, "a looping path keeps its points");

    s.wrap(start + Duration::from_secs(16));
    let c = s.cycle.unwrap();
    assert_eq!(
        s.start,
        start + Duration::from_secs(15),
        "the 5 s lap ended"
    );
    assert_eq!(c.duration_mod, 1.0, "its modifier lasted one lap");
}

/// A long frame runs off every lap it passed at once.
#[test]
fn a_long_frame_runs_off_every_lap_it_passed() {
    let start = Instant::now();
    let mut s = lap(2, false, start);
    s.wrap(start + Duration::from_millis(7_500));
    assert_eq!(s.start, start + Duration::from_secs(6));
}

/// `0x98c940`: the first wrap of an entered cycle drops the entry and rebuilds the modifiers at 1.
#[test]
fn entering_the_cycle_drops_the_entry_at_the_first_wrap() {
    let start = Instant::now();
    let mut s = lap(10, true, start);
    s.cycle.as_mut().unwrap().duration_mod_next = 0.5;
    s.wrap(start + Duration::from_secs(11));
    let c = s.cycle.unwrap();
    assert!(!c.enter);
    assert_eq!(s.points.len(), 5, "the entry is gone");
    assert_eq!(
        s.points[0],
        [10.0, 0.0, 0.0],
        "the loop opens on the old second point"
    );
    assert_eq!(
        c.lead,
        Some([0.0, 0.0, 0.0]),
        "the point before the new start"
    );
    assert_eq!(c.tail, Some([10.0, 10.0, 0.0]));
    assert_eq!((c.duration_mod, c.duration_mod_next), (1.0, 1.0));

    s.wrap(start + Duration::from_secs(21));
    assert_eq!(s.points.len(), 5, "only the first wrap drops a point");
}

/// A looped lap's end meets its start in place and in tangent: the wrap is seamless.
#[test]
fn a_looped_lap_closes_on_itself() {
    let start = Instant::now();
    let mut s = lap(10, true, start);
    s.wrap(start + Duration::from_secs(10));
    let lap_start = s.start;
    let (a, fa, _) = s.sample(lap_start + Duration::from_millis(9_999));
    let (b, fb, _) = s.sample(lap_start);
    assert!(
        (0..3).all(|i| (a[i] - b[i]).abs() < 0.02),
        "the end {a:?} meets the start {b:?}"
    );
    assert!((fa.unwrap() - fb.unwrap()).abs() < 0.01, "{fa:?} {fb:?}");
}

/// `0x98ccc2`: a look-ahead past the lap's end reads the next lap, a one-shot's holds its end.
#[test]
fn a_look_ahead_past_the_lap_reads_on_into_the_next() {
    let start = Instant::now();
    let looped = lap(10, false, start);
    let mut once = looped.clone();
    once.cycle = None;
    let past = start + Duration::from_secs(11);
    let close = |a: [f32; 3], b: [f32; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 0.01);
    assert!(close(
        looped.sample(past).0,
        looped.sample(start + Duration::from_secs(1)).0
    ));
    assert!(close(once.sample(past).0, [10.0, 0.0, 0.0]));
}

/// `0x98c670` at the unit disable: a torn-down unit has no spline, end facing or queued moves.
#[test]
fn a_torn_down_unit_stops_where_it_stands() {
    use super::WalkEndFacing;
    use benilla_world::model_fade::DespawnFade;
    let mut world = bevy::prelude::World::new();
    let unit = world
        .spawn((
            lap(10, false, Instant::now()),
            WalkEndFacing(MonsterMoveFacing::Angle(1.0)),
            motion(move_flags::FORWARD, 0.0),
            benilla_session::net::Guid(7),
        ))
        .id();
    crate::net::tear_down(world.entity_mut(unit));
    let unit = world.entity(unit);
    assert!(unit.get::<Spline>().is_none());
    assert!(unit.get::<WalkEndFacing>().is_none());
    assert!(unit.get::<RemoteMotion>().is_none());
    assert!(unit.get::<benilla_session::net::Guid>().is_none());
    assert!(unit.get::<DespawnFade>().is_some());
}

/// `0x98b5d0`: the drift, wrapped into half a lap, shortens or stretches the next lap by as much.
#[test]
fn the_spline_sync_retimes_the_next_lap_toward_the_server() {
    let m = next_lap_modifier;
    assert_eq!(m(0.5, 5_000.0, 10_000.0, 1.0), 1.0, "in step");
    assert!(
        (m(0.6, 5_000.0, 10_000.0, 1.0) - 0.9).abs() < 1e-3,
        "we trail: a shorter lap"
    );
    assert!(
        (m(0.4, 5_000.0, 10_000.0, 1.0) - 1.1).abs() < 1e-3,
        "we lead: a longer lap"
    );
    assert!(
        (m(0.95, 1_000.0, 10_000.0, 1.0) - 1.15).abs() < 1e-3,
        "0.85 behind the server is 0.15 ahead of it"
    );
    assert_eq!(
        m(0.5, 2_500.0, 10_000.0, 0.5),
        1.0,
        "in step on the modified lap"
    );
    assert_eq!(m(0.9, 1.0, 0.005, 1.0), 1.0, "a lap under 0.01 ms keeps 1");
    assert_eq!(m(0.0, 5_000.0, 10_000.0, 2.0), 1.25, "a quarter behind");
}

/// `SMSG_FLIGHT_SPLINE_SYNC` lands on the next lap, not the running one.
#[test]
fn the_spline_sync_writes_the_next_modifier_only() {
    let start = Instant::now();
    let mut s = lap(10, false, start);
    s.sync_next_lap(0.6, start + Duration::from_secs(5));
    let c = s.cycle.unwrap();
    assert_eq!(c.duration_mod, 1.0);
    assert!((c.duration_mod_next - 0.9).abs() < 1e-3);
    assert_eq!(
        s.lap(),
        Duration::from_secs(10),
        "the running lap keeps its time"
    );
    s.wrap(start + Duration::from_secs(10));
    assert_eq!(s.lap(), Duration::from_secs(9), "the next lap runs short");

    let mut once = lap(10, false, start);
    once.cycle = None;
    once.sync_next_lap(0.6, start);
    assert_eq!(
        once.lap(),
        Duration::from_secs(10),
        "a one-shot never wraps"
    );
}

#[test]
fn spline_travel_pitch_is_the_segment_climb_angle() {
    // A 45 degree climb reports pitch `asin(dir.z)` = pi/4, up positive.
    let start = Instant::now();
    let s = Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        points: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 10.0]],
        start,
        duration: Duration::from_secs(4),
        id: 0,
        grounded: true,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    let (_, f, pitch) = s.sample(start + Duration::from_secs(1));
    assert!(f.unwrap().abs() < 1e-3, "facing is the horizontal heading");
    assert!(
        (pitch - std::f32::consts::FRAC_PI_4).abs() < 1e-3,
        "climb pitch is +π/4, got {pitch}"
    );
}

#[test]
fn monster_move_carries_every_waypoint() {
    let path = vec![
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [10.0, 10.0, 5.0],
    ];
    let s = monster_move_spline(
        path.clone(),
        42,
        false,
        2000,
        false,
        None,
        None,
        false,
        None,
        benilla_protocol::MonsterMoveFacing::None,
        None,
        false,
    )
    .expect("a moving monster-move yields a spline");
    assert_eq!(
        s.points, path,
        "every waypoint survives, not just the endpoint"
    );
    assert_eq!(
        s.id, 42,
        "the spline id rides through (for the SPLINE_DONE ack)"
    );
    assert_eq!(s.duration, Duration::from_millis(2000));
    assert!(
        s.grounded,
        "a non-flying spline is a ground walk (terrain-clamped)"
    );
}

/// `MSG_MOVE_TIME_SKIPPED` is `[mover+0xac] += lag`: the next packet schedules as if nothing
/// were skipped.
#[test]
fn a_reported_skip_keeps_the_relay_chain_level_with_the_sender() {
    let step = |chain: &mut RelayChain, wire_ms: u32, now_ms: f64| {
        chain.schedule(wire_ms, now_ms, MoveFlags::empty(), true)
    };
    // Two chains, one told about the sender's 300 ms skip.
    let (mut told, mut untold) = (RelayChain::default(), RelayChain::default());
    step(&mut told, 10_000, 0.0);
    step(&mut untold, 10_000, 0.0);

    told.skip_time(300);

    // 100 ms later on our clock, but the stamp carries the skip too: a wire step of 400.
    let a = step(&mut told, 10_400, 100.0);
    let b = step(&mut untold, 10_400, 100.0);
    assert!(
        a < b,
        "the informed chain schedules earlier: it already knew 300 of those 400 ms were skipped, \
         not travelled (informed {a}, uninformed {b})"
    );
    assert!(
        (b - a - 300.0).abs() < 1e-6,
        "and the difference is exactly the skip it was told about: {} vs 300",
        b - a
    );
}

#[test]
fn a_skip_before_the_first_packet_changes_nothing() {
    let mut seeded = RelayChain::default();
    let mut cold = RelayChain::default();
    cold.skip_time(5_000);
    assert_eq!(
        seeded.schedule(10_000, 0.0, MoveFlags::empty(), true),
        cold.schedule(10_000, 0.0, MoveFlags::empty(), true),
        "an unseeded chain has no clock to move"
    );
}

#[test]
fn monster_move_flying_spline_is_not_grounded() {
    let s = monster_move_spline(
        vec![[0.0, 0.0, 0.0], [10.0, 0.0, 50.0]],
        0,
        false,
        2000,
        true,
        None,
        None,
        false,
        None,
        benilla_protocol::MonsterMoveFacing::None,
        None,
        false,
    )
    .expect("a flying monster-move still yields a spline");
    assert!(
        !s.grounded,
        "a flying spline keeps its own Z, never terrain-clamped"
    );
}

#[test]
fn monster_move_stop_clears_the_spline() {
    assert!(
        monster_move_spline(
            vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            0,
            true,
            2000,
            false,
            None,
            None,
            false,
            None,
            benilla_protocol::MonsterMoveFacing::None,
            None,
            false,
        )
        .is_none(),
        "a Stop move snaps and clears, never builds a path"
    );
}

#[test]
fn monster_move_zero_duration_clears_the_spline() {
    assert!(
        monster_move_spline(
            vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            0,
            false,
            0,
            false,
            None,
            None,
            false,
            None,
            benilla_protocol::MonsterMoveFacing::None,
            None,
            false,
        )
        .is_none(),
        "a zero-duration move would divide by ~0 when sampled; treat as stationary"
    );
}

#[test]
fn monster_move_without_a_travelable_path_clears_the_spline() {
    assert!(
        monster_move_spline(
            vec![[1.0, 2.0, 3.0]],
            0,
            false,
            2000,
            false,
            None,
            None,
            false,
            None,
            benilla_protocol::MonsterMoveFacing::None,
            None,
            false,
        )
        .is_none(),
        "a single point is nowhere to travel — no spline"
    );
}

/// Any `0x20ff` bit makes the chain treat a mover as mid-motion.
const MOVING: MoveFlags = move_flags::FORWARD;

/// Stamps 500 ms apart arriving late and in a burst still fire 500 ms apart.
#[test]
fn relay_chain_replays_on_the_senders_cadence() {
    let mut chain = RelayChain::default();
    let script = [(1000, 0.0), (1500, 520.0), (2000, 1450.0), (2500, 1460.0)];
    let fires: Vec<f64> = script
        .iter()
        .map(|&(wire, now)| chain.schedule(wire, now, MOVING, true))
        .collect();
    assert_eq!(
        fires,
        vec![0.0, 500.0, 1000.0, 1500.0],
        "the burst is de-clumped onto the sender's cadence"
    );
}

/// The first packet fires at arrival, a stale stamp adds no step, and the `u32` clock's wrap is a
/// forward step.
#[test]
fn relay_chain_seeds_holds_stale_stamps_and_survives_the_clock_wrap() {
    let mut chain = RelayChain::default();
    assert_eq!(
        chain.schedule(7_000, 4_000.0, MOVING, true),
        4_000.0,
        "first packet: fire at arrival, whatever the server's clock reads"
    );
    // Re-sent and out-of-order stamps; the next step measures from the last that counted.
    assert_eq!(chain.schedule(7_000, 4_100.0, MOVING, true), 4_000.0);
    assert_eq!(chain.schedule(6_900, 4_200.0, MOVING, true), 4_000.0);
    assert_eq!(
        chain.schedule(7_300, 4_300.0, MOVING, true),
        4_300.0,
        "the next forward stamp steps 300 ms from the last one that counted"
    );
    // 150 is 251 ms after u32::MAX - 100.
    let mut chain = RelayChain::default();
    chain.schedule(u32::MAX - 100, 0.0, MOVING, true);
    assert_eq!(
        chain.schedule(150, 10.0, MOVING, true),
        251.0,
        "the u32 wrap is a forward step, not a 49-day jump backwards"
    );
}

/// What the reference's chain does with a server-authored self move, which benilla applies at
/// once: the first fires at arrival, a later early one is held to the cadence. The stamps are
/// server time (vmangos `MovementInfo.h:208`).
#[test]
fn the_chain_paces_a_server_authored_self_move_and_would_hold_an_early_one() {
    let mut chain = RelayChain::default();
    assert_eq!(
        chain.schedule(1_000, 0.0, MoveFlags::empty(), true),
        0.0,
        "the first server-authored move seeds the chain and fires at arrival"
    );
    // 30 s later, 140 ms late: fires at arrival.
    assert_eq!(
        chain.schedule(31_000, 30_140.0, MoveFlags::empty(), true),
        30_140.0
    );
    // 30 s later again, 90 ms early: held 90 ms.
    assert_eq!(
        chain.schedule(61_000, 60_050.0, MoveFlags::empty(), true),
        60_140.0,
        "an early arrival is held to the sender's cadence — the pacing benilla's self arm skips"
    );
}

/// Only a standing mover with an empty queue re-bases, by the window's worst lateness, and an
/// absorbed spike is not charged again.
#[test]
fn relay_chain_rebases_the_buffer_only_when_idle_and_unqueued() {
    // A packet 200 ms late while moving.
    let mut chain = RelayChain::default();
    chain.schedule(0, 0.0, MOVING, true);
    assert_eq!(chain.schedule(500, 700.0, MOVING, true), 500.0);
    let mut moving = chain.clone();
    assert_eq!(
        moving.schedule(1000, 1000.0, MOVING, true),
        1000.0,
        "mid-motion: the 200 ms spike buys no buffer"
    );
    let mut idle = chain.clone();
    assert_eq!(
        idle.schedule(1000, 1000.0, MoveFlags::empty(), true),
        1200.0,
        "idle + empty: re-based by the window max (200 ms late)"
    );
    assert_eq!(
        idle.schedule(1500, 1500.0, MoveFlags::empty(), true),
        1700.0,
        "the absorbed spike is not re-charged: still 200 ms of lead"
    );
    let mut queued = chain.clone();
    assert_eq!(
        queued.schedule(1000, 1000.0, MoveFlags::empty(), false),
        1000.0,
        "a non-empty queue defers the re-base"
    );
    // Ascending or descending is mid-motion too (`0xc010ff`), as is falling.
    for busy in [
        move_flags::ASCENDING,
        move_flags::DESCENDING,
        move_flags::FALLING,
    ] {
        let mut b = chain.clone();
        assert_eq!(
            b.schedule(1000, 1000.0, busy, true),
            1000.0,
            "a mover with {busy:#x} set never re-bases"
        );
    }
}

/// The skew clamp: a fire lands within 500 ms before and 1000 ms after arrival.
#[test]
fn relay_chain_holds_the_offset_inside_the_reference_clamp() {
    // A 2 s wire step 100 ms after the last fire would be 1.9 s out.
    let mut chain = RelayChain::default();
    chain.schedule(0, 0.0, MOVING, true);
    assert_eq!(chain.schedule(2000, 100.0, MOVING, true), 1100.0);
    // A stalled sender 4 s after the last fire would be 4 s in the past.
    let mut chain = RelayChain::default();
    chain.schedule(0, 1000.0, MOVING, true);
    assert_eq!(chain.schedule(0, 5000.0, MOVING, true), 4500.0);
}

/// Fire-times never go backwards, which lets the queue be a plain FIFO.
#[test]
fn relay_chain_stays_monotone_and_bounded_under_scripted_jitter() {
    // (wire stamp, arrival, moving): 500 ms stamps, jittered arrivals.
    let script: [(u32, f64, bool); 14] = [
        (500, 100.0, true),    // first packet
        (1000, 600.0, true),   // steady
        (1500, 1100.0, true),  // steady
        (2000, 2400.0, true),  // a 1.3 s stall
        (2500, 2410.0, true),  // burst catch-up
        (3000, 2420.0, true),  // burst catch-up
        (3500, 2430.0, true),  // burst catch-up
        (4000, 4000.0, false), // stopped, queue drained: resync
        (4500, 4500.0, false), // idle heartbeats
        (5000, 5000.0, false),
        (5500, 5480.0, true), // moving again, slightly early
        (6000, 6050.0, true), // slightly late
        (6500, 6500.0, true),
        (7000, 7100.0, true),
    ];
    let mut chain = RelayChain::default();
    let mut prev_fire = f64::NEG_INFINITY;
    for (wire, now, moving) in script {
        let fire = chain.schedule(
            wire,
            now,
            if moving { MOVING } else { MoveFlags::empty() },
            true,
        );
        assert!(
            fire >= prev_fire,
            "fire-times must never reorder: {fire} after {prev_fire}"
        );
        let lead = fire - now;
        assert!(
            (-500.0..=1000.0).contains(&lead),
            "lead {lead} outside the reference clamp at wire={wire}"
        );
        prev_fire = fire;
    }
}

// ── GameObject placement: the `GAMEOBJECT_ROTATION` quaternion ────────────────

/// The seven `nightelfsignpostpointer02` arms of the Ravenwind post (Feralas) from vmangos'
/// `gameobject` table, `(entry, position, orientation, rotation0..3)`; six are pure yaw, and
/// 152580 authors a 70 degree tilt in `rotation0/1`.
const RAVENWIND_POST: [(u32, [f32; 3], f32, [f32; 4]); 7] = [
    (
        152574,
        [-4446.32, 2055.25, 46.2946],
        -1.20428,
        [0.0, 0.0, -0.566406, 0.824126],
    ),
    (
        152575,
        [-4446.34, 2055.23, 45.5724],
        -1.20428,
        [0.0, 0.0, -0.566406, 0.824126],
    ),
    (
        152576,
        [-4446.4, 2055.31, 46.2764],
        0.401426,
        [0.0, 0.0, 0.199368, 0.979925],
    ),
    (
        152577,
        [-4446.41, 2055.24, 46.2863],
        1.97222,
        [0.0, 0.0, 0.833886, 0.551937],
    ),
    (
        152578,
        [-4446.41, 2055.24, 45.6197],
        1.97222,
        [0.0, 0.0, 0.833886, 0.551937],
    ),
    (
        152579,
        [-4446.38, 2055.25, 44.954],
        1.97222,
        [0.0, 0.0, 0.833886, 0.551937],
    ),
    (
        152580,
        [-4445.28, 2058.18, 44.9976],
        -0.767946,
        [0.468413, 0.332221, -0.472813, 0.668331],
    ),
];

/// The plank's mid-point in model space (WoW axes), the centre of the model's collision hull
/// (`benilla-extract m2coll`: x +-0.197, y 0.338 to 2.075, z 3.062 to 3.624).
const PLANK_MID_MODEL: [f32; 3] = [0.0, 1.206, 3.343];

/// The post's axis, where the six untilted arms spawn.
const POST_AXIS: [f32; 2] = [-4446.4, 2055.25];

/// The plank's mid-point through a spawn transform, in WoW world coordinates.
fn plank_in_world(position: [f32; 3], rotation: Quat) -> [f32; 3] {
    let t = super::pose_transform(position, rotation);
    benilla_assets::coords::bevy_to_wow(
        t.transform_point(benilla_assets::coords::wow_to_bevy(PLANK_MID_MODEL)),
    )
}

/// A pure-yaw quaternion is `rot_z(facing)` and places exactly like the facing; 54 747 of the
/// 56 632 spawn rows are this case.
#[test]
fn a_pure_yaw_gameobject_quaternion_places_exactly_like_the_facing() {
    for orientation in [0.0_f32, 0.401426, -0.767946, -1.20428, 1.97222, 3.0, -2.7] {
        let (s, c) = (orientation * 0.5).sin_cos();
        let by_quat = super::gameobject_rotation(Some([0.0, 0.0, s, c]), orientation);
        let by_yaw = super::wire_yaw(orientation);
        assert!(
            by_quat.dot(by_yaw).abs() > 0.99999,
            "orientation {orientation}: quat {by_quat:?} vs yaw {by_yaw:?}"
        );
    }
    // The six untilted spawn rows at the Ravenwind post.
    for (entry, position, orientation, quat) in RAVENWIND_POST.iter().take(6) {
        let by_quat = plank_in_world(
            *position,
            super::gameobject_rotation(Some(*quat), *orientation),
        );
        let by_yaw = plank_in_world(*position, super::wire_yaw(*orientation));
        let moved = (0..3)
            .map(|i| (by_quat[i] - by_yaw[i]).powi(2))
            .sum::<f32>()
            .sqrt();
        assert!(moved < 1e-3, "entry {entry} moved {moved} yd");
    }
}

/// Entry 152580 spawns 3 yd off the post; its 70 degree tilt carries the plank back onto it, and
/// facing-only placement leaves it 4.3 yd away in mid-air.
#[test]
fn the_tilted_ravenwind_pointer_lands_on_its_post() {
    let (_, position, orientation, quat) = RAVENWIND_POST[6];
    let by_quat = plank_in_world(
        position,
        super::gameobject_rotation(Some(quat), orientation),
    );
    let by_yaw = plank_in_world(position, super::wire_yaw(orientation));

    // Hand-derived from the spawn row and the model's hull.
    for (got, want) in by_quat.iter().zip([-4444.139_f32, 2055.174, 46.512]) {
        assert!((got - want).abs() < 0.01, "{by_quat:?} vs the golden");
    }
    let radius = |p: [f32; 3]| (p[0] - POST_AXIS[0]).hypot(p[1] - POST_AXIS[1]);
    assert!(
        radius(by_quat) < 2.5,
        "on the post: r = {}",
        radius(by_quat)
    );
    assert!(radius(by_yaw) > 4.0, "off the post: r = {}", radius(by_yaw));
    let apart = (0..3)
        .map(|i| (by_quat[i] - by_yaw[i]).powi(2))
        .sum::<f32>()
        .sqrt();
    assert!(
        (apart - 4.29).abs() < 0.05,
        "the two placements are {apart} yd apart"
    );
}

/// A create block folds absent fields to zero, so an all-zero quaternion means none was sent.
#[test]
fn a_gameobject_without_a_usable_quaternion_falls_back_to_its_facing() {
    for quat in [None, Some([0.0; 4])] {
        let r = super::gameobject_rotation(quat, 1.97222);
        assert!(
            r.dot(super::wire_yaw(1.97222)).abs() > 0.99999,
            "{quat:?} → {r:?}"
        );
    }
}
