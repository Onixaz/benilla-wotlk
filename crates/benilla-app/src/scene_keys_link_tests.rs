//! The culls' animate list verdict reaches the emitters of a model no key walk covers: the effect
//! pass (`0x821bee`-`0x821c07`) updates the emitters of every linked model (`0x828a00` at
//! `0x821bfd`), keyed or not.

use super::*;
use benilla_world::particles::{spawn_emitter, EmitClock, EmitterFrames, ParticleEmitter};
use benilla_world::scene_list::SceneAnimLinked;
use bevy::ecs::system::RunSystemOnce;

/// The scene culls and the real particle sim over a camera at the origin facing WoW +X.
fn culls_and_sim() -> App {
    use bevy::time::TimeUpdateStrategy;
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<benilla_assets::WmoModel>();
    app.init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
    app.init_resource::<ViewDistance>();
    app.init_resource::<AnimateList>();
    app.init_resource::<benilla_world::scene_list::GroupCulls>();
    app.init_resource::<benilla_world::scene_doodads::SceneDoodads>();
    app.init_resource::<benilla_world::ext_shadow::EntityCasts>();
    app.init_resource::<benilla_world::occlusion::OcclusionQueries>();
    app.init_resource::<benilla_world::wmo_portal::SortPortalView>();
    app.init_resource::<benilla_world::wmo_portal::ExteriorWindows>();
    app.init_resource::<benilla_world::wmo_portal::CameraInteriorClaim>();
    app.init_resource::<benilla_world::rig_palette::RigPalettes>();
    app.add_message::<AnimSoundEvent>();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    benilla_world::particles::add_particle_sim(&mut app);
    app.add_systems(
        PostUpdate,
        cull_scene_anim_list.before(benilla_world::schedule::SceneStep::Effects),
    );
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
    let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
        &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
    );
    app.world_mut().spawn((
        WorldCamera,
        looking,
        GlobalTransform::from(looking),
        frustum,
        Camera::default(),
        projection,
    ));
    app
}

fn place(app: &mut App, e: Entity, at: [f32; 3]) {
    let at = benilla_assets::coords::wow_to_bevy(at);
    *app.world_mut().get_mut::<Transform>(e).unwrap() = Transform::from_translation(at);
    *app.world_mut().get_mut::<GlobalTransform>(e).unwrap() = GlobalTransform::from_translation(at);
}

fn live(app: &App, e: Entity) -> usize {
    app.world().get::<ParticleEmitter>(e).unwrap().live()
}

/// A 0.5 yd model at a WoW point with one emitter on it.
fn trailing(app: &mut App, at: [f32; 3], model: impl Bundle) -> (Entity, Entity) {
    let at = benilla_assets::coords::wow_to_bevy(at);
    let root = app
        .world_mut()
        .spawn((
            Transform::from_translation(at),
            GlobalTransform::from_translation(at),
            SceneBounds {
                bbox: [Vec3::splat(-0.5), Vec3::splat(0.5)],
                radius: 0.5,
            },
            MapLinkOrder(0),
            model,
        ))
        .id();
    let emitter = benilla_assets::ModelEmitter {
        def: benilla_world::testing::plain_particle_def(),
        texture: Some(Handle::default()),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let em = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            // The frames a free effect root's visuals attach with: no parent model.
            spawn_emitter(
                &mut commands,
                &emitter,
                Transform::IDENTITY,
                EmitterFrames {
                    owner: Some((root, [0.0; 3])),
                    anchor: Some(root),
                    ..default()
                },
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(em)
        .insert(GlobalTransform::IDENTITY);
    (root, em)
}

/// A missile sets itself animating each step (`0x701ed7`), so its trail runs on 40 yd behind the
/// camera, where a wire object's holds.
#[test]
fn a_missiles_trail_runs_on_out_of_view() {
    let missile = benilla_world::scene_list::MapModel {
        reach: benilla_world::scene_list::ModelReach::SelfSet,
        link_point: Vec3::ZERO,
        all_rooms: false,
    };
    let mut app = culls_and_sim();
    let (flying, trail) = trailing(&mut app, [-40.0, 0.0, 0.0], missile);
    let (chest, smoke) = trailing(&mut app, [-40.0, 5.0, 0.0], SceneAnimLinked::default());
    for _ in 0..4 {
        app.update();
    }
    assert!(live(&app, trail) > 0, "the missile's trail emits");
    assert_eq!(live(&app, smoke), 0, "the object's emitter holds");
    let kept = |e| app.world().get::<SceneKept>(e).unwrap().0;
    assert!(!kept(flying) && !kept(chest), "neither draws");
}

/// A static GameObject (no clip, no key walk) carries an emitter on its model: the culls set it in
/// view and stop it 40 yd behind the camera, and its emitter ticks and freezes with that verdict.
#[test]
fn a_static_gameobjects_emitter_follows_the_culls_animate_verdict() {
    let mut app = culls_and_sim();
    let at = benilla_assets::coords::wow_to_bevy([40.0, 0.0, 0.0]);
    let go = app
        .world_mut()
        .spawn((
            Transform::from_translation(at),
            GlobalTransform::from_translation(at),
            SceneBounds {
                bbox: [Vec3::splat(-0.5), Vec3::splat(0.5)],
                radius: 0.5,
            },
            MapLinkOrder(0),
            // False until the culls judge it, as the visual attach inserts it.
            SceneAnimLinked::default(),
        ))
        .id();
    let emitter = benilla_assets::ModelEmitter {
        def: benilla_world::testing::plain_particle_def(),
        texture: Some(Handle::default()),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let em = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_emitter(
                &mut commands,
                &emitter,
                Transform::IDENTITY,
                EmitterFrames {
                    owner: Some((go, [0.0; 3])),
                    anchor: Some(go),
                    link_root: Some(go),
                    ..default()
                },
                EmitClock::Pinned,
            )
        })
        .unwrap()
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(em)
        .insert(GlobalTransform::IDENTITY);
    for _ in 0..4 {
        app.update();
    }
    assert!(
        app.world().get::<SceneAnimLinked>(go).unwrap().0,
        "in view: set"
    );
    let ticked = live(&app, em);
    assert!(ticked > 0, "linked, its emitter emits");
    place(&mut app, go, [-40.0, 0.0, 0.0]);
    app.update();
    assert!(
        !app.world().get::<SceneAnimLinked>(go).unwrap().0,
        "40 yd behind: stopped"
    );
    let held = live(&app, em);
    for _ in 0..4 {
        app.update();
        assert_eq!(live(&app, em), held, "unlinked, its pool holds");
    }
    place(&mut app, go, [40.0, 0.0, 0.0]);
    for _ in 0..2 {
        app.update();
    }
    assert!(app.world().get::<SceneAnimLinked>(go).unwrap().0);
    assert_ne!(live(&app, em), held, "set again, its pool moves");
}
