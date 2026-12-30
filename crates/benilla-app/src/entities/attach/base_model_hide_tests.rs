//! Pins for #1819: `UNIT_FIELD_FLAGS_2` bit `0x2` copies into the base model's flag `0x4000` in
//! the unit's pre-animate (`0x73e3e1`-`0x73e3fe`), and the scene's draw walk skips a model
//! carrying it (`0x821c7f`-`0x821c86`) while its attached models draw on their own.

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
use benilla_protocol::EntityKind;
use benilla_world::interact::WorldObject;
use benilla_world::model_fade::{JoinedFade, ParentModel};
use benilla_world::model_render::{ModelKind, ModelPart};

use super::char_skin::CharSkinMaterials;
use super::dress::{spawn_part, OwnMats, PartDress};
use crate::net::{NetEntity, ObjectStore};

/// The visibility authority and the batch-alpha lane around them, over a fixed clock.
fn scene_app() -> App {
    use bevy::animation::transition::{advance_transitions, expire_completed_transitions};
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::transform::TransformPlugin,
        bevy::camera::visibility::VisibilityPlugin,
    ));
    app.init_asset::<bevy::animation::AnimationClip>()
        .init_asset::<bevy::animation::graph::AnimationGraph>()
        .init_asset::<benilla_assets::materials::WowModelMaterial>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_asset::<Mesh>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(50),
        ))
        .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
        .init_resource::<benilla_world::rig_palette::RigPalettes>()
        .init_resource::<benilla_world::dev_state::DebugState>()
        .init_resource::<benilla_world::view::ProjectedTextures>()
        .init_resource::<benilla_world::view::Viewer>()
        .init_resource::<benilla_world::art_scope::ArtScopeState>()
        .init_resource::<benilla_world::art_scope::ArtCensus>()
        .init_resource::<benilla_world::straddle::WaterClips>()
        .init_resource::<benilla_world::instance_tint::InstanceTints>()
        .init_resource::<crate::entities::PendingMissiles>()
        .add_message::<benilla_world::world_map::MapChange>()
        .add_message::<crate::creature_anim::AnimSoundEvent>();
    benilla_world::particles::add_particle_sim(&mut app);
    app.add_plugins(benilla_world::doodad_anim::DoodadAnimPlugin);
    benilla_world::model_fade::plugin(&mut app);
    benilla_world::model_render::plugin(&mut app);
    app.add_systems(
        PostUpdate,
        (
            advance_transitions,
            bevy::animation::advance_animations,
            expire_completed_transitions,
            benilla_world::rig_anim::evaluate_rig_poses,
        )
            .chain()
            .in_set(bevy::app::AnimationSystems),
    );
    app.add_plugins(crate::entities::UnitPreAnimatePlugin);
    crate::game_loop::map_post_sets(&mut app);
    app
}

/// A unit root carrying `UNIT_FIELD_FLAGS_2 = flags2`.
fn spawn_unit(app: &mut App, flags2: u32) -> Entity {
    app.world_mut()
        .spawn((
            Transform::default(),
            Visibility::default(),
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                FIELD_UNIT_FLAGS_2,
                flags2,
            )])),
            NetEntity {
                kind: EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
        ))
        .id()
}

/// One opaque batch, a billboard card of bone 1 or not.
pub(in crate::entities) fn entity_part(billboard: bool) -> crate::entities::display::EntityPart {
    crate::entities::display::EntityPart {
        mesh: Handle::default(),
        geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh::default()),
        aabb: None,
        skinned_mesh: None,
        welded_billboard: false,
        material: Handle::default(),
        material_interior: None,
        material_interior_bake: None,
        material_interior_bake_blend: None,
        fade_blend: None,
        zfill: None,
        blend: benilla_formats::ModelBlend::Opaque,
        additive: false,
        two_sided: false,
        geoset_id: 0,
        char_slot: None,
        billboard: billboard.then(|| benilla_assets::BillboardInfo {
            pivot: Vec3::ZERO,
            bone: 1,
            kind: benilla_formats::BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: Vec::new(),
        }),
        alpha_anim: None,
        rgb_anim: None,
        rgb_seq: None,
        uv_anim: None,
        uv_seq: None,
        uv_rot_seq: None,
        uv_scale_seq: None,
        ground_quad: None,
    }
}

