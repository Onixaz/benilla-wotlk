//! Item glows: the permanent glow an item display authors and the glow a weapon enchant carries,
//! `Spells\Enchantments` models hung on the item's own model, not the wearer's body.
//!
//! The chain is `ItemDisplayInfo` column 22, then `ItemVisuals`, then five `ItemVisualEffects`
//! models ([`benilla_formats::ItemVisualCatalog`]). The held-item attach passes the display's own
//! id; the helm, shoulder and quiver sites pass a literal 0, so on a body only hand items glow, and
//! the ammo lane passes its own. The reference hangs effect i on the item model's attachment id i.
//! An item model rests at bind pose, so each glow is a plain child of the item root: it goes with a
//! gear change and moves with a sheath swap.

use std::collections::HashMap;

use benilla_formats::{EnchantCatalog, ItemVisualCatalog, ITEM_VISUAL_SLOTS};
use bevy::prelude::*;

use benilla_assets::m2_url;
use benilla_assets::materials::WowModelMaterial;

use super::equipment::{ItemDisplays, ItemModelKind};
use super::spell_fx::{EffectHost, FxMaterials, FxTintAnims};
use super::{DisplayModel, ModelHandle};

/// The joined `ItemVisuals`/`ItemVisualEffects` catalog and a path-keyed [`DisplayModel`] per glow
/// model. Without it nothing glows; without [`crate::items::Enchants`] only enchant glows go quiet.
#[derive(Resource)]
pub(crate) struct ItemGlows {
    pub(super) visuals: ItemVisualCatalog,
    pub(super) models: HashMap<String, DisplayModel>,
}

impl ItemGlows {
    pub(super) fn new(visuals: ItemVisualCatalog) -> Self {
        ItemGlows {
            visuals,
            models: HashMap::new(),
        }
    }

    /// The glow models by attach slot; `None` when the id names no row (0, the shipped `-1`s).
    pub(super) fn effects(&self, visual: i32) -> Option<&[Option<String>; ITEM_VISUAL_SLOTS]> {
        self.visuals.effects(visual)
    }
}

#[cfg(test)]
impl ItemGlows {
    /// A catalog naming the ItemVisuals rows `ids`, each with one effect model, for tests outside
    /// this module.
    pub(crate) fn rows_for_tests(ids: &[u32]) -> Self {
        ItemGlows::new(ItemVisualCatalog::from_visuals(
            ids.iter()
                .map(|&id| {
                    (
                        id,
                        std::array::from_fn(|i| (i == 0).then(|| format!("Row{id}.mdx"))),
                    )
                })
                .collect(),
        ))
    }
}

/// The ItemVisuals id an item glows with, the reference's per-weapon-slot fork: the base display's
/// id when it names a row, which suppresses the enchant's, else the first enchant slot with a
/// nonzero visual, else 0.
pub(in crate::entities) fn effective_visual(
    glows: &ItemGlows,
    enchants: Option<&EnchantCatalog>,
    base: i32,
    item_enchants: impl IntoIterator<Item = u32>,
) -> i32 {
    enchant_visual(glows, enchants, base, item_enchants).unwrap_or(base)
}

/// The enchant visual an item's display lets through: `None` when the display's own id names an
/// ItemVisuals row (the bounds and row test at `0x7590a7`, `0x598024`-`0x59802c`), which
/// suppresses every enchant's, else the first enchant whose row carries a nonzero visual (`+0x3c`,
/// `0x7590e6`), in the order given, else 0. The dressing room's two reads are this one: the worn
/// item's (`0x759050`: the permanent enchant, then the temporary) and a try-on's link enchants
/// (`0x597fc0`); both pass 0 for the own row, so the held attach falls back to the display's own.
pub(crate) fn enchant_visual(
    glows: &ItemGlows,
    enchants: Option<&EnchantCatalog>,
    base: i32,
    item_enchants: impl IntoIterator<Item = u32>,
) -> Option<i32> {
    if glows.visuals.effects(base).is_some() {
        return None;
    }
    let Some(enchants) = enchants else {
        return Some(0);
    };
    Some(
        item_enchants
            .into_iter()
            .find_map(|enchant| enchants.visual(enchant))
            .unwrap_or(0),
    )
}

