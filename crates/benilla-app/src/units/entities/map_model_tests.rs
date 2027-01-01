//! The models no wire object draws as its body, a missile, an effect placed by position, a dynamic
//! object's own model and its shard emitter, as map entities: their links, the culls' answer and
//! the keys that play.

use benilla_assets::coords::wow_to_bevy;
use benilla_assets::{AnimClip, ClipEvent, ModelAnimations, ModelJoint, ModelSkeleton};
use benilla_world::rig_anim::{advance_anim_clock, AnimClock, AnimPlayer};
use benilla_world::scene_list::{MapLinkOrder, SceneAnimLinked, SceneKept};
use benilla_world::view::WorldCamera;

use super::dest_fx::{attach_ground_fx_models, spawn_ground_bursts, GroundBurst};
use super::*;
use crate::units::creature_anim::AnimSoundEvent;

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
        .init_resource::<AnimClock>()
        .init_resource::<MapLinks>()
        .add_message::<AnimSoundEvent>()
        .add_observer(queue_map_link_order)
        .add_systems(PreUpdate, stamp_arrivals)
        .add_systems(
            PostUpdate,
            (
                advance_anim_clock,
                crate::units::scene_keys::cull_scene_anim_list,
                crate::units::scene_keys::fire_scene_anim_keys,
            )
                .chain()
                .after(benilla_world::rig_anim::MoversPlaced),
        );
    benilla_world::rig_anim::place_plugin(app);
    crate::units::scene_keys::init_cull(app.world_mut());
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

/// One looping 1 s clip with `keys` at 0.5 s, each key's data its place in `keys` from 1.
pub(super) fn keyed_anims(keys: &[[u8; 4]]) -> ModelAnimations {
    ModelAnimations {
        clips: vec![AnimClip {
            anim_id: 0,
            seq_index: 0,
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
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        }],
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

/// Seeks `model`'s one clip to `to` seconds at the current scene time.
pub(super) fn seek(app: &mut App, model: Entity, to: f32) {
    let now_ms = app.world().resource::<AnimClock>().now_ms;
    let mut player = app
        .world_mut()
        .get_mut::<AnimPlayer>(model)
        .expect("the model plays");
    player.seek_bone_ms(0, (to * 1000.0).round() as i32, now_ms);
}

/// The keys fired since the last call: the entity, the tag and its data.
pub(super) fn fired(app: &mut App) -> Vec<(Entity, [u8; 4], u32)> {
    app.world_mut()
        .resource_mut::<Messages<AnimSoundEvent>>()
        .drain()
        .map(|e| (e.entity, e.ident, e.data))
        .collect()
}

/// Runs a frame from before each of `models`' keys (0.4 s) across them (0.6 s).
pub(super) fn cross_keys(app: &mut App, models: &[Entity]) -> Vec<(Entity, [u8; 4], u32)> {
    for &model in models {
        seek(app, model, 0.4);
    }
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(200),
    ));
    app.update();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::ZERO,
    ));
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

fn scene_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .add_message::<GroundBurst>()
        .add_message::<crate::units::creature_anim::UnitEffectClear>()
        .add_systems(
            Update,
            (spawn_ground_bursts, attach_ground_fx_models).chain(),
        );
    add_scene(&mut app);
    app
}

fn burst(app: &mut App, at: [f32; 3]) -> Entity {
    app.world_mut().write_message(GroundBurst {
        path: "burst".into(),
        pos: wow_to_bevy(at),
        attach: None,
        scale: 1.0,
        turn: Quat::IDENTITY,
        owner: None,
        spell_id: 0,
        kit_id: 0,
        looping: false,
        ride: None,
        voice: None,
    });
    let before: Vec<Entity> = bursts(app);
    app.update();
    let after = bursts(app);
    after
        .into_iter()
        .find(|e| !before.contains(e))
        .expect("the burst spawns")
}

fn bursts(app: &mut App) -> Vec<Entity> {
    app.world_mut()
        .query_filtered::<Entity, With<dest_fx::GroundFx>>()
        .iter(app.world())
        .collect()
}

fn net(kind: EntityKind) -> impl Bundle {
    (
        NetEntity {
            kind,
            display_id: None,
            scale: 1.0,
        },
        Transform::default(),
    )
}

/// An effect placed by position tail-links the map entity list as it is made (`0x6f9926`), after a
/// unit created before it; a GameObject created later still head-links (`0x7c06c1`).
#[test]
fn an_effect_model_links_after_the_units_before_it() {
    let mut app = scene_app();
    app.world_mut()
        .resource_mut::<spell_fx::SpellFx>()
        .models
        .insert("burst".into(), keyed_model(&[*b"$SND"]));
    let unit = app.world_mut().spawn(net(EntityKind::Unit)).id();
    app.update();
    let effect = burst(&mut app, [40.0, 0.0, 0.0]);
    let later = app.world_mut().spawn(net(EntityKind::Unit)).id();
    let chest = app.world_mut().spawn(net(EntityKind::GameObject)).id();
    app.update();
    assert_eq!(
        [chest, unit, effect, later].map(|e| order(&app, e)),
        [-1, 1, 2, 3]
    );
}

/// An effect placed by position is set animating at any distance (`0x7934df`-`0x7934e6`) and draws
/// only while the culls keep it; its event callback finds no target unit (`0x6f7b2e`), so no key of
/// its plays, in view or out.
#[test]
fn an_effect_model_animates_out_of_view_and_plays_no_key() {
    let mut app = scene_app();
    app.world_mut()
        .resource_mut::<spell_fx::SpellFx>()
        .models
        .insert("burst".into(), keyed_model(&[*b"$SND"]));
    let seen = burst(&mut app, [40.0, 0.0, 0.0]);
    let behind = burst(&mut app, [-300.0, 0.0, 0.0]);
    let keys = cross_keys(&mut app, &[seen, behind]);
    assert_eq!(scene_of(&app, seen), (true, true));
    assert_eq!(scene_of(&app, behind), (true, false));
    assert_eq!(keys, []);
}
