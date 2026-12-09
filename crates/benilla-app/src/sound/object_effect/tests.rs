use crate::creature_anim::move_flags::MoveFlags;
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
        (state::FLYING, vec![6]),
        (state::FLY_FORWARD, vec![6]),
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

fn started(cat: &ObjectEffectCatalog, flags: MoveFlags) -> (UnitEffects, Vec<Cue>) {
    let mut cues = Vec::new();
    let m = UnitEffects::start(cat, PACKAGE, flags, &mut cues);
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
    m.movement(&cat, f::FORWARD, &mut cues);
    // The enter one-shot, the loop, then the left state's loop is released; nothing exits with
    // sound.
    assert_eq!(
        cues,
        [Cue::OneShot(201), looped(20, 200), released(10, 100)]
    );
    cues.clear();
    m.movement(&cat, MoveFlags::empty(), &mut cues);
    assert_eq!(
        cues,
        [looped(10, 100), Cue::OneShot(202), released(20, 200)]
    );
}

#[test]
fn a_strafe_alone_counts_as_moving() {
    let cat = catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.movement(&cat, f::STRAFE_LEFT, &mut cues);
    assert!(m.has(state::MOVING) && !m.has(state::STILL));
}

#[test]
fn the_launch_plays_on_its_animation_and_once() {
    let cat = catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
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
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.animation(&cat, [Some(1), None, None], &mut cues);
    assert_eq!(cues, [Cue::OneShot(400), released(10, 100)]);
    assert!(!m.has(state::STILL) && m.has(state::STARTED));
}

#[test]
fn a_group_two_states_hold_loops_until_both_leave() {
    let cat = catalog();
    let (mut m, _) = started(&cat, MoveFlags::empty());
    let mut cues = Vec::new();
    m.movement(&cat, f::FLYING | f::FORWARD, &mut cues);
    assert_eq!(cues.iter().filter(|c| **c == looped(60, 600)).count(), 1);
    cues.clear();
    // Flying back: 62 is left but 61 still holds the group.
    m.movement(&cat, f::FLYING | f::BACKWARD, &mut cues);
    assert!(!m.has(state::FLY_FORWARD) && m.has(state::FLYING));
    assert!(!cues.contains(&released(60, 600)));
    cues.clear();
    m.movement(&cat, MoveFlags::empty(), &mut cues);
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
    let mut m = UnitEffects::start(&cat, package, MoveFlags::empty(), &mut cues);
    assert_eq!(cues, [looped(443, 12748), looped(291, 13883)]);
    cues.clear();
    m.movement(&cat, f::FORWARD, &mut cues);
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
    managers.insert(unit, started(&cat, MoveFlags::empty()).0);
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
