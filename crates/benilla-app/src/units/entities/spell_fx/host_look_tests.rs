//! An effect model with its own look says so on its root.

use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

use benilla_world::model_fade::OwnLook;

const STEADY: Handle<WowModelMaterial> =
    bevy::asset::uuid_handle!("c0000000-0000-4000-8000-0000000000d1");
const BLEND: Handle<WowModelMaterial> =
    bevy::asset::uuid_handle!("b0000000-0000-4000-8000-0000000000d2");

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<WowModelMaterial>();
    app.init_asset::<SkinnedMeshInverseBindposes>();
    app.init_resource::<FxTintAnims>();
    app.init_resource::<benilla_world::doodad_anim::UvAnimMaterials>();
    app.init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
    app.init_resource::<benilla_world::rig_palette::RigPalettes>();
    app
}

/// A solid effect model: one plain batch and one card.
fn model(own_look: bool) -> DisplayModel {
    let part = |billboard| {
        let mut part = crate::units::entities::display_mirror_tests::part(billboard);
        part.skinned_mesh = None;
        part.material = STEADY;
        part.fade_blend = Some(BLEND);
        part
    };
    let mut dm = crate::units::entities::display::empty_shell();
    dm.parts = Some(vec![part(None), part(Some(0))]);
    dm.own_look = own_look;
    dm
}

/// Hangs `dm` on `root`; returns its plain batch and its card.
fn attach(app: &mut App, root: Entity, dm: DisplayModel, host: EffectHost) -> [Entity; 2] {
    let before: Vec<Entity> = batches(app);
    app.world_mut()
        .run_system_once(
            move |mut commands: Commands,
                  mut mats: ResMut<Assets<WowModelMaterial>>,
                  mut tint: ResMut<FxTintAnims>,
                  mut uv: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
                  mut table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
                  ibps: Res<Assets<SkinnedMeshInverseBindposes>>,
                  mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>| {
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
    let mut new = batches(app);
    new.retain(|e| !before.contains(e));
    new.sort_by_key(|&e| app.world().get::<ChildOf>(e).is_none());
    new.try_into().expect("a batch and a card")
}

fn batches(app: &mut App) -> Vec<Entity> {
    app.world_mut()
        .query_filtered::<Entity, With<ModelPart>>()
        .iter(app.world())
        .collect()
}

/// An effect model with global flag `0x4` is marked, so that its unit's highlight doesn't reach it
/// (`0x82e1d0`).
#[test]
fn a_flagged_effect_is_marked_with_its_own_look() {
    let mut app = app();
    for own_look in [false, true] {
        let root = app.world_mut().spawn_empty().id();
        attach(&mut app, root, model(own_look), EffectHost::default());
        assert_eq!(app.world().get::<OwnLook>(root).is_some(), own_look);
    }
}
