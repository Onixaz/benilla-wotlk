//! The base re-picks on the move events alone (`0x73ed10`), for every kind of body.

use super::*;
use crate::net::{MoveEventCue, RelayMove, RemoteMotion, WatchedBody};
use crate::units::creature_anim::move_event::{Found, Landed, Repicks};
use crate::units::creature_anim::select::{FallStart, Mode, Special};
use crate::units::creature_anim::AirState;
use benilla_protocol::RelayVerb;
use benilla_session::net::{ActiveMover, SelfPlayer};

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
                .insert(crate::units::entities::mount::MountBody { host });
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
        jumps(app, host, move_flags::FORWARD);
        lands(app, host, move_flags::FORWARD, None);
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
/// (`0x73ee01`) and leaves it, and an event re-picks over it.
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
        .insert(crate::units::vehicle::SeatPose {
            end: Some(39),
            ..Default::default()
        });
    app.update();
    app.world_mut()
        .entity_mut(anim)
        .remove::<crate::units::vehicle::SeatPose>();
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
        .get::<AnimPlayer>()
        .unwrap()
        .root()
        .filter(|s| s.current.clip == Some(1))
        .expect("the run plays on")
        .current
        .rate;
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
            let run = app.world().entity(anim).get::<AnimPlayer>().unwrap();
            let run = run
                .root()
                .filter(|s| s.current.clip == Some(1))
                .expect("runs");
            assert_eq!(run.current.rate, 2.0, "{kind:?} at {speed}");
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
            let speeds = benilla_session::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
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
                airs(&mut app, host, vz, (!landed).then(jump), None);
                if landed {
                    let found = found_landing(flags, base, true, false);
                    tells(&mut app, host, found);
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
            backward: false,
        });
        app.update();
        assert_eq!(gait_of(&app, unit), Some(gait), "{length} yd/s");
    }
}

/// Writes the vertical speed, what started the fall under way and what the block says of the air.
fn airs(app: &mut App, host: Entity, vz: f32, fall: Option<FallStart>, air: Option<AirState>) {
    let mut e = app.world_mut().entity_mut(host);
    if let Some(mut m) = e.get_mut::<MovementState>() {
        (m.vertical_speed, m.fall, m.air) = (vz, fall, air);
    }
    if let Some(mut r) = e.get_mut::<RemoteMotion>() {
        (r.vertical_velocity, r.fall, r.air) = (vz, fall, air);
    }
}

/// A new jump event.
fn jump() -> FallStart {
    FallStart::Jump(MoveEventCue::stamp() as u32)
}

/// Tells the body the landing alone, no event with it, as [`MoveEventCue::tell`] does.
fn tells(app: &mut App, host: Entity, landed: Landed) {
    let found = Found {
        landed: Some(landed),
        ..Default::default()
    };
    let event = app.world().get::<MoveEventCue>(host).map_or(0, |c| c.0);
    app.world_mut()
        .entity_mut(host)
        .insert(MoveEventCue(event, found));
}

/// An arc in the air: started with a vertical speed, or far.
const ARC: AirState = AirState {
    falls: true,
    gravity_off: false,
};

/// Launches a jump over `flags`.
fn jumps(app: &mut App, host: Entity, flags: MoveFlags) {
    moves(app, host, move_flags::FALLING | flags, 7.0);
    airs(app, host, 7.96, Some(jump()), Some(ARC));
    app.update();
}

/// Lands loud over `flags`, with the event `found` found in the same frame.
fn lands(app: &mut App, host: Entity, flags: MoveFlags, found: Option<Found>) {
    moves(app, host, flags, 7.0);
    airs(app, host, 0.0, None, Some(AirState::default()));
    let landed = found_landing(flags, 7.0, true, false);
    match found {
        Some(found) => {
            app.world_mut()
                .entity_mut(host)
                .insert(MoveEventCue::finding(Found {
                    landed: Some(landed),
                    ..found
                }));
        }
        None => tells(app, host, landed),
    }
    app.update();
}

/// A landing and an event in one frame: the landing run (187) sets no hold bit, so an event after
/// the landing picks the gait over it (`0x6eb96a`, then `0x741096`) and one before it does not
/// (`0x6f078c`, then `0x6f07f6`); JumpEnd (39) holds its `0x4` (`0x7380c2`) against either.
#[test]
fn an_event_after_the_landing_in_its_frame_drops_the_landing_run_and_not_jump_end() {
    for kind in BODIES {
        for (flags, past_landing, land) in [
            (move_flags::FORWARD, true, None),
            (move_flags::FORWARD, false, Some(187)),
            (MoveFlags::empty(), true, Some(39)),
            (MoveFlags::empty(), false, Some(39)),
        ] {
            let (mut app, host, anim) = body(kind);
            jumps(&mut app, host, flags);
            let found = Found {
                past_landing,
                ..Default::default()
            };
            lands(&mut app, host, flags, Some(found));
            let landed = match mode(&app, anim) {
                Mode::Land { id, .. } => Some(id),
                _ => None,
            };
            assert_eq!(landed, land, "{kind:?} {flags:?} past {past_landing}");
            app.update();
            if land.is_none() {
                assert_eq!(gait_of(&app, anim), Some(5), "{kind:?} runs");
            } else {
                assert!(matches!(mode(&app, anim), Mode::Land { .. }), "{kind:?}");
            }
        }
    }
}

/// The fall stage (`0x7245a5`): in a jump an event over a base that is no airborne anim picks Fall
/// (40) (`0x724266`), as that one-shot's own end does (`0x73ba72`), and over an airborne one none
/// (`0x724250`). The landing then plays its anim over it (`0x73d3c1`).
#[test]
fn a_mid_air_re_pick_over_a_one_shot_picks_fall() {
    for kind in BODIES {
        for ends in [false, true] {
            let (mut app, host, anim) = body(kind);
            jumps(&mut app, host, move_flags::FORWARD);
            raise(&mut app, host);
            app.update();
            assert!(
                matches!(
                    mode(&app, anim),
                    Mode::Entering(Special::Jump) | Mode::Looping(Special::Jump)
                ),
                "{kind:?}: over the jump's own anim none: {:?}",
                mode(&app, anim)
            );
            // A full-body one-shot over the arc.
            app.world_mut()
                .entity_mut(anim)
                .get_mut::<AnimDriver>()
                .unwrap()
                .mode = Mode::Swing {
                id: 57,
                under: Some(Special::Jump),
            };
            play_base(&mut app, anim, 7);
            app.update();
            assert!(
                matches!(mode(&app, anim), Mode::Swing { id: 57, .. }),
                "{kind:?}: it plays on with no event"
            );
            if ends {
                stop_base(&mut app, anim, 7);
            } else {
                raise(&mut app, host);
            }
            app.update();
            app.update();
            assert_eq!(mode(&app, anim), Mode::Looping(Special::Fall), "{kind:?}");
            assert!(plays_node(&app, anim, 5));
            raise(&mut app, host);
            app.update();
            assert_eq!(
                mode(&app, anim),
                Mode::Looping(Special::Fall),
                "{kind:?}: an event over Fall picks none"
            );
            lands(&mut app, host, move_flags::FORWARD, None);
            assert!(
                matches!(mode(&app, anim), Mode::Land { id: 187, .. }),
                "{kind:?}: {:?}",
                mode(&app, anim)
            );
        }
    }
}

/// The base's clip index and how far it has played, then put 0.1 s in.
fn base_at(app: &mut App, unit: Entity) -> (u16, f32) {
    let now = clock_now(app);
    let mut e = app.world_mut().entity_mut(unit);
    let mut player = e.get_mut::<AnimPlayer>().unwrap();
    let root = player.bone_mut(0).expect("a base plays");
    let clip = root.current.clip.expect("a base plays");
    let was = root.current.sample_time_ms(now) as f32 / 1000.0;
    root.current.offset_ms = 100;
    root.current.start_ms = now;
    (clip, was)
}

