//! The base play's refusals and the kit latch, through [`super::drive_animations`].

use super::super::super::{AnimKitEffects, AnimPlayFlags, BaseRearm};
use super::*;
use crate::vehicle::SeatPose;

const STAND: u16 = 0;
const DEATH: u16 = 1;
const DEAD: u16 = 6;
const RUN: u16 = 5;
const FALL: u16 = 40;
const SWIM_IDLE: u16 = 41;
const EAT: u16 = 61;
/// Eat's torso variant, a row of its own so that it runs on the clock.
const EAT_TORSO: u16 = 500;
const HOLD: u16 = 51;
const MELEE: u16 = 17;
const KICK: u16 = 95;
const CAST: u16 = 32;
const RELEASE: u16 = 53;
const WAVE: u16 = 67;
const CHEER: u16 = 68;
const SIT: u16 = 97;
const MOUNT: u16 = 91;
const KNOCKDOWN: u16 = 121;
const BIRTH: u16 = 127;
const DROWN: u16 = 131;
const SEAT_TORSO: u16 = 140;
const LIFT_OFF: u16 = 192;
const LAND: u16 = 200;
const SUBMERGE: u16 = 201;
const SUBMERGED: u16 = 202;
const FLY_DEATH: u16 = 230;
const TO_FLY: u16 = 458;
const TO_HOVER: u16 = 459;
const TO_GROUND: u16 = 460;

/// The kits' and gaits' clips; the locking ones last two seconds.
const CLIPS: [(u16, f32, bool); 36] = [
    (STAND, 4.0, true),
    (DEATH, 1.0, false),
    (DEAD, 4.0, true),
    (RUN, 1.0, true),
    (8, 0.5, false),
    (16, 1.0, false),
    (37, 0.5, false),
    (38, 1.0, true),
    (39, 0.5, false),
    (FALL, 1.0, true),
    (SWIM_IDLE, 1.0, true),
    (EAT, 1.0, true),
    (EAT_TORSO, 1.0, true),
    (HOLD, 1.0, true),
    (MELEE, 1.0, false),
    (CAST, 1.0, false),
    (RELEASE, 1.0, false),
    (KICK, 1.0, false),
    (WAVE, 1.0, false),
    (CHEER, 1.0, false),
    (96, 1.0, false),
    (SIT, 1.0, true),
    (98, 1.0, false),
    (MOUNT, 2.0, true),
    (KNOCKDOWN, 2.0, false),
    (BIRTH, 1.0, false),
    (DROWN, 1.0, false),
    (SEAT_TORSO, 1.0, true),
    (LIFT_OFF, 2.0, false),
    (LAND, 2.0, false),
    (SUBMERGE, 1.0, false),
    (SUBMERGED, 1.0, true),
    (FLY_DEATH, 1.0, false),
    (TO_FLY, 2.0, false),
    (TO_HOVER, 2.0, false),
    (TO_GROUND, 2.0, false),
];

/// A standing unit of [`CLIPS`], each with a torso variant, on a clock that plays them out.
struct Rig {
    app: App,
    unit: Entity,
    nodes: std::collections::HashMap<u16, AnimationNodeIndex>,
    seq: u64,
}

impl Rig {
    fn new() -> Self {
        let mut app = app();
        let (unit, nodes) = spawn_timed(&mut app, &CLIPS);
        let mut e = app.world_mut().entity_mut(unit);
        for c in &mut e.get_mut::<ModelAnimations>().unwrap().clips {
            c.upper_node = Some(match c.anim_id {
                EAT => nodes[&EAT_TORSO],
                _ => AnimationNodeIndex::new(c.node.index() + 40),
            });
        }
        e.insert(MovementState::default());
        app.update();
        let rig = Self {
            app,
            unit,
            nodes,
            seq: 0,
        };
        assert_eq!(rig.base(), Some(STAND));
        rig
    }

    /// A unit whose model row carries the whole-body flag, or not.
    fn with_flag(whole_body: bool) -> Self {
        let mut rig = Self::new();
        rig.drv_mut().arm.set_display(Some(1), |_| whole_body);
        rig
    }

