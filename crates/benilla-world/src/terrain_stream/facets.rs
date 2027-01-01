//! The map's data the movement layer's facet query (`0x7a5f20`) reads, kept beside the streamed
//! world: each resident tile's chunks with their doodads, the placed WMOs with their groups'
//! doodads, and the tiles' flight bounds, in `benilla-movement`'s types. A tile joins once its
//! ADT and every model it places are read; until then it answers as a tile still loading.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use benilla_assets::{m2_url, wmo_url, AdtTile, LiquidTables, M2Model, WdtIndex, WmoModel};
use benilla_formats::{ChunkLiquidGrid, ChunkMesh, Doodad as Placed, LiquidTypes, WmoInstance};
use benilla_movement::doodad::{self, Doodad, Placement};
use benilla_movement::liquid::ChunkLiquid;
use benilla_movement::map::{Map, MapData, Tile, TileData};
use benilla_movement::math::{Facet, Vec3};
use benilla_movement::object::ObjectLayer;
use benilla_movement::terrain::{Chunk, MAP_ORIGIN};
use benilla_movement::wmo::{self, PlacedWmo};
use bevy::asset::LoadState;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::TerrainStreamer;

mod decal;
#[cfg(any(test, feature = "test-support"))]
mod for_tests;
mod object_wmos;
mod objects;
#[cfg(test)]
mod tests;

pub use object_wmos::{FacetWmoObject, FacetWmoObjects};
use objects::Due;
pub use objects::{FacetObject, FacetObjects};

/// One chunk's stored terrain-only box (`chunk+0x8c`, `0x7c5220`) and sphere (`+0x3c`/`+0x48`),
/// built once with the chunk before any listed doodad raises the chunk box (`0x7b4fb5`).
#[derive(Clone, Copy)]
pub(crate) struct ChunkTerrain {
    pub(crate) bounds: benilla_movement::math::Bounds,
    pub(crate) center: benilla_movement::math::Vec3,
    pub(crate) radius: f32,
}

impl ChunkTerrain {
    /// `0x7c5220`'s bounds and sphere from the chunk `c`.
    fn of(c: &Chunk) -> Self {
        let bounds = benilla_movement::terrain::chunk_terrain_bounds(c);
        let (center, radius) = benilla_movement::terrain::chunk_sphere(c);
        Self {
            bounds,
            center,
            radius,
        }
    }
}

/// One tile's chunks as the query reads them (`tile+0xbc`), and the placements it holds.
pub struct FacetTile {
    /// By `row * 16 + col` within the tile.
    chunks: Vec<Option<Chunk>>,
    /// Each chunk's box (`0x7c5220`: its grid square from the lowest to the highest height,
    /// raised to each listed doodad's top at `0x7b4fb5`), by `row * 16 + col`.
    boxes: Vec<Option<benilla_movement::math::Bounds>>,
    /// Each chunk's stored terrain box and sphere (`0x7c5220`), by `row * 16 + col`.
    terrain: Vec<Option<ChunkTerrain>>,
    /// Each 4x4 block's bounds, as [`block_bounds`] takes them.
    blocks: [Option<benilla_movement::math::Bounds>; 16],
    /// Each chunk's doodads' fade levels in MCRF order.
    levels: Vec<WalkLevels>,
    flight_bounds: Option<[[i16; 9]; 2]>,
    /// The doodads and WMOs this tile holds a reference on, by unique id.
    doodads: Vec<u32>,
    wmos: Vec<u32>,
}

/// A chunk's MCRF reference to a map doodad: the chunk that lists it, its place in that list and
/// the chunk's place in the sort table's add order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoodadChunkRef {
    /// The chunk's grid coordinates, as [`FacetMap::chunk_box`] takes them.
    pub chunk_x: u32,
    /// The chunk's grid coordinates, as [`FacetMap::chunk_box`] takes them.
    pub chunk_y: u32,
    /// The doodad's index in the chunk's MCRF list (`0x7c6150` tail-links it in file order).
    pub mcrf: u32,
    /// The chunk's rank in its area's walk (`0x7d6bf0`): its place in `0x7b4df0`'s quadtree
    /// order (`0x7b4e3d` hands depth 2 to `0x7d6bf0`).
    pub chunk_order: u32,
}

/// One placed map doodad the facet map holds, with its tiles and the chunks whose MCRF lists it.
struct HeldDoodad {
    doodad: Arc<Doodad>,
    tiles: u32,
    refs: Vec<DoodadChunkRef>,
}

/// A tile waiting on its models: each chunk's box (`0x7c5220`), raised by each doodad read so far
/// ([`FacetMap::raise_pending`]), its stored terrain box and sphere, its geometry and its doodads'
/// fade levels.
struct PendingTile {
    boxes: Vec<Option<benilla_movement::math::Bounds>>,
    terrain: Vec<Option<ChunkTerrain>>,
    chunks: Vec<Option<Chunk>>,
    blocks: [Option<benilla_movement::math::Bounds>; 16],
    levels: Vec<WalkLevels>,
}

/// One chunk's doodads' fade levels in MCRF order, each with the lowest of those ahead of it, so
/// where a walk that ends at the first one below its class (`0x799b41`) stops is one compare.
#[derive(Default)]
struct WalkLevels {
    own: Vec<u8>,
    ahead: Vec<u8>,
}

impl WalkLevels {
    fn new(own: Vec<u8>) -> Self {
        let ahead = own
            .iter()
            .scan(u8::MAX, |low, &l| {
                let before = *low;
                *low = before.min(l);
                Some(before)
            })
            .collect();
        Self { own, ahead }
    }

    /// Sets doodad `i`'s level, and the lowest ahead of each later one as far as that changes.
    fn set(&mut self, i: usize, level: u8) {
        let Some(own) = self.own.get_mut(i) else {
            return;
        };
        *own = level;
        for next in i + 1..self.own.len() {
            let low = self.ahead[next - 1].min(self.own[next - 1]);
            if std::mem::replace(&mut self.ahead[next], low) == low {
                break;
            }
        }
    }

    /// Whether a walk at fade class `level` comes to doodad `i`.
    fn reaches(&self, i: usize, level: usize) -> bool {
        self.ahead.get(i).is_none_or(|&l| usize::from(l) >= level)
    }
}

/// The fade level of a doodad with the world box `extent` (`def+0x24`, set with its boxes at
/// `0x7bdb10`).
fn extent_level(extent: &benilla_movement::math::Bounds) -> u8 {
    let side = |lo: f32, hi: f32| hi - lo;
    let size = side(extent.min.x, extent.max.x)
        .max(side(extent.min.y, extent.max.y))
        .max(side(extent.min.z, extent.max.z));
    crate::model_fade::fade_level(size) as u8
}

/// The fade level of an MCRF reference that names no placement, which no walk ends at.
const NO_DOODAD_LEVEL: u8 = u8::MAX;

/// The bounds of each 4x4 block of a tile's chunks, by `row / 4 * 4 + col / 4`: around every chunk
/// box, stored terrain box and liquid layer in it, so a plane that leaves the block outside leaves
/// each of them outside.
fn block_bounds(
    chunks: &[Option<Chunk>],
    boxes: &[Option<benilla_movement::math::Bounds>],
    terrain: &[Option<ChunkTerrain>],
) -> [Option<benilla_movement::math::Bounds>; 16] {
    let mut blocks = [None::<benilla_movement::math::Bounds>; 16];
    for (i, chunk) in chunks.iter().enumerate() {
        let block = &mut blocks[(i >> 6) * 4 + ((i & 0xf) >> 2)];
        let mut add = |b: benilla_movement::math::Bounds| {
            *block = Some(block.map_or(b, |held| held.union(&b)));
        };
        if let Some(b) = boxes[i] {
            add(b);
        }
        let Some(t) = terrain[i] else { continue };
        add(t.bounds);
        for l in chunk.iter().flat_map(|c| &c.liquids) {
            let mut layer = t.bounds;
            layer.min.z = l.min_height;
            layer.max.z = l.max_height;
            add(layer);
        }
    }
    blocks
}

