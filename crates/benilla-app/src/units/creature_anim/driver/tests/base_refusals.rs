//! The base play's refusals and the kit latch, through [`super::drive_animations`].

use super::super::super::{
    AnimKitEffects, AnimPlayFlags, Mode, PrecastAnim, PrecastKind, RepickBy,
};
use super::*;
use crate::units::vehicle::SeatPose;

mod cast_and_stand;
mod kit_loops;
mod loading_seat;
mod pass_ends;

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
const SPECIAL: u16 = 118;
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
const DROWNED: u16 = 132;
const DEATH_START: u16 = 466;
const DEATH_END_HOLD: u16 = 472;
const TO_FLY: u16 = 458;
const TO_HOVER: u16 = 459;
const TO_GROUND: u16 = 460;
const SETTLE: u16 = 464;
const READY: u16 = 25;
const LOOT: u16 = 50;
const LOAD_BOW: u16 = 105;

/// A handler that re-picks whatever the state is.
const ALWAYS: RepickBy = RepickBy {
    stand: false,
    always: true,
    enter: false,
};

/// The kits' and gaits' clips; the locking ones last two seconds.
const CLIPS: [(u16, f32, bool); 37] = [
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
    (SPECIAL, 1.0, false),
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

/// A seated passenger's pose: its ride's lower anim, and its upper when it has one.
fn seated(upper: Option<u16>) -> SeatPose {
    SeatPose {
        lower: [None, Some(SIT)],
        upper: [None, upper],
        seated_lower: true,
        ..Default::default()
    }
}

/// A living unit on the mount `display`.
fn mounted_on(display: u32) -> benilla_session::net::ObjectStore {
    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID, display),
    ]))
}

/// The state emote 7's Eat.
fn eat_emote() -> crate::sound::EmoteSounds {
    crate::sound::EmoteSounds(benilla_formats::EmoteSoundCatalog::default().with_row(
        7,
        EAT.into(),
        0,
    ))
}

/// A living unit in the state emote `id`.
fn emote_state(id: u32) -> benilla_session::net::ObjectStore {
    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_NPC_EMOTESTATE, id),
    ]))
}

/// A killed unit.
fn killed() -> benilla_session::net::ObjectStore {
    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_UNIT_MAXHEALTH,
        100,
    )]))
}

/// A standing unit of [`CLIPS`], each playable on the torso bone, on a clock that plays them out.
struct Rig {
    app: App,
    unit: Entity,
    nodes: std::collections::HashMap<u16, u16>,
    seq: u64,
}

/// View over the torso bone's current slot for tests that inspect or seek it.
struct TorsoClipView<'a> {
    player: &'a mut AnimPlayer,
    bone: u16,
    now_ms: i64,
}

impl TorsoClipView<'_> {
    fn seek_to(&mut self, secs: f32) {
        if let Some(s) = self.player.bone_mut(self.bone) {
            s.current.offset_ms = (secs * 1000.0).round() as i32;
            s.current.start_ms = self.now_ms;
        }
    }

    fn seek_time(&self) -> f32 {
        self.player.bone(self.bone).map_or(0.0, |s| {
            s.current.sample_time_ms(self.now_ms) as f32 / 1000.0
        })
    }

    fn speed(&self) -> f32 {
        self.player.bone(self.bone).map_or(0.0, |s| s.current.rate)
    }

    fn set_speed(&mut self, rate: f32) {
        self.player.set_bone_speed(self.bone, rate, self.now_ms);
    }

    fn weight(&self) -> f32 {
        self.player
            .bone(self.bone)
            .map_or(0.0, |s| 1.0 - s.raw_blend_weight(self.now_ms))
    }

    fn completions(&self) -> u32 {
        self.player
            .bone(self.bone)
            .map_or(0, |s| s.current.completions(self.now_ms))
    }
}

impl Rig {
    fn new() -> Self {
        Self::with_clips(&[])
    }

    /// The unit with `more` clips.
    fn with_clips(more: &[(u16, f32, bool)]) -> Self {
        let mut app = app();
        let (unit, nodes) = spawn_timed(&mut app, &[&CLIPS[..], more].concat());
        let mut e = app.world_mut().entity_mut(unit);
        e.get_mut::<ModelAnimations>().unwrap().pose = upper_pose();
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

    /// Authors `id` with `passes` replays.
    fn replays(&mut self, id: u16, passes: u32) {
        let mut e = self.app.world_mut().entity_mut(self.unit);
        for c in &mut e.get_mut::<ModelAnimations>().unwrap().clips {
            if c.anim_id == id {
                c.replay = (passes, passes);
            }
        }
    }

    /// The rate of the base's anim.
    fn base_rate(&self) -> f32 {
        let player = self.app.world().get::<AnimPlayer>(self.unit).unwrap();
        player.root().unwrap().current.rate
    }

    /// The anim bone 0 holds.
    fn base(&self) -> Option<u16> {
        let idx = main_node(&self.app, self.unit)?;
        self.app
            .world()
            .get::<ModelAnimations>(self.unit)?
            .clip(idx)
            .map(|c| c.anim_id)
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

    /// A seat's enter or exit anim, played on this vehicle in the next frame.
    fn queue_seat(&mut self, anim_id: u16) {
        self.seq += 1;
        self.app.world_mut().write_message(EmoteAnim {
            entity: self.unit,
            anim_id,
            seq: self.seq,
            via_player: false,
            play: AnimPlayFlags(AnimPlayFlags::SEAT),
        });
    }

    fn remove<B: Bundle>(&mut self) {
        self.app.world_mut().entity_mut(self.unit).remove::<B>();
    }

    /// The state kit's spell is cleared (`0x743b40`).
    fn ends_kit(&mut self) {
        end_kit(&mut self.app, self.unit);
    }

    /// The model goes, and [`Rig::load`] brings it back.
    fn unload(&mut self) {
        self.remove::<AnimDriver>();
        self.insert(benilla_session::net::NetEntity {
            kind: benilla_protocol::EntityKind::Unit,
            display_id: Some(1),
            scale: 1.0,
        });
    }

    fn load(&mut self) {
        self.insert((AnimDriver::default(), AnimPlayer::default()));
    }

    /// A cast's start: the hold it offers, and its precast's own play (`0x73b389`).
    fn casts(&mut self, hold: CastHold) {
        self.queue_cast(hold, None);
        self.app.update();
    }

    /// A cast's start in the next frame, of a spell whose cast kit plays `cast_kit`.
    fn queue_cast(&mut self, hold: CastHold, cast_kit: Option<u16>) {
        self.seq += 1;
        let (entity, seq) = (self.unit, self.seq);
        let world = self.app.world_mut();
        world.entity_mut(entity).insert(CastHold { seq, ..hold });
        world.write_message(PrecastAnim {
            entity,
            anim_id: hold.start_anim.unwrap_or(hold.anim_id),
            seq,
            play: hold.play,
            kind: match hold.start_anim {
                Some(_) => PrecastKind::Start,
                None => PrecastKind::Hold { cast_kit },
            },
        });
    }

    /// The base's anim plays out by the next frame.
    fn stop_base(&mut self) {
        let mut e = self.app.world_mut().entity_mut(self.unit);
        if let Some(root) = e.get_mut::<AnimPlayer>().unwrap().bone_mut(0) {
            root.current.ended = true;
        }
    }

    /// A packet, behind every kit queued so far, that writes `bundle` and re-picks by `by`.
    fn packet(&mut self, by: RepickBy, bundle: impl Bundle) {
        self.seq += 1;
        let (world, seq) = (self.app.world_mut(), self.seq);
        world.entity_mut(self.unit).insert(bundle);
        by.stamp_at(world, self.unit, seq);
    }

    /// The target is set and a re-pick reads it.
    fn engages(&mut self) {
        self.packet(ALWAYS, Engaged(0));
        self.app.update();
    }

    /// The target goes and a re-pick reads that.
    fn disengages(&mut self) {
        self.remove::<Engaged>();
        self.packet(ALWAYS, ());
        self.app.update();
    }

    /// Reads or writes the torso's clip.
    fn torso_clip(&mut self, f: impl FnOnce(&mut TorsoClipView<'_>)) {
        let bone = self.drv().overlay.unwrap().bone;
        let now_ms = clock_now(&self.app);
        let mut e = self.app.world_mut().entity_mut(self.unit);
        let mut player = e.get_mut::<AnimPlayer>().unwrap();
        let mut view = TorsoClipView {
            player: &mut player,
            bone,
            now_ms,
        };
        f(&mut view);
    }

    /// The torso's anim plays out.
    fn end_torso(&mut self) {
        let bone = self.drv().overlay.unwrap().bone;
        let clock = *self.app.world().resource::<AnimClock>();
        let mut e = self.app.world_mut().entity_mut(self.unit);
        e.get_mut::<AnimPlayer>()
            .unwrap()
            .clear_bone(bone, false, true, &clock);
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

    fn stands(&mut self, stand_state: u8) {
        self.insert(MovementState {
            stand_state,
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

fn main_node(app: &App, unit: Entity) -> Option<u16> {
    app.world().entity(unit).get::<AnimPlayer>()?.root_clip()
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
    let shown = |display_id| benilla_session::net::NetEntity {
        kind: benilla_protocol::EntityKind::Unit,
        display_id: Some(display_id),
        scale: 1.0,
    };
    let mut rig = Rig::new();
    rig.app
        .insert_resource(crate::units::entities::Creatures::from_catalog(cat));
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
        let idx = rig.nodes[&MELEE];
        let player = rig
            .app
            .world()
            .entity(rig.unit)
            .get::<AnimPlayer>()
            .unwrap();
        let speed = player
            .root()
            .filter(|s| s.current.clip == Some(idx))
            .unwrap()
            .current
            .rate;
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
        rig.insert(AnimKitEffects::of(vec![anim_kit_effect(over, state)]));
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
                fall: Some(FallStart::Jump(1)),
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
        fall: Some(FallStart::Jump(1)),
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

/// A jump refused under a Knockdown (`0x7386a1`) outlasts it: the lock's end picks Fall (40,
/// `0x724266`), never the jump's own start, and the landing then plays (`0x73d387`).
#[test]
fn a_jump_refused_by_a_knockdown_falls_from_its_end_and_lands() {
    let mut rig = Rig::new();
    rig.play(KNOCKDOWN);
    rig.insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    for _ in 0..18 {
        advance(&mut rig.app, 100);
        assert_eq!(rig.base(), Some(KNOCKDOWN));
    }
    for _ in 0..6 {
        advance(&mut rig.app, 100);
        assert!(!matches!(rig.base(), Some(37 | 38)), "no jump after it");
    }
    assert_eq!(rig.base(), Some(FALL));
    rig.insert(MovementState::default());
    advance(&mut rig.app, 100);
    assert_eq!(rig.base(), Some(39));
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
/// Knockdown refuses them (`0x7386a1`): its end picks the seat's again, and for a runner its gait alone
/// (`0x7245b9`).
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
            rig.casts(hold(HOLD));
        }
        for _ in 0..15 {
            advance(&mut rig.app, 100);
            assert_eq!((rig.base(), rig.torso()), (Some(KNOCKDOWN), None));
        }
        rig.run(600);
        let want = if seat {
            (Some(STAND), Some(SEAT_TORSO))
        } else {
            (Some(RUN), None)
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

/// A cast end's re-pick (`0x7fec7a`) is a base play: it cuts a one-shot there, under a Knockdown it is
/// refused (`0x7386a1`), and a mover's gait leaves the torso's anim (`0x738c92`).
#[test]
fn a_knockdown_refuses_a_cast_ends_re_pick() {
    let ends = |rig: &mut Rig| {
        ALWAYS.stamp_at(rig.app.world_mut(), rig.unit, 50);
        rig.app.update();
    };
    for (kit, want) in [(CHEER, STAND), (KNOCKDOWN, KNOCKDOWN)] {
        let mut rig = Rig::new();
        rig.play(kit);
        ends(&mut rig);
        assert_eq!(rig.base(), Some(want), "over {kit}");
    }
    let mut rig = Rig::new();
    rig.moves(move_flags::FORWARD);
    rig.play(CHEER);
    ends(&mut rig);
    assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(CHEER)));
}

/// A moving caster on a whole-body model has no torso to hold with (`0x738aa8`).
#[test]
fn a_whole_body_model_puts_no_moving_hold_on_the_torso() {
    for whole_body in [false, true] {
        let mut rig = Rig::with_flag(whole_body);
        rig.moves(move_flags::FORWARD);
        rig.casts(hold(HOLD));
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
            rig.insert(crate::units::entities::mount::MountBody { host: mover });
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
            benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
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
    // A unit with no template, a player, takes none (`0x7221b5`-`0x7221bf`).
    for creature in [true, false] {
        let mut rig = Rig::new();
        if creature {
            const ENTRY: u32 = 69;
            let row = Some(crate::units::names::CreatureRecord::default());
            let mut names = rig
                .app
                .world_mut()
                .resource_mut::<crate::units::names::NameCache>();
            names.insert_creature(ENTRY, row);
            rig.insert(benilla_session::net::ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[
                    (3, ENTRY),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                ]),
            ));
        }
        rig.play(KNOCKDOWN);
        let entity = rig.unit;
        rig.app.world_mut().write_message(flinch(entity));
        rig.app.update();
        let wounded = rig
            .app
            .world()
            .get::<AnimPlayer>(rig.unit)
            .unwrap()
            .armed_bones()
            .iter()
            .any(|(_, s)| s.outgoing.clip.is_some() && s.amplitude < 1.0);
        assert_eq!(wounded, creature);
        assert_eq!(rig.base(), Some(KNOCKDOWN));
    }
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
    let bone = rig.drv().overlay.unwrap().bone;
    let clock = *rig.app.world().resource::<AnimClock>();
    let mut e = rig.app.world_mut().entity_mut(rig.unit);
    e.get_mut::<AnimPlayer>()
        .unwrap()
        .clear_bone(bone, false, true, &clock);
    rig.app.update();
    rig.app.update();
    assert_eq!(rig.drv().special_idle(), None);
    assert_eq!((rig.base(), rig.torso()), (Some(STAND), None));
    // The torso's end picks for the key bone alone (`0x737dbf`); the base's own next end takes the hold.
    for _ in 0..200 {
        if rig.base() == Some(HOLD) {
            return;
        }
        advance(&mut rig.app, 100);
    }
    panic!("the hold never took the base");
}

/// A looping kit on the torso ends at its pass's end, its latch with it (`0x73bc81`), and leaves the key
/// bone free (`0x73be95`, `0x737dbf`).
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
    assert_eq!(rig.torso(), None);
    assert_eq!(rig.drv().special_idle(), None);
}

/// `0x738e47`-`0x738ee9` runs behind the whole-body tests: a seat's lower anim takes the base and
/// the request the torso, a loop, a kit, a swing, a special attack and a hold alike, and the
/// torso's swing locks (`0x738169`).
#[test]
fn a_whole_body_passengers_torso_takes_what_the_seat_holds_off_the_base() {
    for whole_body in [true, false] {
        let mut rig = Rig::with_flag(whole_body);
        rig.insert(seated(Some(SEAT_TORSO)));
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(SEAT_TORSO)));
        for id in [CHEER, SPECIAL, MELEE] {
            let mut rig = Rig::with_flag(whole_body);
            rig.insert(seated(None));
            rig.play(id);
            assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(id)));
            rig.play(WAVE);
            let locked = whole_body && id != CHEER;
            let want = if locked { id } else { WAVE };
            assert_eq!(rig.torso(), Some(want), "{WAVE} over {id}, {whole_body}");
        }
        let mut rig = Rig::with_flag(whole_body);
        rig.insert(seated(None));
        rig.casts(hold(HOLD));
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(HOLD)));
    }
    // A Stand asked for goes nowhere (`0x738ec3`).
    let mut rig = Rig::with_flag(true);
    rig.insert(seated(None));
    rig.play(STAND);
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None));
}

