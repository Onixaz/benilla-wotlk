//! The visuals of streamed entities ([`crate::net::NetEntity`]), attached once the model loads: a
//! unit's display resolves to its M2 through the creature chain, a player's body included, a
//! GameObject's to its model, and anything else draws as a cube.

use std::collections::HashMap;

use benilla_assets::materials::WowModelMaterial;
use benilla_assets::{M2Model, WmoModel};
use benilla_formats::{
    load_creature_catalog, load_gameobject_catalog, load_item_display_catalog, CharCreateCatalog,
    CharSections, CharacterGeosets, CreatureCatalog, GameObjectCatalog,
};
use benilla_protocol::EntityKind;
use bevy::prelude::*;

use crate::net::NetEntity;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_world::scene_list::MapLinkOrder;
use benilla_world::schedule::WorldStage;

/// The per-display model cache: a display id's [`DisplayModel`] and its spawn parts.
pub(crate) mod display;
use display::{
    build_parts, empty_display, empty_shell, new_creature_display, new_gameobject_display,
    DisplayModel, EntityPart, ModelHandle,
};

/// Attaching a visual to each net entity: skeleton, animation, character geosets and skin, fade.
mod attach;
// A model frame's units, dressed by `attach` as world units are.
pub(crate) mod frame_scene;
#[cfg(test)]
pub(crate) use attach::appear_ramps;
use attach::{build_dressup_preview, build_glue_pet, build_glue_preview};

/// A static M2 model's loader-idle sequence bounds sphere in Bevy model space, stamped on entities
/// that carry no `ModelAnimations` (or no clips), so the mouse trace's sphere test (`0x81cff0`)
/// still checks their sequence 0 radius.
#[derive(Component, Clone, Copy, Debug)]
#[component(storage = "SparseSet")]
pub(crate) struct IdleSeqBounds {
    pub(crate) center: Vec3,
    pub(crate) radius: f32,
}

/// Composited body skins by look, built off the main thread.
mod skin_composite;
use skin_composite::{
    follow_component_level, land_skin_composites, SkinComposites, SkinKey, SkinSections,
};

/// The dynamic point lights an entity's own model carries, such as a held torch.
mod carried_light;
use carried_light::spawn_carried_lights;

/// Equipment from the descriptor and `ItemDisplayInfo`: armour, held items, helm and shoulders.
mod equipment;
use equipment::{
    attach_held_items, resolve_corpse_equipment, resolve_equipment, warn_unsettled_equipment,
};

/// GameObject art kits, hung on the object's own attachment points.
mod art_kit;
pub(crate) use art_kit::AppliedArtKit;
/// Item and enchant glows, hung on the item's own attachment points.
mod item_glow;
pub(crate) use item_glow::ItemGlowAttached;
use item_glow::{attach_item_glows, ItemGlows};

mod mirror_image;
/// Mounts: a second creature visual the rider's model is re-parented onto, never rebuilt.
pub(crate) mod mount;
use mount::reseat_mounts;
pub(crate) use mount::{local_dismount, queue_drop_own_mount, MountDropped};

/// The corpse object, drawn as the dressed body or, once it turns to bones, a skeleton prop.
pub(crate) mod corpse;

/// Destructible buildings: the damage-state model and its doodad sets.
pub(crate) mod destructible;
mod live_display;
pub(crate) use live_display::{rebuild_visual, DisplaySwapped};
use live_display::{refresh_live_display, tick_scale_ease};

/// Terrain conform: a model flagged `GlobalModelFlags & 3 ∈ {1,3}` tilts to the ground.
mod conform;

/// A unit's model scale, the DBC factor of its true scale.
pub(crate) mod model_scale;
use model_scale::stamp_model_scales;

/// The per-unit collision height, the `h` the swim, wade, splash and foam depths are fractions of.
mod collision_height;
use collision_height::stamp_collision_heights;
pub(crate) use collision_height::{CollisionHeight, CollisionRadius};

/// Spell missiles: the projectile a cast with a `Spell.dbc` Speed above 0 flies at each target.
mod missile;
pub(crate) use missile::{
    aim_launch_pos, AttachPosQuery, MissileMiss, MissileSound, PendingMissiles,
};
use missile::{
    attach_missile_models, latch_release_keys, mark_forced_missiles, move_missiles,
    release_missiles, run_missile_motion, spawn_missiles, MissileMotion, MotionScripts,
};
pub(crate) use missile::{deck_local, deck_place, DeckPoint, ListedUnit, MissileShape, TargetList};

/// A WMO-display GameObject's doodad props (a ship's sails), parented under it to ride a transport.
mod wmo_props;
pub(crate) use wmo_props::WmoDoodadProp;
use wmo_props::{resolve_wmo_gameobject_props, spawn_wmo_gameobject_props};
pub(crate) mod spell_fx;
use spell_fx::{attach_spell_fx, resolve_spell_fx};

/// The object a ground-targeted spell would place, drawn at the cursor.
mod placement_preview;
pub(crate) use placement_preview::PlacementPreview;

/// Dest-anchored spell effects: a DynamicObject's area visual and a cast's burst at its point.
pub(crate) mod dest_fx;
pub(crate) mod effect_size;
use dest_fx::{
    arm_ground_effects, attach_ground_fx_models, record_spells_in_transit, spawn_ground_bursts,
    tick_shard_emitters, SpellsInTransit,
};

/// Spell chain beams, such as Chain Lightning's arcs.
mod chain_beam;
pub(crate) use chain_beam::ChainHops;
use chain_beam::{simulate_chain_beams, spawn_chain_beams, ChainHopLists, ChainLocations};
// `equip_slot` is the one InventoryType → slot table; the dressing room places items by it.
pub(crate) use attach::{equip_slot, BodyPartsDesc};
pub(crate) use equipment::{BoneAttach, Equipment, LocalWornDisplay};
pub(crate) use equipment::{ItemDisplays, FALLBACK_ITEM_ICON};
// For the `WOW_DRESS_CENSUS` instrument: what a body wears against what it resolved.
pub(crate) use equipment::{attach_id, DressKey, HeldAttached, ATTACH_SLOT_NAMES};
pub(crate) use equipment::{hide_nocked_ammo, show_nocked_ammo, ItemIdleRoll};
// Only the tests that build a `DressKey` name this type; the ranged weapon's tests run the roll
// beside its key handler.
#[cfg(test)]
pub(crate) use equipment::{roll_item_idle, ItemModelKind};

/// The overhead attachment (`PlayerName`, id 18), where the name, combat text and quest marker sit.
pub(crate) const ATTACH_OVERHEAD: u16 = 18;

/// The mounted overhead attachment (`PlayerNameMounted`, id 29), on the rider's own model,
/// preferred while a mount model is attached.
pub(crate) const ATTACH_OVERHEAD_MOUNTED: u16 = 29;

/// The overhead slot for a unit now, the marker attach's pick on the body model: 29 when a mount
/// model exists (`unit+0x98c`) and the body authors it, else 18, else `None` (never parented). The
/// mount handler re-picks on every mount and dismount, so a consumer parented at the slot must
/// re-parent.
pub(crate) fn overhead_slot(attach: &BoneAttach, mounted: bool) -> Option<u16> {
    if mounted && attach.points.contains_key(&ATTACH_OVERHEAD_MOUNTED) {
        Some(ATTACH_OVERHEAD_MOUNTED)
    } else if attach.points.contains_key(&ATTACH_OVERHEAD) {
        Some(ATTACH_OVERHEAD)
    } else {
        None
    }
}

/// The fallback multiplier (1.25): a unit whose model has no PlayerName attachment anchors overhead
/// content at `feet + scale × bbox_z × 1.25`.
const OVERHEAD_FALLBACK_FACTOR: f32 = 1.25;

/// The model's bbox z-extent (model-local, pre-scale) for [`overhead_anchor`]'s fallback; `0.0`
/// until the model loads, which anchors at the feet as the client does with no model.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct OverheadFallback(pub(crate) f32);

/// The client's per-attachment z-bias table (`0xadb630`, ids `0..=49`, `0x746c8d`): how far above
/// the unit's position its sounds and its chat bubble take a point when its model lacks the
/// attachment asked for.
const ATTACH_Z_BIAS: [f32; 50] = [
    1.0, 1.0, 1.0, 1.5, 1.5, 1.8, 1.8, 0.5, 0.5, 1.0, 1.0, 2.0, 1.5, 1.0, 1.0, 1.0, 1.0, 2.0, 2.5,
    0.0, 2.0, 1.5, 1.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 3.0, 1.5, 1.5, 1.0, 1.0, 1.5, 1.0, 1.0, 2.5,
    1.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// A unit attachment's place (`0x746bd0`), which its sounds play at and its chat bubble takes its
/// height from: the attachment's live world point when the model carries it, else the unit's
/// position raised by [`ATTACH_Z_BIAS`]. The emote voice `$CSD` asks for 17 and a
/// whiffed swing's `$CSS` for 1, never the fired event's own point.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct AttachPoints<'w, 's> {
    anchors: Query<'w, 's, &'static BoneAttach>,
    poses: Query<'w, 's, &'static benilla_world::rig_anim::RigPose>,
    globals: Query<'w, 's, &'static GlobalTransform>,
}

impl AttachPoints<'_, '_> {
    /// The unit model's own place (`0x7446c0`), the root its rig hangs from: a seat's, for one drawn
    /// on a seat.
    pub(crate) fn root(&self, entity: Entity) -> Option<Vec3> {
        let pose = self.poses.get(entity).ok()?;
        Some(self.globals.get(pose.joints_root).ok()?.translation())
    }

    /// The world point; `fallback` is the unit's position.
    pub(crate) fn point(&self, entity: Entity, attach: u16, fallback: Vec3) -> Vec3 {
        self.anchors
            .get(entity)
            .ok()
            .and_then(|a| {
                let &(bone, offset) = a.points.get(&attach)?;
                let pose = self.poses.get(entity).ok()?;
                pose.posed_point(self.globals.get(pose.joints_root).ok()?, bone, offset)
            })
            .unwrap_or_else(|| {
                fallback + Vec3::Y * ATTACH_Z_BIAS.get(attach as usize).copied().unwrap_or(0.0)
            })
    }
}

/// The unit's overhead anchor in world space (`0x71fef0`): the posed PlayerName attachment (29
/// while a mount model is attached, else 18), else `feet + scale × bbox_z × 1.25`.
///
/// When the rig root is the unit itself its frame comes from `tf`, which is exact because a
/// streamed unit is a world-root entity. A root elsewhere (a conform node, a mounted rider's seat)
/// keeps its last offset from the unit, re-seated on `tf`.
pub(crate) fn overhead_anchor<F: bevy::ecs::query::QueryFilter>(
    entity: Entity,
    tf: &Transform,
    anchors: &Query<&BoneAttach>,
    poses: &Query<&benilla_world::rig_anim::RigPose>,
    fallbacks: &Query<&OverheadFallback>,
    globals: &Query<&GlobalTransform, F>,
    mounts: &Query<(), With<mount::MountChild>>,
) -> Vec3 {
    anchors
        .get(entity)
        .ok()
        .and_then(|a| {
            let &(bone, offset) = a.points.get(&overhead_slot(a, mounts.contains(entity))?)?;
            let pose = poses.get(entity).ok()?;
            let root_global = globals.get(pose.joints_root).ok();
            let root = if pose.joints_root == entity {
                GlobalTransform::from(*tf)
            } else if let (Some(root), Ok(unit)) = (root_global, globals.get(entity)) {
                let offset = unit.affine().inverse() * root.affine();
                GlobalTransform::from(tf.compute_affine() * offset)
            } else {
                *root_global?
            };
            pose.posed_point(&root, bone, offset)
        })
        .unwrap_or_else(|| {
            let bbox_z = fallbacks.get(entity).map_or(0.0, |f| f.0);
            tf.translation + Vec3::Y * (tf.scale.y * bbox_z * OVERHEAD_FALLBACK_FACTOR)
        })
}

/// Marks the cube spawned for an entity whose display named no loadable model, so
/// `WOW_UNIT_VISUALS` can count the cubes and their displays.
#[derive(Component)]
pub(crate) struct FallbackCube;

/// The fallback cube mesh and per-kind materials. There is no GameObject cube: a model-less
/// GameObject is an invisible effect or trigger in the reference.
#[derive(Resource)]
pub(crate) struct CubeAssets {
    mesh: Handle<Mesh>,
    /// The slimmer block for a player whose body model is unavailable.
    player_mesh: Handle<Mesh>,
    player_mat: Handle<StandardMaterial>,
    npc_mat: Handle<StandardMaterial>,
}

impl CubeAssets {
    /// The cube mesh and materials, for [`crate::pipe_warm`] to compile behind the loading cover.
    pub(crate) fn warm_parts(&self) -> (Handle<Mesh>, [Handle<StandardMaterial>; 2]) {
        (
            self.mesh.clone(),
            [self.player_mat.clone(), self.npc_mat.clone()],
        )
    }
}

/// The creature display catalog and per-display [`DisplayModel`] cache; absent, NPCs are cubes.
#[derive(Resource)]
pub(crate) struct Creatures {
    catalog: CreatureCatalog,
    models: HashMap<u32, DisplayModel>,
}

impl Creatures {
    /// A display's missile hit sphere inputs (`0x6fbff0`).
    pub(crate) fn missile_collision(
        &self,
        display_id: u32,
    ) -> Option<benilla_formats::MissileCollision> {
        self.catalog.missile_collision(display_id)
    }

    /// Displays with a loaded model of the given header box.
    #[cfg(test)]
    pub(crate) fn sized_for_tests(
        catalog: CreatureCatalog,
        boxes: impl IntoIterator<Item = (u32, [Vec3; 2])>,
    ) -> Self {
        let models = boxes
            .into_iter()
            .map(|(id, bbox_local)| {
                let model = DisplayModel {
                    bbox_local,
                    ..display::empty_display()
                };
                (id, model)
            })
            .collect();
        Self { catalog, models }
    }

