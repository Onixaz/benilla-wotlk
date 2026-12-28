//! The retained static-world pass, on unless `WOW_STATIC_GX=0`: ADT doodads, WMO group geometry
//! and WMO doodad props draw from retained, recentred buffers in one render node instead of
//! bevy_pbr, at pixel parity with the entity path (`WOW_STATIC_MERGE=0 WOW_STATIC_GX=0`).
//! Visibility is a CPU scene walk feeding retained draws, the reference's own shape. Only fade-1
//! content draws here: a placement inside its fade band is exiled to ordinary entities.
//!
//! Declined batches fall through to the merge or entity path, counted in a census: env-mapped
//! (`texture_unit_lookup > 2`, view-generated UVs), depth-flagged, the `ShadeSel::Rig` family,
//! exterior fader props under `WOW_STATIC_GX_FADE=0`, and props of a placement without a portal
//! instance.

use bevy::camera::primitives::Aabb;
use bevy::mesh::MeshVertexAttribute;
use bevy::prelude::*;
use bevy::render::render_resource::VertexFormat;
use std::sync::Arc;

use crate::model_render::ShadeSel;
use benilla_formats::{ModelBlend, RenderSubmesh, WmoBatchClass};

mod bake;
mod cull;
mod pick;
mod pool;
mod render;
// The record's flag column, which the group-lamp tests read back through `static_gx.wgsl`.
#[cfg(test)]
pub(crate) use render::{record_flags, RECORD_FOG_BIT};

/// The doodad spatial cell, a quarter ADT tile (133⅓ yd), as `terrain_stream::merge::CELL`.
const CELL: f32 = 533.333_3 / 4.0;

/// Quiet frames before a dirty cell's first bake (~¼ s at 60 Hz).
const IDLE_FRAMES: u32 = 15;
/// Quiet frames before a published cell re-bakes (~2 s), wider than the admission trickle's gaps.
const REBAKE_FRAMES: u32 = 120;
/// A dirty cell this old (~10 s) bakes even if never quiet, so a trickle cannot starve it.
const MAX_DIRTY_FRAMES: u32 = 600;

/// Per-vertex word: the item index in bits 0..16, flag bits above, as `static_gx.wgsl` reads it.
pub const ATTRIBUTE_GX_WORD: MeshVertexAttribute =
    MeshVertexAttribute::new("Gx_Word", 988_101, VertexFormat::Uint32);
/// Per-vertex point-light anchor: the placement's world origin, as in `wow_model.wgsl`. A WMO item
/// takes its group's lamps by its record's slot instead ([`crate::lighting::group_lamps`]).
pub const ATTRIBUTE_GX_ANCHOR: MeshVertexAttribute =
    MeshVertexAttribute::new("Gx_Anchor", 988_102, VertexFormat::Float32x3);

const WORD_WRAP_X: u32 = 1 << 16;
const WORD_WRAP_Y: u32 = 1 << 17;
const WORD_UNLIT: u32 = 1 << 18;
const WORD_FOG_OFF: u32 = 1 << 19;
const WORD_SHADE_LIT: u32 = 1 << 20;
const WORD_TEXTURED: u32 = 1 << 21;
// The WMO lane, the entity path's material facts as bits. model_flags.x: a WMO surface.
const WORD_WMO: u32 = 1 << 22;
// model_flags.z: an interior group.
const WORD_INTERIOR: u32 = 1 << 23;
// tint.w == 1 and == 2: the MOBA INT and TRANS classes; EXT has both clear.
const WORD_CLASS_INT: u32 = 1 << 24;
const WORD_CLASS_TRANS: u32 = 1 << 25;
// sidn.w: the MOMT WINDOW midpoint light.
const WORD_WINDOW: u32 = 1 << 26;
// The batch authors vertex colours. White passes every lane unchanged except INT's
// ×(1 + 4·MOCV.a) self-illumination, which a colourless entity batch skips, so it keys on this.
const WORD_HAS_VC: u32 = 1 << 27;
// `ShadeSel::Matte`, fixed 1.0: a map doodad never reaches the 2.5 site.
const WORD_MATTE: u32 = 1 << 28;
// Lit, but takes no shadow map ([`benilla_formats::ShadowRule::unshaded`]).
const WORD_UNSHADED: u32 = 1 << 29;
// An interior M2 prop is WORD_INTERIOR with WORD_WMO clear, the entity shader's `interior_prop =
// flags.z && !flags.x`: probe light from its record slot, interior fog.

/// On unless `WOW_STATIC_GX=0`; read once, and the plugin registers nothing when off.
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WOW_STATIC_GX").as_deref() != Ok("0"))
}

/// `WOW_WMO_BIAS=0`: the authored batch-order nudge bakes as zero, as in `model_material`.
fn wmo_bias_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| matches!(std::env::var("WOW_WMO_BIAS").as_deref(), Ok("0")))
}

/// `WOW_STATIC_GX_WMO=0`: WMO group batches fall back to the entity path; cells are unaffected.
fn wmo_lane_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| matches!(std::env::var("WOW_STATIC_GX_WMO").as_deref(), Ok("0")))
}

/// `WOW_STATIC_GX_FADE=0`: fader batches fall back to the entity path; the rest is unaffected.
pub(crate) fn fade_lane_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| matches!(std::env::var("WOW_STATIC_GX_FADE").as_deref(), Ok("0")))
}