/// A landing and a new jump in one update: the landing's anim (`0x73d387`) goes under the jump
/// event's JumpStart, played from its start whatever plays (`0x73ed7b`).
#[test]
fn a_landing_and_a_jump_in_one_frame_start_the_jump_again() {
    let swing = Mode::Swing {
        id: 57,
        under: Some(Special::Jump),
    };
    for kind in BODIES {
        for (over, node) in [
            (Mode::Entering(Special::Jump), 2u16),
            (Mode::Looping(Special::Jump), 3u16),
            (swing, 7u16),
        ] {
            let (mut app, host, anim) = body(kind);
            jumps(&mut app, host, move_flags::FORWARD);
            assert_eq!(base_at(&mut app, anim), (2, 0.0), "{kind:?}");
            if node != 2 {
                app.world_mut()
                    .entity_mut(anim)
                    .get_mut::<AnimDriver>()
                    .unwrap()
                    .mode = over;
                play_base(&mut app, anim, node);
                base_at(&mut app, anim);
            }
            app.update();
            let (cur, elapsed) = base_at(&mut app, anim);
            assert_eq!(cur, node, "{kind:?}: plays on");
            assert!(elapsed >= 0.1, "{kind:?}: plays on ({elapsed})");
            tells(
                &mut app,
                host,
                found_landing(move_flags::FORWARD, 7.0, true, false),
            );
            jumps(&mut app, host, move_flags::FORWARD);
            assert_eq!(base_at(&mut app, anim), (2, 0.0), "{kind:?} over {over:?}");
            assert_eq!(mode(&app, anim), Mode::Entering(Special::Jump), "{kind:?}");
            lands(&mut app, host, move_flags::FORWARD, None);
            let landed = matches!(mode(&app, anim), Mode::Land { id: 187, .. });
            assert!(landed, "{kind:?}: {:?}", mode(&app, anim));
        }
    }
}

