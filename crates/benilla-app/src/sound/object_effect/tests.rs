use crate::creature_anim::move_flags::MoveFlags;
use std::collections::HashMap;
use std::time::Duration;

use bevy::ecs::system::RunSystemOnce;

use benilla_formats::{EffectGroup, ObjectEffect, EFFECT_SOUND};

use super::super::kit::stop_source;
use super::super::test_rig::{kit, Rig};
use super::*;
use crate::creature_anim::move_flags as f;

const PACKAGE: u32 = 9;
/// The flying gait's base and forward states.
const FLYING: u32 = 61;
const FLY_FORWARD: u32 = 62;

fn sound(id: u32, kit: u32) -> ObjectEffect {
    ObjectEffect {
        id,
        kind: EFFECT_SOUND,
        rec_id: kit,
        attachment: 0,
        offset: [0.0; 3],
        modifier: None,
    }
}

fn shot(effect: u32, kit: u32) -> Cue {
    Cue::OneShot { effect, kit }
}

/// A Demolisher-shaped package: an idle loop on 38, a run loop and a gear shift on 37, a launch
/// on 8, a death on 15, and one group held by both 61 and 62.
fn catalog() -> ObjectEffectCatalog {
    let group = |id, enter: Vec<ObjectEffect>, looping: Vec<ObjectEffect>, exit| EffectGroup {
        id,
        enter,
        looping,
        exit,
    };
    let groups = [
        group(1, vec![], vec![sound(10, 100)], vec![]),
        group(
            2,
            vec![sound(21, 201)],
            vec![sound(20, 200)],
            vec![sound(22, 202)],
        ),
        group(3, vec![sound(30, 300)], vec![], vec![]),
        group(4, vec![sound(40, 400)], vec![], vec![]),
        group(6, vec![], vec![sound(60, 600)], vec![]),
    ];
    let states = HashMap::from([
        (state::STILL, vec![1]),
        (state::MOVING, vec![2]),
        (8, vec![3]),
        (state::DEATH, vec![4]),
        (FLYING, vec![6]),
        (FLY_FORWARD, vec![6]),
    ]);
    ObjectEffectCatalog::from_parts(
        HashMap::from([(25092, PACKAGE), (5, 77)]),
        HashMap::from([(PACKAGE, states)]),
        groups,
    )
}

fn looped(effect: u32, kit: u32) -> Cue {
    Cue::Loop { effect, kit }
}

fn released(effect: u32) -> Cue {
    Cue::Release(effect)
}

fn started(cat: &ObjectEffectCatalog, flags: MoveFlags) -> (EffectManager, Vec<Cue>) {
    let mut cues = Vec::new();
    // A moving unit at run pace, a still one at base speed 0.
    let m = EffectManager::start(cat, PACKAGE, (flags, !flags.is_empty()), &mut cues);
    (m, cues)
}

#[test]
fn a_standing_unit_starts_its_idle_loop() {
    let cat = catalog();
    let (m, cues) = started(&cat, MoveFlags::empty());
    assert_eq!(cues, [looped(10, 100)]);
    assert!(m.has(state::STARTED) && m.has(state::STILL) && m.has(state::NOT_TURNING));
}

#[test]
fn moving_swaps_the_idle_for_the_run_loop_and_back() {
    let cat = catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.movement(&cat, f::FORWARD, true, &mut cues);
    // The enter one-shot, the loop, then the left state's loop is released; nothing exits with
    // sound.
    assert_eq!(cues, [shot(21, 201), looped(20, 200), released(10)]);
    cues.clear();
    m.movement(&cat, MoveFlags::empty(), false, &mut cues);
    assert_eq!(cues, [looped(10, 100), shot(22, 202), released(20)]);
}

#[test]
fn a_strafe_alone_counts_as_moving() {
    let cat = catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.movement(&cat, f::STRAFE_LEFT, true, &mut cues);
    assert!(m.has(state::MOVING) && !m.has(state::STILL));
}

#[test]
fn the_launch_plays_on_its_animation_and_once() {
    let cat = catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.animation(&cat, [Some((107, 0)), None, None], &mut cues);
    assert_eq!(cues, [shot(30, 300)]);
    cues.clear();
    // Back to Stand: state 8 is left, and its group has no exit effect.
    m.animation(&cat, [Some((0, 0)), None, None], &mut cues);
    assert!(cues.is_empty());
    assert!(!m.has(8) && m.has(19));
}

#[test]
fn a_death_plays_its_one_shot_and_silences_the_engine() {
    let cat = catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.animation(&cat, [Some((1, 0)), None, None], &mut cues);
    assert_eq!(cues, [shot(40, 400), released(10)]);
    assert!(!m.has(state::STILL) && m.has(state::STARTED));
}

#[test]
fn a_group_two_states_hold_loops_until_both_leave() {
    let cat = catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.movement(&cat, f::FLYING | f::FORWARD, true, &mut cues);
    assert_eq!(cues.iter().filter(|c| **c == looped(60, 600)).count(), 1);
    cues.clear();
    // Flying back: 62 is left but 61 still holds the group.
    m.movement(&cat, f::FLYING | f::BACKWARD, true, &mut cues);
    assert!(!m.has(FLY_FORWARD) && m.has(FLYING));
    assert!(!cues.contains(&released(60)));
    cues.clear();
    m.movement(&cat, MoveFlags::empty(), false, &mut cues);
    assert!(cues.contains(&released(60)));
}