/// Create a visual's glow-model cache entries, so `super::update_display_models` builds them the
/// frame the equipment resolve asks.
pub(in crate::entities) fn ensure_glow_models(
    glows: &mut ItemGlows,
    visual: i32,
    asset_server: &AssetServer,
) {
    let Some(paths) = glows.visuals.effects(visual) else {
        return;
    };
    // Collected first: `effects` borrows the catalog, and the insert below borrows the cache.
    let wanted: Vec<String> = paths
        .iter()
        .flatten()
        .filter(|p| !glows.models.contains_key(*p))
        .cloned()
        .collect();
    for path in wanted {
        let handle = ModelHandle::M2(asset_server.load(m2_url(&path)));
        glows.models.insert(
            path,
            DisplayModel {
                handle,
                ..super::empty_shell()
            },
        );
    }
}

/// A held-item root that should carry a glow, written by `super::equipment`'s attach and consumed
/// once by [`attach_item_glows`].
#[derive(Component)]
pub(in crate::entities) struct ItemGlow {
    pub(in crate::entities) display: u32,
    pub(in crate::entities) kind: ItemModelKind,
    pub(in crate::entities) visual: i32,
    /// The item's seat on the body ([`super::BoneAttach`]), kept to place the portrait mirrors:
    /// the attach path that knew it is gone by the time the glow models load.
    pub(in crate::entities) bone: u16,
    pub(in crate::entities) offset: bevy::prelude::Vec3,
    /// The item's M2 attachment id on the body: a glow chains under its item, so a widget's attach
    /// reset takes both together.
    pub(in crate::entities) attach: u16,
}

/// The item's glow instances are spawned, or there were none. As children of the root they go
/// with a gear change and move, live particles and all, with a sheath swap.
#[derive(Component)]
pub(crate) struct ItemGlowAttached;

