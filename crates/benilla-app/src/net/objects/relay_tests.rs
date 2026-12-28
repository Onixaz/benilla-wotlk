//! The relayed `MSG_MOVE_*` values against the object layer: a speed or height relay naming the
//! active mover, the observed collision height and swim-to-fly bit, and the flight spline sync.

use crate::creature_anim::move_flags::{self, MoveFlags};
use benilla_protocol::{RelayVerb, SessionEvent, SpeedKind};
use bevy::prelude::*;

use crate::entities::CollisionHeight;
use crate::net::{
    ActiveMover, GuidIndex, MonsterMoveCue, MoveEventCue, RemoteMotion, SelfGuid, SelfMoveMessage,
    SwimFlyTransition,
};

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
        crate::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
            walk: 2.5,
            run: 7.0,
            run_back: 4.5,
            ..Default::default()
        }),
    ));
    crate::net::handlers::dispatch(world, vec![relay(MOB, RelayVerb::Pose)]);
    for (flags, want) in [
        (crate::creature_anim::move_flags::FORWARD, 7.0),
        (crate::creature_anim::move_flags::BACKWARD, 4.5),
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
