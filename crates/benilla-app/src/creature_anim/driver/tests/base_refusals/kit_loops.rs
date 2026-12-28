//! A state kit's anim on a unit in a pose's loop, in the air or in a swing there, as its effect arrives
//! and leaves.

use super::*;
use crate::creature_anim::{KitRepick, Special};

/// A looping state kit anim, one of one pass, and another looping one.
const STUN: u16 = 14;
const ONE_PASS: u16 = 15;
const OTHER: u16 = 52;

const FAR: MoveFlags =
    MoveFlags::from_bits(move_flags::FALLING.bits() | move_flags::FALLING_FAR.bits());

fn rig() -> Rig {
    Rig::with_clips(
        &[
            &POSES[..],
            &[
                (STUN, 1.0, true),
                (ONE_PASS, 1.0, false),
                (OTHER, 1.0, true),
            ],
        ]
        .concat(),
    )
}

/// The unit sits, sleeps or kneels, on its way down.
fn goes_down(rig: &mut Rig, stand: u8) {
    rig.stands(stand);
    assert!(matches!(rig.drv().mode, Mode::Entering(Special::Pose(_))));
}

/// A jump under way.
fn jump() -> MovementState {
    MovementState {
        flags: move_flags::FALLING,
        speed: 7.0,
        vertical_speed: 7.0,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    }
}

/// A landing kept for a loading model (`0x7395a6`) plays through once at the load, then Stand.
#[test]
fn a_landing_kept_for_the_load_ends_in_stand() {
    let mut rig = rig();
    rig.insert(jump());
    rig.app
        .world_mut()
        .entity_mut(rig.unit)
        .insert(crate::creature_anim::ModelAsked::now())
        .remove::<(AnimDriver, AnimationPlayer, AnimationTransitions)>();
    rig.insert(MovementState::default());
    rig.insert((
        AnimDriver::default(),
        AnimationPlayer::default(),
        AnimationTransitions::new(),
    ));
    assert_eq!(rig.base(), Some(39));
    rig.run(200);
    assert_eq!(rig.base(), Some(39), "under way");
    rig.run(500);
    assert_eq!(rig.base(), Some(STAND), "its end");
    stays(&mut rig, STAND, "once");
}

/// The unit plays `id` and goes on playing it past every loop's end.
fn stays(rig: &mut Rig, id: u16, what: &str) {
    assert_eq!(rig.base(), Some(id), "{what}");
    rig.run(2300);
    assert_eq!(rig.base(), Some(id), "{what}, past its loops");
    let node = main_node(&rig.app, rig.unit).unwrap();
    let player = rig.app.world().get::<AnimationPlayer>(rig.unit).unwrap();
    assert!(!player.animation(node).unwrap().is_finished(), "{what}");
}

/// A state kit's effect re-picks the pose's loop as it arrives (`0x73b34b`), its anim taking the loop's
/// place (`0x738db0`), and as it leaves (`0x73c20b`), each at once (`0x738000`); the loop's own end asks
/// for the loop again through what is live (`0x73b60c`, `0x73b62a`, `0x73b712`).
#[test]
fn a_state_kit_takes_a_pose_loop_and_gives_it_back() {
    for (stand, held, _) in WAYS_UP {
        let mut rig = rig();
        goes_down(&mut rig, stand);
        rig.run(1300);
        assert_eq!(rig.base(), Some(held));
        for kit in [STUN, ONE_PASS] {
            rig.insert(state_kit(kit, 0));
            stays(&mut rig, kit, "arrives");
            rig.ends_kit();
            rig.app.update();
            stays(&mut rig, held, "leaves");
        }
        assert_eq!(rig.drv().mode, Mode::Looping(Special::Pose(stand)));
        // One for another.
        rig.insert(state_kit(STUN, 0));
        rig.insert(state_kit(OTHER, 0));
        stays(&mut rig, OTHER, "one for another");
    }
}