    /// A display's model header box, `[min, max]` in Bevy model space, once its model has loaded
    /// and its parts are built; `None` before.
    pub(crate) fn loaded_box(&self, display_id: u32) -> Option<[Vec3; 2]> {
        self.models
            .get(&display_id)
            .filter(|dm| dm.parts.is_some())
            .map(|dm| dm.bbox_local)
    }

    /// Whether a display id has a model row behind it (`CreatureDisplayInfo` →
    /// `CreatureModelData`), the chain the reference walks after the race row's id.
    pub(crate) fn resolves_model(&self, display_id: u32) -> bool {
        self.catalog.model(display_id).is_some()
    }

    /// A catalog with no cached models, for tests that only ask whether a display resolves.
    #[cfg(test)]
    pub(crate) fn from_catalog(catalog: CreatureCatalog) -> Self {
        Creatures {
            catalog,
            models: HashMap::new(),
        }
    }

    /// A display's foley material (`Material.dbc` id), the creature half of the footfall rustle.
    pub(crate) fn foley_material(&self, display_id: u32) -> Option<u32> {
        self.catalog.foley_material(display_id)
    }

    /// A display's override race and sex (`CreatureDisplayInfoExtra`), `None` without one.
    pub(crate) fn display_race_sex(&self, display_id: u32) -> Option<(u8, u8)> {
        self.catalog.display_race_sex(display_id)
    }

    /// A display's collision height in raw model units; [`CollisionHeight`] is the world value.
    pub(crate) fn collision_height(&self, display_id: u32) -> Option<f32> {
        self.catalog.collision_height(display_id)
    }

    /// A display's collision width in raw model units; [`CollisionRadius`] is the world value.
    pub(crate) fn collision_width(&self, display_id: u32) -> Option<f32> {
        self.catalog.collision_width(display_id)
    }

    /// A display's stand height in raw model units, before the unit's true scale (`0x717ad0`).
    pub(crate) fn stand_height(&self, display_id: u32) -> Option<f32> {
        self.catalog.stand_height(display_id)
    }

    /// A unit's box from its display's and its mount's model rows, `[min, max]` before scale, in
    /// WoW model axes (`0x71ed80`).
    pub(crate) fn unit_box(&self, display: Option<u32>, mount: Option<u32>) -> [[f32; 3]; 2] {
        self.catalog.unit_box(display, mount)
    }

    /// A display's footprint-decal parameters (yards, pre-scale); `None` leaves no prints.
    pub(crate) fn footprint(&self, display_id: u32) -> Option<benilla_formats::FootprintParams> {
        self.catalog.footprint(display_id)
    }

    /// Whether a unit of this display leaves footprints at all.
    pub(crate) fn may_leave_footprints(&self, display_id: u32) -> bool {
        self.catalog.may_leave_footprints(display_id)
    }

    /// Whether a unit of this display's steps spray and splash at all.
    pub(crate) fn may_spray(&self, display_id: u32) -> bool {
        self.catalog.may_spray(display_id)
    }

    /// Whether a mount of this display jumps standing still.
    pub(crate) fn mount_jumps_when_still(&self, display_id: u32) -> bool {
        self.catalog.mount_jumps_when_still(display_id)
    }

    /// Whether the model wears `$BTH` breath puffs, which `CreatureModelData.Flags & 0x2` stops.
    pub(crate) fn breathes(&self, display_id: u32) -> bool {
        self.catalog.breathes(display_id)
    }

    /// Whether the model plays every anim on the whole body, `CreatureModelData.Flags & 0x8`.
    pub(crate) fn plays_whole_body(&self, display_id: u32) -> bool {
        self.catalog.plays_whole_body(display_id)
    }

    /// Whether the model drops effects at the hand attachments, `CreatureModelData.Flags & 0x10`.
    pub(crate) fn hides_hand_effects(&self, display_id: u32) -> bool {
        self.catalog.hides_hand_effects(display_id)
    }

    /// A display's `CreatureModelAlpha / 255`, the aura layer's `baseAlpha`.
    pub(crate) fn display_base_alpha(&self, display_id: u32) -> Option<f32> {
        self.catalog.display_base_alpha(display_id)
    }

    /// A display's footstep camera shake (`FootstepShakeSize`); `None` for 405 of 430 models.
    pub(crate) fn footstep_shake(&self, display_id: u32) -> Option<u32> {
        self.catalog.footstep_shake(display_id)
    }

    /// A display's death-thud camera shake (`DeathThudShakeSize`), fired on `$DTH`.
    pub(crate) fn death_thud_shake(&self, display_id: u32) -> Option<u32> {
        self.catalog.death_thud_shake(display_id)
    }

    /// A display's audible size class (0 Small to 4 Colossal), which picks the body-fall sample.
    pub(crate) fn size_class(&self, display_id: u32) -> Option<u32> {
        self.catalog.size_class(display_id)
    }

    /// A display's `modelScale × creatureModelScale`, the select screen pet's product; a world
    /// unit's is [`model_scale::ModelScale`].
    pub(crate) fn model_scale(&self, display_id: u32) -> Option<f32> {
        self.catalog.model_scale(display_id)
    }

    /// `CreatureDisplayInfo.BloodLevel` and `CreatureModelData.BloodID`, the reference's blood
    /// tiers 1 and 2; [`benilla_formats::BloodCatalog::level_key`] adds tier 3.
    pub(crate) fn blood_candidates(&self, display_id: u32) -> Option<(i32, i32)> {
        self.catalog
            .model(display_id)
            .map(|m| (m.blood_display, m.blood_model))
    }

    /// A built display's booth framing (model-local, pre-scale): its authored cameras, `cameraLookup`
    /// 0 for the round portrait and 1 for a `<PlayerModel>` pane, with each path's fallback for a
    /// model that has none.
    pub(crate) fn display_anchors(
        &self,
        display_id: u32,
    ) -> Option<crate::portrait::PortraitAnchors> {
        let dm = self.models.get(&display_id)?;
        dm.parts.as_ref()?; // not yet built
        Some(crate::portrait::PortraitAnchors {
            camera: dm.portrait_camera,
            camera_rejected: dm.portrait_camera_rejected,
            pane_camera: dm.pane_camera,
            bbox_center: dm.bake_center_local,
            stand_sphere: dm.idle_seq_bounds.unwrap_or_default(),
        })
    }

    /// A built display's `(PortraitPart, PortraitBillboard)` lists, straight from the cache, for a
    /// creature with no world entity ([`crate::portrait::PortraitStandIn`]): every batch, the
    /// camera-facing ones as cards, since only the character compositor selects geosets.
    pub(crate) fn display_mirror(
        &self,
        display_id: u32,
    ) -> Option<(
        Vec<crate::portrait::PortraitPart>,
        Vec<crate::portrait::PortraitBillboard>,
    )> {
        let parts = self.models.get(&display_id)?.parts.as_deref()?;
        let mut meshes = Vec::new();
        let mut cards = Vec::new();
        for part in parts {
            match &part.billboard {
                Some(info) => cards.push(crate::portrait::PortraitBillboard {
                    mesh: part.mesh.clone(),
                    material: part.material.clone(),
                    bone: info.bone,
                    seat: crate::portrait::PortraitSeat::Body,
                    kind: info.kind,
                    attach: None,
                    loops: part.booth_loops(),
                    sort: part.geometry.sort,
                    twins: crate::portrait::BoothTwins {
                        blend: part.fade_blend.clone(),
                        zfill: part.zfill.clone(),
                    },
                }),
                None => meshes.push(crate::portrait::PortraitPart {
                    static_mesh: part.mesh.clone(),
                    skinned_mesh: part.skinned_mesh.clone(),
                    material: part.material.clone(),
                    loops: part.booth_loops(),
                    sort: part.geometry.sort,
                    twins: crate::portrait::BoothTwins {
                        blend: part.fade_blend.clone(),
                        zfill: part.zfill.clone(),
                    },
                }),
            }
        }
        Some((meshes, cards))
    }

    /// A built display's rig, for the booth to pose a fresh instance at Stand as the reference's
    /// bake does, not the unit's live pose; a WMO display's skeleton is empty.
    pub(crate) fn display_rig(&self, display_id: u32) -> Option<DisplayRig<'_>> {
        let dm = self.models.get(&display_id)?;
        dm.parts.as_ref()?; // not yet built
        Some(DisplayRig {
            skeleton: &dm.skeleton,
            inverse_bindposes: dm.inverse_bindposes.clone(),
            animations: dm.animations.as_ref(),
        })
    }

    /// A catalog-less cache of loaded models, each a display id with its own emitters and ribbons.
    #[cfg(test)]
    pub(crate) fn with_effects(
        displays: impl IntoIterator<
            Item = (
                u32,
                Vec<benilla_assets::ModelEmitter>,
                Vec<benilla_assets::ModelRibbon>,
            ),
        >,
    ) -> Self {
        let models = displays.into_iter().map(|(id, emitters, ribbons)| {
            let mut dm = display::empty_shell();
            dm.parts = Some(Vec::new());
            dm.emitters = emitters;
            dm.ribbons = ribbons;
            (id, dm)
        });
        Self {
            catalog: Default::default(),
            models: models.collect(),
        }
    }

    /// A built display's own emitters and ribbons, for a live pane to run on its own instance;
    /// empty until the model has landed.
    pub(crate) fn display_effects(&self, display_id: u32) -> DisplayEffects<'_> {
        self.models
            .get(&display_id)
            .filter(|dm| dm.parts.is_some())
            .map_or_else(DisplayEffects::default, |dm| DisplayEffects {
                emitters: &dm.emitters,
                ribbons: &dm.ribbons,
            })
    }
}

/// A display's own particle emitters and ribbon trails ([`Creatures::display_effects`]).
#[derive(Clone, Copy, Default)]
pub(crate) struct DisplayEffects<'a> {
    pub(crate) emitters: &'a [benilla_assets::ModelEmitter],
    pub(crate) ribbons: &'a [benilla_assets::ModelRibbon],
}

/// The skeleton/animation surface the portrait booth poses a bake with ([`Creatures::display_rig`]).
pub(crate) struct DisplayRig<'a> {
    pub(crate) skeleton: &'a benilla_assets::ModelSkeleton,
    /// `None` only for a WMO or model-less display, whose skeleton is empty.
    pub(crate) inverse_bindposes: Option<Handle<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    pub(crate) animations: Option<&'a benilla_assets::ModelAnimations>,
}

/// The `GameObjectDisplayInfo` catalog and per-display [`DisplayModel`] cache.
#[derive(Resource)]
pub(crate) struct GameObjects {
    catalog: GameObjectCatalog,
    models: HashMap<u32, DisplayModel>,
    /// A display wanted with no object in the world: the placement preview's.
    wanted: Option<u32>,
}

impl GameObjects {
    /// A catalog alone, its models not loaded.
    #[cfg(test)]
    pub(crate) fn of(catalog: GameObjectCatalog) -> Self {
        Self {
            catalog,
            models: HashMap::new(),
            wanted: None,
        }
    }

    /// A display's `GameObjectDisplayInfo` `ModelName`.
    pub(crate) fn model_path(&self, display_id: u32) -> Option<&str> {
        self.catalog.model_path(display_id)
    }

    /// A display's `GameObjectDisplayInfo` `GeoBoxMin` and `GeoBoxMax`, in WoW model axes.
    pub(crate) fn geo_box(&self, display_id: u32) -> Option<[[f32; 3]; 2]> {
        self.catalog.geo_boxes().get(&display_id).copied()
    }

    /// A display's model header box, `[min, max]` in Bevy model space, once its model has loaded
    /// and its parts are built; `None` before.
    pub(crate) fn loaded_box(&self, display_id: u32) -> Option<[Vec3; 2]> {
        self.models
            .get(&display_id)
            .filter(|dm| dm.parts.is_some())
            .map(|dm| dm.bbox_local)
    }

    /// A WMO display's model, once loaded; `None` for an M2 or model-less display.
    pub(crate) fn wmo<'a>(
        &self,
        display_id: u32,
        wmos: &'a Assets<benilla_assets::WmoModel>,
    ) -> Option<&'a benilla_assets::WmoModel> {
        match &self.models.get(&display_id)?.handle {
            ModelHandle::Wmo(h) => wmos.get(h),
            _ => None,
        }
    }
}

/// The customization → visible-geoset tables; without them players render every geoset.
#[derive(Resource)]
struct Characters(CharacterGeosets);

/// Character-creation data (body displays, race and class combos, appearance ranges).
#[derive(Resource)]
pub(crate) struct CharCreate(pub(crate) CharCreateCatalog);

/// When a net entity arrived, on the appear fade's clock: the reference stamps a unit's fade as its
/// create block is processed, before its model or composite is ready, so the ramp runs from here
/// however long the visual waits. A mount child carries its rider's, as the reference writes the
/// unit's one fade onto the mount model.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(storage = "SparseSet")]
pub(crate) struct Arrival(pub(crate) f32);

/// A unit whose map entity was made without the flag `0x800`, which the blob shadow's walk tests
/// (`0x793a8e`): its template's `type_flags` had `0x2000000` as it was created (`0x743863`).
#[derive(Component)]
pub(crate) struct NoBlobShadow;

/// A unit whose map entity was made with the flag `0x2000` (`0x781ac6`), under which it is linked
/// into every room its box overlaps (`0x7c2fc4`) and given no liquid row's flags (`0x7a1c44`): its
/// template's `type_flags` had `0x400000` as it was created (`0x743853`). It still finds the liquid
/// itself, but no step of it splashes and it leaves no foam.
#[derive(Component)]
pub(crate) struct NoLiquidFlags;

/// A body showing the stalker model, the map entity flag `0x4000`: while no other model hangs on it
/// the sort table leaves it out (`0x792e6e`, `0x792e79`), and the sorted-models pass stops one left
/// out, bare or not (`0x7934d8` -> `0x79354d`).
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct StalkerModel;