#[test]
fn a_tear_down_releases_the_loops_and_plays_no_exit() {
    let cat = catalog();
    let (mut m, _) = started(&cat, f::FORWARD);
    let mut cues = Vec::new();
    m.tear_down(&cat, &mut cues);
    assert!(cues.contains(&released(20)));
    assert!(!cues.contains(&shot(22, 202)), "no exit one-shot");
    assert_eq!(cues.last(), Some(&Cue::Orphan), "after the releases");
    assert_eq!(m.states, 0);
}

#[test]
fn the_package_follows_the_display_and_needs_a_package_row() {
    let cat = catalog();
    assert_eq!(package_of(&cat, Some(25092)), PACKAGE);
    assert_eq!(package_of(&cat, Some(5)), 0, "package 77 has no row");
    assert_eq!(package_of(&cat, Some(1)), 0);
    assert_eq!(package_of(&cat, None), 0);
}

#[test]
fn the_animation_map_matches_the_reference_table() {
    assert_eq!(anim_state(107, 0), 8);
    assert_eq!(anim_state(112, 0), 10);
    assert_eq!(anim_state(16, 0), 40);
    assert_eq!(anim_state(1, 0), state::DEATH);
    assert_eq!(anim_state(6, 0), state::DEAD);
    assert_eq!(anim_state(153, 0), 77);
    assert_eq!(anim_state(156, 0), 80);
    assert_eq!(anim_state(2, 0), 0);
    // Variation 1 reads the alternate column: Stand's 41 and SwimIdle's 42, nothing else.
    assert_eq!(anim_state(0, 1), 41);
    assert_eq!(anim_state(41, 1), 42);
    assert_eq!(anim_state(5, 1), 0);
    // Any other variation reads the primary column.
    assert_eq!(anim_state(0, 2), 19);
}

/// The install's Demolisher starts on its "Off Vehicle" loop (state 1) and its idle engine.
#[test]
fn the_demolisher_starts_its_engine_idle() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let cat = benilla_formats::load_object_effects(&mut chain).expect("object effects");
    let package = package_of(&cat, Some(25092));
    assert_eq!(package, 122);
    let mut cues = Vec::new();
    let mut m = EffectManager::start(&cat, package, (MoveFlags::empty(), false), &mut cues);
    assert_eq!(cues, [looped(443, 12748), looped(291, 13883)]);
    cues.clear();
    m.movement(&cat, f::FORWARD, true, &mut cues);
    assert!(matches!(cues[0], Cue::OneShot { kit: 14719, .. }));
    assert_eq!(cues[1..], [looped(293, 13885), released(291)]);
    // Both engine loops go through the advanced layer; the "Off Vehicle" one has no row.
    let kits = benilla_formats::load_sound_kit_catalog(&mut chain).expect("SoundEntries");
    for kit in [13883, 13885] {
        assert!(kits.get(kit).is_some_and(|k| k.advanced_id != 0), "{kit}");
    }
    assert!(kits.get(12748).is_some_and(|k| k.advanced_id == 0));
}

const EFFECT: u32 = 10;
const KIT: u32 = 100;

/// A rig over one loop effect of a unit on a kit whose row, if any, has `usage`.
fn pumped(usage: Option<i32>) -> (Rig, Entity) {
    let row = usage.map(|usage| benilla_formats::SoundAdvancedRow {
        id: 1,
        usage,
        interval: [1000, 1000],
        ..Default::default()
    });
    let kit = benilla_formats::SoundKit {
        advanced_id: u32::from(row.is_some()),
        ..kit(KIT, 50.0)
    };
    let mut rig = Rig::with([kit], row);
    let unit = rig.world.spawn(Transform::default()).id();
    start(&mut rig, unit);
    rig.frame(0.0);
    (rig, unit)
}

/// Play `unit`'s loop effect at the origin, as its cue does.
fn start(rig: &mut Rig, unit: Entity) {
    let extras = extras(rig.world.resource::<SoundKits>(), unit, EFFECT, KIT, true);
    rig.play(KIT, Some(Vec3::ZERO), extras);
}

