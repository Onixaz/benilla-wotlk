//! The liquids' share of the map's facet query: a map chunk's liquids as `0x7c5690` builds them
//! from MCLQ and MH2O and their tiles in the query box (`0x7a3cf0`), and a WMO group's MLIQ as the
//! group's read keeps it (`0x7d7c30`) with its tiles in the query box (`0x7af000`, `0x7ca110`).
//! Both batch their triangles and turn them into facets as the WMO faces are (`0x782740`).

use crate::math::{Bounds, Facet, Matrix, Vec3};
use crate::matrix::IDENTITY;
use crate::terrain::{chunk_origin, Chunk, CHUNK_SIZE, MAP_ORIGIN, OUTCODE_SLACK};
use crate::wmo::{triangle_facet, Model, PlacedWmo, Table};
use crate::x87::{store, truncate};

/// The liquid kinds of a query: `0x10000` the liquids of a LiquidType with flag
/// [`KEPT_TYPE`] alone, `0x20000` every liquid.
pub const LIQUID: u32 = 0x3_0000;
/// The kind that alone limits the query to LiquidType flag [`KEPT_TYPE`] (`0x7a5c89`).
const KEPT_ONLY: u32 = 0x1_0000;
/// The kind that lifts that limit.
const ALL_TYPES: u32 = 0x2_0000;
/// The LiquidType.dbc flag (`record+0x8`) a query of kind `0x10000` alone keeps (`0x7a5ce5`).
pub const KEPT_TYPE: u32 = 0x4;
/// A tile byte's nibble for a tile without liquid.
const DRY: u8 = 0xf;
/// MCLQ's grid: eight tiles a side.
const MCLQ_TILES: i32 = 8;
/// A chunk liquid's tile step, `0.125` of the chunk (`0x9e8cb8`).
const EIGHTH: f32 = 0.125;
/// A WMO liquid tile's side, `4.1666665` (`0xa403a0`).
pub(crate) const WMO_TILE: f32 = f32::from_bits(0x4085_5555);
/// Model units to WMO liquid tiles, `0.24` (`0xaeee54`).
const TILES_PER_UNIT: f32 = f32::from_bits(0x3e75_c290);
/// The most outcodes one WMO group query builds (`0x7c9666`).
const MAX_CODES: u32 = 0x2000;
/// A MOGP flag (`group+0x30`) the group's liquid answers with: the group's own liquid id `1` is
/// ocean rather than water (`0x7d7331`).
const GROUP_OCEAN: u32 = 0x8_0000;
/// The MOGP flags whose group's liquid answers no query (`0x7af0a3`).
const GROUP_SKIPPED: u32 = 0x40_0080;
/// The MOHD flag (`mapObj+0x120` header `+0x3c`) under which a group's liquid id is a LiquidType
/// id (`0x7d8396`).
const ROOT_TYPE_IDS: u32 = 0x4;
/// A MOGP flag: the group carries MLIQ (`0x7d7d19`).
const GROUP_HAS_LIQUID: u32 = 0x1000;

/// Whether a query of `flags` keeps only liquids whose type has flag [`KEPT_TYPE`].
pub(crate) fn kept_only(flags: u32) -> bool {
    flags & KEPT_ONLY != 0 && flags & ALL_TYPES == 0
}

/// One of a map chunk's liquids (a node of `chunk+0x108`), the fields of it the query reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChunkLiquid {
    /// The LiquidType id (`+0x4`).
    pub kind: u32,
    /// The first tile row and column (`+0x34`, `+0x38`).
    pub begin: [i32; 2],
    /// The last vertex row and column, one past the last tile's (`+0x3c`, `+0x40`).
    pub end: [i32; 2],
    /// An MCLQ block's tile bytes, eight a row (`+0x54`); `None` for an MH2O instance.
    pub cells: Option<[u8; 64]>,
    /// An MH2O instance's exists bits, a row of `end[1] − begin[1]` after another (`+0x48`).
    pub exists: Vec<bool>,
    /// The vertices in the chunk's frame (`+0x78`), a row of `end[1] − begin[1] + 1` after
    /// another, as `0x7cdf80` lays them out.
    pub vertices: Vec<Vec3>,
    /// The layer's stored lowest and highest height (`+0x28`, `+0x2c`): its cull box z range
    /// (`0x7cde80`) and the range the camera height is clamped to when the layer is bucketed
    /// (`0x7c5bec`).
    pub min_height: f32,
    pub max_height: f32,
}

