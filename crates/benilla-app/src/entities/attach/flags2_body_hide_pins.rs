//! Pins for #1819: the unit pre-animate copies `UNIT_FIELD_FLAGS_2` bit `0x2` into its own model's
//! flag `0x4000` every frame (`0x73e3e1`-`0x73e3fe`), and the scene's draw walk skips that model's
//! batches (`0x821c7f`-`0x821c86`).

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
use benilla_protocol::{EntityKind, ObjectFields};
use benilla_world::interact::WorldObject;
use benilla_world::model_fade::JoinedFade;
use benilla_world::model_render::ModelKind;

use super::char_skin::CharSkinMaterials;
use super::dress::{spawn_part, OwnMats, PartDress};
use crate::net::{NetEntity, ObjectStore};

/// The world's model lane with Bevy's transform and visibility propagation (so a hidden part
/// parks as it does in the client), and the unit pre-animate's hide ahead of the authority.
fn app() -> App {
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
        .add_message::<benilla_world::world_map::MapChange>();
    benilla_world::particles::add_particle_sim(&mut app);
    app.add_plugins(benilla_world::doodad_anim::DoodadAnimPlugin);
    benilla_world::model_fade::plugin(&mut app);
    benilla_world::model_render::plugin(&mut app);
    app.add_systems(
        PostUpdate,
        crate::entities::apply_unit_base_model_hide
            .in_set(crate::creature_anim::UnitPreAnimate)
            .before(benilla_world::model_render::ModelVisSet),
    );
    app
}

/// An object root of `kind` whose field 60 (`UNIT_FIELD_FLAGS_2` on a unit) holds `flags2`.
fn object(app: &mut App, kind: EntityKind, flags2: u32) -> Entity {
    app.world_mut()
        .spawn((
            Transform::default(),
            Visibility::default(),
            ObjectStore(ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS_2, flags2)])),
            NetEntity {
                kind,
                display_id: None,
                scale: 1.0,
            },
        ))
        .id()
}

fn set_flags2(app: &mut App, unit: Entity, flags2: u32) {
    app.world_mut().get_mut::<ObjectStore>(unit).unwrap().0 =
        ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS_2, flags2)]);
}

/// One opaque mesh batch of `root`'s own model, dressed by the attach path as the client dresses
/// a unit's body (`ModelKind::Creature` for every non-GameObject kind).
fn body_batch(app: &mut App, root: Entity) -> Entity {
    let part = crate::entities::display::EntityPart {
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
        billboard: None,
        alpha_anim: None,
        rgb_anim: None,
        rgb_seq: None,
        uv_anim: None,
        uv_seq: None,
        uv_rot_seq: None,
        uv_scale_seq: None,
        ground_quad: None,
    };
    let object = WorldObject {
        kind: ModelKind::Creature,
        label: String::new(),
        id: 0,
        detail: String::new(),
    };
    let skin: CharSkinMaterials = (None, None, None, (None, None));
    let dress = PartDress {
        scene: crate::entities::frame_scene::SceneOf::World,
        rooms: None,
        unit: root,
        mounted_by: None,
        kind: ModelKind::Creature,
        char_mats: &skin,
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
        let mut commands = Commands::new(&mut queue, app.world());
        spawn_part(&mut commands, &part, 0, None, &dress, &mut own);
    }
    queue.apply(app.world_mut());
    let world = app.world_mut();
    let children: Vec<Entity> = world
        .get::<Children>(root)
        .map(|c| c.iter().collect())
        .unwrap_or_default();
    assert_eq!(children.len(), 1, "one batch under the root");
    children[0]
}

fn vis(app: &App, e: Entity) -> Visibility {
    *app.world().get::<Visibility>(e).unwrap()
}

/// The copy is the unit's own: a player's body hides on the same bit (`0x73e3e1`-`0x73e3fe`
/// runs for every unit, players included).
#[test]
fn a_player_with_the_flags2_bit_hides_its_body() {
    let mut app = app();
    let player = object(&mut app, EntityKind::Player, 0x2);
    let body = body_batch(&mut app, player);
    app.update();
    assert_eq!(
        vis(&app, body),
        Visibility::Hidden,
        "the player's body is skipped"
    );
}