/// `0x738d1a`-`0x738d3a`: a mounted whole-body rider takes the request on its own base, nothing on
/// the torso; an ordinary one keeps its mount's pose, but for a special attack (`0x738cf8`).
#[test]
fn a_whole_body_rider_plays_the_request_itself() {
    for whole_body in [true, false] {
        let mut rig = Rig::with_flag(whole_body);
        rig.insert(mounted_on(2404));
        rig.moves(move_flags::FORWARD);
        rig.app.update();
        let base = if whole_body { RUN } else { MOUNT };
        assert_eq!(rig.base(), Some(base), "whole body {whole_body}");
        rig.play(WAVE);
        let want = if whole_body {
            (Some(WAVE), None)
        } else {
            (Some(MOUNT), Some(WAVE))
        };
        assert_eq!((rig.base(), rig.torso()), want, "whole body {whole_body}");
        rig.run(1200);
        rig.play(SPECIAL);
        assert_eq!(rig.base(), Some(SPECIAL));
        assert_ne!(rig.torso(), Some(SPECIAL));
        rig.run(1200);
        assert_eq!(rig.base(), Some(base), "its end");
    }
}

/// The dismount's cut to Stand ends a whole-body rider's swing and its lock (`0x73d9e8`), so the
/// mask behind it (`0x73d9ed`) finds nothing.
#[test]
fn a_dismount_cuts_a_whole_body_riders_swing_and_its_lock() {
    let mut rig = Rig::with_flag(true);
    rig.insert(mounted_on(2404));
    rig.play(MELEE);
    assert_eq!(rig.base(), Some(MELEE));
    rig.play(WAVE);
    assert_eq!(rig.base(), Some(MELEE), "locked");
    rig.insert(mounted_on(0));
    assert!(!rig.drv().arm.locked());
    rig.play(WAVE);
    assert_eq!(rig.base(), Some(WAVE));
}

/// `0x738673`: a stopped model takes no base play, a birth or a pose neither, and re-picks when its
/// clock starts (`0x6f8839`), a stand state stored meanwhile at its loop.
#[test]
fn a_stopped_model_takes_no_play_and_re_picks_when_it_runs() {
    use crate::spell::aura_visual::AnimRateFreeze;
    for over in [false, true] {
        let mut rig = Rig::new();
        if over {
            rig.play(WAVE);
        }
        let held = rig.base();
        rig.insert(AnimRateFreeze);
        for id in [CHEER, BIRTH, MELEE] {
            rig.play(id);
            assert_eq!((rig.base(), rig.torso()), (held, None), "{id}");
        }
        rig.casts(hold(HOLD));
        rig.moves(move_flags::FORWARD);
        assert_eq!((rig.base(), rig.torso()), (held, None), "a run");
        rig.app
            .world_mut()
            .entity_mut(rig.unit)
            .remove::<CastHold>();
        rig.insert(MovementState {
            stand_state: 1,
            ..Default::default()
        });
        assert_eq!(rig.base(), held, "a sit");
        rig.app
            .world_mut()
            .entity_mut(rig.unit)
            .remove::<AnimRateFreeze>();
        rig.app.update();
        assert_eq!(rig.base(), Some(SIT), "it runs");
    }
}

/// The stopped model tested is the mount's when there is one (`0x6e6f80`).
#[test]
fn a_stopped_mount_refuses_its_riders_play_and_a_stopped_rider_does_not() {
    use crate::spell::aura_visual::AnimRateFreeze;
    for mount_stops in [true, false] {
        let mut rig = Rig::new();
        rig.insert(mounted_on(2404));
        let mount = rig.app.world_mut().spawn_empty().id();
        rig.insert(crate::units::entities::mount::MountChild(mount));
        let stops = if mount_stops { mount } else { rig.unit };
        rig.app.world_mut().entity_mut(stops).insert(AnimRateFreeze);
        rig.play(WAVE);
        assert_eq!(rig.torso(), (!mount_stops).then_some(WAVE));
    }
}

/// A death starts the body's clock (`0x729220`) and plays.
#[test]
fn a_death_starts_a_stopped_body() {
    use crate::spell::aura_visual::AnimRateFreeze;
    let mut rig = Rig::new();
    rig.insert(mounted_on(0));
    rig.insert(AnimRateFreeze);
    rig.insert(killed());
    assert_eq!(rig.base(), Some(DEATH));
    let unit = rig.app.world().entity(rig.unit);
    assert!(unit.get::<AnimRateFreeze>().is_none());
}

/// The time of the base's clip, which runs at its own speed.
fn base_time(rig: &Rig) -> f32 {
    let unit = rig.app.world().entity(rig.unit);
    let player = unit.get::<AnimPlayer>().unwrap();
    let root = player.root().unwrap();
    assert_eq!(root.current.rate, 1.0);
    root.current.sample_time_ms(clock_now(&rig.app)) as f32 / 1000.0
}

/// A unit killed while a lock refused its re-pick plays its death from the start (`0x73af80`):
/// DeathStart where the model has it, Death where not. A Knockdown, a taxi anim and a whole-body
/// swing or cast let it in at once (`0x7386b4`, `0x7386e6`), a tier transition at its end.
#[test]
fn a_death_in_a_refused_window_plays_from_its_start() {
    for owns in [false, true] {
        let more: &[(u16, f32, bool)] = if owns {
            &[(DEATH_START, 1.0, false), (DEATH_END_HOLD, 1.0, true)]
        } else {
            &[]
        };
        let want = if owns { DEATH_START } else { DEATH };
        for lock in [MELEE, CAST, KNOCKDOWN, LIFT_OFF, LAND, TO_FLY] {
            for refused in [false, true] {
                let mut rig = Rig::with_clips(more);
                rig.drv_mut().arm.set_display(Some(1), |_| true);
                rig.insert(mounted_on(0));
                rig.play(lock);
                assert!(rig.drv().arm.locked(), "{lock}");
                if refused {
                    rig.moves(move_flags::FORWARD);
                    rig.moves(MoveFlags::empty());
                    assert_eq!(rig.base(), Some(lock), "the run is refused");
                    assert_eq!(rig.drv().gait, None, "{lock}");
                }
                rig.insert(killed());
                if lock == TO_FLY {
                    assert_eq!(rig.base(), Some(lock), "refused (`0x7386c7`)");
                    rig.stop_base();
                    rig.app.update();
                }
                let at = format!("{lock}, refused {refused}, owns {owns}");
                assert_eq!(rig.base(), Some(want), "{at}");
                assert!(base_time(&rig) < 0.01, "{at}: from its start");
                advance(&mut rig.app, 300);
                let t = base_time(&rig);
                assert_eq!(rig.base(), Some(want), "{at}");
                assert!((t - 0.3).abs() < 0.02, "{at}: runs on, {t}");
            }
        }
    }
}

/// A unit its destroy killed plays its death while its model fades (`0x4d7682`, `0x73b03f`); one
/// torn down by a plain destroy plays on what it had (`0x7823e6`). The death is the one picked at
/// the destroy, a swimmer's Drown (`0x73b035`), its movement gone with the disable.
#[test]
fn a_unit_destroyed_by_its_death_plays_it_as_it_fades() {
    use benilla_world::model_fade::DespawnFade;
    for (dying, plays) in [
        (Some(DEATH_START), Some(DEATH)),
        (Some(DROWN), Some(DROWN)),
        (None, None),
    ] {
        let mut rig = Rig::new();
        rig.insert(mounted_on(0));
        let stood = rig.base();
        rig.insert((killed(), DespawnFade::default()));
        if let Some(play) = dying {
            rig.insert(crate::player::death::DestroyedDying(play));
        }
        rig.run(300);
        assert_eq!(rig.base(), plays.or(stood));
    }
}

/// A unit dead at its model's load has no death play: the load's re-pick (`0x73e9a0`) takes the dead
/// pose, DeathEndHold on a model with DeathStart (`0x724163`), else Dead, or Drowned swimming
/// (`0x7241e5`). One that lives again and is killed again plays its death.
#[test]
fn a_unit_streamed_in_dead_takes_the_dead_pose() {
    let start: &[(u16, f32, bool)] = &[(DEATH_START, 1.0, false), (DEATH_END_HOLD, 1.0, true)];
    let drowned: &[(u16, f32, bool)] = &[(DROWNED, 1.0, true)];
    for (more, swims, pose, plays) in [
        (&[][..], false, DEAD, DEATH),
        (drowned, true, DROWNED, DROWN),
        (start, false, DEATH_END_HOLD, DEATH_START),
    ] {
        let mut rig = Rig::with_clips(more);
        rig.unload();
        if swims {
            rig.moves(move_flags::SWIMMING);
        }
        rig.insert(killed());
        rig.load();
        assert_eq!(rig.base(), Some(pose));
        rig.run(2500);
        assert_eq!(rig.base(), Some(pose), "held");
        rig.insert(mounted_on(0));
        assert_ne!(rig.base(), Some(pose), "alive");
        rig.insert(killed());
        assert_eq!(rig.base(), Some(plays), "killed in view");
    }
}

/// A model without Dead holds the last frame of Death, by Dead's own fallback direction
/// (`0x82643c`, `0x826494`), from the first pass on.
#[test]
fn a_corpse_without_a_dead_clip_lies_at_the_end_of_death() {
    let mut app = app();
    let rows = fallback_catalog(&[(0, 0, 0), (DEATH, 0, 0), (DEAD, DEATH, 0x20)]);
    let (unit, nodes) = spawn_on_clips(&mut app, rows, &[(0, true), (DEATH, false)]);
    app.world_mut().entity_mut(unit).insert(killed());
    app.update();
    let (speed, t) = speed_and_time(&app, unit, nodes[&DEATH]).expect("Death");
    assert!(
        speed == 0.0 && t > 0.9,
        "held on its last frame ({speed}, {t})"
    );
}

/// A unit whose clock was stopped from its first pass has played nothing, and its death still starts
/// the clock (`0x729220`) and plays.
#[test]
fn a_unit_stopped_from_its_load_dies_with_its_death_play() {
    let mut rig = Rig::new();
    rig.insert((mounted_on(0), crate::spell::aura_visual::AnimRateFreeze));
    rig.unload();
    rig.load();
    assert_eq!(rig.drv().gait, None, "refused (`0x738673`)");
    rig.insert(killed());
    assert_eq!(rig.base(), Some(DEATH));
    assert!(base_time(&rig) < 0.01);
}

/// `0x738695`: while a passenger's enter anim plays on its vehicle's base, armed past every lock
/// (`0x756fd7`), no base play goes in, a birth or a move neither; its end re-picks (`0x75738f`).
#[test]
fn a_seats_anim_closes_its_vehicles_base_to_its_end() {
    let mut rig = Rig::new();
    rig.play(KNOCKDOWN);
    let seat = |rig: &mut Rig, anim_id| {
        rig.app.world_mut().write_message(EmoteAnim {
            entity: rig.unit,
            anim_id,
            seq: 90,
            via_player: false,
            play: AnimPlayFlags(AnimPlayFlags::SEAT),
        });
        rig.app.update();
    };
    seat(&mut rig, LIFT_OFF);
    assert_eq!(rig.base(), Some(LIFT_OFF), "past a Knockdown");
    for id in [WAVE, BIRTH, MELEE] {
        rig.play(id);
        assert_eq!((rig.base(), rig.torso()), (Some(LIFT_OFF), None), "{id}");
    }
    rig.moves(move_flags::FORWARD);
    for _ in 0..15 {
        advance(&mut rig.app, 100);
        assert_eq!(rig.base(), Some(LIFT_OFF));
        let mode = rig.drv().mode;
        assert!(matches!(mode, Mode::Swing { id: LIFT_OFF, .. }), "{mode:?}");
    }
    rig.run(600);
    assert_eq!(rig.base(), Some(RUN), "its end");
    rig.play(WAVE);
    assert_eq!(rig.torso(), Some(WAVE));
}

/// A passenger's ride loop replays on its vehicle and closes it (`0x747980`) until the passenger
/// leaves (`0x7577e0`), a death of the vehicle's too, whose play is lost (`0x738695`): the re-pick as
/// the passenger leaves takes the dead pose (`0x7578ba`, `0x7241e5`).
#[test]
fn a_ride_loop_closes_its_vehicles_base_until_its_passenger_leaves() {
    use crate::units::vehicle::VehicleSeatLoop;
    for dies in [false, true] {
        let mut rig = Rig::new();
        rig.insert(mounted_on(0));
        rig.play(KNOCKDOWN);
        rig.insert(VehicleSeatLoop(vec![(0, HOLD)]));
        assert_eq!(rig.base(), Some(HOLD), "past a Knockdown");
        for _ in 0..25 {
            rig.queue(WAVE, false);
            rig.queue(BIRTH, false);
            advance(&mut rig.app, 100);
            assert_eq!((rig.base(), rig.torso()), (Some(HOLD), None));
        }
        // On the move a wave would take the torso, across the loop's own ends too.
        rig.moves(move_flags::FORWARD);
        for _ in 0..25 {
            rig.queue(WAVE, false);
            advance(&mut rig.app, 100);
            assert_eq!((rig.base(), rig.torso()), (Some(HOLD), None), "a run");
        }
        if dies {
            rig.insert(killed());
            assert_eq!(rig.base(), Some(HOLD), "a death");
        }
        rig.app
            .world_mut()
            .entity_mut(rig.unit)
            .remove::<VehicleSeatLoop>();
        rig.app.update();
        assert_eq!(rig.base(), Some(if dies { DEAD } else { RUN }), "it left");
    }
}

/// `0x738637`, `0x72465c`: the last anim asked for while the model loaded plays once on the model's
/// first default pick; any other pick drops it (`0x738640`).
#[test]
fn an_anim_asked_for_while_the_model_loads_plays_once_when_it_is_in() {
    for moving in [false, true] {
        let mut rig = Rig::new();
        rig.insert(benilla_session::net::NetEntity {
            kind: benilla_protocol::EntityKind::Unit,
            display_id: Some(1),
            scale: 1.0,
        });
        let mut e = rig.app.world_mut().entity_mut(rig.unit);
        e.remove::<AnimDriver>();
        rig.queue(CHEER, false);
        rig.queue(WAVE, false);
        rig.app.update();
        rig.app.update();
        if moving {
            rig.moves(move_flags::FORWARD);
        }
        rig.insert((AnimDriver::default(), AnimPlayer::default()));
        assert_eq!(rig.base(), Some(if moving { RUN } else { WAVE }));
        if !moving {
            for _ in 0..8 {
                advance(&mut rig.app, 100);
                assert_eq!(rig.base(), Some(WAVE));
            }
        }
        rig.insert(MovementState::default());
        rig.run(600);
        for _ in 0..50 {
            advance(&mut rig.app, 100);
            assert_eq!(rig.base(), Some(STAND), "once, moving {moving}");
        }
    }
}

/// Another passenger's ride loop neither cuts an enter or exit anim (`0x74bf17`, `0x74bfa5`) nor is
/// lost to it: it takes the base back at that anim's end, ahead of any play of that pass.
#[test]
fn a_ride_loop_waits_for_another_passengers_enter_or_exit() {
    use crate::units::vehicle::VehicleSeatLoop;
    for exits in [false, true] {
        let mut rig = Rig::new();
        let mut rides = vec![(0, HOLD)];
        if exits {
            rides.push((1, SIT));
        }
        rig.insert(VehicleSeatLoop(rides));
        assert_eq!(rig.base(), Some(if exits { SIT } else { HOLD }));
        rig.queue_seat(LIFT_OFF);
        rig.insert(VehicleSeatLoop(vec![(0, HOLD)]));
        rig.moves(move_flags::FORWARD);
        for _ in 0..19 {
            assert_eq!(rig.base(), Some(LIFT_OFF), "exits {exits}");
            let mode = rig.drv().mode;
            assert!(matches!(mode, Mode::Swing { id: LIFT_OFF, .. }), "{mode:?}");
            advance(&mut rig.app, 100);
        }
        for _ in 0..30 {
            rig.queue(WAVE, false);
            advance(&mut rig.app, 100);
            assert_ne!(rig.base(), Some(RUN), "never open");
            assert_eq!(rig.torso(), None);
        }
        assert_eq!(rig.base(), Some(HOLD), "exits {exits}: it resumes");
    }
}

