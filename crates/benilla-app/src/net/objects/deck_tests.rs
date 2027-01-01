//! A creature the server walks on a GameObject transport's deck, through the packet handlers and the
//! frame's own systems: its path joined, capped and run in the deck's frame, and its changes of
//! frame.

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_protocol::{EntityKind, MonsterMoveFacing, SessionEvent};
use benilla_world::terrain_stream::{FacetMap, FacetWmoObject};
use bevy::prelude::*;
use bevy::time::Real;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use super::vehicle_tests::{create, entity, exit_seat, send, world, BOAT, CART, MOB};
use crate::game_world::transport::TransportRider;
use crate::net::{GuidIndex, Spline};

/// The boat's place as the tests start, far from the world's origin and turned.
const DOCK: ([f32; 3], f32) = ([500.0, 300.0, 40.0], 0.6);

/// The creature drawn in view, a boat with a level deck 18 yd wide, and nothing else to stand on.
fn harbour() -> App {
    use bevy::camera::visibility::SetViewVisibility;
    let mut app = world(exit_seat(0));
    let w = app.world_mut();
    w.insert_resource(FacetMap::new(false, |_, _| false));
    let boat = w
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            crate::game_world::transport::Transport::parked(),
            benilla_session::net::Guid(BOAT),
        ))
        .id();
    w.resource_mut::<GuidIndex>().0.insert(BOAT, boat);
    sail(w, DOCK.0, DOCK.1);
    let mob = entity(w, MOB);
    let part = w
        .spawn((
            benilla_world::model_render::ModelPart {
                kind: benilla_world::model_render::ModelKind::Creature,
                blend: benilla_formats::ModelBlend::Opaque,
            },
            ViewVisibility::default(),
            ChildOf(mob),
        ))
        .id();
    w.get_mut::<ViewVisibility>(part)
        .expect("one")
        .set_visible();
    app
}

/// Puts the boat and its deck's faces at `at`, turned by `yaw`, level.
fn sail(w: &mut World, at: [f32; 3], yaw: f32) {
    sail_turned(w, at, Quat::from_rotation_y(yaw));
}

/// [`sail`] with the boat's whole rotation.
fn sail_turned(w: &mut World, at: [f32; 3], turned: Quat) {
    let boat = entity(w, BOAT);
    let t = Transform::from_translation(wow_to_bevy(at)).with_rotation(turned);
    *w.get_mut::<Transform>(boat).expect("held") = t;
    let object = FacetWmoObject {
        guid: BOAT,
        part: 0,
        model: "deck.wmo".into(),
        matrix: crate::game_world::facet_objects::world_object_matrix(&t),
        id: BOAT,
        hidden: false,
        solid: true,
        moved: true,
    };
    w.resource_mut::<FacetMap>()
        .set_wmo_objects(&[object], &crate::sound::footsteps::tests::hull(0));
}

/// Lays ground level with the deck at the dock.
fn quay(w: &mut World) {
    w.resource_mut::<FacetMap>()
        .add_floor(wow_to_bevy(DOCK.0), 200.0);
}

/// One frame of `ms`: the paths, the riders behind their transport, then the bodies, with every
/// clock on by as much.
fn frame(w: &mut World, ms: u64) {
    let d = Duration::from_millis(ms);
    w.resource_mut::<Time<Real>>().advance_by(d);
    for mut s in w.query::<&mut Spline>().iter_mut(w) {
        s.start -= d;
    }
    w.run_system_cached(crate::net::motion::sample_splines)
        .expect("runs");
    w.run_system_cached(crate::game_world::transport::compose_riders)
        .expect("runs");
    w.run_system_cached(crate::net::motion::move_spline_units)
        .expect("runs");
    w.flush();
}

/// A move of the creature over `ms` from `start` through `to`, on `deck` or in the world.
fn walk(deck: Option<u64>, start: [f32; 3], to: [f32; 3], ms: u32) -> SessionEvent {
    SessionEvent::MonsterMove {
        guid: MOB,
        transport: deck,
        seat: -1,
        exit_voluntary: false,
        start,
        spline_id: 9,
        path: vec![start, to],
        facing: MonsterMoveFacing::None,
        stop: false,
        duration_ms: ms,
        flying: false,
        run_mode: true,
        arc: None,
        facing_fixed: false,
        falling: false,
        animation: None,
        cycle: None,
        spline_flags: 0,
        waypoints: vec![to],
    }
}

