//! A destructible building's state sets step through their sequences on the frame each one ends,
//! as the finish handlers ask for the next one inside the key walk (`0x70b800`-`0x70b8b0`).

use benilla_world::doodad_anim::MatAnim;

use super::*;
use crate::units::entities::destructible::{drive_building_doodads, BuildingDoodad, SetRole};

const STAND: u16 = 0;
const CUSTOM0: u16 = 153;
const CUSTOM1: u16 = 154;
const CUSTOM2: u16 = 155;

/// Each sequence's id and its batch alpha over its second: from, to.
const SEQUENCES: [(u16, f32, f32); 4] = [
    (STAND, 0.25, 0.25),
    (CUSTOM0, 1.0, 0.0),
    (CUSTOM1, 0.5, 0.1),
    (CUSTOM2, 0.75, 0.2),
];

/// The doodads' real arm, gate and batch-alpha sample in [`key_app`].
fn doodad_plugin(app: &mut App) {
    app.init_asset::<benilla_assets::materials::WowModelMaterial>()
        .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
        .init_resource::<benilla_world::dev_state::DebugState>()
        .init_resource::<benilla_world::view::ProjectedTextures>()
        .init_resource::<benilla_world::view::Viewer>()
        .init_resource::<benilla_world::art_scope::ArtScopeState>()
        .init_resource::<benilla_world::art_scope::ArtCensus>()
        .init_resource::<benilla_world::straddle::WaterClips>()
        .add_message::<benilla_world::world_map::MapChange>();
    benilla_world::particles::add_particle_sim(app);
    app.add_plugins(benilla_world::doodad_anim::DoodadAnimPlugin);
    benilla_world::model_fade::plugin(app);
    benilla_world::model_render::plugin(app);
}

/// An app with a building whose props the walk, the arm and the sample serve.
fn chain_app() -> (App, Entity) {
    let (mut app, building) = with_exterior_group(key_app_gated(doodad_plugin));
    app.add_systems(Update, drive_building_doodads);
    (app, building)
}

/// A model of `ids`, each a 1 s clip in its own sequence slot.
fn model(ids: &[u16], looping: bool) -> benilla_assets::ModelAnimations {
    let mut anims = clip_anims(0, 0.5);
    let clip = anims.clips.remove(0);
    anims.clips = ids
        .iter()
        .enumerate()
        .map(|(seq_index, &anim_id)| benilla_assets::AnimClip {
            anim_id,
            seq_index,
            looping,
            frequency: 16384,
            events: Vec::new().into(),
            ..clip.clone()
        })
        .collect();
    anims
}

fn batch_alpha() -> std::sync::Arc<benilla_formats::AlphaAnim> {
    let seqs = SEQUENCES
        .iter()
        .map(|&(_, from, to)| benilla_formats::AlphaSeq {
            color: None,
            weight: Some(benilla_formats::ScalarAnim {
                period: 1.0,
                step: false,
                wrap: false,
                gseq: false,
                keys: vec![(0.0, from), (1.0, to)],
            }),
        })
        .collect();
    std::sync::Arc::new(benilla_formats::AlphaAnim::new(seqs).expect("animated"))
}

/// The alpha `anim_id` opens on.
fn opening_alpha(anim_id: u16) -> f32 {
    SEQUENCES.iter().find(|s| s.0 == anim_id).unwrap().1
}

/// A prop of `building` 15 yd ahead, in `role`'s set, with one batch.
fn spawn_prop(app: &mut App, building: Entity, role: SetRole, looping: bool) -> (Entity, Entity) {
    let center = benilla_assets::coords::wow_to_bevy([15.0, 0.5, 0.0]);
    let ids = SEQUENCES.map(|s| s.0);
    let prop = app
        .world_mut()
        .spawn((
            DoodadAnimHost::staged(0.5, center, building, &[0], false).with_box_size(15.0),
            model(&ids, looping),
            AnimPlayer::default(),
            GlobalTransform::from_translation(center),
            DoodadOrder::listed(&[0]),
            BuildingDoodad::new(role),
        ))
        .id();
    let batch = app
        .world_mut()
        .spawn(MatAnim::following(batch_alpha(), prop))
        .id();
    (prop, batch)
}

fn slot(app: &App, prop: Entity) -> benilla_world::rig_anim::AnimSlot {
    app.world()
        .get::<AnimPlayer>(prop)
        .unwrap()
        .root()
        .unwrap()
        .current
}

fn now(app: &App) -> i64 {
    app.world().resource::<AnimClock>().now_ms
}