/// The one channel's fade level.
fn level(rig: &mut Rig) -> f32 {
    let channels = &rig.out().channels;
    assert_eq!(channels.len(), 1);
    channels[0].fade.expect("a loop fades").level()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn an_advanced_loop_fades_in_over_three_seconds_and_a_plain_one_over_point_seven() {
    for (usage, secs) in [(Some(0), 3.0), (None, 0.7)] {
        let (mut rig, _) = pumped(usage);
        assert_eq!(level(&mut rig), 0.0);
        rig.frame(secs / 2.0);
        assert!(near(level(&mut rig), 0.5), "{usage:?}");
        rig.frame(secs);
        assert_eq!(level(&mut rig), 1.0);
    }
}

#[test]
fn a_released_loop_fades_out_over_point_seven_and_is_then_dropped() {
    let (mut rig, unit) = pumped(Some(0));
    rig.frames(4, 1.0);
    release_loop(rig.out(), unit, EFFECT);
    rig.frame(0.35);
    assert!(near(level(&mut rig), 0.5));
    rig.frames(2, 0.36);
    assert!(rig.out().channels.is_empty());
    rig.frame(0.1);
    assert!(
        !fade_loop_in(rig.out(), unit, EFFECT),
        "a finished fade is not taken back: the next enter starts anew"
    );
}

#[test]
fn an_enter_during_the_fade_out_takes_the_same_channel_back() {
    let (mut rig, unit) = pumped(Some(0));
    rig.frames(4, 1.0);
    release_loop(rig.out(), unit, EFFECT);
    rig.frame(0.35);
    assert!(fade_loop_in(rig.out(), unit, EFFECT));
    // From where the fade-out left it, at the fade-in's rate.
    rig.frame(0.6);
    assert!(near(level(&mut rig), 0.7));
    rig.frames(3, 1.0);
    assert_eq!(level(&mut rig), 1.0, "it is the effect's again");
}

/// Usage 1 is not forced to loop (`0x6f1f64`): the held effect rings on its interval, asks for no
/// second copy between, and its release ends it.
#[test]
fn a_loop_effect_whose_row_repeats_is_not_looped() {
    let (mut rig, unit) = pumped(Some(1));
    let (mut starts, mut before) = (0, 0);
    for _ in 0..50 {
        assert!(fade_loop_in(rig.out(), unit, EFFECT));
        rig.frame(0.1);
        let now = rig.out().channels.len();
        starts += usize::from(now > before);
        before = now;
    }
    assert!((2..=5).contains(&starts), "{starts}");
    release_loop(rig.out(), unit, EFFECT);
    rig.frames(20, 0.1);
    assert!(!fade_loop_in(rig.out(), unit, EFFECT));
    assert!(rig.out().channels.is_empty());
}

#[test]
fn another_effect_on_the_same_kit_takes_nothing_back() {
    let (mut rig, unit) = pumped(Some(0));
    assert!(!fade_loop_in(rig.out(), unit, EFFECT + 1));
    assert!(!fade_loop_in(rig.out(), Entity::PLACEHOLDER, EFFECT));
}

#[test]
fn a_plain_loop_is_let_go_by_its_stop_and_fades_on_its_own() {
    let (mut rig, unit) = pumped(None);
    rig.frame(0.7);
    release_loop(rig.out(), unit, EFFECT);
    assert!(!fade_loop_in(rig.out(), unit, EFFECT));
    rig.frame(0.35);
    assert!(near(level(&mut rig), 0.5));
    rig.frame(0.36);
    assert!(rig.out().channels.is_empty());
}

#[test]
fn a_gone_unit_s_loops_fade_past_the_despawn_reaper() {
    let (mut rig, unit) = pumped(Some(0));
    rig.frames(4, 1.0);
    let cat = catalog();
    let mut managers = EntityHashMap::default();
    managers.insert(unit, started(&cat, MoveFlags::empty()).0);
    shut_down_gone(&mut managers, &EntityHashSet::default(), rig.out());
    assert!(managers.is_empty());
    assert_eq!(stop_source(rig.out(), unit), 0);
    rig.frame(0.35);
    assert!(near(level(&mut rig), 0.5));
    rig.frame(0.36);
    assert!(rig.out().channels.is_empty());
}

#[test]
fn a_held_loop_is_kept_playing_every_frame() {
    let cat = catalog();
    let (m, _) = started(&cat, f::FORWARD);
    let mut cues = Vec::new();
    m.keep_playing(&mut cues);
    assert_eq!(cues, [looped(20, 200)]);
}

/// A package whose every gait state (49-66) has an enter and an exit one-shot: kit `1000 + state`
/// on enter, `2000 + state` on exit.
fn gait_catalog() -> ObjectEffectCatalog {
    let groups = (49..=66).map(|s| EffectGroup {
        id: s,
        enter: vec![sound(s, 1000 + s)],
        looping: vec![],
        exit: vec![sound(100 + s, 2000 + s)],
    });
    let states = (49..=66).map(|s| (s, vec![s])).collect();
    ObjectEffectCatalog::from_parts(HashMap::new(), HashMap::from([(PACKAGE, states)]), groups)
}

/// The gait states a cue list enters and leaves, in order.
fn gait_edges(cues: &[Cue]) -> (Vec<u32>, Vec<u32>) {
    let pick = |lo: u32| -> Vec<u32> {
        cues.iter()
            .filter_map(|c| match *c {
                Cue::OneShot { kit, .. } if (lo..lo + 100).contains(&kit) => Some(kit - lo),
                _ => None,
            })
            .collect()
    };
    (pick(1000), pick(2000))
}

#[test]
fn a_fast_run_forward_and_left_enters_the_fast_gait_and_its_sides() {
    let cat = gait_catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.movement(&cat, f::FORWARD | f::STRAFE_LEFT, true, &mut cues);
    let (entered, left) = gait_edges(&cues);
    assert_eq!(entered, [49, 50, 54, 52]);
    // Nothing else was held; the stop's own leftovers are no state the unit holds.
    assert!(left.is_empty(), "{left:?}");
    assert!(m.has(49) && m.has(50) && m.has(52) && m.has(54));
}

#[test]
fn a_walk_from_a_run_leaves_the_fast_gait_in_the_reference_order() {
    let cat = gait_catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.movement(&cat, f::FORWARD | f::STRAFE_RIGHT, true, &mut cues);
    cues.clear();
    m.movement(&cat, f::FORWARD | f::STRAFE_RIGHT, false, &mut cues);
    let (entered, left) = gait_edges(&cues);
    assert_eq!(entered, [55, 56, 60, 59]);
    assert_eq!(left, [49, 50, 53, 54]);
}

#[test]
fn a_take_off_leaves_both_ground_gaits_slow_first() {
    let cat = gait_catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    // Hold a fast and a slow ahead state at once, then fly: the slow gait is left first.
    m.movement(&cat, f::FORWARD, true, &mut cues);
    m.enter(&cat, 56, &mut cues);
    cues.clear();
    m.movement(&cat, f::FLYING | f::FORWARD, true, &mut cues);
    let (entered, left) = gait_edges(&cues);
    assert_eq!(entered, [61, 62]);
    assert_eq!(left, [56, 49, 50]);
}

#[test]
fn a_unit_at_rest_enters_and_leaves_the_slow_gait_in_one_feed() {
    let cat = gait_catalog();
    let (mut m, _) = started(&cat, f::FORWARD);
    let mut cues = Vec::new();
    m.movement(&cat, MoveFlags::empty(), false, &mut cues);
    let (entered, left) = gait_edges(&cues);
    assert_eq!(entered, [55]);
    assert_eq!(left, [49, 50, 55]);
    assert!((49..=66).all(|s| !m.has(s)));
}

#[test]
fn the_walk_test_compares_twice_the_walk_speed_with_the_base_speed() {
    use benilla_protocol::events::MoveSpeeds;
    let speeds = UnitSpeeds(MoveSpeeds {
        walk: 2.5,
        run: 7.0,
        run_back: 4.5,
        swim: 4.72,
        swim_back: 2.5,
        turn_rate: 3.0,
        flight: 7.0,
        flight_back: 4.5,
        pitch_rate: 3.0,
    });
    let state = |flags| MovementState { flags, ..default() };
    // At rest the base speed is 0: slow.
    assert_eq!(
        motion_of(state(MoveFlags::empty()), false, Some(&speeds)),
        (MoveFlags::empty(), false)
    );
    // A run is 7 > 5: fast; walk mode takes the walk speed and a back pedal 4.5: slow.
    assert!(motion_of(state(f::FORWARD), false, Some(&speeds)).1);
    assert!(!motion_of(state(f::FORWARD | f::WALKING), false, Some(&speeds)).1);
    assert!(!motion_of(state(f::BACKWARD), false, Some(&speeds)).1);
    // A spline moves at its own speed; an unordered compare counts as below.
    let spline = MovementState {
        flags: f::FORWARD,
        speed: 3.0,
        ..default()
    };
    assert!(!motion_of(spline, true, Some(&speeds)).1);
    let unordered = MovementState {
        flags: f::FORWARD,
        speed: f32::NAN,
        ..default()
    };
    assert!(motion_of(unordered, true, None).1);
}

fn anim_clip(anim_id: u16, node: usize) -> benilla_assets::AnimClip {
    benilla_assets::AnimClip {
        anim_id,
        seq_index: 0,
        node: AnimationNodeIndex::new(node),
        looping: true,
        duration: 1.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        arm_nodes: None,
        upper_node: None,
        frequency: 0,
        replay: (0, 0),
        poses_bones: true,
    }
}

/// A model of `clips`, upper-body masked when `key_bone`: each clip's masked node is its node + 100.
fn model(clips: &[(u16, usize)], key_bone: bool) -> ModelAnimations {
    ModelAnimations {
        graph: Handle::default(),
        clips: clips
            .iter()
            .map(|&(id, node)| benilla_assets::AnimClip {
                upper_node: key_bone.then(|| AnimationNodeIndex::new(node + 100)),
                ..anim_clip(id, node)
            })
            .collect(),
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    }
}

/// A player and its transitions with `node` as the base.
fn playing(node: usize) -> (AnimationPlayer, AnimationTransitions) {
    let mut player = AnimationPlayer::default();
    let mut transitions = AnimationTransitions::new();
    transitions.play(&mut player, AnimationNodeIndex::new(node), Duration::ZERO);
    (player, transitions)
}

/// Stand twice (two variations), then Run, then SwimIdle twice.
const CLIPS: [(u16, usize); 5] = [(0, 1), (0, 2), (5, 3), (41, 4), (41, 5)];

#[test]
fn a_played_sequence_names_its_variation_in_file_order() {
    let anims = model(&CLIPS, true);
    assert_eq!(played(&anims, AnimationNodeIndex::new(1)), Some((0, 0)));
    assert_eq!(played(&anims, AnimationNodeIndex::new(2)), Some((0, 1)));
    assert_eq!(played(&anims, AnimationNodeIndex::new(5)), Some((41, 1)));
    // The upper-body masked arm is its clip's sequence.
    assert_eq!(played(&anims, AnimationNodeIndex::new(103)), Some((5, 0)));
    assert_eq!(played(&anims, AnimationNodeIndex::new(9)), None);
}

#[test]
fn the_slots_read_what_plays_not_what_was_asked() {
    let anims = model(&CLIPS, true);
    // The driver asked for Walk; the model falls back to Run, which is what plays.
    let (player, transitions) = playing(3);
    let unit = Some((&anims, &player, Some(&transitions)));
    assert_eq!(
        played_slots(unit, None, None),
        Some([None, Some((5, 0)), Some((5, 0))]),
        "no mount; the key bone follows the base"
    );
    // An overlay plays on the key bone over the base.
    let overlay = Some(AnimationNodeIndex::new(101));
    assert_eq!(
        played_slots(unit, None, overlay),
        Some([None, Some((5, 0)), Some((0, 0))])
    );
}

#[test]
fn a_model_without_the_key_bone_reads_stand_on_the_torso_slot() {
    let anims = model(&CLIPS, false);
    let (player, transitions) = playing(3);
    let unit = Some((&anims, &player, Some(&transitions)));
    assert_eq!(
        played_slots(unit, None, None),
        Some([None, Some((5, 0)), Some((0, 0))])
    );
}

#[test]
fn the_mount_slot_reads_the_mount_model_and_waits_for_it_to_load() {
    let rider = model(&CLIPS, true);
    let (player, transitions) = playing(1);
    let unit = Some((&rider, &player, Some(&transitions)));
    let mount = model(&[(0, 1), (5, 2), (135, 3)], false);
    let (mount_player, mount_transitions) = playing(3);
    let mount_view = Some((&mount, &mount_player, Some(&mount_transitions)));
    assert_eq!(
        played_slots(unit, Some(mount_view), None),
        Some([Some((135, 0)), Some((0, 0)), Some((0, 0))])
    );
    assert_eq!(
        played_slots(unit, Some(None), None),
        None,
        "mount not loaded"
    );
    assert_eq!(played_slots(None, None, None), None, "unit not loaded");
}

#[test]
fn a_stand_variation_one_enters_the_alternate_state() {
    let cat = alternate_catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    // The Gyrocopter's Stand variation one-shot: state 41, then back to Stand's 19.
    m.animation(&cat, [None, Some((0, 1)), Some((0, 1))], &mut cues);
    assert_eq!(cues, [shot(410, 4100)]);
    assert!(m.has(41) && !m.has(19));
    cues.clear();
    m.animation(&cat, [None, Some((0, 0)), Some((0, 0))], &mut cues);
    assert_eq!(cues, [shot(190, 1900)]);
    assert!(m.has(19) && !m.has(41));
}

/// A package with an enter one-shot on Stand (19) and on its alternate (41).
fn alternate_catalog() -> ObjectEffectCatalog {
    let group = |id: u32, effect: u32, kit: u32| EffectGroup {
        id,
        enter: vec![sound(effect, kit)],
        looping: vec![],
        exit: vec![],
    };
    ObjectEffectCatalog::from_parts(
        HashMap::new(),
        HashMap::from([(PACKAGE, HashMap::from([(19, vec![19]), (41, vec![41])]))]),
        [group(19, 190, 1900), group(41, 410, 4100)],
    )
}

/// A transport package: a loop on each ship state, a one-shot entering ShipStart's state (68).
fn transport_catalog() -> ObjectEffectCatalog {
    let looping = |id: u32| EffectGroup {
        id,
        enter: vec![],
        looping: vec![sound(id * 10, id * 100)],
        exit: vec![],
    };
    let mut groups: Vec<_> = (2..=5).map(looping).collect();
    groups.push(EffectGroup {
        id: 68,
        enter: vec![sound(680, 6800)],
        looping: vec![],
        exit: vec![sound(681, 6810)],
    });
    let states = (2..=5)
        .map(|s| (s, vec![s]))
        .chain([(68, vec![68])])
        .collect();
    ObjectEffectCatalog::from_parts(HashMap::new(), HashMap::from([(PACKAGE, states)]), groups)
}

#[test]
fn a_ship_state_enters_and_leaves_the_other_three() {
    let cat = transport_catalog();
    let mut cues = Vec::new();
    let mut m = EffectManager::init(&cat, PACKAGE, &mut cues);
    assert!(m.has(state::STARTED) && m.has(state::STILL));
    cues.clear();
    m.ship_state(&cat, ship_sequence_state(0).unwrap(), &mut cues);
    assert_eq!(cues, [looped(20, 200)]);
    cues.clear();
    m.ship_state(&cat, ship_sequence_state(162).unwrap(), &mut cues);
    assert_eq!(cues, [looped(30, 300), released(20)]);
    cues.clear();
    m.ship_state(&cat, ship_event_state(b"$EMV").unwrap(), &mut cues);
    assert_eq!(cues, [looped(40, 400), released(30)]);
    cues.clear();
    m.ship_state(&cat, ship_event_state(b"$EDC").unwrap(), &mut cues);
    assert_eq!(cues, [looped(50, 500), released(40)]);
    assert!((2..=5).all(|s| m.has(s) == (s == 5)));
    assert_eq!(ship_sequence_state(146), None);
    assert_eq!(ship_event_state(b"$DSL"), None);
    assert_eq!(ship_event_state(b"$EWT"), Some(2));
    assert_eq!(ship_event_state(b"$EAC"), Some(3));
}

#[test]
fn a_car_sequence_replaces_the_last_state_with_its_exit() {
    let cat = transport_catalog();
    let mut cues = Vec::new();
    let mut m = EffectManager::init(&cat, PACKAGE, &mut cues);
    cues.clear();
    m.go_animation(&cat, 162, &mut cues);
    assert_eq!(cues, [shot(680, 6800)]);
    cues.clear();
    // The same state again, or a sequence with none, changes nothing.
    m.go_animation(&cat, 162, &mut cues);
    m.go_animation(&cat, 2, &mut cues);
    assert!(cues.is_empty());
    m.go_animation(&cat, 0, &mut cues);
    assert_eq!(
        cues,
        [shot(681, 6810)],
        "ShipStart's state left for Stand's"
    );
    assert!(m.has(19) && !m.has(68));
}

/// The install's Deeprun Tram: the display its car template names carries a package, and its
/// path's sequences enter states the package lists.
#[test]
fn the_install_tram_car_takes_its_path_sequences() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let cat = benilla_formats::load_object_effects(&mut chain).expect("object effects");
    let paths = benilla_formats::load_elevator_paths(&mut chain).expect("TransportAnimation");
    let gdi = benilla_formats::load_gameobject_catalog(&mut chain).expect("GameObjectDisplayInfo");
    // Every packaged display whose model is a subway car, by its path name.
    let cars: Vec<u32> = gdi
        .iter()
        .filter(|(_, path)| path.to_ascii_lowercase().contains("subwaycar"))
        .filter_map(|(id, _)| cat.package_for_go_display(id))
        .collect();
    assert!(!cars.is_empty(), "the tram car's display carries a package");
    // Some path's sequences enter a state some car package lists.
    let entered = paths.paths().any(|frames| {
        frames.iter().any(|k| {
            let s = anim_state(k.sequence, 0);
            s != 0
                && cars
                    .iter()
                    .any(|&p| cat.state_groups(p, s).next().is_some())
        })
    });
    assert!(entered);
}

