//! The relayed `MSG_MOVE_*` values against the object layer: a speed or height relay naming the
//! active mover, the observed collision height and swim-to-fly bit, and the flight spline sync.

use crate::creature_anim::move_flags::MoveFlags;
use benilla_protocol::{RelayVerb, SessionEvent};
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
            relay(ME, RelayVerb::Value),
            relay(EYE, RelayVerb::Value),
            relay(MOB, RelayVerb::Value),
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

/// A relayed move stamps the re-pick cue at receipt (`0x740d30` -> `0x741096`), so an identical
/// heartbeat still counts as an event; an unknown guid and a value relay stamp nothing.
#[test]
fn an_applied_relayed_move_stamps_the_repick_cue() {
    let (mut app, _, mob) = world();
    let world = app.world_mut();
    crate::net::handlers::dispatch(world, vec![relay(MOB, RelayVerb::Heartbeat)]);
    let first = world
        .get::<MoveEventCue>(mob)
        .expect("the seed move stamps a cue at receipt")
        .0;
    crate::net::handlers::dispatch(world, vec![relay(MOB, RelayVerb::Heartbeat)]);
    let second = world
        .get::<MoveEventCue>(mob)
        .expect("the cue stays on the unit")
        .0;
    assert_ne!(first, second, "a repeat heartbeat is a fresh event");
    crate::net::handlers::dispatch(world, vec![relay(MOB, RelayVerb::Value)]);
    assert_eq!(
        world.get::<MoveEventCue>(mob).unwrap().0,
        second,
        "a value relay is the speed family's, not a move event"
    );
    crate::net::handlers::dispatch(world, vec![relay(MOB + 1, RelayVerb::Heartbeat)]);
    assert_eq!(
        world.get::<MoveEventCue>(mob).unwrap().0,
        second,
        "an unknown guid stamps nothing"
    );
}

/// Speed packets stamp the re-pick cue: `0x7406a0` re-picks at `0x7409e8` for another unit of
/// any speed kind and value, while the active mover only takes the value
/// (`0x7406da`-`0x740731`); `0x740a60` re-picks at `0x740b73` for every unit.
#[test]
fn speed_packets_stamp_the_repick_cue() {
    let (mut app, eye, mob) = world();
    let speed = |guid: u64, from_spline: bool| SessionEvent::SpeedChanged {
        guid,
        kind: benilla_protocol::messages::SpeedKind::Swim,
        speed: 4.7,
        from_spline,
    };
    let world = app.world_mut();
    crate::net::handlers::dispatch(world, vec![speed(MOB, false)]);
    let first = world
        .get::<MoveEventCue>(mob)
        .expect("the swim speed packet stamps a cue")
        .0;
    crate::net::handlers::dispatch(world, vec![speed(MOB, false)]);
    let second = world.get::<MoveEventCue>(mob).unwrap().0;
    assert_ne!(first, second, "the same speed value is still an event");

    crate::net::handlers::dispatch(world, vec![speed(EYE, false)]);
    assert!(
        world.get::<MoveEventCue>(eye).is_none(),
        "the active mover's move speed packet does not re-pick"
    );
    crate::net::handlers::dispatch(world, vec![speed(EYE, true)]);
    assert!(
        world.get::<MoveEventCue>(eye).is_some(),
        "a spline speed packet re-picks the active mover too"
    );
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

/// A collision height relay rides `0x7406a0`: a non-active unit re-picks at `0x7409e8`.
#[test]
fn a_collision_height_relay_stamps_the_repick_cue() {
    let (mut app, eye, mob) = world();
    let world = app.world_mut();
    crate::net::handlers::dispatch(
        world,
        vec![SessionEvent::CollisionHeightChanged {
            guid: MOB,
            height: 3.5,
        }],
    );
    assert!(world.get::<MoveEventCue>(mob).is_some());
    crate::net::handlers::dispatch(
        world,
        vec![SessionEvent::CollisionHeightChanged {
            guid: EYE,
            height: 3.5,
        }],
    );
    assert!(
        world.get::<MoveEventCue>(eye).is_none(),
        "the active mover only takes the height"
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