/// The map entity list's one link sequence (`0x7c0670`): whatever makes a map entity, wire object,
/// missile, effect model or shard emitter, takes its place from it as it is made. A head link takes
/// the next smaller negative key (`0x7c06c1`), a tail link the next larger positive one
/// (`0x7c06cd`).
#[derive(Resource, Default)]
pub(crate) struct MapLinks {
    head: i64,
    tail: i64,
    /// The entities whose [`NetEntity`] was added this frame, in the order they were created: the
    /// add observer pushes them for [`stamp_arrivals`].
    created: Vec<Entity>,
}

/// How `dm`'s model stands in the scene's culls: by its header box and sphere, its room link cast
/// from `link_point` (`0x780240`).
fn map_model(
    dm: &DisplayModel,
    reach: benilla_world::scene_list::ModelReach,
    link_point: Vec3,
    all_rooms: bool,
) -> impl Bundle {
    (
        benilla_world::scene_list::MapModel {
            reach,
            link_point,
            all_rooms,
        },
        benilla_world::scene_list::SceneBounds {
            bbox: dm.bbox_local,
            radius: dm.sphere_radius_local,
        },
    )
}

/// An effect model placed by position (`0x6f9926`), or an aim marker (`0x6fdefd`): its room link
/// casts from its sphere's centre, the centre of its box (`0x4f5e80`).
fn effect_map_model(dm: &DisplayModel) -> impl Bundle {
    map_model(
        dm,
        benilla_world::scene_list::ModelReach::Any,
        (dm.bbox_local[0] + dm.bbox_local[1]) * 0.5,
        false,
    )
}

impl MapLinks {
    /// A create with the flag `0x8` (`0x781ac6`), at the list's head.
    pub(crate) fn head(&mut self) -> MapLinkOrder {
        self.head -= 1;
        MapLinkOrder(self.head)
    }

    /// Any other create, at the list's tail.
    pub(crate) fn tail(&mut self) -> MapLinkOrder {
        self.tail += 1;
        MapLinkOrder(self.tail)
    }

    /// A dynamic object's create: its own head link, and the next one, which its shard emitter
    /// takes in the same create (`0x70532d`).
    fn head_with_emitter(&mut self) -> MapLinkOrder {
        let own = self.head();
        self.head();
        own
    }
}

/// The head link right after a dynamic object's own, held for the shard emitter its create makes.
fn emitter_link(object: MapLinkOrder) -> MapLinkOrder {
    MapLinkOrder(object.0 - 1)
}

/// Note each new wire entity as it is created, in order, for [`stamp_arrivals`] to stamp its
/// [`MapLinkOrder`].
pub(crate) fn queue_map_link_order(ev: On<Add, NetEntity>, mut links: ResMut<MapLinks>) {
    links.created.push(ev.entity);
}

/// Stamp each net entity's [`Arrival`], [`MapLinkOrder`], [`NoBlobShadow`] and [`NoLiquidFlags`]
/// the frame it streams in, the link order in the order the entities were created.
pub(crate) fn stamp_arrivals(
    mut commands: Commands,
    time: Res<Time>,
    links: Option<ResMut<MapLinks>>,
    names: Option<Res<crate::names::NameCache>>,
    nets: Query<(&NetEntity, Option<&crate::net::ObjectStore>)>,
    arrived: Query<Entity, (Added<NetEntity>, Without<Arrival>)>,
) {
    if let Some(mut links) = links {
        let mut created = std::mem::take(&mut links.created);
        for entity in created.drain(..) {
            let Ok((net, store)) = nets.get(entity) else {
                continue;
            };
            // Only a creature has a template record (`[unit+0x964]`, `0x72db11`); without one the flags are 0.
            let type_flags = (net.kind == EntityKind::Unit)
                .then(|| store.and_then(|s| s.0.object_entry()).zip(names.as_deref()))
                .flatten()
                .and_then(|(entry, n)| n.creature_record(entry))
                .map_or(0, |r| r.type_flags);
            // GameObjects, dynamic objects and units whose template `type_flags` has `0x400000`
            // head-link the map entity list; other units and corpses tail-link it (`0x7c0670`,
            // `0x743760`, `0x715d90`).
            let heads = matches!(net.kind, EntityKind::GameObject | EntityKind::DynamicObject)
                || type_flags & crate::names::type_flags::HEADS_MAP_ENTITY_LIST != 0;
            let order = match net.kind {
                EntityKind::DynamicObject => links.head_with_emitter(),
                _ if heads => links.head(),
                _ => links.tail(),
            };
            commands.entity(entity).try_insert(order);
            // The create's flag 2 (`0x74386c`) leaves the entity without `0x800` (`0x781ac0`).
            if type_flags & crate::names::type_flags::CASTS_NO_BLOB != 0 {
                commands.entity(entity).try_insert(NoBlobShadow);
            }
            if type_flags & crate::names::type_flags::HEADS_MAP_ENTITY_LIST != 0 {
                commands.entity(entity).try_insert(NoLiquidFlags);
            }
        }
        links.created = created;
    }
    let now = time.elapsed_secs();
    for entity in &arrived {
        commands.entity(entity).insert(Arrival(now));
    }
}

/// Marks a net entity whose visual is attached; the `waterfx` rig pre-marks its dummy unit.
/// Sparse, as it lands frames after the unit's other parts.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct VisualAttached;

/// The objects' display legs that read each object as its display left it this frame: after the
/// units' display, the entity visuals and the GameObjects' model-loaded leg, as one walk of the
/// objects' display (`0x4f6970`) visits each object's legs in turn.
#[derive(SystemSet, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct DisplayReadSet;

/// The per-frame entity-visuals chain as one set; [`crate::creature_anim::VisualSheath`] must land
/// before it, or a sheath change places the weapon twice in one frame.
#[derive(SystemSet, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct EntityVisualsSet;

/// The mount re-seat in [`EntityVisualsSet`], which a vehicle seat follows.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct MountReseatSet;

/// A unit's display swap, scale ease and rig heal: the display field's change, which 12340 takes
/// in its packet's handler, ahead of the passengers' walk that seats the rig (`0x74b130`).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct DisplaySwapSet;

/// [`update_display_models`]' set: a creator of display-cache entries orders before it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct DisplayBuildSet;

/// [`evict_display_caches`]' set: a reader of the display caches orders after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct DisplayEvictSet;

/// Drop every display and skin cache on a map change; an entry rebuilds on its next use.
fn evict_display_caches(
    mut changes: MessageReader<benilla_world::world_map::MapChange>,
    mut composites: ResMut<SkinComposites>,
    mut fx: ResMut<spell_fx::SpellFx>,
    creatures: Option<ResMut<Creatures>>,
    gos: Option<ResMut<GameObjects>>,
    items: Option<ResMut<equipment::ItemDisplays>>,
    glows: Option<ResMut<ItemGlows>>,
    art_kits: Option<ResMut<art_kit::ArtKits>>,
    mut bones: ResMut<corpse::BonesModels>,
) {
    if changes.is_empty() {
        return;
    }
    changes.clear();
    info!(
        "display caches evicted: {} creature / {} go / {} item / {} fx / {} glow / {} art kit \
         models, {} skins",
        creatures.as_ref().map_or(0, |c| c.models.len()),
        gos.as_ref().map_or(0, |g| g.models.len()),
        items.as_ref().map_or(0, |i| i.models.len()),
        fx.models.len(),
        glows.as_ref().map_or(0, |g| g.models.len()),
        art_kits.as_ref().map_or(0, |k| k.models.len()),
        composites.done.len(),
    );
    composites.clear();
    fx.models.clear();
    if let Some(mut c) = creatures {
        c.models.clear();
    }
    if let Some(mut g) = gos {
        g.models.clear();
    }
    if let Some(mut i) = items {
        i.models.clear();
    }
    if let Some(mut g) = glows {
        g.models.clear();
    }
    if let Some(mut k) = art_kits {
        k.models.clear();
    }
    bones.0.clear();
}

/// Expire composited skins by distance within a map. The display-id model caches are not swept:
/// they key on ids, not places, so the catalogs bound them.
fn scope_entity_art(
    mut scope: benilla_world::art_scope::ArtScope,
    mut composites: ResMut<SkinComposites>,
) {
    scope.apply(
        &mut composites.done,
        benilla_world::art_scope::ArtSlot::Skins,
    );
}

/// A built body's armed-idle box in model space, which [`publish_world_units`] restates as
/// `WorldUnit::bound`; absent until the model resolves.
#[derive(Component, Clone, Copy)]
#[component(storage = "SparseSet")]
pub(crate) struct ModelBound(pub(crate) bevy::camera::primitives::Aabb);

/// A built GameObject's room-link inputs, which [`publish_world_units`] restates as
/// `WorldUnit::link`; absent on units and until the model resolves.
#[derive(Component, Clone, Copy)]
#[component(storage = "SparseSet")]
pub(crate) struct LinkAnchor(pub(crate) benilla_world::world_unit::ObjectLink);

/// What [`publish_world_units`] reads to restate one body.
type WireBody = (
    Entity,
    &'static NetEntity,
    Option<&'static collision_height::CollisionHeight>,
    Option<&'static ModelBound>,
    Option<&'static LinkAnchor>,
    (
        Has<NoLiquidFlags>,
        Option<&'static benilla_world::scene_list::SceneBounds>,
    ),
    Has<crate::transport::TransportAnchor>,
    Option<&'static benilla_world::world_unit::WorldUnit>,
);

type ViewerRow = (
    Entity,
    Has<crate::net::Embodied>,
    Has<benilla_world::world_unit::ViewerUnit>,
);

type ViewerCandidate = Or<(
    With<crate::net::Embodied>,
    With<benilla_world::world_unit::ViewerUnit>,
)>;

/// The edges that can move a body's restatement; a removed transport anchor is read separately.
type WireBodyMoved = Or<(
    Changed<NetEntity>,
    Changed<collision_height::CollisionHeight>,
    Changed<ModelBound>,
    Changed<LinkAnchor>,
    Added<NoLiquidFlags>,
    (
        With<NoLiquidFlags>,
        Changed<benilla_world::scene_list::SceneBounds>,
    ),
    Added<crate::transport::TransportAnchor>,
)>;

/// Restate every wire body as a [`WorldUnit`](benilla_world::world_unit::WorldUnit), in one
/// reconciler rather than at each spawn site. Runs right after the wire drain, so a unit that
/// arrived this frame is visible to the world this frame.
fn publish_world_units(
    mut commands: Commands,
    // Only bodies whose inputs moved; leaving a transport removes the anchor with no `Changed`,
    // so that edge comes from `unanchored`.
    bodies: Query<WireBody, WireBodyMoved>,
    all_bodies: Query<WireBody>,
    mut unanchored: RemovedComponents<crate::transport::TransportAnchor>,
    viewers: Query<ViewerRow, ViewerCandidate>,
) {
    let freed: Vec<Entity> = unanchored.read().collect();
    let due = bodies
        .iter()
        .chain(freed.iter().filter_map(|&e| all_bodies.get(e).ok()));
    for (entity, net, height, bound, link, (all_rooms, scene), anchored, current) in due {
        // The client's constructor default until the display resolves, never 0.0, at which every
        // depth line collapses.
        let height = height.copied().unwrap_or_default().0;
        let want = benilla_world::world_unit::WorldUnit {
            // A live body wades; a GameObject or dynamic object standing in a lake makes no ripple.
            wades: matches!(net.kind, EntityKind::Unit | EntityKind::Player),
            character_light: matches!(net.kind, EntityKind::Unit | EntityKind::Player),
            scale: net.scale,
            height,
            // The box the exterior cull elects this body by. A transport answers `None`, as
            // `transport::tick_transports` alone writes its `Visibility`. Every other body is
            // elected from its first frame, on a point box at its origin until the model
            // resolves, so a streaming mob is never drawn through a sealed ceiling.
            bound: (!anchored).then(|| {
                bound.map_or_else(
                    || bevy::camera::primitives::Aabb::from_min_max(Vec3::ZERO, Vec3::ZERO),
                    |b| b.0,
                )
            }),
            // A unit made with the flag `0x2000` links as a GameObject does (`0x7c2fc4`), from its
            // own point, half its collision height (`0x7370d0`).
            link: match link {
                Some(link) => Some(link.0),
                None => all_rooms.then(|| benilla_world::world_unit::ObjectLink {
                    anchor: Vec3::Y * (height * 0.5),
                    bbox: scene.map_or([Vec3::ZERO; 2], |b| b.bbox),
                }),
            },
            head_links: net.kind == EntityKind::GameObject,
        };
        // Written only on a real change: its readers are change-detected.
        let same = current.is_some_and(|c| {
            c.wades == want.wades
                && c.character_light == want.character_light
                && c.scale == want.scale
                && c.height == want.height
                && c.bound == want.bound
                && c.link == want.link
                && c.head_links == want.head_links
        });
        if !same {
            commands.entity(entity).insert(want);
        }
    }
    // Reconciled apart from `NetEntity`: the self entity exists before its wire record and
    // outlives it on `/logout`.
    for (entity, is_self, marked) in &viewers {
        match (is_self, marked) {
            (true, false) => {
                commands
                    .entity(entity)
                    .insert(benilla_world::world_unit::ViewerUnit);
            }
            (false, true) => {
                commands
                    .entity(entity)
                    .remove::<benilla_world::world_unit::ViewerUnit>();
            }
            _ => {}
        }
    }
}

/// The unit pre-animate's systems (`0x73dab0`): the tint (`0x720db0` at `0x73dc1a`) and the
/// base-model hide (`0x73e3e1`-`0x73e3fe`) in the sorted models' update.
pub(crate) struct UnitPreAnimatePlugin;

impl Plugin for UnitPreAnimatePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (
                crate::aura_visual::apply_aura_tint.in_set(crate::creature_anim::UnitPreAnimate),
                // The unit pre-animate's base-model hide (`0x73dab0` tail), ahead of the scene's
                // draw walk (`0x821a20`).
                apply_unit_base_model_hide.in_set(crate::creature_anim::UnitPreAnimate),
            ),
        );
    }
}