/// A passenger's own exit anim, its ride gone with the play (`0x7479e0`), runs to its end and opens
/// the base; a ride loop taken up meanwhile cuts it at once (`0x748f91`).
#[test]
fn a_lone_passengers_exit_runs_out_and_a_new_ride_cuts_it() {
    use crate::units::vehicle::VehicleSeatLoop;
    for boards in [false, true] {
        let mut rig = Rig::new();
        rig.insert(VehicleSeatLoop(vec![(0, HOLD)]));
        rig.remove::<VehicleSeatLoop>();
        rig.queue_seat(LIFT_OFF);
        rig.app.update();
        advance(&mut rig.app, 1000);
        assert_eq!(rig.base(), Some(LIFT_OFF));
        if boards {
            rig.insert(VehicleSeatLoop(vec![(1, HOLD)]));
            assert_eq!(rig.base(), Some(HOLD));
        }
        rig.run(1200);
        assert_eq!(rig.base(), Some(if boards { HOLD } else { STAND }));
    }
}

/// One of two riders leaving stops nothing while the other listens (`0x7577e0`): the loop on the
/// base plays again (`0x7573c7`).
#[test]
fn a_ride_loop_outlasts_its_rider_while_another_rides() {
    use crate::units::vehicle::VehicleSeatLoop;
    let mut rig = Rig::new();
    rig.insert(VehicleSeatLoop(vec![(0, HOLD), (1, SIT)]));
    rig.insert(VehicleSeatLoop(vec![(0, HOLD)]));
    for _ in 0..30 {
        assert_eq!(rig.base(), Some(SIT));
        advance(&mut rig.app, 100);
    }
}

/// A seat's anim asked of a loading vehicle is no `[unit+0xb8c]` pick (`0x7395a6`): the model's queue
/// (`0x832ae4`) plays it in the first pass, over the other plays and the rides already seated, and
/// it closes the base to its end.
#[test]
fn a_seats_anim_asked_for_while_the_vehicle_loads_plays_past_the_first_pick() {
    use crate::units::vehicle::VehicleSeatLoop;
    for rides in [false, true] {
        let mut rig = Rig::new();
        rig.unload();
        if rides {
            rig.insert(VehicleSeatLoop(vec![(0, HOLD)]));
        }
        rig.queue(CHEER, false);
        let lift_off = super::super::super::QueuedSeat {
            anim: LIFT_OFF,
            key_bone: None,
            ride: None,
            at_ms: rig.app.world().resource::<AnimClock>().now_ms,
        };
        super::super::super::LoadSeat::push(rig.app.world_mut(), rig.unit, lift_off);
        rig.queue(WAVE, false);
        rig.app.update();
        rig.app.update();
        rig.moves(move_flags::FORWARD);
        rig.load();
        for _ in 0..19 {
            assert_eq!(rig.base(), Some(LIFT_OFF), "rides {rides}");
            assert!(rig.drv().arm.closed());
            rig.queue(CHEER, false);
            advance(&mut rig.app, 100);
        }
        let unit = rig.app.world().entity(rig.unit);
        assert!(unit.get::<super::super::super::LoadSeat>().is_none());
        rig.insert(MovementState::default());
        for _ in 0..30 {
            advance(&mut rig.app, 100);
        }
        let want = if rides { HOLD } else { STAND };
        assert_eq!(rig.base(), Some(want), "its end, rides {rides}");
    }
}

/// A tier transition's end plays Settle (464) whatever was refused under it (`0x73b98c`), a run
/// too, and Settle's end the default pick (`0x73ba51`); a model without one goes to its stand.
#[test]
fn a_tier_transitions_end_plays_settle_then_the_default() {
    for lock in [TO_FLY, TO_HOVER, TO_GROUND] {
        for runs in [false, true] {
            let mut rig = Rig::with_clips(&[(SETTLE, 1.0, false)]);
            rig.play(lock);
            if runs {
                rig.moves(move_flags::FORWARD);
            }
            for _ in 0..19 {
                assert_eq!(rig.base(), Some(lock));
                advance(&mut rig.app, 100);
            }
            rig.run(300);
            for _ in 0..5 {
                assert_eq!(rig.base(), Some(SETTLE), "after {lock}, runs {runs}");
                advance(&mut rig.app, 100);
            }
            rig.run(600);
            assert_eq!(rig.base(), Some(STAND), "after Settle, runs {runs}");
            rig.moves(move_flags::FORWARD | move_flags::LEFT);
            rig.app.update();
            assert_eq!(rig.base(), Some(RUN), "the next move");
        }
    }
    let mut rig = Rig::with_clips(&[(SETTLE, 1.0, false)]);
    rig.play(KNOCKDOWN);
    rig.run(2000);
    assert_eq!(rig.base(), Some(STAND), "no other lock's end");
    rig.play(TO_FLY);
    for _ in 0..25 {
        rig.queue(WAVE, false);
        advance(&mut rig.app, 100);
        assert_ne!(rig.base(), Some(SETTLE), "a kit of the same pass is later");
    }
    assert_eq!(rig.base(), Some(WAVE));
}

/// A re-pick of the default leaves Settle to play on (`0x71e385`-`0x71e398`); a run, a Ready idle and
/// a kit cut it, and a cut Settle comes back for nothing.
#[test]
fn a_default_re_pick_keeps_settle_and_any_other_cuts_it() {
    let settling = || {
        let mut rig = Rig::with_clips(&[(SETTLE, 1.0, false), (READY, 1.0, true)]);
        rig.play(TO_FLY);
        rig.run(2100);
        assert_eq!(rig.base(), Some(SETTLE));
        rig
    };
    let mut rig = settling();
    let armed = |main| Wielded {
        main,
        ..Default::default()
    };
    rig.insert(armed(Some((2, 7))));
    rig.app.update();
    assert_eq!(rig.base(), Some(SETTLE), "a new weapon's re-pick");
    rig.insert(armed(None));
    rig.play(WAVE);
    assert_eq!(rig.base(), Some(WAVE), "a kit");
    rig.run(1200);
    assert_eq!(rig.base(), Some(STAND));
    let mut rig = settling();
    rig.moves(move_flags::FORWARD);
    rig.app.update();
    assert_eq!(rig.base(), Some(RUN));
    let mut rig = settling();
    rig.engages();
    rig.app.update();
    assert_eq!(rig.base(), Some(READY));
}

/// The rig with the seated picks' clips.
fn passenger(upper: Option<u16>) -> Rig {
    let mut rig = Rig::with_clips(&[
        (READY, 1.0, true),
        (LOOT, 1.0, false),
        (LOAD_BOW, 1.0, false),
    ]);
    rig.insert(seated(upper));
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), upper));
    rig
}

/// A seated passenger's Ready idle, ranged idle, state emote and loot kneel go on its torso over the
/// seat's lower anim (`0x738e88`-`0x738edb`), ahead of the seat's upper one (`0x7485b0`), which
/// comes back after. A pick with no anim, or a Stand, leaves a Ready idle on the torso to its own end
/// (`0x738be8`, `0x738c71`), where a Stand plays if the seat has an upper anim
/// (`0x737d0c`-`0x737d16`) and no pick unsets it (`0x737dbf`).
#[test]
fn a_seated_passengers_idles_take_its_torso() {
    use benilla_protocol::field::{FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_NPC_EMOTESTATE};
    let fields = |field, value| {
        benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 100),
            (field, value),
        ]))
    };
    for upper in [None, Some(SEAT_TORSO)] {
        let mut rig = passenger(upper);
        rig.engages();
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(READY)));
        rig.disengages();
        assert_eq!(rig.torso(), upper.or(Some(READY)), "Ready over");
        rig.end_torso();
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), upper));

        rig.app.insert_resource(crate::sound::EmoteSounds(
            benilla_formats::EmoteSoundCatalog::default()
                .with_row(7, EAT.into(), 0)
                .with_row(26, STAND.into(), 0),
        ));
        rig.insert(fields(FIELD_UNIT_NPC_EMOTESTATE, 7));
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(EAT)));
        rig.engages();
        assert_eq!(rig.torso(), Some(READY), "ahead of the state emote");
        rig.remove::<Engaged>();
        rig.insert(fields(FIELD_UNIT_NPC_EMOTESTATE, 26));
        assert_eq!(rig.torso(), Some(READY), "a Stand leaves a Ready");
        rig.end_torso();
        assert_eq!(rig.torso(), upper.map(|_| STAND), "at the torso's end");

        rig.insert((
            Wielded {
                ranged: Some((2, 2)),
                ..Default::default()
            },
            crate::units::creature_anim::AutoRepeatArmed,
        ));
        let entity = rig.unit;
        rig.app
            .world_mut()
            .write_message(SheathRequest { entity, state: 2 });
        rig.app.update();
        rig.packet(ALWAYS, ());
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(LOAD_BOW)));
        let once = |rig: &Rig| {
            let bone = rig.drv().overlay.unwrap().bone;
            let e = rig.app.world().entity(rig.unit);
            let player = e.get::<AnimPlayer>().unwrap();
            !player.bone(bone).unwrap().current.looping
        };
        assert!(once(&rig));
        rig.insert(fields(FIELD_UNIT_FLAGS, 0x400));
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(LOOT)));
        assert!(once(&rig));
        rig.insert(hold(HOLD));
        assert_eq!(rig.torso(), Some(LOOT), "ahead of a hold (`0x724280`)");
    }
}

/// The torso's order is the chooser's: a cast hold over the Ready idle (`0x724330`), a kit over both
/// to its end, which picks again (`0x737c85`); a Knockdown refuses it, and a seat without a lower
/// anim leaves it to the base.
#[test]
fn a_seated_passengers_ready_gives_way_to_a_kit_and_a_hold() {
    let mut rig = passenger(Some(SEAT_TORSO));
    rig.engages();
    rig.play(WAVE);
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(WAVE)));
    rig.end_torso();
    assert_eq!(rig.torso(), Some(READY));
    rig.casts(hold(HOLD));
    assert_eq!(rig.torso(), Some(HOLD));

    let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
    rig.play(KNOCKDOWN);
    rig.insert((seated(None), Engaged(0)));
    assert_eq!((rig.base(), rig.torso()), (Some(KNOCKDOWN), None));

    let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
    rig.insert((
        SeatPose {
            lower: [Some(SIT), None],
            ..Default::default()
        },
        Engaged(0),
    ));
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None), "an enter");
}

/// The end of a seat's upper start spends it, a cut one too (`0x73bbda`-`0x73bbef`, `0x748535`): the
/// loop comes after a Ready idle, a hold or a kit that cut it.
#[test]
fn a_cut_seat_upper_start_is_spent() {
    let start = || {
        let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
        rig.insert(SeatPose {
            upper: [Some(CHEER), Some(SEAT_TORSO)],
            ..seated(None)
        });
        assert_eq!(rig.torso(), Some(CHEER));
        rig
    };
    let mut rig = start();
    rig.engages();
    assert_eq!(rig.torso(), Some(READY));
    rig.disengages();
    assert_eq!(rig.torso(), Some(SEAT_TORSO), "after a Ready");
    let mut rig = start();
    rig.casts(hold(HOLD));
    assert_eq!(rig.torso(), Some(HOLD));
    rig.remove::<CastHold>();
    rig.app.update();
    assert_eq!(rig.torso(), Some(SEAT_TORSO), "after a hold");
    let mut rig = start();
    rig.play(WAVE);
    assert_eq!(rig.torso(), Some(WAVE));
    rig.end_torso();
    assert_eq!(rig.torso(), Some(SEAT_TORSO), "after a kit");
    let mut rig = start();
    rig.end_torso();
    assert_eq!(rig.torso(), Some(SEAT_TORSO), "played out");
}

/// A seat's upper anim over no lower one is the base's (`0x738e7d`-`0x738e86`), its start once and
/// then its loop, behind the Ready idle, the stand state and the state emote (`0x724653`).
#[test]
fn a_seats_upper_anim_without_a_lower_one_takes_the_base() {
    use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_NPC_EMOTESTATE};
    let upper_only = SeatPose {
        upper: [Some(CHEER), Some(SEAT_TORSO)],
        ..Default::default()
    };
    let board = || {
        let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
        rig.insert(upper_only);
        assert_eq!((rig.base(), rig.torso()), (Some(CHEER), None));
        rig
    };
    let mut rig = board();
    rig.run(900);
    assert_eq!(rig.base(), Some(CHEER));
    rig.run(300);
    assert_eq!((rig.base(), rig.torso()), (Some(SEAT_TORSO), None));
    rig.run(3000);
    assert_eq!(rig.base(), Some(SEAT_TORSO), "a loop");
    rig.play(WAVE);
    assert_eq!((rig.base(), rig.torso()), (Some(WAVE), None), "a kit");
    rig.run(1200);
    assert_eq!(rig.base(), Some(SEAT_TORSO));

    let mut rig = board();
    rig.engages();
    assert_eq!((rig.base(), rig.torso()), (Some(READY), None));
    rig.disengages();
    assert_eq!(rig.base(), Some(SEAT_TORSO), "the cut start is spent");

    rig.app.insert_resource(crate::sound::EmoteSounds(
        benilla_formats::EmoteSoundCatalog::default().with_row(7, EAT.into(), 0),
    ));
    rig.insert(benilla_session::net::ObjectStore(ObjectFields::from_pairs(
        &[(FIELD_UNIT_HEALTH, 100), (FIELD_UNIT_NPC_EMOTESTATE, 7)],
    )));
    assert_eq!((rig.base(), rig.torso()), (Some(EAT), None));

    let mut rig = board();
    rig.stands(1);
    assert_eq!((rig.base(), rig.torso()), (Some(96), None));
}

/// The stand-state stage (`0x71e1f0`) puts a seated passenger's pose on its torso over the seat's
/// lower anim: the way down once, the pose, the way up, then the seat's upper anim. It goes behind the
/// Ready idle and ahead of the state emote.
#[test]
fn a_seated_passengers_stand_state_takes_its_torso() {
    let clips = [(READY, 1.0, true), (99, 1.0, false), (100, 1.0, true)];
    for upper in [None, Some(SEAT_TORSO)] {
        let mut rig = Rig::with_clips(&clips);
        // The seat's own anim is another than the pose's.
        rig.insert(SeatPose {
            lower: [None, Some(MOUNT)],
            ..seated(upper)
        });
        assert_eq!((rig.base(), rig.torso()), (Some(MOUNT), upper));
        rig.stands(1);
        assert_eq!((rig.base(), rig.torso()), (Some(MOUNT), Some(96)));
        rig.end_torso();
        // Without an upper anim only an upper-body pick follows (`0x737d18`-`0x737d3b`).
        assert_eq!(rig.torso(), upper.map(|_| SIT), "sat down");
        rig.run(2100);
        // The base's own end picks too (`0x73ba72`), which seats the pose with no upper anim again.
        assert_eq!(rig.torso(), Some(SIT), "holds the pose");
        if upper.is_some() {
            rig.end_torso();
            assert_eq!(rig.torso(), Some(SIT), "past its passes");
        }
        rig.engages();
        assert_eq!(rig.torso(), Some(READY), "ahead of the pose");
        rig.disengages();
        assert_eq!(rig.torso(), Some(SIT));
        rig.stands(3);
        assert_eq!(rig.torso(), Some(100), "from another state");
        rig.stands(1);
        rig.stands(0);
        assert_eq!((rig.base(), rig.torso()), (Some(MOUNT), Some(98)));
        rig.end_torso();
        assert_eq!((rig.base(), rig.torso()), (Some(MOUNT), upper));
    }
}

/// A looping torso pick runs the passes its arm rolled, then the end picks again (`0x737c85`); the
/// state emote's own end cuts it at once (`0x738b84`, `0x738eae`-`0x738edb`).
#[test]
fn a_seated_passengers_looping_pick_ends_with_its_passes() {
    use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_NPC_EMOTESTATE};
    let emote = |state| {
        benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_NPC_EMOTESTATE, state),
        ]))
    };
    let mut rig = passenger(None);
    rig.app.insert_resource(crate::sound::EmoteSounds(
        benilla_formats::EmoteSoundCatalog::default().with_row(7, EAT.into(), 0),
    ));
    rig.insert(emote(7));
    rig.run(3000);
    assert_eq!(rig.torso(), Some(EAT), "each end picks it again");
    rig.insert(emote(0));
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None));
}