/// A parabola replaced by another in the air with no landing told (`0x6eb69a`) asks for the jump's
/// start again, which plays on (`0x738000`); one its path's stop landed (`0x6eae9c`) starts anew.
#[test]
fn a_path_replaced_in_the_air_keeps_the_jump_start_unless_it_landed() {
    use benilla_movement::spline::PARABOLIC;
    let leap = |id| crate::net::Spline {
        points: vec![[0.0; 3], [7.0, 0.0, 0.0]],
        start: std::time::Instant::now(),
        duration: std::time::Duration::from_secs(10),
        id,
        grounded: true,
        deck: None,
        arc: Some(benilla_protocol::SplineArc {
            vertical_acceleration: 1.0,
            effect_start_ms: 0,
        }),
        facing_fixed: false,
        fall_from: None,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    for (landed, _at) in [(false, 0.1), (true, 0.0)] {
        let (mut app, _, unit) = body(Body::Watched);
        let mut e = app.world_mut().entity_mut(unit);
        e.remove::<RemoteMotion>().insert(leap(1));
        app.update();
        assert_eq!(base_at(&mut app, unit), (2, 0.0), "the leap");
        let mut e = app.world_mut().entity_mut(unit);
        e.insert(leap(2));
        if landed {
            let mut told = Repicks::default();
            told.path_stopped(PARABOLIC, &Default::default());
            e.insert(told.take().unwrap());
        }
        app.update();
        let (cur, elapsed) = base_at(&mut app, unit);
        assert_eq!(cur, 2, "landed {landed}");
        if landed {
            assert_eq!(elapsed, 0.0, "landed {landed}");
        } else {
            assert!(elapsed >= 0.1, "landed {landed} ({elapsed})");
        }
        assert_eq!(mode(&app, unit), Mode::Entering(Special::Jump));
    }
}

/// A second knockback path in the air takes the base again from a kit's one-shot: its launch plays
/// Fall 40 (`0x6e9735`, `0x73edab`).
#[test]
fn a_second_knockback_path_in_the_air_takes_the_base_again() {
    let (mut app, unit) = knocked(0.1);
    let fall = base_node(&app, unit);
    let mut model = app.world_mut().get_mut::<ModelAnimations>(unit).unwrap();
    model.clips.push(clip(57, 18, false));
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 57,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    for _ in 0..2 {
        app.update();
        assert!(matches!(mode(&app, unit), Mode::Swing { id: 57, .. }));
    }
    let mut again = app.world().get::<crate::net::Spline>(unit).unwrap().clone();
    again.id = 2;
    app.world_mut().entity_mut(unit).insert(again);
    app.update();
    assert_eq!(base_node(&app, unit), fall, "the second launch");
    assert_eq!(mode(&app, unit), Mode::Looping(Special::Fall));
}

fn base_node(app: &App, unit: Entity) -> u16 {
    app.world()
        .get::<AnimPlayer>(unit)
        .unwrap()
        .root_clip()
        .unwrap()
}

fn play_base(app: &mut App, unit: Entity, clip_idx: u16) {
    let clock = *app.world().resource::<AnimClock>();
    let mut e = app.world_mut().entity_mut(unit);
    let clip = e.get::<ModelAnimations>().unwrap().clips[usize::from(clip_idx)].clone();
    e.get_mut::<AnimPlayer>().unwrap().arm_bone(
        0,
        clip_idx,
        &clip,
        ArmParams {
            blend: false,
            ..Default::default()
        },
        &clock,
    );
    let mut drv = e.get_mut::<AnimDriver>().unwrap();
    drv.arm
        .arm(super::super::play::Bone::Base, clip.anim_id, None);
}

fn stop_base(app: &mut App, unit: Entity, _clip_idx: u16) {
    let mut e = app.world_mut().entity_mut(unit);
    if let Some(root) = e.get_mut::<AnimPlayer>().unwrap().bone_mut(0) {
        root.current.ended = true;
    }
}

/// A fall that no move event announced (a body met or dropped in mid-air) leaves the gait until a
/// re-pick, which picks Fall (`0x724263`). Its end plays the landing if it lands loud (`0x73d320`)
/// and leaves Fall 40 on to the next event if not (`0x73d345`, `0x73b6eb`).
#[test]
fn a_fall_with_no_event_keeps_the_gait_until_a_re_pick() {
    for kind in BODIES {
        for (event, loud) in [(false, true), (true, true), (true, false)] {
            let (mut app, host, anim) = body(kind);
            moves(&mut app, host, move_flags::FALLING, 0.0);
            let fall = loud.then_some(FallStart::Speed);
            airs(&mut app, host, -7.0, fall, Some(ARC));
            app.update();
            app.update();
            assert_eq!(gait_of(&app, anim), Some(0), "{kind:?}: no event");
            if event {
                raise(&mut app, host);
                app.update();
                assert_eq!(mode(&app, anim), Mode::Looping(Special::Fall), "{kind:?}");
            }
            moves(&mut app, host, MoveFlags::empty(), 0.0);
            airs(&mut app, host, 0.0, None, Some(AirState::default()));
            let landed = found_landing(MoveFlags::empty(), 0.0, loud, false);
            tells(&mut app, host, landed);
            app.update();
            if loud {
                assert!(
                    matches!(mode(&app, anim), Mode::Land { id: 39, .. }),
                    "{kind:?} event {event}: {:?}",
                    mode(&app, anim)
                );
            } else {
                for _ in 0..3 {
                    assert_eq!(gait_of(&app, anim), Some(40), "{kind:?}: a quiet end");
                    assert!(plays_node(&app, anim, 5));
                    app.update();
                }
                raise(&mut app, host);
                app.update();
                app.update();
                assert_eq!(gait_of(&app, anim), Some(0), "{kind:?}: the next event");
            }
        }
    }
}

/// A step off a ledge starts its fall at rest (`0x98b728`), so an event during it picks the ground's
/// gait (`0x723350`), and Fall once it is far.
#[test]
fn an_event_on_a_step_off_picks_the_gait_until_it_is_far() {
    for kind in BODIES {
        let (mut app, host, anim) = body(kind);
        let falling = move_flags::FALLING | move_flags::FORWARD;
        moves(&mut app, host, falling, 7.0);
        airs(&mut app, host, -3.0, None, Some(AirState::default()));
        app.update();
        assert_eq!(gait_of(&app, anim), Some(0), "{kind:?}: no event");
        raise(&mut app, host);
        app.update();
        assert_eq!(gait_of(&app, anim), Some(5), "{kind:?}: the event");
        moves(&mut app, host, falling | move_flags::FALLING_FAR, 7.0);
        airs(&mut app, host, -20.0, None, Some(ARC));
        app.update();
        assert_eq!(mode(&app, anim), Mode::Looping(Special::Fall), "{kind:?}");
    }
}

/// The turn's shuffle is refused off the ground (`0x71c720`) by the poll and by the chooser
/// (`0x71e186`) alike: swimming, flying, hovering or with gravity off.
#[test]
fn a_turn_off_the_ground_never_shuffles() {
    let off = AirState {
        gravity_off: true,
        ..Default::default()
    };
    for kind in BODIES {
        for (word, air, shuffles) in [
            (MoveFlags::empty(), None, true),
            (MoveFlags::empty(), Some(AirState::default()), true),
            (move_flags::HOVER, None, false),
            (move_flags::HOVER, Some(AirState::default()), false),
            (move_flags::DISABLE_GRAVITY, None, false),
            (MoveFlags::empty(), Some(off), false),
            (move_flags::FLYING, None, false),
            (move_flags::SWIMMING, None, false),
        ] {
            let (mut app, host, anim) = body(kind);
            let mut e = app.world_mut().entity_mut(anim);
            let mut model = e.get_mut::<ModelAnimations>().unwrap();
            model.clips.push(clip(11, 12, true));
            model.clips.push(clip(193, 13, true));
            moves(&mut app, host, word | move_flags::LEFT, 0.0);
            airs(&mut app, host, 0.0, None, air);
            app.update();
            let polled = gait_of(&app, anim) == Some(11);
            assert_eq!(polled, shuffles, "{kind:?} {word:?} {air:?}: the poll");
            raise(&mut app, host);
            app.update();
            let picked = gait_of(&app, anim) == Some(11);
            assert_eq!(picked, shuffles, "{kind:?} {word:?} {air:?}: the pick");
        }
    }
}

/// A hovering body turning in place stays in its Hover 193 under either turn key (`0x71de90`,
/// the idle's arm `0x71e3dc`).
#[test]
fn a_hovering_body_keeps_its_hover_through_either_turn() {
    for kind in BODIES {
        let (mut app, host, anim) = body(kind);
        let mut e = app.world_mut().entity_mut(anim);
        let mut model = e.get_mut::<ModelAnimations>().unwrap();
        model.clips.push(clip(11, 12, true));
        model.clips.push(clip(12, 13, true));
        model.clips.push(clip(193, 14, true));
        moves(&mut app, host, move_flags::HOVER, 0.0);
        raise(&mut app, host);
        app.update();
        assert_eq!(gait_of(&app, anim), Some(193), "{kind:?}: hovering");
        for turn in [move_flags::LEFT, MoveFlags::empty(), move_flags::RIGHT] {
            moves(&mut app, host, move_flags::HOVER | turn, 0.0);
            app.update();
            assert_eq!(
                gait_of(&app, anim),
                Some(193),
                "{kind:?} {turn:?}: the poll"
            );
            raise(&mut app, host);
            app.update();
            assert_eq!(
                gait_of(&app, anim),
                Some(193),
                "{kind:?} {turn:?}: the pick"
            );
        }
    }
}

/// The chooser's shuffle is refused by the anim on the torso as the poll's is (`0x71e186`): an event
/// that cuts a turner's emote (60) picks Stand, and the poll shuffles over that.
#[test]
fn a_turner_cut_from_an_emote_stands_before_it_shuffles() {
    let (mut app, host, anim) = body(Body::Own);
    let mut e = app.world_mut().entity_mut(anim);
    let mut model = e.get_mut::<ModelAnimations>().unwrap();
    model.clips.push(clip(11, 12, true));
    model.clips.push(clip(60, 13, false));
    app.world_mut().write_message(EmoteAnim {
        entity: anim,
        anim_id: 60,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    assert!(matches!(mode(&app, anim), Mode::Swing { id: 60, .. }));
    moves(&mut app, host, move_flags::LEFT, 0.0);
    raise(&mut app, host);
    let mut picks = Vec::new();
    for _ in 0..4 {
        app.update();
        picks.push(gait_of(&app, anim));
    }
    assert_eq!(picks, [None, Some(0), Some(11), Some(11)]);
}

/// A halt's last event runs with the forward or backward move still set (`0x6e9a3a`, ahead of
/// `0x6e9a43`), so its pick is that move's gait, which the move's own stop leaves; the next event
/// reads the halted word.
#[test]
fn a_halted_turner_keeps_the_run_its_event_picked() {
    for kind in BODIES {
        for (flags, gait) in [
            (move_flags::FORWARD | move_flags::LEFT, 5),
            (move_flags::FORWARD | move_flags::STRAFE_LEFT, 5),
            (move_flags::LEFT, 0),
            (move_flags::STRAFE_RIGHT, 0),
        ] {
            let (mut app, host, anim) = body(kind);
            moves(&mut app, host, flags, 7.0);
            raise(&mut app, host);
            app.update();
            let mut repick = Repicks::default();
            repick.halted(flags.bits(), 7.0);
            let cue = repick.take().expect("a turn's or a strafe's stop");
            moves(&mut app, host, MoveFlags::empty(), 0.0);
            app.world_mut().entity_mut(host).insert(cue);
            for _ in 0..3 {
                app.update();
                assert_eq!(gait_of(&app, anim), Some(gait), "{kind:?} {flags:?}");
            }
            raise(&mut app, host);
            app.update();
            assert_eq!(gait_of(&app, anim), Some(0), "{kind:?} {flags:?}: stands");
        }
    }
}

/// The move a halt's event found is that pick's alone: a later re-pick of any kind reads the halted
/// word, here our melee enter's (`0x6e286d`) taking the Ready idle.
#[test]
fn a_halted_runner_engaged_takes_the_ready_idle() {
    let (mut app, host, anim) = body(Body::Own);
    moves(&mut app, host, move_flags::FORWARD, 7.0);
    raise(&mut app, host);
    app.update();
    let mut repick = Repicks::default();
    repick.halted((move_flags::FORWARD | move_flags::LEFT).bits(), 7.0);
    moves(&mut app, host, MoveFlags::empty(), 0.0);
    app.world_mut()
        .entity_mut(host)
        .insert(repick.take().unwrap());
    app.update();
    assert_eq!(gait_of(&app, anim), Some(5));
    app.world_mut().entity_mut(anim).insert(Engaged(0));
    super::super::super::RepickBy::ENTER.stamp(app.world_mut(), anim);
    app.update();
    assert_eq!(gait_of(&app, anim), Some(25));
}

/// The app's jumper with the clips a fighter and a turner need beside its own.
fn fighter(kind: Body) -> (App, Entity, Entity) {
    let (mut app, host, anim) = body(kind);
    let mut e = app.world_mut().entity_mut(anim);
    let mut model = e.get_mut::<ModelAnimations>().unwrap();
    model.clips.push(clip(11, 12, true));
    model.clips.push(clip(12, 13, true));
    model.clips.push(clip(25, 14, true));
    model.clips.push(clip(41, 15, true));
    model.clips.push(clip(187, 16, false));
    (app, host, anim)
}

/// The id a landing's one-shot plays, none in any other mode.
fn landing(app: &App, unit: Entity) -> Option<u16> {
    match mode(app, unit) {
        Mode::Land { id, .. } => Some(id),
        _ => None,
    }
}

/// A landing as a block's step finds it.
fn found_landing(flags: MoveFlags, speed: f32, loud: bool, repicks: bool) -> Landed {
    Landed {
        stamp: MoveEventCue::stamp(),
        flags,
        speed,
        loud,
        repicks,
    }
}

/// The landing picks by the word it found (`0x73d358`-`0x73d39f`), not the one the update ends on: a
/// stop after a running landing drops its 187, which holds no bit, for Stand, a start after a
/// standing one cuts its JumpEnd (39), whose bit holds no move's pick (`0x717050`), and with no
/// event behind the later word each plays on.
#[test]
fn a_landing_picks_by_the_word_it_found() {
    let (fwd, none) = (move_flags::FORWARD, MoveFlags::empty());
    for kind in BODIES {
        for (at, then, event, land, gait) in [
            (fwd, none, true, None, Some(0)),
            (fwd, none, false, Some(187), None),
            (fwd, fwd, true, None, Some(5)),
            (none, fwd, true, None, Some(5)),
            (none, none, true, Some(39), None),
        ] {
            let (mut app, host, anim) = fighter(kind);
            jumps(&mut app, host, at);
            let found = Found {
                past_landing: event,
                walk: None,
                landed: Some(found_landing(at, 7.0, true, false)),
            };
            moves(&mut app, host, then, 7.0);
            airs(&mut app, host, 0.0, None, Some(AirState::default()));
            let cue = if event {
                MoveEventCue::finding(found)
            } else {
                MoveEventCue(0, found)
            };
            app.world_mut().entity_mut(host).insert(cue);
            app.update();
            let what = format!("{kind:?} {at:?} then {then:?}, event {event}");
            assert_eq!(landing(&app, anim), land, "{what}");
            app.update();
            if land.is_none() {
                assert_eq!(gait_of(&app, anim), gait, "{what}");
            }
        }
    }
}

/// The landing's walking pace is its own base speed's (`0x73d39f`), whatever the update ends on.
#[test]
fn a_landing_paces_by_the_speed_it_found() {
    for kind in BODIES {
        let (mut app, host, anim) = fighter(kind);
        app.world_mut()
            .entity_mut(host)
            .insert(benilla_session::net::UnitSpeeds(
                benilla_protocol::MoveSpeeds {
                    walk: 2.5,
                    ..Default::default()
                },
            ));
        jumps(&mut app, host, move_flags::FORWARD);
        paces(&mut app, host, move_flags::FORWARD, 7.0, 7.0);
        airs(&mut app, host, 0.0, None, Some(AirState::default()));
        let found = Found {
            landed: Some(found_landing(move_flags::FORWARD, 5.0, true, false)),
            ..Default::default()
        };
        app.world_mut()
            .entity_mut(host)
            .insert(MoveEventCue(0, found));
        app.update();
        assert_eq!(landing(&app, anim), None, "{kind:?}");
    }
}

/// The chooser asks the combat stage ahead of the shuffle (`0x7245f7`, `0x72460b`): a fighter
/// turning in place holds its Ready idle, and one not fighting shuffles.
#[test]
fn a_fighter_turning_in_place_holds_its_ready_idle() {
    for kind in BODIES {
        for (turn, shuffle) in [(move_flags::LEFT, 11), (move_flags::RIGHT, 12)] {
            for engaged in [true, false] {
                let (mut app, host, anim) = fighter(kind);
                if engaged {
                    app.world_mut().entity_mut(anim).insert(Engaged(0));
                }
                app.update();
                moves(&mut app, host, turn, 0.0);
                for _ in 0..3 {
                    app.update();
                    let want = if engaged { 25 } else { shuffle };
                    assert_eq!(gait_of(&app, anim), Some(want), "{kind:?} {turn:?}");
                }
            }
        }
    }
}

/// The turn poll asks each frame whether the base is the turn's shuffle (`0x73e3bc`): a swing over a
/// turner is re-picked in the next one. The fighter's Ready idle replaces it with no copy on the
/// torso (`0x724046`, `0x73901d`), and the shuffle, a locomotion, moves it up (`0x738ff0`).
#[test]
fn a_swing_over_a_turner_is_re_picked_by_the_poll() {
    for kind in BODIES {
        for (engaged, gait, torso) in [(true, 25, None), (false, 11, Some(16))] {
            let (mut app, host, anim) = fighter(kind);
            if engaged {
                app.world_mut().entity_mut(anim).insert(Engaged(0));
            }
            moves(&mut app, host, move_flags::LEFT, 0.0);
            app.update();
            app.update();
            app.world_mut()
                .entity_mut(anim)
                .get_mut::<AnimDriver>()
                .unwrap()
                .mode = Mode::Swing {
                id: 16,
                under: None,
            };
            play_base(&mut app, anim, 8);
            app.update();
            app.update();
            assert_eq!(gait_of(&app, anim), Some(gait), "{kind:?} {engaged}");
            let drv = app.world().entity(anim).get::<AnimDriver>().unwrap();
            assert_eq!(drv.overlay.map(|o| o.id), torso, "{kind:?} {engaged}");
        }
    }
}

/// The combat stage hands a parked swing back (`0x71e124`), which parks again over the live one
/// (`0x7387d1`): a fighter's turn leaves both, and a move or the end of the park does not.
#[test]
fn a_parked_swing_keeps_the_live_one_over_a_turn() {
    for kind in BODIES {
        for (parked, moving) in [(true, false), (false, false), (true, true)] {
            let (mut app, host, anim) = fighter(kind);
            app.world_mut().entity_mut(anim).insert(Engaged(0));
            app.update();
            let mut e = app.world_mut().entity_mut(anim);
            let mut drv = e.get_mut::<AnimDriver>().unwrap();
            drv.mode = Mode::Swing {
                id: 16,
                under: None,
            };
            drv.deferred = parked.then_some(16);
            play_base(&mut app, anim, 8);
            if moving {
                moves(&mut app, host, move_flags::FORWARD, 7.0);
                raise(&mut app, host);
            } else {
                moves(&mut app, host, move_flags::LEFT, 0.0);
            }
            app.update();
            let holds = matches!(mode(&app, anim), Mode::Swing { id: 16, .. });
            assert_eq!(holds, parked && !moving, "{kind:?} {parked} {moving}");
            let drv = app.world().entity(anim).get::<AnimDriver>().unwrap();
            assert!(!holds || drv.deferred == Some(16), "{kind:?}: still parked");
        }
    }
}

/// A seat's exit pose, its end's anim `end`.
fn exit_pose(end: Option<u16>, end_forced: bool) -> crate::units::vehicle::SeatPose {
    crate::units::vehicle::SeatPose {
        end,
        end_forced,
        exits: true,
        ..Default::default()
    }
}

/// Sets `pose` on the body for a frame, then takes it away over the word `flags`.
fn leaves_seat(
    app: &mut App,
    host: Entity,
    anim: Entity,
    pose: crate::units::vehicle::SeatPose,
    flags: MoveFlags,
) {
    app.world_mut().entity_mut(anim).insert(pose);
    app.update();
    app.world_mut()
        .entity_mut(anim)
        .remove::<crate::units::vehicle::SeatPose>();
    moves(app, host, flags, 0.0);
    app.update();
}

/// A seat exit in the air plays Fall 40 itself, from rest and with any end anim (`0x74b9e7`-
/// `0x74b9f4`), and marks its landing loud (`0x74b9f9`, `0x73d332`): JumpEnd with no far fall and no
/// jump. The mark is the one landing's: the next quiet one plays none.
#[test]
fn a_seat_exit_in_the_air_falls_and_lands_loud() {
    for kind in [Body::Own, Body::Possessed, Body::Watched] {
        for end in [Some(39), None] {
            for repicks in [false, true] {
                let (mut app, host, anim) = fighter(kind);
                leaves_seat(
                    &mut app,
                    host,
                    anim,
                    exit_pose(end, false),
                    move_flags::FALLING,
                );
                for _ in 0..3 {
                    let looping = Mode::Looping(Special::Fall);
                    assert_eq!(mode(&app, anim), looping, "{kind:?} {end:?}");
                    assert!(plays_node(&app, anim, 5));
                    airs(&mut app, host, -2.0, None, Some(AirState::default()));
                    app.update();
                }
                let touches = |app: &mut App| {
                    moves(app, host, MoveFlags::empty(), 0.0);
                    airs(app, host, 0.0, None, Some(AirState::default()));
                    let found = Found {
                        landed: Some(found_landing(MoveFlags::empty(), 0.0, false, repicks)),
                        ..Default::default()
                    };
                    app.world_mut()
                        .entity_mut(host)
                        .insert(MoveEventCue(0, found));
                    app.update();
                };
                let events = |app: &App| {
                    let drv = app.world().entity(anim).get::<AnimDriver>().unwrap();
                    drv.moves.count
                };
                let before = events(&app);
                touches(&mut app);
                assert_eq!(landing(&app, anim), Some(39), "{kind:?} {end:?}");
                assert_eq!(
                    events(&app),
                    before,
                    "{kind:?}: a loud one re-picks nothing"
                );
                stop_base(&mut app, anim, 5);
                app.update();
                moves(&mut app, host, move_flags::FALLING, 0.0);
                app.update();
                touches(&mut app);
                assert_eq!(landing(&app, anim), None, "{kind:?}: a quiet fall");
            }
        }
    }
}

/// An event in a seat exit's fall picks as any does (`0x7245a5`): a fall from rest is none to the
/// chooser yet (`0x723350`), and the landing's mark outlives the anim.
#[test]
fn an_event_in_a_seat_exits_fall_re_picks() {
    let (mut app, host, anim) = fighter(Body::Own);
    let pose = exit_pose(Some(39), false);
    leaves_seat(&mut app, host, anim, pose, move_flags::FALLING);
    airs(&mut app, host, -2.0, None, Some(AirState::default()));
    raise(&mut app, host);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, anim), Some(0));
    moves(&mut app, host, MoveFlags::empty(), 0.0);
    airs(&mut app, host, 0.0, None, Some(AirState::default()));
    let landed = found_landing(MoveFlags::empty(), 0.0, false, false);
    tells(&mut app, host, landed);
    app.update();
    assert_eq!(landing(&app, anim), Some(39));
}

/// A seat exit's end in the water is the swim idle 41 (`0x74ba08`-`0x74ba15`), a flyer's and one
/// with no anim play nothing and re-pick nothing (`0x74ba1f`, `0x74ba26`), and the seat's forcing
/// flag plays the end's own anywhere (`0x74b9d0`).
#[test]
fn a_seat_exits_end_off_the_ground_is_its_own() {
    let (swim, fly) = (move_flags::SWIMMING, move_flags::FLYING);
    for (flags, end, forced, plays) in [
        (swim, Some(39), false, Some(41)),
        (swim, None, false, Some(41)),
        (swim, None, true, Some(41)),
        (swim, Some(39), true, Some(39)),
        (move_flags::FALLING, Some(39), true, Some(39)),
        (fly, Some(39), false, None),
        (MoveFlags::empty(), None, false, None),
        (MoveFlags::empty(), Some(39), false, Some(39)),
    ] {
        let (mut app, host, anim) = fighter(Body::Own);
        // The exit's own loop, which only a re-pick or the end's play would change.
        let pose = crate::units::vehicle::SeatPose {
            lower: [None, Some(5)],
            ..exit_pose(end, forced)
        };
        leaves_seat(&mut app, host, anim, pose, flags);
        for _ in 0..2 {
            let what = format!("{flags:?} end {end:?} forced {forced}");
            assert_eq!(gait_of(&app, anim), plays.or(Some(5)), "{what}");
            app.update();
        }
    }
}

/// A passenger in its seat's exit takes no landing play and no landing re-pick (`0x73d2f9`,
/// `0x73d2fe`).
#[test]
fn a_seats_exit_takes_no_landing() {
    let (mut app, host, anim) = fighter(Body::Own);
    app.world_mut()
        .entity_mut(anim)
        .insert(exit_pose(Some(39), false));
    app.update();
    jumps(&mut app, host, move_flags::FORWARD);
    let count = app
        .world()
        .entity(anim)
        .get::<AnimDriver>()
        .unwrap()
        .moves
        .count;
    moves(&mut app, host, move_flags::FORWARD, 7.0);
    airs(&mut app, host, 0.0, None, Some(AirState::default()));
    let found = Found {
        landed: Some(found_landing(move_flags::FORWARD, 7.0, false, true)),
        ..Default::default()
    };
    app.world_mut()
        .entity_mut(host)
        .insert(MoveEventCue(0, found));
    app.update();
    assert_eq!(landing(&app, anim), None);
    let drv = app.world().entity(anim).get::<AnimDriver>().unwrap();
    assert_eq!(drv.moves.count, count, "no re-pick");
}

/// The seat exit's silent landing under a full-body one-shot leaves the one-shot, in its frame and
/// after it.
#[test]
fn a_seats_exit_lands_silent_under_a_one_shot() {
    let (mut app, host, anim) = fighter(Body::Own);
    app.world_mut()
        .entity_mut(anim)
        .insert(exit_pose(Some(39), false));
    app.update();
    jumps(&mut app, host, MoveFlags::empty());
    app.world_mut()
        .entity_mut(anim)
        .get_mut::<AnimDriver>()
        .unwrap()
        .mode = Mode::Swing {
        id: 57,
        under: Some(Special::Jump),
    };
    play_base(&mut app, anim, 7);
    lands(&mut app, host, MoveFlags::empty(), None);
    airs(&mut app, host, 0.0, None, Some(AirState::default()));
    for _ in 0..2 {
        let swing = Mode::Swing {
            id: 57,
            under: None,
        };
        assert_eq!(mode(&app, anim), swing);
        app.update();
    }
}

/// An outranking vehicle's precast takes no landing (`0x73d2e7`), and any other vehicle's does.
#[test]
fn an_outranking_vehicles_precast_takes_no_landing() {
    for (flags, land) in [(0x1_0000, None), (0, Some(39))] {
        let (mut app, host, anim) = fighter(Body::Own);
        let mut catalog = benilla_formats::VehicleCatalog::default();
        catalog.vehicles.insert(
            447,
            benilla_formats::VehicleRec {
                id: 447,
                flags,
                ..Default::default()
            },
        );
        let mut tables = crate::units::vehicle::VehicleTables::default();
        tables.catalog = std::sync::Arc::new(catalog);
        app.insert_resource(tables);
        app.world_mut()
            .entity_mut(anim)
            .insert(crate::units::vehicle::Vehicle {
                id: 447,
                raw_facing: 0.0,
            });
        jumps(&mut app, host, MoveFlags::empty());
        app.world_mut().entity_mut(anim).insert(CastHold {
            ranged: false,
            start_anim: None,
            seq: 0,
            play: Default::default(),
            anim_id: 54,
            spell_id: 66456,
        });
        app.update();
        lands(&mut app, host, MoveFlags::empty(), None);
        assert_eq!(landing(&app, anim), land, "vehicle flags {flags:#x}");
        app.update();
        let casts = gait_of(&app, anim) == Some(54);
        assert_eq!(casts, land.is_none(), "vehicle flags {flags:#x}");
    }
}

/// A new model of a unit that landed plays no landing of its old one's (`0x73e410`, `0x73e806`), at rest
/// or on the move, and takes its own first one.
#[test]
fn a_new_model_plays_no_landing_again() {
    for kind in BODIES {
        for (flags, gait, id) in [(MoveFlags::empty(), 0, 39), (move_flags::FORWARD, 5, 187)] {
            let (mut app, host, anim) = fighter(kind);
            jumps(&mut app, host, flags);
            lands(&mut app, host, flags, None);
            assert_eq!(landing(&app, anim), Some(id), "{kind:?}");
            for _ in 0..2 {
                app.world_mut().entity_mut(anim).insert((
                    crate::units::creature_anim::ModelAsked::now(),
                    AnimDriver::default(),
                    AnimPlayer::default(),
                ));
                for pass in 0..4 {
                    app.update();
                    assert_eq!(landing(&app, anim), None, "{kind:?} {id} pass {pass}");
                }
                assert_eq!(gait_of(&app, anim), Some(gait), "{kind:?}");
            }
            jumps(&mut app, host, flags);
            lands(&mut app, host, flags, None);
            assert_eq!(landing(&app, anim), Some(id), "{kind:?}: its own");
        }
    }
}

/// A loud landing told while the unit's model loads is kept and picked at its load, at rest alone
/// (`0x7395a6`, `0x72465c`): a moving unit takes its gait (`0x7245b9`), a quiet one leaves none.
#[test]
fn a_landing_on_a_loading_model_plays_at_its_load() {
    let (fwd, none) = (move_flags::FORWARD, MoveFlags::empty());
    for kind in BODIES {
        for (flags, loud, gait) in [(none, true, 39), (fwd, true, 5), (none, false, 0)] {
            let (mut app, host, anim) = fighter(kind);
            jumps(&mut app, host, flags);
            app.world_mut()
                .entity_mut(anim)
                .insert(crate::units::creature_anim::ModelAsked::now())
                .remove::<(AnimDriver, AnimPlayer)>();
            moves(&mut app, host, flags, 7.0);
            airs(&mut app, host, 0.0, None, Some(AirState::default()));
            tells(&mut app, host, found_landing(flags, 7.0, loud, false));
            app.update();
            app.world_mut()
                .entity_mut(anim)
                .insert((AnimDriver::default(), AnimPlayer::default()));
            for pass in 0..3 {
                app.update();
                assert_eq!(
                    gait_of(&app, anim),
                    Some(gait),
                    "{kind:?} {loud} pass {pass}"
                );
            }
        }
    }
}

/// An anim and a landing asked of one loading model share its one slot, the later ask taking it
/// (`0x7395a6`).
#[test]
fn the_last_ask_of_a_loading_model_plays_at_its_load() {
    const WAVE: u16 = 67;
    let none = MoveFlags::empty();
    for (wave_last, want) in [(false, 39), (true, WAVE)] {
        let (mut app, host, anim) = fighter(BODIES[0]);
        jumps(&mut app, host, none);
        let mut e = app.world_mut().entity_mut(anim);
        let mut model = e.get_mut::<ModelAnimations>().unwrap();
        model.clips.push(clip(WAVE, 20, false));
        e.insert((
            crate::units::creature_anim::ModelAsked::now(),
            benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: Some(1),
                scale: 1.0,
            },
        ))
        .remove::<(AnimDriver, AnimPlayer)>();
        for wave in [!wave_last, wave_last] {
            if wave {
                app.world_mut().write_message(EmoteAnim {
                    entity: anim,
                    anim_id: WAVE,
                    seq: 1,
                    via_player: false,
                    play: Default::default(),
                });
            } else {
                moves(&mut app, host, none, 7.0);
                airs(&mut app, host, 0.0, None, Some(AirState::default()));
                tells(&mut app, host, found_landing(none, 7.0, true, false));
            }
            app.update();
        }
        app.world_mut()
            .entity_mut(anim)
            .insert((AnimDriver::default(), AnimPlayer::default()));
        app.update();
        assert_eq!(gait_of(&app, anim), Some(want), "wave last: {wave_last}");
    }
}

