//! A placed model's ribbons update on its scene animate list membership (`0x821bfd` ->
//! `0x828a00` -> `0x980090` at `0x828e8a`) and draw by the draw set.

use super::*;
use crate::doodad_anim::DoodadAnimHost;
use bevy::camera::primitives::Frustum;
use bevy::ecs::system::RunSystemOnce;
use bevy::time::TimeUpdateStrategy;

/// The real ribbon sim over a camera at the origin facing WoW +X, 100 ms a frame.
pub(super) fn sim_app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.insert_resource(Assets::<Image>::default());
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.init_resource::<EffectQuads>()
        .init_resource::<crate::view::ViewDistance>()
        .init_resource::<crate::wmo_portal::ExteriorWindows>()
        .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
        .init_resource::<crate::liquid::Underwater>()
        .init_resource::<crate::liquid::WaterIndex>()
        .init_resource::<RibbonVerdict>()
        .add_systems(PostUpdate, simulate_ribbons);
    let looking = Transform::from_translation(Vec3::ZERO).looking_to(
        benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
        Vec3::Y,
    );
    let projection = Projection::Perspective(bevy::camera::PerspectiveProjection {
        fov: std::f32::consts::FRAC_PI_2,
        aspect_ratio: 1.0,
        near: 0.1,
        far: 1000.0,
        ..default()
    });
    let frustum = Frustum::from_clip_from_world(
        &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
    );
    app.world_mut().spawn((
        WorldCamera,
        GlobalTransform::from(looking),
        frustum,
        projection,
    ));
    app
}

/// A trail that commits ten edges a second, each living half a second.
pub(super) fn ribbon_def(texture: Handle<Image>) -> ModelRibbon {
    let track = |v: f32| benilla_formats::RibbonTrack::constant(v);
    ModelRibbon {
        def: benilla_formats::RibbonEmitterDef {
            bone: 0,
            priority_plane: 0,
            position: [0.0; 3],
            texture: None,
            blend: ParticleBlend::Add,
            blend_mode: None,
            fogged: true,
            color: benilla_formats::RibbonTrack::constant([1.0, 1.0, 1.0]),
            alpha: track(1.0),
            height_above: track(1.0),
            height_below: track(1.0),
            edges_per_second: 10.0,
            edge_lifetime: 0.5,
            gravity: 0.0,
            tile_rows: 1,
            tile_cols: 1,
            tex_slot: track(0.0),
            visible: None,
        },
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
    }
}

/// A placed doodad at a WoW point: its host (the root the culls judge) and the model entity the
/// trail rides, which carries a linked membership of its own so only the host can stop it.
/// Returns `(host, model, trail)`.
pub(super) fn spawn_placed_trail(app: &mut App, at: [f32; 3]) -> (Entity, Entity, Entity) {
    let center = benilla_assets::coords::wow_to_bevy(at);
    let host = app
        .world_mut()
        .spawn((
            DoodadAnimHost {
                meshes: Vec::new(),
                fade: crate::particles::EmitterFade::sphere(1.0, center),
                linked: true,
                // The culls keep what stands ahead of the camera.
                kept: at[0] > 0.0,
                active: false,
                drawn: false,
                parked_at: 0.0,
            },
            GlobalTransform::from_translation(center),
        ))
        .id();
    let model = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(center),
            Visibility::Inherited,
            crate::scene_list::SceneAnimLinked(true),
        ))
        .id();
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let ribbon = ribbon_def(texture);
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon_linked(
                &mut commands,
                &ribbon,
                model,
                false,
                1.0,
                RibbonSeq::Fixed(0),
                None,
                true,
                Some(host),
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    (host, model, trail)
}

fn set_linked(app: &mut App, host: Entity, linked: bool) {
    app.world_mut()
        .get_mut::<DoodadAnimHost>(host)
        .unwrap()
        .linked = linked;
}