/// Loads the display catalogs at startup and each frame gives every net entity its visual.
pub(crate) struct EntitiesPlugin;

/// The dev build's warning on equipment that stays unsettled, with no 12340 counterpart.
pub(crate) fn dev_systems(app: &mut App) {
    app.add_systems(
        Update,
        // Reads the `Equipment` this frame's resolve wrote, beside the objects' display
        // (`0x4d4b30`) it reports on.
        warn_unsettled_equipment
            .in_set(crate::game_loop::WorldStep::Objects)
            .in_set(DisplayReadSet),
    );
}

impl Plugin for EntitiesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MapLinks>()
            .init_resource::<PlacementPreview>()
            // Leaving the world frees the preview (`0x8074ef`).
            .add_systems(
                OnExit(crate::char_select::ClientState::InWorld),
                placement_preview::clear_placement_preview,
            )
            .add_observer(queue_map_link_order);
        app.add_message::<mount::MountDropped>();
        app.add_plugins(UnitPreAnimatePlugin);
        mount::register(app);
        mirror_image::register(app);
        live_display::register(app);
        missile::register(app);
        // The bodies the packets changed, restated after the stream, with the handlers' data.
        app.add_systems(
            Update,
            publish_world_units.in_set(crate::game_loop::NetStep::Handlers),
        )
        .init_resource::<SkinComposites>()
        .init_resource::<LocalWornDisplay>()
        .init_resource::<attach::MergedFormsCache>()
        // The 16 bone-pile bodies, keyed by (race, sex): a skeleton has no display row.
        .init_resource::<corpse::BonesModels>()
        .init_resource::<spell_fx::SpellFx>()
        .init_resource::<spell_fx::FxTintAnims>()
        // The per-caster pending-projectile queues (the client's `unit+0xac` lists).
        .init_resource::<missile::PendingMissiles>()
        .init_resource::<missile::ReleaseLatches>()
        // The missile motion scripts' Lua state, built on the first scripted missile.
        .init_non_send_resource::<MotionScripts>()
        .add_message::<MissileSound>()
        .add_message::<MissileMiss>()
        .init_resource::<SpellsInTransit>()
        .add_message::<dest_fx::GroundBurst>()
        // A display swap's rebuild edge, for the impact-kit replay the reference runs at the end of
        // the rebuild.
        .add_message::<live_display::DisplaySwapped>()
        .add_systems(Startup, setup_entities.after(AssetSet::Open))
        .add_systems(
            Update,
            (
                evict_display_caches.in_set(DisplayEvictSet),
                // Art streaming, no 12340 counterpart: the skins the objects' display (`0x4d4b30`)
                // reads, kept by distance with the stream around the camera.
                scope_entity_art
                    .in_set(crate::game_loop::StreamStep::Interest)
                    .after(WorldStage::Stream),
            ),
        )
        // An arrival is stamped the frame it streams in, before its visual is asked for: the
        // object's create, in the poll's packet.
        .add_systems(
            Update,
            stamp_arrivals.in_set(crate::game_loop::NetStep::Handlers),
        )
        // Finished body composites land before the frame's bodies ask for their atlas.
        .add_systems(
            Update,
            (follow_component_level, land_skin_composites)
                .chain()
                // The objects' display (`0x4d4b30` at `0x4faa74`): each body's skin.
                .in_set(crate::game_loop::WorldStep::Objects)
                .after(evict_display_caches)
                .before(EntityVisualsSet),
        )
        // After the net stage, whose Commands create the entity (the poll's create packet); until
        // then its readers take the constructor default. The scale is set in the create's and the
        // field handlers' calls (`0x73fce9`, `0x73e56e`), so it is the handlers' data, ahead of the
        // passes that raise.
        // Before attach scales a new visual by it; the collision stamp reads its native leg.
        .add_systems(
            Update,
            (stamp_model_scales, stamp_collision_heights)
                .chain()
                .in_set(crate::game_loop::NetStep::Handlers),
        )
        .configure_sets(
            Update,
            DisplayReadSet
                .after(crate::creature_anim::UnitDisplaySet)
                .after(EntityVisualsSet)
                .after(crate::go_anim::GoLoadedSet),
        )
        // Display models resolve and build before attach, all after `WorldStage::Net` spawns the
        // entities, or attach would meet an unresolved display and lock in a cube.
        .add_systems(
            Update,
            (
                // Spell effects and missiles create `SpellFx` entries. The nested tuples are
                // unordered groups: the outer tuple is at `chain()`'s 20-element ceiling.
                resolve_spell_fx,
                (
                    run_missile_motion.run_if(any_with_component::<MissileMotion>),
                    move_missiles,
                    // The flight step sets the missile's place itself (`0x701cdb`).
                    benilla_world::rig_anim::place_movers::<
                        Or<(With<missile::Missile>, With<missile::StuckMissile>)>,
                    >,
                )
                    .chain(),
                // The wire's queue, then the units' display updates launch it (`0x734390`).
                (spawn_missiles, release_missiles, mark_forced_missiles).chain(),
                // Equipment resolution creates the item display entries built the same frame,
                // after the missiles, whose targeting kits' item swaps it dresses that frame.
                (resolve_equipment, resolve_corpse_equipment),
                // The dest-anchored lane's three producers also create entries. The cast's go
                // (`0x80e1b0`) plays its dest one-shots ahead of the DynamicObject create that
                // follows it on the wire; the in-transit list (`0x804c10` at `0x4faa9b`) holds that
                // object's display (`0x704f60`).
                (
                    (record_spells_in_transit, arm_ground_effects).chain(),
                    spawn_ground_bursts.before(arm_ground_effects),
                    // A new emitter ticks on the frame it is armed: the kit runs at the object's
                    // create (`0x704f60` at `0x70532d`), ahead of that frame's paint.
                    tick_shard_emitters.after(arm_ground_effects),
                ),
                update_display_models.in_set(DisplayBuildSet),
                // The glue screens' character, assembled from the display built just above.
                build_glue_preview,
                // The select screen's pet, on its own latch so a slow pet model never holds the
                // character back.
                build_glue_pet,
                // The dressing room's preview, the same assembly and latch.
                build_dressup_preview,
                // A model frame's copy arms its own first sequence once its model is built, then
                // hangs the effect models it copied from its unit.
                (
                    frame_scene::build_then_arm(),
                    frame_scene::hang_frame_kit_models
                        .run_if(any_with_component::<frame_scene::FrameKitModels>),
                )
                    .chain(),
                // A WMO GameObject's doodad props, spawned as each M2 lands.
                (
                    resolve_wmo_gameobject_props,
                    wmo_props::resolve_building_impacts
                        .run_if(any_with_component::<destructible::BuildingImpact>),
                )
                    .chain(),
                // A destructible building's state sets step through their sequences.
                (
                    spawn_wmo_gameobject_props,
                    destructible::drive_building_doodads
                        .run_if(any_with_component::<destructible::BuildingDoodad>),
                    destructible::tend_building_swaps.run_if(
                        any_with_component::<destructible::BuildingSwap>
                            .or(any_with_component::<destructible::BuildingGhostOf>),
                    ),
                )
                    .chain(),
                attach_held_items,
                // Spell-kit effect models and held-item glows, after the item roots exist.
                // A GameObject's art kit models, on its built body.
                // A model's load seats it, then its effects' attachments (`0x7442f7`, then
                // `0x6f8c50` at `0x744316`).
                (attach_item_glows, attach_spell_fx, art_kit::apply_art_kits).chain(),
                (
                    // The missiles' lists run ahead of the dest casts' (`0x703b00` at `0x4faa88`,
                    // `0x804d20` at `0x4faa93`).
                    (attach_missile_models, attach_ground_fx_models).chain(),
                    spell_fx::tend_world_plants,
                ),
                // The placement preview, off the terrain track of the world frame's last walk.
                (
                    placement_preview::drive_placement_preview,
                    placement_preview::attach_placement_preview,
                )
                    .chain(),
                // Event keyframes and completion callbacks, after attach so a just-spawned
                // instance's first window `[0, cur]` fires this frame.
                // The scene's time advance runs a model's keys (`0x830fb0` at `0x8323bf`), then its
                // sequence's completion (`0x82e790` at `0x8323dc`).
                // Then the tints, after attach too, so a clone's first drawn frame is on its own clock
                // and a sequence's first frame has its own colour.
                (
                    spell_fx::fire_fx_anim_events,
                    spell_fx::advance_fx_anim,
                    spell_fx::tick_fx_tint,
                )
                    .chain(),
                // A gear change re-dresses the standing visual in place, every attachment left
                // alone as in the reference; a new corpse arms its Dead or Drowned pose.
                (attach::redress_player_looks, corpse::pose_corpses),
                // A mount change re-seats the rig on the mount's attachment 0 or back, as the
                // reference re-parents the body model. A clone asks for its caster's look once its
                // model is in.
                (
                    reseat_mounts.in_set(MountReseatSet),
                    mirror_image::request_mirror_images,
                )
                    .chain(),
                // A display swap rebuilds, a scale change eases over the reference's 2 s, and a
                // unit denied a palette rig rebuilds once the table has room.
                (
                    // A building's state change, before the swap reads its new display.
                    destructible::track_building_states
                        .run_if(any_with_component::<destructible::DestructibleBuilding>),
                    refresh_live_display,
                    tick_scale_ease,
                    live_display::heal_rig_starved,
                )
                    .chain()
                    .in_set(DisplaySwapSet),
            )
                .chain()
                .in_set(EntityVisualsSet),
        )
        // The release keys' latches, in the scene walk's key handlers: with a queue `$BWR` arms the
        // prop and latches its release point, then un-nocks (`0x732f28`, `0x732f49`, `0x732f66`).
        .add_systems(
            PostUpdate,
            latch_release_keys
                .run_if(on_message::<crate::creature_anim::AnimSoundEvent>)
                .in_set(crate::creature_anim::UnitKeyHandlers)
                .after(crate::ranged_flex::flex_ranged_props)
                .before(crate::creature_anim::drive_nock_latch),
        )
        // A posed item's idle variation rolls at the end of its loop, in the scene's time advance
        // (`0x831fc0` at `0x832233`), ahead of the animate that poses it, and fades into it.
        .add_systems(
            PostUpdate,
            equipment::roll_item_idle
                .run_if(any_with_component::<equipment::ItemIdleRoll>)
                .in_set(crate::creature_anim::UnitKeyHandlers)
                // A completion callback (`0x832415`), as a GameObject's: after the keys' handlers,
                // the ranged weapon's Stand re-arms among them, which it rolls the same frame, and
                // the impacts' raise, which lends the whole World; on models disjoint from the
                // GameObjects', whose completions it runs ahead of in a fixed order.
                .after(crate::creature_anim::route_swing_impacts)
                .before(crate::go_anim::GoCompletion),
        )
        .init_resource::<ChainLocations>()
        .init_resource::<ChainHopLists>()
        // In the visuals set, after the cast router's beam plays and the net stage's hop arrays, and
        // after the missiles, whose arrival plays the beams it carries (`0x703b00` at `0x4faa88`).
        .add_systems(
            Update,
            spawn_chain_beams
                .in_set(EntityVisualsSet)
                .after(mark_forced_missiles)
                .after(move_missiles),
        )
        // The beam's endpoints are attachment joints, as the animate posed them.
        // `.after(begin_effect_frame)` is load-bearing: without it the shared effect stream's clear
        // can run after the sim and wipe the beam.
        .add_systems(
            PostUpdate,
            simulate_chain_beams
                .in_set(benilla_world::schedule::SceneStep::Draw)
                .after(benilla_world::particles::buffer::begin_effect_frame),
        )
        // Terrain conform, ahead of the animate, which stands the model on this frame's tilt.
        .add_systems(
            PostUpdate,
            // Each unit's tilt, its world matrix set in its animate (`0x7197d0` at `0x71fed0`) from
            // the sorted models' update, ahead of the scene's animate (`0x79ac13`).
            conform::conform_units
                .in_set(benilla_world::schedule::SceneModels)
                .after(benilla_world::rig_anim::MoversPlaced),
        )
        // The scene render's animate (`0x821a20` at `0x79ac13`): the unit's batch alpha on the
        // colour alpha × weight the animate sampled, before the aura layer, the self feather and
        // the visibility authority's skip of the composed product (`0x821ea3`-`0x821efd`).
        .add_systems(
            PostUpdate,
            apply_unit_mat_alpha
                .in_set(benilla_world::schedule::ModelAlphaComposeSet)
                .after(benilla_world::model_fade::apply_render_fade)
                .before(crate::player::apply_self_model_fade),
        )
        // The aura CharProc layer's state (`crate::aura_visual`): in the world update, before the
        // advance and the sorted models' pre-animate, so a rate freeze holds its clocks, the
        // proc-15 fade due fires and the ramp's declared alpha publishes this frame.
        .add_systems(
            Update,
            (
                // The display's base alpha first, so a same-frame aura edge retargets from the new
                // base.
                crate::aura_visual::refresh_base_alpha,
                crate::aura_visual::drain_aura_procs,
                // The kit plays' flash and fade, then this frame's flash colour, each due fade
                // return (`0x73dc1f`-`0x73dc46`, armed by `0x744030` at `0x73dc4e`) and the alpha
                // application that follows it (`0x743ec0` at `0x73dc63`), off the one node list.
                crate::aura_visual::play_body_procs,
                crate::aura_visual::tick_body_procs,
            )
                .chain()
                .in_set(crate::game_loop::WorldStep::World)
                // The objects' display arms an appear (`0x4d4b30` at `0x4faa74`) before the
                // pre-animate absorbs it into the one ramp (`0x744030` at `0x73dc4e`).
                .after(benilla_world::model_fade::arm_appear_fade)
                // A missile's targeting kit plays and clears its procs in the visuals set.
                .after(EntityVisualsSet),
        )
        // The scene render's animate: the aura layer's fade (`0x744030` at `0x73dc4e`) composed
        // with the batch's sampled colour alpha, after the unit lane's tag write and before the
        // self feather that folds the aura factor in itself and the visibility authority.
        .add_systems(
            PostUpdate,
            crate::aura_visual::apply_aura_alpha
                .in_set(benilla_world::schedule::ModelAlphaComposeSet)
                .after(apply_unit_mat_alpha)
                .before(crate::player::apply_self_model_fade),
        );
    }
}