/// Whatever the last pass saw, a landing told loud plays its anim (`0x73d324`, `0x73d329`), a jump
/// begun and landed inside one update too, and one told quiet plays none.
#[test]
fn a_landing_says_itself_whether_it_is_loud() {
    let (fwd, none) = (move_flags::FORWARD, MoveFlags::empty());
    for kind in BODIES {
        for (flags, loud, land) in [
            (fwd, true, Some(187)),
            (none, true, Some(39)),
            (fwd, false, None),
            (none, false, None),
        ] {
            let (mut app, host, anim) = fighter(kind);
            moves(&mut app, host, flags, 7.0);
            airs(&mut app, host, 0.0, None, Some(AirState::default()));
            app.update();
            app.update();
            let found = Found {
                landed: Some(found_landing(flags, 7.0, loud, false)),
                ..Default::default()
            };
            app.world_mut()
                .entity_mut(host)
                .insert(MoveEventCue(0, found));
            app.update();
            assert_eq!(landing(&app, anim), land, "{kind:?} {flags:?} loud {loud}");
        }
    }
}

/// A root taken in a jump waits for its end, which drops the moves and roots the body ahead of the
/// landing (`0x9884b1`-`0x9884c2`), so the landing is JumpEnd 39 (`0x73d383`).
#[test]
fn a_root_taken_in_a_jump_lands_in_jump_end() {
    for kind in BODIES {
        let (mut app, host, anim) = fighter(kind);
        jumps(&mut app, host, move_flags::FORWARD);
        let mut block = benilla_movement::block::MoveBlock {
            flags: (move_flags::FORWARD | move_flags::FALLING).bits(),
            fall_velocity: -7.96,
            run_speed: 7.0,
            ..Default::default()
        };
        block.try_root();
        let old = block.flags;
        block.stop_falling();
        let mut repick = Repicks::default();
        repick.stepped(old, &block, true);
        moves(&mut app, host, MoveFlags::from_bits(block.flags), 0.0);
        airs(&mut app, host, 0.0, None, Some(AirState::default()));
        let cue = repick.take().expect("a landing");
        app.world_mut().entity_mut(host).insert(cue);
        for _ in 0..2 {
            app.update();
            assert_eq!(landing(&app, anim), Some(39), "{kind:?}");
        }
    }
}