/// A pose's re-pick for its own loop, or for the state kit's anim in its place, leaves it on its clock
/// in its first pass and starts it again past that (`0x738000`).
#[test]
fn a_re_pick_of_a_running_pose_loop_keeps_its_time() {
    for (stand, held, _) in WAYS_UP {
        let mut rig = rig();
        rig.replays(held, 5);
        rig.replays(STUN, 5);
        goes_down(&mut rig, stand);
        rig.run(1300);
        rig.insert(state_kit(STUN, 0));
        for id in [STUN, held] {
            assert_eq!(rig.base(), Some(id));
            advance(&mut rig.app, 500);
            rig.packet(ALWAYS, ());
            rig.app.update();
            assert!(base_time(&rig) > 0.4, "{id} runs on");
            advance(&mut rig.app, 700);
            rig.packet(ALWAYS, ());
            rig.app.update();
            assert!(base_time(&rig) < 0.1, "{id} starts again");
            assert_eq!(rig.base(), Some(id));
            rig.ends_kit();
            rig.app.update();
        }
    }
}

/// A kit play whose anim is not the one running re-picks (`0x73b34b`) though no effect of it takes the
/// base: the pose's loop past its first pass starts again (`0x738000`).
#[test]
fn a_kits_re_pick_reaches_a_pose_loop() {
    let mut rig = rig();
    rig.replays(SIT, 5);
    goes_down(&mut rig, 1);
    rig.run(1300);
    rig.insert(state_kit(STUN, 0));
    rig.ends_kit();
    rig.app.update();
    advance(&mut rig.app, 1200);
    let entity = rig.unit;
    rig.app
        .world_mut()
        .write_message(crate::creature_anim::BaseAnimRecompute {
            entity,
            anim_id: STUN,
            play: Default::default(),
        });
    rig.app.update();
    rig.app.update();
    assert_eq!(rig.base(), Some(SIT));
    assert!(base_time(&rig) < 0.1);
}

/// A state kit that arrives on the way down takes the base at once (`0x73b34b`), and once it is gone the
/// loop is picked and no way down (`0x71e23f`, `0x71e258`, `0x71e29a`).
#[test]
fn a_state_kit_on_the_way_down_gives_way_to_the_loop() {
    for (stand, held, _) in WAYS_UP {
        for ms in [100, 2300] {
            let mut rig = rig();
            goes_down(&mut rig, stand);
            rig.run(200);
            rig.insert(state_kit(STUN, 0));
            assert_eq!(rig.base(), Some(STUN));
            rig.run(ms);
            assert_eq!(rig.base(), Some(STUN));
            rig.ends_kit();
            rig.app.update();
            stays(&mut rig, held, "after the kit");
        }
        // One that sits down under its kit.
        let mut rig = rig();
        rig.insert(state_kit(STUN, 0));
        rig.stands(stand);
        stays(&mut rig, STUN, "under the kit");
        rig.ends_kit();
        rig.app.update();
        stays(&mut rig, held, "after the kit");
    }
}

/// A unit created in its pose under a state kit plays the kit's anim (`0x738db0`) and its loop once the
/// kit is gone (`0x73c20b`).
#[test]
fn a_fresh_sitter_under_a_state_kit_sits_as_it_leaves() {
    for kit in [STUN, ONE_PASS] {
        let mut app = app();
        // Birth would have the first pass.
        let own = CLIPS.iter().copied().filter(|c| c.0 != BIRTH);
        let rows: Vec<_> = own
            .chain([(STUN, 1.0, true), (ONE_PASS, 1.0, false)])
            .collect();
        let (unit, nodes) = spawn_timed(&mut app, &rows);
        app.world_mut().entity_mut(unit).insert((
            unit_in(1),
            state_kit(kit, 0),
            crate::net::FreshSpawn,
        ));
        app.update();
        let mut rig = Rig {
            app,
            unit,
            nodes,
            seq: 0,
        };
        stays(&mut rig, kit, "created");
        assert_eq!(rig.drv().mode, Mode::Looping(Special::Pose(1)));
        rig.ends_kit();
        rig.app.update();
        stays(&mut rig, SIT, "after the kit");
    }
}

