//! The relayed `MSG_MOVE_*` values against the object layer: a speed or height relay naming the
//! active mover, the observed collision height and swim-to-fly bit, and the flight spline sync.

use crate::units::creature_anim::move_flags::{self, MoveFlags};
use benilla_protocol::{RelayVerb, SessionEvent, SpeedKind};
use bevy::prelude::*;

use crate::net::{MonsterMoveCue, MoveEventCue, RemoteMotion, SwimFlyTransition};
use crate::units::entities::CollisionHeight;
use benilla_session::net::{ActiveMover, GuidIndex, SelfGuid, SelfMoveMessage};

const ME: u64 = 0x0000_0000_0000_0007;
const EYE: u64 = 0xF130_006F_5F29_221A;
const MOB: u64 = 0xF130_0000_1234_0001;

fn relay(guid: u64, verb: RelayVerb) -> SessionEvent {
    SessionEvent::UnitMove {
        guid,
        position: [1.0, 2.0, 3.0],
        orientation: 0.5,
        flags: MoveFlags::empty(),
        pitch: 0.0,
        time: 1_000,
        verb,
        fall_time: 0,
        jump: None,
        transport: None,
        flags2: 0,
        spline_elevation: 0.0,
    }
}

/// Our body, a possessed unit we drive, and a creature we only watch.
fn world() -> (App, Entity, Entity) {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let world = app.world_mut();
    let me = world.spawn_empty().id();
    let eye = world.spawn(ActiveMover).id();
    let mob = world.spawn_empty().id();
    let mut index = world.resource_mut::<GuidIndex>();
    index.0.insert(ME, me);
    index.0.insert(EYE, eye);
    index.0.insert(MOB, mob);
    world.resource_mut::<SelfGuid>().0 = Some(ME);
    (app, eye, mob)
}

fn self_moves(world: &World) -> usize {
    world.resource::<Messages<SelfMoveMessage>>().len()
}

/// `0x7406da`: the active mover takes a speed relay's value alone, so neither our body nor the
/// unit we drive is posed by it; a watched unit is, and a plain relay still poses our body.
#[test]
fn a_value_relay_poses_only_a_unit_we_do_not_drive() {
    let (mut app, eye, mob) = world();
    let world = app.world_mut();
    crate::net::handlers::dispatch(
        world,
        vec![
            relay(ME, RelayVerb::Value(None)),
            relay(EYE, RelayVerb::Value(None)),
            relay(MOB, RelayVerb::Value(None)),
        ],
    );
    assert_eq!(self_moves(world), 0, "our pose stays ours");
    assert!(
        world.get::<RemoteMotion>(eye).is_none(),
        "the driven unit is not posed"
    );
    assert!(
        world.get::<RemoteMotion>(mob).is_some(),
        "a watched unit is"
    );

    crate::net::handlers::dispatch(world, vec![relay(ME, RelayVerb::Pose)]);
    assert_eq!(self_moves(world), 1, "a server-authored pose still lands");
}

/// `0x74099f` and `0x6ef1f5`-`0x6ef20a`: a watched unit keeps the relayed height and the second
/// word's swim-to-fly bit.
#[test]
fn a_watched_unit_keeps_its_relayed_height_and_swim_to_fly_bit() {
    let (mut app, _, mob) = world();
    let world = app.world_mut();
    crate::net::handlers::dispatch(
        world,
        vec![
            relay(MOB, RelayVerb::SwimFlyTransition(true)),
            SessionEvent::CollisionHeightChanged {
                guid: MOB,
                height: 3.5,
            },
        ],
    );
    assert!(world.get::<SwimFlyTransition>(mob).is_some());
    assert_eq!(
        world.get::<CollisionHeight>(mob),
        Some(&CollisionHeight(3.5))
    );

    crate::net::handlers::dispatch(
        world,
        vec![SessionEvent::CollisionHeightChanged {
            guid: MOB,
            height: 2.0,
        }],
    );
    assert_eq!(
        world.get::<CollisionHeight>(mob),
        Some(&CollisionHeight(2.0))
    );
}

/// The stamp of `e`'s last move event, 0 for none.
fn cue(world: &World, e: Entity) -> u64 {
    world.get::<MoveEventCue>(e).map_or(0, |c| c.0)
}

/// A unit's first relayed move is applied at receipt and re-picks there whatever its opcode
/// (`0x741096`, `0x7409e8`); a move behind it only queues, and stamps nothing until it is taken; an
/// unknown guid stamps nothing.
#[test]
fn a_relayed_move_stamps_when_applied_and_not_when_queued() {
    for verb in [
        RelayVerb::Heartbeat,
        RelayVerb::Pose,
        RelayVerb::Status,
        RelayVerb::Value(None),
        RelayVerb::Value(Some(SpeedKind::Run)),
    ] {
        let (mut app, _, mob) = world();
        let world = app.world_mut();
        crate::net::handlers::dispatch(world, vec![relay(MOB, verb)]);
        let first = cue(world, mob);
        assert_ne!(first, 0, "{verb:?} seeds and re-picks");
        for queued in [verb, RelayVerb::Pose, RelayVerb::Heartbeat] {
            crate::net::handlers::dispatch(world, vec![relay(MOB, queued)]);
            assert_eq!(cue(world, mob), first, "{queued:?} waits for its fire time");
        }
        let motion = world.get::<RemoteMotion>(mob).expect("seeded");
        assert_eq!(motion.pending.len(), 3, "all three queued");
        crate::net::handlers::dispatch(world, vec![relay(MOB + 1, verb)]);
        assert_eq!(cue(world, mob), first, "an unknown guid");
    }
}

/// The movement update takes a queued move and stamps it as its event says (`0x6ef860` ->
/// `0x73ed10`): a stop at its fire, a heartbeat not at all, and either one due at once.
#[test]
fn a_queued_move_stamps_at_its_fire_as_its_event_says() {
    use crate::net::motion::{move_remote_units, PendingMove, RelayMove};
    use bevy::ecs::system::RunSystemOnce;
    use bevy::time::Real;
    let taken = |verb: RelayVerb, fire_ms: f64, at_ms: u64| {
        let (mut app, _, mob) = world();
        let world = app.world_mut();
        world.entity_mut(mob).insert(Transform::default());
        crate::net::handlers::dispatch(world, vec![relay(MOB, RelayVerb::Pose)]);
        let start = world.resource::<Time<Real>>().elapsed_secs_f64() * 1000.0;
        world
            .get_mut::<RemoteMotion>(mob)
            .unwrap()
            .pending
            .push_back(PendingMove {
                fire_ms: start + fire_ms,
                mv: RelayMove {
                    wire_ms: 0,
                    position: [1.0, 2.0, 3.0],
                    orientation: 0.5,
                    flags: MoveFlags::empty(),
                    pitch: 0.0,
                    fall_time: 0,
                    jump: None,
                    transport: None,
                    verb,
                    speed: None,
                    flags2: 0,
                    spline_elevation: 0.0,
                },
                armed: false,
            });
        let first = cue(world, mob);
        world
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(at_ms));
        world.run_system_once(move_remote_units).unwrap();
        cue(world, mob) != first
    };
    assert!(!taken(RelayVerb::Pose, 200.0, 100), "a stop still waits");
    assert!(taken(RelayVerb::Pose, 50.0, 100), "a stop at its fire");
    assert!(
        !taken(RelayVerb::Heartbeat, 50.0, 100),
        "a queued heartbeat"
    );
    assert!(!taken(RelayVerb::Status, 50.0, 100), "a queued facing");
    assert!(taken(RelayVerb::Heartbeat, -5.0, 100), "a due heartbeat");
}