/// A knockback's body mid-arc over 1 s, its walk begun `ago` s ago, and the unit in Fall 40.
fn knocked(ago: f32) -> (App, Entity) {
    let (mut app, _, unit) = fighter(Body::Watched);
    let mut e = app.world_mut().entity_mut(unit);
    e.remove::<RemoteMotion>().insert(crate::net::UnitBody {
        block: benilla_movement::block::MoveBlock {
            flags: move_flags::FORWARD.bits(),
            flags2: benilla_movement::spline::JUMPED,
            run_speed: 7.0,
            ..Default::default()
        },
        path: Some(benilla_movement::spline::Path {
            flags: benilla_movement::spline::PARABOLIC,
            duration_ms: 1000,
            ..Default::default()
        }),
        listed: true,
        ..Default::default()
    });
    e.insert(crate::net::Spline {
        points: vec![[0.0; 3], [7.0, 0.0, 0.0]],
        start: std::time::Instant::now() - std::time::Duration::from_secs_f32(ago),
        duration: std::time::Duration::from_secs(1),
        id: 1,
        grounded: true,
        deck: None,
        arc: Some(benilla_protocol::SplineArc {
            vertical_acceleration: 16.0,
            effect_start_ms: 0,
        }),
        facing_fixed: true,
        fall_from: None,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    });
    app.update();
    app.update();
    assert_eq!(mode(&app, unit), Mode::Looping(Special::Fall), "{ago}");
    (app, unit)
}