/// Only bit `0x2` moves into flag `0x4000` (`0x73e3ed` shifts it down to bit 0, `0x73e3f2` up to
/// bit 14, `0x73e3f8` masks the rest): every other `UNIT_FIELD_FLAGS_2` bit leaves the body drawn.
#[test]
fn every_other_flags2_bit_leaves_the_body_drawn() {
    let mut app = app();
    let unit = object(&mut app, EntityKind::Unit, !0x2);
    let body = body_batch(&mut app, unit);
    app.update();
    assert_eq!(vis(&app, body), Visibility::Inherited, "the body draws");
}

/// The copy is a unit's pre-animate (`0x73dab0`): a corpse's model, dressed by the same path,
/// ignores whatever its field 60 holds.
#[test]
fn a_corpse_model_ignores_the_flags2_slot() {
    let mut app = app();
    let corpse = object(&mut app, EntityKind::Corpse, 0x2);
    let body = body_batch(&mut app, corpse);
    app.update();
    assert_eq!(vis(&app, body), Visibility::Inherited, "the corpse draws");
}

/// The copy runs every frame, not at spawn (`0x73e3e1`-`0x73e3fe` in the per-frame pre-animate):
/// a drawn body hides on the update after the bit is set.
#[test]
fn setting_the_bit_on_a_drawn_unit_hides_its_body_on_the_next_update() {
    let mut app = app();
    let unit = object(&mut app, EntityKind::Unit, 0);
    let body = body_batch(&mut app, unit);
    app.update();
    assert_eq!(
        vis(&app, body),
        Visibility::Inherited,
        "drawn before the bit"
    );
    set_flags2(&mut app, unit, 0x2);
    app.update();
    assert_eq!(
        vis(&app, body),
        Visibility::Hidden,
        "hidden the update after"
    );
}

/// A body hidden long enough puts its mesh down; clearing the bit under a still camera still
/// shows it on the next update, as the draw walk tests flag `0x4000` every frame (`0x821c7f`).
#[test]
fn a_long_hidden_body_draws_again_the_update_after_the_bit_clears() {
    let mut app = app();
    let unit = object(&mut app, EntityKind::Unit, 0x2);
    let body = body_batch(&mut app, unit);
    for _ in 0..40 {
        app.update();
    }
    assert!(
        app.world()
            .entity(body)
            .contains::<benilla_world::model_render::park::ParkedMesh>(),
        "the hidden body parked"
    );
    set_flags2(&mut app, unit, 0);
    app.update();
    assert_eq!(
        vis(&app, body),
        Visibility::Inherited,
        "the parked body draws the update after the bit clears"
    );
}

/// In the client's own schedule the pre-animate's copy runs ahead of the visibility authority
/// that skips the flagged batches, so the hide lands the frame the bit is read: the pre-animate
/// (`0x73dab0`, inside `0x793450` called at `0x79ab2f`) comes before the scene animate (`0x821a20` at
/// `0x79ac13`).
#[test]
fn the_client_copies_the_flag_before_the_authority_skips_the_batches() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    use std::collections::{HashMap, HashSet};
    let mut app = headless_client();
    let c = census(&mut app, PostUpdate, SyncPoints::Declared);
    let keys = |suffix: &str| -> Vec<_> {
        c.systems
            .iter()
            .filter(|(_, s)| s.name.ends_with(suffix))
            .map(|(k, _)| *k)
            .collect()
    };
    let copy = keys("::apply_unit_base_model_hide");
    if copy.is_empty() {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let authority = keys("::apply_model_visibility");
    assert_eq!(
        (copy.len(), authority.len()),
        (1, 1),
        "one copy, one authority"
    );
    let mut after: HashMap<_, Vec<_>> = HashMap::new();
    for (a, b) in &c.dependencies {
        after.entry(*a).or_default().push(*b);
    }
    let (mut seen, mut stack, mut reached) = (HashSet::new(), vec![copy[0]], false);
    while let Some(k) = stack.pop() {
        if k == authority[0] {
            reached = true;
            break;
        }
        if seen.insert(k) {
            stack.extend(after.get(&k).into_iter().flatten().copied());
        }
    }
    assert!(
        reached,
        "the flag copy runs before the visibility authority"
    );
}