/// The fall stage reads the base's anim (`0x724239`): over a running Fall 40 it picks none (`0x724250`),
/// so a state kit waits for that loop's end, which plays 40 through it (`0x73b6eb`), and over the kit's
/// it picks 40 (`0x724266`), at once as the effect leaves.
#[test]
fn a_state_kit_in_a_fall_waits_for_the_loops_end_and_leaves_at_once() {
    for kit in [STUN, ONE_PASS] {
        let mut rig = rig();
        rig.moves(FAR);
        assert_eq!(rig.base(), Some(FALL));
        rig.run(300);
        rig.insert(state_kit(kit, 0));
        rig.run(300);
        assert_eq!(rig.base(), Some(FALL), "airborne, so no pick");
        rig.run(700);
        stays(&mut rig, kit, "the loop's end");
        rig.ends_kit();
        rig.app.update();
        stays(&mut rig, FALL, "after the kit");
        rig.moves(MoveFlags::empty());
        rig.run(1000);
        assert_eq!(rig.base(), Some(STAND), "lands");
    }
}

/// A stand state changed in the air re-picks over Fall 40 and leaves it (`0x73f1ad`, `0x724250`), and a
/// new model takes the old one's again (`0x73e765`): its end plays 40 through the state kit all the same
/// (`0x73b6eb`), and the effect's leaving picks 40 at once (`0x724266`).
#[test]
fn a_state_kit_takes_a_fall_a_re_pick_left() {
    for kit in [STUN, ONE_PASS] {
        for swapped in [false, true] {
            let mut rig = rig();
            rig.stands(1);
            rig.run(1300);
            let falling = MovementState {
                flags: FAR,
                speed: 7.0,
                stand_state: 1,
                ..Default::default()
            };
            rig.insert(falling);
            assert_eq!(rig.base(), Some(FALL));
            rig.run(300);
            rig.insert(MovementState {
                stand_state: 0,
                ..falling
            });
            if swapped {
                rig.insert((
                    AnimDriver::default(),
                    AnimationTransitions::new(),
                    AnimationPlayer::default(),
                    crate::creature_anim::SwapReplay {
                        restart: None,
                        torso: Some(FALL),
                    },
                ));
            }
            stays(&mut rig, FALL, "falls on");
            assert_eq!(rig.drv().mode, Mode::Gait);
            for _ in 0..2 {
                rig.insert(state_kit(kit, 0));
                assert_eq!(rig.base(), Some(FALL), "airborne, so no pick");
                rig.run(1000);
                stays(&mut rig, kit, "the loop's end");
                rig.ends_kit();
                rig.app.update();
                stays(&mut rig, FALL, "after the kit");
            }
            rig.moves(MoveFlags::empty());
            assert_eq!(rig.base(), Some(39), "lands");
        }
    }
    // The old anim's play goes through the kit too (`0x738db0`).
    let mut rig = rig();
    rig.moves(FAR);
    rig.insert(state_kit(STUN, 0));
    assert_eq!(rig.base(), Some(FALL));
    rig.insert((
        AnimDriver::default(),
        AnimationTransitions::new(),
        AnimationPlayer::default(),
        crate::creature_anim::SwapReplay {
            restart: None,
            torso: Some(FALL),
        },
    ));
    stays(&mut rig, STUN, "the new model");
}

/// The fall stage reads the id asked for (`0x724239`): over the anim a model without a Fall 40 fell back
/// to, a re-pick in the air picks none.
#[test]
fn a_re_pick_over_a_falls_fallback_leaves_it() {
    let mut rig = rig();
    let mut e = rig.app.world_mut().entity_mut(rig.unit);
    let clips = &mut e.get_mut::<ModelAnimations>().unwrap().clips;
    clips.retain(|c| c.anim_id != FALL);
    let falling = MovementState {
        flags: FAR,
        stand_state: 1,
        ..Default::default()
    };
    rig.insert(falling);
    assert_eq!(rig.base(), Some(STAND));
    assert_eq!(rig.drv().arm.asked_base(), Some(FALL));
    advance(&mut rig.app, 500);
    rig.insert(MovementState {
        stand_state: 0,
        ..falling
    });
    rig.app.update();
    assert_eq!(rig.drv().gait, Some(FALL));
    assert!(base_time(&rig) > 0.4, "it plays on");
}

/// A jump's start that a re-pick left goes into the loop at its end (`0x73b6d3`), through a state kit too.
#[test]
fn a_jump_a_re_pick_left_loops_through_a_state_kit() {
    for kit in [None, Some(STUN)] {
        let mut rig = rig();
        rig.insert(jump());
        assert_eq!(rig.base(), Some(37));
        rig.insert(MovementState {
            stand_state: 1,
            ..jump()
        });
        assert_eq!((rig.base(), rig.drv().mode), (Some(37), Mode::Gait));
        if let Some(kit) = kit {
            rig.insert(state_kit(kit, 0));
            assert_eq!(rig.base(), Some(37), "airborne, so no pick");
        }
        rig.run(600);
        stays(&mut rig, kit.unwrap_or(38), "the start's end");
    }
}