/// Build the cube assets and load the display and data catalogs; a failed load leaves its
/// resource absent, which every reader treats as optional.
pub(crate) fn setup_entities(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    world_assets: Option<ResMut<WorldAssets>>,
) {
    // A person-sized box; its origin is centred, so it is lifted by half its height.
    let mesh = meshes.add(Cuboid::new(2.0, 4.0, 2.0));
    let player_mesh = meshes.add(Cuboid::new(0.8, 2.0, 0.8));
    let mut mat = |r, g, b| {
        materials.add(StandardMaterial {
            base_color: Color::linear_rgb(r, g, b), // raw into the gamma lane
            perceptual_roughness: 0.7,
            ..default()
        })
    };
    commands.insert_resource(CubeAssets {
        mesh,
        player_mesh,
        player_mat: mat(0.1, 0.85, 0.9), // cyan: players
        npc_mat: mat(0.9, 0.25, 0.2),    // red: NPCs
    });

    let Some(world_assets) = world_assets else {
        return;
    };
    let mut chain = world_assets.chain.lock_recover();
    match load_creature_catalog(&mut chain) {
        Ok(catalog) => {
            info!(
                "creature catalog: {} display entries, {} character-model NPC appearances",
                catalog.len(),
                catalog.extra_len()
            );
            commands.insert_resource(Creatures {
                catalog,
                models: HashMap::new(),
            });
        }
        Err(e) => warn!("creature catalog unavailable, NPCs stay cubes: {e:#}"),
    }
    match load_gameobject_catalog(&mut chain) {
        Ok(catalog) => {
            info!("gameobject catalog: {} display entries", catalog.len());
            commands.insert_resource(GameObjects {
                catalog,
                models: HashMap::new(),
                wanted: None,
            });
        }
        Err(e) => warn!("gameobject catalog unavailable, GameObjects stay cubes: {e:#}"),
    }
    match benilla_formats::load_gameobject_art_kits(&mut chain) {
        Ok(table) => {
            info!("gameobject art kits: {} rows", table.len());
            commands.insert_resource(art_kit::ArtKits::new(table));
        }
        Err(e) => warn!("gameobject art kits unavailable, no GameObject wears its kit: {e:#}"),
    }
    match benilla_formats::load_destructible_models(&mut chain) {
        Ok(table) => {
            info!("destructible model data: {} rows", table.len());
            commands.insert_resource(destructible::Destructibles(table));
        }
        // Without it a destructible building shows `GAMEOBJECT_DISPLAYID` and is never a mouseover.
        Err(e) => warn!("destructible model data unavailable, buildings keep one model: {e:#}"),
    }
    match benilla_formats::load_lock_catalog(&mut chain) {
        Ok(catalog) => {
            info!("lock catalog: {} locks", catalog.len());
            commands.insert_resource(crate::go_templates::Locks(catalog));
        }
        // Without lock data every GameObject reads as lockless: a right-click sends USE.
        Err(e) => warn!("lock catalog unavailable, GameObjects treated as lockless: {e:#}"),
    }
    match benilla_formats::load_lock_type_catalog(&mut chain) {
        Ok(catalog) => {
            info!(
                "lock-type catalog: {} cursor-bearing lock kinds",
                catalog.len()
            );
            commands.insert_resource(crate::go_templates::LockTypes(catalog));
        }
        // Without `LockType` data a locked GameObject shows the Interact cursor.
        Err(e) => warn!("lock-type catalog unavailable, GO cursors fall back to Interact: {e:#}"),
    }
    match benilla_formats::load_pet_personalities(&mut chain) {
        Ok(personalities) => {
            info!("pet stat tables: {} personalities", personalities.len());
            commands.insert_resource(crate::ui_pet_stats::PetStatTables { personalities });
        }
        // Without it happiness answers nil (the icon hides); the rest of the pet page reads the
        // descriptor.
        Err(e) => warn!("pet stat tables unavailable, happiness stays blank: {e:#}"),
    }
    match (
        benilla_formats::load_creature_families(&mut chain),
        benilla_formats::load_pet_food_names(&mut chain),
    ) {
        (Ok(families), Ok(foods)) => {
            info!(
                "pet family tables: {} families, {} food types",
                families.len(),
                foods.len()
            );
            commands.insert_resource(crate::ui_pet_stats::PetFamilyTables { families, foods });
        }
        // Without them `UnitCreatureFamily("pet")` is nil, which the stock page's guard turns into
        // a blank level line (`PetPaperDollFrame.lua:68-70`), and the diet tooltip is empty.
        (f, p) => warn!(
            "pet family tables unavailable, the pet's level line stays blank: {:#}",
            f.err().or(p.err()).expect("at least one of the two failed")
        ),
    }
    match CharacterGeosets::load(&mut chain) {
        Ok(geosets) => commands.insert_resource(Characters(geosets)),
        Err(e) => warn!("character geosets unavailable, players show every geoset: {e:#}"),
    }
    match CharSections::load(&mut chain) {
        Ok(sections) => {
            commands.insert_resource(SkinSections::new(sections, world_assets.chain.clone()))
        }
        Err(e) => warn!("char sections unavailable, player bodies stay untextured: {e:#}"),
    }
    let mut helm_prefixes = HashMap::new();
    match CharCreateCatalog::load(&mut chain) {
        Ok(catalog) => {
            helm_prefixes = catalog
                .race_rows()
                .iter()
                .filter(|r| !r.client_prefix.is_empty())
                .map(|r| (r.id, r.client_prefix.clone()))
                .collect();
            commands.insert_resource(CharCreate(catalog));
        }
        Err(e) => warn!("char-create catalog unavailable, the create screen is disabled: {e:#}"),
    }
    match load_item_display_catalog(&mut chain) {
        Ok(catalog) => {
            info!("item display catalog: {} entries", catalog.len());
            let item_dbc = benilla_formats::load_item_dbc(&mut chain)
                .inspect_err(|e| warn!("Item.dbc unavailable, no creature holds anything: {e:#}"))
                .unwrap_or_default();
            commands.insert_resource(ItemDisplays {
                catalog,
                models: HashMap::new(),
                helm_prefixes,
                item_dbc,
                art: Default::default(),
            });
        }
        Err(e) => warn!("item displays unavailable, units hold nothing: {e:#}"),
    }
    match benilla_formats::load_item_visual_catalog(&mut chain) {
        Ok(visuals) => {
            info!("item visual catalog: {} glow rows", visuals.len());
            commands.insert_resource(ItemGlows::new(visuals));
        }
        Err(e) => warn!("item visuals unavailable, weapons never glow: {e:#}"),
    }
    // `SpellItemEnchantment`: the enchant glow and the tooltip's enchant line; `GemProperties`:
    // the socketed gems' colours.
    match benilla_formats::load_enchant_catalog(&mut chain) {
        Ok(enchants) => {
            let gems = benilla_formats::load_gem_properties(&mut chain).unwrap_or_else(|e| {
                warn!("gem properties unavailable: no socket bonus matches: {e:#}");
                Default::default()
            });
            info!(
                "enchant catalog: {} named, {} carrying a glow, {} gems",
                enchants.name_count(),
                enchants.visual_count(),
                gems.len()
            );
            commands.insert_resource(crate::items::Enchants(enchants, gems));
        }
        Err(e) => warn!("enchants unavailable: no enchant glow, no enchant line: {e:#}"),
    }
    // `ItemRandomProperties`: a random suffix's name and its enchant slots 7..11.
    match benilla_formats::load_random_property_catalog(&mut chain) {
        Ok(props) => {
            info!("random-property catalog: {} suffix rows", props.len());
            commands.insert_resource(crate::items::RandomProperties(props));
        }
        Err(e) => {
            warn!("random properties unavailable: no item name suffix, no suffix line: {e:#}")
        }
    }
    match benilla_formats::load_game_tables(&mut chain) {
        Ok(gt) => {
            let form_flags = benilla_formats::load_shapeshift_forms(&mut chain)
                .map(|forms| forms.into_iter().map(|(id, f)| (id, f.flags)).collect())
                .unwrap_or_else(|e| {
                    warn!("shapeshift forms unavailable, no form adds agility attack power: {e:#}");
                    Default::default()
                });
            commands.insert_resource(crate::ui_char::SheetTables { gt, form_flags });
        }
        Err(e) => warn!(
            "gt tables unavailable, the sheet's rating bonuses, crit from stats and spirit \
             regen and the barber's prices read 0: {e:#}"
        ),
    }
    match benilla_formats::load_barber_shop_styles(&mut chain) {
        Ok(styles) => commands.insert_resource(crate::ui_barber::BarberStyles(styles)),
        Err(e) => warn!("barber shop styles unavailable, the barber shop offers none: {e:#}"),
    }
    match benilla_formats::load_durability_tables(&mut chain) {
        Ok(tables) => commands.insert_resource(crate::ui_merchant::RepairTables(tables)),
        Err(e) => warn!("durability tables unavailable, repair costs show 0: {e:#}"),
    }
    match benilla_formats::load_item_extended_costs(&mut chain) {
        Ok(costs) => {
            let groups = benilla_formats::load_item_purchase_groups(&mut chain).unwrap_or_else(|e| {
                warn!("item purchase groups unavailable, no purchase-group requirement line: {e:#}");
                Default::default()
            });
            commands.insert_resource(crate::ui_merchant::ExtendedCosts(costs, groups));
        }
        Err(e) => warn!("item extended costs unavailable, token rows read copper only: {e:#}"),
    }
    match benilla_formats::load_bank_bag_slot_prices(&mut chain) {
        Ok(prices) => commands.insert_resource(crate::ui_bank::BankPrices(prices)),
        Err(e) => warn!("bank bag slot prices unavailable, the purchase row shows 0: {e:#}"),
    }
    match benilla_formats::load_stable_slot_prices(&mut chain) {
        Ok(prices) => commands.insert_resource(crate::ui_stable::StableSlotPrices(prices)),
        Err(e) => warn!("stable slot prices unavailable, the purchase row shows 0: {e:#}"),
    }
    match benilla_formats::load_stationery_catalog(&mut chain) {
        Ok(catalog) => commands.insert_resource(crate::ui_mail::Stationery(catalog)),
        Err(e) => warn!("stationery catalog unavailable, mail uses the default backdrop: {e:#}"),
    }
    match benilla_formats::load_packages(&mut chain) {
        Ok(rows) => commands.insert_resource(crate::ui_mail::Packages(rows)),
        Err(e) => warn!("mail packages unavailable, GetNumPackages answers 0: {e:#}"),
    }
    match benilla_formats::load_mail_templates(&mut chain) {
        Ok(rows) => commands.insert_resource(crate::ui_mail::MailTemplates(rows)),
        Err(e) => warn!("mail templates unavailable, a template mail has no text: {e:#}"),
    }
    match benilla_formats::load_page_text_material_catalog(&mut chain) {
        Ok(catalog) => commands.insert_resource(crate::ui_item_text::PageMaterials(catalog)),
        Err(e) => warn!("page text materials unavailable, books read on parchment: {e:#}"),
    }
}

/// Whether a wanted display is still to be built; one is until the first run says otherwise.
struct Waiting(bool);

impl Default for Waiting {
    fn default() -> Self {
        Self(true)
    }
}

