use std::collections::HashMap;
use std::time::Duration;

use bevy::ecs::system::RunSystemOnce;

use benilla_formats::{EffectGroup, ObjectEffect, EFFECT_SOUND};

use super::super::kit::{pump_channels, silent_loop, stop_source};
use super::super::mixer::tests::mock_manager;
use super::super::{dsp, engine::EngineSettings};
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
    }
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

fn released(effect: u32, kit: u32) -> Cue {
    Cue::Release { effect, kit }
}

fn started(cat: &ObjectEffectCatalog, flags: u32) -> (UnitEffects, Vec<Cue>) {
    let mut cues = Vec::new();
    // A moving unit at run pace, a still one at base speed 0.
    let m = UnitEffects::start(cat, PACKAGE, (flags, flags != 0), &mut cues);
    (m, cues)
}

#[test]
fn a_standing_unit_starts_its_idle_loop() {
    let cat = catalog();
    let (m, cues) = started(&cat, 0);
    assert_eq!(cues, [looped(10, 100)]);
    assert!(m.has(state::STARTED) && m.has(state::STILL) && m.has(state::NOT_TURNING));
}

#[test]
fn moving_swaps_the_idle_for_the_run_loop_and_back() {
    let cat = catalog();
    let (mut m, _) = started(&cat, 0);
    let mut cues = Vec::new();
    m.movement(&cat, f::FORWARD, true, &mut cues);
    // The enter one-shot, the loop, then the left state's loop is released; nothing exits with
    // sound.
    assert_eq!(
        cues,
        [Cue::OneShot(201), looped(20, 200), released(10, 100)]
    );
    cues.clear();
    m.movement(&cat, 0, false, &mut cues);
    assert_eq!(
        cues,
        [looped(10, 100), Cue::OneShot(202), released(20, 200)]
    );
}

#[test]
fn a_strafe_alone_counts_as_moving() {
    let cat = catalog();
    let (mut m, _) = started(&cat, 0);
    let mut cues = Vec::new();
    m.movement(&cat, f::STRAFE_LEFT, true, &mut cues);
    assert!(m.has(state::MOVING) && !m.has(state::STILL));
}

#[test]
fn the_launch_plays_on_its_animation_and_once() {
    let cat = catalog();
    let (mut m, _) = started(&cat, 0);
    let mut cues = Vec::new();
    m.animation(&cat, [Some(107), None, None], &mut cues);
    assert_eq!(cues, [Cue::OneShot(300)]);
    cues.clear();
    // Back to Stand: state 8 is left, and its group has no exit effect.
    m.animation(&cat, [Some(0), None, None], &mut cues);
    assert!(cues.is_empty());
    assert!(!m.has(8) && m.has(19));
}

#[test]
fn a_death_plays_its_one_shot_and_silences_the_engine() {
    let cat = catalog();
    let (mut m, _) = started(&cat, 0);
    let mut cues = Vec::new();
    m.animation(&cat, [Some(1), None, None], &mut cues);
    assert_eq!(cues, [Cue::OneShot(400), released(10, 100)]);
    assert!(!m.has(state::STILL) && m.has(state::STARTED));
}

#[test]
fn a_group_two_states_hold_loops_until_both_leave() {
    let cat = catalog();
    let (mut m, _) = started(&cat, 0);
    let mut cues = Vec::new();
    m.movement(&cat, f::FLYING | f::FORWARD, true, &mut cues);
    assert_eq!(cues.iter().filter(|c| **c == looped(60, 600)).count(), 1);
    cues.clear();
    // Flying back: 62 is left but 61 still holds the group.
    m.movement(&cat, f::FLYING | f::BACKWARD, true, &mut cues);
    assert!(!m.has(FLY_FORWARD) && m.has(FLYING));
    assert!(!cues.contains(&released(60, 600)));
    cues.clear();
    m.movement(&cat, 0, false, &mut cues);
    assert!(cues.contains(&released(60, 600)));
}