/// A flush of the queue (`0x6ed7e0`) tells each verb's own event (`0x6ed70a`), a pose none
/// (`0x6ed15a`), then the halt's stops (`0x6ed871`).
#[test]
fn a_flushed_queue_stamps_its_events_and_its_halt() {
    use move_flags::{FORWARD, STRAFE_LEFT};
    for (flags, verb, stamps) in [
        (FORWARD, RelayVerb::Pose, false),
        (FORWARD, RelayVerb::RunMode, false),
        (FORWARD, RelayVerb::Teleport, true),
        (FORWARD, RelayVerb::Value(Some(SpeedKind::Run)), true),
        (STRAFE_LEFT, RelayVerb::Pose, true),
    ] {
        let (mut app, _, mob) = world();
        let world = app.world_mut();
        for verb in [RelayVerb::Pose, verb] {
            let mut ev = relay(MOB, verb);
            if let SessionEvent::UnitMove { flags: f, .. } = &mut ev {
                *f = flags;
            }
            crate::net::handlers::dispatch(world, vec![ev]);
        }
        let before = cue(world, mob);
        crate::net::flush_relay(world, mob, false);
        assert_eq!(cue(world, mob) != before, stamps, "{verb:?} {flags:?}");
    }
}

/// The update mirrors the speed a watched unit's flags move it at (`0x987570`) beside its current
/// one.
#[test]
fn the_update_mirrors_a_watched_units_base_speed() {
    use crate::net::motion::{move_remote_units, RemoteBody};
    use bevy::ecs::system::RunSystemOnce;
    let (mut app, _, mob) = world();
    let world = app.world_mut();
    world.entity_mut(mob).insert((
        Transform::default(),
        benilla_session::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
            walk: 2.5,
            run: 7.0,
            run_back: 4.5,
            ..Default::default()
        }),
    ));
    crate::net::handlers::dispatch(world, vec![relay(MOB, RelayVerb::Pose)]);
    for (flags, want) in [
        (crate::units::creature_anim::move_flags::FORWARD, 7.0),
        (crate::units::creature_anim::move_flags::BACKWARD, 4.5),
        (MoveFlags::empty(), 0.0),
    ] {
        world.get_mut::<RemoteBody>(mob).unwrap().block.flags = flags.bits();
        world.run_system_once(move_remote_units).unwrap();
        let motion = world.get::<RemoteMotion>(mob).unwrap();
        assert_eq!(motion.base_speed, Some(want), "{flags:?}");
    }
}

/// A move speed's packet stamps nothing on the active mover (`0x7406da`-`0x740731`), and a watched
/// unit's only as its relay is applied; a spline speed's stamps any unit at receipt (`0x740b73`).
#[test]
fn a_spline_speed_stamps_any_unit_and_a_move_speed_does_not() {
    let (mut app, eye, mob) = world();
    let speed = |guid: u64, from_spline: bool| SessionEvent::SpeedChanged {
        guid,
        kind: SpeedKind::Swim,
        speed: 4.7,
        from_spline,
    };
    let world = app.world_mut();
    crate::net::handlers::dispatch(world, vec![speed(MOB, false), speed(EYE, false)]);
    assert_eq!((cue(world, mob), cue(world, eye)), (0, 0));
    let mut last = (0, 0);
    for _ in 0..2 {
        crate::net::handlers::dispatch(world, vec![speed(MOB, true), speed(EYE, true)]);
        let now = (cue(world, mob), cue(world, eye));
        assert!(now.0 != last.0 && now.1 != last.1, "each is a fresh event");
        last = now;
    }
}

/// Our own body while another unit is the mover (`0x7406da`-`0x7406ef` compare with the mover's
/// guid) re-picks on its speed and height relays (`0x7409e8`), its pose unwritten; as the mover,
/// embodied or not yet, it does not.
#[test]
fn our_bodys_value_relay_stamps_only_under_another_mover() {
    for verb in [
        RelayVerb::Value(None),
        RelayVerb::Value(Some(SpeedKind::Run)),
    ] {
        let (mut app, eye, _) = world();
        let world = app.world_mut();
        let me = world.resource::<GuidIndex>().0[&ME];
        crate::net::handlers::dispatch(world, vec![relay(ME, verb), relay(EYE, verb)]);
        let away = cue(world, me);
        assert_ne!(away, 0, "{verb:?} on our undriven body");
        assert_eq!(cue(world, eye), 0, "{verb:?} on the mover");
        assert_eq!(self_moves(world), 0, "no pose");
        world.entity_mut(eye).remove::<ActiveMover>();
        crate::net::handlers::dispatch(world, vec![relay(ME, verb)]);
        assert_eq!(cue(world, me), away, "ours before anything is embodied");
        world.entity_mut(me).insert(ActiveMover);
        crate::net::handlers::dispatch(world, vec![relay(ME, verb)]);
        assert_eq!(cue(world, me), away, "ours embodied");
    }
}

/// The spline effect family stamps the re-pick cue (`0x740ba0` -> `0x740cc5`) on a known unit.
#[test]
fn spline_effect_packets_stamp_the_repick_cue() {
    let (mut app, _, mob) = world();
    let world = app.world_mut();
    let effect = |guid: u64, apply: bool| SessionEvent::SplineMoveMode {
        guid,
        mode: benilla_protocol::messages::SplineMode::Root,
        apply,
    };
    crate::net::handlers::dispatch(world, vec![effect(MOB, true)]);
    let first = world
        .get::<MoveEventCue>(mob)
        .expect("the spline effect stamps a cue")
        .0;
    crate::net::handlers::dispatch(world, vec![effect(MOB, false)]);
    let second = world.get::<MoveEventCue>(mob).unwrap().0;
    assert_ne!(first, second, "each effect packet is a fresh event");
    crate::net::handlers::dispatch(world, vec![effect(MOB + 1, true)]);
    assert_eq!(
        world.get::<MoveEventCue>(mob).unwrap().0,
        second,
        "an unknown guid stamps nothing"
    );
}

/// `SMSG_MONSTER_MOVE`'s handler stamps the re-pick cue (`0x73c8e0` -> `0x73d28c`) for every
/// applied path or stop, and nothing for an unknown guid.
#[test]
fn a_monster_move_stamps_the_repick_cue_and_an_unknown_guid_does_not() {
    let (mut app, _, mob) = world();
    let world = app.world_mut();
    let move_event = |guid: u64, stop: bool, id: u32| {
        let start = [1.0, 2.0, 3.0];
        let end = [4.0, 5.0, 6.0];
        SessionEvent::MonsterMove {
            guid,
            transport: None,
            seat: -1,
            exit_voluntary: false,
            start,
            spline_id: id,
            path: if stop { Vec::new() } else { vec![start, end] },
            facing: benilla_protocol::MonsterMoveFacing::None,
            stop,
            duration_ms: if stop { 0 } else { 1000 },
            flying: false,
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            animation: None,
            cycle: None,
            spline_flags: 0,
            waypoints: if stop { Vec::new() } else { vec![end] },
        }
    };
    crate::net::handlers::dispatch(world, vec![move_event(MOB, false, 1)]);
    let first = world
        .get::<MonsterMoveCue>(mob)
        .expect("a path stamps the cue")
        .0;
    crate::net::handlers::dispatch(world, vec![move_event(MOB, true, 2)]);
    let second = world
        .get::<MonsterMoveCue>(mob)
        .expect("a stop stamps the cue")
        .0;
    assert_ne!(first, second, "each applied move is a fresh event");
    let before = world.query::<&MonsterMoveCue>().iter(world).count();
    crate::net::handlers::dispatch(world, vec![move_event(0xF130_0000_0000_9999, true, 3)]);
    let after = world.query::<&MonsterMoveCue>().iter(world).count();
    assert_eq!(after, before, "an unknown guid stamps nothing");
    assert_eq!(world.get::<MonsterMoveCue>(mob).unwrap().0, second);
}