/// Ensure a [`DisplayModel`] for every display id in use and build its parts once the model loads.
/// The displays are asked for when one changes, as the reference loads a model at the change, and
/// while one is still loading (its loaded flag, `0x734390`).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn update_display_models(
    // For corpses: `CORPSE_FLAG_BONES` decides which cache holds the model.
    (entities, changed, mut waiting): (
        Query<(&NetEntity, Option<&crate::net::ObjectStore>)>,
        Query<Ref<NetEntity>, Or<(Changed<NetEntity>, Changed<crate::net::ObjectStore>)>>,
        Local<Waiting>,
    ),
    mut creatures: Option<ResMut<Creatures>>,
    mut gameobjects: Option<ResMut<GameObjects>>,
    mut held: Option<ResMut<ItemDisplays>>,
    mut spell_fx: Option<ResMut<spell_fx::SpellFx>>,
    // Nested for Bevy's 16-param system limit.
    (mut glows, mut art_kits): (Option<ResMut<ItemGlows>>, Option<ResMut<art_kit::ArtKits>>),
    model_assets: (Res<Assets<M2Model>>, Res<Assets<WmoModel>>),
    mut forms: ResMut<benilla_world::model_forms::ModelForms>,
    asset_server: Res<AssetServer>,
    mut mats: benilla_world::model_render::M2BatchMaterials,
    mut uv_reg: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
    mut anim_table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    mut bones: ResMut<corpse::BonesModels>,
    // The glue screens' body display, wanted with no wire entity.
    glue_preview: Option<Res<crate::portrait::GluePreview>>,
    char_create: Option<Res<CharCreate>>,
    // The stable pane's pet (`SetPetStablePaperdoll`) and the companion page's creature
    // (`SetCreature`, `0x597960`), neither with a wire entity.
    (stable_booth, companion_booth): (
        Option<Res<crate::portrait::StableBooth>>,
        Option<Res<crate::portrait::CompanionBooth>>,
    ),
) {
    if !mats.ready() {
        waiting.0 = true; // no lighting yet → no materials to build
        return;
    }
    let (m2s, wmos) = (&model_assets.0, &model_assets.1);
    // Shared per display, so the materials belong to the batch; a GameObject that needs its own
    // clones them at spawn (`attach::dress`).
    let mut uv = benilla_world::model_render::EntityUvLane {
        reg: &mut uv_reg,
        table: &mut anim_table,
        instance: None,
    };

    let due = std::mem::take(&mut waiting.0)
        || changed
            .iter()
            .any(|net| net.is_changed() || net.kind == EntityKind::Corpse)
        // Emptied on a map change.
        || creatures.as_ref().is_some_and(|c| c.is_changed())
        || gameobjects.as_ref().is_some_and(|g| g.is_changed())
        || bones.is_changed()
        || glue_preview.as_ref().is_some_and(|g| g.is_changed())
        || char_create.as_ref().is_some_and(|c| c.is_changed())
        || stable_booth.as_ref().is_some_and(|b| b.is_changed())
        || companion_booth.as_ref().is_some_and(|b| b.is_changed());
    if due {
        let mut actives: Vec<(EntityKind, u32)> = entities
            .iter()
            // A bone pile keeps the body's display id, which the client ignores; its own model is
            // collected below.
            .filter(|(e, store)| {
                !matches!(
                    corpse::corpse_model(e, *store),
                    Some(corpse::CorpseModel::Bones(..))
                )
            })
            .filter_map(|(e, _)| e.display_id.map(|d| (e.kind, d)))
            .collect();
        // Bone piles want the (race, sex) cache; a flesh corpse's display id is a
        // `CreatureDisplayInfo` id, resolved below like a unit's.
        let bones_wanted: Vec<(u8, u8)> = entities
            .iter()
            .filter_map(|(e, store)| match corpse::corpse_model(e, store) {
                Some(corpse::CorpseModel::Bones(race, sex)) => Some((race, sex)),
                _ => None,
            })
            .collect();
        // The glue stage's character, which nothing streamed in.
        if let (Some(preview), Some(cc)) = (glue_preview.as_deref(), char_create.as_deref()) {
            if let Some(look) = preview.look {
                let (race, sex) = look.body();
                if let Some(disp) = cc.0.body_display(race, sex) {
                    actives.push((EntityKind::Player, disp));
                }
            }
        }
        // The select screen's pet, a plain creature: its triple carries a `CreatureDisplayInfo` id.
        if let Some(preview) = glue_preview.as_deref() {
            if let Some(pet) = preview.look.and_then(|l| l.pet()) {
                actives.push((EntityKind::Unit, pet.display_id));
            }
        }

        // The stable window's selected pet, a plain creature display too; a repeat is free.
        if let Some(display) = stable_booth.as_deref().and_then(|b| b.display_id) {
            actives.push((EntityKind::Unit, display));
        }
        // The placement preview's model, on no wire entity.
        if let Some(display) = gameobjects.as_deref().and_then(|g| g.wanted) {
            actives.push((EntityKind::GameObject, display));
        }
        // The companion page's preview, likewise.
        if let Some(display) = companion_booth.as_deref().and_then(|b| b.display_id) {
            actives.push((EntityKind::Unit, display));
        }

        for (kind, disp) in actives {
            match kind {
                // A player's body resolves through the creature chain (`CreatureDisplayInfo` →
                // `CreatureModelData` → a `Character\…` model), as does a flesh corpse's
                // `CORPSE_FIELD_DISPLAY_ID`.
                EntityKind::Unit | EntityKind::Player | EntityKind::Corpse => {
                    // Peek through `&` first: `as_deref_mut` marks `Creatures` changed, and
                    // `resolve_equipment`'s skip gate reads that.
                    if creatures
                        .as_deref()
                        .is_some_and(|cr| cr.models.get(&disp).is_some_and(|dm| dm.parts.is_some()))
                    {
                        continue;
                    }
                    let Some(held) = creatures.as_mut() else {
                        continue;
                    };
                    // Marked only as a model finishes: a load under way changes nothing they read.
                    let cr = held.bypass_change_detection();
                    if !cr.models.contains_key(&disp) {
                        let dm = new_creature_display(&cr.catalog, disp, &asset_server);
                        cr.models.insert(disp, dm);
                    }
                    if let Some(dm) = cr.models.get_mut(&disp) {
                        if dm.parts.is_none() {
                            build_parts(
                                dm,
                                m2s,
                                wmos,
                                &mut forms,
                                &asset_server,
                                &mut mats,
                                &mut uv,
                                false, // gameobject: no hull collider, no bake variant
                            );
                        }
                        if dm.parts.is_some() {
                            held.set_changed();
                        } else {
                            waiting.0 = true;
                        }
                    }
                }
                EntityKind::GameObject => {
                    // The same peek, though no gate reads this change.
                    if gameobjects
                        .as_deref()
                        .is_some_and(|go| go.models.get(&disp).is_some_and(|dm| dm.parts.is_some()))
                    {
                        continue;
                    }
                    let Some(go) = gameobjects.as_deref_mut() else {
                        continue;
                    };
                    if !go.models.contains_key(&disp) {
                        let dm = new_gameobject_display(&go.catalog, disp, &asset_server);
                        go.models.insert(disp, dm);
                    }
                    if let Some(dm) = go.models.get_mut(&disp) {
                        if dm.parts.is_none() {
                            build_parts(
                                dm,
                                m2s,
                                wmos,
                                &mut forms,
                                &asset_server,
                                &mut mats,
                                &mut uv,
                                true, // gameobject: hull collider and the interior bake variant
                            );
                        }
                        waiting.0 |= dm.parts.is_none();
                    }
                }
                _ => {}
            }
        }

        // Each wanted `(race, sex)` skeleton, built as its M2 lands. Its path needs the race's file
        // string from the char-create data; without it there are no skeletons.
        if let Some(cc) = char_create.as_deref() {
            for key in bones_wanted {
                corpse::ensure_bones_display(&mut bones, &cc.0, key, &asset_server);
                if let Some(dm) = bones.0.get_mut(&key) {
                    if dm.parts.is_none() {
                        build_parts(
                            dm,
                            m2s,
                            wmos,
                            &mut forms,
                            &asset_server,
                            &mut mats,
                            &mut uv,
                            false, // gameobject: a prop body, unit lighting, no hull collider
                        );
                    }
                    waiting.0 |= dm.parts.is_none();
                }
            }
        }
    }

    // Held items, effects and glows: each cache is borrowed `&mut` only while it holds an unbuilt
    // entry, or it would read as changed every frame, and the items' is marked only as one
    // finishes, which has every unit's held items looked at again.
    fn unbuilt<K>(models: &HashMap<K, DisplayModel>) -> bool {
        models.values().any(|dm| dm.parts.is_none())
    }
    if held.as_deref().is_some_and(|h| unbuilt(&h.models)) {
        if let Some(held) = held.as_mut() {
            let mut built = false;
            for dm in held.bypass_change_detection().models.values_mut() {
                if dm.parts.is_none() {
                    build_parts(
                        dm,
                        m2s,
                        wmos,
                        &mut forms,
                        &asset_server,
                        &mut mats,
                        &mut uv,
                        false, // gameobject: held items, unit lighting, no collider
                    );
                    built |= dm.parts.is_some();
                }
            }
            if built {
                held.set_changed();
            }
        }
    }

    // Spell-effect models, keyed by model path.
    if spell_fx.as_deref().is_some_and(|f| unbuilt(&f.models)) {
        if let Some(fx) = spell_fx.as_deref_mut() {
            for dm in fx.models.values_mut() {
                if dm.parts.is_none() {
                    build_parts(
                        dm,
                        m2s,
                        wmos,
                        &mut forms,
                        &asset_server,
                        &mut mats,
                        &mut uv,
                        false, // gameobject: effects, unit lighting, no collider
                    );
                }
            }
        }
    }

    // Item and enchant glow models, path-keyed like the effects.
    if glows.as_deref().is_some_and(|g| unbuilt(&g.models)) {
        if let Some(glows) = glows.as_deref_mut() {
            for dm in glows.models.values_mut() {
                if dm.parts.is_none() {
                    build_parts(
                        dm,
                        m2s,
                        wmos,
                        &mut forms,
                        &asset_server,
                        &mut mats,
                        &mut uv,
                        false, // gameobject: effects, unit lighting, no collider
                    );
                }
            }
        }
    }

    // GameObject art kit models, path-keyed like the glows.
    if art_kits.as_deref().is_some_and(|k| unbuilt(&k.models)) {
        if let Some(kits) = art_kits.as_deref_mut() {
            for dm in kits.models.values_mut() {
                if dm.parts.is_none() {
                    build_parts(
                        dm,
                        m2s,
                        wmos,
                        &mut forms,
                        &asset_server,
                        &mut mats,
                        &mut uv,
                        false, // gameobject: hung on the object as an effect is, no collider
                    );
                }
            }
        }
    }
}

/// Copy each unit's `UNIT_FIELD_FLAGS_2` bit `0x2` into its base model's flag `0x4000`
/// (`0x73e3e1`-`0x73e3fe`), which the scene's draw walk tests to skip the model's batches
/// (`0x821c7f`-`0x821c86`); attached models draw on their own. The unit visibility check reads
/// that flag: with no attached model shown it sets hidden (`0x730fa4`-`0x730fd9`), keeping the
/// unit out of the model list (`0x4f8d57`-`0x4f8e32`) and its base model out of the particle list
/// (`0x4f8e35`-`0x4f8e8c`, `0x828f05`). With a mount model the handoff writes the world model's
/// bits from that verdict (`0x731027`-`0x731082`) and clears the unit's hidden verdict
/// (`0x73106a`, `0x731085`), so the unit stays in the model list while its own emitters stay out.
///
/// Every part is a part of a unit whose bit is clear while no unit has it set, so nothing runs
/// then; the pass after the last one clears its parts.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn apply_unit_base_model_hide(
    mut commands: Commands,
    changed: Query<
        (Entity, &crate::net::ObjectStore, &NetEntity),
        Or<(Changed<crate::net::ObjectStore>, Added<NetEntity>)>,
    >,
    (mut flagged, mut ran): (Local<bevy::ecs::entity::EntityHashSet>, Local<bool>),
    units: Query<(&crate::net::ObjectStore, &NetEntity, Has<mount::MountChild>)>,
    mut parts: Query<&mut benilla_world::model_render::BaseModelPart>,
    attached: Query<
        (&benilla_world::model_fade::ParentModel, &Visibility),
        Without<benilla_world::scene_list::DetachedModel>,
    >,
    mut verdicts: Query<&mut benilla_world::model_render::UnitModelHidden>,
) {
    for (unit, store, net) in &changed {
        if matches!(net.kind, EntityKind::Unit | EntityKind::Player)
            && store.0.unit_flags2() & 0x2 != 0
        {
            flagged.insert(unit);
        } else {
            flagged.remove(&unit);
        }
    }
    flagged.retain(|&unit| units.contains(unit));
    if flagged.is_empty() && !std::mem::take(&mut *ran) {
        return;
    }
    *ran = !flagged.is_empty();
    for mut verdict in &mut verdicts {
        if verdict.hidden || verdict.particles_off {
            verdict.hidden = false;
            verdict.particles_off = false;
        }
    }
    for mut part in &mut parts {
        let hidden = units.get(part.unit).is_ok_and(|(store, net, _)| {
            matches!(net.kind, EntityKind::Unit | EntityKind::Player)
                && store.0.unit_flags2() & 0x2 != 0
        });
        if part.hidden != hidden {
            part.hidden = hidden;
        }
        if !hidden || verdicts.get(part.unit).is_ok_and(|v| v.particles_off) {
            continue;
        }
        // `0x730fad`-`0x730fd1` walks the attached models; none shown sets hidden (`0x730fd3`).
        let shown = attached
            .iter()
            .any(|(parent, vis)| parent.0 == part.unit && *vis != Visibility::Hidden);
        if shown {
            continue;
        }
        let mounted = units.get(part.unit).is_ok_and(|(_, _, mounted)| mounted);
        let value = benilla_world::model_render::UnitModelHidden {
            hidden: !mounted,
            particles_off: true,
        };
        match verdicts.get_mut(part.unit) {
            Ok(mut verdict) => {
                if *verdict != value {
                    *verdict = value;
                }
            }
            Err(_) => {
                commands.entity(part.unit).try_insert(value);
            }
        }
    }
}

/// Write a unit part's animated colour alpha into its `MeshTag` alpha field, the dimming factor of
/// the per-batch `A = instanceAlpha × colourAlpha × weight`, and draw it through its blend twin
/// while that alpha is under 0.99999, a solid batch too (`0x821f52`-`0x821f68`); the `Visibility`
/// authority skips the batch below the reference floor (`0x821ef0`-`0x821efd`) after the writers
/// compose it. Written verbatim, never multiplied in, after the interior classifier; a part under an
/// appear or despawn fade is `apply_render_fade`'s, which folds the factor in, and a model frame's
/// batch its frame's (`crate::portrait`), which folds the frame's alpha in.
#[allow(clippy::type_complexity)]
fn apply_unit_mat_alpha(
    far_twins: Res<benilla_world::model_render::FarSideTwins>,
    mut parts: Query<
        (
            &mut benilla_world::doodad_anim::MatAnim,
            &mut bevy::mesh::MeshTag,
            Option<(
                &benilla_world::model_fade::FadeMaterials,
                &mut MeshMaterial3d<WowModelMaterial>,
                Option<&benilla_world::interior::InteriorLit>,
                Has<benilla_world::model_render::FarSideOfWater>,
            )>,
        ),
        (
            Without<benilla_world::model_fade::RenderFade>,
            Without<benilla_world::model_fade::PendingAppearFade>,
            // A frame's batch takes its frame's alpha, the frame's writer's (`0x9600e0`).
            Without<benilla_world::scene_list::FrameSceneMember>,
        ),
    >,
    mut logged: Local<bool>,
) {
    let mut culled = 0usize;
    for (mut anim, mut tag, materials) in &mut parts {
        if !anim.composes_unit_tag() {
            continue;
        }
        if anim.current <= 0.0 {
            culled += 1;
        }
        let bits = benilla_world::mesh_tag::with_alpha(tag.0, anim.factor);
        if tag.0 != bits {
            tag.0 = bits;
        }
        // Written while partial, against a law change's steady write, and once more on the way
        // back: at full alpha the material is the other writers'.
        let partial = benilla_world::model_render::is_partial_alpha(anim.current);
        if !partial && !anim.blended {
            continue;
        }
        if anim.blended != partial {
            anim.blended = partial;
        }
        if let Some((fm, mut mat, lit, far_side)) = materials {
            let want = benilla_world::model_render::far_resolved(
                fm.material_for(lit, partial),
                far_side,
                &far_twins,
            );
            if mat.0 != *want {
                mat.0 = want.clone();
            }
        }
    }
    // Logged once, the first frame a unit batch reaches the `A <= 0` cull; the debug panel's
    // material meter has the live count.
    if !*logged && culled > 0 {
        *logged = true;
        info!("unit material alpha: {culled} batch(es) culled at A <= 0 (the first frame any did)");
    }
}

