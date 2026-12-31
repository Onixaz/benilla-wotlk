//! The map's facet query (`0x7a5f20`) over the map's own data: the world's answer to a
//! [`FacetSource`] query, transcribed. The data comes through [`MapData`].

use std::sync::Arc;

use crate::doodad::{self, box_faces, overlaps, plane_through, DOODADS, ID_DOODADS};
use crate::floor::DEF_UNDRAWN;
use crate::liquid::{self, KEPT_TYPE, LIQUID};
use crate::math::{Bounds, Facet, Plane, Vec3};
use crate::object::{self, ObjectLayer, OBJECTS};
use crate::terrain::{self, Chunk, CHUNK_SIZE, MAP_ORIGIN};
use crate::visited::Visited;
use crate::wmo::{self, PlacedWmo, Sphere};
use crate::world::FacetSource;
use crate::x87::{fistp, store, truncate};

/// The terrain kinds of a query: the map chunks' cells.
pub const TERRAIN: u32 = 0x100;
/// The query is for the unit the client moves; beside a chunk not yet loaded it meets a wall.
pub const ACTIVE_MOVER: u32 = 0x8000_0000;
/// The query is for a unit in flight: the tiles' flight bounds answer too.
pub const FLIGHT_BOUNDS: u32 = 0x200;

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
    /// The tile's MFBO (`tile+0xb0`): nine ceiling heights, then nine floor heights.
    fn flight_bounds(&self) -> Option<&[[i16; 9]; 2]> {
        None
    }
}

/// The map's data the facet query reads.
pub trait MapData {
    /// The map is one WMO with no terrain (`0xcf08f4`).
    fn wmo_only(&self) -> bool;
    /// The tile at `row`, `col` of the 64×64 grid, rows counted from +x.
    fn tile(&self, row: u32, col: u32) -> Tile<'_>;
    /// A one-WMO map whose building is not placed yet: every query fails, as one reaching a map
    /// object whose root is not read fails (`0x7a57c6` -> `0x7a59f7`).
    fn building_pending(&self) -> bool {
        false
    }
    /// The destructible buildings not built yet (`0xaeede8`), in the list's order.
    fn pending_buildings(&self) -> &[Sphere] {
        &[]
    }
    /// The placed WMOs (`0xd25440`), in the list's order.
    fn map_objects(&self) -> &[Arc<PlacedWmo>] {
        &[]
    }
    /// The object layer that answers for game objects (`0xce04b0`), if one is set.
    fn objects(&self) -> Option<&dyn ObjectLayer> {
        None
    }
    /// The LiquidType.dbc flags of type `id` (`record+0x8`, `0xad4074`), which a query of liquid
    /// kind `0x10000` alone tests for [`KEPT_TYPE`]; 0 for a type the table lacks.
    fn liquid_type_flags(&self, id: u32) -> u32 {
        let _ = id;
        0
    }
}

/// The query's scale from map units to cells, `0.24` (`0xa3fdac`).
pub(crate) const CELLS_PER_UNIT: f32 = f32::from_bits(0x3e75_c28f);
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
    // `0x7a57c6` -> `0x7a59f7`: the map's one building, its root not read, fails the query.
    if map.wmo_only() && map.building_pending() {
        return false;
    }
    // `0x7a5f35`: a fresh stamp, so each doodad and object answers once however many lists hold it.
    let mut visited = Visited::default();
    if !wmo::map_object_facets(
        map.pending_buildings(),
        map.map_objects(),
        map.objects(),
        body,
        query,
        flags,
        &|id| map.liquid_type_flags(id),
        &mut visited,
        facets,
        ids,
    ) {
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
    // `0x7a60c0`: the flight bounds of each tile the query reaches.
    if flags & FLIGHT_BOUNDS != 0 {
        for row in (row0 >> 7)..=(row1 >> 7) {
            for col in (col0 >> 7)..=(col1 >> 7) {
                if !flight_facets(map, row, col, query, facets, ids) {
                    ok = false;
                }
            }
        }
    }
    ok
}