/// The LiquidType of an MCLQ block in slot `slot` (`0..4`, the MCNK header's liquid bit less 2)
/// on map `map` (`0x7c5744`): the slot plus one, but 15 for slot 2 on map 530.
pub fn mclq_kind(slot: u32, map: u32) -> u32 {
    if map == 530 && slot == 2 {
        15
    } else {
        slot + 1
    }
}

impl ChunkLiquid {
    /// An MCLQ block of `chunk` (`0x7c5690`): the whole 8×8 grid, the block's tile bytes, the
    /// block header's stored min/max height (`0x7c5857`-`0x7c585f`), and the 81 heights as its
    /// vertex data reads them (`0x8a3200`): each vertex's stored height where the type's
    /// LiquidMaterial vertex format is 0 or 1, else 0.
    pub fn mclq(
        chunk: &Chunk,
        kind: u32,
        heights: &[f32],
        cells: [u8; 64],
        min_height: f32,
        max_height: f32,
    ) -> Self {
        let (begin, end) = ([0, 0], [MCLQ_TILES, MCLQ_TILES]);
        Self {
            kind,
            begin,
            end,
            cells: Some(cells),
            exists: Vec::new(),
            vertices: vertex_grid(chunk, begin, end, heights),
            min_height,
            max_height,
        }
    }

    /// An MH2O instance of `chunk` (`0x7c5690`): `height` rows of `width` tiles from row
    /// `y_offset` and column `x_offset`, the instance's stored min/max height
    /// (`0x7c5a0f`-`0x7c5a18`), its exists bits (all set where it stores none, `0x8a3110`), and
    /// its `(width + 1)·(height + 1)` heights as its vertex data reads them (`0x8a3130`): the
    /// stored heights under vertex format 0 or 1, else 0.
    #[allow(clippy::too_many_arguments)]
    pub fn mh2o(
        chunk: &Chunk,
        kind: u32,
        x_offset: u8,
        y_offset: u8,
        width: u8,
        height: u8,
        exists: Vec<bool>,
        heights: &[f32],
        min_height: f32,
        max_height: f32,
    ) -> Self {
        let begin = [i32::from(y_offset), i32::from(x_offset)];
        let end = [begin[0] + i32::from(height), begin[1] + i32::from(width)];
        Self {
            kind,
            begin,
            end,
            cells: None,
            min_height,
            max_height,
            exists,
            vertices: vertex_grid(chunk, begin, end, heights),
        }
    }

    /// Whether the tile at column `x`, row `y` holds liquid (`0x7ce1f0`): an MCLQ tile whose
    /// nibble is not dry and shares the liquid's class (`0x7ce180`), an MH2O tile inside the
    /// instance with its bit set.
    pub(crate) fn has_tile(&self, x: i32, y: i32) -> bool {
        if let Some(cells) = &self.cells {
            let Some(&t) = usize::try_from(x + 8 * y).ok().and_then(|i| cells.get(i)) else {
                return false;
            };
            let kind = u32::from(t & 0xf);
            return kind != u32::from(DRY) && (kind ^ self.kind.wrapping_sub(1)) & 3 == 0;
        }
        // `0x7ce22c`: unsigned compares.
        let (x, y) = (x as u32, y as u32);
        let [b0, b1] = self.begin.map(|v| v as u32);
        let [e0, e1] = self.end.map(|v| v as u32);
        if x < b1 || y < b0 || x >= e1 || y >= e0 {
            return false;
        }
        let bit = (y - b0)
            .wrapping_mul(e1.wrapping_sub(b1))
            .wrapping_sub(b1)
            .wrapping_add(x);
        self.exists.get(bit as usize).copied().unwrap_or(false)
    }
}