#[test]
fn a_tear_down_fades_the_loops_cuts_the_one_shots_and_plays_no_exit() {
    let cat = catalog();
    let (mut m, _) = started(&cat, f::FORWARD);
    let mut cues = Vec::new();
    m.tear_down(&cat, &mut cues);
    assert!(cues.contains(&released(20, 200)));
    assert!(!cues.contains(&Cue::Stop(200)), "a loop is not cut");
    assert!(!cues.contains(&Cue::OneShot(202)), "no exit one-shot");
    // The loops are cut loose before the one-shots' cut can reach them.
    let orphan = cues.iter().position(|c| *c == Cue::Orphan);
    let cut = cues.iter().position(|c| matches!(c, Cue::Stop(_)));
    assert!(orphan.is_some() && orphan < cut);
    assert!(
        cues.contains(&Cue::Stop(201)),
        "the gear shift one-shot is stopped too"
    );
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
    assert_eq!(anim_state(107), 8);
    assert_eq!(anim_state(112), 10);
    assert_eq!(anim_state(16), 40);
    assert_eq!(anim_state(1), state::DEATH);
    assert_eq!(anim_state(6), state::DEAD);
    assert_eq!(anim_state(153), 77);
    assert_eq!(anim_state(156), 80);
    assert_eq!(anim_state(2), 0);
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
    let mut m = UnitEffects::start(&cat, package, (0, false), &mut cues);
    assert_eq!(cues, [looped(443, 12748), looped(291, 13883)]);
    cues.clear();
    m.movement(&cat, f::FORWARD, true, &mut cues);
    assert_eq!(
        cues,
        [
            Cue::OneShot(14719),
            looped(293, 13885),
            released(291, 13883)
        ]
    );
    // Both engine loops go through the advanced layer; the "Off Vehicle" one has no row.
    let kits = benilla_formats::load_sound_kit_catalog(&mut chain).expect("SoundEntries");
    for kit in [13883, 13885] {
        assert!(kits.get(kit).is_some_and(|k| k.advanced_id != 0), "{kit}");
    }
    assert!(kits.get(12748).is_some_and(|k| k.advanced_id == 0));
}

const EFFECT: u32 = 10;
const KIT: u32 = 100;

/// A world running the channel pump over one loop channel of `unit`, opened as the manager opens
/// it. The device is returned to keep the channel alive.
fn pumped(advanced: bool) -> (World, Entity, impl Sized) {
    let mut world = World::new();
    let unit = world.spawn(Transform::default()).id();
    let mut device = mock_manager();
    let channel = silent_loop(&mut device, KIT, unit, EFFECT, loop_fade(advanced));
    world.insert_non_send_resource(SoundOutput {
        mixer: None,
        channels: vec![channel],
        probe: None,
        zone_streams: 0,
        glue_streams: 0,
        cinematic_streams: 0,
        movie_streams: 0,
        voices_stolen: 0,
        voices_denied: 0,
        copies_dropped: 0,
        engine: EngineSettings::default(),
        voice_filters: dsp::VoiceFilters::default(),
    });
    world.init_resource::<SoundConfig>();
    world.init_resource::<AudioListener>();
    world.init_resource::<Time<Real>>();
    (world, unit, device)
}

fn out(world: &mut World) -> Mut<'_, SoundOutput> {
    world.non_send_resource_mut::<SoundOutput>()
}

fn pump(world: &mut World, secs: f32) {
    world
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_secs_f32(secs));
    world.run_system_once(pump_channels).expect("pump");
}