/// The camera's box query (`0x7a5dd0`): every triangle of the kinds `flags` names that reaches into
/// `query`, the box about the camera's. Unlike [`query_facets`] it asks the terrain, the liquids,
/// the map's own doodads and the buildings' faces alone: no doodad or game object inside a building,
/// no game object on a chunk and no fence (`0x7a5330`, `0x7a4ee0`). What is not loaded adds nothing.
pub fn camera_facets(map: &dyn MapData, query: &Bounds, flags: u32, facets: &mut Vec<Facet>) {
    open_facets_in(map, query, flags, wmo::DEF_NOT_SOLID, facets);
}

/// The kinds a decal lands on (`0x200122`, less the two bits its query reads nothing by): the
/// terrain and the faces a building draws.
const DECAL: u32 = TERRAIN | 0x20;
/// The kind the blob shadow adds (`0x220122`): every liquid.
const DECAL_LIQUID: u32 = 0x2_0000;

/// A decal's box query (`0x7a6af0`): every triangle it may land on that reaches into `query`, the
/// ground's or with `liquid` the liquids'. A building hidden takes none (`0x7a6a11`); one that is
/// not solid does.
pub fn decal_facets(map: &dyn MapData, query: &Bounds, liquid: bool, facets: &mut Vec<Facet>) {
    let flags = if liquid { DECAL_LIQUID } else { DECAL };
    open_facets_in(map, query, flags, DEF_UNDRAWN, facets);
}

/// The two queries above, past the buildings whose def has the flag `skipped`.
fn open_facets_in(
    map: &dyn MapData,
    query: &Bounds,
    flags: u32,
    skipped: u32,
    facets: &mut Vec<Facet>,
) {
    facets.clear();
    if !map.wmo_only() {
        let from = |v: f32| f64::from(store(f64::from(MAP_ORIGIN) - f64::from(v)));
        let cell = |v: f64| fistp(f64::from(store(v * f64::from(CELLS_PER_UNIT))) - 0.5);
        let cells = [
            cell(from(query.max.x)),
            cell(from(query.max.y)),
            cell(from(query.min.x)),
            cell(from(query.min.y)),
        ];
        let mut visited = Visited::default();
        let mut ids = Vec::new();
        for row in (cells[0] >> 3)..=(cells[2] >> 3) {
            for col in (cells[1] >> 3)..=(cells[3] >> 3) {
                let tile = map.tile(((row >> 4) & 0x3f) as u32, ((col >> 4) & 0x3f) as u32);
                let Tile::Loaded(tile) = tile else { continue };
                let Some(chunk) = tile.chunk((row & 0xf) as u32, (col & 0xf) as u32) else {
                    continue;
                };
                open_facets(map, chunk, [row, col], cells, query, flags, facets);
                doodad::chunk_doodads(
                    &chunk.doodads,
                    query,
                    flags & DOODADS,
                    &mut visited,
                    facets,
                    &mut ids,
                );
            }
        }
    }
    let types = |id| map.liquid_type_flags(id);
    wmo::open_facets(map.map_objects(), query, flags, skipped, &types, facets);
}

/// One chunk's cells in `cells` (`[row0, col0, row1, col1]` in map cells) when [`TERRAIN`] is asked,
/// and its liquids for a liquid kind (`0x7a5c7d`).
fn open_facets(
    map: &dyn MapData,
    chunk: &Chunk,
    [row, col]: [i32; 2],
    cells: [i32; 4],
    query: &Bounds,
    flags: u32,
    facets: &mut Vec<Facet>,
) {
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
    // `0x7a5c7d`: the chunk's liquids, those of a type with flag `0x4` alone for kind `0x10000`.
    if flags & LIQUID != 0 {
        let kept_only = liquid::kept_only(flags);
        for l in &chunk.liquids {
            if !kept_only || map.liquid_type_flags(l.kind) & KEPT_TYPE != 0 {
                liquid::chunk_liquid_facets(chunk, l, &local, clamp, facets);
            }
        }
    }
}