/// A watched parabola lands when its path is told to have, not by its walk's clock: past the arc's
/// end on a live path it falls on, an event in the air keeping its base (`0x724250`); its stop lands
/// it in 39 (`0x6eae9c`); let go with no landing told (`0x6eb69a`) it plays none.
#[test]
fn a_watched_parabola_lands_as_it_is_told() {
    let end = |app: &mut App, unit: Entity, landed: bool| {
        let mut e = app.world_mut().entity_mut(unit);
        e.remove::<crate::net::Spline>();
        let mut body = e.get_mut::<crate::net::UnitBody>().unwrap();
        let body = &mut *body;
        body.path.as_mut().unwrap().stop(&mut body.block);
        body.block.flags = move_flags::ROOT.bits();
        let mut told = Repicks::default();
        if landed {
            told.path_stopped(benilla_movement::spline::PARABOLIC, &body.block);
        }
        told.event(true);
        e.get_mut::<MoveEventCue>()
            .unwrap()
            .tell(told.take().unwrap());
        app.update();
    };
    let (mut app, unit) = knocked(3.0);
    raise(&mut app, unit);
    app.update();
    assert_eq!(mode(&app, unit), Mode::Looping(Special::Fall), "held");
    for (landed, want) in [(true, Some(39)), (false, None)] {
        let (mut app, unit) = knocked(0.1);
        end(&mut app, unit, landed);
        assert_eq!(landing(&app, unit), want, "told {landed}");
    }
}

/// A watched unit whose depth has it swimming lands with no anim (`0x73d35e`), its word without the
/// bit.
#[test]
fn a_watched_unit_lands_in_water_with_no_anim() {
    for (swims, want) in [(false, Some(39)), (true, None)] {
        let (mut app, unit) = knocked(0.1);
        let found = Found {
            landed: Some(found_landing(MoveFlags::empty(), 0.0, true, false)),
            ..Default::default()
        };
        let mut e = app.world_mut().entity_mut(unit);
        e.remove::<crate::net::Spline>()
            .insert(MoveEventCue(0, found));
        if swims {
            e.insert(crate::net::CreatureSwimming);
        }
        app.update();
        assert_eq!(landing(&app, unit), want, "swims {swims}");
    }
}

/// A seat exit's fall lands loud on the next landing told alone (`0x73d2c5`, `0x73d332`): a watched
/// path that stops with none keeps the bit.
#[test]
fn a_watched_unit_keeps_the_loud_bit_until_a_landing_is_told() {
    let (mut app, unit) = knocked(0.1);
    let bit = |app: &App| app.world().get::<AnimDriver>(unit).unwrap().fall_loud;
    app.world_mut()
        .get_mut::<AnimDriver>(unit)
        .unwrap()
        .fall_loud = true;
    app.world_mut()
        .entity_mut(unit)
        .remove::<crate::net::Spline>();
    app.update();
    assert!(bit(&app), "no landing told");
    let found = Found {
        landed: Some(found_landing(MoveFlags::empty(), 0.0, false, false)),
        ..Default::default()
    };
    app.world_mut()
        .entity_mut(unit)
        .insert(MoveEventCue(0, found));
    app.update();
    assert!(!bit(&app));
    assert_eq!(landing(&app, unit), Some(39), "the quiet one lands loud");
}

/// An event in the pass a seat's exit ends in runs behind it (`0x74b07a`, then `0x73ede4`): it picks
/// over the exit's own anim and over none alike, in that pass, but in a fall (`0x724250`).
#[test]
fn an_event_in_the_pass_a_seat_exit_ends_in_re_picks() {
    let (fwd, swim, fly) = (
        move_flags::FORWARD,
        move_flags::SWIMMING,
        move_flags::FLYING,
    );
    let none = MoveFlags::empty();
    // The seat holds a loop (12) no pick here takes.
    for (flags, end, event, plays) in [
        (fwd, None, true, Some(5)),
        (fwd, None, false, Some(12)),
        (none, None, true, Some(0)),
        (fly, None, true, Some(41)),
        (fly, None, false, Some(12)),
        (swim, None, true, Some(41)),
        (move_flags::FALLING, None, true, Some(0)),
        // A run cuts the end's 187, which holds no bit; JumpEnd's holds the default pick off.
        (fwd, Some(39), true, Some(5)),
        (fwd, Some(39), false, Some(187)),
        (none, Some(39), true, Some(39)),
        (none, Some(16), true, Some(0)),
    ] {
        let (mut app, host, anim) = fighter(Body::Own);
        let pose = crate::units::vehicle::SeatPose {
            lower: [None, Some(12)],
            ..exit_pose(end, false)
        };
        app.world_mut().entity_mut(anim).insert(pose);
        app.update();
        assert_eq!(gait_of(&app, anim), Some(12));
        app.world_mut()
            .entity_mut(anim)
            .remove::<crate::units::vehicle::SeatPose>();
        moves(&mut app, host, flags, 7.0);
        if event {
            raise(&mut app, host);
        }
        for _ in 0..2 {
            app.update();
            let what = format!("{flags:?} end {end:?} event {event}");
            assert_eq!(gait_of(&app, anim), plays, "{what}");
        }
    }
}

