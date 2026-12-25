//! A trail's edges keep the colour and the alpha, the model's included, of the frame that commits
//! them (`0x828d6d`-`0x828d7a`, `0x9801f5`, `0x980219`), and a trail ends with its owner unless it is
//! a missile's.

use super::link_tests::{ribbon_def, sim_app, spawn_placed_trail};
use super::*;
use crate::model_fade::{ModelAlpha, ModelFade, OwnAlpha, ParentModel};
use bevy::ecs::system::RunSystemOnce;

/// A trail riding a model straight ahead, its alpha read off `source`.
fn trail_with(
    app: &mut App,
    source: Option<Entity>,
    author: impl FnOnce(&mut benilla_formats::RibbonEmitterDef),
) -> (Entity, Entity) {
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut ribbon = ribbon_def(texture);
    author(&mut ribbon.def);
    let at = wow_to_bevy([10.0, 0.0, 0.0]);
    let model = app
        .world_mut()
        .spawn(GlobalTransform::from_translation(at))
        .id();
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon(
                &mut commands,
                &ribbon,
                model,
                false,
                1.0,
                RibbonSeq::Fixed(0),
                source,
                false,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    (model, trail)
}

/// Run one frame and return the alpha pair of each quad it drew, head first.
fn frame(app: &mut App) -> Vec<(f32, f32)> {
    let mut quads = app.world_mut().resource_mut::<EffectQuads>();
    quads.verts.clear();
    quads.draws.clear();
    app.update();
    let quads = app.world().resource::<EffectQuads>();
    quads
        .verts
        .chunks(4)
        .map(|q| {
            assert_eq!((q[0].color, q[1].color), (q[3].color, q[2].color));
            (q[0].color[3], q[1].color[3])
        })
        .collect()
}

/// The colours of a trail's committed edges, oldest first.
fn colours(app: &App, trail: Entity) -> Vec<[f32; 4]> {
    let trail = app.world().get::<RibbonTrail>(trail).unwrap();
    trail.edges.iter().map(|e| e.rgba).collect()
}

/// A model that turns half transparent gives new edges and the live head its alpha, and the edges
/// it left behind keep theirs until they run out.
#[test]
fn an_edge_keeps_its_models_alpha_of_the_frame_that_made_it() {
    let mut app = sim_app();
    let model = app.world_mut().spawn(ModelAlpha(1.0)).id();
    let (_, trail) = trail_with(&mut app, Some(model), |_| ());
    for _ in 0..4 {
        app.update();
    }
    app.world_mut().entity_mut(model).insert(ModelAlpha(0.5));
    let drawn = frame(&mut app);
    let alphas: Vec<f32> = colours(&app, trail).iter().map(|c| c[3]).collect();
    assert_eq!(alphas.first(), Some(&1.0), "an old edge stays: {alphas:?}");
    assert_eq!(
        alphas.last(),
        Some(&0.5),
        "a new one is fainter: {alphas:?}"
    );
    assert_eq!(drawn[0], (0.5, 0.5), "the head and the newest edge");
    assert_eq!(drawn[1], (0.5, 1.0), "from there back to the older ones");
    // Longer than an edge lives.
    for _ in 0..7 {
        app.update();
    }
    assert!(colours(&app, trail).iter().all(|c| c[3] == 0.5));
}

/// A model at no alpha commits unseen edges, which draw nothing; the edges from before still draw.
#[test]
fn an_unseen_models_trail_is_not_drawn_but_its_older_edges_are() {
    let mut app = sim_app();
    let model = app.world_mut().spawn(ModelAlpha(0.0)).id();
    let (_, trail) = trail_with(&mut app, Some(model), |_| ());
    for _ in 0..4 {
        assert!(frame(&mut app).is_empty());
        assert_eq!(app.world().resource::<RibbonVerdict>().drawn, 0);
    }
    assert!(colours(&app, trail).len() >= 2, "it commits edges unseen");
    app.world_mut().entity_mut(model).insert(ModelAlpha(1.0));
    for _ in 0..3 {
        assert_eq!(frame(&mut app)[0], (1.0, 1.0));
    }
    app.world_mut().entity_mut(model).insert(ModelAlpha(0.0));
    let drawn = frame(&mut app);
    assert_eq!(drawn[0], (0.0, 1.0), "the unseen head's quad is left out");
    assert_eq!(app.world().resource::<RibbonVerdict>().drawn, 1);
    for _ in 0..7 {
        app.update();
    }
    assert!(frame(&mut app).is_empty(), "the older edges have run out");
}

/// A held item's or an effect's trail takes its wearer's alpha times its own, and its own alone with
/// [`OwnAlpha`].
#[test]
fn a_trail_takes_the_alpha_of_the_model_its_own_hangs_on() {
    let mut app = sim_app();
    let unit = app.world_mut().spawn(ModelAlpha(0.5)).id();
    let item = app.world_mut().spawn((ParentModel(unit), ModelFade(0.5)));
    let item = item.id();
    let (_, trail) = trail_with(&mut app, Some(item), |_| ());
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(colours(&app, trail).last().unwrap()[3], 0.25);
    app.world_mut().entity_mut(item).insert(OwnAlpha);
    app.update();
    assert_eq!(colours(&app, trail).last().unwrap()[3], 0.5);
}

/// A keyed colour and alpha stay with the edge they made, where the whole strip once took this
/// frame's.
#[test]
fn a_keyed_colour_and_alpha_stay_with_their_edge() {
    let mut app = sim_app();
    let (_, trail) = trail_with(&mut app, None, |def| {
        let keys = vec![(0.0, 1.0), (0.35, 0.25)];
        def.alpha = benilla_formats::RibbonTrack::one_slot(keys, 10.0, true, false);
        let keys = vec![(0.0, [1.0, 0.0, 0.0]), (0.35, [0.0, 0.0, 1.0])];
        def.color = benilla_formats::RibbonTrack::one_slot(keys, 10.0, true, false);
    });
    for _ in 0..5 {
        app.update();
    }
    let edges = colours(&app, trail);
    assert_eq!(edges.first(), Some(&[1.0, 0.0, 0.0, 1.0]));
    assert_eq!(edges.last(), Some(&[0.0, 0.0, 1.0, 0.25]));
}

/// A placed doodad's trail takes the doodad's distance fade, which 12340 writes into its model's
/// alpha (`0x791e60`, `0x791e7c`).
#[test]
fn a_doodads_trail_takes_its_distance_fade() {
    let mut app = sim_app();
    // The smallest fade level: whole up to 25 yd, gone at 30.
    let at = [27.5, 0.0, 0.0];
    let (_, _, trail) = spawn_placed_trail(&mut app, at);
    let fade = crate::particles::EmitterFade::sphere(0.4, wow_to_bevy(at));
    app.world_mut().entity_mut(trail).insert(fade);
    for _ in 0..3 {
        app.update();
    }
    let alpha = colours(&app, trail).last().unwrap()[3];
    assert!((alpha - 0.5).abs() < 1e-3, "halfway through it ({alpha})");
}

/// A trail is gone with its owner (`0x6f8905`, `0x6f890e`, read at `0x828eda`); one told to drain, a
/// missile's, runs out where it is, at the alpha of its edges (`0x7038bc` -> `0x8241d0`), whatever
/// its enable track says by then.
#[test]
fn a_trail_goes_with_its_owner_unless_it_drains() {
    for loss in [None, Some(OwnerLoss::Free), Some(OwnerLoss::Drain)] {
        let mut app = sim_app();
        let source = app.world_mut().spawn(ModelAlpha(0.5)).id();
        let (model, trail) = trail_with(&mut app, Some(source), |def| {
            let keys = std::collections::HashMap::from([(0, vec![(0.0, true), (0.35, false)])]);
            def.visible = Some(benilla_formats::RibbonVisibility::new(keys));
        });
        if let Some(loss) = loss {
            app.world_mut().entity_mut(trail).insert(loss);
        }
        for _ in 0..4 {
            app.update();
        }
        app.world_mut().despawn(model);
        app.world_mut().despawn(source);
        let drawn = frame(&mut app);
        if loss != Some(OwnerLoss::Drain) {
            assert!(drawn.is_empty(), "{loss:?}");
            assert!(app.world().get_entity(trail).is_err(), "{loss:?}");
            continue;
        }
        assert!(!drawn.is_empty() && drawn.iter().all(|q| *q == (0.5, 0.5)));
        for _ in 0..7 {
            app.update();
        }
        assert!(app.world().get_entity(trail).is_err(), "it has run out");
    }
}
