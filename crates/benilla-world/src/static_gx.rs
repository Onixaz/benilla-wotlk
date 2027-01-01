//! The retained static-world pass seam: intake batch descriptors and the trait handle through
//! which `terrain_stream`, `interact` and `lighting` talk to `benilla-scene`'s `StaticGx` without
//! `benilla-world` depending on `benilla-scene`.

use std::any::Any;
use std::sync::Arc;

use bevy::camera::primitives::Aabb;
use bevy::prelude::*;

use crate::interact::WorldObject;
use crate::interact::{PickSource, RayHit};
use crate::model_render::ShadeSel;
pub use crate::schedule::StaticGxBake;
use benilla_formats::{ModelBlend, RenderSubmesh, WmoBatchClass};

/// Record column w, bit 14: the item's interior fog lane, read by `static_gx.wgsl`. Bit 0 is the
/// kill bit and bits 1..=13 the probe slot (a WMO item: its group-lamp slot).
pub const RECORD_FOG_BIT: u32 = 1 << 14;

/// A record's column w but its fog bit ([`RECORD_FOG_BIT`]): the kill bit, then an interior prop's
/// probe slot or a WMO item's group-lamp slot in bits 1..=13, which `static_gx.wgsl` reads back.
pub fn record_flags(kill: u32, slot: u16) -> u32 {
    kill | (u32::from(slot) << 1)
}

/// On unless `WOW_STATIC_GX=0`; read once, and the plugin registers nothing when off.
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WOW_STATIC_GX").as_deref() != Ok("0"))
}

/// `WOW_STATIC_GX_FADE=0`: fader batches fall back to the entity path; the rest is unaffected.
pub fn fade_lane_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| matches!(std::env::var("WOW_STATIC_GX_FADE").as_deref(), Ok("0")))
}

/// The divert hook's per-call facts, gathered at `assemble.rs`'s gate.
pub struct GxBatch<'a> {
    pub geometry: &'a Arc<RenderSubmesh>,
    pub transform: Transform,
    /// The placement's shared identity, the pick's answer for geometry no entity owns.
    pub object: &'a Arc<WorldObject>,
    /// The batch's model-local build-time bound, for the pick's broad phase.
    pub aabb: Option<Aabb>,
    /// The owner tile: a cell item's release key, unread for region items.
    pub owner: (i32, i32),
    pub texture: Option<Handle<bevy::image::Image>>,
    pub blend: ModelBlend,
    pub two_sided: bool,
    pub unlit: bool,
    pub fog_policy: benilla_formats::FogPolicy,
    pub env_map: bool,
    pub no_depth_write: bool,
    pub no_depth_test: bool,
    /// Unread for WMO group batches, whose entity material never reads it.
    pub shade: ShadeSel,
    /// `Some` for a WMO group-geometry batch.
    pub wmo: Option<GxWmoBatch>,
    /// `Some` for a WMO-prop batch.
    pub prop: Option<GxPropBatch>,
    /// `Some` for a fader batch: its exile seed. Never set on WMO or prop batches.
    pub fade: Option<GxFadeSeed>,
}

/// The prop half of [`GxBatch`]: the building's instance entity (region key, PVS source and
/// lifetime), the rooms naming the prop (empty: always admitted) and its probe slot.
pub struct GxPropBatch {
    pub instance: Entity,
    pub groups: Arc<[u16]>,
    pub slot: Option<u16>,
    /// The prop's index in its building's doodad list, its fader key: a building's props all
    /// carry the placement's object id.
    pub key: u32,
}

/// The fader half of [`GxBatch`]: the fade sphere and the bundle the exile respawns.
pub struct GxFadeSeed {
    /// The placed box's largest side in yards; selects the fade level.
    pub size: f32,
    /// Model-local bbox centre; the fade distance is measured to its world image.
    pub local_center: Vec3,
    /// The placement's world bounding-sphere radius, about the centre's world image: its exiled
    /// entities' exterior test.
    pub radius: f32,
    pub stat_mesh: Handle<Mesh>,
    pub aabb: Option<Aabb>,
    pub cutout: Handle<benilla_assets::materials::WowModelMaterial>,
    pub blend: Handle<benilla_assets::materials::WowModelMaterial>,
}