/// The one channel's fade level.
fn level(world: &mut World) -> f32 {
    let out = out(world);
    assert_eq!(out.channels.len(), 1);
    out.channels[0].fade.expect("a loop fades").level()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn an_advanced_loop_fades_in_over_three_seconds_and_a_plain_one_over_point_seven() {
    for (advanced, secs) in [(true, 3.0), (false, 0.7)] {
        let (mut world, _, _device) = pumped(advanced);
        assert_eq!(level(&mut world), 0.0);
        pump(&mut world, secs / 2.0);
        assert!(near(level(&mut world), 0.5), "{advanced}");
        pump(&mut world, secs);
        assert_eq!(level(&mut world), 1.0);
    }
}

#[test]
fn a_released_loop_fades_out_over_point_seven_and_is_then_dropped() {
    let (mut world, unit, _device) = pumped(true);
    pump(&mut world, 3.0);
    release_loop(&mut out(&mut world), unit, EFFECT, true);
    pump(&mut world, 0.35);
    assert!(near(level(&mut world), 0.5));
    pump(&mut world, 0.36);
    assert!(out(&mut world).channels.is_empty());
    assert!(
        !fade_loop_in(&mut out(&mut world), unit, EFFECT),
        "a finished fade is not taken back: the next enter starts anew"
    );
}

#[test]
fn an_enter_during_the_fade_out_takes_the_same_channel_back() {
    let (mut world, unit, _device) = pumped(true);
    pump(&mut world, 3.0);
    release_loop(&mut out(&mut world), unit, EFFECT, true);
    pump(&mut world, 0.35);
    assert!(fade_loop_in(&mut out(&mut world), unit, EFFECT));
    // From where the fade-out left it, at the fade-in's rate.
    pump(&mut world, 0.6);
    assert!(near(level(&mut world), 0.7));
}

#[test]
fn another_effect_on_the_same_kit_takes_nothing_back() {
    let (mut world, unit, _device) = pumped(true);
    assert!(!fade_loop_in(&mut out(&mut world), unit, EFFECT + 1));
    assert!(!fade_loop_in(
        &mut out(&mut world),
        Entity::PLACEHOLDER,
        EFFECT
    ));
}

#[test]
fn a_plain_loop_is_let_go_by_its_stop_and_fades_on_its_own() {
    let (mut world, unit, _device) = pumped(false);
    pump(&mut world, 0.7);
    release_loop(&mut out(&mut world), unit, EFFECT, false);
    assert!(!fade_loop_in(&mut out(&mut world), unit, EFFECT));
    pump(&mut world, 0.35);
    assert!(near(level(&mut world), 0.5));
    pump(&mut world, 0.36);
    assert!(out(&mut world).channels.is_empty());
}

#[test]
fn a_gone_unit_s_loops_fade_past_the_despawn_reaper() {
    let (mut world, unit, _device) = pumped(true);
    pump(&mut world, 3.0);
    let cat = catalog();
    let mut managers = EntityHashMap::default();
    managers.insert(unit, started(&cat, 0).0);
    shut_down_gone(
        &mut managers,
        &EntityHashSet::default(),
        &mut out(&mut world),
    );
    assert!(managers.is_empty());
    assert_eq!(stop_source(&mut out(&mut world), unit), 0);
    pump(&mut world, 0.35);
    assert!(near(level(&mut world), 0.5));
    pump(&mut world, 0.36);
    assert!(out(&mut world).channels.is_empty());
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
                Cue::OneShot(k) if (lo..lo + 100).contains(&k) => Some(k - lo),
                _ => None,
            })
            .collect()
    };
    (pick(1000), pick(2000))
}

#[test]
fn a_fast_run_forward_and_left_enters_the_fast_gait_and_its_sides() {
    let cat = gait_catalog();
    let (mut m, _) = started(&cat, 0);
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
    let (mut m, _) = started(&cat, 0);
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
    let (mut m, _) = started(&cat, 0);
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
    m.movement(&cat, 0, false, &mut cues);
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
    assert_eq!(motion_of(state(0), false, Some(&speeds)), (0, false));
    // A run is 7 > 5: fast; walk mode takes the walk speed and a back pedal 4.5: slow.
    assert!(motion_of(state(f::FORWARD), false, Some(&speeds)).1);
    assert!(!motion_of(state(f::FORWARD | f::WALK_MODE), false, Some(&speeds)).1);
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
