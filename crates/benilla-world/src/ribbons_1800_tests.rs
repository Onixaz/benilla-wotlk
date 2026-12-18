//! Pins for #1800: ribbons tick with the scene animate list's membership (`0x821bfd` ->
//! `0x828a00` -> `0x980090` at `0x828e8a`) and draw by the draw set.

use super::*;

/// A minimal app running the real ribbon sim over a camera at the origin facing WoW +X.
fn ribbon_test_app() -> App {
    use bevy::time::TimeUpdateStrategy;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.insert_resource(Assets::<Image>::default());
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.init_resource::<crate::particles::buffer::EffectQuads>()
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

/// A ribbon model that emits ten edges a second for ten seconds, with its texture resident.
fn test_ribbon_model(texture: Handle<Image>) -> ModelRibbon {
    let track = |v: f32| benilla_formats::ValueTrack {
        keys: vec![(0, v)],
        interp: 0,
    };
    ModelRibbon {
        def: benilla_formats::RibbonEmitterDef {
            bone: 0,
            position: [0.0; 3],
            texture: None,
            blend: ParticleBlend::Add,
            blend_mode: None,
            color: benilla_formats::ValueTrack {
                keys: vec![(0, [1.0, 1.0, 1.0])],
                interp: 0,
            },
            alpha: track(1.0),
            height_above: track(1.0),
            height_below: track(1.0),
            edges_per_second: 10.0,
            edge_lifetime: 10.0,
            gravity: 0.0,
            tile_rows: 1,
            tile_cols: 1,
            tex_slot: 0,
            visible: None,
        },
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
    }
}

/// An owner entity at a WoW point carrying `linked` and its world frame.
fn spawn_ribbon_owner(app: &mut App, at: [f32; 3], linked: bool) -> Entity {
    let at = benilla_assets::coords::wow_to_bevy(at);
    app.world_mut()
        .spawn((
            GlobalTransform::from_translation(at),
            crate::scene_list::SceneAnimLinked(linked),
        ))
        .id()
}

/// Spawns a trail through the real spawn path, its edges stored at `owner`.
fn spawn_test_ribbon(app: &mut App, owner: Entity) -> Entity {
    use bevy::ecs::system::RunSystemOnce;
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let ribbon = test_ribbon_model(texture);
    let e = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon(
                &mut commands,
                &ribbon,
                owner,
                false,
                1.0,
                RibbonSeq::Fixed(0),
                None,
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::IDENTITY);
    e
}

/// Edges a trail holds.
fn edges(app: &App, trail: Entity) -> usize {
    app.world().get::<RibbonTrail>(trail).unwrap().shape().1
}

/// A trail ticks on its owner model's animate list membership (`0x821bfd` -> `0x828a00` ->
/// `0x980090` at `0x828e8a`) and only draws inside the draw set: linked beyond the far wall it
/// commits edges and draws nothing, unlinked inside it freezes.
#[test]
fn ribbons_tick_when_linked_and_draw_only_in_the_draw_set() {
    let mut app = ribbon_test_app();
    let beyond = spawn_ribbon_owner(&mut app, [2000.0, 0.0, 0.0], true);
    let in_view = spawn_ribbon_owner(&mut app, [10.0, 0.0, 0.0], true);
    let stopped = spawn_ribbon_owner(&mut app, [10.0, 0.0, 0.0], false);
    let beyond_trail = spawn_test_ribbon(&mut app, beyond);
    let live_trail = spawn_test_ribbon(&mut app, in_view);
    let frozen_trail = spawn_test_ribbon(&mut app, stopped);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        app.world().resource::<RibbonVerdict>().drawn,
        1,
        "only the linked trail inside the draw set writes its strip"
    );
    assert!(
        !app.world()
            .resource::<crate::particles::buffer::EffectQuads>()
            .verts
            .is_empty(),
        "the strip's quads are in the effect stream"
    );
    assert!(
        edges(&app, beyond_trail) > 0,
        "linked beyond the far wall, the edge commits still tick"
    );
    assert!(
        edges(&app, live_trail) > 0,
        "a linked trail in view ticks and commits"
    );
    assert_eq!(
        edges(&app, frozen_trail),
        0,
        "an unlinked trail inside the draw set freezes"
    );
}