    /// The anim bone 0 holds.
    fn base(&self) -> Option<u16> {
        let node = main_node(&self.app, self.unit)?;
        self.nodes.iter().find(|n| *n.1 == node).map(|n| *n.0)
    }

    fn torso(&self) -> Option<u16> {
        self.drv().overlay.map(|ov| ov.id)
    }

    fn drv(&self) -> &AnimDriver {
        driver(&self.app, self.unit)
    }

    fn drv_mut(&mut self) -> Mut<'_, AnimDriver> {
        self.app
            .world_mut()
            .entity_mut(self.unit)
            .into_mut::<AnimDriver>()
            .unwrap()
    }

    /// A kit's anim, to be played in the next frame.
    fn queue(&mut self, anim_id: u16, latches: bool) {
        self.seq += 1;
        self.app.world_mut().write_message(EmoteAnim {
            entity: self.unit,
            anim_id,
            seq: self.seq,
            via_player: false,
            play: AnimPlayFlags(if latches { AnimPlayFlags::LATCHES } else { 0 }),
        });
    }

    fn play(&mut self, anim_id: u16) {
        self.queue(anim_id, false);
        self.app.update();
    }

    fn insert(&mut self, bundle: impl Bundle) {
        self.app.world_mut().entity_mut(self.unit).insert(bundle);
        self.app.update();
    }

    fn moves(&mut self, flags: MoveFlags) {
        self.insert(MovementState {
            flags,
            speed: 7.0,
            ..Default::default()
        });
    }

    /// Runs `ms` in tenths of a second and two frames to settle.
    fn run(&mut self, ms: u64) {
        for _ in 0..ms / 100 {
            advance(&mut self.app, 100);
        }
        self.app.update();
        self.app.update();
    }
}

fn main_node(app: &App, unit: Entity) -> Option<AnimationNodeIndex> {
    app.world()
        .entity(unit)
        .get::<AnimationTransitions>()
        .unwrap()
        .get_main_animation()
}

fn hold(anim_id: u16) -> CastHold {
    CastHold {
        ranged: false,
        start_anim: None,
        seq: 0,
        play: Default::default(),
        anim_id,
        spell_id: 20793,
    }
}

/// `0x7386a1`-`0x7386c1`: under a Knockdown, a LiftOff or a Land a kit's plain anim is refused and
/// a death or birth one plays, by its BehaviorID; the cut anim's lock goes with it (`0x73bd3c`,
/// `0x73bd4b`), so a plain anim plays next.
#[test]
fn a_knockdown_or_a_taxi_anim_lets_in_only_a_death_or_a_birth() {
    for lock in [KNOCKDOWN, LIFT_OFF, LAND] {
        for plain in [WAVE, MELEE, CAST, 38] {
            let mut rig = Rig::new();
            rig.play(lock);
            rig.play(plain);
            assert_eq!(rig.base(), Some(lock), "{plain} over {lock}");
        }
        for exempt in [DEATH, DEAD, DROWN, FLY_DEATH, BIRTH, SUBMERGE, SUBMERGED] {
            let mut rig = Rig::new();
            rig.play(lock);
            rig.play(exempt);
            assert_eq!(rig.base(), Some(exempt), "{exempt} over {lock}");
            rig.play(WAVE);
            assert_eq!(rig.base(), Some(WAVE), "{lock} went with its cut");
        }
    }
}

/// `0x7386c7`-`0x7386cd`: a tier transition lets nothing in, a death or a birth neither, until its
/// end (`0x73bdcd`).
#[test]
fn a_tier_transition_lets_nothing_in_until_it_ends() {
    for lock in [TO_FLY, TO_HOVER, TO_GROUND] {
        for id in [WAVE, DEATH, FLY_DEATH, BIRTH, SUBMERGE, SUBMERGED] {
            let mut rig = Rig::new();
            rig.play(lock);
            rig.play(id);
            assert_eq!(rig.base(), Some(lock), "{id} over {lock}");
            rig.run(2000);
            assert_eq!(rig.base(), Some(STAND), "{lock} over");
            rig.play(id);
            assert_eq!(rig.base(), Some(id), "{id} after {lock}");
        }
    }
}