/// One tile's chunks, loaded or pending, for a walk that reads many of them: the per-chunk
/// answers of [`FacetMap::chunk_box`] and its siblings from one lookup of the tile.
#[derive(Clone, Copy)]
pub(crate) struct TileChunks<'a> {
    chunks: &'a [Option<Chunk>],
    boxes: &'a [Option<benilla_movement::math::Bounds>],
    terrain: &'a [Option<ChunkTerrain>],
    blocks: &'a [Option<benilla_movement::math::Bounds>; 16],
}

impl<'a> TileChunks<'a> {
    fn slot(chunk_x: u32, chunk_y: u32) -> usize {
        ((chunk_y & 0xf) * 16 + (chunk_x & 0xf)) as usize
    }

    /// The bounds of everything in the 4x4 block holding the chunk; `None` for a block with none.
    pub(crate) fn block(
        &self,
        chunk_x: u32,
        chunk_y: u32,
    ) -> Option<benilla_movement::math::Bounds> {
        self.blocks[(((chunk_y & 0xf) >> 2) * 4 + ((chunk_x & 0xf) >> 2)) as usize]
    }

    /// As [`FacetMap::chunk_box`].
    pub(crate) fn chunk_box(
        &self,
        chunk_x: u32,
        chunk_y: u32,
    ) -> Option<benilla_movement::math::Bounds> {
        self.boxes[Self::slot(chunk_x, chunk_y)]
    }

    /// The chunk's stored terrain box and sphere, as [`FacetMap::chunk_terrain_box`] and
    /// [`FacetMap::chunk_sphere`].
    pub(crate) fn terrain(&self, chunk_x: u32, chunk_y: u32) -> Option<&'a ChunkTerrain> {
        self.terrain[Self::slot(chunk_x, chunk_y)].as_ref()
    }

    /// As [`FacetMap::chunk_geometry`].
    pub(crate) fn geometry(&self, chunk_x: u32, chunk_y: u32) -> Option<&'a Chunk> {
        self.chunks[Self::slot(chunk_x, chunk_y)].as_ref()
    }
}

impl TileData for FacetTile {
    fn chunk(&self, row: u32, col: u32) -> Option<&Chunk> {
        self.chunks.get((row * 16 + col) as usize)?.as_ref()
    }

    fn flight_bounds(&self) -> Option<&[[i16; 9]; 2]> {
        self.flight_bounds.as_ref()
    }
}

/// The read models a tile's placements are built from: an M2's collision, a WMO root's.
pub trait FacetModels {
    /// The collision of the M2 at `name` (`.mdx`/`.mdl` read as `.m2`); `None` for one that does
    /// not read, which places as an empty model.
    fn m2(&self, name: &str) -> Option<Arc<doodad::Model>>;
    /// The WMO at `name`; `None` for one that does not read, which answers nothing.
    fn wmo(&self, name: &str) -> Option<&WmoModel>;
}

/// The map's data the facet query reads, built as tiles and models stream in.
#[derive(Resource)]
pub struct FacetMap {
    /// The map is one WMO with no terrain (`0xcf08f4`).
    wmo_only: bool,
    /// The one-WMO map's building has not joined yet.
    building_pending: bool,
    /// The WDT's `MAIN` bits by `row * 64 + col`; all set until the WDT is read.
    exists: Vec<bool>,
    /// The loaded tiles by `row * 64 + col`.
    tiles: Vec<Option<Box<FacetTile>>>,
    /// Each chunk names its doodads by falling fade level (`0xcf08d0` bit `0x8`).
    doodads_by_size: bool,
    /// Tiles whose models are still settling, by tile `(tile_x, tile_y)`.
    pending: HashMap<(u32, u32), PendingTile>,
    /// One doodad per unique id (`0x7becd0`), with the tiles holding it and its MCRF chunks.
    doodads: HashMap<u32, HeldDoodad>,
    /// The MCRF references of tiles still settling, by doodad unique id.
    pending_refs: HashMap<u32, Vec<DoodadChunkRef>>,
    /// Which chunk lists these are: a new number whenever a tile changes them, never one another
    /// map had.
    list_revision: u64,
    /// Which ground the map's files put here ([`Self::ground_revision`]).
    ground_revision: u64,
    /// The placed WMOs in the order they were created, and the tiles holding each.
    defs: Defs,
    /// Each def's place in [`Self::defs`], by unique id.
    def_slots: HashMap<u32, usize>,
    def_refs: HashMap<u32, u32>,
    /// LiquidType.dbc, whose flags a query of liquid kind `0x10000` alone reads.
    liquid_types: Option<Arc<LiquidTypes>>,
    /// The game objects, linked into the chunks and groups.
    objects: objects::Objects,
    /// The game objects whose model is a WMO, each a def in [`Self::defs`].
    object_wmos: object_wmos::ObjectWmos,
}

impl Default for FacetMap {
    fn default() -> Self {
        Self {
            wmo_only: false,
            building_pending: false,
            exists: vec![true; 64 * 64],
            tiles: (0..64 * 64).map(|_| None).collect(),
            doodads_by_size: false,
            pending: HashMap::new(),
            doodads: HashMap::new(),
            pending_refs: HashMap::new(),
            list_revision: next_list_revision(),
            ground_revision: next_list_revision(),
            defs: Defs::default(),
            def_slots: HashMap::new(),
            def_refs: HashMap::new(),
            liquid_types: None,
            objects: objects::Objects::default(),
            object_wmos: object_wmos::ObjectWmos::default(),
        }
    }
}

/// The map's WMO defs in list order, with a number that names what they hold: a new one whenever
/// any of them may have changed, never one another list had. A link cast answers from the defs
/// alone, so two casts of one pose over one revision answer alike
/// (the link casts' per-frame memo). Every write goes through [`Self::edit`].
pub(crate) struct Defs {
    list: Vec<Arc<PlacedWmo>>,
    revision: u64,
}

impl Default for Defs {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            revision: next_list_revision(),
        }
    }
}

impl std::ops::Deref for Defs {
    type Target = Vec<Arc<PlacedWmo>>;

    fn deref(&self) -> &Self::Target {
        &self.list
    }
}

impl std::fmt::Debug for Defs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.list.fmt(f)
    }
}

impl Defs {
    /// The list to change; it takes a new revision first, whether or not it then changes.
    pub(crate) fn edit(&mut self) -> &mut Vec<Arc<PlacedWmo>> {
        self.revision = next_list_revision();
        &mut self.list
    }

    /// The number naming what the defs hold now.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
}

fn next_list_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The unique id the map-global WMO's def is kept by.
const GLOBAL_WMO_UID: u32 = u32::MAX;