#[cfg(test)]
mod alpha_1819_tests;

#[cfg(test)]
mod scene_alpha_tests;

#[cfg(test)]
mod world_unit_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// The unit parts that come and go, or land frames after the rest: a table column would split
    /// the unit tables every query walks, once per order they arrive in (`DisplayFacing` is held
    /// to the same in its own module).
    #[test]
    fn late_unit_parts_are_sparse_sets() {
        use bevy::ecs::component::StorageType;
        for (name, storage) in [
            ("Spline", <crate::net::Spline as Component>::STORAGE_TYPE),
            (
                "VisualAttached",
                <VisualAttached as Component>::STORAGE_TYPE,
            ),
            (
                "WmoPropsResolved",
                <wmo_props::WmoPropsResolved as Component>::STORAGE_TYPE,
            ),
            ("StalkerModel", <StalkerModel as Component>::STORAGE_TYPE),
        ] {
            assert_eq!(storage, StorageType::SparseSet, "{name}");
        }
    }

    fn net(kind: EntityKind, scale: f32) -> NetEntity {
        NetEntity {
            kind,
            display_id: None,
            scale,
        }
    }

    #[test]
    fn every_wire_body_becomes_a_world_unit_and_the_viewer_is_marked() {
        let mut app = App::new();
        let plain = app.world_mut().spawn(net(EntityKind::Unit, 1.25)).id();
        let chest = app.world_mut().spawn(net(EntityKind::GameObject, 1.0)).id();
        let unflagged = app
            .world_mut()
            .spawn((net(EntityKind::Unit, 1.0), NoLiquidFlags))
            .id();
        let me = app
            .world_mut()
            .spawn((
                net(EntityKind::Player, 1.0),
                crate::net::Embodied,
                collision_height::CollisionHeight(2.5),
            ))
            .id();

        app.world_mut()
            .run_system_once(publish_world_units)
            .expect("reconciler runs");

        let w = app.world();
        let unit = w
            .get::<benilla_world::world_unit::WorldUnit>(plain)
            .expect("a wire body is a world unit");
        assert!(unit.wades, "a creature displaces water");
        assert_eq!(unit.scale, 1.25);
        assert_eq!(
            unit.height,
            collision_height::CollisionHeight::default().0,
            "an unresolved height reads as the CLIENT's ctor default, never 0.0 — at zero every \
             depth line collapses and the body swims on dry land (see the type's own doc)"
        );

        // `benilla-world` has no `TYPEID`: only the reconciler tells a creature from a GameObject.
        assert!(
            !w.get::<benilla_world::world_unit::WorldUnit>(chest)
                .expect("a GameObject is still a body the world can shade and room-claim")
                .wades,
            "…but a chest standing in a lake makes no ripple"
        );
        // The shadow maps tell a creature from an object by this field, indoors as out.
        let unflagged = w
            .get::<benilla_world::world_unit::WorldUnit>(unflagged)
            .expect("a unit without the liquid's flags is a body all the same");
        assert!(unflagged.wades && unflagged.character_light, "and a unit");

        let mine = w
            .get::<benilla_world::world_unit::WorldUnit>(me)
            .expect("so is the avatar's");
        assert!(mine.wades, "and so does a player");
        assert_eq!(mine.height, 2.5, "the collision cylinder travels with it");
        assert!(
            w.get::<benilla_world::world_unit::ViewerUnit>(me).is_some(),
            "and the eye's own body is marked, which is what first-person feathering filters on"
        );
        assert!(
            w.get::<benilla_world::world_unit::ViewerUnit>(plain)
                .is_none(),
            "…and nothing else is"
        );
    }

    /// A unit made with the static flag `0x2000` links into every room its model's box overlaps
    /// (`0x7c2fc4`), from half its collision height, and is published again when that box lands; a
    /// plain unit takes the one room under it.
    #[test]
    fn a_unit_flagged_for_all_rooms_carries_its_models_link_box() {
        use benilla_world::{scene_list::SceneBounds, world_unit::WorldUnit};
        let mut app = App::new();
        app.add_systems(Update, publish_world_units);
        let bounds = SceneBounds {
            bbox: [Vec3::splat(-2.0), Vec3::splat(3.0)],
            radius: 3.0,
        };
        let height = collision_height::CollisionHeight(4.0);
        let flagged = app
            .world_mut()
            .spawn((net(EntityKind::Unit, 1.0), height, NoLiquidFlags))
            .id();
        let plain = app
            .world_mut()
            .spawn((net(EntityKind::Unit, 1.0), height, bounds))
            .id();
        app.update();
        let link = |app: &App, e| app.world().get::<WorldUnit>(e).unwrap().link;
        assert_eq!(link(&app, flagged).unwrap().bbox, [Vec3::ZERO; 2]);

        app.world_mut().entity_mut(flagged).insert(bounds);
        app.update();
        let linked = link(&app, flagged).unwrap();
        assert_eq!(linked.anchor, Vec3::new(0.0, 2.0, 0.0));
        assert_eq!(linked.bbox, bounds.bbox);
        assert!(!app.world().get::<WorldUnit>(flagged).unwrap().head_links);
        assert_eq!(link(&app, plain), None);
    }

    #[test]
    fn the_viewer_marker_follows_self_player_off_as_well_as_on() {
        let mut app = App::new();
        let me = app
            .world_mut()
            .spawn((net(EntityKind::Player, 1.0), crate::net::Embodied))
            .id();
        app.world_mut()
            .run_system_once(publish_world_units)
            .expect("reconciler runs");
        assert!(app
            .world()
            .get::<benilla_world::world_unit::ViewerUnit>(me)
            .is_some());

        app.world_mut()
            .entity_mut(me)
            .remove::<crate::net::Embodied>();
        app.world_mut()
            .run_system_once(publish_world_units)
            .expect("reconciler runs");
        assert!(
            app.world()
                .get::<benilla_world::world_unit::ViewerUnit>(me)
                .is_none(),
            "the marker is reconciled off, not left behind"
        );
    }

    /// A unit and a GameObject entering the map take the map entity list's two ends (`0x7c0670`):
    /// the GameObject head-links (`0x743760`'s flags 11 bit 3) and takes a decreasing key, the unit
    /// tail-links and takes an increasing one, across frames.
    #[test]
    fn new_units_and_game_objects_take_the_map_entity_lists_two_ends() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<MapLinks>()
            .add_observer(queue_map_link_order)
            .add_systems(Update, stamp_arrivals);
        let order = |app: &App, e: Entity| {
            app.world()
                .get::<benilla_world::scene_list::MapLinkOrder>(e)
                .map(|o| o.0)
        };
        let unit1 = app.world_mut().spawn(net(EntityKind::Unit, 1.0)).id();
        app.update();
        let go1 = app.world_mut().spawn(net(EntityKind::GameObject, 1.0)).id();
        app.update();
        let unit2 = app.world_mut().spawn(net(EntityKind::Unit, 1.0)).id();
        app.update();
        assert_eq!(order(&app, unit1), Some(1), "the first tail-linked entity");
        assert_eq!(
            order(&app, go1),
            Some(-1),
            "the head-linked GameObject goes in front of it"
        );
        assert_eq!(
            order(&app, unit2),
            Some(2),
            "the next tail-linked entity goes behind"
        );
    }

    /// A unit whose creature template's `type_flags` has bit `0x400000` head-links the map entity
    /// list (`0x715d90`, `0x743760`'s flag 8 at `0x7c0670`), as a GameObject does; a unit with no
    /// record or the bit clear tail-links it.
    #[test]
    fn a_unit_with_the_template_flag_head_links_the_map_entity_list() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<MapLinks>()
            .init_resource::<crate::names::NameCache>()
            .add_observer(queue_map_link_order)
            .add_systems(Update, stamp_arrivals);
        app.world_mut()
            .resource_mut::<crate::names::NameCache>()
            .insert_creature(
                7,
                Some(crate::names::CreatureRecord {
                    type_flags: 0x40_0000,
                    ..Default::default()
                }),
            );
        app.world_mut()
            .resource_mut::<crate::names::NameCache>()
            .insert_creature(
                8,
                Some(crate::names::CreatureRecord {
                    type_flags: 0,
                    ..Default::default()
                }),
            );
        let order = |app: &App, e: Entity| {
            app.world()
                .get::<benilla_world::scene_list::MapLinkOrder>(e)
                .map(|o| o.0)
        };
        let store = |entry: u32| {
            crate::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_ENTRY,
                entry,
            )]))
        };
        let plain = app
            .world_mut()
            .spawn((net(EntityKind::Unit, 1.0), store(9)))
            .id();
        app.update();
        let head = app
            .world_mut()
            .spawn((net(EntityKind::Unit, 1.0), store(7)))
            .id();
        app.update();
        let clear = app
            .world_mut()
            .spawn((net(EntityKind::Unit, 1.0), store(8)))
            .id();
        app.update();
        assert_eq!(order(&app, plain), Some(1), "no record: tail-linked");
        assert_eq!(order(&app, head), Some(-1), "the flagged unit head-links");
        assert_eq!(order(&app, clear), Some(2), "the bit clear: tail-linked");
        // The same create flag withholds the liquid's row flags (`0x781ac6`, `0x7a1c44`).
        for (unit, want) in [(plain, false), (head, true), (clear, false)] {
            assert_eq!(app.world().get::<NoLiquidFlags>(unit).is_some(), want);
        }
    }
}

#[cfg(test)]
mod own_alpha_tests {
    use super::*;
    use benilla_formats::{AlphaAnim, AlphaSeq, ScalarAnim};
    use benilla_world::doodad_anim::MatAnim;
    use benilla_world::model_fade::FadeMaterials;
    use bevy::mesh::MeshTag;

    fn constant(alpha: f32) -> std::sync::Arc<AlphaAnim> {
        let weight = Some(ScalarAnim {
            period: 0.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, alpha)],
        });
        let anim = AlphaAnim::new(vec![AlphaSeq {
            color: None,
            weight,
        }]);
        std::sync::Arc::new(anim.expect("a constant is worth carrying"))
    }

    /// A model frame's batch takes its alpha from its frame, not from the unit lane: 12340 folds the
    /// frame's alpha into the copy's model (`0x9600e0`, `[copy+0x178]`), which the frame's walk
    /// floors (`0x821ef0`), so the world's unit writer never touches a frame's scene. With a partial
    /// alpha of its own, a world batch's tag and material are the unit lane's; the same batch in a
    /// frame's scene keeps both as they were (its frame's writer sets them).
    #[test]
    fn the_unit_lane_leaves_a_frames_batch_to_its_frame() {
        let mut app = App::new();
        app.init_resource::<benilla_world::model_render::FarSideTwins>()
            .add_systems(Update, apply_unit_mat_alpha);
        let cutout: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("c0000000-0000-4000-8000-0000000000c1");
        let blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("b0000000-0000-4000-8000-0000000000c2");
        let part = |app: &mut App| {
            let mut anim = MatAnim::resting(constant(0.6));
            anim.current = 0.6;
            anim.factor = 0.6;
            app.world_mut()
                .spawn((
                    anim,
                    MeshTag(0),
                    MeshMaterial3d(cutout.clone()),
                    FadeMaterials {
                        cutout: cutout.clone(),
                        blend: blend.clone(),
                        bake_blend: None,
                        zfill: None,
                        always_transparent: false,
                        instance_alpha: 1.0,
                    },
                ))
                .id()
        };
        let world_part = part(&mut app);
        let frame_part = part(&mut app);
        app.world_mut()
            .entity_mut(frame_part)
            .insert(benilla_world::scene_list::FrameSceneMember);
        app.update();
        let world = app.world();
        let drawn = |e: Entity| {
            (
                world.get::<MeshTag>(e).unwrap().0,
                world
                    .get::<MeshMaterial3d<WowModelMaterial>>(e)
                    .unwrap()
                    .0
                    .clone(),
            )
        };
        let (tag, material) = drawn(world_part);
        assert_ne!(tag, 0, "the unit lane writes the world batch's alpha");
        assert_eq!(material, blend, "and blends it");
        assert_eq!(
            drawn(frame_part),
            (0, cutout),
            "the frame's batch is its frame's"
        );
    }

    /// The motorcycle's glass and `Helm_Magic_B_01`'s solid shell: 12340 blends a solid batch below
    /// an alpha of 0.99999 (`0x821f52`-`0x821f68`), on a unit and on an item alike, and draws it
    /// solid again at it. At full alpha the lane leaves the material to its other writers.
    #[test]
    fn a_solid_unit_or_item_batch_draws_its_blend_twin_at_a_partial_alpha() {
        let mut app = App::new();
        app.init_resource::<benilla_world::model_render::FarSideTwins>()
            .add_systems(Update, apply_unit_mat_alpha);
        let cutout: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("c0000000-0000-4000-8000-0000000000b1");
        let blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("b0000000-0000-4000-8000-0000000000b2");
        let other: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("d0000000-0000-4000-8000-0000000000b3");
        let unit = app.world_mut().spawn_empty().id();
        for anim in [
            MatAnim::following(constant(0.6), unit),
            MatAnim::resting(constant(0.6)),
        ] {
            let part = app
                .world_mut()
                .spawn((
                    anim,
                    MeshTag(0),
                    MeshMaterial3d(cutout.clone()),
                    FadeMaterials {
                        cutout: cutout.clone(),
                        blend: blend.clone(),
                        bake_blend: None,
                        zfill: None,
                        always_transparent: false,
                        instance_alpha: 1.0,
                    },
                ))
                .id();
            let mut drawn = |alpha: f32| {
                app.world_mut().get_mut::<MatAnim>(part).unwrap().current = alpha;
                app.update();
                app.world()
                    .get::<MeshMaterial3d<WowModelMaterial>>(part)
                    .unwrap()
                    .0
                    .clone()
            };
            assert_eq!(drawn(0.6), blend);
            assert_eq!(drawn(0.99998), blend);
            assert_eq!(drawn(0.99999), cutout);
            app.world_mut()
                .get_mut::<MeshMaterial3d<WowModelMaterial>>(part)
                .unwrap()
                .0 = other.clone();
            app.update();
            assert_eq!(
                app.world()
                    .get::<MeshMaterial3d<WowModelMaterial>>(part)
                    .unwrap()
                    .0,
                other,
                "another writer's fade stands"
            );
        }
    }
}

