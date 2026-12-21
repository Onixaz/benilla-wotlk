//! The terrain's share of the map's facet query: a map chunk's cells as triangles (`0x7d8840`),
//! with the chunk's place (`0x7c64b0`) and its vertex grid (`0x7c3c60`).

use std::sync::Arc;

use crate::doodad::Doodad;
use crate::liquid::ChunkLiquid;
use crate::math::{Bounds, Facet, Plane, Vec3};
use crate::object::Entity;
use crate::sse::rsqrtss;
use crate::x87::store;

/// A chunk's side, `33.333332` (`0xa3e554`).
pub const CHUNK_SIZE: f32 = f32::from_bits(0x4205_5555);
/// The map's centre offset, `17066.666` (`0x9e2acc`): a chunk's corner is this less its index
/// times [`CHUNK_SIZE`].
pub const MAP_ORIGIN: f32 = f32::from_bits(0x4685_5555);
/// A cell's side, negated: `-4.1666665` (`0xa3fdd4`).
const CELL_STEP: f32 = f32::from_bits(0xc085_5555);
/// Half a cell, `2.0833333` (`0xa3fab0`): an inner vertex sits this far in from its outer row.
const HALF_CELL: f32 = f32::from_bits(0x4005_5555);
/// The slack a vertex may lie outside the query box and still count inside it, `0.019445`
/// (`0xa3fdb8`).
pub(crate) const OUTCODE_SLACK: f32 = f32::from_bits(0x3c9f_49f4);

/// One loaded map chunk, the fields of it the facet query reads.
#[derive(Clone, Debug)]
pub struct Chunk {
    /// The chunk's row on the map, counted from +x (`chunk+0x38`).
    pub row: i32,
    /// Its column, counted from +y (`chunk+0x34`).
    pub col: i32,
    /// The base height, the MCNK header's position z (`header+0x70`).
    pub z: f32,
    /// MCVT: 145 heights above [`Self::z`], nine outer then eight inner a row (`chunk+0x11c`).
    pub heights: [f32; 145],
    /// The MCNK header's low-resolution hole mask, one bit per 2×2 cells (`header+0x3c`).
    pub holes: u16,
    /// The MCNK header's flag `0x2`, which the client keeps as `chunk+0xc & 0x40`: the chunk is
    /// fenced off.
    pub impassable: bool,
    /// The doodads the chunk's MCRF lists, in its order (`chunk+0xc4`, linked by `0x7c6150`); the
    /// map keeps one doodad per unique id (`0x7becd0`), so chunks listing it share it.
    pub doodads: Vec<Arc<Doodad>>,
    /// The game objects inside the chunk (`chunk+0xdc`), in its order.
    pub objects: Vec<Arc<Entity>>,
    /// The chunk's liquids (`chunk+0x108`): its MCLQ blocks in slot order, then its MH2O
    /// instances in layer order, as `0x7c5690` links them.
    pub liquids: Vec<ChunkLiquid>,
}

/// The chunk's terrain-only box (`0x7c5220`, copied to `chunk+0x8c`): its square on the map, from
/// its lowest height to its highest, before any listed doodad raises the chunk box (`0x7b4fa0`).
pub fn chunk_terrain_bounds(c: &Chunk) -> Bounds {
    let size = f64::from(CHUNK_SIZE);
    let origin = f64::from(MAP_ORIGIN);
    let (row, col) = (f64::from(c.row), f64::from(c.col));
    let (mut lo, mut hi) = (f32::MAX, -f32::MAX);
    for &h in &c.heights {
        if lo > h {
            lo = h;
        }
        if hi < h {
            hi = h;
        }
    }
    let z = f64::from(c.z);
    Bounds::new(
        Vec3::new(
            store(-((row + 1.0) * size) + origin),
            store(-((col + 1.0) * size) + origin),
            store(z + f64::from(lo)),
        ),
        Vec3::new(
            store(-(row * size) + origin),
            store(-(col * size) + origin),
            store(z + f64::from(hi)),
        ),
    )
}

/// The chunk's stored sphere (`chunk+0x3c`/`chunk+0x48`, `0x7c5220`): the terrain box's centre and
/// the distance from it to the box's high corner.
pub fn chunk_sphere(c: &Chunk) -> (Vec3, f32) {
    let b = chunk_terrain_bounds(c);
    let center = Vec3::new(
        (b.min.x + b.max.x) * 0.5,
        (b.min.y + b.max.y) * 0.5,
        (b.min.z + b.max.z) * 0.5,
    );
    let ex = b.max.x - center.x;
    let ey = b.max.y - center.y;
    let ez = b.max.z - center.z;
    (center, (ex * ex + ey * ey + ez * ez).sqrt())
}