/// A backward monster move (`0x98c770`) marks a unit's walk, and its body's flags, on the
/// ground and on a transport.
#[test]
fn a_backward_monster_move_runs_the_unit_backward() {
    use benilla_movement::flags::BACKWARD;
    use benilla_movement::spline::BACKWARD_PATH;
    const SHIP: u64 = 0xF150_0000_0000_0005;
    for transport in [None, Some(SHIP)] {
        let (mut app, _, mob) = world();
        let world = app.world_mut();
        let ship = world
            .spawn((
                Transform::default(),
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_TYPE,
                    0x08,
                )])),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(SHIP, ship);
        world.entity_mut(mob).insert(Transform::default());
        let (start, end) = ([0.0; 3], [10.0, 0.0, 0.0]);
        crate::net::handlers::dispatch(
            world,
            vec![SessionEvent::MonsterMove {
                guid: MOB,
                transport,
                seat: -1,
                exit_voluntary: false,
                start,
                spline_id: 1,
                path: vec![start, end],
                facing: benilla_protocol::MonsterMoveFacing::None,
                stop: false,
                duration_ms: 4000,
                flying: false,
                run_mode: true,
                arc: None,
                facing_fixed: false,
                falling: false,
                animation: None,
                cycle: None,
                spline_flags: BACKWARD_PATH,
                waypoints: vec![end],
            }],
        );
        world.flush();
        let walk = world.get::<crate::net::Spline>(mob).expect("a walk");
        assert!(walk.backward, "{transport:?}");
        let body = world.get::<crate::net::UnitBody>(mob);
        assert_eq!(body.is_some(), transport.is_none());
        if let Some(body) = body {
            assert_ne!(body.block.flags & BACKWARD, 0);
        }
    }
}

/// A unit on a parabola a status drops lands on the status's word (`0x6ed9db`), one a movement block
/// drops on none (`0x6f15fe`), and one a root takes off its path ahead of the packet's own re-pick
/// (`0x740bed`, then `0x740cc5`); any other path is dropped with no landing.
#[test]
fn a_dropped_parabola_lands() {
    use crate::net::UnitBody;
    use benilla_movement::spline::{Path, PARABOLIC};
    use move_flags::{FORWARD, ROOT};
    let run = |flags: MoveFlags| {
        let mut ev = relay(MOB, RelayVerb::Pose);
        if let SessionEvent::UnitMove { flags: f, .. } = &mut ev {
            *f = flags;
        }
        ev
    };
    let block = SessionEvent::ObjectMove {
        guid: MOB,
        position: [1.0, 2.0, 3.0],
        orientation: 0.5,
        mover: benilla_protocol::MoverState {
            flags: MoveFlags::empty(),
            flags2: 0,
            pitch: 0.0,
        },
        speeds: Default::default(),
        transport: None,
        spline: None,
    };
    let root = SessionEvent::SplineMoveMode {
        guid: MOB,
        mode: benilla_protocol::messages::SplineMode::Root,
        apply: true,
    };
    let none = MoveFlags::empty();
    for (ev, event, word) in [
        (run(FORWARD), true, Some(FORWARD)),
        (run(FORWARD | move_flags::SPLINE_ENABLED), true, None),
        (block, false, Some(none)),
        (root, true, Some(ROOT)),
    ] {
        for flags in [PARABOLIC, 0] {
            let (mut app, _, mob) = world();
            let world = app.world_mut();
            let mut path = Path {
                flags,
                duration_ms: 1000,
                duration_mod: 1.0,
                ..Default::default()
            };
            let mut body = UnitBody {
                listed: true,
                ..Default::default()
            };
            body.block.flags = FORWARD.bits();
            path.sync(&mut body.block);
            path.elapsed_ms = 500;
            body.path = Some(path);
            world.entity_mut(mob).insert((Transform::default(), body));
            crate::net::handlers::dispatch(world, vec![ev.clone()]);
            let found = world.get::<MoveEventCue>(mob).unwrap();
            let what = format!("{ev:?} {flags:#x}");
            assert_eq!(found.0 != 0, event, "{what}");
            let landed = found.1.landed.map(|l| (l.loud, l.flags));
            let want = word.filter(|_| flags != 0).map(|w| (true, w));
            assert_eq!(landed, want, "{what}");
            assert_eq!(found.1.past_landing, event, "{what}");
        }
    }
}

/// The frame's update tells the unit the landing its path's end ran, as it lets the walk go.
#[test]
fn a_watched_paths_end_reaches_the_unit_with_its_walks() {
    use crate::net::motion::{body_monster_move, move_spline_units};
    use crate::net::{Spline, UnitBody};
    use benilla_movement::spline::PARABOLIC;
    use bevy::{camera::visibility::SetViewVisibility, time::Real};
    let (mut app, _, mob) = world();
    let world = app.world_mut();
    // A map with no tile answers every ask.
    let map = benilla_world::terrain_stream::FacetMap::new(false, |_, _| false);
    let speeds = benilla_protocol::MoveSpeeds {
        walk: 2.5,
        run: 7.0,
        ..Default::default()
    };
    let mut body = UnitBody::created([0.0; 3], 0.0, 0, 0, 0.0, &speeds, None, 0);
    body_monster_move(
        &mut body,
        [0.0; 3],
        1,
        false,
        PARABOLIC,
        150,
        &[[1.0, 0.0, 0.0]],
        benilla_protocol::MonsterMoveFacing::None,
        Some((16.0, 0)),
        None,
        (world.resource::<Time<Real>>().elapsed_secs_f64() * 1000.0) as u32,
        |_| None,
        &mut map.source(),
    );
    world.insert_resource(map);
    let walk = Spline {
        points: vec![[0.0; 3], [1.0, 0.0, 0.0]],
        start: std::time::Instant::now(),
        duration: std::time::Duration::from_millis(150),
        id: 1,
        grounded: true,
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    world
        .entity_mut(mob)
        .insert((Transform::default(), body, walk));
    // Only a drawn unit's move runs the steps that finish a path (`0x6e9e6f`).
    let part = world
        .spawn((
            benilla_world::model_render::ModelPart {
                kind: benilla_world::model_render::ModelKind::Creature,
                blend: benilla_formats::ModelBlend::Opaque,
            },
            ViewVisibility::default(),
            ChildOf(mob),
        ))
        .id();
    world.get_mut::<ViewVisibility>(part).unwrap().set_visible();
    let run = world.register_system(move_spline_units);
    let mut ran = 0;
    loop {
        world.run_system(run).unwrap();
        let landed = world.get::<MoveEventCue>(mob).unwrap().1.landed;
        let over = world.get::<Spline>(mob).is_none();
        assert_eq!(landed.map(|l| l.loud), over.then_some(true), "run {ran}");
        if over {
            break;
        }
        ran += 1;
        assert!(ran < 10, "ends");
        world
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(100));
    }
    assert!(ran > 1, "flew a while");
}

/// Another player's guid.
const PLAYER: u64 = 0x0000_0000_0000_0042;

