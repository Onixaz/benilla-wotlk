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

mod object_wmos;
mod objects;
#[cfg(test)]
mod tests;

pub use object_wmos::{FacetWmoObject, FacetWmoObjects};
pub use objects::{FacetObject, FacetObjects};

/// One tile's chunks as the query reads them (`tile+0xbc`), and the placements it holds.
pub struct FacetTile {
    /// By `row * 16 + col` within the tile.
    chunks: Vec<Option<Chunk>>,
    /// Each chunk's box (`0x7c5220`: its grid square from the lowest to the highest height,
    /// raised to each listed doodad's top at `0x7b4fb5`), by `row * 16 + col`.
    boxes: Vec<Option<benilla_movement::math::Bounds>>,
    flight_bounds: Option<[[i16; 9]; 2]>,
    /// The doodads and WMOs this tile holds a reference on, by unique id.
    doodads: Vec<u32>,
    wmos: Vec<u32>,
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
    /// Tiles whose models are still settling: their chunks' terrain boxes (`0x7c5220`, before any
    /// listed doodad raises the top at `0x7b4fb5`), by tile `(tile_x, tile_y)`, `row * 16 + col`.
    pending: HashMap<(u32, u32), Vec<Option<benilla_movement::math::Bounds>>>,
    /// One doodad per unique id (`0x7becd0`), with the tiles holding it.
    doodads: HashMap<u32, (Arc<Doodad>, u32)>,
    /// The placed WMOs in the order they were created, and the tiles holding each.
    defs: Vec<Arc<PlacedWmo>>,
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
            pending: HashMap::new(),
            doodads: HashMap::new(),
            defs: Vec::new(),
            def_refs: HashMap::new(),
            liquid_types: None,
            objects: objects::Objects::default(),
            object_wmos: object_wmos::ObjectWmos::default(),
        }
    }
}