/// One batch of the unit's base model, spawned by the real dress path.
fn spawn_base_part(app: &mut App, unit: Entity, billboard: bool) -> Entity {
    let part = entity_part(billboard);
    let object = WorldObject {
        kind: ModelKind::Creature,
        label: String::new(),
        id: 0,
        detail: String::new(),
    };
    let empty: CharSkinMaterials = (None, None, None, (None, None));
    let dress = PartDress {
        scene: crate::entities::frame_scene::SceneOf::World,
        rooms: None,
        unit,
        mounted_by: None,
        kind: ModelKind::Creature,
        char_mats: &empty,
        object: &object,
        inst_slot: 0,
        rigged: false,
        anchors: std::collections::HashMap::new(),
        idle_aabb: None,
        now: 0.0,
        fade: JoinedFade::Steady,
    };
    let mut store = Assets::<benilla_assets::materials::WowModelMaterial>::default();
    let mut uv = benilla_world::doodad_anim::UvAnimMaterials::default();
    let mut tint = benilla_world::doodad_anim::TintAnimMaterials::default();
    let mut table = benilla_world::mat_anim_table::MatAnimTable::default();
    let mut own = OwnMats {
        store: &mut store,
        uv: &mut uv,
        tint: &mut tint,
        table: &mut table,
    };
    let mut queue = bevy::ecs::world::CommandQueue::default();
    {
        let world = app.world();
        let mut commands = Commands::new(&mut queue, world);
        spawn_part(&mut commands, &part, 0, None, &dress, &mut own);
    }
    queue.apply(app.world_mut());
    let world = app.world_mut();
    // The render plugins' required `Visibility` on `Mesh3d` is absent in this renderer-less app.
    let spawned = if billboard {
        let card = world
            .query_filtered::<Entity, With<benilla_world::billboard::BillboardCard>>()
            .single(world)
            .expect("one card");
        let owner = world
            .get::<benilla_world::billboard::BillboardCard>(card)
            .and_then(|c| c.follows())
            .expect("the card follows its anchor");
        world.entity_mut(owner).insert(Visibility::Inherited);
        card
    } else {
        let parts: Vec<Entity> = world
            .query_filtered::<Entity, (
                With<ModelPart>,
                Without<benilla_world::billboard::BillboardCard>,
            )>()
            .iter(world)
            .collect();
        assert_eq!(parts.len(), 1, "one mesh batch");
        parts[0]
    };
    if !world.entity(spawned).contains::<Visibility>() {
        world.entity_mut(spawned).insert(Visibility::Inherited);
    }
    spawned
}

/// A batch of an attached model: its root is a child of a joint with `ParentModel(unit)`.
fn spawn_attached_part(app: &mut App, unit: Entity) -> Entity {
    let joint = app
        .world_mut()
        .spawn((Transform::default(), ChildOf(unit)))
        .id();
    let root = app
        .world_mut()
        .spawn((
            Transform::default(),
            Visibility::default(),
            ParentModel(unit),
            ChildOf(joint),
        ))
        .id();
    app.world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::IDENTITY,
            Visibility::Inherited,
            ModelPart {
                kind: ModelKind::Creature,
                blend: benilla_formats::ModelBlend::Opaque,
            },
            bevy::mesh::MeshTag(0),
            MeshMaterial3d::<benilla_assets::materials::WowModelMaterial>(Handle::default()),
            ChildOf(root),
        ))
        .id()
}

fn vis(app: &App, entity: Entity) -> Visibility {
    *app.world().entity(entity).get::<Visibility>().unwrap()
}

/// A world camera at the origin facing WoW +X, so the particle sim runs.
fn add_camera(app: &mut App) {
    use bevy::camera::{Camera, PerspectiveProjection, Projection};
    let looking = Transform::from_translation(Vec3::ZERO).looking_to(
        benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
        Vec3::Y,
    );
    let projection = Projection::Perspective(PerspectiveProjection {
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
        benilla_world::view::WorldCamera,
        looking,
        GlobalTransform::from(looking),
        frustum,
        Camera::default(),
        projection,
    ));
}