/// Another player, its feet at `at`, 2 yd tall, a player's `UNIT_FIELD_FLAGS` and its room
/// outdoors, seeded by a relayed move with `flags`, over a 20 yd square of still water at
/// `level` round the origin in a map that answers every ask; and the player's entity.
fn relayed_player(at: [f32; 3], flags: MoveFlags, level: f32) -> (App, Entity) {
    let (mut app, _, _) = world();
    let world = app.world_mut();
    world.insert_resource(benilla_world::terrain_stream::FacetMap::new(
        false,
        |_, _| false,
    ));
    benilla_world::world_point::lay_liquid_for_tests(
        world,
        benilla_formats::LiquidKind::Still,
        level,
    );
    let e = world
        .spawn((
            Transform::default(),
            benilla_world::wmo_portal::UnitWmoRoom::default(),
            unit_flags(0x8),
            CollisionHeight(2.0),
        ))
        .id();
    world.resource_mut::<GuidIndex>().0.insert(PLAYER, e);
    let mut seed = relay(PLAYER, RelayVerb::Pose);
    if let SessionEvent::UnitMove {
        position, flags: f, ..
    } = &mut seed
    {
        (*position, *f) = (at, flags);
    }
    crate::net::handlers::dispatch(world, vec![seed]);
    world.flush();
    (app, e)
}

fn unit_flags(flags: u32) -> benilla_session::net::ObjectStore {
    benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_UNIT_FLAGS,
        flags,
    )]))
}

/// A relayed status at `at` with `flags`, due now, so the next frame takes it at once.
fn status_now(world: &mut World, e: Entity, at: [f32; 3], flags: MoveFlags) {
    use crate::net::motion::{PendingMove, RelayMove};
    use bevy::time::Real;
    let now = world.resource::<Time<Real>>().elapsed_secs_f64() * 1000.0;
    world
        .get_mut::<RemoteMotion>(e)
        .expect("seeded")
        .pending
        .push_back(PendingMove {
            fire_ms: now,
            mv: RelayMove {
                wire_ms: 0,
                position: at,
                orientation: 0.0,
                flags,
                pitch: 0.0,
                fall_time: 0,
                jump: None,
                transport: None,
                verb: RelayVerb::Pose,
                speed: None,
                flags2: 0,
                spline_elevation: 0.0,
            },
            armed: false,
        });
}

/// One frame of the movement update, `ms` after the last; the body's flags after it.
fn relayed_frame(world: &mut World, e: Entity, ms: u64) -> u32 {
    use bevy::time::Real;
    world
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_millis(ms));
    world
        .run_system_cached(crate::net::motion::move_remote_units)
        .expect("runs");
    world
        .get::<crate::net::motion::RemoteBody>(e)
        .expect("seeded")
        .block
        .flags
}

/// The reference decides another player's swim as it decides any unit's (`0x73ab20`): when a
/// status taken at once leaves it still (`0x6eb9a6`), and after each frame's update while it is on
/// the movers list (`0x6f0bba`), which a still body with nothing queued leaves (`0x6f0b78`). A
/// still swimmer 3 yd under water keeps swimming; barred from swimming by its `UNIT_FIELD_FLAGS`
/// (`0x4000`) while still, it is not decided again until its next status, which stops it in the
/// water and starts its fall (`0x6eb020`).
#[test]
fn a_still_relayed_swimmer_is_decided_again_only_when_its_status_arrives() {
    use benilla_movement::flags::{FALLING, SWIMMING};
    let at = [0.0, 0.0, 3.0];
    let (mut app, e) = relayed_player(at, move_flags::SWIMMING, 6.0);
    let world = app.world_mut();
    assert_ne!(relayed_frame(world, e, 0) & SWIMMING, 0, "deep: it swims");
    world.entity_mut(e).insert(unit_flags(0x8 | 0x4000));
    for _ in 0..3 {
        let flags = relayed_frame(world, e, 50);
        assert_ne!(flags & SWIMMING, 0, "still and off the list: not decided");
    }
    // A granted swim is the same word in the reference, which the stop clears too.
    world
        .entity_mut(e)
        .insert(crate::net::UnitMoveModes(move_flags::SWIMMING));
    status_now(world, e, at, move_flags::SWIMMING);
    let flags = relayed_frame(world, e, 50);
    assert_eq!(
        flags & SWIMMING,
        0,
        "its status decides it: it may not swim"
    );
    assert_ne!(flags & FALLING, 0, "and falls");
    let shown = world.get::<RemoteMotion>(e).unwrap().flags;
    assert!(
        !shown.intersects(move_flags::SWIMMING),
        "the animation reads it"
    );
    let granted = world.get::<crate::net::UnitMoveModes>(e).unwrap().0;
    assert!(!granted.intersects(move_flags::SWIMMING), "nor granted");
}

/// A player's first relayed move is due past the last update, so the queue takes it
/// (`0x6eb8da`-`0x6eb8e2`), which lists the body (`0x6ec950`), and the frame that takes it
/// decides it (`0x6f0bba`): a still swimmer relayed 1 yd under water, under its stay line, stops.
#[test]
fn a_relayed_players_first_move_is_decided_in_the_frame_that_takes_it() {
    use benilla_movement::flags::SWIMMING;
    let (mut app, e) = relayed_player([0.0, 0.0, 3.0], move_flags::SWIMMING, 4.0);
    let world = app.world_mut();
    assert_eq!(
        relayed_frame(world, e, 0) & SWIMMING,
        0,
        "shallow: it stops"
    );
}

/// A relayed walker is decided in each frame its update moves it (`0x6f0bba`): standing dry
/// beside a lake it stays so, and walking in 3 yd deep it swims in that frame, past the line at
/// three quarters of its height (`0x730dbf`).
#[test]
fn a_relayed_walker_is_decided_in_the_frame_it_walks_into_deep_water() {
    use benilla_movement::flags::SWIMMING;
    let (mut app, e) = relayed_player([15.0, 0.0, 3.0], MoveFlags::empty(), 6.0);
    let world = app.world_mut();
    assert_eq!(relayed_frame(world, e, 0) & SWIMMING, 0, "dry");
    status_now(world, e, [0.0, 0.0, 3.0], move_flags::FORWARD);
    let flags = relayed_frame(world, e, 50);
    assert_ne!(flags & SWIMMING, 0, "deep: it swims as it walks");
}

/// A relayed player's swim decisions hand their dry branch to the splash (`0x730ded`), with the
/// depth at its block, 0 over no liquid (`0x730d42`), the frame that starts its swim included;
/// one that finds it swimming hands nothing on (`0x730db9`).
#[test]
fn a_relayed_players_dry_decisions_are_handed_to_the_splash() {
    use crate::player::{Decided, DryDecisions};
    use benilla_movement::flags::SWIMMING;
    let (mut app, e) = relayed_player([15.0, 0.0, 3.0], MoveFlags::empty(), 6.0);
    let world = app.world_mut();
    world.init_resource::<DryDecisions>();
    let took = |world: &mut World| std::mem::take(&mut world.resource_mut::<DryDecisions>().0);
    assert_eq!(relayed_frame(world, e, 0) & SWIMMING, 0, "dry");
    let dry = took(world);
    assert!(!dry.is_empty(), "its first move is decided");
    assert!(dry
        .iter()
        .all(|d| d.unit == Decided::Unit(e) && !d.create && d.depth == 0.0));
    status_now(world, e, [0.0, 0.0, 3.0], move_flags::FORWARD);
    assert_ne!(relayed_frame(world, e, 50) & SWIMMING, 0, "it swims");
    let dry = took(world);
    assert!(
        dry.last().is_some_and(|d| d.depth > 2.5),
        "the start's own: {dry:?}"
    );
    relayed_frame(world, e, 50);
    assert!(took(world).is_empty(), "swimming");
}