fn edges(app: &App, trail: Entity) -> usize {
    app.world().get::<RibbonTrail>(trail).unwrap().edges.len()
}

/// A trail whose doodad host is out of the animate list holds its edges and their ages for longer
/// than an edge lives, though its own model reads linked; linked again, the held edges resume
/// where they stood rather than all expiring at once.
#[test]
fn an_unlinked_doodads_trail_holds_its_edges_and_their_ages() {
    let mut app = sim_app();
    let (host, _, trail) = spawn_placed_trail(&mut app, [10.0, 0.0, 0.0]);
    for _ in 0..3 {
        app.update();
    }
    let held = edges(&app, trail);
    assert!(held >= 2, "linked in view it commits edges ({held})");
    set_linked(&mut app, host, false);
    // A second, twice an edge's life.
    for _ in 0..10 {
        app.update();
        assert_eq!(
            edges(&app, trail),
            held,
            "unlinked, no edge commits or expires"
        );
        assert_eq!(app.world().resource::<RibbonVerdict>().drawn, 0);
    }
    set_linked(&mut app, host, true);
    app.update();
    assert!(
        edges(&app, trail) >= held,
        "linked again, the held edges are as young as they were ({held} -> {})",
        edges(&app, trail)
    );
}

/// A linked trail outside the draw set (behind the camera, as a doodad the culls link within
/// 10 yd, `0x799a79` -> `0x799aab`) commits edges but writes no strip; one in view writes its strip.
#[test]
fn a_linked_trail_outside_the_draw_set_commits_edges_but_draws_no_strip() {
    let mut app = sim_app();
    let (_, _, behind) = spawn_placed_trail(&mut app, [-5.0, 0.0, 0.0]);
    for _ in 0..3 {
        app.update();
    }
    assert!(
        edges(&app, behind) >= 2,
        "linked behind the camera, it still commits"
    );
    assert_eq!(
        app.world().resource::<RibbonVerdict>().drawn,
        0,
        "out of the draw set, no strip"
    );
    let (_, _, ahead) = spawn_placed_trail(&mut app, [10.0, 0.0, 0.0]);
    for _ in 0..3 {
        app.update();
    }
    assert!(edges(&app, ahead) >= 2);
    assert_eq!(
        app.world().resource::<RibbonVerdict>().drawn,
        1,
        "only the trail in the draw set writes its strip"
    );
}

/// A trail fogs by its material: off under render flag 0x2 (`0x81fb61`, `0x980d11`), else toward
/// its blend's colour (`0x81fb7b`).
#[test]
fn a_trails_material_flag_turns_its_fog_off() {
    use crate::particles::buffer::EffectFog;
    let mut app = sim_app();
    let (_, _, trail) = spawn_placed_trail(&mut app, [10.0, 0.0, 0.0]);
    for (fogged, want) in [(true, EffectFog::Black), (false, EffectFog::Off)] {
        app.world_mut()
            .get_mut::<RibbonTrail>(trail)
            .unwrap()
            .def
            .fogged = fogged;
        app.world_mut().resource_mut::<EffectQuads>().draws.clear();
        for _ in 0..3 {
            app.update();
        }
        let quads = app.world().resource::<EffectQuads>();
        assert_eq!(quads.draws.last().expect("the trail draws").fog, want);
    }
}

/// A hidden attached child model is not walked (`0x828f50`/`0x828f57`): its trail freezes while
/// the child root is hidden and commits again once shown.
#[test]
fn a_hidden_attached_models_trail_freezes_until_shown() {
    let mut app = sim_app();
    let (_, model, trail) = spawn_placed_trail(&mut app, [10.0, 0.0, 0.0]);
    for _ in 0..3 {
        app.update();
    }
    let held = edges(&app, trail);
    assert!(held >= 2, "visible it commits edges ({held})");
    app.world_mut().entity_mut(model).insert(Visibility::Hidden);
    for _ in 0..5 {
        app.update();
        assert_eq!(
            edges(&app, trail),
            held,
            "hidden, the attachment's trail holds its edges"
        );
    }
    app.world_mut()
        .entity_mut(model)
        .insert(Visibility::Inherited);
    app.update();
    assert!(
        edges(&app, trail) >= held,
        "shown again, the edges are as young as they were ({held} -> {})",
        edges(&app, trail)
    );
}

