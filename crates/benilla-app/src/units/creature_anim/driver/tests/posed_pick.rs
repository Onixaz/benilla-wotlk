//! A re-pick of a sitting, sleeping or kneeling unit asks the stages ahead of the stand state.

use std::collections::HashMap;

use super::*;
use crate::units::creature_anim::select::{Mode, Special};

const READY: u16 = 25;
const CAST: u16 = 51;
const SHUFFLE_LEFT: u16 = 11;
const CHAIR: u16 = 102;

/// Each pose's stand state, way down and loop.
const LYING: [(u32, u16, u16); 3] = [(1, 96, 97), (3, 99, 100), (8, 114, 115)];

struct Posed {
    app: App,
    unit: Entity,
    nodes: HashMap<u16, u16>,
}

impl Posed {
    /// A standing unit on 1 s clips, told to take `stand_state`.
    fn new(stand_state: u32) -> Self {
        let mut app = app();
        let clips = [
            (0, true),
            (SHUFFLE_LEFT, true),
            (READY, true),
            (CAST, true),
            (96, false),
            (97, true),
            (99, false),
            (100, true),
            (114, false),
            (115, true),
            (CHAIR, true),
            (118, false),
        ];
        let rows: Vec<_> = clips.iter().map(|&(id, _)| (id, 0, 0)).collect();
        let (unit, nodes) = spawn_on_clips(&mut app, fallback_catalog(&rows), &clips);
        app.update();
        app.update();
        set_stand_state(&mut app, unit, stand_state);
        app.update();
        Self { app, unit, nodes }
    }

    /// Past the way down.
    fn settled(stand_state: u32) -> Self {
        let mut posed = Self::new(stand_state);
        for _ in 0..3 {
            advance(&mut posed.app, 500);
        }
        posed
    }

    /// A move event which changes nothing else.
    fn event(&mut self) {
        self.app
            .world_mut()
            .entity_mut(self.unit)
            .insert(crate::net::MoveEventCue::next());
        advance(&mut self.app, 16);
    }

    /// A precast's hold, which the next re-pick finds: its start re-picks nothing (`0x73b389`).
    fn cast(&mut self, anim_id: u16) {
        self.app.world_mut().entity_mut(self.unit).insert(CastHold {
            anim_id,
            spell_id: 1,
            ranged: false,
            start_anim: None,
            seq: 1,
            play: Default::default(),
        });
        self.event();
    }

    fn end_cast(&mut self) {
        self.app
            .world_mut()
            .entity_mut(self.unit)
            .remove::<CastHold>();
        advance(&mut self.app, 16);
        advance(&mut self.app, 16);
    }

    fn engage(&mut self) {
        self.app
            .world_mut()
            .entity_mut(self.unit)
            .insert(Engaged(0));
        self.event();
    }

    fn disengage(&mut self) {
        self.app
            .world_mut()
            .entity_mut(self.unit)
            .remove::<Engaged>();
        self.event();
    }

    fn assert_plays(&self, id: u16, why: &str) {
        let player = self.app.world().entity(self.unit).get::<AnimPlayer>();
        let clip = player.unwrap().root().unwrap().current.clip;
        assert_eq!(clip, Some(self.nodes[&id]), "{why}: wants {id}");
    }

    /// How long the base's clip has run.
    fn run_ms(&self) -> i64 {
        let player = self.app.world().entity(self.unit).get::<AnimPlayer>();
        let slot = &player.unwrap().root().unwrap().current;
        slot.run_ms(clock_now(&self.app))
    }

    fn mode(&self) -> Mode {
        driver(&self.app, self.unit).mode
    }
}

/// The stand state and the loop of every pose, the low chair included.
fn poses() -> impl Iterator<Item = (u32, u16)> {
    LYING
        .into_iter()
        .map(|(state, _, looped)| (state, looped))
        .chain([(4, CHAIR)])
}

