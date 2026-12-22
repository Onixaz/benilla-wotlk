//! The base re-picks on the move events alone (`0x73ed10`), for every kind of body.

use super::*;
use crate::creature_anim::select::{Mode, Special};
use crate::net::{ActiveMover, MoveEventCue, RemoteMotion, SelfPlayer};

/// How a body gets its movement view.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Body {
    /// Our own, which we drive.
    Own,
    /// A possessed unit we drive.
    Possessed,
    /// The mount under a body we drive.
    Mount,
    /// Another player's, moved by its relayed packets.
    Watched,
}

const BODIES: [Body; 4] = [Body::Own, Body::Possessed, Body::Mount, Body::Watched];

/// An app whose units raise no event of their own, the unit that moves and the body that animates.
fn body(kind: Body) -> (App, Entity, Entity) {
    let mut app = app();
    app.insert_resource(Mover(false));
    let anim = jumper(&mut app);
    let world = app.world_mut();
    let host = match kind {
        Body::Own => {
            world.entity_mut(anim).insert((SelfPlayer, ActiveMover));
            anim
        }
        Body::Possessed => {
            world.entity_mut(anim).insert(ActiveMover);
            anim
        }
        Body::Mount => {
            let host = world
                .spawn((
                    SelfPlayer,
                    ActiveMover,
                    MovementState::default(),
                    Transform::default(),
                ))
                .id();
            world
                .entity_mut(anim)
                .remove::<MovementState>()
                .insert(crate::entities::mount::MountBody { host });
            host
        }
        Body::Watched => {
            world
                .entity_mut(anim)
                .remove::<MovementState>()
                .insert(RemoteMotion::for_test(0.0, 0.0));
            anim
        }
    };
    app.update();
    (app, host, anim)
}

/// Writes the mover's word and achieved speed, no event raised.
fn moves(app: &mut App, host: Entity, flags: MoveFlags, speed: f32) {
    let mut e = app.world_mut().entity_mut(host);
    if let Some(mut m) = e.get_mut::<MovementState>() {
        m.flags = flags;
        m.speed = speed;
    }
    if let Some(mut r) = e.get_mut::<RemoteMotion>() {
        r.flags = flags;
        r.speed = speed;
    }
}

fn raise(app: &mut App, host: Entity) {
    app.world_mut()
        .entity_mut(host)
        .insert(MoveEventCue::next());
}

fn mode(app: &App, unit: Entity) -> Mode {
    app.world().entity(unit).get::<AnimDriver>().unwrap().mode
}

/// Puts the special attack one-shot (57) on the whole body.
fn swing(app: &mut App, unit: Entity) {
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 57,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
}

/// The words a change of which 12340 has no event behind; a turn is the poll's own
/// ([`a_chased_turn_re_picks_when_it_appears_and_not_when_it_ends`]).
fn silent_bits() -> impl Iterator<Item = MoveFlags> {
    (0..32)
        .map(|bit| MoveFlags::from_bits(1 << bit))
        .filter(|f| !f.intersects(move_flags::LEFT | move_flags::RIGHT))
}

/// No flag's change and no achieved speed re-picks by itself: the opcode a move runs decides
/// (`0x73ed10`), the active mover's speed packet returning first (`0x740731`).
#[test]
fn no_flag_or_speed_change_re_picks_without_its_event() {
    for kind in BODIES {
        for bit in silent_bits() {
            let (mut app, host, anim) = body(kind);
            for flags in [bit, MoveFlags::empty()] {
                moves(&mut app, host, flags, 7.0);
                app.update();
                app.update();
                assert_eq!(gait_of(&app, anim), Some(0), "{kind:?} {flags:?}");
            }
        }
    }
}

/// Every event re-picks in the frame it comes, for every body (`0x73ac30`).
#[test]
fn a_move_event_re_picks_every_body_in_its_frame() {
    for kind in BODIES {
        let (mut app, host, anim) = body(kind);
        moves(&mut app, host, move_flags::FORWARD, 7.0);
        raise(&mut app, host);
        app.update();
        assert_eq!(gait_of(&app, anim), Some(5), "{kind:?} starts");
        moves(&mut app, host, MoveFlags::empty(), 0.0);
        raise(&mut app, host);
        app.update();
        assert_eq!(gait_of(&app, anim), Some(0), "{kind:?} stops");
    }
}