/// `0x7386d3`-`0x7386f3`, `0x738163`: a whole-body model's melee or cast anim refuses a plain one
/// and lets a death or a birth in; an ordinary model's refuses nothing, and no other anim locks.
#[test]
fn a_whole_body_swing_or_cast_lets_in_only_a_death_or_a_birth() {
    for lock in [MELEE, KICK, CAST, RELEASE] {
        for (id, whole_body, plays) in [
            (WAVE, true, false),
            (WAVE, false, true),
            (DEATH, true, true),
            (FLY_DEATH, true, true),
            (BIRTH, true, true),
            (SUBMERGED, true, true),
        ] {
            let mut rig = Rig::with_flag(whole_body);
            rig.play(lock);
            assert_eq!(rig.base(), Some(lock), "{lock}, whole body {whole_body}");
            rig.play(id);
            assert_eq!(
                rig.base(),
                Some(if plays { id } else { lock }),
                "{id} over {lock}, whole body {whole_body}"
            );
        }
    }
    let mut rig = Rig::with_flag(true);
    rig.play(CHEER);
    rig.play(WAVE);
    assert_eq!(rig.base(), Some(WAVE), "an emote takes no lock");
}

/// `0x72db73`-`0x72db85`, `0x73e6dc`-`0x73e6f8`: the display's own model row gives the whole-body
/// flag, and a change of display drops the lock and reads the new row.
#[test]
fn the_displays_model_row_gives_the_flag_and_a_new_display_drops_the_lock() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let cat = benilla_formats::load_creature_catalog(&mut chain).expect("creature catalog");
    let whole = (1..40_000)
        .find(|&d| cat.plays_whole_body(d))
        .expect("a model with the flag");
    let shown = |display_id| crate::net::NetEntity {
        kind: benilla_protocol::EntityKind::Unit,
        display_id: Some(display_id),
        scale: 1.0,
    };
    let mut rig = Rig::new();
    rig.app
        .insert_resource(crate::entities::Creatures::from_catalog(cat));
    rig.insert(shown(whole));
    rig.queue(MELEE, true);
    rig.app.update();
    rig.play(WAVE);
    assert_eq!(rig.base(), Some(MELEE), "display {whole} locks its swing");
    assert_eq!(rig.drv().special_idle(), Some(MELEE));
    rig.insert(shown(49));
    assert_eq!(rig.drv().special_idle(), None, "the latch goes (0x73e702)");
    rig.play(WAVE);
    assert_eq!(rig.base(), Some(WAVE), "HumanMale does not");
}

/// `0x7386d3` is ahead of `0x7387bc`: a second swing on a locked whole-body model neither speeds the
/// first up nor waits behind it, as it does on an ordinary model.
#[test]
fn a_second_swing_on_a_locked_model_is_dropped_not_parked() {
    for whole_body in [true, false] {
        let mut rig = Rig::with_flag(whole_body);
        rig.play(MELEE);
        rig.play(KICK);
        let node = rig.nodes[&MELEE];
        let player = rig.app.world().entity(rig.unit).get::<AnimationPlayer>();
        let speed = player.unwrap().animation(node).unwrap().speed();
        assert_eq!(speed, if whole_body { 1.0 } else { 2.0 });
        assert_eq!(rig.drv().deferred, (!whole_body).then_some(KICK));
    }
}