/// Runs frames up to the first one the current sequence's end falls in, the sequence unchanged
/// before it. A loop's pass ends 1 ms short of its end (`0x832364`-`0x8323a0`).
fn run_to_end(app: &mut App, prop: Entity) {
    let playing = slot(app, prop);
    for _ in 0..20 {
        app.update();
        if now(app) >= playing.end_ms - i64::from(playing.looping) {
            return;
        }
        assert_eq!(
            slot(app, prop).start_ms,
            playing.start_ms,
            "not before its end"
        );
    }
    panic!("the sequence never ended");
}

#[test]
fn each_set_starts_its_next_sequence_on_the_frame_the_last_one_ends() {
    let chains: [(SetRole, &[u16]); 4] = [
        (SetRole::Destruction, &[CUSTOM0, STAND]),
        (SetRole::Ambient, &[CUSTOM0, CUSTOM1]),
        (SetRole::Impact, &[CUSTOM0, CUSTOM1, STAND]),
        (SetRole::Moved, &[CUSTOM2, STAND]),
    ];
    for looping in [false, true] {
        for (role, chain) in chains {
            let (mut app, building) = chain_app();
            let (prop, batch) = spawn_prop(&mut app, building, role, looping);
            app.update();
            assert_eq!(slot(&app, prop).anim_id, chain[0], "{role:?}");
            for &next in &chain[1..] {
                run_to_end(&mut app, prop);
                let at = format!("{role:?} into {next}, looping {looping}");
                assert_eq!(slot(&app, prop).anim_id, next, "{at}");
                assert_eq!(slot(&app, prop).start_ms, now(&app), "{at}: from time 0");
                let alpha = app.world().get::<MatAnim>(batch).unwrap().current;
                assert_eq!(alpha, opening_alpha(next), "{at}");
            }
            // The chain's last sequence stays.
            for _ in 0..12 {
                app.update();
                assert_eq!(slot(&app, prop).anim_id, chain[chain.len() - 1], "{role:?}");
            }
        }
    }
}

/// The walk hears only linked models, and a clamped sequence's end waits for it
/// (`0x83234f`-`0x83235f`), so a set that ends unseen moves on as it is drawn again.
#[test]
fn a_set_that_ended_undrawn_moves_on_the_frame_it_is_drawn() {
    let (mut app, building) = chain_app();
    let (prop, _) = spawn_prop(&mut app, building, SetRole::Destruction, false);
    app.update();
    let end = slot(&app, prop).end_ms;
    look_along(&mut app, [0.0, 1.0, 0.0]);
    for _ in 0..10 {
        app.update();
    }
    assert!(now(&app) > end);
    assert_eq!(slot(&app, prop).anim_id, CUSTOM0, "unlinked, unheard");
    look_along(&mut app, [1.0, 0.0, 0.0]);
    app.update();
    assert_eq!(slot(&app, prop).anim_id, STAND);
    assert_eq!(slot(&app, prop).start_ms, now(&app));
}

/// The impact handler asks for Stand again as Stand ends (`0x70b861`), so a Stand that stops plays
/// over; the destruction handler asks for nothing (`0x70b809`) and holds its last pose.
#[test]
fn an_impact_sets_stand_plays_over_at_its_end() {
    for (role, chain, replays) in [(SetRole::Impact, 2, true), (SetRole::Destruction, 1, false)] {
        let (mut app, building) = chain_app();
        let (prop, _) = spawn_prop(&mut app, building, role, false);
        app.update();
        for _ in 0..chain {
            run_to_end(&mut app, prop);
        }
        let stand = slot(&app, prop);
        assert_eq!(stand.anim_id, STAND, "{role:?}");
        run_to_end(&mut app, prop);
        assert_eq!(slot(&app, prop).anim_id, STAND, "{role:?}");
        let start = if replays { now(&app) } else { stand.start_ms };
        assert_eq!(slot(&app, prop).start_ms, start, "{role:?}");
    }
}

#[test]
fn a_doodad_of_no_building_still_rolls_its_variation_at_each_pass_end() {
    let (mut app, building) = chain_app();
    let center = benilla_assets::coords::wow_to_bevy([15.0, 0.5, 0.0]);
    let doodad = app
        .world_mut()
        .spawn((
            DoodadAnimHost::staged(0.5, center, building, &[0], false).with_box_size(15.0),
            model(&[STAND, STAND], true),
            AnimPlayer::default(),
            GlobalTransform::from_translation(center),
            DoodadOrder::listed(&[0]),
        ))
        .id();
    app.update();
    let mut rolled = [0u32; 2];
    for _ in 0..40 {
        let playing = slot(&app, doodad);
        run_to_end(&mut app, doodad);
        let next = slot(&app, doodad);
        assert_eq!(next.start_ms, playing.end_ms - 1, "from the pass end");
        rolled[usize::from(next.clip.unwrap())] += 1;
    }
    assert!(rolled.iter().all(|&n| n > 5), "both come up: {rolled:?}");
}