/// A silent landing (`0x73d345`) leaves Fall 40 looping to the next event (`0x73b6eb`), a state kit's
/// play among them (`0x73b34b`); a flyer's is picked anew (`0x73ee9f`).
#[test]
fn a_fall_a_silent_landing_left_loops_to_the_next_event() {
    use crate::creature_anim::move_event::{Found, Landed};
    use crate::net::MoveEventCue;
    for flies in [false, true] {
        let mut rig = rig();
        rig.app.insert_resource(Mover(false));
        let falling = MovementState {
            flags: move_flags::FALLING,
            air: Some(crate::creature_anim::AirState {
                falls: true,
                gravity_off: false,
            }),
            ..Default::default()
        };
        let event = MoveEventCue::next();
        rig.insert((falling, event));
        rig.app.update();
        assert_eq!(rig.base(), Some(FALL));
        let landed = Some(Landed {
            stamp: MoveEventCue::stamp(),
            ..Default::default()
        });
        let found = Found {
            landed,
            ..Default::default()
        };
        rig.insert((MovementState::default(), MoveEventCue(event.0, found)));
        stays(&mut rig, FALL, "landed");
        if flies {
            rig.insert(MovementState {
                flags: move_flags::FLYING,
                ..Default::default()
            });
            assert_eq!(rig.base(), Some(FALL), "no event");
            rig.run(1100);
            assert_ne!(rig.base(), Some(FALL), "flies");
            continue;
        }
        rig.insert(state_kit(STUN, 0));
        rig.run(300);
        assert_eq!(rig.base(), Some(STUN), "a kit re-picks on the ground");
        rig.ends_kit();
        rig.app.update();
        assert_eq!(rig.base(), Some(STAND));
    }
}

/// A jump taken under a state kit has the kit's anim, no airborne one, so its leaving picks Fall 40 and
/// not the jump's loop (`0x724266`).
#[test]
fn a_state_kit_that_leaves_in_a_jump_leaves_a_fall() {
    for ms in [100, 1500] {
        let mut rig = rig();
        rig.insert(state_kit(STUN, 0));
        rig.insert(jump());
        rig.run(ms);
        assert_eq!(rig.base(), Some(STUN));
        rig.ends_kit();
        rig.app.update();
        stays(&mut rig, FALL, "after the kit");
        rig.moves(MoveFlags::empty());
        assert_eq!(rig.base(), Some(39), "and it lands");
    }
}

/// A one-shot in the air or in a pose plays a state kit's looping anim; the effect's leaving ends it at
/// once (`0x73c20b`), for Fall 40 or the pose's loop.
#[test]
fn a_swing_under_a_state_kit_gives_way_to_what_is_under_it() {
    type Arrange = fn(&mut Rig);
    let cases: [(Arrange, u16); 4] = [
        (|rig| rig.moves(FAR), FALL),
        (|rig| rig.insert(jump()), FALL),
        (|rig| rig.stands(1), SIT),
        (|_| (), STAND),
    ];
    for (n, (arrange, under)) in cases.into_iter().enumerate() {
        for ms in [100, 2300] {
            let mut rig = rig();
            rig.drv_mut().arm.set_display(Some(1), |_| true);
            arrange(&mut rig);
            rig.app
                .world_mut()
                .entity_mut(rig.unit)
                .insert(state_kit(STUN, 0));
            rig.play(WAVE);
            assert_eq!(rig.base(), Some(STUN), "case {n}");
            assert!(matches!(rig.drv().mode, Mode::Swing { .. }));
            rig.run(ms);
            assert_eq!(rig.base(), Some(STUN), "case {n}");
            // The kit's anim ends its passes as any other, for the pick under it (`0x73ba72`).
            let swings = matches!(rig.drv().mode, Mode::Swing { .. });
            assert_eq!(swings, ms == 100, "case {n}");
            rig.ends_kit();
            rig.app.update();
            stays(&mut rig, under, "after the kit");
        }
    }
}