/// `ev` with its end facing `f`.
fn faced(mut ev: SessionEvent, f: MonsterMoveFacing) -> SessionEvent {
    if let SessionEvent::MonsterMove { facing, .. } = &mut ev {
        *facing = f;
    }
    ev
}

/// Stands the creature on the deck at `at`, faced 0 there, by a move that ends at once.
fn board(w: &mut World, at: [f32; 3]) {
    let mut ev = faced(walk(Some(BOAT), at, at, 0), MonsterMoveFacing::Angle(0.0));
    if let SessionEvent::MonsterMove { spline_flags, .. } = &mut ev {
        *spline_flags = 0x80_0000;
    }
    send(w, vec![ev]);
    frame(w, 0);
    frame(w, 0);
}

/// The creature's place and facing in the deck's frame, by its tail.
fn tail(w: &World) -> ([f32; 3], f32) {
    let r = w.get::<TransportRider>(entity(w, MOB)).expect("aboard");
    (r.local_pos, r.local_orientation)
}

/// The creature's drawn place and facing, in the world.
fn drawn(w: &World) -> ([f32; 3], f32) {
    let t = w.get::<Transform>(entity(w, MOB)).expect("held");
    let yaw = t.rotation.to_euler(EulerRot::YXZ).0;
    (bevy_to_wow(t.translation), yaw)
}

/// `p` and `yaw` on the deck, in the world.
fn from_deck(w: &World, p: [f32; 3], yaw: f32) -> ([f32; 3], f32) {
    let t = w.get::<Transform>(entity(w, BOAT)).expect("held");
    let turned = t.rotation.to_euler(EulerRot::YXZ).0;
    (bevy_to_wow(t.transform_point(wow_to_bevy(p))), yaw + turned)
}

#[track_caller]
fn near(a: [f32; 3], b: [f32; 3]) {
    let d = Vec3::from(a).distance(Vec3::from(b));
    assert!(d < 2.0e-3, "{a:?}, want {b:?}");
}

#[track_caller]
fn turned(a: f32, b: f32) {
    let d = (a - b + TAU / 2.0).rem_euclid(TAU) - TAU / 2.0;
    assert!(d.abs() < 1.0e-3, "{a}, want {b}");
}

/// A deck path is joined from where the unit stands on the deck (`0x73cd14` -> `0x7180c0`): one a
/// yard or more ahead is led to, one nearer begins at its start, and one under way goes on from the
/// unit's place along it.
#[test]
fn a_deck_path_is_joined_from_the_units_place_on_the_deck() {
    for (start, at) in [(1.5, 0.0), (0.5, 0.5), (-2.0, 0.0)] {
        let mut app = harbour();
        let w = app.world_mut();
        board(w, [0.0; 3]);
        send(
            w,
            vec![walk(Some(BOAT), [start, 0.0, 0.0], [7.0, 0.0, 0.0], 60_000)],
        );
        frame(w, 1);
        let (p, _) = tail(w);
        assert!((p[0] - at).abs() < 0.01, "from {start}: {p:?}");
    }
}

/// A deck path runs at most at 28 yd/s or four times the run speed (`0x73cf9f`-`0x73cffb`).
#[test]
fn a_deck_charge_runs_at_the_ground_paths_cap() {
    let mut app = harbour();
    let w = app.world_mut();
    board(w, [-8.0, 0.0, 0.0]);
    // 42 yd/s.
    send(
        w,
        vec![walk(Some(BOAT), [-8.0, 0.0, 0.0], [6.0, 0.0, 0.0], 333)],
    );
    frame(w, 100);
    let (p, _) = tail(w);
    assert!((p[0] + 8.0 - 2.8).abs() < 0.03, "{p:?}");
    for _ in 0..3 {
        frame(w, 100);
    }
    assert!(w.get::<Spline>(entity(w, MOB)).is_some(), "0.4 s in");
    frame(w, 110);
    assert!(w.get::<Spline>(entity(w, MOB)).is_none(), "0.51 s in");
    near(tail(w).0, [6.0, 0.0, 0.0]);
}