/// A baked attachment visibility table whose id 0 holds a constant `shown` byte.
fn attachment_track(shown: bool) -> crate::scene_list::AttachmentVisibility {
    let anim = benilla_formats::KeyAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, f32::from(u8::from(shown)))],
    };
    let loops = benilla_formats::SeqLoops::new(vec![Some(anim)]).expect("a loop");
    crate::scene_list::AttachmentVisibility(std::sync::Arc::new(
        benilla_formats::AttachmentVisibility::new(vec![Some(loops)]),
    ))
}

/// An attached child model whose parent attachment track keys its slot hidden freezes its trail
/// until the track shows again (`0x82e550` -> `0x82e5b8`, read at `0x828f50`).
#[test]
fn an_attachment_visibility_track_freezes_the_childs_trail_until_shown() {
    let mut app = sim_app();
    let center = benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]);
    let parent = app
        .world_mut()
        .spawn((
            attachment_track(false),
            GlobalTransform::from_translation(center),
        ))
        .id();
    let model = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(center),
            Visibility::Inherited,
            crate::model_fade::ParentModel(parent),
            crate::scene_list::AttachedSlot(0),
        ))
        .id();
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let ribbon = ribbon_def(texture);
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon_linked(
                &mut commands,
                &ribbon,
                model,
                false,
                1.0,
                RibbonSeq::Fixed(0),
                None,
                false,
                Some(parent),
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(edges(&app, trail), 0, "the hidden slot commits nothing");
    app.world_mut()
        .entity_mut(parent)
        .insert(attachment_track(true));
    for _ in 0..3 {
        app.update();
    }
    let held = edges(&app, trail);
    assert!(held >= 2, "shown, it commits edges ({held})");
    app.world_mut()
        .entity_mut(parent)
        .insert(attachment_track(false));
    for _ in 0..5 {
        app.update();
        assert_eq!(
            edges(&app, trail),
            held,
            "hidden again, the attachment's trail holds its edges"
        );
    }
}

/// The trails the frame wrote strips for.
fn drawn(app: &App) -> usize {
    app.world().resource::<RibbonVerdict>().drawn
}