/// A passenger's seat keeps its lower anim, and the kit its torso, through the kit's coming and going.
#[test]
fn a_seated_passenger_keeps_its_seat_under_a_state_kit() {
    let mut rig = rig();
    rig.insert(seated(None));
    rig.stands(1);
    rig.run(300);
    assert_eq!(rig.base(), Some(SIT));
    rig.insert(state_kit(STUN, 0));
    rig.run(2300);
    assert_eq!(rig.base(), Some(SIT));
    rig.ends_kit();
    rig.run(2300);
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(SIT)));
}

/// The two clears that re-pick nothing (`0x6f87da`): the kit's (`0x744bd0`) and the list's (`0x744ac0`).
const QUIET: [fn(&mut AnimKitEffects); 2] =
    [|e| e.clear_kit(1, None, None), |e| e.clear_list(|_| false)];

impl Rig {
    /// The state kit's effect goes by `clear`.
    fn clears(&mut self, clear: fn(&mut AnimKitEffects)) {
        let mut unit = self.app.world_mut().entity_mut(self.unit);
        clear(&mut unit.get_mut::<AnimKitEffects>().unwrap());
        assert!(unit.get::<AnimKitEffects>().unwrap().0.is_empty());
        self.app.update();
    }
}

/// A kit's clear (`0x744cd0`) and the list's (`0x744b62`) leave the running anim alone: it plays on to its
/// own end, which picks what is under it (`0x73ba72`), where the spell's clear re-picks at once
/// (`0x73c20b`).
#[test]
fn only_the_spells_clear_of_a_state_kit_re_picks() {
    type Arrange = fn(&mut Rig);
    let cases: [(&str, Arrange, u16); 7] = [
        ("stand", |_| (), STAND),
        (
            "sit",
            |rig| {
                rig.stands(1);
                rig.run(1300)
            },
            SIT,
        ),
        (
            "the way down",
            |rig| {
                rig.stands(1);
                rig.run(200)
            },
            SIT,
        ),
        (
            "asleep",
            |rig| {
                rig.stands(3);
                rig.run(1300)
            },
            100,
        ),
        (
            "kneeling",
            |rig| {
                rig.stands(8);
                rig.run(1300)
            },
            115,
        ),
        ("a fall", |rig| rig.moves(FAR), FALL),
        ("a jump", |rig| rig.insert(jump()), FALL),
    ];
    for (what, arrange, under) in cases {
        for kit in [STUN, ONE_PASS] {
            for swings in [false, true] {
                let arranged = || {
                    let mut rig = rig();
                    if what == "a jump" {
                        // Its own start is ahead of the kit, which its take-off takes.
                        rig.insert(state_kit(kit, 0));
                        arrange(&mut rig);
                    } else {
                        arrange(&mut rig);
                        rig.insert(state_kit(kit, 0));
                    }
                    if swings {
                        rig.drv_mut().arm.set_display(Some(1), |_| true);
                        rig.play(WAVE);
                        assert!(matches!(rig.drv().mode, Mode::Swing { .. }));
                    } else if what == "a fall" {
                        // It waits for that loop's end.
                        rig.run(1000);
                    }
                    assert_eq!(rig.base(), Some(kit), "{what}");
                    rig
                };
                let told = format!("{what}, kit {kit}, swings {swings}");
                for clear in QUIET {
                    let mut rig = arranged();
                    let at = base_time(&rig);
                    rig.clears(clear);
                    rig.run(200);
                    assert_eq!(rig.base(), Some(kit), "{told}: it plays on");
                    assert!(base_time(&rig) > at, "{told}: on its clock");
                    rig.run(1300);
                    stays(&mut rig, under, &told);
                }
                let mut rig = arranged();
                rig.clears(|e| e.clear_spell(1));
                assert_eq!(rig.base(), Some(under), "{told}: at once");
            }
        }
    }
}

/// An event behind a kit's clear picks what is under its anim at once, as over any other (`0x73ac30`).
#[test]
fn a_re_pick_behind_a_kits_clear_ends_its_anim() {
    for (settle, under) in [(200, SIT), (1300, SIT), (0, STAND)] {
        let mut rig = rig();
        if settle > 0 {
            rig.stands(1);
            rig.run(settle);
        }
        rig.insert(state_kit(STUN, 0));
        rig.clears(QUIET[0]);
        rig.run(100);
        assert_eq!(rig.base(), Some(STUN));
        rig.packet(ALWAYS, ());
        rig.app.update();
        assert_eq!(rig.base(), Some(under), "settle {settle}");
    }
}