/// A chunk liquid's vertices in the chunk's frame (`0x7cdf80`): each tile row and column times an
/// eighth of the chunk's side as the map spans it, each height less the chunk's base.
fn vertex_grid(chunk: &Chunk, begin: [i32; 2], end: [i32; 2], heights: &[f32]) -> Vec<Vec3> {
    let (s, o) = (f64::from(CHUNK_SIZE), f64::from(MAP_ORIGIN));
    let side = |k: i32| (-(f64::from(k) * s) + o) - (-(f64::from(k + 1) * s) + o);
    let k = f64::from(EIGHTH);
    let step_x = f64::from(store(-side(chunk.row) * k));
    let step_y = f64::from(store(-side(chunk.col) * k));
    let (rows, cols) = (end[0] - begin[0] + 1, end[1] - begin[1] + 1);
    let mut out = Vec::new();
    for r in 0..rows {
        let x = store(f64::from(begin[0] + r) * step_x);
        for c in 0..cols.max(0) {
            let h = heights.get(out.len()).copied().unwrap_or(0.0);
            out.push(Vec3::new(
                x,
                store(f64::from(begin[1] + c) * step_y),
                store(f64::from(h) - f64::from(chunk.z)),
            ));
        }
    }
    out
}

/// A vertex's outcode against the box's floor and ceiling alone (`0x7ce960`, `0x7c7790`): bit
/// `0x4` below, `0x20` above, each the sign of the distance plus the slack, stored.
fn z_code(b: &Bounds, v: Vec3) -> u8 {
    let e = f64::from(OUTCODE_SLACK);
    let below = store(f64::from(v.z) - f64::from(b.min.z) + e).to_bits();
    let above = store(f64::from(b.max.z) - f64::from(v.z) + e).to_bits();
    ((below >> 29) & 0x4 | (above >> 26) & 0x20) as u8
}

/// A chunk liquid's facets in `local`, the query box in the chunk's frame, over the chunk's cells
/// `rect` (`[row0, col0, row1, col1]`), with no id (`0x7a3cf0`): its vertices in the rectangle
/// outcoded (`0x7ce960`), then two triangles a wet tile not wholly above or below the box
/// (`0x7ce5d0`), through the chunk's corner.
pub fn chunk_liquid_facets(
    chunk: &Chunk,
    l: &ChunkLiquid,
    local: &Bounds,
    rect: [i32; 4],
    facets: &mut Vec<Facet>,
) {
    // `0x683a20`: the rectangle one vertex wider, cut to the liquid's.
    let c = [
        rect[0].max(l.begin[0]),
        rect[1].max(l.begin[1]),
        (rect[2] + 1).min(l.end[0]),
        (rect[3] + 1).min(l.end[1]),
    ];
    let (sx, sy) = (c[3] - c[1], c[2] - c[0]);
    let stride = l.end[1] - l.begin[1] + 1;
    let first = (c[0] - l.begin[0]) * stride - l.begin[1] + c[1];
    let mut codes = Vec::new();
    for y in 0..sy + 1 {
        for x in 0..sx + 1 {
            let v = usize::try_from(first + y * stride + x)
                .ok()
                .and_then(|i| l.vertices.get(i));
            codes.push(v.map_or(0, |&v| z_code(local, v)));
        }
    }
    let code_tris = [[0, sx + 1, sx + 2], [0, sx + 2, 1]];
    let vertex_tris = [[0, stride, stride + 1], [0, stride + 1, 1]];
    let mut faces: Vec<[u16; 3]> = Vec::new();
    let (mut vertex, mut code) = (first, 0i32);
    for y in 0..sy {
        for x in 0..sx {
            if l.has_tile(c[1] + x, c[0] + y) {
                for j in 0..2 {
                    let at = |k: usize| {
                        let i = (code + code_tris[j][k]) as usize;
                        codes.get(i).copied().unwrap_or(0)
                    };
                    if at(0) & at(2) & at(1) != 0 {
                        continue;
                    }
                    faces.push(vertex_tris[j].map(|k| (vertex + k) as u16));
                }
            }
            vertex += 1;
            code += 1;
        }
        code += 1;
        vertex += stride - sx;
    }
    // `0x7ce73c`: the batch's matrix is the identity carried to the chunk's corner.
    let o = chunk_origin(chunk);
    let mut m = IDENTITY;
    m.rows[3] = [o.x, o.y, o.z, 1.0];
    push_faces(&faces, &l.vertices, &m, facets);
}

