//! The models no wire object draws as its body, a missile and an effect placed by position, as map
//! entities: their links, the culls' answer and the keys that play.

use benilla_assets::coords::wow_to_bevy;
use benilla_assets::{AnimClip, ClipEvent, ModelAnimations, ModelJoint, ModelSkeleton};
use benilla_world::scene_list::{MapLinkOrder, SceneAnimLinked, SceneKept};
use benilla_world::view::WorldCamera;
use bevy::animation::graph::AnimationNodeIndex;

use super::*;
use crate::creature_anim::AnimSoundEvent;

/// The scene's culls and key walk over a camera at the origin facing WoW +X, the link sequence and
/// what an effect model's attach reads.
pub(super) fn add_scene(app: &mut App) {
    app.init_asset::<benilla_assets::M2Model>()
        .init_asset::<benilla_assets::materials::WowModelMaterial>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_resource::<spell_fx::SpellFx>()
        .init_resource::<spell_fx::FxTintAnims>()
        .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
        .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
        .init_resource::<benilla_world::rig_palette::RigPalettes>()
        .init_resource::<MapLinks>()
        .add_message::<AnimSoundEvent>()
        .add_observer(queue_map_link_order)
        .add_systems(PreUpdate, stamp_arrivals)
        .add_systems(
            PostUpdate,
            (
                crate::scene_keys::cull_scene_anim_list,
                crate::scene_keys::fire_scene_anim_keys,
            )
                .chain(),
        );
    crate::scene_keys::init_cull(app.world_mut());
    let looking = Transform::IDENTITY.looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y);
    app.world_mut().spawn((
        WorldCamera,
        looking,
        GlobalTransform::from(looking),
        Projection::Perspective(bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        }),
    ));
}

/// One looping 1 s clip with `keys` at 0.5 s on graph node 0, each key's data its place in `keys`
/// from 1.
pub(super) fn keyed_anims(keys: &[[u8; 4]]) -> ModelAnimations {
    ModelAnimations {
        graph: Handle::default(),
        clips: vec![AnimClip {
            anim_id: 0,
            seq_index: 0,
            node: AnimationNodeIndex::new(0),
            looping: true,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: keys
                .iter()
                .zip(1..)
                .map(|(&ident, data)| ClipEvent {
                    time: 0.5,
                    ident,
                    data,
                    bone: 0,
                    offset: Vec3::ZERO,
                    point: Vec3::ZERO,
                })
                .collect(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
        }],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: default(),
    }
}

/// A built model 1 yd across with no batches, playing [`keyed_anims`].
pub(super) fn keyed_model(keys: &[[u8; 4]]) -> DisplayModel {
    DisplayModel {
        parts: Some(Vec::new()),
        skeleton: ModelSkeleton {
            joints: vec![ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            head_bone: None,
            spine_bone: None,
            wheel_bones: [None; 8],
        },
        animations: Some(keyed_anims(keys)),
        first_seq_span: Some(100.0),
        bbox_local: [Vec3::splat(-0.5), Vec3::splat(0.5)],
        sphere_radius_local: 0.5,
        link_center_local: Vec3::Y * 0.25,
        ..display::empty_shell()
    }
}

/// Seeks `model`'s one clip, held there.
pub(super) fn seek(app: &mut App, model: Entity, to: f32) {
    let mut player = app
        .world_mut()
        .get_mut::<AnimationPlayer>(model)
        .expect("the model plays");
    player
        .animation_mut(AnimationNodeIndex::new(0))
        .expect("its clip")
        .pause()
        .seek_to(to);
}

/// The keys fired since the last call: the entity, the tag and its data.
pub(super) fn fired(app: &mut App) -> Vec<(Entity, [u8; 4], u32)> {
    app.world_mut()
        .resource_mut::<Messages<AnimSoundEvent>>()
        .drain()
        .map(|e| (e.entity, e.ident, e.data))
        .collect()
}

/// Runs a frame before each of `models`' keys, then one past them.
pub(super) fn cross_keys(app: &mut App, models: &[Entity]) -> Vec<(Entity, [u8; 4], u32)> {
    for to in [0.2, 0.7] {
        for &model in models {
            seek(app, model, to);
        }
        app.update();
    }
    fired(app)
}

pub(super) fn order(app: &App, entity: Entity) -> i64 {
    app.world()
        .get::<MapLinkOrder>(entity)
        .expect("a map entity")
        .0
}

/// Whether the culls hold `entity` linked, and kept for the draw.
pub(super) fn scene_of(app: &App, entity: Entity) -> (bool, bool) {
    (
        app.world().get::<SceneAnimLinked>(entity).unwrap().0,
        app.world().get::<SceneKept>(entity).unwrap().0,
    )
}