#[cfg(test)]
mod display_mirror_tests {
    use super::*;
    use crate::portrait::PortraitSeat;

    /// A one-bone model whose Stand loops one sequence: `moves` says whether that Stand poses the
    /// bone, as an item, a glow or an effect model may.
    pub(super) fn model_whose_idle(moves: bool) -> crate::entities::display::DisplayModel {
        let mut dm = crate::entities::display::empty_shell();
        dm.parts = Some(vec![part(None), part(None)]);
        dm.skeleton = benilla_assets::ModelSkeleton {
            joints: vec![benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            ..Default::default()
        };
        dm.inverse_bindposes = Some(Handle::default());
        // Stand's pose source: bone 0 keyed down from its rest, or at its rest.
        let mut pose = benilla_assets::PoseSource {
            bone_parents: vec![-1],
            bone_key_ids: vec![-1],
            ..Default::default()
        };
        let mut clip = benilla_assets::PoseClip::default();
        clip.push(benilla_assets::PoseBone {
            bone: 0,
            translation: benilla_assets::PoseTrack::new(&[(
                0.0,
                if moves {
                    Vec3::new(0.0, -0.2, 0.0)
                } else {
                    Vec3::ZERO
                },
            )]),
            rotation: benilla_assets::PoseTrack::default(),
            scale: benilla_assets::PoseTrack::default(),
        });
        pose.clips.push(clip);
        dm.animations = Some(benilla_assets::ModelAnimations {
            clips: vec![benilla_assets::AnimClip {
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
                events: Vec::new().into(),
                frequency: 0,
                replay: (0, 0),
                poses_bones: moves,
                outgoing_clamps: false,
            }],
            playable_animation_lookup: Vec::new(),
            animation_lookup: vec![0],
            global_bones: Vec::new(),
            first_seq: moves.then_some(0),
            pose: std::sync::Arc::new(pose),
        });
        dm
    }

    /// One synthetic batch, plain or camera-facing on `bone`.
    pub(super) fn part(billboard: Option<u16>) -> crate::entities::display::EntityPart {
        crate::entities::display::EntityPart {
            mesh: Handle::default(),
            geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh::default()),
            aabb: None,
            skinned_mesh: Some(Handle::default()),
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
            billboard: billboard.map(|bone| benilla_assets::BillboardInfo {
                pivot: Vec3::ZERO,
                bone,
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

    fn creatures(display_id: u32, dm: crate::entities::display::DisplayModel) -> Creatures {
        let mut c = Creatures {
            catalog: Default::default(),
            models: HashMap::new(),
        };
        c.models.insert(display_id, dm);
        c
    }

    #[test]
    fn a_display_mirror_carries_every_batch_and_splits_the_camera_facing_ones() {
        let mut dm = crate::entities::display::empty_shell();
        let alpha = benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
            color: None,
            weight: Some(benilla_formats::ScalarAnim {
                period: 0.0,
                step: true,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, 0.2)],
            }),
        }])
        .map(std::sync::Arc::new);
        let dimmed = |bone| crate::entities::display::EntityPart {
            alpha_anim: alpha.clone(),
            geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh {
                sort: Some(benilla_formats::BatchSort {
                    priority_plane: 3,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..part(bone)
        };
        dm.parts = Some(vec![dimmed(None), dimmed(Some(17)), part(None)]);
        let c = creatures(4449, dm);

        let (parts, cards) = c.display_mirror(4449).expect("the model is built");
        assert_eq!(parts.len(), 2, "the two plain batches are ordinary parts");
        assert_eq!(
            cards.len(),
            1,
            "the camera-facing batch is a card, not a part"
        );
        assert_eq!(cards[0].bone, 17, "the card keeps its own billboard bone");
        assert_eq!(
            cards[0].seat,
            PortraitSeat::Body,
            "a creature's own batch is the host model's — its bone's booth joint already bakes the \
             pivot, so it takes no rider offset"
        );
        assert!(cards[0].loops.alpha.is_some() && parts[0].loops.alpha.is_some());
        assert!(parts[1].loops.alpha.is_none(), "an opaque batch has none");
        let plane = |s: Option<benilla_formats::BatchSort>| s.map(|s| s.priority_plane);
        assert_eq!(
            (plane(cards[0].sort), plane(parts[0].sort)),
            (Some(3), Some(3))
        );
        assert!(
            cards[0].attach.is_none(),
            "a batch of the host model itself sits in no M2 attachment node"
        );
        assert!(
            parts.iter().all(|p| p.skinned_mesh.is_some()),
            "the skinned twin travels — the booth poses it at Stand on its own skeleton"
        );
    }

    #[test]
    fn a_display_still_loading_mirrors_nothing() {
        let c = creatures(4449, crate::entities::display::empty_shell());
        assert!(c.display_mirror(4449).is_none(), "parts not built yet");
        assert!(c.display_mirror(1).is_none(), "unknown display");
    }
}

#[cfg(test)]
mod overhead_slot_tests {
    use super::*;

    /// A body model authoring exactly `slots`.
    fn body(slots: &[u16]) -> BoneAttach {
        BoneAttach {
            points: slots.iter().map(|&s| (s, (0u16, Vec3::ZERO))).collect(),
            markers: HashMap::new(),
        }
    }

    /// The marker attach's slot pick. A character body (HumanMale) authors both slots, a Kobold
    /// only 18.
    #[test]
    fn twenty_nine_needs_both_a_mount_model_and_the_authored_point() {
        let both = body(&[ATTACH_OVERHEAD, ATTACH_OVERHEAD_MOUNTED]);
        assert_eq!(overhead_slot(&both, false), Some(ATTACH_OVERHEAD));
        assert_eq!(overhead_slot(&both, true), Some(ATTACH_OVERHEAD_MOUNTED));

        let plain = body(&[ATTACH_OVERHEAD]);
        assert_eq!(overhead_slot(&plain, false), Some(ATTACH_OVERHEAD));
        assert_eq!(
            overhead_slot(&plain, true),
            Some(ATTACH_OVERHEAD),
            "no 29 on the body ⇒ the mounted leg falls back to 18, like the client"
        );

        let mounted_only = body(&[ATTACH_OVERHEAD_MOUNTED]);
        assert_eq!(
            overhead_slot(&mounted_only, false),
            None,
            "29 is never the unmounted fallback — the fallback is 18 or nothing"
        );
        assert_eq!(
            overhead_slot(&mounted_only, true),
            Some(ATTACH_OVERHEAD_MOUNTED)
        );

        assert_eq!(overhead_slot(&body(&[]), true), None, "never parented");
    }
}

#[cfg(test)]
mod attach_bias_tests {
    use super::*;

    /// The table, verbatim; animation events reach it by ids 17 and 1.
    #[test]
    fn the_z_bias_table_is_the_reference_row_for_ever_id() {
        assert_eq!(ATTACH_Z_BIAS.len(), 50, "ids 0..=49");
        assert_eq!(ATTACH_Z_BIAS[17], 2.0, "$CSD's fallback lift");
        assert_eq!(ATTACH_Z_BIAS[1], 1.0, "a whiffed $CSS's");
        // Values other than 1.0 and 1.5, where a transcription slip shows.
        assert_eq!(ATTACH_Z_BIAS[19], 0.0);
        assert_eq!(ATTACH_Z_BIAS[29], 3.0);
        assert_eq!(ATTACH_Z_BIAS[18], 2.5);
        // Out of range reads as no lift, matching the reference's unsigned `id <= 49` (`0x746c90`).
        assert_eq!(ATTACH_Z_BIAS.get(50), None);
    }

    /// The ids past 36, up to the last the reference reads (`0x746c8d`).
    #[test]
    fn fixed_heights_through_the_last_attachment() {
        assert_eq!(ATTACH_Z_BIAS.get(37), Some(&2.5));
        assert_eq!(ATTACH_Z_BIAS.get(38), Some(&1.5));
        assert_eq!(ATTACH_Z_BIAS.get(39..49), Some([0.0; 10].as_slice()));
        assert_eq!(ATTACH_Z_BIAS.get(49), Some(&1.0));
    }
}

#[cfg(test)]
mod map_model_tests;

#[cfg(test)]
mod map_link_walk_tests {
    use super::*;
    use crate::creature_anim::AnimSoundEvent;
    use benilla_assets::coords::wow_to_bevy;
    use benilla_world::rig_anim::{advance_anim_clock, AnimClock, AnimPlayer, ArmParams};
    use benilla_world::view::{ViewDistance, WorldCamera};

    /// One looping 1 s clip with a `$TST` key at 0.5 s.
    fn keyed_clip() -> benilla_assets::ModelAnimations {
        benilla_assets::ModelAnimations {
            clips: vec![benilla_assets::AnimClip {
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
                events: vec![benilla_assets::ClipEvent {
                    time: 0.5,
                    ident: *b"$TST",
                    data: 0,
                    bone: 0,
                    offset: Vec3::ZERO,
                    point: Vec3::ZERO,
                }]
                .into(),
                frequency: 0,
                replay: (0, 0),
                poses_bones: false,
                outgoing_clamps: false,
            }],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// Two animated GameObjects 40 yd ahead of a camera facing WoW +X, in one bucket, whose wire
    /// creates land `first` then the other; the `$TST` keys the scene walk fires, in order.
    fn fired_after_creates(first_is_a: bool) -> (Entity, Entity, Vec<Entity>) {
        use bevy::time::TimeUpdateStrategy;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<benilla_assets::WmoModel>();
        app.init_resource::<AnimClock>()
            .init_resource::<ViewDistance>()
            .init_resource::<MapLinks>()
            .init_resource::<benilla_world::rig_anim::MovedModels>()
            .init_resource::<crate::scene_keys::AnimateList>()
            .init_resource::<benilla_world::scene_list::GroupCulls>()
            .init_resource::<benilla_world::scene_doodads::SceneDoodads>()
            .init_resource::<benilla_world::ext_shadow::EntityCasts>()
            .init_resource::<benilla_world::occlusion::OcclusionQueries>()
            .init_resource::<benilla_world::wmo_portal::SortPortalView>()
            .add_message::<AnimSoundEvent>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(200),
            ))
            .add_observer(queue_map_link_order)
            .add_systems(Update, stamp_arrivals)
            .add_systems(
                PostUpdate,
                (
                    advance_anim_clock,
                    crate::scene_keys::cull_scene_anim_list,
                    crate::scene_keys::fire_scene_anim_keys,
                )
                    .chain(),
            );
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::from(
                Transform::IDENTITY.looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y),
            ),
            Projection::Perspective(bevy::camera::PerspectiveProjection {
                fov: std::f32::consts::FRAC_PI_2,
                aspect_ratio: 1.0,
                near: 0.1,
                far: 1000.0,
                ..default()
            }),
        ));
        let mut go = |y: f32| {
            let anims = keyed_clip();
            let mut player = AnimPlayer::default();
            player.arm_bone(
                0,
                0,
                &anims.clips[0],
                ArmParams::default(),
                &AnimClock::at(0),
            );
            app.world_mut()
                .spawn((
                    crate::go_anim::GoAnim::seen_in(crate::go_anim::GO_STATE_READY),
                    anims,
                    player,
                    GlobalTransform::from_translation(wow_to_bevy([40.0, y, 0.0])),
                ))
                .id()
        };
        let a = go(0.0);
        let b = go(1.0);
        // The wire creates, in order: each enters the map entity list as it is created.
        let order = if first_is_a { [a, b] } else { [b, a] };
        for e in order {
            app.world_mut().entity_mut(e).insert(NetEntity {
                kind: EntityKind::GameObject,
                display_id: None,
                scale: 1.0,
            });
        }
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        for _ in 0..4 {
            app.update();
        }
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        let fired = cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST")
            .map(|ev| ev.entity)
            .collect();
        (a, b, fired)
    }

    /// Two GameObjects in one bucket fire in the map entity list's order whichever entity is which: each create head-links the list (`0x7c0670` via `0x781a10`'s flag bit 3), the bucket walk takes the list from its head (`0x7b5590`), head-linking each into the bucket (`0x792f46`), and the key walk runs that set order backwards, so the later create fires first.
    #[test]
    fn the_later_created_game_object_in_a_bucket_fires_its_keys_first() {
        let (a, b, fired) = fired_after_creates(true);
        assert_eq!(fired, [b, a], "b was created last, at the list's head");
        let (a, b, fired) = fired_after_creates(false);
        assert_eq!(fired, [a, b], "a was created last, at the list's head");
    }
}