/// A batch's faces as facets (`0x782740`); a face naming a vertex the grid lacks is skipped.
pub(crate) fn push_faces(
    faces: &[[u16; 3]],
    vertices: &[Vec3],
    m: &Matrix,
    facets: &mut Vec<Facet>,
) {
    for f in faces {
        let Some(v) = f
            .iter()
            .map(|&i| vertices.get(usize::from(i)).copied())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        facets.push(triangle_facet(v[0], v[1], v[2], m));
    }
}

/// A WMO group's MLIQ, as the group's read keeps it (`0x7d7c30`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupLiquid {
    /// The LiquidType id (`group+0x144`).
    pub kind: u32,
    /// The vertex grid's width (`group+0x114`).
    pub width: i32,
    /// The tile grid's columns and rows (`group+0x11c`, `+0x120`).
    pub tiles: [i32; 2],
    /// The grid's corner in model space (`group+0x124`, `+0x128`).
    pub corner: [f32; 2],
    /// The vertices in model space, a row of [`Self::width`] after another (`0x7c8c60`).
    pub vertices: Vec<Vec3>,
    /// The tile bytes, a row of `tiles[0]` after another (`group+0x138`); a dry tile's nibble is
    /// `0xf`.
    pub tile_flags: Vec<u8>,
}

/// A group's liquid id as a LiquidType id (`0x7d7310`): ids 1 to 20 by class, water (ocean in a
/// group of flag [`GROUP_OCEAN`]), ocean, magma, slime; any other as it is.
fn liquid_type(id: u32, group_flags: u32) -> u32 {
    if id == 0 || id >= 21 {
        return id;
    }
    match (id - 1) & 3 {
        0 if group_flags & GROUP_OCEAN != 0 => 14,
        0 => 13,
        1 => 14,
        2 => 19,
        _ => 20,
    }
}

impl GroupLiquid {
    /// A group's MLIQ as the group's read keeps it, `None` for a group without flag `0x1000`
    /// (`0x7d7d19`). `root_flags` are MOHD's, `group_flags` and `group_liquid` MOGP's (`+0x8`,
    /// `+0x34`); `verts` and `tiles` are MLIQ's counts, x then y, `corner` its x and y, `heights`
    /// each vertex's height and `tile_flags` its tile bytes. The type is the header's
    /// (`0x7d8396`), else the first wet tile's (`0x7c8d80`).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        root_flags: u32,
        group_flags: u32,
        group_liquid: u32,
        verts: [i32; 2],
        tiles: [i32; 2],
        corner: [f32; 2],
        heights: &[f32],
        tile_flags: Vec<u8>,
    ) -> Option<Self> {
        if group_flags & GROUP_HAS_LIQUID == 0 {
            return None;
        }
        let id = if root_flags & ROOT_TYPE_IDS != 0 {
            group_liquid
        } else if group_liquid == 15 {
            0
        } else {
            group_liquid.wrapping_add(1)
        };
        let mut kind = liquid_type(id, group_flags);
        if kind == 0 {
            let n = usize::try_from(tiles[0].wrapping_mul(tiles[1])).unwrap_or(0);
            let wet = tile_flags.iter().take(n).find(|&&t| t & 0xf != DRY);
            kind = liquid_type(wet.map_or(0, |&t| u32::from(t & 0xf) + 1), group_flags);
        }
        Some(Self {
            kind,
            width: verts[0],
            tiles,
            corner,
            vertices: liquid_vertices(verts, corner, heights),
            tile_flags,
        })
    }
}