/// One chunk's facets (`0x7a5a60`): the fence of an impassable chunk, its cells in `cells`
/// (`[row0, col0, row1, col1]` in map cells) when [`TERRAIN`] is asked, with id 0, then its
/// doodads and game objects not in `visited` yet. Beside a tile not loaded yet the unit the client
/// moves meets a wall of the chunk's square; any other query fails there.
#[allow(clippy::too_many_arguments)]
fn chunk_facets(
    map: &dyn MapData,
    col: i32,
    row: i32,
    cells: [i32; 4],
    body: &Bounds,
    query: &Bounds,
    flags: u32,
    visited: &mut Visited,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) -> bool {
    let tile = map.tile(((row >> 4) & 0x3f) as u32, ((col >> 4) & 0x3f) as u32);
    let chunk = match tile {
        Tile::Absent => return true,
        Tile::Pending => return pending_wall(col, row, body, query, flags, facets, ids),
        Tile::Loaded(t) => match t.chunk((row & 0xf) as u32, (col & 0xf) as u32) {
            Some(c) => c,
            None => return false,
        },
    };
    if chunk.impassable {
        fence(chunk, query, facets);
    }
    open_facets(map, chunk, [row, col], cells, query, flags, facets);
    // `0x7a5d14`: the facets added so far have id 0.
    ids.resize(facets.len(), 0);
    if flags & (DOODADS | ID_DOODADS) != 0 {
        doodad::chunk_doodads(&chunk.doodads, query, flags, visited, facets, ids);
    }
    if flags & OBJECTS != 0 {
        object::entity_facets(
            &chunk.objects,
            map.objects(),
            query,
            flags,
            visited,
            facets,
            ids,
        );
    }
    true
}

/// A chunk's side, negated: `-33.333332` (`0xa3fdb0`).
const CHUNK_STEP: f32 = f32::from_bits(0xc205_5555);
/// How far the pending tile's wall reaches above and below the query, `1000` (`0x9ea080`).
const WALL_REACH: f32 = 1000.0;
/// How high an impassable chunk's fence stands, `32000` (`0xa3e9d8`).
const FENCE_HEIGHT: f32 = 32000.0;

/// The wall a pending tile's chunk puts up for the unit the client moves (`0x7a5ab0`): its square,
/// a thousand yards above and below the query, unless the body already stands inside it.
fn pending_wall(
    col: i32,
    row: i32,
    body: &Bounds,
    query: &Bounds,
    flags: u32,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) -> bool {
    if flags & ACTIVE_MOVER == 0 {
        return false;
    }
    let (k, o) = (f64::from(CHUNK_STEP), f64::from(MAP_ORIGIN));
    let reach = f64::from(WALL_REACH);
    let wall = Bounds::new(
        Vec3::new(
            store(f64::from(row + 1) * k + o),
            store(f64::from(col + 1) * k + o),
            store(f64::from(query.min.z) - reach),
        ),
        Vec3::new(
            store(f64::from(row) * k + o),
            store(f64::from(col) * k + o),
            store(reach + f64::from(query.max.z)),
        ),
    );
    if overlaps(&wall, body) {
        return false;
    }
    box_faces(&wall, facets, ids);
    true
}

/// An impassable chunk's fence (`0x7a43d0`): a wall up each side of its box the query reaches
/// past, two facets a side (`0x7a4270`).
fn fence(c: &Chunk, query: &Bounds, facets: &mut Vec<Facet>) {
    let b = terrain::chunk_bounds(c);
    let (lo, hi) = (b.min, b.max);
    let span = |a: f32, z: f32| store(f64::from(a) - f64::from(z));
    if lo.y > query.min.y {
        let e = Vec3::new(span(hi.x, lo.x), 0.0, 0.0);
        fence_side(
            Vec3::new(lo.x, lo.y, lo.z),
            e,
            Vec3::new(0.0, -1.0, 0.0),
            facets,
        );
    }
    if hi.y < query.max.y {
        let e = Vec3::new(span(lo.x, hi.x), 0.0, 0.0);
        fence_side(
            Vec3::new(hi.x, hi.y, lo.z),
            e,
            Vec3::new(0.0, 1.0, 0.0),
            facets,
        );
    }
    if lo.x > query.min.x {
        let e = Vec3::new(0.0, span(lo.y, hi.y), 0.0);
        fence_side(
            Vec3::new(lo.x, hi.y, lo.z),
            e,
            Vec3::new(-1.0, 0.0, 0.0),
            facets,
        );
    }
    if hi.x < query.max.x {
        let e = Vec3::new(0.0, span(hi.y, lo.y), 0.0);
        fence_side(
            Vec3::new(hi.x, lo.y, lo.z),
            e,
            Vec3::new(1.0, 0.0, 0.0),
            facets,
        );
    }
}