/// `0x7386a1` tests the id asked for, ahead of the state kit's override (`0x738db0`): a Birth asked
/// for plays as the override's anim, and a plain id stays refused where the override is a Birth.
#[test]
fn the_lock_tests_the_id_asked_for_not_the_one_the_override_plays() {
    use super::super::super::anim_kit_flag;
    let state = anim_kit_flag::STATE_STAGE | anim_kit_flag::ADDED;
    for (asked, over, want) in [(BIRTH, WAVE, WAVE), (WAVE, BIRTH, KNOCKDOWN)] {
        let mut rig = Rig::new();
        rig.play(KNOCKDOWN);
        rig.insert(AnimKitEffects(vec![anim_kit_effect(over, state)]));
        assert_eq!(rig.base(), Some(KNOCKDOWN), "the pick is refused");
        rig.play(asked);
        assert_eq!(rig.base(), Some(want), "{asked} played as {over}");
        if want == KNOCKDOWN {
            rig.moves(move_flags::FORWARD);
            rig.app.update();
            assert_eq!(rig.base(), Some(want), "the run asked for by a move");
            rig.insert(MovementState {
                flags: move_flags::FALLING,
                vertical_speed: 7.96,
                ..Default::default()
            });
            rig.app.update();
            assert_eq!(rig.base(), Some(want), "the jump");
        }
    }
}

/// The stand-state change's own play (`0x73f112`) is a base play: its Submerge passes a Knockdown
/// (`0x7386c1`) and not a tier transition (`0x7386c7`).
#[test]
fn a_submerge_from_the_stand_state_passes_a_knockdown_not_a_takeoff() {
    for (lock, want) in [(KNOCKDOWN, SUBMERGE), (TO_FLY, TO_FLY)] {
        let mut rig = Rig::new();
        rig.play(lock);
        rig.insert(MovementState {
            stand_state: 9,
            ..Default::default()
        });
        assert_eq!(rig.base(), Some(want), "over {lock}");
    }
}

/// A run, a jump (`0x73ed7f`) and its landing (`0x73d387`) are base plays, all refused under a
/// Knockdown; its end re-picks for the unit as it then is (`0x73b510`), with no late landing.
#[test]
fn a_jump_and_its_landing_under_a_knockdown_leave_no_landing_behind() {
    let mut rig = Rig::new();
    rig.play(KNOCKDOWN);
    rig.moves(move_flags::FORWARD);
    rig.insert(MovementState {
        flags: move_flags::FORWARD | move_flags::FALLING,
        speed: 7.0,
        vertical_speed: 7.96,
        ..Default::default()
    });
    for _ in 0..8 {
        advance(&mut rig.app, 100);
        assert_eq!(rig.base(), Some(KNOCKDOWN), "in the air");
    }
    rig.insert(MovementState::default());
    for _ in 0..10 {
        advance(&mut rig.app, 100);
        assert_eq!(rig.base(), Some(KNOCKDOWN), "landed");
    }
    for _ in 0..6 {
        advance(&mut rig.app, 100);
        assert_ne!(rig.base(), Some(39), "no landing after the fact");
    }
    assert_eq!(rig.base(), Some(STAND));
}

/// A sit under a Knockdown is refused (`0x73f1a0`, `0x7386a1`); the end's re-pick finds the stand
/// state stored (`0x73f1be`) and takes the pose's loop (`0x73b510`).
#[test]
fn a_sit_refused_under_a_knockdown_is_held_from_its_end() {
    let mut rig = Rig::new();
    rig.play(KNOCKDOWN);
    rig.insert(MovementState {
        stand_state: 1,
        ..Default::default()
    });
    for _ in 0..18 {
        advance(&mut rig.app, 100);
        assert_eq!(rig.base(), Some(KNOCKDOWN));
    }
    for _ in 0..6 {
        advance(&mut rig.app, 100);
        assert_ne!(rig.base(), Some(96), "no way down after the fact");
    }
    assert_eq!(rig.base(), Some(SIT));
}

/// A moving caster's torso hold and a seat's torso loop come of the base play (`0x73954e`), so a
/// Knockdown refuses them until its end (`0x7386a1`).
#[test]
fn a_knockdown_keeps_a_cast_hold_and_a_seat_loop_off_the_torso() {
    for seat in [false, true] {
        let mut rig = Rig::new();
        if !seat {
            rig.moves(move_flags::FORWARD);
        }
        rig.play(KNOCKDOWN);
        if seat {
            rig.insert(SeatPose {
                lower: [None, Some(STAND)],
                upper: [None, Some(SEAT_TORSO)],
                ..Default::default()
            });
        } else {
            rig.insert(hold(HOLD));
        }
        for _ in 0..15 {
            advance(&mut rig.app, 100);
            assert_eq!((rig.base(), rig.torso()), (Some(KNOCKDOWN), None));
        }
        rig.run(600);
        let want = if seat {
            (Some(STAND), Some(SEAT_TORSO))
        } else {
            (Some(RUN), Some(HOLD))
        };
        assert_eq!((rig.base(), rig.torso()), want, "seat {seat}: its end");
    }
}