/// Spawn each pending item's glow instances, one per authored slot at that slot's attachment point
/// on the item model; all or nothing, so the set waits while any of its models loads. An item a
/// model frame's copy wears glows in the frame's scene: the copy duplicates the item with the glow
/// hung on it (`0x81f970` → `0x834810` at `0x81f9a4`), so the glow takes the frame's layer, and in a
/// still's scene steps no particle and holds its first frame ([`super::frame_scene::SceneOf`]).
/// The copy draws it itself, so it publishes no booth mirror.
#[allow(clippy::type_complexity)] // one query: the pending items and their two optional inputs
pub(super) fn attach_item_glows(
    mut commands: Commands,
    mut pending: Query<
        (
            Entity,
            &ItemGlow,
            Option<&benilla_world::model_fade::ParentModel>,
            Option<&mut benilla_world::rig_anim::RigPose>,
        ),
        Without<ItemGlowAttached>,
    >,
    // A model frame's copy as the wearer, and its frame's clock.
    frames: Query<(
        &super::frame_scene::FrameBody,
        Option<&super::frame_scene::FrameClock>,
    )>,
    glows: Option<Res<ItemGlows>>,
    items: Option<Res<ItemDisplays>>,
    time: Res<Time>,
    mut wow_materials: ResMut<Assets<WowModelMaterial>>,
    mut tint_reg: ResMut<FxTintAnims>,
    mut uv_reg: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
    mut anim_table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    ibps: Res<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    // The session's first spawned glow is logged once at info level.
    mut logged: Local<bool>,
) {
    let (Some(glows), Some(items)) = (glows, items) else {
        return;
    };
    let now = time.elapsed_secs();
    for (root, glow, wearer, mut pose) in &mut pending {
        let frame = wearer.and_then(|w| frames.get(w.0).ok());
        let scene = super::frame_scene::SceneOf::of(frame.map(|f| f.0), frame.and_then(|f| f.1));
        let world = scene.is_world();
        let still = frame.is_some_and(|f| f.1 == Some(&super::frame_scene::FrameClock::Still));
        let Some(paths) = glows.effects(glow.visual) else {
            commands.entity(root).insert(ItemGlowAttached); // nothing to hang
            continue;
        };
        let Some(item) = items.models.get(&(glow.display, glow.kind)) else {
            continue; // the item's display entry was evicted: retry
        };
        // Ready: every model has built its parts; an emitter-only model's empty list is `Some`.
        let ready = paths
            .iter()
            .flatten()
            .all(|p| glows.models.get(p).is_some_and(|dm| dm.parts.is_some()));
        if !ready {
            continue;
        }
        let mut spawned = 0usize;
        for (slot, path) in paths
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.as_ref().map(|p| (i, p)))
        {
            let Some(dm) = glows.models.get(path) else {
                continue;
            };
            // A model without this slot's attachment hangs nothing there, as in the reference: it
            // stores the attachment lookup's miss as `0xffff`, whose child every pass skips.
            // Common: Ironfoe's hammer authors only ids 2 to 4.
            let Some(at) =
                crate::portrait::attachment_point(&item.skeleton, &item.attachments, slot as u16)
            else {
                debug!(
                    "item glow: display {} has no attachment {slot} for {path}",
                    glow.display
                );
                continue;
            };
            // On a posed item the glow rides the attachment's live bone, turn and all
            // (`0x82e625`-`0x82e647`): most enchantable blades spin only these bones.
            let (seat_on, local) = item
                .attachments
                .iter()
                .find(|a| a.id == slot as u16)
                .and_then(|a| {
                    let anchor = pose.as_mut()?.anchor_for(&mut commands, root, a.bone)?;
                    Some((anchor, a.offset))
                })
                .unwrap_or((root, at));
            let instance = commands
                .spawn((Transform::from_translation(local), Visibility::default()))
                .id();
            commands.entity(seat_on).add_child(instance);
            // The portrait mirrors, at the item's seat plus this slot's point. The shared spell-fx
            // lane stamps none, as a spell's effect must never reach a portrait, so the glow's
            // come from here; 32 of the 35 shipped glow models are pure emitters.
            let seat = glow.offset + at;
            // The world arms the glow model's own rig (`arm_effect_rig`), so a booth poses it too.
            let booth_rig = super::equipment::booth_rider_rig(dm);
            for p in dm.parts.iter().flatten().filter(|_| world) {
                match &p.billboard {
                    Some(info) => {
                        commands.entity(instance).with_child((
                            Transform::default(),
                            Visibility::default(),
                            crate::portrait::PortraitBillboard {
                                mesh: p.mesh.clone(),
                                material: p.material.clone(),
                                bone: glow.bone,
                                seat: crate::portrait::PortraitSeat::Rider {
                                    origin: seat,
                                    pivot: info.pivot,
                                },
                                kind: info.kind,
                                attach: Some(glow.attach),
                                loops: p.booth_loops(),
                                sort: p.geometry.sort,
                                twins: crate::portrait::BoothTwins {
                                    blend: p.fade_blend.clone(),
                                    zfill: p.zfill.clone(),
                                },
                            },
                        ));
                    }
                    None => {
                        commands.entity(instance).with_child((
                            Transform::default(),
                            Visibility::default(),
                            crate::portrait::PortraitRider {
                                static_mesh: p.mesh.clone(),
                                material: p.material.clone(),
                                bone: glow.bone,
                                offset: seat,
                                attach: Some(glow.attach),
                                loops: p.booth_loops(),
                                sort: p.geometry.sort,
                                twins: crate::portrait::BoothTwins {
                                    blend: p.fade_blend.clone(),
                                    zfill: p.zfill.clone(),
                                },
                                pose: booth_rig.as_ref().zip(p.skinned_mesh.clone()).map(
                                    |(rig, skinned)| crate::portrait::PosedRider {
                                        skinned,
                                        rig: rig.clone(),
                                    },
                                ),
                            },
                        ));
                    }
                }
            }
            if world && !dm.emitters.is_empty() {
                commands
                    .entity(instance)
                    .insert(crate::portrait::PortraitEffects {
                        bone: glow.bone,
                        offset: seat,
                        attach: Some(glow.attach),
                        emitters: dm.emitters.clone(),
                    });
            }
            super::spell_fx::attach_effect_visuals_in(
                scene,
                &mut commands,
                instance,
                dm,
                now,
                false, // a weapon glow is never ground-anchored
                // Chained to the item root and through it to the wearer, so it fades in with the
                // body and dies with the weapon.
                EffectHost {
                    parent: Some(root),
                    top: wearer.map(|w| w.0),
                    slot: Some(slot as u16),
                    // A frame's scene casts no shadow.
                    shadowless: !world,
                    ..Default::default()
                },
                // Not armed by the kit player: no kit stage, the plain single-clip arm.
                None,
                &mut FxMaterials {
                    store: &mut wow_materials,
                    tint: &mut tint_reg,
                    uv: &mut uv_reg,
                    table: &mut anim_table,
                },
                &ibps,
                &mut palettes,
                None, // the glow models author one looping sequence
            );
            if still {
                super::frame_scene::hold_still(&mut commands, instance);
            }
            spawned += 1;
        }
        commands.entity(root).insert(ItemGlowAttached);
        // What spawned, not what the row authors: they differ where the model lacks a point.
        let authored = paths.iter().flatten().count();
        if !*logged && spawned > 0 {
            *logged = true;
            info!(
                "item glow: display {} visual {} → {spawned} of {authored} model(s) attached \
                 (the first this session)",
                glow.display, glow.visual,
            );
        }
        debug!(
            "item glow: display {} visual {} → {spawned} of {authored} model(s)",
            glow.display, glow.visual,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(visual_rows: &[u32], enchant_rows: &[(u32, i32)]) -> (ItemGlows, EnchantCatalog) {
        let visuals = visual_rows
            .iter()
            .map(|id| {
                (
                    *id,
                    std::array::from_fn(|i| {
                        (i == 3).then(|| format!("Spells\\Enchantments\\Row{id}.mdx"))
                    }),
                )
            })
            .collect();
        (
            ItemGlows::new(ItemVisualCatalog::from_visuals(visuals)),
            EnchantCatalog::from_rows(
                enchant_rows.iter().copied().collect(),
                HashMap::new(),
                Default::default(),
            ),
        )
    }

    #[test]
    fn base_visual_wins_over_enchant_and_suppresses_it() {
        let (glows, ench) = catalog(&[25, 61], &[(1, 61), (7, 25)]);
        let ench = Some(&ench);
        assert_eq!(effective_visual(&glows, ench, 25, [1]), 25);
        assert_eq!(effective_visual(&glows, ench, 0, [1]), 61);
        // An enchant without a visual is walked past, not the end of the scan.
        assert_eq!(effective_visual(&glows, ench, 0, [999, 7]), 25);
        assert_eq!(effective_visual(&glows, ench, 0, [999]), 0);
        // The shipped `-1` base is not a row: it neither glows nor suppresses the enchant.
        assert_eq!(effective_visual(&glows, ench, -1, [1]), 61);
        assert_eq!(effective_visual(&glows, ench, -1, []), 0);
    }

    #[test]
    fn without_the_enchant_catalog_only_the_base_leg_answers() {
        let (glows, _) = catalog(&[25, 61], &[(1, 61)]);
        assert_eq!(effective_visual(&glows, None, 25, [1]), 25);
        assert_eq!(effective_visual(&glows, None, 0, [1]), 0);
    }

    /// An item, posed or at rest, whose attachment 3 sits 0.1 yd off a bone 0.5 yd up, wearing the
    /// glow `glow_model` there, after the attach. Returns its wearer and its root.
    fn glowing_item(posed: bool, glow_model: DisplayModel) -> (App, Entity, Entity) {
        glowing_item_on(posed, glow_model, None)
    }

    /// [`glowing_item`] worn by a model frame's copy on layer 9 running on `clock`, or by a world
    /// unit for `None`.
    fn glowing_item_on(
        posed: bool,
        glow_model: DisplayModel,
        clock: Option<super::super::frame_scene::FrameClock>,
    ) -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<WowModelMaterial>()
            .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .init_resource::<FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .add_systems(Update, attach_item_glows);
        let (mut glows, _) = catalog(&[25], &[]);
        glows
            .models
            .insert("Spells\\Enchantments\\Row25.mdx".into(), glow_model);
        app.insert_resource(glows);
        let mut items = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        items.models.insert(
            (7, ItemModelKind::Weapon),
            DisplayModel {
                attachments: vec![benilla_assets::ModelAttachment {
                    id: 3,
                    bone: 0,
                    offset: Vec3::X * 0.1,
                }],
                skeleton: benilla_assets::ModelSkeleton {
                    joints: vec![benilla_assets::ModelJoint {
                        parent: -1,
                        local_translation: Vec3::Y * 0.5,
                        billboard: None,
                        parent_arm: None,
                    }],
                    ..Default::default()
                },
                ..super::super::empty_display()
            },
        );
        app.insert_resource(items);
        let wearer = app.world_mut().spawn_empty().id();
        if let Some(clock) = clock {
            app.world_mut().entity_mut(wearer).insert((
                super::super::frame_scene::FrameBody {
                    net: crate::net::NetEntity {
                        kind: benilla_protocol::EntityKind::Player,
                        display_id: Some(49),
                        scale: 1.0,
                    },
                    layer: bevy::camera::visibility::RenderLayers::layer(9),
                    source: None,
                },
                clock,
            ));
        }
        let root = app.world_mut().spawn((
            Transform::default(),
            Visibility::default(),
            benilla_world::model_fade::ParentModel(wearer),
            ItemGlow {
                display: 7,
                kind: ItemModelKind::Weapon,
                visual: 25,
                bone: 0,
                offset: Vec3::ZERO,
                attach: 1,
            },
        ));
        let root = root.id();
        if posed {
            let pose = benilla_world::testing::test_rig_pose(root, &[Vec3::Y * 0.5]);
            app.world_mut().entity_mut(root).insert(pose);
        }
        app.update();
        (app, wearer, root)
    }

    /// A glow of one plain batch.
    fn one_batch() -> DisplayModel {
        let mut part = crate::entities::display_mirror_tests::part(None);
        part.geometry = std::sync::Arc::new(benilla_formats::RenderSubmesh {
            sort: Some(Default::default()),
            ..Default::default()
        });
        DisplayModel {
            parts: Some(vec![part]),
            ..super::super::empty_shell()
        }
    }

    /// The glow hangs on its attachment's bone, whose live matrix it takes (`0x82e625`-`0x82e647`):
    /// on a posed item under that bone's anchor, on a resting one under the root at the bind point.
    #[test]
    fn a_glow_rides_its_attachments_bone_on_a_posed_item() {
        for posed in [false, true] {
            let (app, _, root) = glowing_item(posed, one_batch());
            let world = app.world();
            let (on, at) = match world.get::<benilla_world::rig_anim::RigPose>(root) {
                Some(pose) => (pose.anchors[0].1, Vec3::X * 0.1),
                None => (root, Vec3::new(0.1, 0.5, 0.0)),
            };
            assert_eq!(on == root, !posed);
            let glow = world.get::<Children>(on).and_then(|c| {
                c.iter().find(|&e| {
                    e != on
                        && world
                            .get::<Transform>(e)
                            .is_some_and(|t| t.translation == at)
                })
            });
            assert!(glow.is_some(), "the glow's instance, posed {posed}");
        }
    }

    /// A glow ranks in the transparent order of the item's wearer, two links up (`0x82e371`).
    #[test]
    fn a_glow_ranks_under_the_wearer() {
        let (mut app, wearer, _) = glowing_item(false, one_batch());
        let world = app.world_mut();
        let sort = world
            .query::<&benilla_world::model_render::M2BatchSort>()
            .single(world)
            .expect("the glow's one batch");
        assert_eq!(sort.group, wearer.to_bits());
    }

    /// A glow model whose own bones move rides a model frame posed, as the world arms its rig:
    /// its booth mirrors carry the skinned twins on the model's one rig, as 12340's attachment
    /// pass animates the glow under its item like any child (`0x82e550`). A resting glow rides
    /// at its bind pose.
    #[test]
    fn a_glow_whose_bones_move_rides_a_booth_posed() {
        for moves in [true, false] {
            let (mut app, ..) = glowing_item(
                false,
                crate::entities::display_mirror_tests::model_whose_idle(moves),
            );
            let world = app.world_mut();
            let poses: Vec<Option<crate::portrait::PosedRider>> = world
                .query::<&crate::portrait::PortraitRider>()
                .iter(world)
                .map(|r| r.pose.clone())
                .collect();
            assert_eq!(poses.len(), 2, "both glow parts mirror into the booths");
            if moves {
                let (Some(a), Some(b)) = (&poses[0], &poses[1]) else {
                    panic!("a glow whose idle moves a bone rides posed");
                };
                assert!(
                    std::sync::Arc::ptr_eq(&a.rig, &b.rig),
                    "…its parts on its one rig"
                );
            } else {
                assert!(
                    poses.iter().all(Option::is_none),
                    "a resting glow rides at its bind pose"
                );
            }
        }
    }

    /// A model frame's copy wears its item's glow in the frame's scene: 12340's copy duplicates
    /// each attached model with its own children (`0x81f970` → `0x834810` at `0x81f9a4`, the child
    /// walk `0x834860`-`0x8348b8`), so the glow hung on the item comes with the item. Its batch takes
    /// the frame's layer and scene mark and casts no shadow; the copy draws it, so no booth mirror is
    /// published. A pane's glow emits and trails; a still's steps its particles by zero
    /// (`0x828ccc`-`0x828cfe`) and spawns neither, and holds its first frame. A world unit's glow
    /// keeps the world's scene and its booth mirrors.
    #[test]
    fn a_frames_copy_wears_its_items_glow_in_its_frames_scene() {
        use super::super::frame_scene::FrameClock;
        use benilla_world::scene_list::FrameSceneMember;
        use bevy::camera::visibility::RenderLayers;
        let emitting = || {
            let (emitter, ribbon) = super::super::spell_fx::plain_effects();
            DisplayModel {
                emitters: vec![emitter],
                ribbons: vec![ribbon],
                ..one_batch()
            }
        };
        for clock in [None, Some(FrameClock::Live), Some(FrameClock::Still)] {
            let (mut app, ..) = glowing_item_on(false, emitting(), clock);
            let world = app.world_mut();
            let batches: Vec<_> = world
                .query_filtered::<(
                    Option<&RenderLayers>,
                    Has<FrameSceneMember>,
                    Has<bevy::light::NotShadowCaster>,
                ), With<benilla_world::model_render::ModelPart>>()
                .iter(world)
                .map(|(l, m, s)| (l.cloned(), m, s))
                .collect();
            let mirrors = world
                .query_filtered::<(), Or<(
                    With<crate::portrait::PortraitRider>,
                    With<crate::portrait::PortraitEffects>,
                )>>()
                .iter(world)
                .count();
            let clouds: Vec<_> = world
                .query_filtered::<Option<&RenderLayers>, With<benilla_world::particles::ParticleEmitter>>()
                .iter(world)
                .map(|l| l.cloned())
                .collect();
            let trails: Vec<_> = world
                .query_filtered::<Option<&RenderLayers>, With<benilla_world::ribbons::RibbonTrail>>(
                )
                .iter(world)
                .map(|l| l.cloned())
                .collect();
            let frame = Some(RenderLayers::layer(9));
            match clock {
                None => {
                    assert_eq!(batches, [(None, false, false)], "the world's glow");
                    assert_eq!(mirrors, 2, "its rider and effects mirrors");
                    assert_eq!((clouds, trails), (vec![None], vec![None]));
                }
                Some(FrameClock::Live) => {
                    assert_eq!(batches, [(frame.clone(), true, true)], "the pane's glow");
                    assert_eq!(mirrors, 0, "the copy draws its own glow");
                    assert_eq!((clouds, trails), (vec![frame.clone()], vec![frame]));
                }
                Some(FrameClock::Still) => {
                    assert_eq!(batches, [(frame, true, true)], "the still's glow");
                    assert_eq!(mirrors, 0, "the copy draws its own glow");
                    assert_eq!(
                        (clouds.len(), trails.len()),
                        (0, 0),
                        "no particle, no trail"
                    );
                }
            }
        }
    }

    /// A still's glow holds its first frame: the round portrait never advances its scene (no
    /// `0x81c9c0` in `0x619690`-`0x619d50`), and the glow's copy takes the scene's time when it is
    /// made (`0x834828`), so its sequence and its global sequences stay at zero. A pane's glow runs
    /// on its frame's clock. The glow here has a looping Stand and a global-sequence bone.
    #[test]
    fn a_stills_glow_holds_its_first_frame_and_a_panes_runs() {
        use super::super::frame_scene::FrameClock;
        use benilla_world::rig_anim::{AnimPlayer, GlobalSeqDrive, RigPose};
        const AT_ZERO: Vec3 = Vec3::splat(0.5);
        let animated = || {
            let mut dm = crate::entities::display_mirror_tests::model_whose_idle(true);
            if let Some(a) = dm.animations.as_mut() {
                a.global_bones = vec![benilla_assets::GlobalBone {
                    bone: 0,
                    translation: None,
                    rotation: None,
                    scale: Some(benilla_assets::GlobalSeqChannel {
                        period: 100.0,
                        keys: vec![(0.0, AT_ZERO), (100.0, Vec3::splat(2.0))],
                    }),
                }];
            }
            dm
        };
        for clock in [FrameClock::Live, FrameClock::Still] {
            let (mut app, ..) = glowing_item_on(false, animated(), Some(clock));
            let world = app.world_mut();
            let glows: Vec<(bool, bool, bool)> = world
                .query::<(&AnimPlayer, &RigPose, Has<GlobalSeqDrive>)>()
                .iter(world)
                .map(|(p, pose, drive)| {
                    let stand = p.root().expect("the glow's Stand is armed").current;
                    (
                        stand.rate == 0.0 && stand.sample_time_ms(5000) == 0,
                        pose.locals[0].scale == AT_ZERO,
                        drive,
                    )
                })
                .collect();
            let want = match clock {
                FrameClock::Live => (false, false, true),
                FrameClock::Still => (true, true, false),
            };
            assert_eq!(
                glows,
                [want],
                "{clock:?}: (held at its start, its global bone at zero, global sequences driven)"
            );
        }
    }
}