/// A chunk's rank in its area's walk (`0x7d6bf0`): `0x7b4df0` splits 16×16 into four quadrants in
/// the order low-y low-x, low-y high-x, high-y high-x, high-y low-x, recursing at
/// `0x7b4e7e`/`0x7b4ea3`/`0x7b4ec7`/`0x7b4ee8` until depth 2 at `0x7b4e3d` hands a 4×4 block to
/// `0x7d6bf0`, each block row-major.
pub fn chunk_add_order(index_x: u32, index_y: u32) -> u32 {
    fn quad(y: u32, x: u32) -> u32 {
        match (y & 1, x & 1) {
            (0, 0) => 0,
            (0, 1) => 1,
            (1, 1) => 2,
            _ => 3,
        }
    }
    let q0 = quad(index_y >> 3, index_x >> 3);
    let q1 = quad(index_y >> 2, index_x >> 2);
    let leaf = ((index_y & 3) << 2) | (index_x & 3);
    q0 * 64 + q1 * 16 + leaf
}

/// The resident areas a distance sort keeps: the streaming window holds at most 16 tiles, and 64
/// leaves room for tiles a teleport has not released yet.
const AREA_ORDER_TILES: usize = 64;

/// The resident areas sorted nearest first from the camera point (`0x7b5950`): each area's
/// squared distance from its bounds (`area+0x24`, filled at `0x7d9a70`) to the world point at
/// `0xcd7778`/`0xcd777c` is taken at `0x7b5ae3` (`0x7b4830`) and the areas are ordered at
/// `0x7b5b4c` by `0x7b47f0`, then `0x7b4df0` walks them in that order at `0x7b5c41`.
#[derive(Clone, Copy)]
pub struct AreaOrder {
    tiles: [(u32, u32); AREA_ORDER_TILES],
    len: usize,
}

impl AreaOrder {
    /// An empty order, for a scaffold without a facet map.
    pub fn empty() -> Self {
        Self {
            tiles: [(0, 0); AREA_ORDER_TILES],
            len: 0,
        }
    }

    /// Ranks the loaded tiles and the tiles whose models still settle nearest first from the WoW
    /// point `(point_x, point_y)` (`0x7b5950`), equal distances in tile grid order.
    pub fn new(map: &FacetMap, point_x: f32, point_y: f32) -> Self {
        let mut entries = [((0u32, 0u32), 0f32); AREA_ORDER_TILES];
        let mut len = 0;
        let pending = map.pending.keys().map(|&(x, y)| (x, y));
        for (tile_x, tile_y) in map.tile_keys().chain(pending) {
            if len == AREA_ORDER_TILES {
                break;
            }
            let dist = tile_distance_sq(tile_x, tile_y, point_x, point_y);
            entries[len] = ((tile_x, tile_y), dist);
            len += 1;
        }
        entries[..len].sort_unstable_by(|a, b| {
            let ((ax, ay), ad) = *a;
            let ((bx, by), bd) = *b;
            ad.total_cmp(&bd)
                .then_with(|| ay.cmp(&by).then_with(|| ax.cmp(&bx)))
        });
        let mut order = Self::empty();
        order.len = len;
        for (i, &(tile, _)) in entries[..len].iter().enumerate() {
            order.tiles[i] = tile;
        }
        order
    }

    /// The resident tiles in distance order, nearest first.
    pub fn tiles(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.tiles[..self.len].iter().copied()
    }

    /// The area's rank in the distance order, `u32::MAX` when its tile is not resident.
    pub fn rank(&self, tile_x: u32, tile_y: u32) -> u32 {
        self.tiles[..self.len]
            .iter()
            .position(|&t| t == (tile_x, tile_y))
            .map_or(u32::MAX, |i| i as u32)
    }
}

/// The squared distance from the WoW point `(point_x, point_y)` to tile `(tile_x, tile_y)`'s
/// world bounds in the WoW x/y plane (`0x7b4830`): each axis's gap to the tile square, zero
/// inside. The square spans 16 chunks from its high edge, world x falling with `tile_y` and world
/// y with `tile_x` (`0x7d9a70`).
fn tile_distance_sq(tile_x: u32, tile_y: u32, point_x: f32, point_y: f32) -> f32 {
    let chunk = benilla_movement::terrain::CHUNK_SIZE;
    let origin = benilla_movement::terrain::MAP_ORIGIN;
    let tile = 16.0 * chunk;
    let x_max = origin - ((tile_y * 16) as f32) * chunk;
    let x_min = x_max - tile;
    let y_max = origin - ((tile_x * 16) as f32) * chunk;
    let y_min = y_max - tile;
    let gap = |v: f32, lo: f32, hi: f32| {
        if v < lo {
            lo - v
        } else if v > hi {
            v - hi
        } else {
            0.0
        }
    };
    let (dx, dy) = (gap(point_x, x_min, x_max), gap(point_y, y_min, y_max));
    dx * dx + dy * dy
}

impl FacetMap {
    /// A map whose WDT `MAIN` grid reads `exists(tile_x, tile_y)`, one WMO with no terrain when
    /// `wmo_only`.
    pub fn new(wmo_only: bool, exists: impl Fn(u32, u32) -> bool) -> Self {
        let mut map = Self {
            wmo_only,
            building_pending: wmo_only,
            ..Self::default()
        };
        for row in 0..64 {
            for col in 0..64 {
                map.exists[(row * 64 + col) as usize] = exists(col, row);
            }
        }
        map
    }

    /// Whether the map's chunks name their doodads by falling fade level (`MPHD` bit 3), so a walk
    /// ends at the first one below its class ([`Self::doodad_walk_reaches`]).
    pub fn set_doodads_by_size(&mut self, by_size: bool) {
        self.doodads_by_size = by_size;
    }

    /// Reads LiquidType flags from `types`.
    pub fn set_liquid_types(&mut self, types: Arc<LiquidTypes>) {
        self.liquid_types = Some(types);
    }

    /// Whether tile `(tile_x, tile_y)` is in.
    pub fn has_tile(&self, tile_x: u32, tile_y: u32) -> bool {
        self.tiles[(tile_y * 64 + tile_x) as usize].is_some()
    }