/// A relayed swimmer aboard a transport may not swim (`0x730d75`): its still status there stops
/// it, deep under water or not.
#[test]
fn a_relayed_swimmer_aboard_a_transport_stops_on_its_status() {
    use benilla_movement::flags::SWIMMING;
    let at = [0.0, 0.0, 3.0];
    let (mut app, e) = relayed_player(at, move_flags::SWIMMING, 6.0);
    let world = app.world_mut();
    assert_ne!(relayed_frame(world, e, 0) & SWIMMING, 0, "deep: it swims");
    let deck = world.spawn_empty().id();
    world
        .resource_mut::<GuidIndex>()
        .0
        .insert(0xF150_0000_0000_0099, deck);
    status_now(
        world,
        e,
        at,
        move_flags::SWIMMING | move_flags::ON_TRANSPORT,
    );
    world
        .get_mut::<RemoteMotion>(e)
        .unwrap()
        .pending
        .back_mut()
        .unwrap()
        .mv
        .transport = Some(benilla_protocol::TransportPose {
        guid: 0xF150_0000_0000_0099,
        pos: benilla_protocol::wire::Vector3d {
            x: 1.0,
            y: 0.0,
            z: 0.0,
        },
        orientation: 0.0,
        seat: -1,
        time: Default::default(),
    });
    let flags = relayed_frame(world, e, 50);
    assert_eq!(flags & SWIMMING, 0, "aboard, it stops");
}

/// A walked body's decision that the world cannot answer yet stays owed when the update takes the
/// body off the list (`0x6f0b78`): 12340 decided it there (`0x6f0bba`), so it is made once the
/// ground loads, with no move or status between.
#[test]
fn a_walked_decision_the_world_could_not_answer_is_made_once_it_can() {
    use benilla_movement::flags::SWIMMING;
    use benilla_world::terrain_stream::FacetMap;
    let (mut app, e) = relayed_player([0.0, 0.0, 3.0], move_flags::SWIMMING, 4.0);
    let world = app.world_mut();
    world.insert_resource(FacetMap::new(false, |_, _| true));
    assert_ne!(
        relayed_frame(world, e, 0) & SWIMMING,
        0,
        "the ground is loading"
    );
    world.insert_resource(FacetMap::new(false, |_, _| false));
    assert_eq!(
        relayed_frame(world, e, 50) & SWIMMING,
        0,
        "off the list, still decided: it stops"
    );
}

/// Another player created at `at` with `flags`, `h` yd tall, its room outdoors and a player's
/// `UNIT_FIELD_FLAGS`, over a 20 yd square of still water at `level`; its entity. No relayed move
/// has reached it.
fn created_player(at: [f32; 3], flags: MoveFlags, level: f32, h: f32) -> (App, Entity) {
    let (mut app, _, _) = world();
    let world = app.world_mut();
    world.insert_resource(benilla_world::terrain_stream::FacetMap::new(
        false,
        |_, _| false,
    ));
    benilla_world::world_point::lay_liquid_for_tests(
        world,
        benilla_formats::LiquidKind::Still,
        level,
    );
    let create = create_of(PLAYER, benilla_protocol::EntityKind::Player, at, flags);
    crate::net::handlers::dispatch(world, vec![create]);
    world.flush();
    let e = world.resource::<GuidIndex>().0[&PLAYER];
    world.entity_mut(e).insert((
        benilla_world::wmo_portal::UnitWmoRoom::default(),
        CollisionHeight(h),
    ));
    (app, e)
}

/// A create of `guid` as a `kind` at `at`, its movement block's word `flags`, with speeds and the
/// `UNIT_FIELD_FLAGS` of a unit that may swim.
fn create_of(
    guid: u64,
    kind: benilla_protocol::EntityKind,
    at: [f32; 3],
    flags: MoveFlags,
) -> SessionEvent {
    let object_type = match kind {
        benilla_protocol::EntityKind::Player => benilla_protocol::messages::ObjectType::Player,
        _ => benilla_protocol::messages::ObjectType::Unit,
    };
    SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: None,
        position: at,
        orientation: 0.0,
        scale: 1.0,
        speeds: Some(benilla_protocol::MoveSpeeds {
            walk: 2.5,
            run: 7.0,
            ..Default::default()
        }),
        mover: Some(benilla_protocol::MoverState {
            flags,
            pitch: 0.0,
            flags2: 0,
        }),
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: false,
        fields: benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_FLAGS,
            0x8,
        )])
        .into_created(object_type),
    }
}

/// A create whose block is left still owes the decision the unit's constructor makes on it
/// (`0x73fb44` -> `0x6eb9a6`, when `0x6eb98f` finds no `0xc010ff` bit), a creature's as a player's;
/// swimming counts as still. One created moving owes the create's decision alone.
#[test]
fn a_still_create_owes_its_constructor_decision() {
    use crate::net::motion::body::SwimOwed;
    use benilla_protocol::EntityKind::{Player, Unit};
    const NEW: u64 = 0xF130_0000_4321_0001;
    for (kind, guid, flags, want) in [
        (
            Unit,
            NEW,
            MoveFlags::empty(),
            SwimOwed::Create { still: true },
        ),
        (
            Unit,
            NEW,
            move_flags::SWIMMING,
            SwimOwed::Create { still: true },
        ),
        (
            Unit,
            NEW,
            move_flags::FORWARD,
            SwimOwed::Create { still: false },
        ),
        (
            Unit,
            NEW,
            move_flags::FALLING,
            SwimOwed::Create { still: false },
        ),
        (
            Player,
            PLAYER,
            move_flags::SWIMMING,
            SwimOwed::CreatePlayer { still: true },
        ),
        (
            Player,
            PLAYER,
            move_flags::FORWARD,
            SwimOwed::CreatePlayer { still: false },
        ),
    ] {
        let (mut app, _, _) = world();
        let world = app.world_mut();
        crate::net::handlers::dispatch(world, vec![create_of(guid, kind, [0.0, 0.0, 3.0], flags)]);
        world.flush();
        let e = world.resource::<GuidIndex>().0[&guid];
        let owed = world
            .get::<crate::net::UnitBody>(e)
            .expect("a create with a block gives a body")
            .swim_owed;
        assert_eq!(owed, want, "{kind:?} {flags:?}");
    }
}

/// The swim mark's pass; the player's block flags after it.
fn marked(world: &mut World, e: Entity) -> u32 {
    world
        .run_system_cached(crate::net::motion::mark_swimming_creatures)
        .expect("runs");
    world
        .get::<crate::net::UnitBody>(e)
        .expect("a create or block gives another player a body")
        .block
        .flags
}

