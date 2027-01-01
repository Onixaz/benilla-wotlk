//! View-fill and cascade-caster tests over `benilla_world::ext_shadow` and `scene_draw`.

use benilla_formats::ModelBlend;
use benilla_world::ext_shadow::{
    cascade_count, plugin as ext_shadow_plugin, ExtShadowQuality, IndoorMap, ShadowLight,
    ShadowPlan,
};
use benilla_world::interact::PickMesh;
use benilla_world::interior::{InteriorAnchor, Standing};
use benilla_world::model_render::{ModelKind, ModelPart};
use benilla_world::view::{Viewer, WorldCamera};
use benilla_world::world_unit::WorldUnit;
use bevy::camera::primitives::{Aabb, CascadesFrusta};
use bevy::camera::visibility::CascadesVisibleEntities;
use bevy::light::{Cascades, SimulationLightSystems};
use bevy::prelude::*;

/// Switches the world camera on after Bevy's light passes, as its gate does in the render.
#[derive(Resource)]
struct SwitchOn(bool);

fn switch_on_late(on: Res<SwitchOn>, mut cams: Query<&mut Camera, With<WorldCamera>>) {
    for mut cam in &mut cams {
        cam.is_active = on.0;
    }
}

/// The scene's view fills in the places of Bevy's passes, as the client runs them.
fn fill_views(app: &mut App) {
    app.init_asset::<benilla_assets::WmoModel>()
        .init_resource::<benilla_world::wmo_portal::CameraInteriorClaim>();
    super::plugin(app);
    super::drop_bevy_passes(app);
    benilla_world::rig_anim::place_plugin(app);
}

/// The draw's light prepare unwraps a shadow light's cascades and frusta for every active
/// view: a world camera switched on after the light passes finds its maps there, and the
/// caster under the viewer in its dynamic map.
#[test]
fn a_world_camera_switched_on_after_the_light_passes_has_its_maps() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::transform::TransformPlugin,
        bevy::camera::visibility::VisibilityPlugin,
        bevy::light::LightPlugin,
    ))
    .init_asset::<Mesh>()
    .insert_resource(ExtShadowQuality(5))
    .insert_resource({
        let mut l = benilla_world::lighting::WowLighting::default();
        l.sun_dir = Vec3::new(0.3, -0.8, 0.2).normalize();
        l
    })
    .insert_resource(Viewer {
        at: Some(Vec3::ZERO),
        ..default()
    })
    .insert_resource(SwitchOn(false))
    .add_systems(
        PostUpdate,
        switch_on_late.after(SimulationLightSystems::CheckLightVisibility),
    );
    ext_shadow_plugin(&mut app);
    fill_views(&mut app);
    let cam = app
        .world_mut()
        .spawn((
            WorldCamera,
            Camera3d::default(),
            Camera {
                is_active: false,
                ..default()
            },
            Transform::from_xyz(0.0, 2.0, 8.0),
        ))
        .id();
    let caster = app
        .world_mut()
        .spawn((
            Mesh3d(Handle::default()),
            Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5)),
            Transform::default(),
            Visibility::Visible,
        ))
        .id();
    // The light comes up behind the glue screens, the world camera off.
    app.update();
    app.update();
    app.world_mut().resource_mut::<SwitchOn>().0 = true;
    app.update();

    let world = app.world_mut();
    assert!(world.get::<Camera>(cam).unwrap().is_active);
    let mut lights = world.query_filtered::<(
        &Cascades,
        &CascadesFrusta,
        &CascadesVisibleEntities,
    ), (With<ShadowLight>, Without<IndoorMap>)>();
    let (cascades, frusta, visible) = lights.single(world).expect("one outdoor light");
    let maps = cascades.cascades.get(&cam).expect("the camera's cascades");
    assert_eq!(maps.len(), cascade_count(5));
    assert_eq!(frusta.frusta.get(&cam).map(Vec::len), Some(maps.len()));
    let dyn_map = &visible.entities.get(&cam).expect("the camera's casters")[0];
    assert!(dyn_map.entities.contains(&caster), "{:?}", dyn_map.entities);
}