    /// The loaded tiles, as `(tile_x, tile_y)`.
    pub fn tile_keys(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| t.is_some())
            .map(|(i, _)| ((i % 64) as u32, (i / 64) as u32))
    }

    /// The tiles whose models still settle, as `(tile_x, tile_y)`.
    pub fn pending_tile_keys(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.pending.keys().copied()
    }

    /// Takes in the ADT tile `(tile_x, tile_y)` from its chunks and placements, its models read
    /// from `models`: each chunk's map objects then doodads in MCRF order, as the chunk links
    /// them (`0x7c6150`), a doodad or WMO met before shared by its unique id.
    pub fn insert_tile(
        &mut self,
        tile_x: u32,
        tile_y: u32,
        chunks: &[ChunkMesh],
        doodads: &[Placed],
        wmos: &[WmoInstance],
        flight_bounds: Option<[[i16; 9]; 2]>,
        models: &dyn FacetModels,
    ) {
        self.remove_tile(tile_x, tile_y);
        self.objects.mark_stale();
        let mut placed: HashMap<u32, &Placed> = HashMap::new();
        for d in doodads {
            placed.entry(d.unique_id).or_insert(d);
        }
        let mut buildings: HashMap<u32, &WmoInstance> = HashMap::new();
        for w in wmos {
            buildings.entry(w.unique_id).or_insert(w);
        }
        let mut tile = FacetTile {
            chunks: (0..256).map(|_| None).collect(),
            boxes: vec![None; 256],
            terrain: vec![None; 256],
            blocks: [None; 16],
            levels: (0..256).map(|_| WalkLevels::default()).collect(),
            flight_bounds,
            doodads: Vec::new(),
            wmos: Vec::new(),
        };
        let (mut held_doodads, mut held_wmos) = (HashSet::new(), HashSet::new());
        let centre = Vec3::new(MAP_ORIGIN, MAP_ORIGIN, 0.0);
        for c in chunks {
            for uid in &c.wmo_refs {
                let Some(w) = buildings.get(uid) else {
                    continue;
                };
                if held_wmos.insert(*uid) {
                    self.hold_wmo(w, centre, models);
                    tile.wmos.push(*uid);
                }
            }
            if c.index_x >= 16 || c.index_y >= 16 {
                continue;
            }
            let slot_index = (c.index_y * 16 + c.index_x) as usize;
            let (chunk_x, chunk_y) = (tile_x * 16 + c.index_x, tile_y * 16 + c.index_y);
            let order = chunk_add_order(c.index_x, c.index_y);
            let mut list = Vec::with_capacity(c.doodad_refs.len());
            let mut levels = vec![NO_DOODAD_LEVEL; c.doodad_refs.len()];
            for (mcrf, uid) in c.doodad_refs.iter().enumerate() {
                let Some(p) = placed.get(uid) else { continue };
                let entry = self.doodads.entry(*uid).or_insert_with(|| {
                    let model = models.m2(&p.model).unwrap_or_default();
                    HeldDoodad {
                        doodad: Arc::new(Doodad::new(&placement_of(p), 0, model)),
                        tiles: 0,
                        refs: Vec::new(),
                    }
                });
                if held_doodads.insert(*uid) {
                    tile.doodads.push(*uid);
                    entry.tiles += 1;
                }
                entry.refs.push(DoodadChunkRef {
                    chunk_x,
                    chunk_y,
                    mcrf: mcrf as u32,
                    chunk_order: order,
                });
                levels[mcrf] = extent_level(&entry.doodad.extent);
                list.push(entry.doodad.clone());
            }
            let mut heights = [0f32; 145];
            heights.copy_from_slice(&c.mcvt[..145]);
            let mut chunk = Chunk {
                row: (tile_y * 16 + c.index_y) as i32,
                col: (tile_x * 16 + c.index_x) as i32,
                z: c.base_z,
                heights,
                holes: c.holes,
                impassable: c.impassable,
                doodads: list,
                objects: Vec::new(),
                liquids: Vec::new(),
            };
            chunk.liquids = c
                .liquid_grids
                .iter()
                .map(|l| chunk_liquid(&chunk, l))
                .collect();
            let terrain = ChunkTerrain::of(&chunk);
            let bounds = benilla_movement::terrain::chunk_bounds(&chunk);
            tile.chunks[slot_index] = Some(chunk);
            tile.boxes[slot_index] = Some(bounds);
            tile.terrain[slot_index] = Some(terrain);
            tile.levels[slot_index] = WalkLevels::new(levels);
        }
        tile.blocks = block_bounds(&tile.chunks, &tile.boxes, &tile.terrain);
        self.tiles[(tile_y * 64 + tile_x) as usize] = Some(Box::new(tile));
        self.list_revision = next_list_revision();
        self.ground_revision = next_list_revision();
    }

    /// Lets go of tile `(tile_x, tile_y)` and of every doodad and WMO no other tile holds.
    pub fn remove_tile(&mut self, tile_x: u32, tile_y: u32) {
        self.pending.remove(&(tile_x, tile_y));
        self.remove_pending_refs(tile_x, tile_y);
        let Some(tile) = self.tiles[(tile_y * 64 + tile_x) as usize].take() else {
            return;
        };
        self.objects.mark_stale();
        self.list_revision = next_list_revision();
        self.ground_revision = next_list_revision();
        for uid in tile.doodads {
            let Some(e) = self.doodads.get_mut(&uid) else {
                continue;
            };
            e.tiles -= 1;
            e.refs
                .retain(|r| (r.chunk_x >> 4, r.chunk_y >> 4) != (tile_x, tile_y));
            if e.tiles == 0 {
                self.doodads.remove(&uid);
            }
        }
        for uid in tile.wmos {
            self.release_wmo(uid);
        }
    }

    /// Drops the MCRF references of pending tile `(tile_x, tile_y)`.
    fn remove_pending_refs(&mut self, tile_x: u32, tile_y: u32) {
        self.list_revision = next_list_revision();
        self.pending_refs.retain(|_, refs| {
            refs.retain(|r| (r.chunk_x >> 4, r.chunk_y >> 4) != (tile_x, tile_y));
            !refs.is_empty()
        });
    }

    /// Takes in a WMO-only map's one building from its WDT MODF entry (`0x7bf8b0`, centred on the
    /// origin).
    pub fn insert_global_wmo(&mut self, w: &WmoInstance, models: &dyn FacetModels) {
        let w = WmoInstance {
            unique_id: GLOBAL_WMO_UID,
            ..w.clone()
        };
        self.hold_wmo(&w, Vec3::default(), models);
        self.ground_revision = next_list_revision();
        self.building_pending = false;
        self.objects.mark_stale();
    }

    /// A reference on the WMO `w`, its def built on the first: placed about `centre` (`0x7bf460`),
    /// linked to its read root (`0x7b5d00`) and its groups' doodads of set 0 and its own set.
    fn hold_wmo(&mut self, w: &WmoInstance, centre: Vec3, models: &dyn FacetModels) {
        if let Some(n) = self.def_refs.get_mut(&w.unique_id) {
            *n += 1;
            return;
        }
        self.def_refs.insert(w.unique_id, 1);
        // The MODF box is the def's until its root is read; a def joins with its root read.
        let place = wmo::Placement {
            unique_id: w.unique_id,
            position: w.raw_position,
            rotation: w.rotation,
            extents: [[0.0; 3]; 2],
        };
        let mut def = PlacedWmo::new(&place, centre);
        if let Some((m, root)) = models
            .wmo(&w.model)
            .and_then(|m| Some((m, m.movement.clone()?)))
        {
            def.prepare(root);
            let props = props_of(m, &def, w.doodad_set, models);
            place_props(&mut def, &props);
        }
        self.push_def(def);
    }

    /// The map's WMOs in list order (`0xd25440`), the game objects' among them.
    pub(crate) fn wmo_defs(&self) -> &[Arc<PlacedWmo>] {
        &self.defs
    }

    /// The number naming what [`Self::wmo_defs`] holds: a new one whenever any def may have
    /// changed, never one another map's defs had.
    pub(crate) fn wmo_defs_revision(&self) -> u64 {
        self.defs.revision()
    }

    /// Test support for [`crate::wmo_portal::mirror_link_defs`]: unlinks the defs `gone` names,
    /// then links `defs` at the list's tail.
    pub fn mirror_defs(&mut self, gone: &[u32], defs: Vec<PlacedWmo>) {
        for &uid in gone {
            self.remove_def(uid);
        }
        for def in defs {
            self.push_def(def);
        }
        self.ground_revision = next_list_revision();
    }

    /// Links a def at the list's tail (`0x7bf1a5`).
    fn push_def(&mut self, def: PlacedWmo) {
        self.def_slots.insert(def.unique_id, self.defs.len());
        self.defs.edit().push(Arc::new(def));
    }

    /// Unlinks the def `uid`, the rest keeping their order.
    fn remove_def(&mut self, uid: u32) {
        let Some(at) = self.def_slots.remove(&uid) else {
            return;
        };
        self.defs.edit().remove(at);
        for (i, d) in self.defs.iter().enumerate().skip(at) {
            self.def_slots.insert(d.unique_id, i);
        }
    }

    /// The def of the placed WMO `unique_id`.
    fn def(&self, unique_id: u32) -> Option<&PlacedWmo> {
        self.defs
            .get(*self.def_slots.get(&unique_id)?)
            .map(|d| &**d)
    }

    fn release_wmo(&mut self, uid: u32) {
        let Some(n) = self.def_refs.get_mut(&uid) else {
            return;
        };
        *n -= 1;
        if *n == 0 {
            self.def_refs.remove(&uid);
            self.remove_def(uid);
        }
    }

    /// The world box of the placed WMO `unique_id`'s group `group` (`group+0x24`: the MOGI box
    /// turned into the world and grown by each placed doodad's box, `0x7b4fa0` at `0x7b4feb`);
    /// `None` before the placement or the group is in the map.
    pub fn wmo_group_box(
        &self,
        unique_id: u32,
        group: u16,
    ) -> Option<benilla_movement::math::Bounds> {
        // The groups are linked in their root's order (`0x7bde50`), so a group's index is its place.
        self.def(unique_id)?
            .groups
            .get(usize::from(group))
            .map(|g| g.bounds)
    }

    /// The world sphere (centre and radius) of the placed WMO `unique_id`'s group `group`
    /// (`group+0x3c`, from the MOGI box through the def matrix, `0x7ae670`), before any doodad
    /// grows the group box; `None` before the placement or the group is in the map.
    pub fn wmo_group_sphere(
        &self,
        unique_id: u32,
        group: u16,
    ) -> Option<(benilla_movement::math::Vec3, f32)> {
        self.def(unique_id)?.group_sphere(usize::from(group))
    }

    /// Records the terrain-only chunk boxes of tile `(tile_x, tile_y)` while its models settle;
    /// the chunk box `[chunk+0x4c]` is built with the chunk (`0x7c5220`) before its doodads load,
    /// each at fade level 0 until its own box is set (`0x7bdb10`).
    pub fn set_pending_boxes(&mut self, tile_x: u32, tile_y: u32, chunks: &[ChunkMesh]) {
        self.remove_pending_refs(tile_x, tile_y);
        let mut boxes = vec![None; 256];
        let mut terrain = vec![None; 256];
        let mut geometry: Vec<Option<Chunk>> = (0..256).map(|_| None).collect();
        let mut levels: Vec<WalkLevels> = (0..256).map(|_| WalkLevels::default()).collect();
        for c in chunks {
            if c.index_x >= 16 || c.index_y >= 16 {
                continue;
            }
            let slot_index = (c.index_y * 16 + c.index_x) as usize;
            let mut heights = [0f32; 145];
            heights.copy_from_slice(&c.mcvt[..145]);
            let chunk = Chunk {
                row: (tile_y * 16 + c.index_y) as i32,
                col: (tile_x * 16 + c.index_x) as i32,
                z: c.base_z,
                heights,
                holes: c.holes,
                impassable: c.impassable,
                doodads: Vec::new(),
                objects: Vec::new(),
                liquids: Vec::new(),
            };
            boxes[slot_index] = Some(benilla_movement::terrain::chunk_bounds(&chunk));
            terrain[slot_index] = Some(ChunkTerrain::of(&chunk));
            geometry[slot_index] = Some(chunk);
            levels[slot_index] = WalkLevels::new(vec![0; c.doodad_refs.len()]);
            let (chunk_x, chunk_y) = (tile_x * 16 + c.index_x, tile_y * 16 + c.index_y);
            let order = chunk_add_order(c.index_x, c.index_y);
            for (mcrf, uid) in c.doodad_refs.iter().enumerate() {
                self.pending_refs
                    .entry(*uid)
                    .or_default()
                    .push(DoodadChunkRef {
                        chunk_x,
                        chunk_y,
                        mcrf: mcrf as u32,
                        chunk_order: order,
                    });
            }
        }
        self.pending.insert(
            (tile_x, tile_y),
            PendingTile {
                blocks: block_bounds(&geometry, &boxes, &terrain),
                boxes,
                terrain,
                chunks: geometry,
                levels,
            },
        );
    }

    /// A doodad of settling tile `(tile_x, tile_y)` was read: every chunk of the tile listing it is
    /// raised to its top (`0x7b55e0` over its parents, `0x7b4fb5`), and it takes its fade level.
    pub fn raise_pending(
        &mut self,
        tile_x: u32,
        tile_y: u32,
        placed: &Placed,
        model: Arc<doodad::Model>,
    ) {
        let (Some(tile), Some(refs)) = (
            self.pending.get_mut(&(tile_x, tile_y)),
            self.pending_refs.get(&placed.unique_id),
        ) else {
            return;
        };
        let extent = Doodad::new(&placement_of(placed), 0, model).extent;
        let level = extent_level(&extent);
        for r in refs
            .iter()
            .filter(|r| (r.chunk_x >> 4, r.chunk_y >> 4) == (tile_x, tile_y))
        {
            let slot = TileChunks::slot(r.chunk_x, r.chunk_y);
            tile.levels[slot].set(r.mcrf as usize, level);
            let Some(b) = tile.boxes[slot].as_mut() else {
                continue;
            };
            if extent.max.z > b.max.z {
                b.max.z = extent.max.z;
                let block = &mut tile.blocks[(slot >> 6) * 4 + ((slot & 0xf) >> 2)];
                *block = Some(block.map_or(*b, |held| held.union(b)));
            }
        }
    }

    /// Whether a chunk's doodad walk at fade class `level` comes to the reference `r`
    /// (`0x799980`): on a map whose chunks name their doodads by falling fade level it returns at
    /// the first one below the class (`0x799b41`/`0x799b48`).
    pub fn doodad_walk_reaches(&self, r: &DoodadChunkRef, level: usize) -> bool {
        if !self.doodads_by_size {
            return true;
        }
        let (tile_x, tile_y) = (r.chunk_x >> 4, r.chunk_y >> 4);
        let levels = match &self.tiles[(tile_y * 64 + tile_x) as usize] {
            Some(tile) => &tile.levels,
            None => match self.pending.get(&(tile_x, tile_y)) {
                Some(tile) => &tile.levels,
                None => return true,
            },
        };
        levels[TileChunks::slot(r.chunk_x, r.chunk_y)].reaches(r.mcrf as usize, level)
    }

    /// The box of map chunk grid `(chunk_x, chunk_y)` (`chunk+0x4c`, `0x7c5220`): its grid square
    /// from the lowest height to the highest, raised to the top of each listed doodad read so far
    /// (`0x7b4fb5`); `None` when the chunk is in no tile, loaded or settling.
    pub fn chunk_box(&self, chunk_x: u32, chunk_y: u32) -> Option<benilla_movement::math::Bounds> {
        self.tile_chunks(chunk_x >> 4, chunk_y >> 4)?
            .chunk_box(chunk_x, chunk_y)
    }

    /// Tile `(tile_x, tile_y)`'s chunks, loaded or still settling.
    pub(crate) fn tile_chunks(&self, tile_x: u32, tile_y: u32) -> Option<TileChunks<'_>> {
        if tile_x >= 64 || tile_y >= 64 {
            return None;
        }
        if let Some(tile) = self
            .tiles
            .get((tile_y * 64 + tile_x) as usize)
            .and_then(|t| t.as_deref())
        {
            return Some(TileChunks {
                chunks: &tile.chunks,
                boxes: &tile.boxes,
                terrain: &tile.terrain,
                blocks: &tile.blocks,
            });
        }
        let tile = self.pending.get(&(tile_x, tile_y))?;
        Some(TileChunks {
            chunks: &tile.chunks,
            boxes: &tile.boxes,
            terrain: &tile.terrain,
            blocks: &tile.blocks,
        })
    }

    /// Widens every block's bounds past any frustum, so a walk tests each chunk on its own.
    #[cfg(test)]
    pub(crate) fn open_blocks(&mut self) {
        let all = benilla_movement::math::Vec3::new(1e9, 1e9, 1e9);
        let none = benilla_movement::math::Vec3::new(-1e9, -1e9, -1e9);
        for tile in self.tiles.iter_mut().flatten() {
            tile.blocks = [Some(benilla_movement::math::Bounds::new(none, all)); 16];
        }
    }

    /// The chunk's stored terrain-only box (`chunk+0x8c`, `0x7c5220`), before any listed doodad
    /// raises the chunk box (`0x7b4fb5`); `None` when the chunk is in neither store.
    pub fn chunk_terrain_box(
        &self,
        chunk_x: u32,
        chunk_y: u32,
    ) -> Option<benilla_movement::math::Bounds> {
        self.chunk_terrain(chunk_x, chunk_y).map(|t| t.bounds)
    }

    /// The chunk's stored sphere (`chunk+0x3c`/`chunk+0x48`, `0x7c5220`), its terrain box's centre
    /// and half-diagonal; `None` when the chunk is in neither store.
    pub fn chunk_sphere(&self, chunk_x: u32, chunk_y: u32) -> Option<benilla_movement::math::Vec3> {
        self.chunk_terrain(chunk_x, chunk_y).map(|t| t.center)
    }

    /// The chunk's stored sphere radius (`chunk+0x48`, `0x7c5220`).
    pub fn chunk_sphere_radius(&self, chunk_x: u32, chunk_y: u32) -> Option<f32> {
        self.chunk_terrain(chunk_x, chunk_y).map(|t| t.radius)
    }

    fn chunk_terrain(&self, chunk_x: u32, chunk_y: u32) -> Option<ChunkTerrain> {
        let tile = self.tile_chunks(chunk_x >> 4, chunk_y >> 4)?;
        tile.terrain(chunk_x, chunk_y).copied()
    }

    /// The loaded or pending geometry of map chunk grid `(chunk_x, chunk_y)`, as
    /// [`Self::chunk_box`] takes it.
    pub fn chunk_geometry(&self, chunk_x: u32, chunk_y: u32) -> Option<&Chunk> {
        self.tile_chunks(chunk_x >> 4, chunk_y >> 4)?
            .geometry(chunk_x, chunk_y)
    }

    /// The chunks whose MCRF lists map doodad `unique_id`, each with its MCRF index and its
    /// chunk's add-order rank.
    pub fn doodad_chunks(&self, unique_id: u32) -> impl Iterator<Item = DoodadChunkRef> + '_ {
        let loaded = self
            .doodads
            .get(&unique_id)
            .map_or(&[][..], |d| d.refs.as_slice());
        let pending = self
            .pending_refs
            .get(&unique_id)
            .map_or(&[][..], |r| r.as_slice());
        loaded.iter().copied().chain(pending.iter().copied())
    }

    /// The revision of the chunks' doodad lists ([`Self::doodad_chunks`]): it moves when a tile
    /// changes them.
    pub fn list_revision(&self) -> u64 {
        self.list_revision
    }

    /// The box of the map chunk under the WoW point `at`, as [`Self::chunk_box`].
    pub fn chunk_box_at(&self, at: Vec3) -> Option<benilla_movement::math::Bounds> {
        let (chunk_x, chunk_y) = benilla_formats::world_to_chunk(at.x, at.y);
        self.chunk_box(chunk_x, chunk_y)
    }

    /// Whether the ground and liquid at WoW `(x, y)` are in, or never will be: false only
    /// while its tile, or the map's one building, is still being read.
    pub fn loaded_at(&self, x: f32, y: f32) -> bool {
        if self.wmo_only {
            return !self.building_pending;
        }
        let (chunk_x, chunk_y) = benilla_formats::world_to_chunk(x, y);
        !matches!(self.tile(chunk_y >> 4, chunk_x >> 4), Tile::Pending)
    }

    /// The query over this data, as a [`benilla_movement::world::FacetSource`].
    pub fn source(&self) -> Map<'_> {
        Map(self)
    }
}