/// The world frames of an owner with a one-bone rig whose attachment 0 sits 1 yd up the bone.
fn framed(rigged: bool) -> (World, Entity) {
    let mut world = World::new();
    let owner = world
        .spawn((
            Transform::from_xyz(10.0, 0.0, 0.0)
                .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2))
                .with_scale(Vec3::splat(2.0)),
            GlobalTransform::default(),
        ))
        .id();
    if rigged {
        let root = world
            .spawn(GlobalTransform::from_translation(Vec3::new(0.0, 5.0, 0.0)))
            .id();
        let skeleton = benilla_assets::ModelSkeleton {
            joints: vec![benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            ..Default::default()
        };
        let mut rig = RigPose::new(root, &skeleton);
        rig.model[0] = bevy::math::Affine3A::from_translation(Vec3::new(0.0, 0.0, 3.0));
        world.entity_mut(owner).insert((
            rig,
            BoneAttach {
                points: HashMap::from([(0, (0, Vec3::Y))]),
                markers: HashMap::new(),
            },
        ));
    }
    (world, owner)
}

fn point_of(world: &mut World, owner: Entity, effect: ObjectEffect) -> Option<Vec3> {
    world
        .run_system_once(move |frames: EffectFrames| frames.point(owner, &effect))
        .expect("frames")
}