/// A re-pick with no anim (`0x73ac92`) or a Stand cuts what it finds on the torso and shows the seat's
/// pose (`0x738b84`, `0x738eae`-`0x738edb`): a stand pose, a shuffle, a loot kneel, an emote kit.
#[test]
fn a_pick_with_no_anim_clears_a_seated_passengers_torso() {
    use benilla_protocol::field::{FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_NPC_EMOTESTATE};
    let fields = |field, value| {
        benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 100),
            (field, value),
        ]))
    };
    let board = || {
        let mut rig = Rig::with_clips(&[
            (102, 1.0, true),
            (103, 1.0, true),
            (11, 1.0, true),
            (LOOT, 1.0, false),
        ]);
        rig.insert(seated(None));
        rig
    };
    let mut rig = board();
    rig.stands(4);
    assert_eq!(rig.torso(), Some(102));
    rig.stands(5);
    assert_eq!(rig.torso(), Some(103));
    rig.stands(0);
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None), "a chair");

    let mut rig = board();
    rig.moves(move_flags::LEFT);
    assert_eq!(rig.torso(), Some(11));
    rig.moves(MoveFlags::empty());
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None), "a turn");

    let mut rig = board();
    rig.insert(fields(FIELD_UNIT_FLAGS, 0x400));
    assert_eq!(rig.torso(), Some(LOOT));
    rig.insert(fields(FIELD_UNIT_FLAGS, 0));
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None), "a loot");

    let mut rig = board();
    rig.app.insert_resource(crate::sound::EmoteSounds(
        benilla_formats::EmoteSoundCatalog::default().with_row(26, STAND.into(), 0),
    ));
    rig.play(WAVE);
    assert_eq!(rig.torso(), Some(WAVE));
    rig.insert(fields(FIELD_UNIT_NPC_EMOTESTATE, 26));
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None), "a Stand");
}

/// A re-pick of a looting passenger offers no anim over its kneel (`0x7242fd`), and the kneel plays on.
/// 12340 plays 0 for it (`0x73ac7e`-`0x73ac92`) and cuts it.
#[test]
fn a_re_pick_leaves_a_seated_looters_kneel() {
    use benilla_protocol::field::{FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH};
    let mut rig = passenger(None);
    let looting = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
        (FIELD_UNIT_HEALTH, 100),
        (FIELD_UNIT_FLAGS, 0x400),
    ]));
    rig.packet(ALWAYS, looting);
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(LOOT)));
    rig.packet(ALWAYS, ());
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(LOOT)));
}

/// Under the base's own end bit `0x20` is clear (`0x73bee8`, `0x738a51`): a pick with no anim leaves
/// the torso as it is, and the seat's upper anim takes it from a kit (`0x73b574`), a swing too.
#[test]
fn the_bases_own_end_leaves_the_torso_or_gives_it_the_seats_anim() {
    const LAUGH: u16 = 70;
    const LONG_SWING: u16 = 18;
    let clips = [(LAUGH, 20.0, false), (LONG_SWING, 20.0, false)];
    for id in [LAUGH, LONG_SWING] {
        for upper in [None, Some(SEAT_TORSO)] {
            let mut rig = Rig::with_clips(&clips);
            rig.insert(seated(upper));
            rig.app.update();
            rig.play(id);
            assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(id)));
            rig.run(3000);
            assert_eq!((rig.base(), rig.torso()), (Some(SIT), upper.or(Some(id))));
        }
    }
}

/// What the torso holds decides what may replace it (`0x738bdd`-`0x738c41`): a melee, Ready, cast or
/// precast anim stays under a Ready idle, a shuffle or no anim, to its own end, and any other
/// pick cuts it; an emote gives way to all.
#[test]
fn a_seated_passengers_fighting_torso_outlasts_a_ready_idle() {
    let clips = [
        (READY, 1.0, true),
        (26, 1.0, true),
        (11, 1.0, true),
        (102, 1.0, true),
    ];
    let board = |id: u16| {
        let mut rig = Rig::with_clips(&clips);
        rig.insert(seated(None));
        if id == HOLD {
            rig.casts(hold(HOLD));
            rig.remove::<CastHold>();
        } else {
            rig.play(id);
        }
        assert_eq!(rig.torso(), Some(id));
        rig
    };
    for id in [HOLD, MELEE, CAST] {
        let mut rig = board(id);
        rig.engages();
        assert_eq!(rig.torso(), Some(id), "a Ready idle over {id}");
        rig.end_torso();
        assert_eq!(rig.torso(), Some(READY), "{id} over");
        let mut rig = board(id);
        rig.moves(move_flags::LEFT);
        assert_eq!(rig.torso(), Some(id), "a turn over {id}");
        let mut rig = board(id);
        rig.stands(4);
        assert_eq!(rig.torso(), Some(102), "a chair over {id}");
    }
    let mut rig = board(WAVE);
    rig.engages();
    assert_eq!(rig.torso(), Some(READY), "over an emote");
    // Another weapon's Ready waits for the end of this one's pass.
    let ready = super::super::select::ready_anim(Some((2, 7)), None);
    assert_ne!(ready, READY);
    rig.insert(Wielded {
        main: Some((2, 7)),
        ..Default::default()
    });
    assert_eq!(rig.torso(), Some(READY), "a new weapon");
    rig.end_torso();
    assert_eq!(rig.torso(), Some(ready));
}

/// The submerge stage on a seated passenger's torso: under a playing Submerge or Birth every re-pick
/// offers no anim (`0x71dffc`), which the base's own end leaves to it and an event cuts to the seat's
/// pose; then Submerged. Out to 0 plays Birth ahead of Emerge (`0x73f17a`), to
/// any other state the chooser's Emerge first (`0x71e044`), and a model without them goes on to the
/// next stages (`0x71e064`).
#[test]
fn a_seated_passenger_submerges_on_its_torso() {
    const EMERGE: u16 = 224;
    let clips = [(READY, 1.0, true), (EMERGE, 1.0, false), (102, 1.0, true)];
    let long = |rig: &mut Rig| {
        let bone = rig.drv().overlay.unwrap().bone;
        let now = clock_now(&rig.app);
        let mut e = rig.app.world_mut().entity_mut(rig.unit);
        let mut player = e.get_mut::<AnimPlayer>().unwrap();
        player.set_bone_speed(bone, 0.0, now);
    };
    let mut rig = Rig::with_clips(&clips);
    rig.insert(seated(Some(SEAT_TORSO)));
    rig.stands(9);
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(SUBMERGE)));
    long(&mut rig);
    rig.run(3000);
    assert_eq!(rig.torso(), Some(SUBMERGE), "under the base's end");
    rig.end_torso();
    assert_eq!(rig.torso(), Some(SUBMERGED));
    rig.stands(0);
    assert_eq!(rig.torso(), Some(BIRTH));
    long(&mut rig);
    rig.run(3000);
    assert_eq!(rig.torso(), Some(BIRTH), "a Birth holds too");
    rig.end_torso();
    assert_eq!(rig.torso(), Some(SEAT_TORSO));

    let mut rig = Rig::with_clips(&clips);
    rig.insert(seated(Some(SEAT_TORSO)));
    rig.stands(9);
    rig.engages();
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None), "an event");
    rig.disengages();
    assert_eq!(rig.torso(), Some(SUBMERGED), "the next, its bit gone");

    let mut rig = Rig::with_clips(&clips);
    rig.insert(seated(None));
    rig.stands(9);
    rig.end_torso();
    rig.stands(4);
    assert_eq!(rig.torso(), Some(EMERGE), "to a chair");

    let mut rig = Rig::with_clips(&clips);
    let mut e = rig.app.world_mut().entity_mut(rig.unit);
    let mut anims = e.get_mut::<ModelAnimations>().unwrap();
    for id in [EMERGE, BIRTH] {
        anims.animation_lookup[usize::from(id)] = 0xffff;
    }
    rig.insert(seated(None));
    rig.stands(9);
    rig.end_torso();
    rig.stands(4);
    assert_eq!(rig.torso(), Some(102), "a model without them");
}

/// `0x72465c`: the anim asked for while a seated passenger's model loaded goes on its torso, behind
/// the seat's upper anim and every claim.
#[test]
fn a_loading_passengers_anim_plays_on_its_torso() {
    for (upper, engaged, want) in [
        (None, false, Some(WAVE)),
        (Some(SEAT_TORSO), false, Some(SEAT_TORSO)),
        (None, true, Some(READY)),
    ] {
        let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
        rig.unload();
        rig.insert(seated(upper));
        if engaged {
            rig.engages();
        }
        rig.play(WAVE);
        rig.app.update();
        rig.load();
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), want));
        rig.app.update();
        assert_eq!(rig.torso(), want);
        if want == Some(WAVE) {
            rig.end_torso();
            assert_eq!((rig.base(), rig.torso()), (Some(SIT), None), "once");
        }
    }
}

/// A seat taken over a playing base with nothing to pick leaves that anim on the torso
/// (`0x738eb5`-`0x738edb`) to its end, but a Stand (`0x738ec3`).
#[test]
fn a_seat_keeps_the_old_base_anim_on_the_torso() {
    let mut rig = Rig::new();
    rig.moves(move_flags::FORWARD);
    rig.app.update();
    assert_eq!(rig.base(), Some(RUN));
    rig.app
        .world_mut()
        .entity_mut(rig.unit)
        .insert(MovementState::default());
    rig.insert(seated(None));
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(RUN)));
    rig.end_torso();
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None));
}

/// A kit's play takes the same routing: a Stand clears the torso, a shuffle goes under a swing. An
/// attack start of its pass is no re-pick (`0x754ff0`).
#[test]
fn a_kit_over_a_seat_routes_by_what_plays() {
    let mut rig = Rig::with_clips(&[(READY, 1.0, true), (11, 1.0, true)]);
    rig.insert(seated(None));
    rig.play(WAVE);
    rig.play(STAND);
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None));
    rig.play(MELEE);
    rig.play(11);
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(MELEE)));
    rig.play(EAT);
    assert_eq!(rig.torso(), Some(EAT));
    rig.queue(WAVE, false);
    rig.insert(Engaged(0));
    assert_eq!(rig.torso(), Some(WAVE));
}

/// A kit's play and a stand change of one pass are two base plays, in their arrival order (`0x73b389`,
/// `0x73f112`, `0x73f1ad`): the later has the torso, and an earlier Submerge is picked at its loop
/// after the kit (`0x71e034`).
#[test]
fn a_kit_and_a_stand_change_of_one_pass_play_in_arrival_order() {
    let stands = |stand_state| MovementState {
        stand_state,
        ..Default::default()
    };
    for (state, anim, after) in [(4, 102, 102), (9, SUBMERGE, SUBMERGED)] {
        for kit in [WAVE, MELEE] {
            let board = || {
                let mut rig = Rig::with_clips(&[(102, 1.0, true)]);
                rig.insert(seated(Some(SEAT_TORSO)));
                rig
            };
            let mut rig = board();
            rig.queue(kit, false);
            rig.packet(RepickBy::STAND, stands(state));
            rig.app.update();
            assert_eq!(rig.torso(), Some(anim), "{kit}, then state {state}");
            let mut rig = board();
            rig.packet(RepickBy::STAND, stands(state));
            rig.queue(kit, false);
            rig.app.update();
            assert_eq!(rig.torso(), Some(kit), "state {state}, then {kit}");
            rig.end_torso();
            assert_eq!(rig.torso(), Some(after), "{kit} over");
        }
    }
}

/// So are a kit and the re-pick of a state emote (`0x73f4d9`), a cast's end or a cast hold; two kits
/// with a re-pick between them leave the second.
#[test]
fn a_kit_and_a_re_pick_of_one_pass_play_in_arrival_order() {
    let board = || {
        let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
        rig.app.insert_resource(eat_emote());
        rig.insert(seated(None));
        rig
    };
    let mut rig = board();
    rig.queue(WAVE, false);
    rig.packet(ALWAYS, emote_state(7));
    rig.app.update();
    assert_eq!(rig.torso(), Some(EAT), "a state emote behind the wave");
    let mut rig = board();
    rig.packet(ALWAYS, emote_state(7));
    rig.queue(WAVE, false);
    rig.app.update();
    assert_eq!(rig.torso(), Some(WAVE), "a wave behind the state emote");
    let mut rig = board();
    rig.queue(WAVE, false);
    rig.packet(ALWAYS, emote_state(7));
    rig.queue(CHEER, false);
    rig.app.update();
    assert_eq!(rig.torso(), Some(CHEER), "the second kit");
    // A cast's end re-picks over the kit ahead of it (`0x7fec7a`).
    let mut rig = board();
    rig.engages();
    rig.queue(WAVE, false);
    rig.seq += 1;
    let (entity, seq) = (rig.unit, rig.seq);
    ALWAYS.stamp_at(rig.app.world_mut(), entity, seq);
    rig.app.update();
    assert_eq!(rig.torso(), Some(READY), "a cast's end");
    for behind in [false, true] {
        let mut rig = board();
        if behind {
            rig.queue(WAVE, false);
        }
        rig.queue_cast(hold(HOLD), None);
        if !behind {
            rig.queue(WAVE, false);
        }
        rig.app.update();
        let want = if behind { HOLD } else { WAVE };
        assert_eq!(rig.torso(), Some(want), "a hold behind the wave: {behind}");
    }
}

/// A seated wave or swing outlives an attack start and an attack stop of its frame: neither calls the
/// re-pick (`0x756834`-`0x75689c`, `0x756b75`).
#[test]
fn a_seated_kit_outlives_an_attack_start_and_an_attack_stop() {
    for kit in [WAVE, MELEE] {
        for behind in [true, false] {
            let mut rig = passenger(None);
            for starts in [true, false] {
                let packet = |rig: &mut Rig| {
                    if starts {
                        let mut e = rig.app.world_mut().entity_mut(rig.unit);
                        e.insert(Engaged(9));
                    } else {
                        rig.remove::<Engaged>();
                    }
                };
                if !behind {
                    packet(&mut rig);
                }
                rig.queue(kit, false);
                if behind {
                    packet(&mut rig);
                }
                for _ in 0..3 {
                    rig.app.update();
                    let seen = (rig.base(), rig.torso());
                    assert_eq!(seen, (Some(SIT), Some(kit)), "starts {starts}");
                }
            }
        }
    }
}

/// Off a seat the base's plays keep their arrival order too: a stand change's own play (`0x73f112`,
/// `0x73f1ad`) and a kit's (`0x73b389`), the later one last.
#[test]
fn a_kit_and_a_stand_change_of_one_pass_take_the_base_in_arrival_order() {
    let stands = |stand_state| MovementState {
        stand_state,
        ..Default::default()
    };
    for (state, down, held) in [(1, 96, SIT), (9, SUBMERGE, SUBMERGED)] {
        let mut rig = Rig::new();
        rig.queue(SPECIAL, false);
        rig.packet(RepickBy::STAND, stands(state));
        rig.app.update();
        assert_eq!(rig.base(), Some(down), "the kit, then state {state}");
        rig.run(1500);
        assert_eq!(rig.base(), Some(held));

        let mut rig = Rig::new();
        rig.packet(RepickBy::STAND, stands(state));
        rig.queue(SPECIAL, false);
        rig.app.update();
        assert_eq!(rig.base(), Some(SPECIAL), "state {state}, then the kit");
        rig.app.update();
        assert_eq!(rig.base(), Some(SPECIAL));
        rig.run(1500);
        assert_eq!(rig.base(), Some(held), "the kit over");
    }
}