/// The landing run (187) sets no hold bit and yet nothing but an event cuts it: an achieved speed's
/// drop, a fall's flicker and each other silent word leave it.
#[test]
fn a_landing_run_is_cut_by_an_event_alone() {
    let land = |app: &mut App, host: Entity| {
        for (flags, vz, landed) in [
            (move_flags::FALLING | move_flags::FORWARD, 7.96, false),
            (move_flags::FORWARD, 0.0, true),
        ] {
            moves(app, host, flags, 7.0);
            let mut e = app.world_mut().entity_mut(host);
            if let Some(mut m) = e.get_mut::<MovementState>() {
                (m.vertical_speed, m.landed) = (vz, landed);
            }
            if let Some(mut r) = e.get_mut::<RemoteMotion>() {
                r.vertical_velocity = vz;
            }
            app.update();
        }
    };
    for kind in BODIES {
        for (flags, speed) in [
            (move_flags::FORWARD, 0.0),
            (move_flags::FORWARD | move_flags::FALLING, 7.0),
            (move_flags::FORWARD | move_flags::SPLINE_ELEVATION, 7.0),
            (move_flags::FORWARD | move_flags::ON_TRANSPORT, 7.0),
            (move_flags::FORWARD | move_flags::CAN_FLY, 7.0),
            (move_flags::FORWARD | move_flags::WATERWALKING, 7.0),
            (move_flags::FORWARD | move_flags::FALLING_SLOW, 7.0),
            (move_flags::FORWARD | move_flags::HOVER, 7.0),
        ] {
            let (mut app, host, anim) = body(kind);
            land(&mut app, host);
            assert!(
                matches!(mode(&app, anim), Mode::Land { id: 187, .. }),
                "{kind:?}: {:?}",
                mode(&app, anim)
            );
            moves(&mut app, host, flags, speed);
            app.update();
            assert!(
                matches!(mode(&app, anim), Mode::Land { id: 187, .. }),
                "{kind:?} {flags:?} at {speed} is no event"
            );
            raise(&mut app, host);
            app.update();
            assert_eq!(mode(&app, anim), Mode::Gait, "{kind:?}: the event cuts it");
        }
    }
}

/// A full-body one-shot over a standing body: the walk toggle passes no `0xc0100f` bit
/// (`0x73ee01`) and leaves it, an event re-picks over it, and mid-air the chooser picks none.
#[test]
fn a_standing_walk_toggle_does_not_cut_a_full_body_one_shot() {
    for kind in BODIES {
        let (mut app, host, anim) = body(kind);
        swing(&mut app, anim);
        assert_eq!(
            mode(&app, anim),
            Mode::Swing {
                id: 57,
                under: None
            }
        );
        for flags in [move_flags::WALKING, MoveFlags::empty(), move_flags::CAN_FLY] {
            moves(&mut app, host, flags, 0.0);
            app.update();
            assert_eq!(
                mode(&app, anim),
                Mode::Swing {
                    id: 57,
                    under: None
                },
                "{kind:?} {flags:?}"
            );
        }
        raise(&mut app, host);
        app.update();
        assert_eq!(mode(&app, anim), Mode::Gait, "{kind:?}: the event cuts it");
    }
}

/// A seat's exit anim is one base play (`0x74b9c0`): a silent word leaves it, an event ends it.
#[test]
fn a_seat_exits_anim_ends_on_a_move_event_alone() {
    let (mut app, host, anim) = body(Body::Own);
    app.world_mut()
        .entity_mut(anim)
        .insert(crate::vehicle::SeatPose {
            end: Some(39),
            ..Default::default()
        });
    app.update();
    app.world_mut()
        .entity_mut(anim)
        .remove::<crate::vehicle::SeatPose>();
    app.update();
    let end = |app: &App| {
        app.world()
            .entity(anim)
            .get::<AnimDriver>()
            .unwrap()
            .seat_end
    };
    assert_eq!(end(&app), Some(39));
    moves(&mut app, host, move_flags::WALKING, 0.0);
    app.update();
    assert_eq!(end(&app), Some(39), "a standing walk toggle is no event");
    raise(&mut app, host);
    app.update();
    assert_eq!(end(&app), None, "the event supersedes it");
}