#[test]
fn an_effect_sits_at_its_attachment_and_offset() {
    let (mut world, owner) = framed(true);
    // WoW +Z up is Bevy +Y: 1 yd above the attachment, itself 1 yd up the bone.
    let effect = ObjectEffect {
        offset: [0.0, 0.0, 1.0],
        ..sound(1, 1)
    };
    let p = point_of(&mut world, owner, effect).expect("a point");
    assert!(p.distance(Vec3::new(0.0, 7.0, 3.0)) < 1e-4, "{p}");
}

#[test]
fn without_the_attachment_the_offset_goes_through_the_owner_s_frame() {
    for rigged in [false, true] {
        let (mut world, owner) = framed(rigged);
        // Attachment 5 exists on neither: WoW +X (forward) is Bevy -Z, turned a quarter about Y
        // and doubled.
        let effect = ObjectEffect {
            attachment: 5,
            offset: [1.0, 0.0, 0.0],
            ..sound(1, 1)
        };
        let p = point_of(&mut world, owner, effect).expect("a point");
        assert!(p.distance(Vec3::new(8.0, 0.0, 0.0)) < 1e-4, "{rigged}: {p}");
    }
}

/// A package whose idle loop (effect [`EFFECT`], kit [`KIT`]) maps speed 10..20 onto pitch
/// 0.5..1.5.
fn modifier_catalog() -> ObjectEffectCatalog {
    let effect = ObjectEffect {
        modifier: Some(benilla_formats::EffectModifier {
            input: 1,
            map: 1,
            output: 1,
            params: [10.0, 20.0, 0.5, 1.5],
        }),
        ..sound(EFFECT, KIT)
    };
    let group = EffectGroup {
        id: 1,
        enter: vec![],
        looping: vec![effect],
        exit: vec![],
    };
    ObjectEffectCatalog::from_parts(
        HashMap::new(),
        HashMap::from([(PACKAGE, HashMap::from([(state::STILL, vec![1])]))]),
        [group],
    )
}