/// The events that are no move's re-pick there too: our melee enter (`0x6e286d`), in the exit's
/// last pass or while its end plays.
#[test]
fn a_melee_enter_as_a_seat_exit_ends_re_picks() {
    for end in [None, Some(39)] {
        for late in [false, true] {
            let (mut app, _, anim) = fighter(Body::Own);
            let pose = crate::units::vehicle::SeatPose {
                lower: [None, Some(12)],
                ..exit_pose(end, false)
            };
            app.world_mut().entity_mut(anim).insert(pose);
            app.update();
            app.world_mut()
                .entity_mut(anim)
                .remove::<crate::units::vehicle::SeatPose>();
            if late {
                app.update();
                assert_eq!(gait_of(&app, anim), end.or(Some(12)));
            }
            app.world_mut()
                .entity_mut(anim)
                .insert(super::super::super::AttackSent);
            super::super::super::RepickBy::ENTER.stamp(app.world_mut(), anim);
            for _ in 0..2 {
                app.update();
                assert_eq!(gait_of(&app, anim), Some(25), "end {end:?} late {late}");
            }
        }
    }
}

/// A one-shot's end re-picked before the exit's last pass is no event of that pass, whose silent word
/// picks nothing (`0x748e2e`).
#[test]
fn a_one_shot_ended_before_a_seat_exit_is_no_event_of_it() {
    let (mut app, host, anim) = fighter(Body::Own);
    app.world_mut()
        .entity_mut(anim)
        .insert(exit_pose(None, false));
    app.update();
    let mut e = app.world_mut().entity_mut(anim);
    e.get_mut::<AnimDriver>().unwrap().gait = Some(16);
    app.update();
    assert_eq!(gait_of(&app, anim), Some(0), "its end re-picks");
    app.world_mut()
        .entity_mut(anim)
        .remove::<crate::units::vehicle::SeatPose>();
    moves(&mut app, host, move_flags::FORWARD, 7.0);
    app.update();
    assert_eq!(gait_of(&app, anim), Some(0));
}

/// A seat exit in a jump's arc plays Fall 40 over the jump, which holds to the landing with an event
/// or without (`0x724250`); a jump begun behind the exit plays its own (`0x73ed7f`).
#[test]
fn a_seat_exit_in_a_jump_falls_unless_the_jump_starts_behind_it() {
    for (before, event) in [(true, false), (true, true), (false, true)] {
        let (mut app, host, anim) = fighter(Body::Own);
        app.world_mut()
            .entity_mut(anim)
            .insert(exit_pose(None, false));
        app.update();
        if before {
            jumps(&mut app, host, MoveFlags::empty());
        }
        app.world_mut()
            .entity_mut(anim)
            .remove::<crate::units::vehicle::SeatPose>();
        moves(&mut app, host, move_flags::FALLING, 0.0);
        let under_way = app.world().get::<MovementState>(host).unwrap().fall;
        assert_eq!(under_way.is_some(), before);
        let fall = under_way.or_else(|| Some(jump()));
        airs(&mut app, host, 7.0, fall, Some(ARC));
        if event {
            raise(&mut app, host);
        }
        for _ in 0..3 {
            app.update();
            let want = if before {
                Mode::Looping(Special::Fall)
            } else {
                Mode::Entering(Special::Jump)
            };
            assert_eq!(mode(&app, anim), want, "before {before} event {event}");
        }
        lands(&mut app, host, MoveFlags::empty(), None);
        assert_eq!(landing(&app, anim), Some(39));
    }
}

/// A far fall as the exit ends keeps the exit's Fall 40 over an event (`0x724250`).
#[test]
fn an_event_in_a_fall_leaves_the_seat_exits_fall() {
    let (mut app, host, anim) = fighter(Body::Own);
    app.world_mut()
        .entity_mut(anim)
        .insert(exit_pose(None, false));
    app.update();
    app.world_mut()
        .entity_mut(anim)
        .remove::<crate::units::vehicle::SeatPose>();
    let far = move_flags::FALLING | move_flags::FALLING_FAR;
    moves(&mut app, host, far, 0.0);
    airs(&mut app, host, -20.0, None, Some(ARC));
    raise(&mut app, host);
    for _ in 0..3 {
        app.update();
        assert_eq!(mode(&app, anim), Mode::Looping(Special::Fall));
        assert!(plays_node(&app, anim, 5));
    }
}

/// A precast kit put on a unit falling off an edge plays at once (`0x73b352`-`0x73b389`), over the run
/// it froze in the air, and once; a channel's kit re-picks the fall instead (`0x73b34b`, `0x724266`).
#[test]
fn a_precast_kit_shows_at_once_on_a_faller() {
    const SPELL: u32 = 20793;
    let clip = |app: &App, anim: Entity| {
        let e = app.world().entity(anim);
        let idx = e.get::<AnimPlayer>().unwrap().root_clip().unwrap();
        e.get::<ModelAnimations>().unwrap().clips[usize::from(idx)].anim_id
    };
    // The kit's own play splits onto a faller's torso (`0x723e30`).
    let torso = |app: &App, anim: Entity| {
        let e = app.world().entity(anim);
        e.get::<AnimDriver>().unwrap().overlay.map(|o| o.id)
    };
    for (channels, over, base, upper) in [
        (false, MoveFlags::empty(), 5, Some(54)),
        (false, move_flags::FORWARD, 5, Some(54)),
        (true, MoveFlags::empty(), 40, None),
        // The fall is ahead of the hold whatever moves (`0x7245a5`).
        (true, move_flags::FORWARD, 40, None),
    ] {
        let (mut app, host, anim) = body(Body::Watched);
        moves(&mut app, host, move_flags::FORWARD, 7.0);
        raise(&mut app, host);
        app.update();
        moves(&mut app, host, over | move_flags::FALLING, 7.0);
        airs(&mut app, host, -5.0, None, Some(ARC));
        app.update();
        assert_eq!(clip(&app, anim), 5, "the run off the edge");
        app.world_mut().entity_mut(anim).insert((
            benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (
                    benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL,
                    if channels { SPELL } else { 0 },
                ),
            ])),
            CastHold {
                ranged: false,
                start_anim: None,
                seq: 7,
                play: Default::default(),
                anim_id: 54,
                spell_id: SPELL,
            },
        ));
        // A channel's kit is no play of its own (`0x73b34b`).
        if !channels {
            app.world_mut().write_message(precast_of(anim, 54, 7));
        }
        for _ in 0..3 {
            app.update();
            let shows = (clip(&app, anim), torso(&app, anim));
            assert_eq!(shows, (base, upper), "channels {channels} over {over:?}");
        }
    }
}

/// The base's anim, as asked for, and whether the word holds JumpEnd's `0x4`.
fn base_and_hold(app: &App, unit: Entity) -> (Option<u16>, bool) {
    let drv = app.world().get::<AnimDriver>(unit).unwrap();
    (drv.arm.asked_base(), drv.arm.bits() & 0x4 != 0)
}

/// A body that jumped on the spot and landed, its JumpEnd (39) on the base.
fn landed_standing(kind: Body) -> (App, Entity, Entity) {
    let (mut app, host, anim) = fighter(kind);
    jumps(&mut app, host, MoveFlags::empty());
    lands(&mut app, host, MoveFlags::empty(), None);
    assert_eq!(landing(&app, anim), Some(39), "{kind:?}");
    (app, host, anim)
}

/// JumpEnd's `0x4` (`0x7380c2`) refuses a turn's shuffle (`0x71df13`) and the default pick
/// (`0x71e36a`); its end clears it and picks again, the turn still held (`0x73b956`).
#[test]
fn a_turn_in_jump_end_shuffles_only_from_its_end() {
    for kind in [Body::Own, Body::Possessed, Body::Watched] {
        for (turn, shuffle) in [(move_flags::LEFT, 11), (move_flags::RIGHT, 12)] {
            let (mut app, host, anim) = landed_standing(kind);
            let what = format!("{kind:?} {turn:?}");
            // The turn's start and stop, then its start again.
            for flags in [turn, MoveFlags::empty(), turn] {
                moves(&mut app, host, flags, 0.0);
                raise(&mut app, host);
                for _ in 0..3 {
                    app.update();
                    assert_eq!(base_and_hold(&app, anim), (Some(39), true), "{what}");
                }
            }
            advance(&mut app, 5_000);
            app.update();
            assert_eq!(base_and_hold(&app, anim), (Some(shuffle), false), "{what}");
        }
    }
}

/// With no turn JumpEnd plays out to Stand.
#[test]
fn a_standing_landing_ends_in_stand() {
    for kind in BODIES {
        let (mut app, _, anim) = landed_standing(kind);
        app.update();
        assert_eq!(base_and_hold(&app, anim).0, Some(39), "{kind:?}");
        advance(&mut app, 5_000);
        app.update();
        app.update();
        assert_eq!(base_and_hold(&app, anim), (Some(0), false), "{kind:?}");
    }
}