/// The cleared interact's re-pick keeps the state emote passed over until the next event.
#[test]
fn the_interact_hold_ends_on_a_move_event_alone() {
    let (mut app, host, anim) = body(Body::Watched);
    let hold = |app: &App| {
        app.world()
            .entity(anim)
            .get::<AnimDriver>()
            .unwrap()
            .interact_hold
    };
    app.world_mut()
        .entity_mut(anim)
        .get_mut::<AnimDriver>()
        .unwrap()
        .interact_hold = true;
    moves(&mut app, host, move_flags::WALKING, 0.0);
    app.update();
    assert!(hold(&app), "a silent word keeps it");
    raise(&mut app, host);
    app.update();
    assert!(!hold(&app), "the event ends it");
}

/// The per-frame turn poll (`0x73e2e0`-`0x73e3d1`): a chased turn no packet announces shuffles in
/// the frame it appears; its end is no event, so the shuffle runs to its own.
#[test]
fn a_chased_turn_re_picks_when_it_appears_and_not_when_it_ends() {
    for kind in BODIES {
        let (mut app, host, anim) = body(kind);
        app.world_mut()
            .entity_mut(anim)
            .get_mut::<ModelAnimations>()
            .unwrap()
            .clips
            .push(clip(11, 12, true));
        moves(&mut app, host, move_flags::LEFT, 0.0);
        app.update();
        assert_eq!(gait_of(&app, anim), Some(11), "{kind:?} turns");
        moves(&mut app, host, MoveFlags::empty(), 0.0);
        app.update();
        assert_eq!(gait_of(&app, anim), Some(11), "{kind:?} settles");
    }
}

/// The poll is refused under a stand state (`0x73e323`), and by an emote on the torso (`0x71d940`).
#[test]
fn a_chased_turn_is_refused_in_a_pose_and_under_an_emote() {
    use super::super::super::move_event::{polled_turn, refuses_turn};
    for behavior in [2, 32, 33, 53, 54, 60, 74, 107, 46, 109, 49, 110, 113, 195] {
        assert!(refuses_turn(behavior), "{behavior}");
    }
    for behavior in [0, 5, 11, 12, 16, 75, 79, 187] {
        assert!(!refuses_turn(behavior), "{behavior}");
    }
    for bit in (0..32).map(|b| 1u32 << b) {
        let turning = MoveFlags::from_bits(bit) | move_flags::LEFT;
        assert_eq!(polled_turn(turning).is_empty(), bit & 0x2e0_100f != 0);
    }
    let (mut app, host, anim) = body(Body::Own);
    app.world_mut()
        .entity_mut(host)
        .get_mut::<MovementState>()
        .unwrap()
        .stand_state = 1;
    app.update();
    let posed = mode(&app, anim);
    assert!(matches!(
        posed,
        Mode::Entering(Special::Pose(1)) | Mode::Looping(Special::Pose(1))
    ));
    moves(&mut app, host, move_flags::LEFT, 0.0);
    app.update();
    let drv = app.world().entity(anim).get::<AnimDriver>().unwrap();
    assert_eq!(drv.moves.count, 0, "no event while seated");
}

/// A stop with no event behind it (`0x6e9a43`) leaves the gait at its base-speed rate (`0x7388ee`)
/// to run to its end, never stilled.
#[test]
fn a_stop_with_no_event_leaves_the_gait_running() {
    let (mut app, host, anim) = body(Body::Own);
    {
        let mut e = app.world_mut().entity_mut(anim);
        let mut model = e.get_mut::<ModelAnimations>().unwrap();
        model.clips[1].move_speed = 7.0;
    }
    moves(&mut app, host, move_flags::FORWARD, 7.0);
    raise(&mut app, host);
    app.update();
    moves(&mut app, host, MoveFlags::empty(), 0.0);
    app.update();
    assert_eq!(gait_of(&app, anim), Some(5));
    let speed = app
        .world()
        .entity(anim)
        .get::<AnimationPlayer>()
        .unwrap()
        .animation(AnimationNodeIndex::new(2))
        .expect("the run plays on")
        .speed();
    assert_eq!(speed, 1.0);
}