/// An emitter belonging to the unit's own base model, spawned through the real spawn path.
fn spawn_emitter_for(app: &mut App, unit: Entity) -> Entity {
    use benilla_world::particles::{spawn_emitter, EmitClock, EmitterFrames, OwnerLoss};
    use bevy::ecs::system::RunSystemOnce;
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
    let e = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| -> Option<Entity> {
            spawn_emitter(
                &mut commands,
                &emitter,
                Transform::IDENTITY,
                EmitterFrames {
                    owner: Some((unit, [0.0; 3])),
                    anchor: Some(unit),
                    alpha: Some(unit),
                    light_node: Some(unit),
                    on_owner_loss: OwnerLoss::Free,
                    sort_group: Some(unit.to_bits()),
                    sort_host: None,
                    link_root: Some(unit),
                },
                EmitClock::Pinned,
            )
        })
        .expect("the spawn system runs")
        .expect("the emitter spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::IDENTITY);
    e
}

fn emitter_drawn(app: &App, e: Entity) -> bool {
    app.world()
        .get::<benilla_world::particles::ParticleEmitter>(e)
        .expect("the emitter")
        .drawn()
}

/// An attached model's root, carrying its own `Visibility`, with one batch under it.
fn spawn_attached_root(app: &mut App, unit: Entity, visibility: Visibility) -> Entity {
    let joint = app
        .world_mut()
        .spawn((Transform::default(), ChildOf(unit)))
        .id();
    let root = app
        .world_mut()
        .spawn((
            Transform::default(),
            visibility,
            ParentModel(unit),
            ChildOf(joint),
        ))
        .id();
    app.world_mut().spawn((
        Transform::default(),
        GlobalTransform::IDENTITY,
        Visibility::Inherited,
        ModelPart {
            kind: ModelKind::Creature,
            blend: benilla_formats::ModelBlend::Opaque,
        },
        bevy::mesh::MeshTag(0),
        MeshMaterial3d::<benilla_assets::materials::WowModelMaterial>(Handle::default()),
        ChildOf(root),
    ));
    root
}

/// `UNIT_FIELD_FLAGS_2` bit `0x2` sets the base model's hide (`0x73e3e1`-`0x73e3fe`) and the
/// scene's draw walk skips its batches (`0x821c7f`-`0x821c86`); an attached model's batch draws.
#[test]
fn a_unit_flags2_bit_hides_its_base_model_and_keeps_attachments_drawing() {
    let mut app = scene_app();
    let unit = spawn_unit(&mut app, 0x2);
    let base_mesh = spawn_base_part(&mut app, unit, false);
    let base_card = spawn_base_part(&mut app, unit, true);
    let attached = spawn_attached_part(&mut app, unit);
    app.update();
    assert_eq!(
        vis(&app, base_mesh),
        Visibility::Hidden,
        "the base model's mesh batch is skipped"
    );
    assert_eq!(
        vis(&app, base_card),
        Visibility::Hidden,
        "the base model's billboard batch is skipped"
    );
    assert_eq!(
        vis(&app, attached),
        Visibility::Inherited,
        "the attached model's batch still draws"
    );
}

/// Clearing `UNIT_FIELD_FLAGS_2` bit `0x2` clears the base model's hide on the next update, even
/// after the hidden body put its mesh down under a still camera (`0x821c7f` tests the flag each
/// frame).
#[test]
fn clearing_the_flags2_bit_shows_the_base_model_on_the_next_update() {
    let mut app = scene_app();
    let unit = spawn_unit(&mut app, 0x2);
    let base = spawn_base_part(&mut app, unit, false);
    let attached = spawn_attached_part(&mut app, unit);
    for _ in 0..40 {
        app.update();
    }
    assert_eq!(
        vis(&app, base),
        Visibility::Hidden,
        "bit 0x2 hides the base model"
    );
    assert!(
        app.world()
            .entity(base)
            .contains::<benilla_world::model_render::park::ParkedMesh>(),
        "the hidden base model parked"
    );
    assert_eq!(
        vis(&app, attached),
        Visibility::Inherited,
        "its attached model draws"
    );
    app.world_mut().get_mut::<ObjectStore>(unit).unwrap().0 =
        benilla_protocol::ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS_2, 0)]);
    app.update();
    assert_eq!(
        vis(&app, base),
        Visibility::Inherited,
        "clearing bit 0x2 draws the base model on the next update"
    );
    assert_eq!(
        vis(&app, attached),
        Visibility::Inherited,
        "its attached model still draws"
    );
}

