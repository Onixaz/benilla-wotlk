//! A trail's edges keep the colour and the alpha, the model's included, of the frame that commits
//! them (`0x828d6d`-`0x828d7a`, `0x9801f5`, `0x980219`), and a trail ends with its owner unless it is
//! a missile's. Its enable track stops the emission alone (`0x97f570`).

use super::link_tests::{ribbon_def, sim_app, spawn_placed_trail};
use super::*;
use crate::model_fade::{ModelAlpha, ModelFade, OwnAlpha, ParentModel};
use bevy::ecs::system::RunSystemOnce;

/// A trail riding a model straight ahead, its alpha read off `source`.
pub(super) fn trail_with(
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
pub(super) fn frame(app: &mut App) -> Vec<(f32, f32)> {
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

/// First person clears our own model's draw bits, so its trails and those of what it holds go at
/// once, older edges too, and age on unseen (`0x6e0886`, `0x828eda`); another unit's stay.
#[test]
fn first_person_hides_our_own_trails_whole() {
    use crate::view::Viewer;
    use crate::world_unit::ViewerUnit;
    for (ours, held) in [(true, false), (true, true), (false, true)] {
        let mut app = sim_app();
        app.init_resource::<Viewer>();
        let unit = app.world_mut().spawn(ModelAlpha(1.0)).id();
        if ours {
            app.world_mut().entity_mut(unit).insert(ViewerUnit);
        }
        let model = if held {
            app.world_mut().spawn(ParentModel(unit)).id()
        } else {
            unit
        };
        let (_, trail) = trail_with(&mut app, Some(model), |_| ());
        for _ in 0..4 {
            app.update();
        }
        assert!(!frame(&mut app).is_empty());
        app.world_mut().resource_mut::<Viewer>().self_fade = 0.0;
        assert_eq!(frame(&mut app).is_empty(), ours, "ours {ours} held {held}");
        assert!(colours(&app, trail).len() >= 2, "the edges are still there");
        app.world_mut().resource_mut::<Viewer>().self_fade = 0.5;
        assert!(!frame(&mut app).is_empty(), "back out");
    }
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

/// The track off, a living owner's trail makes no edge more, and those it has age and draw on with the
/// strip's end where the head last was, whatever the owner does; on again, the strip goes on from the
/// owner's new place.
#[test]
fn a_trail_switched_off_runs_out_and_ends_where_it_was() {
    let mut app = sim_app();
    let source = app.world_mut().spawn(ModelAlpha(0.5)).id();
    let (model, trail) = trail_with(&mut app, Some(source), |def| {
        let keys = vec![(0.0, true), (0.35, false), (1.15, true)];
        let keys = std::collections::HashMap::from([(0, keys)]);
        def.visible = Some(benilla_formats::RibbonVisibility::new(keys));
        def.gravity = 1.0;
    });
    // On to 0.35 s.
    for _ in 0..4 {
        app.update();
    }
    let state = |app: &App| {
        let trail = app.world().get::<RibbonTrail>(trail).unwrap();
        let end = trail.last_head.as_ref().unwrap();
        (trail.edges.len(), end.top, end.rgba[3])
    };
    let head = |app: &App| {
        let quads = app.world().resource::<EffectQuads>();
        Vec3::from(quads.verts[3].pos)
    };
    let (made, end, _) = state(&app);
    assert!(made >= 2, "{made}");
    // Its owner moves on and turns opaque, and the end stays as it was.
    let away = GlobalTransform::from_translation(wow_to_bevy([10.0, 5.0, 0.0]));
    app.world_mut().entity_mut(model).insert(away);
    app.world_mut().entity_mut(source).insert(ModelAlpha(1.0));
    let drawn = frame(&mut app);
    assert_eq!(drawn.len(), made, "each edge and the last head");
    assert!(drawn.iter().all(|q| *q == (0.5, 0.5)));
    assert_eq!(state(&app), (made, end, 0.5));
    assert_eq!(head(&app), end);
    // They run out one after the other, and the end goes with the last one.
    let mut left = made;
    for _ in 0..6 {
        let drawn = frame(&mut app).len();
        assert!(drawn <= left && drawn == state(&app).0);
        left = drawn;
    }
    assert_eq!(left, 0);
    assert!(app.world().get_entity(trail).is_ok(), "its owner lives");
    for _ in 0..3 {
        app.update();
    }
    let drawn = frame(&mut app);
    assert!(drawn.len() >= 2 && drawn.iter().all(|q| *q == (1.0, 1.0)));
    let moved = away.translation() - wow_to_bevy([10.0, 0.0, 0.0]);
    assert_eq!(head(&app), end + moved, "from the new place");
}

/// The track on again while older edges live, the strip runs from the new place back to them: the
/// gap is bridged, not cut.
#[test]
fn a_trail_switched_on_again_joins_its_older_edges() {
    let mut app = sim_app();
    let (model, trail) = trail_with(&mut app, None, |def| {
        let keys = vec![(0.0, true), (0.35, false), (0.55, true)];
        let keys = std::collections::HashMap::from([(0, keys)]);
        def.visible = Some(benilla_formats::RibbonVisibility::new(keys));
        def.edge_lifetime = 2.0;
    });
    // On to 0.35 s, then off at 0.4 s and 0.5 s.
    for _ in 0..6 {
        app.update();
    }
    let ring = |app: &App| {
        let trail = app.world().get::<RibbonTrail>(trail).unwrap();
        trail.edges.iter().map(|e| e.top).collect::<Vec<_>>()
    };
    let old = ring(&app);
    let away = GlobalTransform::from_translation(wow_to_bevy([10.0, 5.0, 0.0]));
    app.world_mut().entity_mut(model).insert(away);
    let drawn = frame(&mut app);
    let all = ring(&app);
    assert_eq!((all.len(), drawn.len()), (old.len() + 1, old.len() + 1));
    let quads = app.world().resource::<EffectQuads>();
    // The second quad, behind the live head's: its near and its far upper corner.
    let (near, far) = (quads.verts[7].pos, quads.verts[6].pos);
    assert_eq!(Vec3::from(near), *all.last().unwrap());
    assert_eq!(Vec3::from(far), *old.last().unwrap());
    assert_ne!(near, far);
}

/// While the track is off the emission's phase is cleared, so the first edge after it comes a whole
/// interval later (`0x97f594`, `0x97fa38`).
#[test]
fn a_trail_switched_on_again_starts_a_whole_interval() {
    let mut app = sim_app();
    let (_, trail) = trail_with(&mut app, None, |def| {
        let keys = vec![(0.0, true), (0.35, false), (0.55, true)];
        let keys = std::collections::HashMap::from([(0, keys)]);
        def.visible = Some(benilla_formats::RibbonVisibility::new(keys));
        // 0.45 of an interval a frame: one edge and a rest of 0.35 by the time the track goes off.
        def.edges_per_second = 4.5;
        def.edge_lifetime = 2.0;
    });
    let mut made = Vec::new();
    for _ in 0..9 {
        app.update();
        made.push(colours(&app, trail).len());
    }
    assert_eq!(made, [0, 0, 0, 1, 1, 1, 1, 1, 2]);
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
        let made = colours(&app, trail).len();
        app.world_mut().despawn(model);
        app.world_mut().despawn(source);
        let drawn = frame(&mut app);
        if loss != Some(OwnerLoss::Drain) {
            assert!(drawn.is_empty(), "{loss:?}");
            assert!(app.world().get_entity(trail).is_err(), "{loss:?}");
            continue;
        }
        assert_eq!(drawn.len(), made, "each edge and the last head");
        assert!(drawn.iter().all(|q| *q == (0.5, 0.5)));
        for _ in 0..7 {
            app.update();
        }
        assert!(app.world().get_entity(trail).is_err(), "it has run out");
    }
}