/// A unit that walks on a transport under way, turning or not, keeps its track on the deck, and is
/// drawn through the deck's pose of the same frame.
#[test]
fn a_deck_path_keeps_its_track_on_a_moving_and_turning_deck() {
    for turn in [0.0, 0.08] {
        let mut app = harbour();
        let w = app.world_mut();
        board(w, [-5.0, 2.0, 0.0]);
        send(
            w,
            vec![walk(Some(BOAT), [-5.0, 2.0, 0.0], [5.0, 2.0, 0.0], 4_000)],
        );
        for i in 1..=30u8 {
            let n = f32::from(i);
            let [x, y, z] = DOCK.0;
            sail(w, [x + 3.0 * n, y - n, z + 0.2 * n], DOCK.1 + turn * n);
            frame(w, 100);
            let (p, yaw) = tail(w);
            near(p, [-5.0 + 0.25 * n, 2.0, 0.0]);
            turned(yaw, 0.0);
            let (at, faces) = drawn(w);
            let (want, heading) = from_deck(w, p, yaw);
            near(at, want);
            turned(faces, heading);
        }
    }
}

/// A deck that pitches and rolls carries its walker through its whole matrix (`0x712ee0`), as it
/// does one that stands on it: on its boards, with no step as a path starts.
#[test]
fn a_walker_stays_on_a_deck_that_pitches_and_rolls() {
    let mut app = harbour();
    let w = app.world_mut();
    board(w, [-5.0, 6.0, 0.0]);
    let swell = |n: f32| Quat::from_euler(EulerRot::YXZ, DOCK.1, 0.03 * n.sin(), 0.04 * n.cos());
    sail_turned(w, DOCK.0, swell(0.0));
    frame(w, 100);
    let stood = drawn(w).0;
    send(
        w,
        vec![walk(Some(BOAT), [-5.0, 6.0, 0.0], [5.0, 6.0, 0.0], 4_000)],
    );
    frame(w, 0);
    near(drawn(w).0, stood);
    for i in 1..=30u8 {
        let n = f32::from(i);
        sail_turned(w, DOCK.0, swell(n * 0.1));
        frame(w, 100);
        let p = tail(w).0;
        near(p, [-5.0 + 0.25 * n, 6.0, 0.0]);
        near(drawn(w).0, from_deck(w, p, 0.0).0);
    }
}

/// A new path while the transport moves starts where the last one has the unit, with no jump.
#[test]
fn a_new_deck_path_does_not_jump_while_the_transport_moves() {
    let mut app = harbour();
    let w = app.world_mut();
    board(w, [-5.0, 0.0, 0.0]);
    send(
        w,
        vec![walk(Some(BOAT), [-5.0, 0.0, 0.0], [5.0, 0.0, 0.0], 4_000)],
    );
    for i in 1..=10u8 {
        let n = f32::from(i);
        sail(w, [DOCK.0[0] + 3.0 * n, DOCK.0[1], DOCK.0[2]], DOCK.1);
        frame(w, 100);
    }
    near(tail(w).0, [-2.5, 0.0, 0.0]);
    // The server has it 1 yd behind, as its packet took a while.
    send(
        w,
        vec![walk(Some(BOAT), [-3.5, 0.0, 0.0], [5.0, 0.0, 0.0], 3_400)],
    );
    near(tail(w).0, [-2.5, 0.0, 0.0]);
    frame(w, 100);
    let (p, _) = tail(w);
    assert!(p[0] > -2.5 && p[0] < -2.2, "{p:?}");
}

