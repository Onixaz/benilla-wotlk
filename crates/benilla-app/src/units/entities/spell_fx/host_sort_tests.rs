//! An attached effect's batches, clouds and trails rank among the batches of the model at the head
//! of its chain, at that model's sort depth (`0x82e371`-`0x82e39f`).

use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

use benilla_world::model_render::{M2BatchSort, SortOrigin};
use benilla_world::particles::ParticleEmitter;
use benilla_world::ribbons::RibbonTrail;

/// Attaches a model with a batch, a card, an emitter and a trail to `root`, then checks that each
/// of them ranks under `top`.
fn assert_ranks_under(host: EffectHost, root: Entity, app: &mut App, top: Entity) {
    app.world_mut()
        .run_system_once(
            move |mut commands: Commands,
                  mut mats: ResMut<Assets<WowModelMaterial>>,
                  mut tint: ResMut<FxTintAnims>,
                  mut uv: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
                  mut table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
                  ibps: Res<Assets<SkinnedMeshInverseBindposes>>,
                  mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>| {
                let part = |billboard| EntityPart {
                    geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh {
                        sort: Some(Default::default()),
                        ..Default::default()
                    }),
                    skinned_mesh: None,
                    ..crate::units::entities::display_mirror_tests::part(billboard)
                };
                let (emitter, ribbon) = plain_effects();
                let dm = DisplayModel {
                    parts: Some(vec![part(None), part(Some(0))]),
                    emitters: vec![emitter],
                    ribbons: vec![ribbon],
                    ..crate::units::entities::empty_shell()
                };
                assert!(attach_effect_visuals(
                    &mut commands,
                    root,
                    &dm,
                    0.0,
                    false,
                    host,
                    None,
                    &mut FxMaterials {
                        store: &mut mats,
                        tint: &mut tint,
                        uv: &mut uv,
                        table: &mut table,
                    },
                    &ibps,
                    &mut palettes,
                    None,
                ));
            },
        )
        .expect("the attach runs");
    let world = app.world_mut();
    let sorts: Vec<M2BatchSort> = world.query::<&M2BatchSort>().iter(world).copied().collect();
    assert_eq!(sorts.len(), 2, "the batch and the card");
    for s in sorts {
        assert_eq!((s.group, s.model), (top.to_bits(), root.to_bits()));
        match s.origin {
            SortOrigin::Part => assert_eq!(top, root),
            SortOrigin::Entity(e) | SortOrigin::Host(e) => assert_eq!(e, top),
            SortOrigin::Fixed(at) => panic!("a live effect at a fixed {at}"),
        }
    }
    let cloud = world.query::<&ParticleEmitter>().single(world).unwrap();
    assert_eq!(cloud.sort_group(), Some(top.to_bits()));
    assert_eq!(cloud.sort_host(), (top != root).then_some(top));
    let trail = world.query::<&RibbonTrail>().single(world).unwrap();
    assert_eq!(trail.sort_group(), Some(top.to_bits()));
}

fn app() -> (App, [Entity; 3]) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<WowModelMaterial>();
    app.init_asset::<SkinnedMeshInverseBindposes>();
    app.init_resource::<FxTintAnims>();
    app.init_resource::<benilla_world::doodad_anim::UvAnimMaterials>();
    app.init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
    app.init_resource::<benilla_world::rig_palette::RigPalettes>();
    app.init_resource::<crate::units::entities::MapLinks>();
    let entities = std::array::from_fn(|_| app.world_mut().spawn_empty().id());
    (app, entities)
}

/// An effect on a unit ranks in the unit's order.
#[test]
fn an_attached_effect_ranks_under_its_unit() {
    let (mut app, [unit, root, _]) = app();
    let host = EffectHost {
        parent: Some(unit),
        ..Default::default()
    };
    assert_ranks_under(host, root, &mut app, unit);
}

/// A glow on an item ranks in the order of the item's wearer: each link takes its parent's depth.
#[test]
fn a_glow_ranks_under_its_items_wearer() {
    let (mut app, [wearer, item, root]) = app();
    let host = EffectHost {
        parent: Some(item),
        top: Some(wearer),
        ..Default::default()
    };
    assert_ranks_under(host, root, &mut app, wearer);
}

/// An effect planted in the world hangs from no model (`0x6f8c6b`), and a missile has none: each
/// ranks on its own.
#[test]
fn an_unattached_effect_ranks_on_its_own() {
    let (mut app, [unit, root, _]) = app();
    let host = EffectHost {
        parent: Some(unit),
        detached: true,
        ..Default::default()
    };
    assert_ranks_under(host, root, &mut app, root);
    let (mut app, [root, ..]) = self::app();
    assert_ranks_under(EffectHost::default(), root, &mut app, root);
}

/// The kit player hangs an effect on the unit it plays on, so it ranks in that unit's order; one
/// planted in the world (`0x6f8c59`) ranks on its own.
#[test]
fn a_kit_effect_ranks_under_the_unit_it_plays_on() {
    const PATH: &str = "Spells\\Shell.mdx";
    let (mut app, [unit, ..]) = app();
    app.init_resource::<SpellFx>();
    let part = |billboard| EntityPart {
        geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh {
            sort: Some(Default::default()),
            ..Default::default()
        }),
        skinned_mesh: None,
        ..crate::units::entities::display_mirror_tests::part(billboard)
    };
    app.world_mut().resource_mut::<SpellFx>().models.insert(
        PATH.to_string(),
        DisplayModel {
            parts: Some(vec![part(None), part(Some(0))]),
            ..crate::units::entities::empty_shell()
        },
    );
    app.add_systems(Update, attach_spell_fx);
    let instance = |tag| FxInstance {
        id: 0,
        spell_id: 1,
        persistent: true,
        class: FxClass::AuraState,
        stage: FxStage::State,
        tag,
        effect: 1,
        path: PATH.to_string(),
        scale: 1.0,
        attach: None,
        own_alpha: false,
        kit_id: 1,
        kit_anim: None,
        root: None,
        expires: None,
        decaying: false,
        precast: None,
    };
    app.world_mut().entity_mut(unit).insert((
        crate::units::entities::VisualAttached,
        Transform::default(),
        GlobalTransform::default(),
        FxAttached {
            instances: vec![instance(0x13), instance(benilla_formats::WORLD_EFFECT_TAG)],
        },
    ));
    app.update();
    let instances = &app.world().get::<FxAttached>(unit).unwrap().instances;
    let [hung, planted] = [0, 1].map(|i| instances[i].root.expect("it is up").to_bits());
    let world = app.world_mut();
    let sorts: Vec<M2BatchSort> = world.query::<&M2BatchSort>().iter(world).copied().collect();
    let groups = |model| -> Vec<u64> {
        let of_model = sorts.iter().filter(|s| s.model == model);
        of_model.map(|s| s.group).collect()
    };
    assert_eq!(groups(hung), [unit.to_bits(); 2]);
    assert_eq!(groups(planted), [planted; 2]);
}