/// Writes a mover's word, its achieved speed and its base speed, and raises its event.
fn paces(app: &mut App, host: Entity, flags: MoveFlags, speed: f32, base: f32) {
    moves(app, host, flags, speed);
    let mut e = app.world_mut().entity_mut(host);
    if let Some(mut m) = e.get_mut::<MovementState>() {
        m.base_speed = Some(base);
    }
    if let Some(mut r) = e.get_mut::<RemoteMotion>() {
        r.base_speed = Some(base);
    }
}

/// A runner a slope stops keeps its Run at its run speed's rate (`0x717150`, `0x7388ee`), whatever
/// event re-picks it.
#[test]
fn a_blocked_runner_keeps_running() {
    for kind in BODIES {
        let (mut app, host, anim) = body(kind);
        app.world_mut()
            .entity_mut(anim)
            .get_mut::<ModelAnimations>()
            .unwrap()
            .clips[1]
            .move_speed = 3.5;
        for speed in [7.0, 0.0] {
            paces(&mut app, host, move_flags::FORWARD, speed, 7.0);
            raise(&mut app, host);
            app.update();
            assert_eq!(gait_of(&app, anim), Some(5), "{kind:?} at {speed}");
            let run = app.world().entity(anim).get::<AnimationPlayer>().unwrap();
            let run = run.animation(AnimationNodeIndex::new(2)).expect("runs");
            assert_eq!(run.speed(), 2.0, "{kind:?} at {speed}");
        }
    }
}

/// A landing at a walking pace (`0x716fa0`: twice the walk speed is not below the base speed)
/// re-picks the gait, and a faster one plays JumpLandRun (`0x73d39f`-`0x73d3c1`).
#[test]
fn a_runner_slowed_to_a_walking_pace_lands_without_a_landing_run() {
    for kind in BODIES {
        for (base, landing) in [(5.0, false), (3.5, false), (5.1, true), (7.0, true)] {
            let (mut app, host, anim) = body(kind);
            let speeds = crate::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
                walk: 2.5,
                ..Default::default()
            });
            app.world_mut().entity_mut(host).insert(speeds);
            for (flags, vz, landed) in [
                (move_flags::FALLING | move_flags::FORWARD, 7.96, false),
                (move_flags::FORWARD, 0.0, true),
            ] {
                // The achieved speed says the other thing.
                paces(&mut app, host, flags, if landing { 0.0 } else { 9.0 }, base);
                let mut e = app.world_mut().entity_mut(host);
                if let Some(mut m) = e.get_mut::<MovementState>() {
                    (m.vertical_speed, m.landed) = (vz, landed);
                }
                if let Some(mut r) = e.get_mut::<RemoteMotion>() {
                    r.vertical_velocity = vz;
                }
                app.update();
            }
            let lands = matches!(mode(&app, anim), Mode::Land { id: 187, .. });
            assert_eq!(lands, landing, "{kind:?} at {base}: {:?}", mode(&app, anim));
            if !landing {
                app.update();
                assert_eq!(gait_of(&app, anim), Some(4), "{kind:?} at {base}");
            }
        }
    }
}

/// A watched unit on a path picks its gait by the path's length over its time (`0x9875b9`).
#[test]
fn a_unit_on_a_path_picks_by_the_paths_speed() {
    for (length, gait) in [(5.0, 4), (5.2, 5), (11.5, 143)] {
        let mut app = app();
        app.insert_resource(Mover(false));
        let unit = jumper(&mut app);
        app.world_mut()
            .entity_mut(unit)
            .remove::<MovementState>()
            .get_mut::<ModelAnimations>()
            .unwrap()
            .clips
            .push(clip(143, 12, true));
        app.world_mut().entity_mut(unit).insert(crate::net::Spline {
            points: vec![[0.0; 3], [length * 100.0, 0.0, 0.0]],
            start: std::time::Instant::now(),
            duration: std::time::Duration::from_secs(100),
            id: 1,
            grounded: true,
            deck: None,
            arc: None,
            facing_fixed: false,
            fall_from: None,
            catmull_rom: false,
            end_facing: benilla_protocol::MonsterMoveFacing::None,
            cycle: None,
        });
        app.update();
        assert_eq!(gait_of(&app, unit), Some(gait), "{length} yd/s");
    }
}