/// A deck path ends facing as its move says in the deck's frame, a unit seen from there
/// (`0x6eb11b`-`0x6eb18f`), and the unit stands on with the deck.
#[test]
fn a_deck_path_ends_facing_in_the_decks_frame() {
    for (f, want) in [
        (MonsterMoveFacing::Angle(1.5), 1.5),
        (MonsterMoveFacing::Spot([2.0, 9.0, 0.0]), FRAC_PI_2),
        (MonsterMoveFacing::Target(CART), -FRAC_PI_2),
    ] {
        let mut app = harbour();
        let w = app.world_mut();
        // The cart stands off the deck's right.
        let (at, _) = from_deck(w, [2.0, -30.0, 0.0], 0.0);
        let cart = entity(w, CART);
        let t = Transform::from_translation(wow_to_bevy(at));
        w.entity_mut(cart).insert((t, GlobalTransform::from(t)));
        let boat = entity(w, BOAT);
        let t = *w.get::<Transform>(boat).expect("held");
        w.entity_mut(boat).insert(GlobalTransform::from(t));
        board(w, [0.0; 3]);
        let ev = walk(Some(BOAT), [0.0; 3], [2.0, 0.0, 0.0], 500);
        send(w, vec![faced(ev, f)]);
        for _ in 0..6 {
            frame(w, 100);
        }
        assert!(w.get::<Spline>(entity(w, MOB)).is_none(), "{f:?}");
        let (p, yaw) = tail(w);
        near(p, [2.0, 0.0, 0.0]);
        turned(yaw, want);
        sail(w, [520.0, 310.0, 41.0], 1.0);
        frame(w, 100);
        near(drawn(w).0, from_deck(w, p, yaw).0);
        near(tail(w).0, p);
    }
}

/// A move naming no transport held is dropped whole, its facing and the unit's place, path and ride
/// as they were (`0x6ec447`, `0x73c949`); one on a transport in view and one on none are taken.
#[test]
fn a_move_whose_transport_is_not_held_changes_nothing() {
    const UNHELD: u64 = 0x1FC0_0000_0000_0099;
    let mut app = harbour();
    let w = app.world_mut();
    let e = entity(w, MOB);
    board(w, [0.0; 3]);
    send(w, vec![walk(Some(BOAT), [0.0; 3], [7.0, 0.0, 0.0], 7_000)]);
    frame(w, 100);
    let was = (tail(w), drawn(w));
    let ev = walk(Some(UNHELD), [3.0, 3.0, 0.0], [3.0, 8.0, 0.0], 500);
    let cue = w.get::<crate::net::MonsterMoveCue>(e).copied();
    send(w, vec![faced(ev, MonsterMoveFacing::Angle(2.0))]);
    frame(w, 0);
    assert_eq!((tail(w), drawn(w)), was);
    assert_eq!(
        w.get::<TransportRider>(e).expect("aboard").transport_guid,
        BOAT
    );
    assert_eq!(
        w.get::<crate::net::MonsterMoveCue>(e).copied(),
        cue,
        "nor its anim"
    );
    frame(w, 100);
    near(tail(w).0, [0.2, 0.0, 0.0]);
    // One on none.
    let (at, _) = drawn(w);
    send(w, vec![walk(None, at, [at[0] + 9.0, at[1], at[2]], 9_000)]);
    assert!(w.get::<TransportRider>(e).is_none());
    assert!(w.get::<Spline>(e).is_some());
}

/// Onto a deck and off it a unit is carried from where it stands, its path in the new frame joined
/// from there (`0x73c926`, `0x98ba20`, `0x98c730`), and a seat left for a deck from its drawn place.
#[test]
fn a_unit_boards_and_leaves_a_deck_where_it_stands() {
    let mut app = harbour();
    let w = app.world_mut();
    let e = entity(w, MOB);
    quay(w);
    // On the quay, 1 yd off the deck's edge.
    let (quay, _) = from_deck(w, [-10.0, 0.0, 0.0], 0.0);
    let mut ev = walk(None, quay, quay, 0);
    if let SessionEvent::MonsterMove { spline_flags, .. } = &mut ev {
        *spline_flags = 0x80_0000;
    }
    send(w, vec![ev]);
    frame(w, 0);
    frame(w, 0);
    send(
        w,
        vec![walk(Some(BOAT), [-8.0, 0.0, 0.0], [0.0; 3], 10_000)],
    );
    near(tail(w).0, [-10.0, 0.0, 0.0]);
    frame(w, 100);
    near(tail(w).0, [-9.9, 0.0, 0.0]);
    near(drawn(w).0, from_deck(w, [-9.9, 0.0, 0.0], 0.0).0);
    // Off it again as it moves, from where it carried the unit.
    sail(w, [520.0, 310.0, 40.0], 1.2);
    frame(w, 100);
    let (at, _) = drawn(w);
    near(at, from_deck(w, [-9.8, 0.0, 0.0], 0.0).0);
    send(
        w,
        vec![walk(
            None,
            [at[0] + 2.0, at[1], at[2]],
            [at[0] + 10.0, at[1], at[2]],
            10_000,
        )],
    );
    assert!(w.get::<TransportRider>(e).is_none());
    sail(w, [540.0, 310.0, 40.0], 1.2);
    frame(w, 100);
    near(drawn(w).0, [at[0] + 0.1, at[1], at[2]]);
    // From a seat.
    let mut ev = walk(Some(CART), [0.0; 3], [0.0; 3], 0);
    if let SessionEvent::MonsterMove {
        seat, spline_flags, ..
    } = &mut ev
    {
        (*seat, *spline_flags) = (0, 0x80_0000);
    }
    send(w, vec![ev]);
    let (seat, _) = from_deck(w, [4.0, 0.0, 0.0], 0.0);
    w.get_mut::<Transform>(e).expect("held").translation = wow_to_bevy(seat);
    send(
        w,
        vec![walk(Some(BOAT), [2.0, 0.0, 0.0], [-6.0, 0.0, 0.0], 8_000)],
    );
    near(tail(w).0, [4.0, 0.0, 0.0]);
}