/// One side of the fence (`0x7a4270`): from `o` along `e`, [`FENCE_HEIGHT`] high, facing `n`.
fn fence_side(o: Vec3, e: Vec3, n: Vec3, facets: &mut Vec<Facet>) {
    let f = f64::from;
    let d = store(-((f(n.z) * f(o.z) + f(o.x) * f(n.x)) + f(n.y) * f(o.y)));
    let plane = Plane::new(n, d);
    let h = f(FENCE_HEIGHT);
    let along = (f(o.x) + f(e.x), f(o.y) + f(e.y), f(o.z) + f(e.z));
    let end = Vec3::new(store(along.0), store(along.1), store(along.2));
    let end_top = Vec3::new(store(along.0), store(along.1), store(along.2 + h));
    let top = Vec3::new(o.x, o.y, store(f(o.z) + h));
    facets.push(Facet {
        plane,
        v: [o, end, end_top],
    });
    facets.push(Facet {
        plane,
        v: [o, end_top, top],
    });
}

/// The flight-bounds grid's corner offsets from the tile's corner (`0xadfdf0`), x then y.
const FLIGHT_GRID: [[f32; 2]; 9] = {
    const A: f32 = f32::from_bits(0xc385_5555);
    const B: f32 = f32::from_bits(0xc405_5555);
    [
        [0.0, 0.0],
        [0.0, A],
        [0.0, B],
        [A, 0.0],
        [A, A],
        [A, B],
        [B, 0.0],
        [B, A],
        [B, B],
    ]
};
/// The flight bounds' eight triangles round the grid's centre (`0xadfd90`).
const FLIGHT_TRIANGLES: [[usize; 3]; 8] = [
    [3, 0, 4],
    [0, 1, 4],
    [1, 2, 4],
    [2, 5, 4],
    [5, 8, 4],
    [8, 7, 4],
    [7, 6, 4],
    [6, 3, 4],
];

/// One tile's flight bounds (`0x7a4590`): the ceiling's triangles not wholly above the query's
/// top and the floor's not wholly below its bottom, with id 0. Fails for a tile not loaded.
fn flight_facets(
    map: &dyn MapData,
    row: i32,
    col: i32,
    query: &Bounds,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) -> bool {
    let Tile::Loaded(t) = map.tile(row as u32, col as u32) else {
        return false;
    };
    let Some(&[ceiling, floor]) = t.flight_bounds() else {
        return true;
    };
    let start = facets.len();
    let size = f64::from(CHUNK_SIZE);
    let corner_x = store(f64::from(MAP_ORIGIN) + -(f64::from(row << 4) * size));
    let corner_y = store(f64::from(col << 4) * f64::from(CHUNK_STEP) + f64::from(MAP_ORIGIN));
    let vertex = |i: usize, h: i16| {
        let [x, y] = FLIGHT_GRID[i];
        Vec3::new(
            store(f64::from(x) + f64::from(corner_x)),
            store(f64::from(y) + f64::from(corner_y)),
            f32::from(h),
        )
    };
    let top = truncate(f64::from(query.max.z) + 1.0) as i16;
    let above = ceiling.map(|h| top < h);
    for [a, b, c] in FLIGHT_TRIANGLES {
        if above[a] && above[b] && above[c] {
            continue;
        }
        let v = [
            vertex(a, ceiling[a]),
            vertex(b, ceiling[b]),
            vertex(c, ceiling[c]),
        ];
        facets.push(Facet {
            plane: plane_through(v[0], v[1], v[2]),
            v,
        });
    }
    let bottom = truncate(f64::from(query.min.z) - 1.0) as i16;
    let below = floor.map(|h| bottom > h);
    for [a, b, c] in FLIGHT_TRIANGLES {
        if below[a] && below[b] && below[c] {
            continue;
        }
        let v = [
            vertex(a, floor[a]),
            vertex(c, floor[c]),
            vertex(b, floor[b]),
        ];
        facets.push(Facet {
            plane: plane_through(v[0], v[1], v[2]),
            v,
        });
    }
    ids.resize(start, 0);
    ids.resize(facets.len(), 0);
    true
}