/// 12340 decides another player as it is created, before any relayed move: its movement's
/// decision in the unit's constructor (`0x73fb44` -> `0x73c260` -> `0x6f1520` -> `0x6eb9a6`) when
/// the block it took is still, then its init's (`0x6e8397`) on its own height, which the unit's
/// init took first (`0x6e82ac` -> `0x73febf`). The constructor's reads no liquid, as the unit's map
/// entity is made after it (`0x743760`; `0x77f1e8`), so it stops a still swimmer (`0x730e8f`) and
/// the init's may start it again. An 8 yd swimmer 2.5 yd under water is stopped by the first and
/// not started by the second; a 1 yd one 0.74 yd under, over its own stay line but under its start
/// line, likewise; 1 yd under, the second starts it again; moving, it skips the first and swims on.
#[test]
fn another_player_is_decided_as_it_is_created() {
    use benilla_movement::flags::{FALLING, SWIMMING};
    let (mut app, e) = created_player([0.0, 0.0, 3.5], move_flags::SWIMMING, 6.0, 8.0);
    let flags = marked(app.world_mut(), e);
    assert_eq!(
        flags & (SWIMMING | FALLING),
        FALLING,
        "tall: stopped, and its own line starts nothing"
    );
    let (mut app, e) = created_player([0.0, 0.0, 3.26], move_flags::SWIMMING, 4.0, 1.0);
    let flags = marked(app.world_mut(), e);
    assert_eq!(
        flags & SWIMMING,
        0,
        "small and still: the constructor's stops it"
    );
    let (mut app, e) = created_player([0.0, 0.0, 3.0], move_flags::SWIMMING, 4.0, 1.0);
    let flags = marked(app.world_mut(), e);
    assert_eq!(
        flags & (SWIMMING | FALLING),
        SWIMMING,
        "small, still and deep: the init's starts it again"
    );
    let moving = move_flags::SWIMMING | move_flags::FORWARD;
    let (mut app, e) = created_player([0.0, 0.0, 3.26], moving, 4.0, 1.0);
    let flags = marked(app.world_mut(), e);
    assert_ne!(flags & SWIMMING, 0, "moving: its own line keeps it");
}

/// A movement block for another player builds its block anew and decides it if still
/// (`0x4d6e5c` -> `0x73c220` -> `0x6f1520` -> `0x6eb9a6`), on its own height: a relayed player
/// put 1 yd under water swimming by one stops.
#[test]
fn a_movement_block_decides_another_player() {
    use benilla_movement::flags::SWIMMING;
    let (mut app, e) = relayed_player([0.0, 0.0, 3.0], move_flags::SWIMMING, 4.0);
    let world = app.world_mut();
    crate::net::handlers::dispatch(
        world,
        vec![SessionEvent::ObjectMove {
            guid: PLAYER,
            position: [0.0, 0.0, 3.0],
            orientation: 0.0,
            mover: benilla_protocol::MoverState {
                flags: move_flags::SWIMMING,
                pitch: 0.0,
                flags2: 0,
            },
            speeds: benilla_protocol::MoveSpeeds::default(),
            transport: None,
            spline: None,
        }],
    );
    world.flush();
    assert!(
        world.get::<RemoteMotion>(e).is_none(),
        "the block takes it over"
    );
    world.entity_mut(e).insert(benilla_session::net::NetEntity {
        kind: benilla_protocol::EntityKind::Player,
        display_id: None,
        scale: 1.0,
    });
    assert_eq!(marked(world, e) & SWIMMING, 0, "shallow: it stops");
}

/// The movement pick reads the unit's own word on a path or not (`0x717057`): another player
/// created running is moved by its body before any relayed move, so it shows the run, at its own
/// speed; created still, it shows no move.
#[test]
fn a_player_created_running_shows_the_run() {
    let shown = |flags| {
        let (app, e) = created_player([15.0, 0.0, 3.0], flags, 0.0, 2.0);
        let body = app.world().get::<crate::net::UnitBody>(e).expect("a body");
        assert!(app.world().get::<RemoteMotion>(e).is_none(), "not relayed");
        crate::units::creature_anim::select::unify(
            None,
            None,
            None,
            crate::net::path_gait(body),
            false,
            app.world().get(e),
        )
    };
    let run = shown(move_flags::FORWARD);
    assert_eq!(run.flags & move_flags::DIRECTIONS, move_flags::FORWARD);
    assert_eq!(run.speed, 7.0);
    let side = shown(move_flags::STRAFE_LEFT);
    assert_eq!(side.flags & move_flags::DIRECTIONS, move_flags::STRAFE_LEFT);
    let still = shown(MoveFlags::empty());
    assert!(!still.flags.intersects(move_flags::DIRECTIONS));
    assert_eq!(still.speed, 0.0);
}

/// A falling path ends a kept flight and nothing else (`0x98c865` -> `0x98c240`), on a creature as
/// on a relayed player, so the unit it lands no longer idles in the swim slot; any other path
/// keeps the word.
#[test]
fn a_falling_path_ends_a_kept_flight_and_a_normal_path_keeps_it() {
    use crate::net::UnitMoveModes;
    use crate::units::creature_anim::select::{idle_fallback, unify, HOVER};
    use move_flags::{CAN_FLY, DISABLE_GRAVITY, FLYING, FORWARD, WATERWALKING};
    let path = |falling: bool| {
        let (start, end) = ([0.0, 0.0, 20.0], [0.0; 3]);
        SessionEvent::MonsterMove {
            guid: MOB,
            transport: None,
            seat: -1,
            exit_voluntary: false,
            start,
            spline_id: 1,
            path: vec![start, end],
            facing: benilla_protocol::MonsterMoveFacing::None,
            stop: false,
            duration_ms: 2000,
            flying: false,
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling,
            animation: None,
            cycle: None,
            spline_flags: if falling {
                benilla_movement::spline::FALLS
            } else {
                0
            },
            waypoints: vec![end],
        }
    };
    // What the unit idles in once the path is over.
    let idle = |word: &UnitMoveModes| {
        idle_fallback(&unify(None, None, None, None, false, Some(word))).to_vec()
    };
    for relayed in [false, true] {
        for (others, lands_in) in [
            (CAN_FLY | WATERWALKING, 0),
            (CAN_FLY | DISABLE_GRAVITY, HOVER),
        ] {
            for falling in [true, false] {
                let (mut app, _, mob) = world();
                let world = app.world_mut();
                world.entity_mut(mob).insert(Transform::default());
                if relayed {
                    let mut pose = relay(MOB, RelayVerb::Pose);
                    if let SessionEvent::UnitMove { flags, .. } = &mut pose {
                        *flags = others | FLYING | FORWARD;
                    }
                    crate::net::handlers::dispatch(world, vec![pose]);
                    assert!(world.get::<RemoteMotion>(mob).is_some());
                } else {
                    world.entity_mut(mob).insert(UnitMoveModes(others | FLYING));
                }
                crate::net::handlers::dispatch(world, vec![path(falling)]);
                world.flush();
                assert!(world.get::<RemoteMotion>(mob).is_none());
                let word = world.get::<UnitMoveModes>(mob).expect("a kept word");
                let what = format!("relayed {relayed}, falling {falling}, {others:?}");
                if falling {
                    assert_eq!(word.0, others, "{what}");
                    assert_eq!(idle(word)[0], lands_in, "{what}");
                } else {
                    assert_eq!(word.0, others | FLYING, "{what}");
                    assert_eq!(idle(word), [41, 0], "{what}");
                }
            }
        }
    }
}

/// A unit we watch, seeded by a relay, with speeds of 1 yd/s.
fn watched() -> (App, Entity) {
    let (mut app, _, mob) = world();
    let world = app.world_mut();
    let ones = benilla_protocol::MoveSpeeds {
        walk: 1.0,
        run: 1.0,
        run_back: 1.0,
        swim: 1.0,
        swim_back: 1.0,
        turn_rate: 1.0,
        flight: 1.0,
        flight_back: 1.0,
        pitch_rate: 1.0,
    };
    world
        .entity_mut(mob)
        .insert((Transform::default(), benilla_session::net::UnitSpeeds(ones)));
    crate::net::handlers::dispatch(world, vec![relay(MOB, RelayVerb::Pose)]);
    world.flush();
    (app, mob)
}