/// An arm over JumpEnd clears `0x4` with no second pick (`0x73be4d`): a move's run, a one-shot, and
/// the Ready idle, whose stage reads no hold bit (`0x71e0d6`).
#[test]
fn an_interrupted_jump_end_drops_its_hold() {
    for kind in [Body::Own, Body::Possessed, Body::Watched] {
        let (mut app, host, anim) = landed_standing(kind);
        moves(&mut app, host, move_flags::FORWARD, 7.0);
        raise(&mut app, host);
        app.update();
        app.update();
        assert_eq!(base_and_hold(&app, anim), (Some(5), false), "{kind:?} runs");

        let (mut app, _, anim) = landed_standing(kind);
        swing(&mut app, anim);
        app.update();
        app.update();
        assert_eq!(
            base_and_hold(&app, anim),
            (Some(57), false),
            "{kind:?} swings"
        );

        let (mut app, _, anim) = landed_standing(kind);
        app.world_mut().entity_mut(anim).insert(Engaged(0));
        super::super::super::RepickBy::ENTER.stamp(app.world_mut(), anim);
        app.update();
        app.update();
        assert_eq!(
            base_and_hold(&app, anim),
            (Some(25), false),
            "{kind:?} fights"
        );
    }
}

/// A mount's anim is armed past the helper that sets the bits (`0x739173`), so a turn's shuffle
/// replaces its JumpEnd.
#[test]
fn a_turn_replaces_a_mounts_jump_end() {
    let (mut app, host, anim) = landed_standing(Body::Mount);
    assert_eq!(base_and_hold(&app, anim), (Some(39), false));
    moves(&mut app, host, move_flags::LEFT, 0.0);
    raise(&mut app, host);
    app.update();
    app.update();
    assert_eq!(base_and_hold(&app, anim), (Some(11), false));
}

/// A seat exit's JumpEnd holds the same bit, so a turn does not replace it.
#[test]
fn a_turn_in_a_seat_exits_jump_end_starts_no_shuffle() {
    let (mut app, host, anim) = fighter(Body::Own);
    let pose = crate::units::vehicle::SeatPose {
        lower: [None, Some(12)],
        ..exit_pose(Some(39), false)
    };
    app.world_mut().entity_mut(anim).insert(pose);
    app.update();
    app.world_mut()
        .entity_mut(anim)
        .remove::<crate::units::vehicle::SeatPose>();
    app.update();
    app.update();
    assert_eq!(base_and_hold(&app, anim), (Some(39), true));
    moves(&mut app, host, move_flags::LEFT, 0.0);
    raise(&mut app, host);
    for _ in 0..3 {
        app.update();
        assert_eq!(base_and_hold(&app, anim), (Some(39), true));
    }
}

/// A relayed status at `at`, in a fall of `fall_ms` so far where that is set.
fn relayed(verb: RelayVerb, flags: MoveFlags, at: [f32; 3], fall_ms: Option<u32>) -> RelayMove {
    RelayMove {
        wire_ms: 0,
        position: at,
        orientation: 0.0,
        flags,
        pitch: 0.0,
        fall_time: fall_ms.unwrap_or(0),
        jump: fall_ms.map(|_| benilla_protocol::JumpInfo {
            zspeed: 0.0,
            cos_angle: 1.0,
            sin_angle: 0.0,
            xy_speed: 0.0,
        }),
        transport: None,
        speed: None,
        verb,
        flags2: 0,
        spline_elevation: 0.0,
    }
}

/// A watched unit's frames of 50 ms to `until` ms over `body`'s floor, each of `moves` queued
/// (arrived, fire time, move) in the frame it arrives: the modes the driver goes through, each
/// change once.
fn watch(mut body: WatchedBody, moves: Vec<(u32, u32, RelayMove)>, until: u32) -> Vec<Mode> {
    let (mut app, _, unit) = self::body(Body::Watched);
    let mut modes = vec![mode(&app, unit)];
    for last in (0..until).step_by(50) {
        let mut e = app.world_mut().entity_mut(unit);
        let mut rm = e.get_mut::<RemoteMotion>().unwrap();
        for (_, fire, mv) in moves.iter().filter(|m| m.0 == last) {
            WatchedBody::queue(&mut rm, *fire, mv.clone());
        }
        if let Some(cue) = body.update(&mut rm, last, last + 50) {
            e.get_mut::<MoveEventCue>().unwrap().tell(cue);
        }
        advance(&mut app, 50);
        if modes.last() != Some(&mode(&app, unit)) {
            modes.push(mode(&app, unit));
        }
    }
    modes
}

const FAR: MoveFlags =
    MoveFlags::from_bits(move_flags::FALLING.bits() | move_flags::FALLING_FAR.bits());
const FALLS: Mode = Mode::Looping(Special::Fall);
const LANDS: Mode = Mode::Land { id: 39 };

/// A unit dropped 20 yd: its own step lands it at about 1490 ms.
fn dropped() -> (u32, u32, RelayMove) {
    let mv = relayed(RelayVerb::Heartbeat, FAR, [0.0, 0.0, 20.0], Some(50));
    (0, 50, mv)
}

/// A heartbeat that still says the unit falls, behind its own landing, plays nothing, and the
/// landing packet behind it lands it no second time: a heartbeat picks no base (`0x73ef11`) and the
/// landing anim already playing plays on (`0x738000`). Queued, and taken at once.
#[test]
fn a_falling_heartbeat_behind_the_units_own_landing_plays_no_second_landing() {
    let falls = || relayed(RelayVerb::Heartbeat, FAR, [0.0, 0.0, 2.0], Some(1350));
    let lands = || relayed(RelayVerb::Status, MoveFlags::empty(), [0.0; 3], None);
    for (how, arrives, fires) in [
        ("queued", 1500, [1600, 1700]),
        ("the heartbeat taken at once", 1550, [1400, 1650]),
        ("both taken at once", 1550, [1400, 1500]),
    ] {
        let moves = vec![
            dropped(),
            (arrives, fires[0], falls()),
            (arrives, fires[1], lands()),
        ];
        let modes = watch(WatchedBody::standing(1000.0), moves, 2000);
        // A status taken at once re-picks (`0x741096`), which leaves JumpEnd for the gait.
        let after: &[Mode] = if fires[1] <= arrives {
            &[Mode::Gait]
        } else {
            &[]
        };
        assert_eq!(
            modes,
            [&[Mode::Gait, FALLS, LANDS], after].concat(),
            "{how}"
        );
    }
}

/// The unit that does fall again, running off a ledge under its landing anim, falls once it is
/// far (`0x73ad00`) and lands a second time.
#[test]
fn a_second_ledge_under_the_landing_anim_falls_and_lands_again() {
    // Running, then dropped 20 yd: it lands running and carries on to the ledge.
    let runs = relayed(RelayVerb::Pose, move_flags::FORWARD, [0.0; 3], None);
    let flags = FAR | move_flags::FORWARD;
    let mut drop = relayed(RelayVerb::Heartbeat, flags, [0.0, 0.0, 20.0], Some(50));
    drop.jump.as_mut().unwrap().xy_speed = 7.0;
    let on = relayed(
        RelayVerb::Heartbeat,
        move_flags::FORWARD,
        [10.0, 0.0, 0.0],
        None,
    );
    let moves = vec![(0, 50, runs), (0, 100, drop), (1500, 1550, on)];
    let modes = watch(WatchedBody::standing(10.6), moves, 5000);
    let land = Mode::Land { id: 187 };
    assert_eq!(modes, [Mode::Gait, FALLS, land, FALLS, land, Mode::Gait]);
}

/// A jump on the spot with a heartbeat behind the unit's own landing plays one of each.
#[test]
fn a_watched_jump_on_the_spot_lands_once() {
    let up = |verb, z, fall_ms| {
        let mut m = relayed(verb, move_flags::FALLING, [0.0, 0.0, z], Some(fall_ms));
        m.jump.as_mut().unwrap().zspeed = -7.955547;
        m
    };
    let moves = vec![
        (0, 50, up(RelayVerb::Jump, 0.0, 0)),
        (850, 950, up(RelayVerb::Heartbeat, 0.2, 800)),
        (
            850,
            1000,
            relayed(RelayVerb::Status, MoveFlags::empty(), [0.0; 3], None),
        ),
    ];
    let modes = watch(WatchedBody::standing(1000.0), moves, 1500);
    assert_eq!(modes, [Mode::Gait, Mode::Entering(Special::Jump), LANDS],);
}