impl MapData for FacetMap {
    fn wmo_only(&self) -> bool {
        self.wmo_only
    }

    fn building_pending(&self) -> bool {
        self.building_pending
    }

    fn tile(&self, row: u32, col: u32) -> Tile<'_> {
        let i = (row * 64 + col) as usize;
        match self.tiles.get(i) {
            Some(Some(t)) => Tile::Loaded(t.as_ref()),
            _ if self.exists.get(i).copied().unwrap_or(false) => Tile::Pending,
            _ => Tile::Absent,
        }
    }

    fn map_objects(&self) -> &[Arc<PlacedWmo>] {
        &self.defs
    }

    fn objects(&self) -> Option<&dyn ObjectLayer> {
        Some(self)
    }

    fn liquid_type_flags(&self, id: u32) -> u32 {
        self.liquid_types
            .as_ref()
            .and_then(|t| t.get(id))
            .map_or(0, |r| r.flags)
    }
}

/// An MDDF doodad's placement, as `0x7becd0` reads it.
fn placement_of(p: &Placed) -> Placement {
    Placement {
        unique_id: p.unique_id,
        position: p.raw_position,
        rotation: p.rotation,
        scale: p.raw_scale,
    }
}

/// One MODD doodad a placed WMO's group links (`0x7bf740`): the group, its MODD index, its
/// placement in WMO model space and its model's collision.
#[derive(Clone)]
struct Prop {
    group: usize,
    index: u16,
    position: Vec3,
    orientation: [f32; 4],
    scale: f32,
    model: Arc<doodad::Model>,
}