/// A swimmer's seat end is a base play (`0x74ba15`), refused under a Knockdown.
#[test]
fn a_knockdown_refuses_a_swimmers_seat_end() {
    for locked in [false, true] {
        let mut rig = Rig::new();
        rig.insert(SeatPose {
            exits: true,
            ..Default::default()
        });
        rig.moves(move_flags::SWIMMING);
        rig.app.update();
        rig.play(if locked { KNOCKDOWN } else { WAVE });
        rig.app
            .world_mut()
            .entity_mut(rig.unit)
            .remove::<SeatPose>();
        rig.app.update();
        let want = if locked { KNOCKDOWN } else { SWIM_IDLE };
        assert_eq!(rig.base(), Some(want), "locked {locked}");
    }
}

/// A cast end's re-pick (`0x7fec7a`) is a base play: under a Knockdown it is refused (`0x7386a1`)
/// and leaves the torso's anim, which it ends on a free base.
#[test]
fn a_knockdown_refuses_a_cast_ends_re_pick() {
    for locked in [false, true] {
        let mut rig = Rig::new();
        rig.moves(move_flags::FORWARD);
        rig.play(CHEER);
        if locked {
            rig.play(KNOCKDOWN);
        }
        assert_eq!(rig.torso(), Some(CHEER));
        rig.app.world_mut().write_message(BaseRearm {
            entity: rig.unit,
            seq: 50,
        });
        rig.app.update();
        assert_eq!(rig.torso(), locked.then_some(CHEER), "locked {locked}");
    }
}

/// A moving caster on a whole-body model has no torso to hold with (`0x738aa8`).
#[test]
fn a_whole_body_model_puts_no_moving_hold_on_the_torso() {
    for whole_body in [false, true] {
        let mut rig = Rig::with_flag(whole_body);
        rig.moves(move_flags::FORWARD);
        rig.insert(hold(HOLD));
        let want = if whole_body {
            (Some(HOLD), None)
        } else {
            (Some(RUN), Some(HOLD))
        };
        assert_eq!((rig.base(), rig.torso()), want, "whole body {whole_body}");
    }
}

/// A mount's model is armed past the helper (`0x739173`), so its Birth holds nothing: the next move
/// re-picks over it, where a unit's own Birth plays on (`0x7380ad`).
#[test]
fn a_mount_models_birth_holds_nothing() {
    for mount in [false, true] {
        let mut rig = Rig::new();
        let mut mover = rig.unit;
        if mount {
            let host = (Transform::default(), MovementState::default());
            mover = rig.app.world_mut().spawn(host).id();
            rig.insert(crate::entities::mount::MountBody { host: mover });
        }
        rig.play(BIRTH);
        assert_eq!(rig.base(), Some(BIRTH));
        rig.app.world_mut().entity_mut(mover).insert(MovementState {
            flags: move_flags::FORWARD,
            speed: 7.0,
            ..Default::default()
        });
        rig.app.update();
        rig.app.update();
        assert_eq!(rig.base(), Some(if mount { RUN } else { BIRTH }));
    }
}

/// The mount build arms Mount itself (`0x73d7d5`) and the dismount Stand (`0x73d9e8`), past every
/// lock; the Knockdown's goes with the cut.
#[test]
fn a_mount_and_a_dismount_cut_any_lock() {
    let field = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    for lock in [KNOCKDOWN, LIFT_OFF, TO_FLY] {
        let mount = |display| {
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (field, display),
            ]))
        };
        let mut rig = Rig::new();
        rig.play(lock);
        rig.insert(mount(2404));
        assert_eq!(rig.base(), Some(MOUNT), "{lock}: mounting");
        rig.insert(mount(0));
        rig.play(lock);
        assert_eq!(rig.base(), Some(lock));
        rig.insert(mount(2404));
        rig.insert(mount(0));
        assert_eq!(rig.base(), Some(STAND), "{lock}: dismounted");
        rig.play(WAVE);
        assert_eq!(rig.base(), Some(WAVE), "{lock} is gone");
    }
}