/// The cast hold is asked before the stand state (`0x7245e2`), and its end finds the pose's loop,
/// the stand state being stored (`0x71e22a`-`0x71e29a`).
#[test]
fn a_cast_hold_takes_a_posed_unit_and_its_end_gives_the_loop() {
    for (state, looped) in poses() {
        let mut posed = Posed::settled(state);
        posed.assert_plays(looped, "posed");
        posed.cast(CAST);
        posed.assert_plays(CAST, "the hold");
        posed.event();
        posed.assert_plays(CAST, "a re-pick under the hold");
        posed.end_cast();
        posed.assert_plays(looped, "straight back, with no way down");
    }
}

/// So is the Ready idle (`0x7245f7`).
#[test]
fn combat_takes_a_posed_unit_and_its_end_gives_the_loop() {
    for (state, looped) in poses() {
        let mut posed = Posed::settled(state);
        posed.engage();
        posed.assert_plays(READY, "the Ready idle");
        posed.disengage();
        posed.assert_plays(looped, "straight back");
    }
}

#[test]
fn a_cast_hold_or_combat_takes_a_unit_on_its_way_down() {
    for (state, down, looped) in LYING {
        let mut posed = Posed::new(state);
        posed.assert_plays(down, "the way down");
        posed.cast(CAST);
        posed.assert_plays(CAST, "the hold");
        posed.end_cast();
        posed.assert_plays(looped, "the loop");

        let mut posed = Posed::new(state);
        posed.engage();
        posed.assert_plays(READY, "the Ready idle");
    }
}

/// A one-shot's end re-picks (`0x73ba72`), which an engaged unit's Ready idle claims.
#[test]
fn a_one_shots_end_over_a_pose_gives_the_ready_idle_in_combat() {
    for (state, _, _) in LYING {
        let mut posed = Posed::settled(state);
        posed
            .app
            .world_mut()
            .entity_mut(posed.unit)
            .insert(Engaged(0));
        posed.app.world_mut().write_message(EmoteAnim {
            entity: posed.unit,
            anim_id: 118,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        advance(&mut posed.app, 16);
        posed.assert_plays(118, "the one-shot");
        for _ in 0..4 {
            advance(&mut posed.app, 500);
        }
        posed.assert_plays(READY, "its end");
    }
}

/// The shuffle is asked before the stand state too (`0x72460b`).
#[test]
fn a_turn_takes_a_posed_unit_and_its_stop_gives_the_loop() {
    for (state, looped) in poses() {
        let mut posed = Posed::settled(state);
        let turn = |posed: &mut Posed, flags| {
            posed
                .app
                .world_mut()
                .entity_mut(posed.unit)
                .insert(MovementState {
                    flags,
                    stand_state: state as u8,
                    ..Default::default()
                });
            advance(&mut posed.app, 16);
        };
        turn(&mut posed, move_flags::LEFT);
        posed.assert_plays(SHUFFLE_LEFT, "the shuffle");
        turn(&mut posed, MoveFlags::default());
        posed.assert_plays(looped, "the turn's stop");
    }
}

/// Sleep's and kneel's stage gives the loop once the stand state is stored (`0x71e24d`,
/// `0x71e28f`); a sit keeps its 96 while that plays (`0x71e23a`).
#[test]
fn a_move_event_on_the_way_down_starts_a_lying_loop_and_keeps_a_sits_way_down() {
    for (state, down, looped) in LYING {
        let mut posed = Posed::new(state);
        advance(&mut posed.app, 300);
        posed.event();
        if state == 1 {
            posed.assert_plays(down, "the sit's way down");
            assert!(posed.run_ms() >= 300, "not started over");
        } else {
            posed.assert_plays(looped, "the loop");
            assert_eq!(posed.mode(), Mode::Looping(Special::Pose(state as u8)));
        }
    }
}

#[test]
fn a_re_pick_with_nothing_ahead_of_the_pose_leaves_its_loop_running() {
    for (state, looped) in poses() {
        let mut posed = Posed::settled(state);
        advance(&mut posed.app, 300);
        let before = posed.run_ms();
        posed.event();
        posed.assert_plays(looped, "the loop");
        assert!(posed.run_ms() > before, "not started over");
    }
}

/// A hold with no anim claims nothing (`0x722597`).
#[test]
fn a_hold_with_no_anim_leaves_the_pose() {
    for (state, looped) in poses() {
        let mut posed = Posed::settled(state);
        posed.cast(0);
        posed.assert_plays(looped, "the loop");
    }
}