/// The doodads each of `def`'s groups links by its MODR: those of set 0 and of `doodad_set`,
/// each by the first MODS set holding it.
fn props_of(m: &WmoModel, def: &PlacedWmo, doodad_set: u16, models: &dyn FacetModels) -> Vec<Prop> {
    let mut out = Vec::new();
    for (gi, g) in def.groups.iter().enumerate() {
        for &r in m
            .group_doodad_refs
            .get(g.index as usize)
            .into_iter()
            .flatten()
        {
            let set = m
                .doodad_sets
                .iter()
                .position(|s| (s.start..s.start + s.count).contains(&u32::from(r)));
            if set != Some(0) && set != Some(usize::from(doodad_set)) {
                continue;
            }
            let Some(md) = m.doodads.get(usize::from(r)) else {
                continue;
            };
            out.push(Prop {
                group: gi,
                index: r,
                position: Vec3::new(md.position[0], md.position[1], md.position[2]),
                orientation: md.orientation,
                scale: md.scale,
                model: models.m2(&md.model).unwrap_or_default(),
            });
        }
    }
    out
}

/// Places `props` through `def`'s matrix into its groups, one doodad a MODD index however many
/// groups link it.
fn place_props(def: &mut PlacedWmo, props: &[Prop]) {
    let mut made: HashMap<u16, Arc<Doodad>> = HashMap::new();
    for p in props {
        let d = made
            .entry(p.index)
            .or_insert_with(|| {
                Arc::new(def.doodad(
                    u32::from(p.index),
                    p.position,
                    p.orientation,
                    p.scale,
                    p.model.clone(),
                ))
            })
            .clone();
        def.add_doodad(p.group, d);
    }
}