/// A Stand asked for over a Stand plays on, by the id last asked for on the bone and not by its clip
/// (`0x738000`, `0x82673c`): a kit whose anim the model lacks starts the Stand it falls back to again.
#[test]
fn a_kit_that_falls_back_to_stand_starts_it_again() {
    const LACKED: u16 = 126;
    for (asked, restarts) in [(STAND, false), (LACKED, true)] {
        let mut rig = Rig::new();
        advance(&mut rig.app, 500);
        let before = base_time(&rig);
        assert!(before > 0.4, "{before}");
        rig.play(asked);
        assert_eq!(rig.base(), Some(STAND));
        assert_eq!(base_time(&rig) < before, restarts, "{asked}");
        advance(&mut rig.app, 300);
        // The fallback's id is the one asked for, so a Stand is a new anim over it.
        let before = base_time(&rig);
        rig.play(STAND);
        assert_eq!(base_time(&rig) < before, restarts, "a Stand over {asked}");
    }
}

/// A state emote's re-pick (`0x73f4d9`) cuts the kit ahead of it off a seat too, and a kit behind it
/// plays.
#[test]
fn a_state_emote_and_a_kit_of_one_pass_take_the_base_in_arrival_order() {
    for emote_last in [true, false] {
        let mut rig = Rig::new();
        rig.app.insert_resource(eat_emote());
        if emote_last {
            rig.queue(SPECIAL, false);
        }
        rig.packet(ALWAYS, emote_state(7));
        if !emote_last {
            rig.queue(SPECIAL, false);
        }
        rig.app.update();
        rig.app.update();
        let want = if emote_last { EAT } else { SPECIAL };
        assert_eq!(rig.base(), Some(want));
        rig.run(1500);
        assert_eq!(rig.base(), Some(EAT));
    }
}

/// Our melee enter's re-pick (`0x6e286d`) picks a running swing again (`0x71e0ff`-`0x71e117`), which
/// parks it over itself at twice its rate (`0x7387d1`); any other picks the Ready idle.
#[test]
fn our_melee_enter_keeps_a_running_swing() {
    for (by, keeps) in [(RepickBy::ENTER, true), (ALWAYS, false)] {
        let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
        rig.play(MELEE);
        rig.packet(by, Engaged(9));
        rig.app.update();
        rig.app.update();
        let want = if keeps { MELEE } else { READY };
        assert_eq!(rig.base(), Some(want), "{by:?}");
        assert_eq!(rig.drv().deferred, keeps.then_some(MELEE), "{by:?}");
        if keeps {
            let idx = rig.nodes[&MELEE];
            let player = rig
                .app
                .world()
                .entity(rig.unit)
                .get::<AnimPlayer>()
                .unwrap();
            assert_eq!(
                player
                    .root()
                    .filter(|s| s.current.clip == Some(idx))
                    .unwrap()
                    .current
                    .rate,
                2.0
            );
        }
        let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
        rig.packet(by, Engaged(9));
        rig.app.update();
        assert_eq!(rig.base(), Some(READY), "{by:?}: no swing");
    }
}

/// A passenger killed in its seat plays no death without `UNIT_FIELD_FLAGS_2 & 0x20000`
/// (`0x729277`-`0x72929d`) and picks none (`0x724089`-`0x7240a3`): its seat's anims stay until the seat
/// state goes to 5 or 0, where the death plays (`0x748ce3`-`0x748cf2`). With the flag it dies at once.
#[test]
fn a_passenger_killed_in_its_seat_dies_as_it_leaves() {
    use crate::units::vehicle::{Passenger, SEATED};
    let killed = |flags2| {
        benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS_2, flags2),
        ]))
    };
    let seat = |state| Passenger {
        vehicle: 5,
        seat: 0,
        state,
    };
    for (leaves_by, upper) in [
        (Some(5), None),
        (None, None),
        (Some(5), Some(SEAT_TORSO)),
        (None, Some(SEAT_TORSO)),
    ] {
        let mut rig = passenger(upper);
        rig.insert(seat(SEATED));
        rig.insert(killed(0));
        for _ in 0..12 {
            assert_eq!((rig.base(), rig.torso()), (Some(SIT), upper), "seated");
            advance(&mut rig.app, 100);
        }
        // Every other play is refused on the dead (`0x73864f`).
        rig.play(WAVE);
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), upper), "a kit");
        // The exit's pre-delay is no exit yet.
        rig.insert(seat(4));
        assert_eq!(rig.base(), Some(SIT), "state 4");
        rig.remove::<SeatPose>();
        match leaves_by {
            Some(state) => rig.insert(seat(state)),
            None => {
                rig.remove::<Passenger>();
                rig.app.update();
            }
        }
        assert_eq!(rig.base(), Some(DEATH), "leaves by {leaves_by:?}");
        assert!(base_time(&rig) < 0.01, "from its start");
    }
    let mut rig = passenger(None);
    rig.insert(seat(SEATED));
    rig.insert(killed(0x2_0000));
    assert_eq!(rig.base(), Some(DEATH), "under the flag");
}

/// The feign flag's play (`0x73c639`) and stand state 7's (`0x73f130`) ask for no seat: they lie a
/// passenger down where it sits, one held dead there too. The dynamic dead bit alone runs the gated
/// death (`0x740623`, `0x729277`), so it stays seated.
#[test]
fn a_seated_feign_or_dead_stand_state_lies_down_in_its_seat() {
    use benilla_protocol::field::{
        FIELD_UNIT_BYTES_1, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_FLAGS_2, FIELD_UNIT_HEALTH,
        FIELD_UNIT_MAXHEALTH,
    };
    let unit = |health, more: &[(u16, u32)]| {
        let mut fields = vec![(FIELD_UNIT_MAXHEALTH, 100), (FIELD_UNIT_HEALTH, health)];
        fields.extend(more);
        benilla_session::net::ObjectStore(ObjectFields::from_pairs(&fields))
    };
    let bit = (FIELD_UNIT_DYNAMIC_FLAGS, 0x20);
    let feign = [bit, (FIELD_UNIT_FLAGS_2, 1)];
    let lies = [(FIELD_UNIT_BYTES_1, 7)];
    let board = || {
        let mut rig = passenger(Some(SEAT_TORSO));
        rig.insert(crate::units::vehicle::Passenger {
            vehicle: 5,
            seat: 0,
            state: crate::units::vehicle::SEATED,
        });
        rig
    };
    for more in [&feign[..], &lies[..]] {
        for held in [None, Some(unit(100, &[bit])), Some(unit(0, &[]))] {
            let mut rig = board();
            let health = held.as_ref().map_or(100, |h| h.0.unit_health().unwrap());
            if let Some(held) = held {
                rig.insert(held);
                rig.run(300);
                assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(SEAT_TORSO)));
            }
            rig.insert(unit(health, more));
            assert_eq!(rig.base(), Some(DEATH), "{more:?} at {health}");
            assert!(base_time(&rig) < 0.01, "from its start");
            rig.run(300);
            assert_eq!(rig.base(), Some(DEATH), "{more:?} at {health}: held");
            // A kill on the one lying puts it back in no seat pose.
            rig.insert(unit(0, more));
            rig.run(300);
            assert_eq!(rig.base(), Some(DEATH), "{more:?}: killed after");
        }
    }
}

/// Our loot's kneel and its clear take their turn among a frame's plays (`0x6daf2e`, `0x6cede1`): the
/// later of the loot and a kit has the base.
#[test]
fn our_loot_and_a_kit_of_one_pass_take_the_base_in_arrival_order() {
    use crate::windows::loot::LootKneel;
    let looter = |kneels| {
        let mut rig = Rig::with_clips(&[(LOOT, 1.0, false)]);
        rig.app.insert_resource(LootKneel(kneels));
        rig.insert(benilla_session::net::SelfPlayer);
        if kneels {
            rig.packet(ALWAYS, ());
            rig.app.update();
            assert_eq!(rig.base(), Some(LOOT));
        }
        rig
    };
    for kneels in [true, false] {
        let settled = if kneels { LOOT } else { STAND };
        for (loot_last, want) in [(true, settled), (false, WAVE)] {
            let mut rig = looter(!kneels);
            if !loot_last {
                rig.packet(ALWAYS, ());
            }
            rig.queue(WAVE, false);
            if loot_last {
                rig.packet(ALWAYS, ());
            }
            rig.app.insert_resource(LootKneel(kneels));
            rig.app.update();
            assert_eq!(rig.base(), Some(want), "to {kneels}, last {loot_last}");
        }
        // The latch alone re-picks nothing (`0x6d56c8`).
        let mut rig = looter(false);
        rig.queue(WAVE, false);
        rig.app.update();
        rig.app.insert_resource(LootKneel(true));
        rig.run(100);
        assert_eq!(rig.base(), Some(WAVE), "a latch with no re-pick");
    }
}

/// The end of a seat's lower start is the base's own (`0x748541`, `0x73b554`-`0x73b574`), its bit
/// `0x20` clear: a pick with no anim leaves the torso as it is, an empty one too (`0x738ec3`), and the
/// seat's upper anim takes it.
#[test]
fn a_seats_lower_start_ends_as_the_bases_own_end() {
    const LAUGH: u16 = 70;
    let clips = [(LAUGH, 20.0, false), (102, 20.0, true)];
    let board = |start, upper| {
        let mut rig = Rig::with_clips(&clips);
        rig.insert(SeatPose {
            lower: [Some(start), Some(SIT)],
            ..seated(upper)
        });
        assert_eq!((rig.base(), rig.torso()), (Some(start), upper));
        rig
    };
    // A start whose clip loops ends with its one pass too.
    for start in [CHEER, MOUNT] {
        for upper in [None, Some(SEAT_TORSO)] {
            let mut rig = board(start, upper);
            rig.run(3000);
            assert_eq!((rig.base(), rig.torso()), (Some(SIT), upper), "{start}");

            let mut rig = board(start, upper);
            rig.play(LAUGH);
            rig.run(3000);
            let want = (Some(SIT), upper.or(Some(LAUGH)));
            assert_eq!((rig.base(), rig.torso()), want, "a kit over {start}");
        }
        let mut rig = board(start, None);
        rig.stands(4);
        assert_eq!(rig.torso(), Some(102));
        rig.run(3000);
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(102)), "a chair");
    }
    // An event of the same pass runs behind the end, over the loop it put on the base.
    let mut rig = board(CHEER, None);
    rig.stands(4);
    rig.stop_base();
    rig.stands(0);
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None), "an event");
}

/// The whole routing of a base play over a seat's lower anim.
#[test]
fn a_base_play_over_a_seat_routes_by_what_plays() {
    use super::super::mode::{SeatedPlay, TorsoPlay};
    use TorsoPlay::{Base, Keep, Kit, Request};
    let plain = SeatedPlay {
        catalog: None,
        torso: None,
        base: Some(MOUNT),
        precast: false,
        ranged: false,
        whole_body: false,
        swims: false,
        own_end: false,
        kit: false,
    };
    let on = |torso| SeatedPlay {
        torso: Some(torso),
        ..plain
    };
    let ended = |torso| SeatedPlay {
        own_end: true,
        ..on(torso)
    };
    let work = 69;
    let shuffle = 11;
    for (play, id, want) in [
        (plain, STAND, Base),
        (plain, WAVE, Request),
        (
            SeatedPlay {
                base: Some(STAND),
                ..plain
            },
            STAND,
            Keep,
        ),
        (on(WAVE), STAND, Base),
        (on(WAVE), shuffle, Request),
        // `0x738bdd`, `0x738bfc`: a cast up or a drawn bow guards any torso.
        (
            SeatedPlay {
                precast: true,
                ..on(WAVE)
            },
            STAND,
            Keep,
        ),
        (
            SeatedPlay {
                ranged: true,
                ..on(WAVE)
            },
            READY,
            Keep,
        ),
        (
            SeatedPlay {
                ranged: true,
                ..plain
            },
            READY,
            Base,
        ),
        (
            SeatedPlay {
                precast: true,
                ..on(STAND)
            },
            READY,
            Request,
        ),
        // `0x738c09`-`0x738c23`.
        (on(MELEE), READY, Keep),
        (on(READY), shuffle, Keep),
        (on(MELEE), work, Request),
        (on(CAST), WAVE, Request),
        (on(HOLD), LOOT, Request),
        // `0x738ff0`-`0x73909d`.
        (ended(WAVE), STAND, Keep),
        (ended(WAVE), READY, Request),
        (ended(READY), READY, Keep),
        (ended(MELEE), SEAT_TORSO, Request),
        (ended(MELEE), HOLD, Request),
        (ended(CAST), HOLD, Keep),
        (
            SeatedPlay {
                base: Some(MELEE),
                ..ended(WAVE)
            },
            shuffle,
            Base,
        ),
        (ended(MELEE), EAT, Request),
        // `0x738d0e`: the whole body.
        (
            SeatedPlay {
                whole_body: true,
                ..on(MELEE)
            },
            READY,
            Request,
        ),
        (
            SeatedPlay {
                whole_body: true,
                ..on(WAVE)
            },
            STAND,
            Keep,
        ),
        (on(READY), SPECIAL, Request),
        // `0x71e400`: the kit's anim takes a playing torso, or a base slot that goes there.
        (
            SeatedPlay {
                kit: true,
                ..on(READY)
            },
            STAND,
            Kit,
        ),
        (
            SeatedPlay {
                kit: true,
                ..ended(MELEE)
            },
            READY,
            Kit,
        ),
        (SeatedPlay { kit: true, ..plain }, STAND, Kit),
        (SeatedPlay { kit: true, ..plain }, WAVE, Request),
    ] {
        assert_eq!(play.torso(id), want, "{id} over {:?}", play.torso);
    }
}

/// Every stand state's anim (`0x71e223`-`0x71e304`).
#[test]
fn each_stand_state_names_its_anim() {
    let pick = |prev, stand| super::super::select::stand_pick(prev, stand, None, false, false);
    let anims = [
        (0, 1, 96),
        (1, 1, 97),
        (0, 3, 99),
        (3, 3, 100),
        (0, 4, 102),
        (4, 5, 103),
        (0, 6, 104),
        (0, 7, 6),
        (0, 8, 114),
        (8, 8, 115),
        (1, 0, 98),
        (3, 0, 101),
        (8, 0, 116),
    ];
    for (prev, stand, id) in anims {
        assert_eq!(pick(prev, stand), Some(Some(id)), "{prev} to {stand}");
    }
    for (prev, stand) in [(0, 0), (4, 0), (0, 2), (0, 9)] {
        assert_eq!(pick(prev, stand), None, "{prev} to {stand}");
    }
    assert_eq!(pick(7, 7), Some(None), "lies on");
}

/// A timed cast's precast is a base play (`0x73b389`): it cuts a live one-shot at once, and the pick
/// holds it.
#[test]
fn a_timed_precast_takes_the_base_over_a_live_one_shot() {
    let mut rig = Rig::new();
    rig.play(WAVE);
    rig.run(300);
    assert_eq!(rig.base(), Some(WAVE));
    rig.casts(hold(HOLD));
    assert_eq!(rig.base(), Some(HOLD));
    rig.run(3000);
    assert_eq!(rig.base(), Some(HOLD), "a loop");
    rig.remove::<CastHold>();
    rig.app.update();
    assert_eq!(rig.base(), Some(STAND));
}

/// An instant's precast is never played (`0x73b358`): its kit only waits for a pick (`0x724330`).
#[test]
fn a_hold_with_no_play_waits_for_the_next_pick() {
    let mut rig = Rig::new();
    rig.insert(hold(HOLD));
    rig.run(300);
    assert_eq!(rig.base(), Some(STAND));
    rig.play(WAVE);
    rig.run(1200);
    assert_eq!(rig.base(), Some(HOLD), "the wave's end picks it");
}