/// MLIQ's vertices (`0x7c8c60`): from the corner a tile apart along x, then along y, each sum
/// kept on the x87 stack and stored per vertex.
fn liquid_vertices(verts: [i32; 2], corner: [f32; 2], heights: &[f32]) -> Vec<Vec3> {
    let t = f64::from(WMO_TILE);
    let mut out = Vec::new();
    let mut y = f64::from(corner[1]);
    for _ in 0..verts[1] {
        let ys = store(y);
        let mut x = f64::from(corner[0]);
        for _ in 0..verts[0] {
            let h = heights.get(out.len()).copied().unwrap_or(0.0);
            out.push(Vec3::new(store(x), ys, h));
            x += t;
        }
        y += t;
    }
    out
}

/// A WMO's liquid facets (`0x7af000`): each group whose MOGI box reaches `local`, the query box in
/// model space, read and not of a skipped kind, through the def's matrix with the def's id.
pub fn map_object_liquid(
    model: &Model,
    def: &PlacedWmo,
    local: &Bounds,
    flags: u32,
    liquid_flags: &dyn Fn(u32) -> u32,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) {
    for (i, b) in model.group_bounds.iter().enumerate() {
        // `0x7af040`: faces touching count; a NaN never does.
        let reaches = local.max.x >= b.min.x
            && local.max.y >= b.min.y
            && local.max.z >= b.min.z
            && local.min.x <= b.max.x
            && local.min.y <= b.max.y
            && local.min.z <= b.max.z;
        if !reaches || !model.loaded {
            continue;
        }
        let Some(Some(g)) = model.groups.get(i) else {
            continue;
        };
        if g.flags & GROUP_SKIPPED != 0 {
            continue;
        }
        let Some(l) = &g.liquid else { continue };
        // `0x7ca110`: a fresh batch table for the group's liquid alone.
        let Some((faces, n)) = group_liquid_tris(l, local, flags, liquid_flags) else {
            continue;
        };
        if !Table::default().liquid(n) {
            continue;
        }
        // `0x7ca15a`: the facets carry the def's id.
        let start = facets.len();
        push_faces(&faces, &l.vertices, &def.matrix, facets);
        ids.resize(start, 0);
        ids.resize(facets.len(), def.id);
    }
}

/// The two points' box (`0x984930`): per axis the second point's side where it lies beyond the
/// first's; a NaN in the second never does.
fn bounding(a: Vec3, b: Vec3) -> Bounds {
    let lo = |p: f32, q: f32| if p > q { q } else { p };
    let hi = |p: f32, q: f32| if p < q { q } else { p };
    Bounds::new(
        Vec3::new(lo(a.x, b.x), lo(a.y, b.y), lo(a.z, b.z)),
        Vec3::new(hi(a.x, b.x), hi(a.y, b.y), hi(a.z, b.z)),
    )
}