/// `WOW_STATIC_GX_PROP=0`: WMO-prop batches fall back to the merge or entity path.
fn prop_lane_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| matches!(std::env::var("WOW_STATIC_GX_PROP").as_deref(), Ok("0")))
}

/// `WOW_GX_PERF=1`: system wall times into [`GX_PERF`], printed and zeroed every 64 frames.
pub(crate) fn gx_perf_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_GX_PERF").is_some())
}

/// Lifetime bytes of texture-array VRAM the pool has allocated, never decremented.
pub(crate) static GX_VRAM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Pool layers in use and free (reusable), refreshed each frame under `WOW_GX_PERF`.
pub(crate) static GX_LAYERS: [std::sync::atomic::AtomicU64; 2] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// Nanosecond accumulators: flush, cull, publish, prepare, node.
pub(crate) static GX_PERF: [std::sync::atomic::AtomicU64; 5] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// Scope guard adding one site's wall time to [`GX_PERF`] slot `i`; a no-op when the meter is off.
pub(crate) struct GxPerfGuard(Option<(usize, std::time::Instant)>);
impl Drop for GxPerfGuard {
    fn drop(&mut self) {
        if let Some((i, t0)) = self.0 {
            GX_PERF[i].fetch_add(
                u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    }
}
pub(crate) fn gx_perf_guard(i: usize) -> GxPerfGuard {
    GxPerfGuard(gx_perf_enabled().then(|| (i, std::time::Instant::now())))
}

/// One diverted batch, kept after its cell bakes so an unload or a later admission can re-bake.
struct GxItem {
    geometry: Arc<RenderSubmesh>,
    transform: Transform,
    /// The placement identity the pick names, shared by the placement's batches.
    object: Arc<crate::interact::WorldObject>,
    /// The batch's model-local bound for the pick's broad phase; `None` is always narrow-tested.
    local_aabb: Option<Aabb>,
    /// The owner tile, read only by [`StaticGx::release_owner`]; regions follow their instance.
    owner: (i32, i32),
    texture: Option<AssetId<bevy::image::Image>>,
    /// Keeps the render world's `GpuImage` alive under the baked cell; the id alone holds nothing.
    _texture_handle: Option<Handle<bevy::image::Image>>,
    cutout: bool,
    two_sided: bool,
    unlit: bool,
    fog_off: bool,
    shade_lit: bool,
    wrap_x: bool,
    wrap_y: bool,
    /// The `ShadeSel::Matte` sun family, intensity fixed at 1.0.
    matte: bool,
    wmo: Option<GxItemWmo>,
    prop: Option<GxItemProp>,
    /// `Some(uid)` on a fader item: the placement it exiles with.
    fader: Option<u32>,
}

/// A WMO-prop item's referrer set (an index into [`GxCell::sets`]) and folded probe slot;
/// `None` takes exterior light, as on the entity path.
struct GxItemProp {
    set: u16,
    slot: Option<u16>,
}

/// One fader placement's exile seed and state, keyed by uniqueId and released by owner tile. A
/// placement with def flag `0x800` skips the feather (`0x791d65`/`0x791d6a`): it stays steady to
/// its far edge and goes gone beyond (`0x791d5a`, the cull's `0x7999bc` skip), never exiled.
struct GxFader {
    owner: (i32, i32),
    uid: u32,
    /// Carried onto the exiled entities, so the pick names the same placement in either lane.
    object: Arc<crate::interact::WorldObject>,
    transform: Transform,
    /// The placed box's largest side, which picks the fade level.
    size: f32,
    local_center: Vec3,
    /// World box centre, which the scan measures the camera's distance to.
    center: Vec3,
    /// The world bounding-sphere radius about [`Self::center`].
    radius: f32,
    /// Band edges from [`crate::model_fade::fade_band`], for the cell ring test only.
    near: f32,
    far: f32,
    /// A WMO prop's building and naming rooms, which its exiled entities are culled by.
    room: Option<(Entity, Arc<[u16]>)>,
    batches: Vec<GxFaderBatch>,
    /// This placement's item indices in the current bake, refreshed by every flush.
    items: Vec<u16>,
    state: FaderState,
}

/// One diverted batch's respawn payload: handle clones of the bundle `assemble.rs` would spawn.
struct GxFaderBatch {
    stat_mesh: Handle<Mesh>,
    aabb: Option<bevy::camera::primitives::Aabb>,
    cutout: Handle<benilla_assets::materials::WowModelMaterial>,
    blend: Handle<benilla_assets::materials::WowModelMaterial>,
    blend_mode: ModelBlend,
    geometry: Arc<RenderSubmesh>,
}

/// A fader's exile state. Steady: drawn retained at fade 1. Exiled: drawn as ordinary entities,
/// its retained items killed once `armed`. Gone: fully faded, killed, nothing spawned.
///
/// `armed` waits a frame: a fresh exile's entities first draw the next frame, so killing its
/// retained items on the spawn frame would leave a one-frame hole.
enum FaderState {
    Steady,
    Exiled { ents: Vec<Entity>, armed: bool },
    Gone,
}

/// A WMO item's baked facts (see [`GxWmoBatch`]).
struct GxItemWmo {
    group: u16,
    interior: bool,
    /// The batch-class lane as `model_render` packs `tint.w`: 0 EXT, 1 INT, 2 TRANS.
    class_lane: u8,
    sidn: [u8; 3],
    window: bool,
    /// The MOHD ambient under the root's unified law (MOHD `0x2`).
    unified: Option<[u8; 3]>,
    /// The authored batch order for the clip-z nudge; 0 under `WOW_WMO_BIAS=0`.
    order: u16,
}

/// A cell's or region's collected items and bake state.
#[derive(Default)]
struct GxCell {
    items: Vec<GxItem>,
    dirty: bool,
    last_change: u32,
    /// The frame `dirty` last went from false to true: [`MAX_DIRTY_FRAMES`]'s clock.
    dirty_since: u32,
    /// The cell's fader placements by uniqueId; empty on regions.
    faders: bevy::platform::collections::HashMap<u32, GxFader>,
    /// The published kill bitmap no longer matches the fader states; the scan rebuilds it.
    bits_stale: bool,
    /// Bounds of the faders' centres, for the scan's ring test.
    fader_bounds: Option<(Vec3, Vec3)>,
    /// `(min near, max far)` over the cell's faders: the ring test's band union.
    ring: (f32, f32),
    /// The scan's last wholesale verdict (all steady or all gone); `None` walks every frame.
    settled: Option<bool>,
    /// Where the camera stood at the last walk and how far it may move before any fader can
    /// change class: the nearest band edge over the cell's faders. `None` walks.
    slack: Option<(Vec3, f32)>,
    /// A prop region's distinct referrer sets, indexed by [`GxItemProp::set`].
    sets: Vec<Arc<[u16]>>,
}

impl GxCell {
    /// Re-derive the ring from the faders' bands and drop the wholesale verdict.
    fn refresh_ring(&mut self) {
        self.ring = self
            .faders
            .values()
            .fold((f32::MAX, 0.0), |(n, x), f| (n.min(f.near), x.max(f.far)));
        self.settled = None;
        self.slack = None;
    }

    /// Hand every exile's entities to `pending`: the region is going, and they are its own.
    pub(super) fn queue_exiles(&mut self, pending: &mut Vec<Entity>) {
        for f in self.faders.values_mut() {
            if let FaderState::Exiled { ents, .. } = &mut f.state {
                pending.append(ents);
            }
        }
    }

    /// Re-derive every fader's band at the live `environmentDetail`, then the ring.
    fn refresh_bands(&mut self) {
        for f in self.faders.values_mut() {
            (f.near, f.far) = crate::model_fade::fade_band(f.size).unwrap_or((f32::MAX, f32::MAX));
        }
        self.refresh_ring();
    }
}

/// The main-world collector and its published draw set.
#[derive(Resource, Default)]
pub struct StaticGx {
    cells: bevy::platform::collections::HashMap<(i32, i32), GxCell>,
    /// The WMO regions, keyed by placement instance entity, the portal PVS's own key.
    wmos: bevy::platform::collections::HashMap<Entity, GxCell>,
    /// The prop regions, keyed by the same instance entity but apart from [`Self::wmos`]: props
    /// trickle in as their M2s load, and sharing would re-bake the building per arrival.
    props: bevy::platform::collections::HashMap<Entity, GxCell>,
    /// The published half the render node draws.
    pub(crate) world: render::GxWorld,
    frame: u32,
    /// Declined-batch census: env-map, depth-flag, shade-family, prop-fader, prop-no-instance.
    declined: [u32; 5],
    declined_logged: [u32; 5],
    /// The census's last-seen counts, the frame they last moved and the frame it last printed:
    /// with one stamp, a count that moves every frame would never print.
    declined_seen: [u32; 5],
    declined_changed: u32,
    declined_printed: u32,
    /// Printed beside the refusals, so a thin population never reads as a dead pass.
    accepted: u32,
    /// Exiled entities whose seed died (owner release, map clear), despawned by the next scan.
    pending_despawn: Vec<Entity>,
    /// Lifetime exile events for the census: spawns, re-admits, gone-despawns.
    fade_events: [u32; 3],
    /// The `environmentDetail` generation the faders' bands were derived at
    /// ([`crate::model_fade::fade_generation`]).
    fade_generation: u32,
    /// [`StaticGx::flush_now`]'s request, cleared by the next flush.
    flush_now: bool,
}

/// The divert hook's per-call facts, gathered at `assemble.rs`'s gate.
pub struct GxBatch<'a> {
    pub geometry: &'a Arc<RenderSubmesh>,
    pub transform: Transform,
    /// The placement's shared identity, the pick's answer for geometry no entity owns.
    pub object: &'a Arc<crate::interact::WorldObject>,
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
    pub aabb: Option<bevy::camera::primitives::Aabb>,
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

impl StaticGx {
    /// Whether a WMO instance has a published region: its groups' lamp slots
    /// ([`crate::lighting::group_lamps`]) live as long as it does.
    pub(crate) fn has_wmo_region(&self, instance: Entity) -> bool {
        self.world.wmos.contains_key(&instance)
    }

    /// Regions whose first bake has not published: diverted geometry that nothing draws yet, which
    /// the reveal gate ([`crate::terrain_stream::WorldLoadProgress`]) waits on. A published region
    /// re-baking still draws its previous bake and does not count.
    pub(crate) fn undrawn_regions(&self) -> usize {
        let world = &self.world;
        let cells = self
            .cells
            .iter()
            .filter(|(k, s)| s.dirty && !s.items.is_empty() && !world.cells.contains_key(*k))
            .count();
        let wmos = self
            .wmos
            .iter()
            .filter(|(k, s)| s.dirty && !s.items.is_empty() && !world.wmos.contains_key(*k))
            .count();
        let props = self
            .props
            .iter()
            .filter(|(k, s)| s.dirty && !s.items.is_empty() && !world.props.contains_key(*k))
            .count();
        cells + wmos + props
    }

    /// WMO regions collected, published (baked, so drawable) and selected by this frame's cull.
    pub fn wmo_census(&self) -> (usize, usize, usize) {
        (
            self.wmos.len(),
            self.world.wmos.len(),
            self.world.visible_wmos.len(),
        )
    }

    /// What this frame's walk selected: doodad-phase entries, WMO regions, and admitted WMO groups.
    pub fn draw_census(&self) -> (usize, usize, usize) {
        let groups = self
            .world
            .visible_wmos
            .iter()
            .map(|(_, bits)| bits.drawn.iter().filter(|b| **b).count())
            .sum();
        (
            self.world.visible.len(),
            self.world.visible_wmos.len(),
            groups,
        )
    }

    /// Bake every dirty region on the next flush, quiet or not: the reveal gate's end of a load.
    pub(crate) fn flush_now(&mut self) {
        self.flush_now = true;
    }

    /// Take one batch instead of spawning or merging it; `false` sends it down the ordinary path.
    pub fn divert(&mut self, b: GxBatch<'_>) -> bool {
        if b.env_map {
            self.declined[0] += 1;
            return false;
        }
        if b.no_depth_write || b.no_depth_test {
            self.declined[1] += 1;
            return false;
        }
        // Cut in the shadow maps alone (`ShadowRule::cutout`, a WMO TRANS batch of an alpha-key
        // material): an item's cutout is one bit for both passes here.
        if b.geometry.shadow.cutout {
            return false;
        }
        if b.wmo.is_some() && wmo_lane_disabled() {
            return false;
        }
        if b.prop.is_some() && prop_lane_disabled() {
            return false;
        }
        // WMO group batches light on the FFP N·L and skip this. ADT doodads and MODD props are one
        // class (the doodad placement), `Matte` at 1.0: the 2.5 is the entity light node's, which
        // neither has. `Shaded` reads 0.5; `Lit` has no producer here and is a backstop.
        let (shade_lit, matte) = match (&b.wmo, &b.prop, b.shade) {
            (Some(_), _, _) => (false, false),
            (None, _, ShadeSel::Matte) => (false, true),
            (None, _, ShadeSel::Lit) => (true, false),
            (None, _, ShadeSel::Shaded) => (false, false),
            _ => {
                self.declined[2] += 1;
                return false;
            }
        };
        let wmo_key = b.wmo.as_ref().map(|w| w.instance);
        let wmo = b.wmo.map(|w| GxItemWmo {
            group: w.group,
            interior: w.interior,
            // The unified drawer lerps the TRANS batches of exterior groups too.
            class_lane: match (w.interior || w.unified.is_some(), w.class) {
                (true, Some(WmoBatchClass::Int)) => 1,
                (true, Some(WmoBatchClass::Trans)) => 2,
                _ => 0,
            },
            sidn: w.sidn.unwrap_or([0; 3]),
            window: w.window,
            unified: w.unified,
            order: if wmo_bias_disabled() {
                0
            } else {
                w.batch_order
            },
        });
        let entry = match (wmo_key, &b.prop) {
            (Some(instance), _) => self.wmos.entry(instance).or_default(),
            (None, Some(p)) => self.props.entry(p.instance).or_default(),
            (None, None) => {
                let cell = (
                    (b.transform.translation.x / CELL).floor() as i32,
                    (b.transform.translation.z / CELL).floor() as i32,
                );
                self.cells.entry(cell).or_default()
            }
        };
        // A prop fader keys on its index in the building and carries its rooms for the exile.
        let fader_uid = b
            .fade
            .as_ref()
            .map(|_| b.prop.as_ref().map_or(b.object.id, |p| p.key));
        let room = b.prop.as_ref().map(|p| (p.instance, Arc::clone(&p.groups)));
        // Props named by the same rooms share one set index, so the cull tests each set once.
        let prop = b.prop.map(|p| {
            let set = match entry
                .sets
                .iter()
                .position(|s| s.as_ref() == p.groups.as_ref())
            {
                Some(i) => i,
                None => {
                    entry.sets.push(p.groups);
                    entry.sets.len() - 1
                }
            };
            GxItemProp {
                set: u16::try_from(set).expect("gx region under u16 referrer sets"),
                slot: p.slot,
            }
        });
        // A new fader is Steady until the scan classifies it the frame its cell bakes, before the
        // bitmap rebuild, so one streaming in past its band never draws retained.
        if let (Some(seed), Some(uid)) = (b.fade, fader_uid) {
            // Only faders carry a seed; a band-less size reads as always steady.
            let (near, far) =
                crate::model_fade::fade_band(seed.size).unwrap_or((f32::MAX, f32::MAX));
            let is_new = !entry.faders.contains_key(&uid);
            let fader = entry.faders.entry(uid).or_insert_with(|| GxFader {
                owner: b.owner,
                uid,
                object: b.object.clone(),
                transform: b.transform,
                size: seed.size,
                local_center: seed.local_center,
                center: b.transform.transform_point(seed.local_center),
                radius: seed.radius,
                near,
                far,
                room,
                batches: Vec::new(),
                items: Vec::new(),
                state: FaderState::Steady,
            });
            fader.batches.push(GxFaderBatch {
                stat_mesh: seed.stat_mesh,
                aabb: seed.aabb,
                cutout: seed.cutout,
                blend: seed.blend,
                blend_mode: b.blend,
                geometry: b.geometry.clone(),
            });
            if is_new {
                // A placement's later batches share its sphere: the caches move only on a new one.
                let c = fader.center;
                entry.fader_bounds = Some(match entry.fader_bounds {
                    Some((mn, mx)) => (mn.min(c), mx.max(c)),
                    None => (c, c),
                });
                entry.ring = if entry.faders.len() == 1 {
                    (near, far)
                } else {
                    (entry.ring.0.min(near), entry.ring.1.max(far))
                };
                entry.settled = None;
                entry.slack = None;
            }
        }
        entry.items.push(GxItem {
            geometry: b.geometry.clone(),
            transform: b.transform,
            object: b.object.clone(),
            local_aabb: b.aabb,
            owner: b.owner,
            texture: b.texture.as_ref().map(Handle::id),
            _texture_handle: b.texture,
            cutout: b.blend == ModelBlend::AlphaTest && !crate::model_render::alphatest_disabled(),
            two_sided: b.two_sided,
            unlit: b.unlit,
            fog_off: matches!(b.fog_policy, benilla_formats::FogPolicy::Off),
            shade_lit,
            matte,
            wrap_x: b.geometry.wrap_x,
            wrap_y: b.geometry.wrap_y,
            wmo,
            prop,
            fader: fader_uid,
        });
        if !entry.dirty {
            entry.dirty_since = self.frame;
        }
        entry.dirty = true;
        entry.last_change = self.frame;
        self.accepted += 1;
        true
    }

    /// Count a prop the divert never sees: an exterior fader prop with the fade lane off, or a
    /// prop of a placement without an instance entity.
    pub fn tally_prop_declined(&mut self, no_instance: bool) {
        self.declined[if no_instance { 4 } else { 3 }] += 1;
    }

    /// Drop a dead owner tile's cell items and mark their cells for re-bake; a diverted batch has
    /// no entity, so nothing else releases it. Regions follow their instance entity instead: a
    /// straddler handoff keeps a placement alive under a new owner tile.
    pub fn release_owner(&mut self, owner: (i32, i32)) {
        let frame = self.frame;
        let Self {
            cells,
            pending_despawn,
            ..
        } = self;
        for cell in cells.values_mut() {
            let before = cell.items.len();
            cell.items.retain(|i| i.owner != owner);
            if cell.items.len() != before {
                if !cell.dirty {
                    cell.dirty_since = frame;
                }
                cell.dirty = true;
                cell.last_change = frame;
            }
            // A dead exile's entities are this lane's own: they queue for the scan to despawn.
            let faders_before = cell.faders.len();
            cell.faders.retain(|_, f| {
                if f.owner != owner {
                    return true;
                }
                if let FaderState::Exiled { ents, .. } = &mut f.state {
                    pending_despawn.append(ents);
                }
                false
            });
            if cell.faders.len() != faders_before {
                cell.fader_bounds = cell.faders.values().map(|f| f.center).fold(
                    None,
                    |acc: Option<(Vec3, Vec3)>, c| {
                        Some(acc.map_or((c, c), |(mn, mx)| (mn.min(c), mx.max(c))))
                    },
                );
                cell.refresh_ring();
                cell.bits_stale = true;
            }
        }
    }

    /// Map drop: everything goes, and the exiles, known only to this lane, queue for despawn.
    pub fn clear(&mut self) {
        let Self {
            cells,
            props,
            pending_despawn,
            ..
        } = self;
        for cell in cells.values_mut().chain(props.values_mut()) {
            cell.queue_exiles(pending_despawn);
        }
        self.cells.clear();
        self.wmos.clear();
        self.props.clear();
        self.world.cells.clear();
        self.world.wmos.clear();
        self.world.props.clear();
        self.world.visible.clear();
        self.world.visible_wmos.clear();
        // The census counts this world only; carried across a map change it reads as a leak.
        self.declined = [0; 5];
        self.declined_logged = [0; 5];
        self.declined_seen = [0; 5];
        self.declined_changed = 0;
        self.declined_printed = 0;
        self.accepted = 0;
    }
}

pub struct StaticGxPlugin;

/// The retained pass's bake, walk and publish, which the WMO groups' lamp pick follows
/// ([`crate::lighting::group_lamps`]): the bake claims each region's group slots.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct StaticGxBake;

impl Plugin for StaticGxPlugin {
    fn build(&self, app: &mut App) {
        if !enabled() {
            return;
        }
        info!("static-gx: ARMED (default; WOW_STATIC_GX=0 opts out) — retained static-world pass");
        app.init_resource::<StaticGx>().add_systems(
            PostUpdate,
            // Bake, scene walk, publish; after the views' fill, which is load-bearing. A spawned
            // exile flushed by an earlier sync point would be visible before bevy_pbr ticked its
            // specialization, a render panic (`bevy_pbr-0.18.1/material.rs:1061`); after it, the
            // exile shows the next frame, ticked. The shadow-map casters' fill (`ext_shadow`) is
            // the same trap (`light.rs:1856`), so after it too. `chain_ignore_deferred` adds no
            // sync points.
            (
                bake::flush_static_gx,
                cull::cull_cells,
                render::publish_gx_world,
            )
                .chain_ignore_deferred()
                .in_set(StaticGxBake)
                // The render's static world pass (`0x4f8ea0`).
                .in_set(crate::schedule::WorldWork::Render)
                .after(bevy::transform::TransformSystems::Propagate)
                .after(crate::scene_draw::ViewFill)
                .after(bevy::light::SimulationLightSystems::CheckLightVisibility),
        );
        render::build(app);
    }
}

#[cfg(test)]
pub(crate) mod testkit {
    //! Shared test fixtures for the collector/bake test modules.
    use super::*;

    /// A test placement identity; `uid` keys the fader lane's exile unit.
    pub fn object(uid: u32) -> Arc<crate::interact::WorldObject> {
        Arc::new(crate::interact::WorldObject {
            kind: crate::model_render::ModelKind::Doodad,
            label: "World\\test\\fence.m2".into(),
            id: uid,
            detail: String::new(),
        })
    }

    /// The one identity [`batch`] borrows; distinct placements use [`batch_of`].
    fn shared_object() -> &'static Arc<crate::interact::WorldObject> {
        static O: std::sync::OnceLock<Arc<crate::interact::WorldObject>> =
            std::sync::OnceLock::new();
        O.get_or_init(|| object(1))
    }

    pub fn batch(
        geometry: &Arc<RenderSubmesh>,
        at: Vec3,
        texture: Option<Handle<bevy::image::Image>>,
        blend: ModelBlend,
    ) -> GxBatch<'_> {
        batch_of(shared_object(), geometry, at, texture, blend)
    }