/// At modes 3 and 4 a unit's skinned part, which carries no `Aabb` and which Bevy admits to
/// every cascade, casts into the dynamic map alone: a band it reached would hold the body
/// where it stood when the band drew, a second shadow trailing the moving one.
#[test]
fn a_skinned_unit_part_stays_out_of_the_held_bands() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::transform::TransformPlugin,
        bevy::camera::visibility::VisibilityPlugin,
        bevy::light::LightPlugin,
    ))
    .init_asset::<Mesh>()
    .insert_resource(ExtShadowQuality(4))
    .insert_resource({
        let mut l = benilla_world::lighting::WowLighting::default();
        l.sun_dir = Vec3::new(0.3, -0.8, 0.2).normalize();
        l
    })
    .insert_resource(Viewer {
        at: Some(Vec3::ZERO),
        ..default()
    });
    ext_shadow_plugin(&mut app);
    fill_views(&mut app);
    let cam = app
        .world_mut()
        .spawn((
            WorldCamera,
            Camera3d::default(),
            Transform::from_xyz(0.0, 2.0, 8.0),
        ))
        .id();
    let unit = app
        .world_mut()
        .spawn((
            WorldUnit {
                wades: true,
                character_light: true,
                scale: 1.0,
                height: 2.0,
                bound: Some(Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0))),
                link: None,
                head_links: false,
            },
            Transform::default(),
            Visibility::Visible,
        ))
        .id();
    let part = app
        .world_mut()
        .spawn((
            Mesh3d(Handle::default()),
            bevy::camera::visibility::NoFrustumCulling,
            Transform::default(),
            Visibility::Visible,
            ChildOf(unit),
        ))
        .id();
    app.update();
    app.update();
    // Past band 0's update distance: band 0 redraws this frame.
    app.world_mut().resource_mut::<Viewer>().at = Some(Vec3::X * 3.0);
    app.update();

    let world = app.world_mut();
    assert!(world.resource::<ShadowPlan>().draws(1), "band 0 draws");
    let mut lights =
        world.query_filtered::<&CascadesVisibleEntities, (With<ShadowLight>, Without<IndoorMap>)>();
    let visible = lights.single(world).expect("one outdoor light");
    let maps = visible.entities.get(&cam).expect("the camera's casters");
    assert_eq!(maps.len(), cascade_count(4));
    assert!(maps[0].entities.contains(&part), "{:?}", maps[0].entities);
    for band in &maps[1..] {
        assert!(!band.entities.contains(&part), "{:?}", band.entities);
    }
}