/// A chunk's liquid as `0x7c5690` links it: an MCLQ block over the whole grid, an MH2O instance
/// over its rectangle.
fn chunk_liquid(chunk: &Chunk, l: &ChunkLiquidGrid) -> ChunkLiquid {
    match l.cells {
        Some(cells) => {
            ChunkLiquid::mclq(chunk, l.kind, &l.heights, cells, l.min_height, l.max_height)
        }
        None => ChunkLiquid::mh2o(
            chunk,
            l.kind,
            l.x_offset,
            l.y_offset,
            l.width,
            l.height,
            l.exists.clone(),
            &l.heights,
            l.min_height,
            l.max_height,
        ),
    }
}

/// What a movement system borrows to ask the world for facets: `facets.source()` is the query.
#[derive(SystemParam)]
pub struct WorldFacets<'w> {
    map: Res<'w, FacetMap>,
}

impl WorldFacets<'_> {
    /// The facet query over the map as it stands this frame.
    pub fn source(&self) -> Map<'_> {
        self.map.source()
    }

    /// The map's data.
    pub fn map(&self) -> &FacetMap {
        &self.map
    }
}

/// FNV-1a over 32-bit words.
fn fnv(h: &mut u64, w: u32) {
    for b in w.to_le_bytes() {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x100_0000_01b3);
    }
}

/// A facet query's answer as one number, to compare two answers by: each facet's plane and
/// vertices as bits, its id, then the result.
pub fn answer_hash(ok: bool, facets: &[Facet], ids: &[u64]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325;
    for (f, id) in facets.iter().zip(ids) {
        for w in [f.plane.n.x, f.plane.n.y, f.plane.n.z, f.plane.d] {
            fnv(&mut h, w.to_bits());
        }
        for v in f.v {
            for w in [v.x, v.y, v.z] {
                fnv(&mut h, w.to_bits());
            }
        }
        fnv(&mut h, *id as u32);
        fnv(&mut h, (*id >> 32) as u32);
    }
    fnv(&mut h, u32::from(ok));
    h
}

/// A tile, or the map's one building, waiting on its models.
#[derive(Default)]
struct Waiting {
    /// By URL.
    m2: HashMap<String, Handle<M2Model>>,
    wmo: HashMap<String, Handle<WmoModel>>,
    /// The WMOs' own doodads are asked for.
    props: bool,
    /// The tile's doodads whose model has not raised its chunks' boxes yet, by their place in the
    /// ADT's list.
    unraised: Vec<(usize, Handle<M2Model>)>,
}

/// The facet map's feed: the map it is for and what each tile still waits on.
#[derive(Resource, Default)]
pub(crate) struct FacetFeed {
    map_dir: Option<String>,
    wdt_read: bool,
    waiting: HashMap<(i32, i32), Waiting>,
    /// The game objects' models, by the name the object gives, so a frame's lookups build no URL.
    object_models: HashMap<String, Handle<M2Model>>,
    /// The WMO game objects' roots and their doodads' models, by URL.
    object_wmos: Waiting,
    /// The WMO game objects' models whose root and doodads are all read or never will be, by the
    /// name the object gives: settled for good, as `object_wmos` holds their handles.
    object_wmos_ready: HashSet<String>,
    /// Some M2 object's model is still being read, or the map is new: the objects go in again.
    objects_due: bool,
    /// The same for the WMO objects.
    object_wmos_due: bool,
}

/// The map-global WMO's waiting key, off the tile grid.
const GLOBAL_KEY: (i32, i32) = (-1, -1);

/// The models a waiting entry asked for, by name.
struct Loaded<'a> {
    m2: &'a Assets<M2Model>,
    wmo: &'a Assets<WmoModel>,
    asked: &'a Waiting,
}

impl FacetModels for Loaded<'_> {
    fn m2(&self, name: &str) -> Option<Arc<doodad::Model>> {
        let h = self.asked.m2.get(&m2_url(name))?;
        self.m2.get(h).map(|m| m.hull.clone())
    }

    fn wmo(&self, name: &str) -> Option<&WmoModel> {
        let h = self.asked.wmo.get(&wmo_url(name))?;
        self.wmo.get(h)
    }
}

/// The WMO game objects into the map: each root asked for, then its doodads' models, and an
/// object joins once all of them are read or never will be.
fn feed_wmo_objects(
    map: &mut FacetMap,
    asked: &mut Waiting,
    settled_names: &mut HashSet<String>,
    objects: &[FacetWmoObject],
    server: &AssetServer,
    m2s: &Assets<M2Model>,
    wmos: &Assets<WmoModel>,
) {
    // Every model settled, the common frame: the objects go in as they came, nothing asked.
    if objects.iter().all(|o| settled_names.contains(&o.model)) {
        let loaded = Loaded {
            m2: m2s,
            wmo: wmos,
            asked,
        };
        map.set_wmo_objects(objects, &loaded);
        return;
    }
    let mut ready = Vec::with_capacity(objects.len());
    for o in objects {
        if settled_names.contains(&o.model) {
            ready.push(o.clone());
            continue;
        }
        let url = wmo_url(&o.model);
        let h = asked
            .wmo
            .entry(url)
            .or_insert_with_key(|url| server.load(url.clone()))
            .clone();
        if !settled(server, wmos, &h) {
            continue;
        }
        let props: Vec<String> = wmos
            .get(&h)
            .into_iter()
            .flat_map(|m| m.doodads.iter())
            .map(|d| m2_url(&d.model))
            .collect();
        let mut read = true;
        for url in props {
            let h = asked
                .m2
                .entry(url)
                .or_insert_with_key(|url| server.load(url.clone()));
            read &= settled(server, m2s, h);
        }
        if read {
            settled_names.insert(o.model.clone());
            ready.push(o.clone());
        }
    }
    let loaded = Loaded {
        m2: m2s,
        wmo: wmos,
        asked,
    };
    map.set_wmo_objects(&ready, &loaded);
}

/// Whether the asset is read or will never be.
fn settled<A: Asset>(server: &AssetServer, assets: &Assets<A>, h: &Handle<A>) -> bool {
    assets.contains(h) || matches!(server.load_state(h), LoadState::Failed(_))
}