/// While the unit plays the spell's cast kit's anim a timed precast leaves it (`0x73b220`-`0x73b263`,
/// `0x73b35a`), and its end picks the hold (`0x7243f2`). A re-pick between them cut it.
#[test]
fn a_timed_precast_keeps_the_cast_kits_running_anim() {
    let mut rig = Rig::new();
    rig.play(CAST);
    rig.run(300);
    rig.queue_cast(hold(HOLD), Some(CAST));
    rig.app.update();
    assert_eq!(rig.base(), Some(CAST));
    rig.run(1000);
    assert_eq!(rig.base(), Some(HOLD), "its end");

    // The go and the next start of one pass.
    let mut rig = Rig::new();
    rig.queue(CAST, false);
    rig.queue_cast(hold(HOLD), Some(CAST));
    rig.app.update();
    assert_eq!(rig.base(), Some(CAST));

    // Another spell's anim is no cast kit's.
    let mut rig = Rig::new();
    rig.play(CAST);
    rig.queue_cast(hold(HOLD), Some(RELEASE));
    rig.app.update();
    assert_eq!(rig.base(), Some(HOLD));

    // A start that replaces a cast re-picks first (`0x805392`).
    let mut rig = Rig::new();
    rig.play(CAST);
    rig.seq += 1;
    ALWAYS.stamp_at(rig.app.world_mut(), rig.unit, rig.seq);
    rig.queue_cast(hold(HOLD), Some(CAST));
    rig.app.update();
    assert_eq!(rig.base(), Some(HOLD));

    // A runner's torso keeps it, and its end leaves the torso free (`0x737dbf`).
    let mut rig = Rig::new();
    rig.moves(move_flags::FORWARD);
    rig.play(CAST);
    rig.queue_cast(hold(HOLD), Some(CAST));
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(CAST)));
    rig.end_torso();
    assert_eq!((rig.base(), rig.torso()), (Some(RUN), None));
}

/// A precast of the hold that plays runs on (`0x738000`), and starts again behind a re-pick, which cut
/// it (`0x7fec7a`).
#[test]
fn a_precast_restarts_its_hold_only_behind_a_re_pick() {
    for cut in [false, true] {
        let mut rig = Rig::new();
        rig.casts(hold(HOLD));
        rig.run(400);
        if cut {
            rig.packet(ALWAYS, ());
        }
        rig.queue_cast(hold(HOLD), None);
        rig.app.update();
        assert_eq!(rig.base(), Some(HOLD));
        let player = rig.app.world().get::<AnimPlayer>(rig.unit).unwrap();
        let at = player
            .root()
            .unwrap()
            .current
            .sample_time_ms(clock_now(&rig.app)) as f32
            / 1000.0;
        assert_eq!(at < 0.1, cut, "behind a re-pick: {cut}, at {at}");
    }
}

/// A start anim plays at once over anything, the cast kit's anim too (`0x73b1ef`-`0x73b207`), for one
/// pass, whose end picks the kit's anim (`0x73bc77`, `0x724330`), or none where it names none
/// (`0x722597`).
#[test]
fn a_start_anim_plays_at_once_then_the_hold() {
    for (anim_id, after) in [(HOLD, HOLD), (0, STAND)] {
        for live in [WAVE, CAST] {
            let mut rig = Rig::new();
            rig.play(live);
            rig.casts(CastHold {
                start_anim: Some(KICK),
                ..hold(anim_id)
            });
            assert_eq!(rig.base(), Some(KICK), "over {live}");
            rig.run(800);
            assert_eq!(rig.base(), Some(KICK), "to its end");
            rig.run(500);
            // Past every end of the hold's loop: the spent start is never offered again.
            for _ in 0..30 {
                assert_eq!(rig.base(), Some(after), "over {live}");
                advance(&mut rig.app, 100);
            }
        }
    }
}

/// A precast obeys the lock (`0x7386a1`) and the arrival order (`0x73b389`): under a Knockdown it is
/// lost, and a later kit has the base.
#[test]
fn a_precast_obeys_the_lock_and_the_arrival_order() {
    let mut rig = Rig::new();
    rig.play(KNOCKDOWN);
    rig.casts(hold(HOLD));
    assert_eq!(rig.base(), Some(KNOCKDOWN));
    for precast_last in [false, true] {
        let mut rig = Rig::new();
        if precast_last {
            rig.queue(SPECIAL, false);
        }
        rig.queue_cast(hold(HOLD), None);
        if !precast_last {
            rig.queue(SPECIAL, false);
        }
        rig.app.update();
        let want = if precast_last { HOLD } else { SPECIAL };
        assert_eq!(rig.base(), Some(want));
    }
}

/// A standing caster's hold goes to its torso as it runs off (`0x738c77`), and comes back to the base
/// as it stops, at its time (`0x739067`-`0x739083`).
#[test]
fn a_hold_follows_its_caster_between_the_base_and_the_torso() {
    let mut rig = Rig::new();
    rig.casts(hold(HOLD));
    rig.moves(move_flags::FORWARD);
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(HOLD)));
    rig.torso_clip(|a| {
        a.seek_to(0.6);
    });
    rig.moves(MoveFlags::empty());
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(HOLD), None));
    assert!(base_time(&rig) >= 0.6, "from {}", base_time(&rig));
}

/// A runner's stop is a re-pick whose Stand or Ready idle takes the torso's cast or swing down to the
/// base at its time (`0x73901d`-`0x73909d`); the torso plays on beside it, as -1 arms nothing there
/// (`0x73804b`), so a later re-pick finds it again and cuts neither, and the end of both picks the
/// idle. Any other anim stays on the torso over the idle (`0x738c92`).
#[test]
fn a_stop_takes_a_torsos_cast_or_swing_down_to_the_base() {
    for (kit, engaged, down) in [
        (CAST, false, true),
        (RELEASE, false, true),
        (MELEE, false, true),
        (MELEE, true, true),
        (CAST, true, true),
        (WAVE, false, false),
        (WAVE, true, false),
    ] {
        let told = format!("{kit}, engaged {engaged}");
        let idle = if engaged { READY } else { STAND };
        let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
        rig.moves(move_flags::FORWARD);
        rig.play(kit);
        assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(kit)), "{told}");
        if engaged {
            rig.insert(Engaged(0));
        }
        rig.torso_clip(|a| {
            a.seek_to(0.4);
        });
        rig.moves(MoveFlags::empty());
        rig.app.update();
        let want = if down { kit } else { idle };
        assert_eq!((rig.base(), rig.torso()), (Some(want), Some(kit)), "{told}");
        if !down {
            continue;
        }
        let at = base_time(&rig);
        assert!((0.4..0.6).contains(&at), "{told}: at {at}");
        rig.run(200);
        rig.packet(ALWAYS, ());
        rig.app.update();
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(kit), Some(kit)), "{told}");
        assert!(base_time(&rig) > at, "{told}: from its start");
        // The run again leaves the torso's alone (`0x738c77`).
        rig.moves(move_flags::FORWARD);
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(kit)), "{told}");
        rig.moves(MoveFlags::empty());
        rig.app.update();
        assert_eq!(rig.base(), Some(kit), "{told}");
        rig.stop_base();
        rig.end_torso();
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(idle), None), "{told}");
    }
}

/// A swing that misses after its runner stopped plays on the torso and the base (`0x73901d`-
/// `0x73909d`): the slow-down takes both, so the base never jumps back to a slower torso's time.
#[test]
fn a_missed_swing_slows_on_the_torso_and_the_base() {
    let mut rig = Rig::new();
    rig.moves(move_flags::FORWARD);
    rig.play(MELEE);
    rig.run(400);
    rig.moves(MoveFlags::empty());
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(MELEE), Some(MELEE)));
    let unit = rig.unit;
    rig.app
        .world_mut()
        .write_message(crate::units::creature_anim::SwingSlowdown(unit));
    rig.app.update();
    let torso = rig.drv().overlay.unwrap().bone;
    let slot = |rig: &Rig, bone| {
        let player = rig.app.world().get::<AnimPlayer>(unit).unwrap();
        let slot = player.bone(bone)?.current;
        slot.clip?;
        Some((slot.rate, slot.sample_time_ms(clock_now(&rig.app))))
    };
    let mut last = 0;
    while rig.base() == Some(MELEE) {
        let (rate, at) = slot(&rig, 0).unwrap();
        assert_eq!(rate, 0.5, "the base at {at}");
        assert!(at >= last, "the base jumps back: {last} to {at}");
        if let Some((rate, torso_at)) = slot(&rig, torso) {
            assert_eq!(rate, 0.5, "the torso at {torso_at}");
            assert!(torso_at.abs_diff(at) <= 1, "{torso_at} beside {at}");
        }
        last = at;
        advance(&mut rig.app, 50);
    }
    assert!(last >= 900, "played to its end: {last}");
    assert_eq!(rig.base(), Some(STAND));
}

/// A precast over a torso's cast takes that cast down (`0x739049`), and the hold follows its end; over
/// a torso's swing it has the base itself (`0x738c92`).
#[test]
fn a_precast_after_a_stop_waits_for_the_torsos_cast() {
    for (kit, want) in [(CAST, CAST), (MELEE, HOLD)] {
        let mut rig = Rig::new();
        rig.moves(move_flags::FORWARD);
        rig.play(kit);
        rig.moves(MoveFlags::empty());
        rig.app.update();
        rig.casts(hold(HOLD));
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(want), Some(kit)), "{kit}");
        rig.stop_base();
        rig.end_torso();
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(HOLD), None), "{kit}");
    }
}

/// A stop over a torso's swing with another parked picks the parked one (`0x71e124`), which parks
/// again at the double rate and leaves the base its run (`0x7387d1`-`0x73880c`); the run's own end
/// plays it on the base (`0x7387af`, `0x738c92`).
#[test]
fn a_stop_under_a_parked_swing_leaves_the_run_to_its_end() {
    let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
    // Keep MELEE longer than RUN even at 2x speed so it still occupies the torso when RUN ends.
    for c in &mut rig
        .app
        .world_mut()
        .get_mut::<ModelAnimations>(rig.unit)
        .unwrap()
        .clips
    {
        if c.anim_id == MELEE {
            c.duration = 3.0;
        }
    }
    rig.moves(move_flags::FORWARD);
    rig.insert(Engaged(0));
    rig.play(MELEE);
    rig.play(16);
    assert_eq!(rig.drv().deferred, Some(16));
    rig.torso_clip(|a| {
        a.set_speed(1.0);
    });
    rig.moves(MoveFlags::empty());
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(MELEE)));
    assert_eq!(rig.drv().deferred, Some(16));
    let mut speed = 0.0;
    rig.torso_clip(|a| speed = a.speed());
    assert_eq!(speed, 2.0);
    for _ in 0..80 {
        if rig.base() != Some(RUN) {
            break;
        }
        advance(&mut rig.app, 50);
    }
    assert_eq!((rig.base(), rig.torso()), (Some(16), Some(MELEE)));
    assert_eq!(rig.drv().deferred, None);
}

/// A runner's parked swing is never shown: the movement stage is ahead of the combat one
/// (`0x7245b9`, `0x7245f7`), and the run's next play drops it (`0x738817`).
#[test]
fn a_runners_parked_swing_is_dropped() {
    for swing_ends_first in [true, false] {
        let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
        for c in &mut rig
            .app
            .world_mut()
            .get_mut::<ModelAnimations>(rig.unit)
            .unwrap()
            .clips
        {
            if c.anim_id == MELEE && !swing_ends_first {
                c.duration = 6.0;
            }
        }
        rig.moves(move_flags::FORWARD);
        rig.insert(Engaged(0));
        rig.play(MELEE);
        rig.play(16);
        assert_eq!(rig.drv().deferred, Some(16));
        if swing_ends_first {
            rig.end_torso();
        }
        for _ in 0..80 {
            advance(&mut rig.app, 50);
            assert_eq!(rig.base(), Some(RUN), "{swing_ends_first}");
            assert_ne!(rig.torso(), Some(16), "{swing_ends_first}");
        }
        assert_eq!(rig.drv().deferred, None, "{swing_ends_first}");
    }
}

/// A fighter that stopped gets its parked swing at the running gait's own end (`0x71e124`), not as
/// soon as the torso is free.
#[test]
fn a_stopped_fighters_parked_swing_waits_for_the_runs_end() {
    let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
    rig.moves(move_flags::FORWARD);
    rig.insert(Engaged(0));
    rig.play(MELEE);
    rig.play(16);
    rig.moves(MoveFlags::empty());
    rig.end_torso();
    rig.app.update();
    assert_eq!((rig.base(), rig.drv().deferred), (Some(RUN), Some(16)));
    for _ in 0..80 {
        if rig.base() == Some(16) {
            break;
        }
        advance(&mut rig.app, 50);
        assert_ne!(rig.torso(), Some(16));
    }
    assert_eq!((rig.base(), rig.drv().deferred), (Some(16), None));
}

/// A standing fighter's parked swing plays as soon as the swing ahead of it ends, with nothing
/// between them.
#[test]
fn a_standing_fighters_parked_swing_follows_the_live_one() {
    let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
    rig.engages();
    rig.play(MELEE);
    rig.play(16);
    assert_eq!((rig.base(), rig.drv().deferred), (Some(MELEE), Some(16)));
    for _ in 0..80 {
        if rig.base() != Some(MELEE) {
            break;
        }
        advance(&mut rig.app, 50);
    }
    assert_eq!((rig.base(), rig.drv().deferred), (Some(16), None));
}

/// A gait over a cast or swing on the base takes it up over a live torso's anim (`0x738ff7`-`0x739017`,
/// `0x738c77`), where a precast's split leaves the torso alone (`0x738c71`).
#[test]
fn a_run_lifts_the_bases_clip_over_a_live_torso() {
    for (old, new, precasts, want) in [
        (CAST, MELEE, false, MELEE),
        (WAVE, CAST, false, CAST),
        (CAST, WAVE, false, CAST),
        (CAST, MELEE, true, CAST),
    ] {
        let told = format!("{new} over {old}, precast {precasts}");
        let mut rig = Rig::new();
        rig.moves(move_flags::FORWARD);
        rig.play(old);
        rig.moves(MoveFlags::empty());
        rig.app.update();
        rig.play(new);
        assert_eq!((rig.base(), rig.torso()), (Some(new), Some(old)), "{told}");
        if precasts {
            rig.app.world_mut().entity_mut(rig.unit).insert(hold(HOLD));
        }
        rig.moves(move_flags::FORWARD);
        rig.app.update();
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(want)), "{told}");
    }
}

/// The swing goes up, and a second parks behind it, by its BehaviorID: a tier's own row counts
/// (`0x71d5b1`).
#[test]
fn a_tiers_own_swing_is_a_swing() {
    const FLY_MELEE: u16 = 247;
    let mut rig = Rig::with_clips(&[(FLY_MELEE, 1.0, false)]);
    let row = |id: u16| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior: if id == FLY_MELEE { MELEE } else { id },
        tier: 0,
    };
    let rows = [STAND, RUN, MELEE, FLY_MELEE].map(|id| (id, row(id)));
    rig.app
        .insert_resource(AnimData(AnimDataCatalog::from_rows(rows)));
    rig.play(FLY_MELEE);
    rig.play(MELEE);
    assert_eq!(rig.drv().deferred, Some(MELEE));
    rig.moves(move_flags::FORWARD);
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(FLY_MELEE)));
}

/// So does a channel's cast anim, which splits nothing (`0x739010`).
#[test]
fn a_channels_cast_anim_goes_up_over_a_live_torso() {
    let mut rig = Rig::new();
    rig.moves(move_flags::FORWARD);
    rig.play(WAVE);
    rig.moves(MoveFlags::empty());
    rig.insert((
        benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL, 20793),
        ])),
        hold(RELEASE),
    ));
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(RELEASE), Some(WAVE)));
    rig.moves(move_flags::FORWARD);
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(RELEASE)));
}

/// A base play compares its id with the base's slot alone (`0x739561`-`0x739572`, `0x738000`): one that
/// only the torso plays is armed.
#[test]
fn a_base_play_of_the_torsos_anim_is_armed() {
    let mut rig = Rig::new();
    rig.moves(move_flags::FORWARD);
    rig.play(WAVE);
    rig.moves(MoveFlags::empty());
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(STAND), Some(WAVE)));
    rig.play(WAVE);
    assert_eq!((rig.base(), rig.torso()), (Some(WAVE), Some(WAVE)));
}

/// The anims of state kits that could go down as a precast or a Ready idle does, and a Stun.
const KITS: [(u16, f32, bool); 3] = [(14, 1.0, true), (READY, 1.0, true), (52, 1.0, true)];