/// Half tiles to the yard (`0xa3fddc`).
const HALF_TILES_PER_UNIT: f32 = 0.00375;

/// The ceiling of the flight bounds over `x`, `y` (`0x7ad700`): the plane of the triangle there; none off a loaded tile.
pub fn flight_ceiling(map: &dyn MapData, x: f32, y: f32) -> Option<f32> {
    if map.wmo_only() {
        return None;
    }
    let half = |v: f32| {
        let v = -(f64::from(v) - f64::from(MAP_ORIGIN));
        fistp(f64::from(store(v * f64::from(HALF_TILES_PER_UNIT))) - 0.5)
    };
    let (row, col) = (half(x), half(y));
    if !(0..128).contains(&row) || !(0..128).contains(&col) {
        return None;
    }
    let Tile::Loaded(tile) = map.tile(row as u32 >> 1, col as u32 >> 1) else {
        return None;
    };
    let [ceiling, _] = tile.flight_bounds()?;
    let size = f64::from(CHUNK_SIZE) * 16.0;
    let within = |v: f32, half: i32| {
        store(f64::from(v) - (f64::from(MAP_ORIGIN) - f64::from(half >> 1) * size))
    };
    let (x, y) = (within(x, row), within(y, col));
    let across = store(f64::from(FLIGHT_GRID[8][0]) - f64::from(x));
    let triangle = match (col & 1, row & 1) {
        (0, 0) => usize::from(y < x),
        (1, 0) => 2 + usize::from(y < across),
        (1, _) => 5 - usize::from(y < x),
        _ => 7 - usize::from(y < across),
    };
    let [a, b, c] = FLIGHT_TRIANGLES[triangle].map(|i| {
        let [x, y] = FLIGHT_GRID[i];
        Vec3::new(x, y, f32::from(ceiling[i]))
    });
    let Plane { n, d } = plane_through(a, b, c);
    let (nx, ny) = (f64::from(n.x) * f64::from(x), f64::from(n.y) * f64::from(y));
    Some(store(-(nx + ny + f64::from(d)) / f64::from(n.z)))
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Bounded(bool, [[i16; 9]; 2]);

    impl TileData for Bounded {
        fn chunk(&self, _: u32, _: u32) -> Option<&Chunk> {
            None
        }
        fn flight_bounds(&self) -> Option<&[[i16; 9]; 2]> {
            Some(&self.1)
        }
    }

    impl MapData for Bounded {
        fn wmo_only(&self) -> bool {
            self.0
        }
        fn tile(&self, row: u32, col: u32) -> Tile<'_> {
            match (row, col) {
                (32, 31) => Tile::Loaded(self),
                (32, 30) => Tile::Pending,
                _ => Tile::Absent,
            }
        }
    }

    /// One flat chunk, dished in the middle, alone on the map.
    struct Fenced(Chunk);

    impl TileData for Fenced {
        fn chunk(&self, row: u32, col: u32) -> Option<&Chunk> {
            (row == 1 && col == 1).then_some(&self.0)
        }
    }

    impl MapData for Fenced {
        fn wmo_only(&self) -> bool {
            false
        }
        fn tile(&self, row: u32, col: u32) -> Tile<'_> {
            match (row, col) {
                (32, 32) => Tile::Loaded(self),
                _ => Tile::Absent,
            }
        }
    }

    /// An impassable chunk's fence (`0x7a43d0`) stands on each side the query reaches past, faces
    /// out of the chunk, and rises from the chunk's lowest height, never below it.
    #[test]
    fn an_impassable_chunk_is_fenced_outwards_from_its_floor_up() {
        let mut heights = [0.0; 145];
        heights[4 * 17 + 4] = -12.0;
        let mut map = Fenced(Chunk {
            row: 513,
            col: 513,
            z: 0.0,
            heights,
            holes: 0,
            impassable: true,
            doodads: Vec::new(),
            objects: Vec::new(),
            liquids: Vec::new(),
        });
        let b = terrain::chunk_bounds(&map.0);
        let centre = [(b.min.x + b.max.x) * 0.5, (b.min.y + b.max.y) * 0.5];
        // Inside the chunk's neighbourhood alone, past all four sides.
        let query = Bounds::new(
            Vec3::new(b.min.x - 1.0, b.min.y - 1.0, 1.0),
            Vec3::new(b.max.x + 1.0, b.max.y + 1.0, 3.0),
        );
        let (mut facets, mut ids) = (Vec::new(), Vec::new());
        query_facets(&map, &query, &query, 0, &mut facets, &mut ids);
        assert_eq!(facets.len(), 8, "four sides, two triangles each");
        for f in &facets {
            let n = f.plane.n;
            assert_eq!(n.z, 0.0);
            let mid = [
                f.v.iter().map(|v| v.x).sum::<f32>() / 3.0,
                f.v.iter().map(|v| v.y).sum::<f32>() / 3.0,
            ];
            assert!(n.x * (mid[0] - centre[0]) + n.y * (mid[1] - centre[1]) > 0.0);
            assert!(f
                .v
                .iter()
                .all(|v| v.z == -12.0 || v.z == -12.0 + FENCE_HEIGHT));
        }
        map.0.impassable = false;
        query_facets(&map, &query, &query, 0, &mut facets, &mut ids);
        assert!(facets.is_empty());
    }

    /// The ceiling is its triangle's plane (`0x7ad700`): each grid height at its corner, the mean along an edge.
    #[test]
    fn the_flight_ceiling_is_the_plane_of_the_triangle_there() {
        let ceiling = [100, 200, 300, 400, 900, 500, 600, 700, 800];
        let map = Bounded(false, [ceiling, [0; 9]]);
        // Tile row 32 starts at x 0 and column 31 at y one tile.
        let corner = [0.0, 32.0 * CHUNK_SIZE - 16.0 * CHUNK_SIZE];
        for [a, b, c] in FLIGHT_TRIANGLES {
            let (a_at, b_at, c_at) = (FLIGHT_GRID[a], FLIGHT_GRID[b], FLIGHT_GRID[c]);
            // A point inside: a quarter of the first corner, a quarter of the second, half the centre.
            let [x, y] = [0, 1].map(|i| corner[i] + a_at[i] / 4.0 + b_at[i] / 4.0 + c_at[i] / 2.0);
            let [ha, hb, hc] = [a, b, c].map(|i| f32::from(ceiling[i]));
            let want = ha / 4.0 + hb / 4.0 + hc / 2.0;
            let got = flight_ceiling(&map, x, y).expect("bounds");
            assert!((got - want).abs() < 0.1, "{a} {b} {c}: {got}, not {want}");
        }
        let at = |map: &Bounded, y| flight_ceiling(map, -100.0, y);
        assert!(at(&map, 100.0).is_some());
        assert_eq!(at(&map, 700.0), None, "a tile still loading");
        assert_eq!(at(&map, -100.0), None, "no tile");
        assert_eq!(flight_ceiling(&map, 20_000.0, 0.0), None, "off the map");
        let building = Bounded(true, [ceiling, [0; 9]]);
        assert_eq!(at(&building, 100.0), None, "a one-building map");
    }
}