/// Run the per-frame follow with `unit`'s manager at `speed`; the channel's pitch after it.
fn pitch_after_follow(world: &mut World, unit: Entity, speed: f32) -> f32 {
    world
        .run_system_once(
            move |frames: EffectFrames, mut out: NonSendMut<SoundOutput>| {
                let cat = modifier_catalog();
                let mut cues = Vec::new();
                let mut m = EffectManager::init(&cat, PACKAGE, &mut cues);
                m.speed = speed;
                let mut managers = EntityHashMap::default();
                managers.insert(unit, m);
                follow_owners(&mut out, &managers, &frames, &cat, false);
            },
        )
        .expect("follow");
    world.non_send_resource::<SoundOutput>().channels[0].pitch()
}

#[test]
fn a_modified_loop_takes_its_pitch_from_its_owner_s_speed() {
    let (mut rig, unit) = pumped(Some(0));
    let world = &mut rig.world;
    assert_eq!(pitch_after_follow(world, unit, 15.0), 1.0);
    assert_eq!(pitch_after_follow(world, unit, 25.0), 1.5);
    // A unit's speed input is -1: the low end, whatever it does.
    assert_eq!(pitch_after_follow(world, unit, -1.0), 0.5);
}

/// Run `cues` for `unit` as its manager's are run, over [`modifier_catalog`]'s one loop effect.
fn cue(rig: &mut Rig, unit: Entity, cues: Vec<Cue>) {
    let played = rig.world.run_system_once(
        move |mut kits: ResMut<SoundKits>,
              assets: Res<WorldAssets>,
              mut out: NonSendMut<SoundOutput>,
              config: Res<SoundConfig>,
              listener: Res<AudioListener>,
              frames: EffectFrames| {
            let play = Play {
                assets: &assets,
                config: &config,
                listener: listener.pos,
                traced: false,
            };
            let cat = modifier_catalog();
            play.cues(&cues, unit, &mut kits, &mut out, &frames, &cat);
        },
    );
    played.expect("the cues");
}