    pub fn batch_of<'a>(
        object: &'a Arc<crate::interact::WorldObject>,
        geometry: &'a Arc<RenderSubmesh>,
        at: Vec3,
        texture: Option<Handle<bevy::image::Image>>,
        blend: ModelBlend,
    ) -> GxBatch<'a> {
        GxBatch {
            geometry,
            transform: Transform::from_translation(at),
            object,
            aabb: None,
            owner: (0, 0),
            texture,
            blend,
            two_sided: false,
            unlit: false,
            fog_policy: benilla_formats::FogPolicy::Scene,
            env_map: false,
            no_depth_write: false,
            no_depth_test: false,
            shade: ShadeSel::Lit,
            wmo: None,
            prop: None,
            fade: None,
        }
    }

    pub fn tri(at: [f32; 3]) -> Arc<RenderSubmesh> {
        Arc::new(RenderSubmesh {
            positions: vec![at, [at[0] + 1.0, at[1], at[2]], [at[0], at[1] + 1.0, at[2]]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0]; 3],
            indices: vec![0, 1, 2],
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::{batch, batch_of, object, tri};
    use super::*;

    /// A batch cut in the shadow maps alone (a WMO TRANS batch of an alpha-key material) stays on
    /// the entity path, whose caster keys the cut apart from the drawing; here one bit serves both.
    #[test]
    fn a_caster_only_cutout_is_not_diverted() {
        let mut sub = RenderSubmesh::clone(&tri([0.0; 3]));
        sub.shadow.cutout = true;
        let cut = Arc::new(sub);
        let plain = tri([0.0; 3]);
        let mut gx = StaticGx::default();
        assert!(!gx.divert(batch(&cut, Vec3::ZERO, None, ModelBlend::Opaque)));
        assert!(gx.divert(batch(&plain, Vec3::ZERO, None, ModelBlend::Opaque)));
    }

    /// A tile's release leaves no shell behind once its cell bakes empty: travel does not pile up
    /// cells for every frame's walks.
    #[test]
    fn a_released_cell_goes_once_it_bakes_empty() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        let mut a = batch(&g, Vec3::ZERO, None, ModelBlend::Opaque);
        a.owner = (1, 1);
        assert!(gx.divert(a));
        gx.flush_now = true;
        world.insert_resource(gx);
        world.run_system_once(bake::flush_static_gx).unwrap();
        assert_eq!(world.resource::<StaticGx>().world.cells.len(), 1);
        let mut gx = world.resource_mut::<StaticGx>();
        gx.release_owner((1, 1));
        gx.flush_now = true;
        world.run_system_once(bake::flush_static_gx).unwrap();
        let gx = world.resource::<StaticGx>();
        assert!(gx.world.cells.is_empty(), "the empty bake unpublishes");
        assert!(gx.cells.is_empty(), "and the shell is gone");
    }

    #[test]
    fn a_collected_region_is_undrawn_until_it_publishes() {
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        assert_eq!(
            gx.undrawn_regions(),
            0,
            "nothing collected, nothing pending"
        );
        assert!(gx.divert(batch(&g, Vec3::ZERO, None, ModelBlend::Opaque)));
        assert_eq!(gx.undrawn_regions(), 1, "diverted, unbaked — a hole");
        // Publishing a region clears `dirty`.
        let cell = *gx.cells.keys().next().unwrap();
        gx.cells.get_mut(&cell).unwrap().dirty = false;
        assert_eq!(gx.undrawn_regions(), 0, "baked — on screen");
    }

    #[test]
    fn the_divert_declines_the_excluded_families() {
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        let mut b = batch(&g, Vec3::ZERO, None, ModelBlend::Opaque);
        b.env_map = true;
        assert!(!gx.divert(b));
        let mut b = batch(&g, Vec3::ZERO, None, ModelBlend::Opaque);
        b.no_depth_write = true;
        assert!(!gx.divert(b));
        let mut b = batch(&g, Vec3::ZERO, None, ModelBlend::Opaque);
        b.shade = ShadeSel::Rig;
        assert!(!gx.divert(b), "a glue-booth rig material never diverts");
        assert_eq!(gx.declined, [1, 1, 1, 0, 0]);
        let mut b = batch(&g, Vec3::ZERO, None, ModelBlend::Opaque);
        b.shade = ShadeSel::Matte;
        assert!(
            gx.divert(b),
            "an ADT map doodad is Matte and still belongs here"
        );
        assert!(gx.divert(batch(&g, Vec3::ZERO, None, ModelBlend::Opaque)));
        assert_eq!(gx.cells.len(), 1);
    }

    #[test]
    fn a_fader_divert_registers_its_placement_seed() {
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        let mk_seed = || GxFadeSeed {
            size: 0.8,
            local_center: Vec3::ZERO,
            radius: 1.0,
            stat_mesh: Handle::default(),
            aabb: None,
            cutout: Handle::default(),
            blend: Handle::default(),
        };
        // One placement, two batches, one seed; a third, never-fade batch stays bare.
        let fence = object(77);
        let mut a = batch_of(
            &fence,
            &g,
            Vec3::new(5.0, 0.0, 5.0),
            None,
            ModelBlend::Opaque,
        );
        a.fade = Some(mk_seed());
        assert!(gx.divert(a));
        let mut b = batch_of(
            &fence,
            &g,
            Vec3::new(5.0, 0.0, 5.0),
            None,
            ModelBlend::AlphaTest,
        );
        b.fade = Some(mk_seed());
        assert!(gx.divert(b));
        assert!(gx.divert(batch(
            &g,
            Vec3::new(6.0, 0.0, 6.0),
            None,
            ModelBlend::Opaque
        )));
        let cell = &gx.cells[&(0, 0)];
        assert_eq!(cell.faders.len(), 1, "one placement, one exile unit");
        let f = &cell.faders[&77];
        assert_eq!(f.batches.len(), 2);
        // A 0.8 yd placement is fade level 0, the 25..30 yd band.
        assert!((f.near - 25.0).abs() < 1e-4 && (f.far - 30.0).abs() < 1e-4);
        assert!(matches!(f.state, FaderState::Steady));
        assert_eq!(cell.ring, (f.near, f.far));
        assert_eq!(
            cell.items.iter().filter(|i| i.fader == Some(77)).count(),
            2,
            "both fader items carry the uid; the never-fade item stays bare"
        );
    }

    /// Props land in their instance's region, not a cell, with slot and Matte bit on the item.
    #[test]
    fn a_prop_divert_dedups_referrer_sets() {
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        let instance = Entity::PLACEHOLDER;
        let rooms_a: Arc<[u16]> = Arc::from([3u16, 5].as_slice());
        let rooms_b: Arc<[u16]> = Arc::from([9u16].as_slice());
        let mk = |groups: &Arc<[u16]>, slot| GxPropBatch {
            instance,
            groups: Arc::clone(groups),
            slot,
            key: 0,
        };
        let mut b = batch(&g, Vec3::ZERO, None, ModelBlend::Opaque);
        b.shade = ShadeSel::Matte;
        b.prop = Some(mk(&rooms_a, Some(11)));
        assert!(gx.divert(b));
        let mut b = batch(&g, Vec3::ONE, None, ModelBlend::Opaque);
        b.shade = ShadeSel::Matte;
        b.prop = Some(mk(&rooms_a, Some(12)));
        assert!(gx.divert(b));
        let mut b = batch(&g, Vec3::ONE, None, ModelBlend::Opaque);
        b.shade = ShadeSel::Shaded;
        b.prop = Some(mk(&rooms_b, None));
        assert!(gx.divert(b));
        assert!(gx.cells.is_empty() && gx.wmos.is_empty());
        let region = &gx.props[&instance];
        assert_eq!(region.sets.len(), 2, "same rooms share a set");
        assert_eq!(region.items.len(), 3);
        let sets: Vec<u16> = region
            .items
            .iter()
            .map(|i| i.prop.as_ref().unwrap().set)
            .collect();
        assert_eq!(sets, vec![0, 0, 1]);
        assert_eq!(region.items[0].prop.as_ref().unwrap().slot, Some(11));
        assert!(region.items[0].matte, "Matte is the prop lane's own bit");
        assert!(!region.items[2].matte, "Shaded stays the 0.5 family");
        gx.clear();
        assert!(gx.props.is_empty() && gx.world.props.is_empty());
    }

    fn seed() -> GxFadeSeed {
        GxFadeSeed {
            size: 0.8,
            local_center: Vec3::ZERO,
            radius: 1.0,
            stat_mesh: Handle::default(),
            aabb: None,
            cutout: Handle::default(),
            blend: Handle::default(),
        }
    }

    /// A building's props share its object id, so a prop fader keys on its index in the building
    /// and keeps the rooms its exile is culled by.
    #[test]
    fn a_prop_fader_keys_on_its_index_and_carries_its_rooms() {
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        let building = object(500);
        let instance = Entity::PLACEHOLDER;
        let rooms: Arc<[u16]> = Arc::from([2u16].as_slice());
        for key in [4u32, 9] {
            let mut b = batch_of(&building, &g, Vec3::ZERO, None, ModelBlend::Opaque);
            b.shade = ShadeSel::Matte;
            b.prop = Some(GxPropBatch {
                instance,
                groups: Arc::clone(&rooms),
                slot: None,
                key,
            });
            b.fade = Some(seed());
            assert!(gx.divert(b));
        }
        let region = &gx.props[&instance];
        assert_eq!(
            region.faders.len(),
            2,
            "one exile unit per prop, not per building"
        );
        let f = &region.faders[&9];
        assert_eq!(
            f.room.as_ref().map(|(e, r)| (*e, r.as_ref())),
            Some((instance, &[2u16][..]))
        );
        assert_eq!(
            region.items.iter().filter(|i| i.fader == Some(4)).count(),
            1
        );
        assert_eq!(
            gx.declined[3], 0,
            "an exterior fader prop is no longer declined"
        );
    }

    #[test]
    fn a_map_clear_queues_prop_exiles() {
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        let mut b = batch(&g, Vec3::ZERO, None, ModelBlend::Opaque);
        b.shade = ShadeSel::Matte;
        b.prop = Some(GxPropBatch {
            instance: Entity::PLACEHOLDER,
            groups: Arc::from([0u16].as_slice()),
            slot: None,
            key: 1,
        });
        b.fade = Some(seed());
        assert!(gx.divert(b));
        let ghost = Entity::from_raw_u32(42).unwrap();
        gx.props
            .get_mut(&Entity::PLACEHOLDER)
            .unwrap()
            .faders
            .get_mut(&1)
            .unwrap()
            .state = FaderState::Exiled {
            ents: vec![ghost],
            armed: true,
        };
        gx.clear();
        assert_eq!(gx.pending_despawn, vec![ghost]);
    }

    #[test]
    fn a_dead_owner_queues_its_exiles() {
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        let doomed = object(9);
        let mut a = batch_of(&doomed, &g, Vec3::ZERO, None, ModelBlend::Opaque);
        a.owner = (1, 1);
        a.fade = Some(GxFadeSeed {
            size: 0.8,
            local_center: Vec3::ZERO,
            radius: 1.0,
            stat_mesh: Handle::default(),
            aabb: None,
            cutout: Handle::default(),
            blend: Handle::default(),
        });
        assert!(gx.divert(a));
        let ghost = Entity::PLACEHOLDER;
        gx.cells
            .get_mut(&(0, 0))
            .unwrap()
            .faders
            .get_mut(&9)
            .unwrap()
            .state = FaderState::Exiled {
            ents: vec![ghost],
            armed: true,
        };
        gx.release_owner((1, 1));
        let cell = &gx.cells[&(0, 0)];
        assert!(cell.faders.is_empty());
        assert_eq!(gx.pending_despawn, vec![ghost]);
    }

    #[test]
    fn a_dead_owner_leaves_the_cells() {
        let mut gx = StaticGx::default();
        let g = tri([0.0; 3]);
        let mut a = batch(&g, Vec3::ZERO, None, ModelBlend::Opaque);
        a.owner = (1, 1);
        assert!(gx.divert(a));
        let mut b = batch(&g, Vec3::ONE, None, ModelBlend::Opaque);
        b.owner = (2, 2);
        assert!(gx.divert(b));
        gx.frame += IDLE_FRAMES; // silence any later-change guard
        gx.release_owner((1, 1));
        let state = &gx.cells[&(0, 0)];
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.items[0].owner, (2, 2));
        assert!(state.dirty, "the survivor cell re-bakes");
        gx.clear();
        assert!(gx.cells.is_empty() && gx.world.cells.is_empty());
    }

    /// Every caster lane tests its alpha key at 128/255 (`0x82da8f`), not at the drawing's 224/255,
    /// and reads the texture mipped.
    #[test]
    fn a_leaf_casts_from_half_alpha() {
        for (src, pass) in [
            (
                include_str!("../shaders/static_gx.wgsl"),
                "fn fragment_shadow(",
            ),
            (
                include_str!("../../../benilla-assets/src/shaders/wow_model_shadow.wgsl"),
                "fn alpha_test(",
            ),
        ] {
            let key: f32 = src
                .split_once("const CASTER_ALPHA_KEY: f32 = ")
                .and_then(|(_, rest)| rest.split_once(';'))
                .expect("the casters' key")
                .0
                .parse()
                .unwrap();
            assert!((key - 128.0 / 255.0).abs() < 1e-6, "{pass} {key}");
            let body = &src[src.find(pass).expect(pass)..];
            let body = &body[..body.find("\n}").expect("closed")];
            assert!(body.contains("a < CASTER_ALPHA_KEY"), "{pass}");
            assert!(!body.contains("SampleLevel"), "{pass} reads one mip");
        }
    }

    /// Both lanes ease a shadow by the interpolated normal as it comes: normalised again, a face
    /// whose corners share smoothed normals would darken more than 12340's.
    #[test]
    fn the_shadow_eases_by_the_interpolated_normal() {
        for src in [
            include_str!("../shaders/static_gx.wgsl"),
            include_str!("../../../benilla-assets/src/shaders/wow_model.wgsl"),
        ] {
            assert_eq!(src.matches("receive_scale(").count(), 2);
            assert_eq!(src.matches(", in.world_normal);").count(), 2);
        }
    }

    /// The static lane's unified TRANS item fogs its two passes as `wow_model.wgsl` does
    /// (`benilla_assets`' `a_unified_trans_batch_fogs_each_pass_with_its_own_fog`).
    #[test]
    fn a_unified_trans_item_fogs_each_pass_with_its_own_fog() {
        let src = include_str!("../shaders/static_gx.wgsl");
        assert!(
            !src.contains("fog_weight"),
            "the fog is weighted by MOCV.a again"
        );
        assert!(src.contains("mix(fog_color.xyz, pass_amb * shade_k, factor)"));
        assert!(src.contains("mix(wow_light.fog_color.xyz, pass_lit * shade_lit, lit_factor)"));
    }
}