/// The chunk's box (`0x7c5220`, `chunk+0x4c`): its square on the map, from its lowest height to its
/// highest, raised to the top of each read doodad it lists (`0x7b4fa0`; a NaN top wins).
pub fn chunk_bounds(c: &Chunk) -> Bounds {
    let mut b = chunk_terrain_bounds(c);
    let mut top = b.max.z;
    for d in c.doodads.iter().filter(|d| d.pending.is_none()) {
        if d.extent.max.z.partial_cmp(&top) != Some(std::cmp::Ordering::Less) {
            top = d.extent.max.z;
        }
    }
    b.max.z = top;
    b
}

/// The chunk's north-west corner (`chunk+0x7c`, `+0x80`, `+0x84`), as `0x7c64b0` places it.
pub fn chunk_origin(c: &Chunk) -> Vec3 {
    let size = f64::from(CHUNK_SIZE);
    let origin = f64::from(MAP_ORIGIN);
    let x = -(f64::from(c.row) * size) + origin;
    let y = -(f64::from(c.col) * size) + origin;
    Vec3::new(store(x), store(y), c.z)
}

/// An outer vertex's offset along a row or column `k` (`0..=8`) of the grid `0x7c3c60` builds:
/// `k · −4.1666665` (an x at row 0 is `−0.0`).
fn outer(k: usize) -> f32 {
    store(k as f64 * f64::from(CELL_STEP))
}

/// An inner vertex's offset, half a cell in from outer `k`.
fn inner(k: usize) -> f32 {
    store(k as f64 * f64::from(CELL_STEP) - f64::from(HALF_CELL))
}

/// The grid vertex `i` (`0..145`) in the chunk's frame, `0xd25498` as `0x7c3c60` fills it: rows
/// of nine outer then eight inner vertices, x down the rows, y along them.
pub fn grid(i: usize) -> (f32, f32) {
    let (row, k) = (i / 17, i % 17);
    if k < 9 {
        // Column 0's y is a stored `+0.0`, the row's x a product.
        let y = if k == 0 { 0.0 } else { outer(k) };
        (outer(row), y)
    } else {
        (inner(row), inner(k - 9))
    }
}

/// Which faces of `b` the point lies outside, one bit each for min x, y, z then max x, y, z
/// (`0x7a61d0`): the sign of each distance plus [`OUTCODE_SLACK`], stored.
pub fn outcode(b: &Bounds, p: Vec3) -> u8 {
    let e = f64::from(OUTCODE_SLACK);
    let sign = |d: f64| (store(d + e).to_bits() >> 31) as u8;
    sign(f64::from(p.x) - f64::from(b.min.x))
        | sign(f64::from(p.y) - f64::from(b.min.y)) << 1
        | sign(f64::from(p.z) - f64::from(b.min.z)) << 2
        | sign(f64::from(b.max.x) - f64::from(p.x)) << 3
        | sign(f64::from(b.max.y) - f64::from(p.y)) << 4
        | sign(f64::from(b.max.z) - f64::from(p.z)) << 5
}

/// A facet's plane through its three vertices, the path the client takes where it has SSE
/// (`0x7d8c8f`): the cross product of `v1 − v0` and `v2 − v0` on the x87, its length's inverse
/// root by `rsqrtss`, the scaled normal and `d` on the x87 again.
pub fn plane_sse(v: &[Vec3; 3]) -> Plane {
    let f = f64::from;
    let (ax, ay, az) = (
        f(v[2].x) - f(v[0].x),
        f(v[2].y) - f(v[0].y),
        f(v[2].z) - f(v[0].z),
    );
    let (bx, by, bz) = (
        f(v[1].x) - f(v[0].x),
        f(v[1].y) - f(v[0].y),
        f(v[1].z) - f(v[0].z),
    );
    let nx = store(by * az - bz * ay);
    let ny = store(bz * ax - az * bx);
    let nz = store(ay * bx - ax * by);
    // `0x7d8cf6`: the squared length in single precision.
    let len2 = nx * nx + ny * ny + nz * nz;
    let r = f(rsqrtss(len2));
    let (sx, sy, sz) = (r * f(nx), f(ny) * r, f(nz) * r);
    let d = -((sy * f(v[0].y) + sz * f(v[0].z)) + sx * f(v[0].x));
    Plane::new(Vec3::new(store(sx), store(sy), store(sz)), store(d))
}