/// A flinch is laid in past the base play (`0x736714`): it shows over a Knockdown.
#[test]
fn a_flinch_shows_over_a_knockdown() {
    let mut rig = Rig::new();
    rig.play(KNOCKDOWN);
    let entity = rig.unit;
    rig.app.world_mut().write_message(WoundAnim { entity });
    rig.app.update();
    assert!(rig.drv().wound.is_some());
    assert_eq!(rig.base(), Some(KNOCKDOWN));
}

/// `0x73b397` after `0x73b389`: a later play that cuts the latched anim ends the latch
/// (`0x73bcfa`), an earlier one does not, all in one frame.
#[test]
fn a_kit_latches_between_its_own_play_and_the_next() {
    for (kits, want) in [
        ([(CHEER, true), (WAVE, false)], None),
        ([(WAVE, false), (CHEER, true)], Some(CHEER)),
        ([(CHEER, true), (WAVE, true)], Some(WAVE)),
        ([(KNOCKDOWN, true), (CHEER, false)], Some(KNOCKDOWN)),
        ([(KNOCKDOWN, true), (CHEER, true)], Some(CHEER)),
    ] {
        let mut rig = Rig::new();
        for (id, latches) in kits {
            rig.queue(id, latches);
        }
        rig.app.update();
        assert_eq!(rig.drv().special_idle(), want, "{kits:?}");
    }
}

/// A refused kit still latches (`0x73b38e`), to the next anim's end (`0x73bcfa`), here the
/// Knockdown's.
#[test]
fn a_refused_kits_latch_lasts_to_the_knockdowns_end() {
    let mut rig = Rig::new();
    rig.play(KNOCKDOWN);
    rig.queue(WAVE, true);
    rig.app.update();
    for _ in 0..18 {
        advance(&mut rig.app, 100);
        assert_eq!(rig.drv().special_idle(), Some(WAVE));
        assert_eq!(rig.base(), Some(KNOCKDOWN));
    }
    rig.run(300);
    assert_eq!(rig.drv().special_idle(), None);
}

/// `0x73bca1`-`0x73bcfa`: the latch of an anim on the torso outlasts the base's ends and goes with
/// the torso's; until then a cast hold is not offered (`0x7224dc`).
#[test]
fn a_torso_kits_latch_outlasts_the_bases_ends_and_keeps_a_cast_hold_off() {
    let mut rig = Rig::new();
    rig.moves(move_flags::FORWARD);
    rig.queue(CHEER, true);
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(CHEER)));
    rig.insert(hold(HOLD));
    rig.insert(MovementState::default());
    rig.app.update();
    assert_eq!(rig.base(), Some(STAND), "the run was cut, for no hold");
    assert_eq!(rig.drv().special_idle(), Some(CHEER));
    let torso = rig.drv().overlay.unwrap().node;
    let mut e = rig.app.world_mut().entity_mut(rig.unit);
    e.get_mut::<AnimationPlayer>().unwrap().stop(torso);
    rig.app.update();
    rig.app.update();
    assert_eq!(rig.drv().special_idle(), None);
    assert_eq!((rig.base(), rig.torso()), (Some(HOLD), None));
}

/// A looping kit on the torso ends its latch at its pass's end (`0x73bc81`) and plays on.
#[test]
fn a_looping_torso_kits_latch_goes_at_the_end_of_its_pass() {
    let mut rig = Rig::new();
    rig.queue(EAT, true);
    rig.app.update();
    for _ in 0..9 {
        assert_eq!(rig.drv().special_idle(), Some(EAT));
        advance(&mut rig.app, 100);
    }
    rig.run(300);
    assert_eq!(rig.torso(), Some(EAT));
    assert_eq!(rig.drv().special_idle(), None);
}