/// Under a state kit's anim a stop takes nothing down (`0x738db0`): the kit's anim has the base
/// (`0x71e4c7`-`0x71e514`) and a live torso's slot (`0x71e528`-`0x71e58c`), whatever its id, over a
/// cast, a swing and a hold; the effect arriving with the stop or ahead of it.
#[test]
fn a_state_kits_anim_lets_nothing_down_at_a_stop() {
    for (kit, ..) in KITS {
        for torso in [CAST, MELEE, HOLD] {
            for ahead in [false, true] {
                let told = format!("kit {kit} over {torso}, ahead {ahead}");
                let mut rig = Rig::with_clips(&KITS);
                rig.moves(move_flags::FORWARD);
                if ahead {
                    rig.insert(state_kit(kit, 0));
                    assert_eq!(rig.base(), Some(kit), "{told}");
                }
                if torso == HOLD {
                    rig.casts(hold(HOLD));
                } else {
                    rig.play(torso);
                }
                // A free torso takes the request (`0x71e52c`).
                assert_eq!(rig.torso(), Some(torso), "{told}");
                rig.app
                    .world_mut()
                    .entity_mut(rig.unit)
                    .insert(state_kit(kit, 0));
                rig.moves(MoveFlags::empty());
                rig.app.update();
                rig.app.update();
                assert_eq!((rig.base(), rig.torso()), (Some(kit), Some(kit)), "{told}");
            }
        }
    }
}

/// A one-shot's play under a state kit's anim takes nothing down either (`0x738db0`), and a second one
/// for the torso finds the kit's there (`0x71e52c`).
#[test]
fn a_play_under_a_state_kit_lays_the_kits_anim_on_a_live_torso() {
    for (kit, ..) in KITS {
        for request in [STAND, READY, HOLD, WAVE] {
            let mut rig = Rig::with_clips(&KITS);
            rig.moves(move_flags::FORWARD);
            rig.insert(state_kit(kit, 0));
            rig.play(CAST);
            assert_eq!((rig.base(), rig.torso()), (Some(kit), Some(CAST)));
            rig.play(request);
            let told = format!("{request} under {kit}");
            assert_eq!((rig.base(), rig.torso()), (Some(kit), Some(kit)), "{told}");
        }
    }
}

/// A torso's end under a state kit plays the kit's anim there (`0x737d62`-`0x737ead`), again at its own
/// end while the effect lasts, and leaves the torso free after it (`0x737dbf`).
#[test]
fn a_torsos_end_under_a_state_kit_plays_the_kits_anim() {
    let mut rig = Rig::with_clips(&KITS);
    rig.moves(move_flags::FORWARD);
    rig.insert(state_kit(14, 0));
    rig.play(CAST);
    for _ in 0..3 {
        rig.end_torso();
        assert_eq!((rig.base(), rig.torso()), (Some(14), Some(14)));
    }
    rig.moves(MoveFlags::empty());
    rig.ends_kit();
    rig.app.update();
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(STAND), Some(14)));
    rig.end_torso();
    assert_eq!((rig.base(), rig.torso()), (Some(STAND), None));
}

/// The pick a state kit's arrival asks for lifts the base's cast to a free torso and has its own anim on
/// the base alone (`0x71e52c`); the next one finds that torso live.
#[test]
fn a_state_kit_over_a_lifted_cast_waits_for_the_next_pick() {
    let mut rig = Rig::with_clips(&KITS);
    rig.play(CAST);
    rig.app
        .world_mut()
        .entity_mut(rig.unit)
        .insert(state_kit(14, 0));
    rig.moves(move_flags::FORWARD);
    rig.app.update();
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(14), Some(CAST)));
    rig.packet(ALWAYS, ());
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(14), Some(14)));
}

/// Under a state kit a re-pick (`0x7fec7a`) and a torso play of one pass keep their order: the play
/// behind it finds the torso free and has it to its end (`0x71e52c`, `0x737ead`), the one ahead gives
/// way to the kit's anim.
#[test]
fn a_re_pick_and_a_torso_play_under_a_state_kit_keep_their_order() {
    for (re_pick_first, want) in [(true, CAST), (false, 14)] {
        let mut rig = Rig::with_clips(&KITS);
        rig.moves(move_flags::FORWARD);
        rig.insert(state_kit(14, 0));
        if re_pick_first {
            rig.packet(ALWAYS, ());
        }
        rig.queue(CAST, false);
        if !re_pick_first {
            rig.packet(ALWAYS, ());
        }
        rig.app.update();
        let told = format!("the re-pick first: {re_pick_first}");
        assert_eq!((rig.base(), rig.torso()), (Some(14), Some(want)), "{told}");
        rig.app.update();
        assert_eq!(rig.torso(), Some(want), "{told}");
        rig.end_torso();
        assert_eq!(rig.torso(), Some(14), "{told}");
    }
    // A move of the pass is no re-pick behind the play.
    let mut rig = Rig::with_clips(&KITS);
    rig.insert(state_kit(14, 0));
    rig.queue(CAST, false);
    rig.moves(move_flags::FORWARD);
    assert_eq!((rig.base(), rig.torso()), (Some(14), Some(CAST)));
}

/// A torso anim whose clip loops ends at its rolled passes too, and the state kit's anim follows on a
/// standing unit (`0x73be95`, `0x737ead`).
#[test]
fn a_looping_torso_anims_end_under_a_state_kit_plays_the_kits_anim() {
    let mut rig = Rig::with_clips(&KITS);
    rig.insert(state_kit(14, 0));
    rig.play(EAT);
    assert_eq!((rig.base(), rig.torso()), (Some(14), Some(EAT)));
    rig.run(1500);
    assert_eq!((rig.base(), rig.torso()), (Some(14), Some(14)));
}

/// A swing parks behind the torso's anim while one plays there, a state kit's own too, else behind the
/// base's (`0x738795`-`0x7387d1`).
#[test]
fn a_swing_parks_behind_what_the_torso_plays_first() {
    // The effect gone, its Stun runs out on the torso: a second swing on the base is armed at once.
    let mut rig = Rig::with_clips(&KITS);
    rig.moves(move_flags::FORWARD);
    rig.insert(state_kit(14, 0));
    rig.play(CAST);
    rig.end_torso();
    rig.moves(MoveFlags::empty());
    rig.ends_kit();
    rig.app.update();
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(STAND), Some(14)));
    rig.play(MELEE);
    rig.play(16);
    assert_eq!((rig.base(), rig.torso()), (Some(16), Some(14)));
    assert_eq!(rig.drv().deferred, None);
    // A kit whose own anim is a melee one parks the swing, on the torso and on the base.
    for moves in [true, false] {
        let mut rig = Rig::with_clips(&[(57, 1.0, true), (READY, 1.0, true)]);
        rig.engages();
        rig.insert(state_kit(57, 0));
        if moves {
            rig.moves(move_flags::FORWARD);
            rig.play(CAST);
            rig.end_torso();
            assert_eq!((rig.base(), rig.torso()), (Some(57), Some(57)));
        }
        rig.play(MELEE);
        assert_eq!(rig.drv().deferred, Some(MELEE), "moves {moves}");
        assert_eq!(rig.base(), Some(57));
        let bone = match rig.drv().overlay {
            Some(ov) => ov.bone,
            None => 0,
        };
        let player = rig
            .app
            .world()
            .entity(rig.unit)
            .get::<AnimPlayer>()
            .unwrap();
        assert_eq!(player.bone(bone).unwrap().current.rate, 2.0);
        rig.app.update();
        assert_eq!(rig.drv().deferred, Some(MELEE), "moves {moves}: it waits");
        if moves {
            continue;
        }
        // The effect's end re-picks, which parks it over the kit's anim again (`0x71e124`); that
        // anim's own end plays it (`0x7387af`).
        rig.ends_kit();
        rig.app.update();
        assert_eq!(rig.base(), Some(57));
        assert_eq!(rig.drv().deferred, Some(MELEE));
        for _ in 0..40 {
            if rig.base() != Some(57) {
                break;
            }
            advance(&mut rig.app, 50);
        }
        assert_eq!(rig.base(), Some(MELEE));
        assert_eq!(rig.drv().deferred, None);
    }
}

/// While the effect lasts, the end of its melee anim on the base takes the parked swing's place
/// (`0x738db0`), at its own rate again.
#[test]
fn a_melee_kits_end_drops_the_parked_swing() {
    let mut rig = Rig::with_clips(&[(57, 1.0, true), (READY, 1.0, true)]);
    rig.engages();
    rig.insert(state_kit(57, 0));
    rig.play(MELEE);
    assert_eq!(rig.drv().deferred, Some(MELEE));
    rig.run(1500);
    assert_eq!((rig.base(), rig.torso()), (Some(57), None));
    assert_eq!(rig.drv().deferred, None);
    let player = rig
        .app
        .world()
        .entity(rig.unit)
        .get::<AnimPlayer>()
        .unwrap();
    let root = player.root().unwrap();
    assert_eq!(root.current.clip, Some(rig.nodes[&57]));
    assert_eq!(root.current.rate, 1.0);
}

/// A play for the torso arms the base's slot under a state kit (`0x738dc4`, `0x739555`): the kit's anim
/// cuts a held Birth and a fall that its own arrival's pick left.
#[test]
fn a_torso_play_under_a_state_kit_lays_the_kits_anim_on_the_base() {
    let mut rig = Rig::with_clips(&KITS);
    rig.play(BIRTH);
    rig.insert(state_kit(14, 0));
    assert_eq!((rig.base(), rig.torso()), (Some(BIRTH), None), "held");
    rig.play(EAT);
    assert_eq!((rig.base(), rig.torso()), (Some(14), Some(EAT)));
    assert!(!rig.drv().arm.holds());
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(14), Some(EAT)));

    let mut rig = Rig::with_clips(&KITS);
    rig.moves(move_flags::FALLING | move_flags::FALLING_FAR);
    assert_eq!(rig.base(), Some(FALL));
    rig.insert(state_kit(14, 0));
    assert_eq!(rig.base(), Some(FALL), "the fall stage picks none");
    rig.play(EAT);
    assert_eq!((rig.base(), rig.torso()), (Some(14), Some(EAT)));
    rig.app.update();
    assert_eq!(rig.base(), Some(14));
}

/// A state kit's tier row takes over the time of its raw anim that plays on the base
/// (`0x71e4d0`-`0x71e4da`), and starts afresh over any other.
#[test]
fn a_state_kits_tier_row_takes_over_its_raw_anims_time() {
    const TIER_ROW: u16 = 300;
    for (playing, keeps) in [(14, true), (WAVE, false)] {
        let mut rig = Rig::with_clips(&[(14, 1.0, true), (TIER_ROW, 1.0, true)]);
        let rows = [
            (STAND, STAND, 0),
            (WAVE, WAVE, 0),
            (14, 14, 0),
            (TIER_ROW, 14, 1),
        ];
        rig.app
            .insert_resource(AnimData(AnimDataCatalog::from_rows(rows.map(
                |(id, behavior, tier)| {
                    let row = AnimEntry {
                        weapon_flags: 0,
                        fallback: 0,
                        flags: 0,
                        behavior,
                        tier,
                    };
                    (id, row)
                },
            ))));
        rig.play(playing);
        advance(&mut rig.app, 500);
        rig.insert((
            benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_1, 1 << 24),
            ])),
            state_kit(14, 0),
        ));
        rig.play(CHEER);
        assert_eq!(rig.base(), Some(TIER_ROW));
        assert_eq!(base_time(&rig) > 0.4, keeps, "over {playing}");
    }
}

/// A base play finds no anim past the first pass of a kit's, however many were rolled
/// (`0x8267b0`-`0x8267bc`, `0x7174b0`): within it the anim runs on (`0x738000`), past it it starts again
/// (`0x71e4da`), its fallback on a model that lacks it too.
#[test]
fn a_base_play_past_a_kit_anims_first_pass_starts_it_again() {
    const LACKED: u16 = 126;
    for (kit, plays) in [(14, 14), (LACKED, STAND)] {
        let length = if plays == STAND { 4000 } else { 1000 };
        let mut rig = Rig::with_clips(&KITS);
        rig.replays(plays, 3);
        rig.insert(state_kit(kit, 0));
        assert_eq!(rig.base(), Some(plays));
        advance(&mut rig.app, length / 2);
        let before = base_time(&rig);
        rig.play(WAVE);
        assert!(base_time(&rig) >= before, "{kit}: the first pass runs on");
        advance(&mut rig.app, length / 2 + 300);
        assert!(base_time(&rig) > 0.2, "{kit}: the second pass");
        rig.play(WAVE);
        assert_eq!(rig.base(), Some(plays));
        assert!(base_time(&rig) < 0.1, "{kit}: from {}", base_time(&rig));
    }
}

/// A re-pick of the gait or the pose that plays keeps it in its first pass (`0x738000`) and starts it
/// again past it (`0x7174b0`).
#[test]
fn a_re_pick_past_a_loops_first_pass_starts_it_again() {
    for (stand_state, loops, length) in [(0, STAND, 4000), (1, SIT, 1000)] {
        let mut rig = Rig::new();
        rig.replays(loops, 3);
        rig.stands(2);
        rig.stands(stand_state);
        rig.run(1500);
        rig.packet(ALWAYS, ());
        rig.app.update();
        assert_eq!(rig.base(), Some(loops));
        for (wait, again) in [(length / 2, false), (length / 2 + 300, true)] {
            if !again {
                // The loop from its start.
                let node = main_node(&rig.app, rig.unit).unwrap();
                let now = clock_now(&rig.app);
                let mut e = rig.app.world_mut().entity_mut(rig.unit);
                let mut player = e.get_mut::<AnimPlayer>().unwrap();
                let root = player.bone_mut(0).unwrap();
                root.current.start_ms = now;
                root.current.offset_ms = 0;
                rig.drv_mut().loop_end = Some((node, 1));
            }
            advance(&mut rig.app, wait);
            let before = base_time(&rig);
            assert!(before > 0.2, "{loops}: {before}");
            rig.packet(ALWAYS, ());
            rig.app.update();
            assert_eq!(rig.base(), Some(loops));
            assert_eq!(base_time(&rig) < before, again, "{loops} after {wait}");
        }
    }
}

/// The torso's anim is none past its first pass too (`0x717504`-`0x717525`): the free torso takes the
/// request and not the state kit's anim (`0x71e52c`), and the same anim asked for again starts again.
#[test]
fn a_torso_past_its_anims_first_pass_is_free() {
    for (past, want) in [(false, 14), (true, WAVE)] {
        let mut rig = Rig::with_clips(&KITS);
        rig.replays(EAT, 3);
        rig.moves(move_flags::FORWARD);
        rig.insert(state_kit(14, 0));
        rig.play(EAT);
        advance(&mut rig.app, if past { 1300 } else { 500 });
        assert_eq!((rig.base(), rig.torso()), (Some(14), Some(EAT)));
        rig.play(WAVE);
        assert_eq!((rig.base(), rig.torso()), (Some(14), Some(want)), "{past}");
    }
    let mut rig = Rig::new();
    rig.replays(EAT, 3);
    rig.play(EAT);
    for (ms, again) in [(500, false), (800, true)] {
        advance(&mut rig.app, ms);
        rig.play(EAT);
        let mut at = 0.0;
        rig.torso_clip(|a| at = a.seek_time());
        assert_eq!(at < 0.2, again, "{at}");
    }
    // It plays on past the fade its restart could have cut it with.
    advance(&mut rig.app, 600);
    rig.app.update();
    let mut weight = 0.0;
    rig.torso_clip(|a| weight = a.weight());
    assert_eq!(weight, 1.0);
}

/// A swing of several passes parks the next in its first alone (`0x738795`-`0x7387d1`): past it the
/// next is armed.
#[test]
fn a_swing_past_its_first_pass_parks_nothing() {
    for (ms, parks) in [(500, true), (1300, false)] {
        let mut rig = Rig::new();
        rig.replays(MELEE, 3);
        rig.play(MELEE);
        advance(&mut rig.app, ms);
        assert_eq!(rig.base(), Some(MELEE));
        rig.play(16);
        let want = if parks { MELEE } else { 16 };
        assert_eq!(rig.base(), Some(want), "after {ms}");
        assert_eq!(rig.drv().deferred, parks.then_some(16));
    }
}