/// An older effect under the one a kit's clear dropped takes the base at the next pick alone, and a
/// spell's clear of the older one re-picks too (`0x73c1e7`).
#[test]
fn a_kits_clear_over_an_older_effect_waits_for_the_next_pick() {
    let mut rig = rig();
    let mut older = state_kit(OTHER, 0).0.remove(0);
    (older.spell_id, older.kit_id) = (2, 2);
    let newest = state_kit(STUN, 0).0.remove(0);
    rig.insert(AnimKitEffects::of(vec![newest, older]));
    assert_eq!(rig.base(), Some(STUN));
    let mut effects = rig
        .app
        .world_mut()
        .get_mut::<AnimKitEffects>(rig.unit)
        .unwrap();
    effects.clear_kit(1, None, None);
    rig.app.update();
    rig.run(200);
    assert_eq!(rig.base(), Some(STUN), "it plays on");
    rig.run(1300);
    assert_eq!(
        rig.base(),
        Some(OTHER),
        "its end picks through the older one"
    );
    // The older one's spell cleared under the newer re-picks: a swing's Stun is cut and picked again.
    let mut rig = Rig::with_clips(&[(STUN, 1.0, true), (OTHER, 1.0, true)]);
    rig.insert(AnimKitEffects::of(vec![newest, older]));
    rig.drv_mut().arm.set_display(Some(1), |_| true);
    rig.play(WAVE);
    assert!(matches!(rig.drv().mode, Mode::Swing { .. }));
    let mut effects = rig
        .app
        .world_mut()
        .get_mut::<AnimKitEffects>(rig.unit)
        .unwrap();
    effects.clear_spell(2);
    rig.app.update();
    assert_eq!((rig.base(), rig.drv().mode), (Some(STUN), Mode::Gait));
}

/// A living unit a dying kit laid down gets up as its spell is cleared (`0x73c20b`), and past a kit's or
/// the list's clear at its anim's end, dead no more (`0x73b9e3`), or at the next event.
#[test]
fn a_unit_a_dying_kit_laid_down_lies_on_past_a_quiet_clear() {
    let laid = || {
        let mut rig = rig();
        rig.insert(state_kit(DEAD, 0));
        rig.run(1300);
        assert_eq!(rig.base(), Some(DEAD));
        rig
    };
    for clear in QUIET {
        let mut rig = laid();
        rig.clears(clear);
        rig.run(2300);
        assert_eq!(rig.base(), Some(DEAD), "it lies on");
        rig.run(900);
        assert_eq!(rig.base(), Some(STAND), "to its end");
        let mut rig = laid();
        rig.clears(clear);
        rig.packet(ALWAYS, ());
        rig.app.update();
        rig.app.update();
        assert_eq!(rig.base(), Some(STAND), "an event");
    }
    let mut rig = laid();
    rig.clears(|e| e.clear_spell(1));
    rig.app.update();
    assert_eq!(rig.base(), Some(STAND), "the spell's clear");
}

impl Rig {
    /// A state kit of `anim` is played whose re-pick, if any, stands at `repick` about its effect's add.
    fn plays_state(&mut self, anim: u16, repick: KitRepick) {
        let entity = self.unit;
        let world = self.app.world_mut();
        let effect = state_kit(anim, 0).0.remove(0);
        let mut unit = world.entity_mut(entity);
        let mut effects = unit.entry::<AnimKitEffects>().or_default();
        effects.get_mut().add(effect, repick);
        if repick != KitRepick::None {
            world.write_message(crate::creature_anim::BaseAnimRecompute {
                entity,
                anim_id: anim,
                play: Default::default(),
            });
        }
        self.app.update();
        let mut unit = self.app.world_mut().entity_mut(entity);
        unit.get_mut::<AnimKitEffects>().unwrap().settle();
    }
}