/// The unique id the map-global WMO's def is kept by.
const GLOBAL_WMO_UID: u32 = u32::MAX;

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
            let mut list = Vec::with_capacity(c.doodad_refs.len());
            for uid in &c.doodad_refs {
                let Some(p) = placed.get(uid) else { continue };
                if held_doodads.insert(*uid) {
                    tile.doodads.push(*uid);
                    let entry = self.doodads.entry(*uid).or_insert_with(|| {
                        let place = Placement {
                            unique_id: p.unique_id,
                            position: p.raw_position,
                            rotation: p.rotation,
                            scale: p.raw_scale,
                        };
                        let model = models.m2(&p.model).unwrap_or_default();
                        (Arc::new(Doodad::new(&place, 0, model)), 0)
                    });
                    entry.1 += 1;
                }
                list.push(self.doodads[uid].0.clone());
            }
            let slot_index = (c.index_y * 16 + c.index_x) as usize;
            let Some(slot) = tile.chunks.get_mut(slot_index) else {
                continue;
            };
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
            let bounds = benilla_movement::terrain::chunk_bounds(&chunk);
            *slot = Some(chunk);
            tile.boxes[slot_index] = Some(bounds);
        }
        self.tiles[(tile_y * 64 + tile_x) as usize] = Some(Box::new(tile));
    }

    /// Lets go of tile `(tile_x, tile_y)` and of every doodad and WMO no other tile holds.
    pub fn remove_tile(&mut self, tile_x: u32, tile_y: u32) {
        self.pending.remove(&(tile_x, tile_y));
        let Some(tile) = self.tiles[(tile_y * 64 + tile_x) as usize].take() else {
            return;
        };
        self.objects.mark_stale();
        for uid in tile.doodads {
            if let Some(e) = self.doodads.get_mut(&uid) {
                e.1 -= 1;
                if e.1 == 0 {
                    self.doodads.remove(&uid);
                }
            }
        }
        for uid in tile.wmos {
            self.release_wmo(uid);
        }
    }

    /// Takes in a WMO-only map's one building from its WDT MODF entry (`0x7bf8b0`, centred on the
    /// origin).
    pub fn insert_global_wmo(&mut self, w: &WmoInstance, models: &dyn FacetModels) {
        let w = WmoInstance {
            unique_id: GLOBAL_WMO_UID,
            ..w.clone()
        };
        self.hold_wmo(&w, Vec3::default(), models);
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
        self.defs.push(Arc::new(def));
    }

    fn release_wmo(&mut self, uid: u32) {
        let Some(n) = self.def_refs.get_mut(&uid) else {
            return;
        };
        *n -= 1;
        if *n == 0 {
            self.def_refs.remove(&uid);
            self.defs.retain(|d| d.unique_id != uid);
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
        self.defs
            .iter()
            .find(|d| d.unique_id == unique_id)?
            .groups
            .iter()
            .find(|g| g.index == u32::from(group))
            .map(|g| g.bounds)
    }

    /// Records the terrain-only chunk boxes of tile `(tile_x, tile_y)` while its models settle;
    /// the chunk box `[chunk+0x4c]` is built with the chunk (`0x7c5220`) before its doodads load.
    pub fn set_pending_boxes(&mut self, tile_x: u32, tile_y: u32, chunks: &[ChunkMesh]) {
        let mut boxes = vec![None; 256];
        for c in chunks {
            let slot_index = (c.index_y * 16 + c.index_x) as usize;
            let Some(slot) = boxes.get_mut(slot_index) else {
                continue;
            };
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
            *slot = Some(benilla_movement::terrain::chunk_bounds(&chunk));
        }
        self.pending.insert((tile_x, tile_y), boxes);
    }

    /// The box of map chunk grid `(chunk_x, chunk_y)` (`chunk+0x4c`, `0x7c5220`): its grid square
    /// from the lowest height to the highest, raised to each listed doodad's top (`0x7b4fb5`);
    /// while the tile waits on its models, the chunk's terrain box; `None` when the chunk is in
    /// neither.
    pub fn chunk_box(&self, chunk_x: u32, chunk_y: u32) -> Option<benilla_movement::math::Bounds> {
        if chunk_x >= 1024 || chunk_y >= 1024 {
            return None;
        }
        let (tile_x, tile_y) = (chunk_x >> 4, chunk_y >> 4);
        let (row, col) = (chunk_y & 0xf, chunk_x & 0xf);
        let i = (row * 16 + col) as usize;
        if let Some(tile) = self
            .tiles
            .get((tile_y * 64 + tile_x) as usize)
            .and_then(|t| t.as_deref())
        {
            return tile.boxes.get(i).copied().flatten();
        }
        self.pending
            .get(&(tile_x, tile_y))?
            .get(i)
            .copied()
            .flatten()
    }

    /// The box of the map chunk under the WoW point `at`, as [`Self::chunk_box`].
    pub fn chunk_box_at(&self, at: Vec3) -> Option<benilla_movement::math::Bounds> {
        let (chunk_x, chunk_y) = benilla_formats::world_to_chunk(at.x, at.y);
        self.chunk_box(chunk_x, chunk_y)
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
        Some(cells) => ChunkLiquid::mclq(chunk, l.kind, &l.heights, cells),
        None => ChunkLiquid::mh2o(
            chunk,
            l.kind,
            l.x_offset,
            l.y_offset,
            l.width,
            l.height,
            l.exists.clone(),
            &l.heights,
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
}

/// The facet map's feed: the map it is for and what each tile still waits on.
#[derive(Resource, Default)]
pub(crate) struct FacetFeed {
    map_dir: Option<String>,
    wdt_read: bool,
    waiting: HashMap<(i32, i32), Waiting>,
    /// The game objects' models, by URL.
    object_models: HashMap<String, Handle<M2Model>>,
    /// The WMO game objects' roots and their doodads' models, by URL.
    object_wmos: Waiting,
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
    objects: &[FacetWmoObject],
    server: &AssetServer,
    m2s: &Assets<M2Model>,
    wmos: &Assets<WmoModel>,
) {
    let mut ready = Vec::with_capacity(objects.len());
    for o in objects {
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
/// models it places are read, and a new map starts afresh.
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
    objects: Option<Res<FacetObjects>>,
    wmo_objects: Option<Res<FacetWmoObjects>>,
) {
    if feed.map_dir != streamer.map_dir {
        *feed = FacetFeed {
            map_dir: streamer.map_dir.clone(),
            ..FacetFeed::default()
        };
        *map = FacetMap::default();
    }
    let wdt = streamer.wdt.as_ref().and_then(|h| wdts.get(h));
    if !feed.wdt_read {
        if let Some(w) = wdt {
            feed.wdt_read = true;
            *map = FacetMap::new(w.global_wmo().is_some(), |x, y| w.has_tile(x, y));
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
    map.pending
        .retain(|&(x, y), _| streamer.tiles.contains_key(&(x as i32, y as i32)));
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
        feed.waiting.insert(
            key,
            Waiting {
                m2,
                wmo,
                props: false,
            },
        );
    }
    // A pending tile's chunk boxes come from its ADT before its models settle (`0x7c5220`).
    for &key in feed.waiting.keys() {
        if key == GLOBAL_KEY || !(0..64).contains(&key.0) || !(0..64).contains(&key.1) {
            continue;
        }
        let (tx, ty) = (key.0 as u32, key.1 as u32);
        if map.has_tile(tx, ty) || map.pending.contains_key(&(tx, ty)) {
            continue;
        }
        let Some(adt) = streamer.tiles.get(&key).and_then(|t| adts.get(&t.handle)) else {
            continue;
        };
        map.set_pending_boxes(tx, ty, &adt.chunks);
    }
    if let Some(objects) = objects {
        for o in &objects.0 {
            let url = m2_url(&o.model);
            if !feed.object_models.contains_key(&url) {
                feed.object_models.insert(url.clone(), server.load(url));
            }
        }
        let held = &feed.object_models;
        map.set_objects(&objects.0, &|name| {
            m2s.get(held.get(&m2_url(name))?).map(|m| m.hull.clone())
        });
    }
    if let Some(objects) = wmo_objects {
        feed_wmo_objects(
            &mut map,
            &mut feed.object_wmos,
            &objects.0,
            &server,
            &m2s,
            &wmos,
        );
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