/// A `MSG_MOVE_SET_*_SPEED` as the drain gets it: the relay, then its speed; queued to fire
/// `ahead_ms` from now.
fn speed_relay(world: &mut World, e: Entity, kind: SpeedKind, speed: f32, ahead_ms: f64) {
    crate::net::handlers::dispatch(
        world,
        vec![
            relay(MOB, RelayVerb::Value(Some(kind))),
            SessionEvent::SpeedChanged {
                guid: MOB,
                kind,
                speed,
                from_spline: false,
            },
        ],
    );
    let now = world
        .resource::<Time<bevy::time::Real>>()
        .elapsed_secs_f64()
        * 1000.0;
    let mut rm = world.get_mut::<RemoteMotion>(e).expect("seeded");
    rm.pending.back_mut().expect("queued").fire_ms = now + ahead_ms;
}

/// One speed of a unit: its component's, and its body's block's.
fn speeds_of(world: &World, e: Entity, kind: SpeedKind) -> (f32, f32) {
    let s = world
        .get::<benilla_session::net::UnitSpeeds>(e)
        .expect("speeds")
        .0;
    let b = world
        .get::<crate::net::motion::RemoteBody>(e)
        .expect("seeded")
        .block;
    match kind {
        SpeedKind::Walk => (s.walk, b.walk_speed),
        SpeedKind::Run => (s.run, b.run_speed),
        SpeedKind::RunBack => (s.run_back, b.run_back_speed),
        SpeedKind::Swim => (s.swim, b.swim_speed),
        SpeedKind::SwimBack => (s.swim_back, b.swim_back_speed),
        SpeedKind::Flight => (s.flight, b.flight_speed),
        SpeedKind::FlightBack => (s.flight_back, b.flight_back_speed),
        SpeedKind::TurnRate => (s.turn_rate, b.turn_rate),
        SpeedKind::PitchRate => (s.pitch_rate, b.pitch_rate),
    }
}

const EVERY_SPEED: [SpeedKind; 9] = [
    SpeedKind::Walk,
    SpeedKind::Run,
    SpeedKind::RunBack,
    SpeedKind::Swim,
    SpeedKind::SwimBack,
    SpeedKind::Flight,
    SpeedKind::FlightBack,
    SpeedKind::TurnRate,
    SpeedKind::PitchRate,
];

/// A watched unit's speed ahead of the clock waits with its relay and is written when the queue
/// runs it (`0x6eda3a`, `0x6f00b8`), all nine alike; a due one at the next update.
#[test]
fn a_watched_units_speed_is_written_when_its_relay_is_taken() {
    for kind in EVERY_SPEED {
        let (mut app, mob) = watched();
        let world = app.world_mut();
        relayed_frame(world, mob, 0);
        speed_relay(world, mob, kind, 9.0, 50.0);
        assert_eq!(speeds_of(world, mob, kind).0, 1.0, "{kind:?} at receipt");
        relayed_frame(world, mob, 10);
        assert_eq!(speeds_of(world, mob, kind), (1.0, 1.0), "{kind:?} ahead");
        relayed_frame(world, mob, 60);
        assert_eq!(speeds_of(world, mob, kind), (9.0, 9.0), "{kind:?} fired");
        relayed_frame(world, mob, 10);
        assert_eq!(speeds_of(world, mob, kind), (9.0, 9.0), "{kind:?} stays");
        speed_relay(world, mob, kind, 5.0, 0.0);
        relayed_frame(world, mob, 10);
        assert_eq!(speeds_of(world, mob, kind), (5.0, 5.0), "{kind:?} due");
    }
}

/// A flush writes each queued speed in turn (`0x6ed1c0` and siblings), so none is lost.
#[test]
fn a_flush_writes_the_queued_speeds_in_order() {
    for kind in EVERY_SPEED {
        let (mut app, mob) = watched();
        let world = app.world_mut();
        speed_relay(world, mob, kind, 9.0, 500.0);
        speed_relay(world, mob, SpeedKind::Walk, 3.0, 600.0);
        speed_relay(world, mob, kind, 5.0, 700.0);
        assert_eq!(speeds_of(world, mob, kind).0, 1.0, "{kind:?} queued");
        crate::net::flush_relay(world, mob, false);
        assert_eq!(speeds_of(world, mob, kind), (5.0, 5.0), "{kind:?}");
    }
}

/// A spline speed is written at its packet (`0x740a60`), with a relay queued or not.
#[test]
fn a_spline_speed_is_written_at_its_packet() {
    let (mut app, mob) = watched();
    let world = app.world_mut();
    crate::net::handlers::dispatch(
        world,
        vec![relay(MOB, RelayVerb::Value(Some(SpeedKind::Run)))],
    );
    crate::net::handlers::dispatch(
        world,
        vec![SessionEvent::SpeedChanged {
            guid: MOB,
            kind: SpeedKind::Run,
            speed: 9.0,
            from_spline: true,
        }],
    );
    assert_eq!(speeds_of(world, mob, SpeedKind::Run).0, 9.0);
}

/// `SMSG_SPLINE_MOVE_*` for [`MOB`], as the drain gets it.
fn spline(mode: benilla_protocol::messages::SplineMode, apply: bool) -> SessionEvent {
    SessionEvent::SplineMoveMode {
        guid: MOB,
        mode,
        apply,
    }
}

/// A watched player running forward off a jump, `flags` beside it, a frame under way.
fn jumping(flags: MoveFlags) -> (App, Entity) {
    let (mut app, mob) = watched();
    let world = app.world_mut();
    world.insert_resource(benilla_world::terrain_stream::FacetMap::new(
        false,
        |_, _| false,
    ));
    let mut jump = relay(MOB, RelayVerb::Jump);
    if let SessionEvent::UnitMove {
        position,
        flags: f,
        jump: j,
        ..
    } = &mut jump
    {
        *position = [0.0, 0.0, 100.0];
        *f = flags | move_flags::FALLING | move_flags::FORWARD;
        *j = Some(benilla_protocol::JumpInfo {
            zspeed: -7.955,
            cos_angle: 1.0,
            sin_angle: 0.0,
            xy_speed: 7.0,
        });
    }
    // Seeded afresh, on the jump.
    world
        .entity_mut(mob)
        .remove::<(RemoteMotion, crate::net::motion::RemoteBody)>();
    crate::net::handlers::dispatch(world, vec![jump]);
    world.flush();
    relayed_frame(world, mob, 0);
    relayed_frame(world, mob, 100);
    (app, mob)
}

fn pos(world: &World, e: Entity) -> [f32; 3] {
    world.get::<RemoteMotion>(e).expect("seeded").wow_pos
}

/// The unit's one word as the animation reads it: its relay state's and its kept word.
fn word(world: &World, e: Entity) -> MoveFlags {
    let kept = world.get::<crate::net::UnitMoveModes>(e);
    world.get::<RemoteMotion>(e).expect("seeded").flags | kept.map_or(MoveFlags::empty(), |m| m.0)
}

/// `0x740ba0`: the flush halts a body with no path (`0x740bb4` -> `0x6ed871`), so a root lands on
/// no fall: it stops a jump where it is, and the unroot (`0x6eba20`) drops the player from there.
#[test]
fn a_root_in_a_watched_players_jump_holds_them_where_they_are() {
    use benilla_protocol::messages::SplineMode;
    let (mut app, mob) = jumping(MoveFlags::empty());
    let world = app.world_mut();
    let at = pos(world, mob);
    assert!(at[2] > 100.0 && at[0] > 0.0, "jumping: {at:?}");

    crate::net::handlers::dispatch(world, vec![spline(SplineMode::Root, true)]);
    for _ in 0..3 {
        relayed_frame(world, mob, 100);
        assert_eq!(pos(world, mob), at, "held");
        let w = word(world, mob);
        assert_eq!(
            w & (move_flags::ROOT | move_flags::FALLING | move_flags::FORWARD),
            move_flags::ROOT
        );
        assert!(!w.intersects(move_flags::PENDING_ROOT));
    }

    crate::net::handlers::dispatch(world, vec![spline(SplineMode::Root, false)]);
    relayed_frame(world, mob, 200);
    let w = word(world, mob);
    assert!(!w.intersects(move_flags::ROOT) && w.intersects(move_flags::FALLING));
    let fell = pos(world, mob);
    assert!(
        fell[2] < at[2] && fell[0] == at[0],
        "falls from there: {fell:?}"
    );
}

