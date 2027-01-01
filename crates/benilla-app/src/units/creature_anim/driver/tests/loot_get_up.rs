//! The end of a loot kneel: LootHold (188) and the get-up, LootUp (189), on a model with neither.

use std::collections::HashMap;

use benilla_protocol::field::{FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_MOUNTDISPLAYID};

use super::*;
use crate::windows::loot::LootKneel;

const RUN: u16 = 5;
const LOOT: u16 = 50;
const LOOT_HOLD: u16 = 188;
const LOOT_UP: u16 = 189;
const SIT_DOWN: u16 = 96;
const SIT: u16 = 97;
const LOOTING: u32 = 0x400;
const NO_KNEEL: u32 = 0x1000_0000;

struct Looter {
    app: App,
    unit: Entity,
    nodes: HashMap<u16, u16>,
}

impl Looter {
    /// A unit on 1 s clips, with 12340's Flags and Fallback for the two rows.
    fn new() -> Self {
        let mut app = app();
        app.init_resource::<LootKneel>();
        let catalog = fallback_catalog(&[
            (0, 0, 0),
            (RUN, 0, 0),
            (LOOT, 0, 0),
            (SIT_DOWN, 0, 0),
            (SIT, 0, 0),
            (LOOT_HOLD, LOOT, 0x23),
            (LOOT_UP, LOOT, 0x10),
        ]);
        let clips = [
            (0, true),
            (LOOT, false),
            (RUN, true),
            (SIT_DOWN, false),
            (SIT, true),
        ];
        let (unit, nodes) = spawn_on_clips(&mut app, catalog, &clips);
        app.world_mut()
            .entity_mut(unit)
            .insert(MovementState::default());
        app.update();
        Self { app, unit, nodes }
    }

    fn flags(&mut self, flags: u32) {
        let store = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_FLAGS, flags),
        ]));
        self.app.world_mut().entity_mut(self.unit).insert(store);
    }

    fn kneels() -> Self {
        let mut looter = Self::new();
        looter.flags(LOOTING);
        looter.app.update();
        assert_eq!(looter.gait(), Some(LOOT));
        for _ in 0..3 {
            advance(&mut looter.app, 16);
            assert_eq!(looter.gait(), Some(LOOT), "still on its way down");
        }
        looter
    }

    /// Past the kneel's end, on LootHold.
    fn holds() -> Self {
        let mut looter = Self::kneels();
        looter.run_out();
        assert_eq!(looter.gait(), Some(LOOT_HOLD));
        looter
    }

    fn run_out(&mut self) {
        advance(&mut self.app, 1100);
        self.app.update();
    }

    fn gait(&self) -> Option<u16> {
        gait_of(&self.app, self.unit)
    }

    /// Loot's rate and time, as bone 0 plays it.
    fn loot_clip(&self) -> (f32, f32) {
        speed_and_time(&self.app, self.unit, self.nodes[&LOOT]).expect("Loot plays")
    }
}

#[test]
fn another_unit_holds_the_kneel_then_gets_up_backwards() {
    let mut looter = Looter::holds();
    let (rate, at) = looter.loot_clip();
    assert!(rate == 0.0 && at > 0.9, "held at Loot's end ({rate}, {at})");
    looter.run_out();
    assert_eq!(looter.gait(), Some(LOOT_HOLD), "and stays there");

    looter.flags(0);
    looter.app.update();
    assert_eq!(looter.gait(), Some(LOOT_UP));
    let (rate, at) = looter.loot_clip();
    assert!(
        rate < 0.0 && at > 0.9,
        "Loot from its end, backwards ({rate}, {at})"
    );
    advance(&mut looter.app, 500);
    assert_eq!(looter.gait(), Some(LOOT_UP));
    assert!(looter.loot_clip().1 < 0.6, "on its way back");
    looter.run_out();
    assert_eq!(looter.gait(), Some(0), "then Stand");
}

#[test]
fn a_kneel_still_on_its_way_down_gets_no_get_up() {
    let mut looter = Looter::kneels();
    looter.flags(0);
    looter.app.update();
    assert_eq!(looter.gait(), Some(0));
}

#[test]
fn movement_a_mount_and_a_suppressed_kneel_get_no_get_up() {
    let mut moving = Looter::holds();
    moving.flags(0);
    moving
        .app
        .world_mut()
        .entity_mut(moving.unit)
        .insert(MovementState {
            speed: 7.0,
            flags: move_flags::FORWARD,
            ..Default::default()
        });
    moving.app.update();
    assert_eq!(moving.gait(), Some(RUN));

    let mut mounted = Looter::holds();
    let store = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
        (FIELD_UNIT_HEALTH, 100),
        (FIELD_UNIT_MOUNTDISPLAYID, 14_338),
    ]));
    mounted
        .app
        .world_mut()
        .entity_mut(mounted.unit)
        .insert(store);
    mounted.app.update();
    assert_ne!(mounted.gait(), Some(LOOT_UP));

    let mut suppressed = Looter::holds();
    suppressed.flags(NO_KNEEL);
    suppressed.app.update();
    assert_eq!(suppressed.gait(), Some(0));
}

#[test]
fn a_unit_sitting_down_as_it_stops_looting_gets_up_first() {
    let mut looter = Looter::holds();
    looter.flags(0);
    looter
        .app
        .world_mut()
        .entity_mut(looter.unit)
        .insert(MovementState {
            stand_state: 1,
            ..Default::default()
        });
    looter.app.update();
    assert_eq!(looter.gait(), Some(LOOT_UP));
}

/// Our own kneel needs the loot target (`0x7222d2`), which ends with the looting.
#[test]
fn our_own_unit_holds_the_kneel_and_never_gets_up() {
    let mut looter = Looter::new();
    looter
        .app
        .world_mut()
        .entity_mut(looter.unit)
        .insert(benilla_session::net::SelfPlayer);
    let loot = |looter: &mut Looter, on: bool| {
        looter.app.world_mut().resource_mut::<LootKneel>().0 = on;
        crate::units::creature_anim::repick_ours(looter.app.world_mut());
        looter.app.update();
    };
    loot(&mut looter, true);
    assert_eq!(looter.gait(), Some(LOOT));
    looter.run_out();
    assert_eq!(looter.gait(), Some(LOOT_HOLD));
    loot(&mut looter, false);
    assert_eq!(looter.gait(), Some(0));
}