/// The population a diverted batch joins: cells release by owner tile, regions by instance.
pub enum GxSite<'a> {
    /// A world-static ADT doodad placement: cell items.
    Doodad { owner: (i32, i32) },
    /// A WMO placement's group geometry, with the per-batch group map (`WmoModel::submesh_group`).
    Wmo { instance: Entity, groups: &'a [u16] },
    /// A WMO doodad prop: the building's instance entity, the rooms that name the prop and its
    /// probe slot. A placement without an instance has no PVS key and is declined.
    Prop {
        instance: Entity,
        groups: &'a Arc<[u16]>,
        slot: Option<u16>,
        /// [`GxPropBatch::key`].
        key: u32,
    },
}

/// The WMO half of [`GxBatch`].
pub struct GxWmoBatch {
    /// The placement's `WmoPortalInstance` entity: the region key and the PVS source.
    pub instance: Entity,
    /// Absolute group index in the building: the PVS bit this batch selects on.
    pub group: u16,
    /// The group is a true interior (`MOGI & 0x48 == 0`).
    pub interior: bool,
    /// The MOBA batch class (INT, TRANS, EXT), the lighting lane on interior groups.
    pub class: Option<WmoBatchClass>,
    /// The MOMT SIDN night-glow colour.
    pub sidn: Option<[u8; 3]>,
    /// The MOMT WINDOW midpoint-light flag.
    pub window: bool,
    /// The MOHD ambient when the root lights by the unified law (MOHD `0x2`).
    pub unified: Option<[u8; 3]>,
    /// The authored batch order (batch index + 1), for the coplanar-MOBA clip-z nudge.
    pub batch_order: u16,
}

/// The interface `benilla-scene`'s retained static pass implements for `benilla-world` consumers.
pub trait StaticGxPass: PickSource + Any + Send + Sync {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn divert(&mut self, batch: GxBatch<'_>) -> bool;
    fn tally_prop_declined(&mut self, no_instance: bool);
    fn undrawn_regions(&self) -> usize;
    fn release_owner(&mut self, owner: (i32, i32));
    fn flush_now(&mut self);
    fn clear(&mut self);
    fn has_wmo_region(&self, instance: Entity) -> bool;
    fn cast_doodad_occluders(&self, ray: Ray3d, max: f32) -> Option<f32>;
    fn wmo_census(&self) -> (usize, usize, usize);
    fn draw_census(&self) -> (usize, usize, usize);
}

/// Resource wrapper holding `benilla-scene`'s `StaticGx` behind [`StaticGxPass`].
#[derive(Resource)]
pub struct StaticGxHandle(pub Box<dyn StaticGxPass>);

impl StaticGxHandle {
    pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        self.0.as_any().downcast_ref::<T>()
    }

    pub fn downcast_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.0.as_any_mut().downcast_mut::<T>()
    }

    pub fn divert(&mut self, batch: GxBatch<'_>) -> bool {
        self.0.divert(batch)
    }

    pub fn tally_prop_declined(&mut self, no_instance: bool) {
        self.0.tally_prop_declined(no_instance);
    }

    pub fn undrawn_regions(&self) -> usize {
        self.0.undrawn_regions()
    }

    pub fn release_owner(&mut self, owner: (i32, i32)) {
        self.0.release_owner(owner);
    }

    pub fn flush_now(&mut self) {
        self.0.flush_now();
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn has_wmo_region(&self, instance: Entity) -> bool {
        self.0.has_wmo_region(instance)
    }

    pub fn cast_doodad_occluders(&self, ray: Ray3d, max: f32) -> Option<f32> {
        self.0.cast_doodad_occluders(ray, max)
    }

    pub fn wmo_census(&self) -> (usize, usize, usize) {
        self.0.wmo_census()
    }

    pub fn draw_census(&self) -> (usize, usize, usize) {
        self.0.draw_census()
    }
}

impl PickSource for StaticGxHandle {
    fn cast_objects(&self, ray: Ray3d, all_hits: bool, out: &mut Vec<(Arc<WorldObject>, RayHit)>) {
        self.0.cast_objects(ray, all_hits, out);
    }
}