/// A rig over [`KIT`], whose row, if any, has `usage`, and a unit at the origin.
fn cued(usage: Option<i32>) -> (Rig, Entity) {
    let row = usage.map(|usage| benilla_formats::SoundAdvancedRow {
        id: 1,
        usage,
        interval: [1000, 1000],
        duck: [1.0; 3],
        ..Default::default()
    });
    let kit = benilla_formats::SoundKit {
        advanced_id: u32::from(row.is_some()),
        ..kit(KIT, 50.0)
    };
    let mut rig = Rig::with([kit], row);
    let unit = rig.world.spawn(Transform::default()).id();
    (rig, unit)
}

/// A loop cue takes its loop mode from the row's usage (`0x6f1f64`): usage 1 comes and goes on its
/// interval, any other, and a kit with no row, sounds without a gap.
#[test]
fn a_loop_cue_loops_unless_the_row_repeats() {
    for (usage, gaps) in [
        (Some(0), false),
        (Some(1), true),
        (Some(2), false),
        (None, false),
    ] {
        let (mut rig, unit) = cued(usage);
        let (mut silent, mut sounding) = (0, 0);
        for _ in 0..60 {
            cue(&mut rig, unit, vec![looped(EFFECT, KIT)]);
            rig.frame(0.1);
            let live = rig.out().channels.len();
            assert!(live <= 1, "{usage:?}");
            silent += usize::from(live == 0);
            sounding += live;
        }
        assert!(sounding > 20, "{usage:?}: {sounding}");
        // A loop is silent only before its first update.
        assert_eq!(silent > 1, gaps, "{usage:?}: {silent}");
    }
}

/// An effect's sound starts beside another's of its row, its distance check being 0 (`0x6f1f6c`,
/// `0x4cb5d2`).
#[test]
fn two_owners_loops_of_a_row_sound_side_by_side() {
    let (mut rig, unit) = cued(Some(0));
    let other = rig.world.spawn(Transform::from_xyz(1.0, 0.0, 0.0)).id();
    rig.world
        .entity_mut(unit)
        .get_mut::<Transform>()
        .unwrap()
        .translation
        .x = 2.0;
    for owner in [unit, other] {
        cue(&mut rig, owner, vec![looped(EFFECT, KIT)]);
    }
    rig.frames(2, 0.1);
    assert_eq!(rig.out().channels.len(), 2);
}