/// A unit with `UNIT_FIELD_FLAGS_2` bit `0x2` set and no attached model shown has its base model
/// out of the particle list (`0x4f8e35`-`0x4f8e8c`, `0x828f05`): its own emitters stop drawing,
/// and clearing the bit draws them again.
#[test]
fn a_flags2_unit_with_no_shown_attachment_stops_drawing_its_own_emitters() {
    let mut app = scene_app();
    add_camera(&mut app);
    let unit = spawn_unit(&mut app, 0x2);
    let _base = spawn_base_part(&mut app, unit, false);
    let emitter = spawn_emitter_for(&mut app, unit);
    for _ in 0..4 {
        app.update();
    }
    assert!(
        !emitter_drawn(&app, emitter),
        "the unit's own emitter is out of the particle list"
    );
    app.world_mut().get_mut::<ObjectStore>(unit).unwrap().0 =
        benilla_protocol::ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS_2, 0)]);
    for _ in 0..4 {
        app.update();
    }
    assert!(
        emitter_drawn(&app, emitter),
        "clearing bit 0x2 draws its emitter again"
    );
}

/// The mount handoff (`0x73100b`-`0x731085`): with a mount model the world model's bits are written
/// from the hidden verdict (`0x731027`-`0x731082`), so the rider's own body and emitters stay
/// hidden while the mount model draws; clearing bit `0x2` shows the body and draws the emitters.
#[test]
fn a_mounted_flags2_unit_keeps_its_body_and_emitters_hidden_while_the_mount_draws() {
    let mut app = scene_app();
    add_camera(&mut app);
    let unit = spawn_unit(&mut app, 0x2);
    let base = spawn_base_part(&mut app, unit, false);
    let mount = app
        .world_mut()
        .spawn((Transform::default(), Visibility::default(), ChildOf(unit)))
        .id();
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::entities::mount::MountChild(mount));
    let mount_part = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::IDENTITY,
            Visibility::Inherited,
            ModelPart {
                kind: ModelKind::Creature,
                blend: benilla_formats::ModelBlend::Opaque,
            },
            bevy::mesh::MeshTag(0),
            MeshMaterial3d::<benilla_assets::materials::WowModelMaterial>(Handle::default()),
            ChildOf(mount),
            benilla_world::model_render::BaseModelPart {
                unit: mount,
                hidden: false,
            },
        ))
        .id();
    let emitter = spawn_emitter_for(&mut app, unit);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        vis(&app, base),
        Visibility::Hidden,
        "the rider's own body stays hidden"
    );
    assert_eq!(
        vis(&app, mount_part),
        Visibility::Inherited,
        "the mount model draws"
    );
    assert!(
        !emitter_drawn(&app, emitter),
        "the rider's own emitter stays out of the particle list"
    );
    app.world_mut().get_mut::<ObjectStore>(unit).unwrap().0 =
        benilla_protocol::ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS_2, 0)]);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        vis(&app, base),
        Visibility::Inherited,
        "clearing bit 0x2 draws the body"
    );
    assert!(
        emitter_drawn(&app, emitter),
        "clearing bit 0x2 draws its emitter again"
    );
}

/// The unit visibility check tests each attached model (`0x730fad`-`0x730fd1`): while one is
/// shown the unit stays in the particle list, and once none shows the unit's own emitters stop.
#[test]
fn a_flags2_unit_keeps_its_own_emitters_while_an_attached_model_shows() {
    let mut app = scene_app();
    add_camera(&mut app);
    let unit = spawn_unit(&mut app, 0x2);
    let _base = spawn_base_part(&mut app, unit, false);
    let root = spawn_attached_root(&mut app, unit, Visibility::Hidden);
    let emitter = spawn_emitter_for(&mut app, unit);
    for _ in 0..4 {
        app.update();
    }
    assert!(
        !emitter_drawn(&app, emitter),
        "no shown attachment leaves the unit hidden"
    );
    *app.world_mut()
        .get_mut::<Visibility>(root)
        .expect("the attached root's visibility") = Visibility::Inherited;
    for _ in 0..4 {
        app.update();
    }
    assert!(
        emitter_drawn(&app, emitter),
        "a shown attached model keeps the unit's emitter drawn"
    );
}