/// A state kit whose anim the torso has already adds its effect and re-picks nothing (`0x73b328`): the
/// base keeps its run, its pose, its way down or its landing until the next event (`0x73ac30`) or its
/// own end (`0x73ba72`).
#[test]
fn a_state_kit_whose_anim_the_torso_has_leaves_the_base_to_its_next_pick() {
    let runs = || {
        let mut rig = rig();
        rig.moves(move_flags::FORWARD);
        rig.play(STUN);
        assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(STUN)));
        rig.plays_state(STUN, KitRepick::None);
        rig.app.update();
        assert_eq!(rig.base(), Some(RUN), "no re-pick");
        rig
    };
    let mut rig = runs();
    rig.packet(ALWAYS, ());
    rig.app.update();
    assert_eq!(rig.base(), Some(STUN), "the next event");
    let mut rig = runs();
    rig.run(500);
    assert_eq!(rig.base(), Some(RUN));
    rig.run(700);
    assert_eq!(rig.base(), Some(STUN), "the loop's end");
    // One that re-picks has the base at once.
    let mut rig = Rig::with_clips(&[(STUN, 1.0, true)]);
    rig.moves(move_flags::FORWARD);
    rig.plays_state(STUN, KitRepick::After);
    assert_eq!(rig.base(), Some(STUN));

    for (stand, held, _) in WAYS_UP {
        for event in [false, true] {
            for down in [false, true] {
                let mut rig = self::rig();
                goes_down(&mut rig, stand);
                rig.run(if down { 200 } else { 1300 });
                let on = rig.base();
                assert_eq!(on == Some(held), !down);
                rig.plays_state(STUN, KitRepick::None);
                rig.run(200);
                assert_eq!(rig.base(), on, "{stand}, down {down}");
                if event {
                    rig.packet(ALWAYS, ());
                    rig.app.update();
                } else {
                    rig.run(900);
                }
                stays(&mut rig, STUN, "then the kit's");
                // The kit's clear leaves it on its clock, as over one that re-picked.
                let at = base_time(&rig);
                rig.clears(QUIET[0]);
                assert_eq!(rig.base(), Some(STUN));
                assert!(base_time(&rig) >= at);
                rig.packet(ALWAYS, ());
                rig.app.update();
                assert_eq!(rig.base(), Some(held));
            }
        }
    }
}

/// An arc's start and JumpEnd play out under a state kit, re-picked or not: the fall stage picks none over
/// an airborne anim (`0x724250`), and the default pick none over JumpEnd (`0x71e36a`).
#[test]
fn a_jumps_start_and_landing_play_out_under_a_state_kit() {
    for repick in [KitRepick::None, KitRepick::After] {
        let mut rig = rig();
        rig.insert(jump());
        assert_eq!(rig.base(), Some(37));
        rig.plays_state(STUN, repick);
        advance(&mut rig.app, 200);
        assert_eq!(rig.base(), Some(37), "{repick:?}");
        rig.run(600);
        assert_eq!(rig.base(), Some(STUN), "{repick:?}");

        let mut rig = self::rig();
        rig.insert(jump());
        rig.run(1000);
        rig.moves(MoveFlags::empty());
        assert_eq!(rig.base(), Some(39));
        rig.plays_state(STUN, repick);
        advance(&mut rig.app, 200);
        assert_eq!(rig.base(), Some(39), "{repick:?}");
        rig.run(600);
        assert_eq!(rig.base(), Some(STUN), "{repick:?}");
    }
}

/// Over the anim of the spell's own cast kit a state kit re-picks ahead of its effect's add (`0x73b34b`,
/// `0x73b3fa`): the base takes the pick without it, and its anim at the next one.
#[test]
fn a_state_kit_over_its_spells_cast_anim_re_picks_without_its_effect() {
    let mut rig = rig();
    goes_down(&mut rig, 1);
    rig.run(1300);
    rig.insert(state_kit(OTHER, 0));
    assert_eq!(rig.base(), Some(OTHER));
    let quiet = QUIET[0];
    rig.clears(quiet);
    assert_eq!(rig.base(), Some(OTHER), "it plays on");
    rig.plays_state(STUN, KitRepick::Before);
    assert_eq!(rig.base(), Some(SIT), "the pick without it");
    rig.run(300);
    assert_eq!(rig.base(), Some(SIT));
    rig.run(1000);
    assert_eq!(rig.base(), Some(STUN), "the loop's end");
}