/// A swing goes up to a runner's torso in its first pass alone, past which the run finds none on the
/// base (`0x73900e`-`0x739017`).
#[test]
fn a_cast_past_its_first_pass_stays_off_the_torso() {
    for (ms, torso) in [(500, Some(CAST)), (1300, None)] {
        let mut rig = Rig::new();
        rig.replays(CAST, 3);
        rig.play(CAST);
        advance(&mut rig.app, ms);
        rig.moves(move_flags::FORWARD);
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(RUN), torso), "after {ms}");
    }
}

/// A state kit's anim takes the rate of the anim it replaces, on the base and on the torso
/// (`0x71e4ce`, `0x71e543`, `0x738065`), a reversed one from its end (`0x826b7a`), and is back at its own
/// where a base play finds none there (`0x7174ae`).
#[test]
fn a_state_kits_anim_takes_the_rate_it_finds() {
    // A parked swing's double rate.
    let mut rig = Rig::with_clips(&KITS);
    rig.replays(14, 3);
    rig.play(MELEE);
    rig.play(16);
    assert_eq!(rig.base_rate(), 2.0);
    rig.packet(ALWAYS, state_kit(14, 0));
    rig.app.update();
    assert_eq!((rig.base(), rig.base_rate()), (Some(14), 2.0));
    advance(&mut rig.app, 700);
    assert_eq!((rig.base(), rig.base_rate()), (Some(14), 2.0));
    rig.play(WAVE);
    assert_eq!((rig.base(), rig.base_rate()), (Some(14), 1.0));

    // Over an anim that ended, the authored rate.
    let mut rig = Rig::with_clips(&KITS);
    rig.play(MELEE);
    rig.play(16);
    rig.drv_mut().deferred = None;
    advance(&mut rig.app, 700);
    rig.packet(ALWAYS, state_kit(14, 0));
    rig.app.update();
    assert_eq!((rig.base(), rig.base_rate()), (Some(14), 1.0));

    // A one-shot under the effect, and a reversed anim.
    for rate in [1.4, -1.0] {
        let mut rig = Rig::with_clips(&KITS);
        rig.play(WAVE);
        advance(&mut rig.app, 100);
        let now = clock_now(&rig.app);
        let mut e = rig.app.world_mut().entity_mut(rig.unit);
        let mut player = e.get_mut::<AnimPlayer>().unwrap();
        player.set_bone_speed(0, rate, now);
        rig.packet(ALWAYS, state_kit(14, 0));
        rig.app.update();
        assert_eq!((rig.base(), rig.base_rate()), (Some(14), rate));
        let player = rig.app.world().get::<AnimPlayer>(rig.unit).unwrap();
        let at = player
            .root()
            .unwrap()
            .current
            .sample_time_ms(clock_now(&rig.app)) as f32
            / 1000.0;
        assert_eq!(at > 0.9, rate < 0.0, "{at}");
    }

    // The torso's.
    let mut rig = Rig::with_clips(&KITS);
    rig.moves(move_flags::FORWARD);
    rig.insert(state_kit(14, 0));
    rig.play(CAST);
    rig.torso_clip(|a| {
        a.set_speed(1.4);
    });
    rig.packet(ALWAYS, ());
    rig.app.update();
    assert_eq!(rig.torso(), Some(14));
    let mut rate = 0.0;
    rig.torso_clip(|a| rate = a.speed());
    assert_eq!(rate, 1.4);
}

/// A state kit's anim that replaces a seated torso's, or its seat's on the base, takes that rate as well
/// (`0x71e543`, `0x738ec5`-`0x738ed0`).
#[test]
fn a_seated_state_kits_anim_takes_the_rate_it_finds() {
    let rate = |rig: &mut Rig| {
        let mut rate = 0.0;
        rig.torso_clip(|a| rate = a.speed());
        rate
    };
    for by_play in [true, false] {
        let mut rig = Rig::with_clips(&KITS);
        rig.insert(seated(None));
        rig.app.update();
        rig.play(WAVE);
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(WAVE)));
        rig.torso_clip(|a| {
            a.set_speed(1.4);
        });
        if by_play {
            rig.app
                .world_mut()
                .entity_mut(rig.unit)
                .insert(state_kit(14, 0));
            rig.play(CHEER);
        } else {
            rig.insert(state_kit(14, 0));
        }
        assert_eq!(rig.torso(), Some(14), "by a play: {by_play}");
        assert_eq!(rate(&mut rig), 1.4, "by a play: {by_play}");
    }
}

/// A cast hold on the torso ends at its passes like any other (`0x73be95`): the pick there has the
/// movement ahead of it (`0x7245b9`) and leaves a mover's torso free (`0x737dbf`), and gives it again to
/// a swimmer at rest (`0x7243f2`).
#[test]
fn a_torsos_hold_ends_at_its_passes() {
    for (flags, after) in [
        (move_flags::FORWARD, None),
        (move_flags::SWIMMING, Some(EAT)),
    ] {
        let mut rig = Rig::new();
        rig.moves(flags);
        rig.casts(hold(EAT));
        assert_eq!(rig.torso(), Some(EAT));
        advance(&mut rig.app, 800);
        assert_eq!(rig.torso(), Some(EAT));
        rig.run(2300);
        assert_eq!(rig.torso(), after, "{flags:?}");
        if after.is_some() {
            let mut state = (0.0, 0);
            rig.torso_clip(|a| state = (a.weight(), a.completions()));
            assert_eq!(state, (1.0, 0), "each pass is a play of its own");
        }
    }
}

/// A looping anim a kit's request left on the base under a state kit gives way at its end once the
/// effect is gone (`0x73ba72`).
#[test]
fn a_gone_state_kits_loop_ends_at_its_passes() {
    let mut rig = Rig::with_clips(&KITS);
    rig.play(WAVE);
    rig.insert(state_kit(14, 0));
    rig.play(CHEER);
    assert_eq!(rig.base(), Some(14));
    rig.ends_kit();
    rig.run(1500);
    assert_eq!(rig.base(), Some(STAND));
}

/// Every base play ends in the hand items' update by the torso's anim (`0x739585`, `0x7381a4`): the
/// state kit's, laid by a second torso play or by a re-pick, stows by its own row (`0x738202`).
#[test]
fn a_state_kits_anim_on_the_torso_stows_by_its_own_row() {
    let row = |weapon_flags| AnimEntry {
        weapon_flags,
        fallback: 0,
        flags: 0,
        behavior: 0,
        tier: 0,
    };
    for by_play in [true, false] {
        let mut rig = Rig::with_clips(&KITS);
        let rows = [STAND, RUN, 14, CAST, WAVE].map(|id| {
            let r = row(if id == 14 { 4 } else { 0 });
            (id, AnimEntry { behavior: id, ..r })
        });
        rig.app
            .insert_resource(AnimData(AnimDataCatalog::from_rows(rows)));
        rig.moves(move_flags::FORWARD);
        rig.insert(state_kit(14, 0));
        rig.play(CAST);
        rig.drv_mut().commit_sheath(1);
        rig.app.update();
        assert_eq!(rig.drv().sheath_state(), Some(1), "no play");
        assert_eq!(rig.torso(), Some(CAST));
        if by_play {
            rig.play(WAVE);
        } else {
            rig.packet(ALWAYS, ());
            rig.app.update();
        }
        assert_eq!(rig.torso(), Some(14));
        assert_eq!(rig.drv().sheath_state(), Some(0), "by a play: {by_play}");
    }
}

/// A channel's kit only re-picks (`0x73b34b`): the movement and the fall are ahead of its hold
/// (`0x7245a5`, `0x7245b9`), so a runner's torso gets none and a channeler that runs off drops it, a
/// cast anim aside (`0x739010`); a swimmer at rest is offered it on its torso.
#[test]
fn a_channels_hold_never_goes_to_a_movers_torso() {
    let channels = |anim_id| {
        (
            benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL, 20793),
            ])),
            hold(anim_id),
        )
    };
    for id in [HOLD, RELEASE] {
        let mut rig = Rig::new();
        rig.moves(move_flags::FORWARD);
        rig.insert(channels(id));
        rig.app.update();
        assert_eq!((rig.base(), rig.torso()), (Some(RUN), None), "{id}");
        rig.moves(MoveFlags::empty());
        rig.app.update();
        assert_eq!(rig.base(), Some(id), "the stop picks it");
        rig.moves(move_flags::FORWARD);
        rig.app.update();
        let lifted = (id == RELEASE).then_some(RELEASE);
        assert_eq!((rig.base(), rig.torso()), (Some(RUN), lifted));
    }
    let mut rig = Rig::new();
    rig.moves(move_flags::SWIMMING);
    rig.insert(channels(HOLD));
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(SWIM_IDLE), Some(HOLD)));
}

/// A pose's stand state, its loop and its way up.
const WAYS_UP: [(u8, u16, u16); 3] = [(1, SIT, 98), (3, 100, 101), (8, 115, 116)];

/// The poses' clips [`CLIPS`] has not.
const POSES: [(u16, f32, bool); 6] = [
    (99, 1.0, false),
    (100, 1.0, true),
    (101, 1.0, false),
    (114, 1.0, false),
    (115, 1.0, true),
    (116, 1.0, false),
];

/// A unit in the pose of `stand`, `own` for our own character and else a watched one.
fn posed(stand: u8, own: bool) -> Rig {
    let mut rig = Rig::with_clips(&POSES);
    if own {
        rig.insert(benilla_session::net::SelfPlayer);
    } else {
        rig.remove::<MovementState>();
        rig.insert(emote_state(0));
        rig.run(100);
    }
    pose(&mut rig, stand, own);
    rig.run(1500);
    rig
}

/// The unit's stand state changes to `stand`.
fn pose(rig: &mut Rig, stand: u8, own: bool) {
    if own {
        rig.stands(stand);
        return;
    }
    rig.insert(unit_in(stand));
}

/// A living unit's fields in the stand state `stand`.
fn unit_in(stand: u8) -> benilla_session::net::ObjectStore {
    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_BYTES_1, stand.into()),
    ]))
}

/// The chooser reads the state the last pick stored (`0x73f1ad`, then `0x73f1be`), so a unit that
/// stands up plays the way up once (`0x71e2d3`-`0x71e2ff`) and its end picks Stand (`0x73ba72`).
#[test]
fn a_unit_that_stands_up_plays_the_way_up_once_then_stands() {
    for own in [true, false] {
        for (stand, held, up) in WAYS_UP {
            let mut rig = posed(stand, own);
            assert_eq!(rig.base(), Some(held), "own {own}");
            pose(&mut rig, 0, own);
            assert_eq!(rig.base(), Some(up), "own {own}");
            let player = rig.app.world().get::<AnimPlayer>(rig.unit).unwrap();
            let root = player.root().unwrap();
            assert_eq!(root.current.clip, Some(rig.nodes[&up]));
            assert!(!root.current.looping, "one pass");
            for _ in 0..8 {
                advance(&mut rig.app, 100);
                assert_eq!(rig.base(), Some(up), "own {own}, to its end");
            }
            rig.run(400);
            assert_eq!(rig.base(), Some(STAND), "own {own}, after {up}");
            rig.run(2000);
            assert_eq!(rig.base(), Some(STAND), "once");
        }
    }
}

/// The movement stage is ahead of the stand state's (`0x7245b9`, `0x72462b`): a move cuts the way up,
/// and one that comes with the change leaves none.
#[test]
fn a_move_cuts_the_way_up() {
    for (stand, _, up) in WAYS_UP {
        let mut rig = posed(stand, true);
        rig.stands(0);
        assert_eq!(rig.base(), Some(up));
        rig.moves(move_flags::FORWARD);
        rig.app.update();
        assert_eq!(rig.base(), Some(RUN), "{up} cut");
        let mut rig = posed(stand, true);
        rig.moves(move_flags::FORWARD);
        rig.app.update();
        assert_eq!(rig.base(), Some(RUN), "no {up}");
        rig.moves(MoveFlags::empty());
        rig.app.update();
        assert_eq!(rig.base(), Some(STAND), "the state is stored");
    }
}

/// The Ready idle is picked ahead of the stand state (`0x7245f7`, `0x72462b`): a fighter neither sits
/// down nor plays a way up, and its state is stored.
#[test]
fn a_fighter_stays_in_its_ready_idle_over_a_stand_change() {
    let mut rig = Rig::with_clips(&[(READY, 1.0, true)]);
    rig.engages();
    assert_eq!(rig.base(), Some(READY));
    rig.stands(1);
    rig.run(300);
    assert_eq!(rig.base(), Some(READY));
    rig.disengages();
    assert_eq!(rig.base(), Some(SIT), "the state it is in, no way down");
    rig.engages();
    rig.stands(0);
    assert_eq!(rig.base(), Some(READY));
    rig.disengages();
    assert_eq!(rig.base(), Some(STAND));
}

/// A change between poses is picked at the new one's loop (`0x71e22a`, `0x71e24d`, `0x71e28f`).
#[test]
fn a_change_between_poses_plays_no_way_down() {
    for (from, _, _) in WAYS_UP {
        for (to, held, _) in WAYS_UP.into_iter().filter(|w| w.0 != from) {
            let mut rig = posed(from, true);
            rig.stands(to);
            assert_eq!(rig.base(), Some(held), "{from} to {to}");
        }
    }
}

/// Standing up is a base play in the pass's arrival order (`0x73f1ad`, `0x73b389`): over a kit ahead of
/// it, under one behind it, whose end finds the state stored (`0x73f1be`) and picks Stand.
#[test]
fn a_kit_and_a_way_up_take_the_base_in_arrival_order() {
    let up = MovementState::default;
    let mut rig = posed(1, true);
    rig.queue(SPECIAL, false);
    rig.packet(RepickBy::STAND, up());
    rig.app.update();
    assert_eq!(rig.base(), Some(98), "the kit, then the way up");
    rig.run(1500);
    assert_eq!(rig.base(), Some(STAND));

    let mut rig = posed(1, true);
    rig.packet(RepickBy::STAND, up());
    rig.queue(SPECIAL, false);
    rig.app.update();
    assert_eq!(rig.base(), Some(SPECIAL), "the way up, then the kit");
    for _ in 0..20 {
        advance(&mut rig.app, 100);
        assert_ne!(rig.base(), Some(98));
    }
    assert_eq!(rig.base(), Some(STAND));

    // A kit of an earlier pass is cut.
    let mut rig = posed(1, true);
    rig.play(SPECIAL);
    rig.stands(0);
    assert_eq!(rig.base(), Some(98));
}

/// A Knockdown refuses the way up (`0x7386a1`), and its end finds the state stored (`0x73f1be`).
#[test]
fn a_way_up_refused_under_a_knockdown_is_not_played_after_it() {
    let mut rig = posed(1, true);
    rig.play(KNOCKDOWN);
    rig.stands(0);
    for _ in 0..18 {
        assert_eq!(rig.base(), Some(KNOCKDOWN));
        advance(&mut rig.app, 100);
    }
    for _ in 0..8 {
        advance(&mut rig.app, 100);
        assert_ne!(rig.base(), Some(98));
    }
    assert_eq!(rig.base(), Some(STAND));
}

/// The shuffle (`0x71e180`) goes on a seated passenger's torso behind the Ready idle (`0x72460b`):
/// Shuffle Left 11 or Right 12, to the torso's own end where the seat has no upper anim.
#[test]
fn a_turning_seated_passenger_shuffles_on_its_torso() {
    for (turn, id) in [(move_flags::LEFT, 11), (move_flags::RIGHT, 12)] {
        for upper in [None, Some(SEAT_TORSO)] {
            let mut rig = Rig::with_clips(&[(READY, 1.0, true), (11, 1.0, true), (12, 1.0, true)]);
            rig.insert(seated(upper));
            rig.moves(turn);
            assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(id)));
            rig.engages();
            assert_eq!(rig.torso(), Some(READY), "ahead of the shuffle");
            rig.disengages();
            rig.moves(MoveFlags::empty());
            assert_eq!(rig.torso(), upper.or(Some(READY)));
            if upper.is_none() {
                rig.end_torso();
            }
            assert_eq!((rig.base(), rig.torso()), (Some(SIT), upper));
        }
    }
}