/// A group liquid's triangles in `local` (`0x7c94b0`), with the indices its batch asks for;
/// `None` where it asks for no batch: a group without liquid or of a type the query does not keep,
/// or no wet tile of the box's not wholly above or below it. The tiles are those the box spans,
/// their vertices outcoded against the box's floor and ceiling, two triangles a tile.
pub(crate) fn group_liquid_tris(
    l: &GroupLiquid,
    local: &Bounds,
    flags: u32,
    liquid_flags: &dyn Fn(u32) -> u32,
) -> Option<(Vec<[u16; 3]>, u32)> {
    let [tx, ty] = l.tiles;
    if l.kind == 0 || tx == 0 || ty == 0 {
        return None;
    }
    if kept_only(flags) && liquid_flags(l.kind) & KEPT_TYPE == 0 {
        return None;
    }
    let f = f64::from;
    let (cx, cy) = (f(l.corner[0]), f(l.corner[1]));
    let b = bounding(
        Vec3::new(
            store(f(local.min.x) - cx),
            store(f(local.min.y) - cy),
            local.min.z,
        ),
        Vec3::new(
            store(f(local.max.x) - cx),
            store(f(local.max.y) - cy),
            local.max.z,
        ),
    );
    // `0x7c955e`: the far x stays on the stack; the other three are stored first.
    let k = f(TILES_PER_UNIT);
    let tile = |v: f64| truncate(v.floor());
    let max_x = tile(f(b.max.x) * k);
    let max_y = tile(f(store(k * f(b.max.y))));
    let min_y = tile(f(store(k * f(b.min.y))));
    let min_x = tile(f(store(k * f(b.min.x))));
    if max_x < 0 || max_y < 0 || min_x >= tx || min_y >= ty {
        return None;
    }
    // `0x7c962c`: cut to the grid.
    let (min_y, min_x) = (min_y.max(0), min_x.max(0));
    let (max_y, max_x) = (max_y.min(ty - 1), max_x.min(tx - 1));
    let vx = l.width;
    let (h, w) = (max_y - min_y, max_x - min_x);
    if ((w + 2) as u32).wrapping_mul((h + 2) as u32) > MAX_CODES {
        return None;
    }
    let first = min_x + min_y * vx;
    let mut codes = Vec::new();
    for y in 0..=h + 1 {
        for x in 0..=w + 1 {
            let v = usize::try_from(first + y * vx + x)
                .ok()
                .and_then(|i| l.vertices.get(i));
            codes.push(v.map_or(0, |&v| z_code(local, v)));
        }
    }
    let code_tris = [[0, w + 3, w + 2], [0, 1, w + 3]];
    let vertex_tris = [[0, vx + 1, vx], [0, 1, vx + 1]];
    let mut faces = Vec::new();
    let mut found = false;
    for y in 0..=h {
        for x in 0..=w {
            let tile = usize::try_from((min_y + y) * tx + min_x + x)
                .ok()
                .and_then(|i| l.tile_flags.get(i));
            if tile.is_some_and(|&t| t & 0xf == DRY) || tile.is_none() {
                continue;
            }
            // `0x7c99b2`: the vertex steps a tile row and one more down each row.
            let vertex = first + y * (tx + 1) + x;
            let code = y * (w + 2) + x;
            for j in 0..2 {
                let at = |k: usize| {
                    let i = (code + code_tris[j][k]) as usize;
                    codes.get(i).copied().unwrap_or(0)
                };
                if at(0) & at(2) & at(1) != 0 {
                    continue;
                }
                found = true;
                faces.push(vertex_tris[j].map(|k| (vertex + k) as u16));
            }
        }
    }
    // `0x7c983d`: the batch asks for six indices a tile of the rectangle.
    let indices = 6u32
        .wrapping_mul((h + 1) as u32)
        .wrapping_mul((w + 1) as u32);
    found.then_some((faces, indices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::Chunk;
    use crate::wmo::{Group, Placement};
    use std::sync::Arc;

    fn chunk() -> Chunk {
        Chunk {
            row: 512,
            col: 512,
            z: 10.0,
            heights: [0.0; 145],
            holes: 0,
            impassable: false,
            doodads: Vec::new(),
            objects: Vec::new(),
            liquids: Vec::new(),
        }
    }

    fn whole(c: &Chunk) -> Bounds {
        let o = chunk_origin(c);
        Bounds::new(
            Vec3::new(-40.0, -40.0, -5.0 - o.z + 12.0),
            Vec3::new(1.0, 1.0, 5.0 - o.z + 12.0),
        )
    }

    #[test]
    fn an_mclq_block_answers_two_triangles_a_wet_tile_of_its_class() {
        let c = chunk();
        let mut cells = [DRY; 64];
        // Tile (row 0, col 0) water, (row 0, col 1) ocean: class 0 against class 1.
        cells[0] = 0;
        cells[1] = 1;
        let l = ChunkLiquid::mclq(&c, 1, &[12.0; 81], cells, 12.0, 12.0);
        assert_eq!(l.vertices.len(), 81);
        let mut f = Vec::new();
        chunk_liquid_facets(&c, &l, &whole(&c), [0, 0, 7, 7], &mut f);
        assert_eq!(f.len(), 2);
        // The surface lies at its stored height and faces up.
        assert!(f.iter().all(|f| f.v.iter().all(|v| v.z == 12.0)));
        assert!(f.iter().all(|f| f.plane.n.z > 0.99));
    }

    #[test]
    fn a_tile_wholly_above_or_below_the_box_is_skipped() {
        let c = chunk();
        let mut cells = [DRY; 64];
        cells[0] = 0;
        let l = ChunkLiquid::mclq(&c, 1, &[12.0; 81], cells, 12.0, 12.0);
        let mut low = whole(&c);
        low.max.z = 12.0 - 10.0 - 1.0;
        let mut f = Vec::new();
        chunk_liquid_facets(&c, &l, &low, [0, 0, 7, 7], &mut f);
        assert!(f.is_empty());
        // Within the slack of the box's ceiling it still counts.
        low.max.z = 12.0 - 10.0 - 0.01;
        chunk_liquid_facets(&c, &l, &low, [0, 0, 7, 7], &mut f);
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn an_mh2o_instance_answers_its_set_tiles_in_the_rectangle() {
        let c = chunk();
        // Two rows of three tiles from row 2, column 4; the middle of the first row is dry.
        let exists = vec![true, false, true, true, true, true];
        let l = ChunkLiquid::mh2o(&c, 2, 4, 2, 3, 2, exists, &[11.5; 12], 11.5, 11.5);
        assert_eq!((l.begin, l.end, l.vertices.len()), ([2, 4], [4, 7], 12));
        let mut f = Vec::new();
        chunk_liquid_facets(&c, &l, &whole(&c), [0, 0, 7, 7], &mut f);
        assert_eq!(f.len(), 10);
        f.clear();
        // Only the first row's cells: the two set tiles.
        chunk_liquid_facets(&c, &l, &whole(&c), [2, 0, 2, 7], &mut f);
        assert_eq!(f.len(), 4);
        f.clear();
        chunk_liquid_facets(&c, &l, &whole(&c), [5, 0, 7, 7], &mut f);
        assert!(f.is_empty());
    }

    #[test]
    fn the_grid_steps_an_eighth_of_the_chunk_down_rows_and_along_columns() {
        let c = chunk();
        let l = ChunkLiquid::mclq(&c, 1, &[10.0; 81], [0; 64], 10.0, 10.0);
        assert_eq!(l.vertices[0], Vec3::new(0.0, 0.0, 0.0));
        let last = l.vertices[80];
        assert!((last.x + 33.333332).abs() < 1e-3 && (last.y + 33.333332).abs() < 1e-3);
        assert!((l.vertices[9].x + 4.1666665).abs() < 1e-5 && l.vertices[9].y == 0.0);
    }

    /// `0x7c5857`-`0x7c585f` and `0x7c5a0f`-`0x7c5a18` copy the stored layer min/max height
    /// (`+0x28`, `+0x2c`), never the vertex extremes: a range wider than the vertices keeps it.
    #[test]
    fn a_liquid_layer_keeps_its_stored_height_range_not_its_vertex_extremes() {
        let c = chunk();
        let mclq = ChunkLiquid::mclq(&c, 1, &[12.0; 81], [0; 64], -4.0, 30.0);
        assert_eq!((mclq.min_height, mclq.max_height), (-4.0, 30.0));
        // An MH2O instance of vertex format 2 stores no heights at all: the stored range stays.
        let mh2o = ChunkLiquid::mh2o(&c, 2, 0, 0, 2, 2, vec![true; 4], &[0.0; 9], 5.0, 9.0);
        assert_eq!((mh2o.min_height, mh2o.max_height), (5.0, 9.0));
    }

    #[test]
    fn the_mclq_slot_names_its_type_with_outland_magma_apart() {
        assert_eq!(mclq_kind(0, 0), 1);
        assert_eq!(mclq_kind(2, 0), 3);
        assert_eq!(mclq_kind(2, 530), 15);
        assert_eq!(mclq_kind(3, 530), 4);
    }

    #[test]
    fn a_group_liquid_id_maps_by_class_and_a_missing_one_takes_the_first_wet_tile() {
        let mk = |root: u32, flags: u32, id: u32, tiles: Vec<u8>| {
            GroupLiquid::new(
                root,
                flags | 0x1000,
                id,
                [2, 2],
                [1, 1],
                [0.0; 2],
                &[0.0; 4],
                tiles,
            )
            .unwrap()
            .kind
        };
        assert_eq!(mk(0, 0, 0, vec![0]), 13);
        assert_eq!(mk(0, 0x8_0000, 0, vec![0]), 14);
        assert_eq!(mk(0, 0, 2, vec![0]), 19);
        // Header 15 is none: the first wet tile, nibble 3, is slime.
        assert_eq!(mk(0, 0, 15, vec![3]), 20);
        assert_eq!(mk(0, 0, 15, vec![0xf]), 0);
        // Under the root's flag the id is a LiquidType id already.
        assert_eq!(mk(4, 0, 41, vec![0]), 41);
        assert_eq!(mk(4, 0, 3, vec![0]), 19);
        assert!(GroupLiquid::new(0, 0, 0, [2, 2], [1, 1], [0.0; 2], &[0.0; 4], vec![0]).is_none());
    }

    fn pool() -> GroupLiquid {
        // A 3×2-tile pool at the origin, its middle bottom tile dry.
        let tiles = vec![0, 0, 0, 0, DRY, 0];
        GroupLiquid::new(0, 0x1000, 0, [4, 3], [3, 2], [0.0; 2], &[1.0; 12], tiles).unwrap()
    }

    #[test]
    fn the_pool_vertices_run_a_tile_apart_from_the_corner() {
        let l = pool();
        assert_eq!(l.vertices.len(), 12);
        assert_eq!(l.vertices[5], Vec3::new(WMO_TILE, WMO_TILE, 1.0));
        assert_eq!(l.vertices[11].x, store(3.0 * f64::from(WMO_TILE)));
    }

    #[test]
    fn a_group_answers_its_wet_tiles_in_the_box_and_a_kept_only_query_asks_the_type() {
        let l = pool();
        let all = Bounds::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::new(20.0, 20.0, 2.0));
        let none = |_| 0;
        let tris = |b: &Bounds, flags: u32, types: &dyn Fn(u32) -> u32| {
            group_liquid_tris(&l, b, flags, types).map(|(f, n)| (f.len(), n))
        };
        assert_eq!(tris(&all, 0x2_0000, &none), Some((10, 36)));
        assert_eq!(tris(&all, 0x1_0000, &none), None);
        assert_eq!(tris(&all, 0x1_0000, &|_| 4), Some((10, 36)));
        // One tile's square: its two triangles.
        let one = Bounds::new(Vec3::new(0.5, 0.5, 0.0), Vec3::new(1.0, 1.0, 2.0));
        assert_eq!(tris(&one, 0x3_0000, &none), Some((2, 6)));
        let away = Bounds::new(Vec3::new(-9.0, -9.0, 0.0), Vec3::new(-8.0, -8.0, 2.0));
        assert_eq!(tris(&away, 0x3_0000, &none), None);
        let above = Bounds::new(Vec3::new(-1.0, -1.0, 3.0), Vec3::new(20.0, 20.0, 4.0));
        assert_eq!(tris(&above, 0x3_0000, &none), None);
    }

    #[test]
    fn a_wmo_answers_its_groups_liquid_with_the_defs_id_unless_the_group_is_skipped() {
        let mut g = Group {
            liquid: Some(pool()),
            ..Group::default()
        };
        let b = Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(13.0, 9.0, 2.0));
        let model = |g: Group| Model {
            bounds: b,
            group_bounds: vec![b],
            group_flags: vec![0],
            ground_types: Vec::new(),
            blended: Vec::new(),
            portals: Default::default(),
            loaded: true,
            groups: vec![Some(Arc::new(g))],
        };
        let mut def = PlacedWmo::new(&Placement::default(), Vec3::default());
        def.id = 7;
        let all = Bounds::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::new(20.0, 20.0, 2.0));
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        let m = model(g.clone());
        map_object_liquid(&m, &def, &all, 0x3_0000, &|_| 0, &mut f, &mut ids);
        assert_eq!((f.len(), ids), (10, vec![7; 10]));
        g.flags = 0x80;
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        map_object_liquid(&model(g), &def, &all, 0x3_0000, &|_| 0, &mut f, &mut ids);
        assert!(f.is_empty());
    }
}
