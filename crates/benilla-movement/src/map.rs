//! The map's facet query (`0x7a5f20`) over the map's own data: the world's answer to a
//! [`FacetSource`] query, transcribed. The data comes through [`MapData`].

use crate::doodad::{self, DOODADS, ID_DOODADS};
use crate::math::{Bounds, Facet, Vec3};
use crate::terrain::{self, Chunk, MAP_ORIGIN};
use crate::world::FacetSource;
use crate::x87::{fistp, store};

/// The terrain kinds of a query: the map chunks' cells.
pub const TERRAIN: u32 = 0x100;
/// The query is for the unit the client moves; beside a chunk not yet loaded it meets a wall.
pub const ACTIVE_MOVER: u32 = 0x8000_0000;

/// One slot of the map's tile table (`0xce48d0`, with its flags at `0xce88d0`).
pub enum Tile<'a> {
    /// The map has no tile here (`0xce88d0` bit 0 clear).
    Absent,
    /// The tile exists but is not loaded, or is still loading (`tile+0x70`).
    Pending,
    /// The tile is loaded.
    Loaded(&'a dyn TileData),
}

/// A loaded tile's chunks (`tile+0xbc`).
pub trait TileData {
    /// The chunk at `row`, `col` within the tile (`0..16` each), if it is loaded.
    fn chunk(&self, row: u32, col: u32) -> Option<&Chunk>;
}

/// The map's data the facet query reads.
pub trait MapData {
    /// The map is one WMO with no terrain (`0xcf08f4`).
    fn wmo_only(&self) -> bool;
    /// The tile at `row`, `col` of the 64×64 grid, rows counted from +x.
    fn tile(&self, row: u32, col: u32) -> Tile<'_>;
}

/// The query's scale from map units to cells, `0.24` (`0xa3fdac`).
const CELLS_PER_UNIT: f32 = f32::from_bits(0x3e75_c28f);
/// The map's full width, `34133.332` (`0x9e2ac8`).
const MAP_WIDTH: f32 = f32::from_bits(0x4705_5555);

/// The map's facet query (`0x7a5f20`): fills `facets` and `ids` with every triangle of the kinds
/// `flags` names that reaches into `query`. `body` is the querying body's own box. Fails for a
/// query box off the map or reaching a chunk that is not there yet.
pub fn query_facets(
    map: &dyn MapData,
    body: &Bounds,
    query: &Bounds,
    flags: u32,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) -> bool {
    facets.clear();
    if !map_object_facets(map, body, query, flags, facets, ids) {
        return false;
    }
    if map.wmo_only() {
        return true;
    }
    let origin = f64::from(MAP_ORIGIN);
    let a = -(f64::from(query.max.x) - origin);
    let b = -(f64::from(query.max.y) - origin);
    let c = -(f64::from(query.min.x) - origin);
    let d = -(f64::from(query.min.y) - origin);
    // `0x7a5fa3`: the near edges must not lie past the origin; NaN passes.
    if 0.0 > b || a < 0.0 {
        return false;
    }
    // `0x7a5fc3`: the far edges must lie strictly inside the map; NaN passes.
    let width = f64::from(MAP_WIDTH);
    if width <= d || width <= c {
        return false;
    }
    let scale = f64::from(CELLS_PER_UNIT);
    let cell = |v: f64| fistp(f64::from(store(v * scale)) - 0.5);
    // `d` stays on the stack; the other three are reloaded from their stores.
    let col1 = cell(d);
    let row1 = cell(f64::from(store(c)));
    let col0 = cell(f64::from(store(b)));
    let row0 = cell(f64::from(store(a)));
    let cells = [row0, col0, row1, col1];
    // `0x7a5f35`: a fresh stamp, so each doodad answers once however many chunks list it.
    let mut visited = Vec::new();
    let mut ok = true;
    for row in (row0 >> 3)..=(row1 >> 3) {
        for col in (col0 >> 3)..=(col1 >> 3) {
            if !chunk_facets(
                map,
                col,
                row,
                cells,
                body,
                query,
                flags,
                &mut visited,
                facets,
                ids,
            ) {
                ok = false;
            }
        }
    }
    ok
}

/// The WMO and doodad facets in the query (`0x7a55e0`). Not transcribed yet: none.
fn map_object_facets(
    _map: &dyn MapData,
    _body: &Bounds,
    _query: &Bounds,
    _flags: u32,
    _facets: &mut Vec<Facet>,
    _ids: &mut Vec<u64>,
) -> bool {
    true
}

/// One chunk's facets (`0x7a5a60`): its cells in `cells` (`[row0, col0, row1, col1]` in map
/// cells) when [`TERRAIN`] is asked, with id 0, then its doodads not in `visited` yet.
fn chunk_facets(
    map: &dyn MapData,
    col: i32,
    row: i32,
    cells: [i32; 4],
    _body: &Bounds,
    query: &Bounds,
    flags: u32,
    visited: &mut Vec<u32>,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) -> bool {
    let tile = map.tile(((row >> 4) & 0x3f) as u32, ((col >> 4) & 0x3f) as u32);
    let chunk = match tile {
        Tile::Absent => return true,
        // `0x7a5ab0`: the pending tile's wall for the unit the client moves is not transcribed
        // yet; every query beside a pending tile fails.
        Tile::Pending => return false,
        Tile::Loaded(t) => match t.chunk((row & 0xf) as u32, (col & 0xf) as u32) {
            Some(c) => c,
            None => return false,
        },
    };
    let clamp = [
        (cells[0] - row * 8).max(0),
        (cells[1] - col * 8).max(0),
        (cells[2] - row * 8).min(7),
        (cells[3] - col * 8).min(7),
    ];
    let o = terrain::chunk_origin(chunk);
    let local = Bounds::new(
        Vec3::new(query.min.x - o.x, query.min.y - o.y, query.min.z - o.z),
        Vec3::new(query.max.x - o.x, query.max.y - o.y, query.max.z - o.z),
    );
    if flags & TERRAIN != 0 {
        terrain::intersect(chunk, clamp, &local, facets);
    }
    // `0x7a5d14`: the facets added so far have id 0.
    ids.resize(facets.len(), 0);
    if flags & (DOODADS | ID_DOODADS) != 0 {
        doodad::chunk_doodads(&chunk.doodads, query, flags, visited, facets, ids);
    }
    // `0x7a5da2`: the game objects the chunk holds (`0x7a5240`, kinds `0xf00000`, answered
    // through the object layer's callback at `0xce04b0`) are not transcribed yet: none.
    true
}

/// A [`FacetSource`] over a map's data.
pub struct Map<'a>(pub &'a dyn MapData);

impl FacetSource for Map<'_> {
    fn query_facets(
        &mut self,
        body: &Bounds,
        query: &Bounds,
        flags: u32,
        facets: &mut Vec<Facet>,
        ids: &mut Vec<u64>,
    ) -> bool {
        query_facets(self.0, body, query, flags, facets, ids)
    }
}