/// A transport gone from under a walking unit takes it off where it carried it, its path with it
/// (`0x710093`, `0x98b96b`).
#[test]
fn a_transport_gone_leaves_its_walker_where_it_carried_it() {
    let mut app = harbour();
    let w = app.world_mut();
    let e = entity(w, MOB);
    quay(w);
    board(w, [0.0; 3]);
    send(w, vec![walk(Some(BOAT), [0.0; 3], [7.0, 0.0, 0.0], 7_000)]);
    frame(w, 1_000);
    let (at, end) = (drawn(w).0, from_deck(w, [7.0, 0.0, 0.0], 0.0).0);
    near(at, from_deck(w, [1.0, 0.0, 0.0], 0.0).0);
    send(w, vec![SessionEvent::ObjectsRemoved(vec![BOAT])]);
    assert!(w.get::<TransportRider>(e).is_none());
    near(drawn(w).0, at);
    w.resource_mut::<FacetMap>()
        .set_wmo_objects(&[], &crate::sound::footsteps::tests::hull(0));
    frame(w, 1_000);
    let along = Vec3::from(at).lerp(Vec3::from(end), 1.0 / 6.0);
    near(drawn(w).0, along.into());
}

/// A unit on a deck whose model is not read yet walks its path as sent, not through the deck.
#[test]
fn a_walker_does_not_sink_through_a_deck_not_read_yet() {
    let mut app = harbour();
    let w = app.world_mut();
    board(w, [0.0; 3]);
    w.resource_mut::<FacetMap>()
        .set_wmo_objects(&[], &crate::sound::footsteps::tests::hull(0));
    send(w, vec![walk(Some(BOAT), [0.0; 3], [7.0, 0.0, 0.0], 7_000)]);
    for i in 1..=10u8 {
        frame(w, 100);
        near(tail(w).0, [0.1 * f32::from(i), 0.0, 0.0]);
    }
}

/// A creature created on a deck stands by its tail until its first move, which takes it from there.
#[test]
fn a_creature_created_on_a_deck_walks_from_its_place_there() {
    let mut app = harbour();
    let w = app.world_mut();
    const GUARD: u64 = MOB + 1;
    let mut ev = create(GUARD, EntityKind::Unit, [0.0; 3], None);
    if let SessionEvent::ObjectCreate { transport, .. } = &mut ev {
        *transport = Some(benilla_protocol::TransportPose {
            guid: BOAT,
            pos: benilla_protocol::wire::Vector3d {
                x: 3.0,
                y: 1.0,
                z: 0.0,
            },
            orientation: 0.4,
            seat: -1,
            time: Default::default(),
        });
    }
    send(w, vec![ev]);
    w.flush();
    frame(w, 0);
    frame(w, 100);
    let mut ev = walk(Some(BOAT), [1.0, 1.0, 0.0], [-7.0, 1.0, 0.0], 10_000);
    if let SessionEvent::MonsterMove { guid, .. } = &mut ev {
        *guid = GUARD;
    }
    send(w, vec![ev]);
    frame(w, 100);
    let r = w.get::<TransportRider>(entity(w, GUARD)).expect("aboard");
    near(r.local_pos, [2.9, 1.0, 0.0]);
}