/// `0x6ebc20`: gravity going off leaves the jumper where it is, and its coming on again starts a
/// fall from there (`0x98b710`).
#[test]
fn gravity_off_in_a_watched_players_fall_stops_it() {
    use benilla_protocol::messages::SplineMode;
    let (mut app, mob) = jumping(MoveFlags::empty());
    let world = app.world_mut();
    let at = pos(world, mob);
    crate::net::handlers::dispatch(world, vec![spline(SplineMode::DisableGravity, true)]);
    for _ in 0..3 {
        relayed_frame(world, mob, 100);
        assert_eq!(pos(world, mob), at);
        let w = word(world, mob);
        assert!(w.intersects(move_flags::DISABLE_GRAVITY));
        assert!(!w.intersects(move_flags::FALLING));
    }
    crate::net::handlers::dispatch(world, vec![spline(SplineMode::DisableGravity, false)]);
    relayed_frame(world, mob, 200);
    assert!(!word(world, mob).intersects(move_flags::DISABLE_GRAVITY));
    assert!(pos(world, mob)[2] < at[2], "falls again");
}

/// `0x6ebe50`: a flight start ends the fall of a unit that may fly (`0x989890`), and the stop
/// (`0x98c240`) starts one.
#[test]
fn a_flight_starts_and_stops_on_a_watched_players_block() {
    use benilla_protocol::messages::SplineMode;
    let (mut app, mob) = jumping(MoveFlags::empty());
    let world = app.world_mut();
    crate::net::handlers::dispatch(world, vec![spline(SplineMode::Flying, true)]);
    assert!(
        !word(world, mob).intersects(move_flags::FLYING),
        "no CAN_FLY, no flight"
    );

    let (mut app, mob) = jumping(move_flags::CAN_FLY);
    let world = app.world_mut();
    let at = pos(world, mob);
    crate::net::handlers::dispatch(world, vec![spline(SplineMode::Flying, true)]);
    for _ in 0..3 {
        relayed_frame(world, mob, 100);
        assert_eq!(pos(world, mob), at, "hovers, its moves halted");
        let w = word(world, mob);
        assert_eq!(
            w & (move_flags::FLYING | move_flags::FALLING),
            move_flags::FLYING
        );
    }
    crate::net::handlers::dispatch(world, vec![spline(SplineMode::Flying, false)]);
    relayed_frame(world, mob, 200);
    let w = word(world, mob);
    assert!(!w.intersects(move_flags::FLYING) && w.intersects(move_flags::CAN_FLY));
    assert!(pos(world, mob)[2] < at[2], "falls");
}

/// `0x740bb4`: the queued relays run ahead of the mode.
#[test]
fn a_queued_relay_runs_ahead_of_a_spline_mode() {
    use benilla_protocol::messages::SplineMode;
    let (mut app, mob) = watched();
    let world = app.world_mut();
    relayed_frame(world, mob, 0);
    status_now(world, mob, [5.0, 6.0, 7.0], move_flags::FORWARD);
    let mut rm = world.get_mut::<RemoteMotion>(mob).unwrap();
    rm.pending.back_mut().unwrap().fire_ms += 5_000.0;
    crate::net::handlers::dispatch(world, vec![spline(SplineMode::Root, true)]);
    assert!(world.get::<RemoteMotion>(mob).unwrap().pending.is_empty());
    assert_eq!(pos(world, mob), [5.0, 6.0, 7.0]);
    let w = word(world, mob);
    assert_eq!(
        w & (move_flags::ROOT | move_flags::FORWARD),
        move_flags::ROOT
    );
}

/// The word is one: the player's next relayed status replaces what a spline mode set, and no
/// kept copy brings it back.
#[test]
fn the_next_relayed_status_replaces_what_a_spline_mode_set() {
    use benilla_protocol::messages::SplineMode;
    for (mode, bit) in [
        (SplineMode::Root, move_flags::ROOT),
        (SplineMode::Hover, move_flags::HOVER),
        (SplineMode::WaterWalk, move_flags::WATERWALKING),
        (SplineMode::FeatherFall, move_flags::FALLING_SLOW),
        (SplineMode::WalkMode, move_flags::WALKING),
    ] {
        let (mut app, mob) = watched();
        let world = app.world_mut();
        relayed_frame(world, mob, 0);
        crate::net::handlers::dispatch(world, vec![spline(mode, true)]);
        let block = relayed_frame(world, mob, 10);
        assert!(block & bit.bits() != 0, "{mode:?} on the block");
        assert!(word(world, mob).intersects(bit), "{mode:?}");
        status_now(world, mob, [1.0, 2.0, 3.0], MoveFlags::empty());
        let block = relayed_frame(world, mob, 10);
        assert_eq!(block & bit.bits(), 0, "{mode:?} gone from the block");
        assert!(!word(world, mob).intersects(bit), "{mode:?} gone");
    }
}

/// A rooted unit takes no path (`0x6eb6a1`), a watched rider by its relay state's word.
#[test]
fn a_spline_rooted_watched_rider_refuses_a_deck_path() {
    use benilla_protocol::messages::SplineMode;
    let (mut app, mob) = watched();
    let world = app.world_mut();
    world
        .entity_mut(mob)
        .insert(crate::game_world::transport::TransportRider {
            transport_guid: EYE + 1,
            local_pos: [0.0; 3],
            local_orientation: 0.0,
            seat: -1,
        });
    crate::net::handlers::dispatch(world, vec![spline(SplineMode::Root, true)]);
    let walk = SessionEvent::MonsterMove {
        guid: MOB,
        transport: Some(EYE + 1),
        seat: -1,
        exit_voluntary: false,
        start: [1.0, 2.0, 3.0],
        spline_id: 1,
        path: vec![[1.0, 2.0, 3.0], [30.0, 2.0, 3.0]],
        facing: benilla_protocol::MonsterMoveFacing::None,
        stop: false,
        duration_ms: 4000,
        flying: false,
        run_mode: true,
        arc: None,
        facing_fixed: false,
        falling: false,
        animation: None,
        cycle: None,
        spline_flags: 0,
        waypoints: Vec::new(),
    };
    crate::net::handlers::dispatch(world, vec![walk]);
    world.flush();
    assert!(world.get::<crate::net::Spline>(mob).is_none());
}

/// A unit the server moves takes the mode on its own block and kept word, as before.
#[test]
fn a_server_moved_unit_takes_the_mode_on_its_body_and_kept_word() {
    use benilla_protocol::messages::SplineMode;
    let (mut app, _, mob) = world();
    let world = app.world_mut();
    world
        .entity_mut(mob)
        .insert((Transform::default(), crate::net::UnitBody::default()));
    crate::net::handlers::dispatch(world, vec![spline(SplineMode::Root, true)]);
    world.flush();
    let body = world.get::<crate::net::UnitBody>(mob).expect("a body");
    assert_ne!(body.block.flags & move_flags::ROOT.bits(), 0);
    let kept = world.get::<crate::net::UnitMoveModes>(mob).expect("kept");
    assert_eq!(kept.0, move_flags::ROOT);
}