/// The caster passes over whole parts at mode 4: which maps hold a placed model that moves, one
/// that stands, a unit outdoors and one indoors.
#[test]
fn each_caster_reaches_its_own_maps() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::transform::TransformPlugin,
        bevy::camera::visibility::VisibilityPlugin,
        bevy::light::LightPlugin,
    ))
    .init_asset::<Mesh>()
    .insert_resource(ExtShadowQuality(4))
    .insert_resource({
        let mut l = benilla_world::lighting::WowLighting::default();
        l.sun_dir = Vec3::new(0.3, -0.8, 0.2).normalize();
        l
    })
    .insert_resource(Viewer {
        at: Some(Vec3::ZERO),
        ..default()
    });
    ext_shadow_plugin(&mut app);
    fill_views(&mut app);
    let world = app.world_mut();
    world.spawn((
        WorldCamera,
        Camera3d::default(),
        Transform::from_xyz(0.0, 2.0, 8.0),
    ));
    let mesh = |world: &mut World, kind, moves, at: Vec3| {
        let mut sub = benilla_formats::RenderSubmesh::default();
        sub.shadow.moves = moves;
        sub.shadow.radius = 1.0;
        world
            .spawn((
                Mesh3d(Handle::default()),
                Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5)),
                ModelPart {
                    kind,
                    blend: ModelBlend::Opaque,
                },
                PickMesh(std::sync::Arc::new(sub)),
                Transform::from_translation(at),
                Visibility::Visible,
            ))
            .id()
    };
    let banner = mesh(world, ModelKind::Doodad, true, Vec3::ZERO);
    let crate_ = mesh(world, ModelKind::Doodad, false, Vec3::ZERO);
    let mut body = |standing, y: f32| {
        let part = mesh(world, ModelKind::Creature, true, Vec3::ZERO);
        let unit = world
            .spawn((
                WorldUnit {
                    wades: true,
                    character_light: true,
                    scale: 1.0,
                    height: 2.0,
                    bound: Some(Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0))),
                    link: None,
                    head_links: false,
                },
                InteriorAnchor::for_test(standing),
                Transform::from_xyz(0.0, y, 0.0),
                Visibility::Visible,
            ))
            .id();
        world.entity_mut(part).insert(ChildOf(unit));
        part
    };
    let outside = body(Standing::Outdoors, 0.0);
    let door = body(Standing::Doorway, 0.0);
    let inside = body(Standing::Indoors, 0.0);
    let upstairs = body(Standing::Indoors, 4.5);
    app.update();
    app.update();
    // Past band 0's update distance: band 0 redraws this frame.
    app.world_mut().resource_mut::<Viewer>().at = Some(Vec3::X * 3.0);
    app.update();

    let world = app.world_mut();
    let maps_of = |indoor: bool, world: &mut World| -> Vec<Vec<Entity>> {
        world
            .query_filtered::<(&CascadesVisibleEntities, Has<IndoorMap>), With<ShadowLight>>()
            .iter(world)
            .find(|(_, i)| *i == indoor)
            .and_then(|(v, _)| v.entities.values().next())
            .expect("the camera's casters")
            .iter()
            .map(|m| m.entities.to_vec())
            .collect()
    };
    let sorted = |mut v: Vec<Entity>| {
        v.sort();
        v
    };
    let out = maps_of(false, world);
    assert_eq!(sorted(out[0].clone()), sorted(vec![banner, outside, door]));
    assert_eq!(out[1], [crate_], "band 0, redrawn");
    let indoors = maps_of(true, world);
    assert_eq!(indoors.len(), 1);
    assert_eq!(sorted(indoors[0].clone()), sorted(vec![door, inside]));
    assert!(!indoors[0].contains(&upstairs));
}

#[derive(Resource)]
struct Booth(Entity);

fn drop_booth(booth: Res<Booth>, mut commands: Commands) {
    commands.entity(booth.0).despawn();
}

/// A booth's camera despawned after the light passes leaves no key in the light's maps, which
/// would stop the render's light extract ahead of the world camera's.
#[test]
fn a_view_despawned_after_the_light_passes_leaves_the_light_maps() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::transform::TransformPlugin,
        bevy::camera::visibility::VisibilityPlugin,
        bevy::light::LightPlugin,
    ))
    .init_asset::<Mesh>()
    .insert_resource(ExtShadowQuality(5))
    .insert_resource({
        let mut l = benilla_world::lighting::WowLighting::default();
        l.sun_dir = Vec3::new(0.3, -0.8, 0.2).normalize();
        l
    })
    .insert_resource(Viewer {
        at: Some(Vec3::ZERO),
        ..default()
    });
    ext_shadow_plugin(&mut app);
    fill_views(&mut app);
    let world_cam = app
        .world_mut()
        .spawn((
            WorldCamera,
            Camera3d::default(),
            Transform::from_xyz(0.0, 2.0, 8.0),
        ))
        .id();
    app.update();
    let booth = app
        .world_mut()
        .spawn((Camera3d::default(), Transform::from_xyz(4.0, 2.0, 8.0)))
        .id();
    app.insert_resource(Booth(booth)).add_systems(
        PostUpdate,
        drop_booth.after(SimulationLightSystems::CheckLightVisibility),
    );
    app.update();

    let world = app.world_mut();
    assert!(world.get_entity(booth).is_err());
    let mut lights = world.query_filtered::<(
        &Cascades,
        &CascadesFrusta,
        &CascadesVisibleEntities,
    ), (With<ShadowLight>, Without<IndoorMap>)>();
    let (cascades, frusta, visible) = lights.single(world).expect("one outdoor light");
    assert!(!cascades.cascades.contains_key(&booth));
    assert!(!frusta.frusta.contains_key(&booth));
    assert!(!visible.entities.contains_key(&booth));
    assert!(cascades.cascades.contains_key(&world_cam));
}