/// A trail on a unit straight ahead that the culls linked but left out of the draw (`0x793551`
/// after `0x793535`-`0x793546`): the effect pass updates it (`0x828e8a`), and its model's cleared
/// draw bits (`0x828eda`, `0x828f05`) keep its strip out of the draw.
#[test]
fn a_linked_units_trail_ticks_and_draws_only_while_the_culls_keep_it() {
    use crate::scene_list::{SceneAnimLinked, SceneKept};
    let mut app = sim_app();
    let unit = app
        .world_mut()
        .spawn((
            GlobalTransform::from_translation(benilla_assets::coords::wow_to_bevy([
                10.0, 0.0, 0.0,
            ])),
            Visibility::Inherited,
            SceneAnimLinked(true),
            SceneKept(false),
        ))
        .id();
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let ribbon = ribbon_def(texture);
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon_linked(
                &mut commands,
                &ribbon,
                unit,
                false,
                1.0,
                RibbonSeq::Fixed(0),
                None,
                false,
                Some(unit),
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    for _ in 0..3 {
        app.update();
    }
    assert!(edges(&app, trail) >= 2, "left out it commits edges");
    assert_eq!(drawn(&app), 0, "and draws no strip");
    app.world_mut().entity_mut(unit).insert(SceneKept(true));
    app.update();
    assert_eq!(drawn(&app), 1, "kept, it draws that frame");
}

/// A placed doodad's trail draws by its model's cull, not by a test of its own: in full view on a
/// doodad the culls linked by the 10 yd rule alone (`0x799aab`), it ticks undrawn.
#[test]
fn a_left_out_doodads_trail_in_view_is_not_drawn() {
    let mut app = sim_app();
    let (host, _, trail) = spawn_placed_trail(&mut app, [10.0, 0.0, 0.0]);
    let keep = |app: &mut App, kept: bool| {
        app.world_mut()
            .get_mut::<DoodadAnimHost>(host)
            .unwrap()
            .kept = kept;
    };
    keep(&mut app, false);
    for _ in 0..3 {
        app.update();
    }
    assert!(edges(&app, trail) >= 2, "left out it commits edges");
    assert_eq!(drawn(&app), 0, "and draws no strip");
    keep(&mut app, true);
    app.update();
    assert_eq!(drawn(&app), 1, "kept, it draws that frame");
}

/// A frame scene's trail on a booth's layer, riding a kit model hung at a joint (no visibility of
/// its own) under a unit: out of its frame's walk (the unit hidden, as a select record another one
/// replaced, `0x827560` at `0x4e3d1c`) it neither steps nor draws, though its booth camera draws;
/// back, its first step takes the whole time away (`0x828ccc`-`0x828cfe`), held to the edge
/// lifetime (`0x9800d3`-`0x980101`): every held edge has lived out its life, and half a second of
/// edges commits at once.
#[test]
fn a_frame_models_trail_out_of_its_walk_holds_and_steps_its_time_away_on_return() {
    use bevy::camera::visibility::RenderLayers;
    let mut app = sim_app();
    let layer = RenderLayers::layer(5);
    app.world_mut().spawn((
        Camera3d::default(),
        bevy::camera::Camera::default(),
        GlobalTransform::IDENTITY,
        layer.clone(),
    ));
    let at =
        GlobalTransform::from_translation(benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]));
    let unit = app.world_mut().spawn((at, Visibility::Inherited)).id();
    let joint = app.world_mut().spawn((at, ChildOf(unit))).id();
    let kit = app
        .world_mut()
        .spawn((at, Visibility::Inherited, ChildOf(joint)))
        .id();
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let ribbon = ribbon_def(texture);
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon_linked(
                &mut commands,
                &ribbon,
                kit,
                false,
                1.0,
                RibbonSeq::Fixed(0),
                Some(kit),
                false,
                None,
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut().entity_mut(trail).insert((
        GlobalTransform::IDENTITY,
        layer,
        crate::scene_list::FrameSceneMember,
    ));
    for _ in 0..3 {
        app.update();
    }
    let held = edges(&app, trail);
    assert!(held >= 2, "in the walk it commits edges ({held})");
    assert_eq!(drawn(&app), 1, "and draws");
    assert!(
        app.world()
            .get::<RibbonTrail>(trail)
            .unwrap()
            .walked_in_frame(),
        "the click's frame may withdraw it"
    );
    app.world_mut().entity_mut(unit).insert(Visibility::Hidden);
    for _ in 0..20 {
        app.update();
        assert_eq!(
            edges(&app, trail),
            held,
            "out of the walk, no edge commits or expires"
        );
        assert_eq!(drawn(&app), 0, "and no strip draws");
        assert!(
            !app.world()
                .get::<RibbonTrail>(trail)
                .unwrap()
                .walked_in_frame(),
            "nothing to withdraw"
        );
    }
    app.world_mut()
        .entity_mut(unit)
        .insert(Visibility::Inherited);
    app.update();
    assert_eq!(
        edges(&app, trail),
        5,
        "back, the held edges are gone and half a second's commit at ten a second"
    );
    assert_eq!(drawn(&app), 1);
    assert!(app
        .world()
        .get::<RibbonTrail>(trail)
        .unwrap()
        .walked_in_frame());
}