/// The exit fades an advanced loop out over 0.7 s, not its row's 3 s, and off the list (`0x6f6394`);
/// an enter meanwhile brings the same sound back (`0x6f6420`).
#[test]
fn an_exit_cue_fades_the_loop_and_an_enter_brings_it_back() {
    let (mut rig, unit) = cued(Some(0));
    cue(&mut rig, unit, vec![looped(EFFECT, KIT)]);
    rig.frames(5, 1.0);
    cue(&mut rig, unit, vec![released(EFFECT)]);
    rig.frames(4, 0.1);
    let low = level(&mut rig);
    assert!(low > 0.3 && low < 0.6, "{low}");
    cue(&mut rig, unit, vec![looped(EFFECT, KIT)]);
    rig.frame(0.3);
    assert!(
        near(level(&mut rig), low + 0.1),
        "over 3 s, from where it was"
    );
    rig.frames(3, 1.0);
    assert_eq!(level(&mut rig), 1.0);
    cue(&mut rig, unit, vec![released(EFFECT)]);
    rig.frames(9, 0.1);
    assert!(rig.out().channels.is_empty() && rig.out().advanced.sounds().is_empty());
}

/// An advanced loop rides its owner through the list (`0x4c5ba4`), so the update hears it where the
/// owner is.
#[test]
fn an_advanced_loop_rides_its_owner() {
    let (mut rig, unit) = cued(Some(0));
    cue(&mut rig, unit, vec![looped(EFFECT, KIT)]);
    rig.frames(2, 0.1);
    rig.world.get_mut::<Transform>(unit).unwrap().translation.x = 30.0;
    pitch_after_follow(&mut rig.world, unit, 15.0);
    rig.frame(0.1);
    let (_, mix, _) = rig.out().channels[0].mixed();
    assert_eq!(mix.pos, Some(Vec3::new(30.0, 0.0, 0.0)));
}

/// A shutdown ends a one-shot over its own fade: a row's loop over its 3 s, past the despawn reaper
/// (`0x6f2af7`, `0x87985b`), a plain one or a row's one-shot at once.
#[test]
fn a_shutdown_fades_a_one_shots_row_loop_and_cuts_a_plain_one() {
    for torn_down in [true, false] {
        let (mut rig, unit) = cued(Some(0));
        cue(&mut rig, unit, vec![shot(EFFECT, KIT)]);
        rig.frames(4, 1.0);
        assert!(near(level(&mut rig), 1.0), "it loops past its one second");
        let cat = catalog();
        let mut manager = started(&cat, MoveFlags::empty()).0;
        if torn_down {
            let mut cues = Vec::new();
            manager.tear_down(&cat, &mut cues);
            cue(&mut rig, unit, cues);
        } else {
            let mut managers = EntityHashMap::default();
            managers.insert(unit, manager);
            shut_down_gone(&mut managers, &EntityHashSet::default(), rig.out());
        }
        assert_eq!(stop_source(rig.out(), unit), 0);
        assert!(rig.world.despawn(unit));
        rig.frame(1.5);
        assert!(near(level(&mut rig), 0.5), "torn down: {torn_down}");
        rig.frame(1.6);
        assert!(rig.out().channels.is_empty());
    }
    let (mut rig, unit) = cued(None);
    cue(&mut rig, unit, vec![shot(EFFECT, KIT)]);
    rig.frame(0.1);
    assert_eq!(rig.out().channels.len(), 1);
    cue(&mut rig, unit, vec![Cue::Orphan]);
    assert!(rig.out().channels.is_empty());
}

/// The packet that ends a unit leaves its effect states in the handler (`0x735088`), its model still
/// fading: a loop fades over 0.7 s (`0x6f6394`, `0x6f63b0`), a one-shot rings out and no exit plays.
#[test]
fn a_gone_units_effects_end_from_the_packet() {
    use benilla_protocol::SessionEvent;
    for packet in [
        SessionEvent::ObjectDestroyed(9),
        SessionEvent::ObjectsRemoved(vec![9]),
    ] {
        for usage in [Some(0), None] {
            let row = usage.map(|usage| benilla_formats::SoundAdvancedRow {
                id: 1,
                usage,
                duck: [1.0; 3],
                ..Default::default()
            });
            let engine = benilla_formats::SoundKit {
                advanced_id: u32::from(row.is_some()),
                ..kit(100, 50.0)
            };
            let kits = [200, 201, 202, 300].map(|id| kit(id, 50.0));
            let mut rig = Rig::in_client(kits.into_iter().chain([engine]), row);
            rig.world.insert_resource(ObjectEffects(catalog()));
            let unit = rig.object(9, EntityKind::Unit, Some(25092));
            let frame = |rig: &mut Rig, secs| -> Vec<_> {
                let ran = rig.world.run_system_cached(run_object_effects);
                ran.expect("the effects");
                rig.frame(secs);
                let channels = rig.out().channels.iter();
                channels
                    .map(|c| (c.kit, c.source(), c.fade.map(|f| f.level())))
                    .collect()
            };
            for _ in 0..5 {
                frame(&mut rig, 1.0);
            }
            assert_eq!(frame(&mut rig, 0.1), [(100, Some(unit), Some(1.0))]);
            cue(&mut rig, unit, vec![shot(30, 300)]);
            rig.end_object(unit, packet.clone());
            let gone = frame(&mut rig, 0.35);
            let [(100, None, Some(level)), (300, None, None)] = gone[..] else {
                panic!("{usage:?}: {gone:?}");
            };
            assert!(near(level, 0.5), "{usage:?}: {level}");
            assert_eq!(frame(&mut rig, 0.4), [(300, None, None)], "{usage:?}");
        }
    }
}