/// Keeps [`FacetMap`] to the streamer's tiles: a tile dropped leaves, a tile read joins once the
/// models it places are read, and a new map starts afresh. The game objects are linked when one
/// comes, goes or moves (`0x780240` -> `0x7a1bc0` -> `0x7c2f80`), when the map changed under them
/// and when a model lands, never for standing still.
pub(super) fn feed_facet_map(
    mut map: ResMut<FacetMap>,
    mut feed: ResMut<FacetFeed>,
    streamer: Res<TerrainStreamer>,
    server: Res<AssetServer>,
    adts: Res<Assets<AdtTile>>,
    wdts: Res<Assets<WdtIndex>>,
    m2s: Res<Assets<M2Model>>,
    wmos: Res<Assets<WmoModel>>,
    liquid: Option<Res<LiquidTables>>,
    objects: Option<ResMut<FacetObjects>>,
    wmo_objects: Option<Res<FacetWmoObjects>>,
) {
    if feed.map_dir != streamer.map_dir {
        *feed = FacetFeed {
            map_dir: streamer.map_dir.clone(),
            objects_due: true,
            object_wmos_due: true,
            ..FacetFeed::default()
        };
        *map = FacetMap::default();
    }
    let wdt = streamer.wdt.as_ref().and_then(|h| wdts.get(h));
    if !feed.wdt_read {
        if let Some(w) = wdt {
            feed.wdt_read = true;
            feed.objects_due = true;
            feed.object_wmos_due = true;
            *map = FacetMap::new(w.global_wmo().is_some(), |x, y| w.has_tile(x, y));
            map.set_doodads_by_size(w.doodads_by_size());
            if w.global_wmo().is_some() {
                feed.waiting.insert(GLOBAL_KEY, Waiting::default());
            }
        } else if streamer.wdt_ungated {
            feed.wdt_read = true;
        }
    }
    if map.liquid_types.is_none() {
        if let Some(l) = &liquid {
            map.set_liquid_types(Arc::new(l.0.types.clone()));
        }
    }
    // Tiles the streamer let go of.
    let gone: Vec<(u32, u32)> = map
        .tile_keys()
        .filter(|&(x, y)| !streamer.tiles.contains_key(&(x as i32, y as i32)))
        .collect();
    if !gone.is_empty() {
        for (x, y) in gone {
            map.remove_tile(x, y);
        }
    }
    feed.waiting
        .retain(|k, _| *k == GLOBAL_KEY || streamer.tiles.contains_key(k));
    let stale_pending: Vec<(u32, u32)> = map
        .pending
        .keys()
        .copied()
        .filter(|&(x, y)| !streamer.tiles.contains_key(&(x as i32, y as i32)))
        .collect();
    if !stale_pending.is_empty() {
        for (x, y) in stale_pending {
            map.remove_pending_refs(x, y);
            map.pending.remove(&(x, y));
        }
    }
    // Tiles read since: ask for their models.
    for (&key, ts) in &streamer.tiles {
        let in_map = (0..64).contains(&key.0)
            && (0..64).contains(&key.1)
            && map.has_tile(key.0 as u32, key.1 as u32);
        if in_map || feed.waiting.contains_key(&key) {
            continue;
        }
        let Some(adt) = adts.get(&ts.handle) else {
            continue;
        };
        let mut m2 = HashMap::new();
        for d in &adt.doodads {
            let url = m2_url(&d.model);
            if !m2.contains_key(&url) {
                m2.insert(url.clone(), server.load(url));
            }
        }
        let mut wmo = HashMap::new();
        for w in &adt.wmos {
            let url = wmo_url(&w.model);
            if !wmo.contains_key(&url) {
                wmo.insert(url.clone(), server.load(url));
            }
        }
        let unraised = adt
            .doodads
            .iter()
            .enumerate()
            .filter_map(|(i, d)| Some((i, m2.get(&m2_url(&d.model))?.clone())))
            .collect();
        feed.waiting.insert(
            key,
            Waiting {
                m2,
                wmo,
                props: false,
                unraised,
            },
        );
    }
    // A pending tile's chunk boxes come from its ADT before its models settle (`0x7c5220`), and
    // each doodad read since raises its chunks' (`0x7b55e0`).
    for (&key, waiting) in &mut feed.waiting {
        if key == GLOBAL_KEY || !(0..64).contains(&key.0) || !(0..64).contains(&key.1) {
            continue;
        }
        let (tx, ty) = (key.0 as u32, key.1 as u32);
        if map.has_tile(tx, ty) {
            continue;
        }
        let Some(adt) = streamer.tiles.get(&key).and_then(|t| adts.get(&t.handle)) else {
            continue;
        };
        if !map.pending.contains_key(&(tx, ty)) {
            map.set_pending_boxes(tx, ty, &adt.chunks);
        }
        waiting.unraised.retain(|(i, handle)| {
            let Some(model) = m2s.get(handle) else {
                return true;
            };
            if let Some(placed) = adt.doodads.get(*i) {
                map.raise_pending(tx, ty, placed, model.hull.clone());
            }
            false
        });
    }
    let due = match objects {
        Some(mut o) => {
            let due = match o.bypass_change_detection().take_due() {
                Due::Moved(m) if !feed.objects_due && !map.objects.is_stale() => Due::Moved(m),
                _ => Due::All,
            };
            Some((o.into_inner(), due))
        }
        None => None,
    };
    if let Some((objects, Due::Moved(moved))) = &due {
        for o in moved.iter().filter_map(|&at| objects.list.get(at)) {
            let model = feed.object_models.get(&o.model).and_then(|h| m2s.get(h));
            map.set_object(o, model.map(|m| m.hull.clone()));
        }
    }
    if let Some((objects, Due::All)) = due {
        for o in &objects.list {
            if !feed.object_models.contains_key(&o.model) {
                let h = server.load(m2_url(&o.model));
                feed.object_models.insert(o.model.clone(), h);
            }
        }
        let held = &feed.object_models;
        map.set_objects(&objects.list, &|name| {
            m2s.get(held.get(name)?).map(|m| m.hull.clone())
        });
        let waiting = objects
            .list
            .iter()
            .filter_map(|o| held.get(&o.model))
            .any(|h| !settled(&server, &m2s, h));
        feed.objects_due = waiting;
    }
    if let Some(objects) = wmo_objects.filter(|o| o.is_changed() || feed.object_wmos_due) {
        let feed = &mut *feed;
        feed_wmo_objects(
            &mut map,
            &mut feed.object_wmos,
            &mut feed.object_wmos_ready,
            &objects.0,
            &server,
            &m2s,
            &wmos,
        );
        feed.object_wmos_due = objects
            .0
            .iter()
            .any(|o| !feed.object_wmos_ready.contains(&o.model));
    }
    if feed.waiting.is_empty() {
        return;
    }
    let global = wdt.and_then(|w| w.global_wmo());
    let mut ready = Vec::new();
    for (&key, w) in feed.waiting.iter_mut() {
        if key == GLOBAL_KEY && w.wmo.is_empty() {
            if let Some(g) = global {
                let url = wmo_url(&g.model);
                w.wmo.insert(url.clone(), server.load(url));
            }
        }
        if !w.wmo.values().all(|h| settled(&server, &wmos, h)) {
            continue;
        }
        if !w.props {
            w.props = true;
            let props: Vec<String> = w
                .wmo
                .values()
                .filter_map(|h| wmos.get(h))
                .flat_map(|m| m.doodads.iter())
                .map(|d| m2_url(&d.model))
                .collect();
            for url in props {
                if !w.m2.contains_key(&url) {
                    w.m2.insert(url.clone(), server.load(url));
                }
            }
        }
        if w.m2.values().all(|h| settled(&server, &m2s, h)) {
            ready.push(key);
        }
    }
    for key in ready {
        let Some(w) = feed.waiting.remove(&key) else {
            continue;
        };
        let loaded = Loaded {
            m2: &m2s,
            wmo: &wmos,
            asked: &w,
        };
        if key == GLOBAL_KEY {
            if let Some(g) = global {
                let inst = WmoInstance {
                    model: g.model.clone(),
                    position: g.position,
                    rotation: g.rotation,
                    unique_id: GLOBAL_WMO_UID,
                    doodad_set: g.doodad_set,
                    name_set: g.name_set,
                    flags: g.flags,
                    raw_position: g.position,
                };
                map.insert_global_wmo(&inst, &loaded);
            }
            continue;
        }
        let Some(adt) = streamer.tiles.get(&key).and_then(|t| adts.get(&t.handle)) else {
            continue;
        };
        if !(0..64).contains(&key.0) || !(0..64).contains(&key.1) {
            continue;
        }
        map.insert_tile(
            key.0 as u32,
            key.1 as u32,
            &adt.chunks,
            &adt.doodads,
            &adt.wmos,
            adt.flight_bounds,
            &loaded,
        );
    }
}