/// A cell's five vertices as grid offsets from its north-west corner (`0xa40618`): that corner,
/// the centre, the south-west, north-east and south-east corners.
const CELL_VERTICES: [usize; 5] = [0, 9, 17, 1, 18];
/// A cell's four triangles, as grid offsets (`0xa405e8`).
const CELL_TRIANGLES: [[usize; 3]; 4] = [[17, 9, 0], [9, 1, 0], [9, 17, 18], [9, 18, 1]];

/// The cells `[row0, col0, row1, col1]` of a chunk that reach into `local`, the query box in the
/// chunk's frame, as triangles appended to `facets` (`0x7d8840`). A cell under a hole has none,
/// and a triangle all of whose vertices lie outside one face of the box is skipped.
pub fn intersect(c: &Chunk, cells: [i32; 4], local: &Bounds, facets: &mut Vec<Facet>) {
    let origin = chunk_origin(c);
    for row in cells[0]..=cells[2] {
        for col in cells[1]..=cells[3] {
            let bit = 1u16 << ((col >> 1) + (row >> 1) * 4);
            if c.holes & bit != 0 {
                continue;
            }
            let base = (row * 17 + col) as usize;
            let local_vertex = |k: usize| {
                let (x, y) = grid(base + k);
                Vec3::new(x, y, c.heights[base + k])
            };
            let mut codes = [0u8; 19];
            for k in CELL_VERTICES {
                codes[k] = outcode(local, local_vertex(k));
            }
            for t in CELL_TRIANGLES {
                if codes[t[0]] & codes[t[1]] & codes[t[2]] != 0 {
                    continue;
                }
                let world = |k: usize| {
                    let p = local_vertex(k);
                    Vec3::new(p.x + origin.x, p.y + origin.y, p.z + origin.z)
                };
                let v = [world(t[0]), world(t[1]), world(t[2])];
                facets.push(Facet {
                    plane: plane_sse(&v),
                    v,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_runs_down_rows_and_along_columns_with_inner_rows_half_a_cell_in() {
        assert_eq!(grid(0).0.to_bits(), 0x8000_0000);
        assert_eq!(grid(0).1.to_bits(), 0);
        assert_eq!(grid(8), (outer(0), f32::from_bits(0xc205_5555)));
        assert_eq!(
            grid(9),
            (f32::from_bits(0xc005_5555), f32::from_bits(0xc005_5555))
        );
        assert_eq!(grid(16).1.to_bits(), 0xc1f9_ffff);
        assert_eq!(
            grid(144),
            (f32::from_bits(0xc205_5555), f32::from_bits(0xc205_5555))
        );
    }

    #[test]
    fn a_point_inside_the_slack_is_inside() {
        let b = Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
        assert_eq!(outcode(&b, Vec3::new(0.5, 0.5, 0.5)), 0);
        assert_eq!(outcode(&b, Vec3::new(-0.01, 1.01, 0.5)), 0);
        assert_eq!(outcode(&b, Vec3::new(-0.02, 0.5, 2.0)), 0b10_0001);
    }

    #[test]
    fn a_chunk_corner_is_the_origin_less_its_index_in_chunks() {
        let c = Chunk {
            row: 512,
            col: 0,
            z: 3.0,
            heights: [0.0; 145],
            holes: 0,
            impassable: false,
            doodads: Vec::new(),
            objects: Vec::new(),
            liquids: Vec::new(),
        };
        let o = chunk_origin(&c);
        assert_eq!(o.y, MAP_ORIGIN);
        assert_eq!(o.z, 3.0);
        assert_eq!(
            o.x,
            store(-(512.0 * f64::from(CHUNK_SIZE)) + f64::from(MAP_ORIGIN))
        );
    }

    #[test]
    fn a_read_doodad_raises_the_chunk_box_and_one_not_read_does_not() {
        use crate::doodad::{Doodad, Model, Placement};
        let model = Arc::new(Model {
            bounds: Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 40.0)),
            ..Model::default()
        });
        let place = Placement {
            scale: 1024,
            ..Placement::default()
        };
        let tall = Arc::new(Doodad::new(&place, 0, model.clone()));
        let mut waiting = Doodad::new(&place, 0, model);
        waiting.pending = Some(Bounds::default());
        let mut c = Chunk {
            row: 0,
            col: 0,
            z: 3.0,
            heights: [0.0; 145],
            holes: 0,
            impassable: false,
            doodads: vec![Arc::new(waiting)],
            objects: Vec::new(),
            liquids: Vec::new(),
        };
        assert_eq!(chunk_bounds(&c).max.z, 3.0);
        c.doodads.push(tall);
        assert_eq!(chunk_bounds(&c).max.z, 40.0);
        assert_eq!(chunk_bounds(&c).min.z, 3.0);
    }
}
