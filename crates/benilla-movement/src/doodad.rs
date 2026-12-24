//! The M2 doodads' share of the map's facet query: a placed doodad's matrix and bounds as the
//! map builds them from its MDDF entry (`0x7becd0`, `0x7bdb10`), the walk over a chunk's doodads
//! (`0x7a50c0`), a model's collision triangles through its matrix (`0x82ec30`), and the faces of
//! a box for a model not read yet (`0x7a3e40`).

use std::sync::Arc;

use crate::math::{Bounds, Facet, Matrix, Plane, Vec3};
use crate::matrix::{self, IDENTITY};
use crate::terrain::MAP_ORIGIN;
use crate::visited::Visited;
use crate::x87::store;

/// The query kinds a doodad without an id answers to.
pub const DOODADS: u32 = 0xf;
/// The query kinds a doodad with an id answers to.
pub const ID_DOODADS: u32 = 0xf0_0000;

/// Degrees to radians, `0.017453292` (`0x9e2b40`).
const DEG_TO_RAD: f32 = f32::from_bits(0x3c8e_fa35);
/// `π` (`0xa401c0`), added to the turn about z.
const PI: f32 = f32::from_bits(0x4049_0fdb);
/// MDDF's scale unit, `1/1024` (`0xa1c8a0`).
const SCALE_UNIT: f32 = f32::from_bits(0x3a80_0000);
/// `2^-22` (`0x9ea27c`): a matrix row whose squared length is not above it is left unscaled when
/// the normals are turned.
const ROW_EPSILON: f32 = f32::from_bits(0x3480_0000);

/// An MDDF entry, the fields the map places a doodad by.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    /// The entry's unique id, which the map keeps one doodad per (`0xd2545c`).
    pub unique_id: u32,
    /// The position as the file stores it, y up.
    pub position: [f32; 3],
    /// The rotation in degrees as the file stores it.
    pub rotation: [f32; 3],
    /// The scale in 1024ths.
    pub scale: u16,
}

/// A model's collision data, the header fields the query reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    /// The model's box (`header+0xa0`, read by `0x4f5e20`).
    pub bounds: Bounds,
    /// The collision box (`header+0xbc`).
    pub collision_box: Bounds,
    /// The collision vertices (`header+0xe0`, `+0xe4`).
    pub vertices: Vec<Vec3>,
    /// The collision triangles' vertex indices, three a triangle (`header+0xd8`, `+0xdc`).
    pub indices: Vec<u16>,
    /// One normal a triangle (`header+0xe8`, `+0xec`); their count is the triangle count.
    pub normals: Vec<Vec3>,
}

/// A placed doodad, the fields of its def the query reads.
#[derive(Clone, Debug)]
pub struct Doodad {
    /// The placement's unique id.
    pub unique_id: u32,
    /// The id its facets carry (`def+0xb8`), 0 for a map's own doodads.
    pub id: u64,
    /// Model space to world (`def+0xd8`).
    pub matrix: Matrix,
    /// Its position in the world (`def+0x6c`).
    pub position: Vec3,
    /// The world box around the model's box (`def+0x48`), which grows its owners' boxes.
    pub extent: Bounds,
    /// The world box around its collision box (`def+0xc0`).
    pub bounds: Bounds,
    /// While the model is not read yet (def flag `0x80` clear), the box it was opened with
    /// (`shared+0x154`, set by `0x83d410`): the query answers with that box's faces.
    pub pending: Option<Bounds>,
    pub model: Arc<Model>,
}

impl Doodad {
    /// A doodad placed by `p`, its matrix as `0x7becd0` builds it and its bounds as `0x7bdb10`
    /// sets them once the model is read.
    pub fn new(p: &Placement, id: u64, model: Arc<Model>) -> Self {
        let matrix = placement_matrix(p);
        // `0x7bed28`: the position is the matrix's translation, summed the same way.
        let [x, y, z, _] = matrix.rows[3];
        Self::loaded(p.unique_id, id, matrix, Vec3::new(x, y, z), model)
    }

    /// A doodad at `position` through `matrix`, its boxes as `0x7bdb10` sets them once the
    /// model is read.
    pub fn loaded(
        unique_id: u32,
        id: u64,
        matrix: Matrix,
        position: Vec3,
        model: Arc<Model>,
    ) -> Self {
        Self {
            unique_id,
            id,
            extent: extent(&matrix, &model.bounds, position),
            bounds: matrix::turned_box(&matrix, &model.collision_box),
            matrix,
            position,
            pending: None,
            model,
        }
    }
}

/// The world box around a model's box (`0x7bdc2f`): a box inside out on every axis stays the
/// point at the doodad's position, any other is turned by its matrix.
pub fn extent(m: &Matrix, b: &Bounds, position: Vec3) -> Bounds {
    if b.min.x > b.max.x && b.min.y > b.max.y && b.min.z > b.max.z {
        return Bounds::new(position, position);
    }
    matrix::turned_box(m, b)
}

/// An MDDF entry's matrix (`0x7becd0`): the file's y-up position into the map's frame as the
/// translation, turned about z by the file's y plus `π`, about y by its x and about x by its z,
/// then scaled.
pub fn placement_matrix(p: &Placement) -> Matrix {
    let f = f64::from;
    let origin = f(MAP_ORIGIN);
    let [px, py, pz] = p.position;
    let mut m = IDENTITY;
    m.rows[3] = [
        store(-f(pz) + origin),
        store(origin + -f(px)),
        store(0.0 + f(py)),
        1.0,
    ];
    let k = f(DEG_TO_RAD);
    let [rx, ry, rz] = p.rotation;
    let about_x = store(f(rz) * k);
    let about_y = store(f(rx) * k);
    let about_z = store(k * f(ry) + f(PI));
    let s = store(f64::from(p.scale) * f(SCALE_UNIT));
    matrix::turn_z(&mut m, about_z);
    matrix::turn_y(&mut m, about_y);
    matrix::turn_x(&mut m, about_x);
    matrix::resize(&mut m, s);
    m
}

/// Whether `query` and `b` overlap, faces touching included; a NaN never does (`0x78f370`).
pub(crate) fn overlaps(query: &Bounds, b: &Bounds) -> bool {
    query.max.x >= b.min.x
        && query.max.y >= b.min.y
        && query.max.z >= b.min.z
        && query.min.x <= b.max.x
        && query.min.y <= b.max.y
        && query.min.z <= b.max.z
}

/// A chunk's doodads in `query` (`0x7a50c0`): each one not visited yet this query and of a kind
/// `flags` asks for, whose bounds reach the query, adds its facets; a facet's id is the doodad's.
/// `visited` holds the defs met so far in the query (the stamp `def+0x2c` against `0xce04c4`).
pub fn chunk_doodads(
    doodads: &[Arc<Doodad>],
    query: &Bounds,
    flags: u32,
    visited: &mut Visited,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) {
    if flags & (DOODADS | ID_DOODADS) == 0 {
        return;
    }
    for d in doodads {
        let kinds = if d.id != 0 { ID_DOODADS } else { DOODADS };
        if flags & kinds == 0 {
            continue;
        }
        let bounds = match &d.pending {
            Some(b) => matrix::turned_box(&d.matrix, b),
            None => d.bounds,
        };
        // `0x7a5126` reads the stamp first; the box first answers the same, as one out of reach
        // adds nothing however many lists hold it, and only the few in reach are kept.
        if overlaps(query, &bounds) && visited.meet(Arc::as_ptr(d)) {
            if d.pending.is_some() {
                box_faces(&bounds, facets, ids);
            } else {
                // `0x7a4af0`: the model's facets, each with the doodad's id.
                let start = facets.len();
                model_facets(&d.model, query, &d.matrix, facets);
                ids.resize(start, 0);
                ids.resize(facets.len(), d.id);
            }
        }
    }
}

/// Which faces of `b` the point lies strictly outside: `1`/`2` below min x / above max x, `4`/`8`
/// for y, `0x10`/`0x20` for z; a NaN coordinate is inside (`0x82ed0f`).
fn outcode(b: &Bounds, p: Vec3) -> u32 {
    let axis = |v: f32, lo: f32, hi: f32, low_bit: u32| {
        if lo > v {
            low_bit
        } else if hi < v {
            low_bit << 1
        } else {
            0
        }
    };
    axis(p.x, b.min.x, b.max.x, 1)
        | axis(p.y, b.min.y, b.max.y, 4)
        | axis(p.z, b.min.z, b.max.z, 0x10)
}

/// The upper 3×3 of `m` with each row scaled to unit length, a row of squared length not above
/// [`ROW_EPSILON`] (or NaN) left as it is (`0x82ed94`).
fn unit_rows(m: &Matrix) -> [[f32; 3]; 3] {
    let mut r = [[0f32; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        *row = [m.rows[i][0], m.rows[i][1], m.rows[i][2]];
    }
    let sq = |v: f32| f64::from(v) * f64::from(v);
    // Each row sums its squares in its own order.
    let lengths = [
        (sq(r[0][1]) + sq(r[0][2])) + sq(r[0][0]),
        (sq(r[1][2]) + sq(r[1][1])) + sq(r[1][0]),
        (sq(r[2][2]) + sq(r[2][1])) + sq(r[2][0]),
    ];
    let eps = f64::from(ROW_EPSILON);
    for (row, len2) in r.iter_mut().zip(lengths) {
        if eps < len2 {
            let inv = 1.0 / len2.sqrt();
            for v in row.iter_mut() {
                *v = store(f64::from(*v) * inv);
            }
        }
    }
    r
}

/// A model's collision triangles through `m` that reach into `query`, appended to `facets`
/// (`0x82ec30`): every vertex through the matrix and outcoded, a triangle all of whose vertices
/// lie outside one face skipped, its normal turned by the unit rows and its plane through its
/// first vertex.
pub fn model_facets(model: &Model, query: &Bounds, m: &Matrix, facets: &mut Vec<Facet>) {
    MODEL_SCRATCH.with_borrow_mut(|(world, codes)| {
        world.clear();
        world.extend(model.vertices.iter().map(|&v| matrix::transform(v, m)));
        codes.clear();
        codes.extend(world.iter().map(|&v| outcode(query, v)));
        push_model_facets(model, world, codes, m, facets);
    });
}

thread_local! {
    /// [`model_facets`]' vertices through the matrix and their outcodes, reused across doodads.
    static MODEL_SCRATCH: std::cell::RefCell<(Vec<Vec3>, Vec<u32>)> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// [`model_facets`]' triangles over the transformed `world` vertices and their `codes`.
fn push_model_facets(
    model: &Model,
    world: &[Vec3],
    codes: &[u32],
    m: &Matrix,
    facets: &mut Vec<Facet>,
) {
    let r = unit_rows(m);
    let w = |i: usize, j: usize| f64::from(r[i][j]);
    for (n, t) in model.normals.iter().zip(model.indices.as_chunks::<3>().0) {
        let (a, b, c) = (usize::from(t[0]), usize::from(t[1]), usize::from(t[2]));
        if codes[a] & codes[b] & codes[c] != 0 {
            continue;
        }
        let v = [world[a], world[b], world[c]];
        let (x, y, z) = (f64::from(n.x), f64::from(n.y), f64::from(n.z));
        let nx = store((y * w(1, 0) + z * w(2, 0)) + x * w(0, 0));
        let ny = store((z * w(2, 1) + x * w(0, 1)) + y * w(1, 1));
        let nz = store((x * w(0, 2) + y * w(1, 2)) + z * w(2, 2));
        let p = v[0];
        let d = -((f64::from(p.z) * f64::from(nz) + f64::from(p.y) * f64::from(ny))
            + f64::from(p.x) * f64::from(nx));
        facets.push(Facet {
            plane: Plane::new(Vec3::new(nx, ny, nz), store(d)),
            v,
        });
    }
}

/// The plane through `a`, `b` and `c` (`0x7912c0`): the cross product of `b − a` and `c − a`,
/// scaled by `1/√` of its squared length, and `d` from the unrounded scaled normal.
pub fn plane_through(a: Vec3, b: Vec3, c: Vec3) -> Plane {
    let f = f64::from;
    let (cx, cy, cz) = (f(c.x) - f(a.x), f(c.y) - f(a.y), f(c.z) - f(a.z));
    let (bx, by, bz) = (f(b.x) - f(a.x), f(b.y) - f(a.y), f(b.z) - f(a.z));
    let nx = store(by * cz - bz * cy);
    let ny = store(bz * cx - cz * bx);
    let nz = store(cy * bx - cx * by);
    let r = 1.0 / ((f(nx) * f(nx) + f(ny) * f(ny)) + f(nz) * f(nz)).sqrt();
    let (sx, sy, sz) = (f(nx) * r, f(ny) * r, f(nz) * r);
    let d = -((sx * f(a.x) + sy * f(a.y)) + sz * f(a.z));
    Plane::new(Vec3::new(store(sx), store(sy), store(sz)), store(d))
}

/// A box's eight corners as `0x7a3e40` lays them out: the bottom face `(min x, max y)`,
/// `(max x, max y)`, `(max x, min y)`, `(min x, min y)`, then the top face in the same order.
fn corners(b: &Bounds) -> [Vec3; 8] {
    let (lo, hi) = (b.min, b.max);
    [
        Vec3::new(lo.x, hi.y, lo.z),
        Vec3::new(hi.x, hi.y, lo.z),
        Vec3::new(hi.x, lo.y, lo.z),
        Vec3::new(lo.x, lo.y, lo.z),
        Vec3::new(lo.x, hi.y, hi.z),
        Vec3::new(hi.x, hi.y, hi.z),
        Vec3::new(hi.x, lo.y, hi.z),
        Vec3::new(lo.x, lo.y, hi.z),
    ]
}

/// The box's six planes, each through three corners (`0x7a404d` on).
const BOX_PLANES: [[usize; 3]; 6] = [
    [0, 2, 3],
    [1, 6, 2],
    [4, 6, 5],
    [0, 7, 4],
    [0, 5, 1],
    [2, 7, 3],
];
/// The box's twelve triangles, two a plane in plane order.
const BOX_TRIANGLES: [[usize; 3]; 12] = [
    [0, 2, 3],
    [0, 1, 2],
    [1, 6, 2],
    [1, 5, 6],
    [4, 6, 5],
    [4, 7, 6],
    [0, 7, 4],
    [0, 3, 7],
    [0, 5, 1],
    [0, 4, 5],
    [2, 7, 3],
    [2, 6, 7],
];

/// The twelve triangles of box `b`'s faces, appended to `facets` with id 0 (`0x7a3e40`); none for
/// a box empty or NaN on any axis.
pub fn box_faces(b: &Bounds, facets: &mut Vec<Facet>, ids: &mut Vec<u64>) {
    if !(b.max.x > b.min.x && b.max.y > b.min.y && b.max.z > b.min.z) {
        return;
    }
    let start = facets.len();
    let v = corners(b);
    let planes = BOX_PLANES.map(|[a, b, c]| plane_through(v[a], v[b], v[c]));
    for (i, t) in BOX_TRIANGLES.iter().enumerate() {
        facets.push(Facet {
            plane: planes[i / 2],
            v: [v[t[0]], v[t[1]], v[t[2]]],
        });
    }
    ids.resize(start, 0);
    ids.resize(facets.len(), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_box() -> Bounds {
        Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0))
    }

    #[test]
    fn a_box_has_twelve_outward_faces() {
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        box_faces(&unit_box(), &mut f, &mut ids);
        assert_eq!((f.len(), ids.len()), (12, 12));
        let centre = Vec3::new(0.5, 0.5, 0.5);
        for x in &f {
            let p = x.plane;
            let side = p.n.x * centre.x + p.n.y * centre.y + p.n.z * centre.z + p.d;
            assert!(side < 0.0, "{p:?}");
            for v in x.v {
                assert!((p.n.x * v.x + p.n.y * v.y + p.n.z * v.z + p.d).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn an_empty_box_has_no_faces() {
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        let flat = Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0));
        box_faces(&flat, &mut f, &mut ids);
        assert!(f.is_empty() && ids.is_empty());
    }

    #[test]
    fn a_placement_maps_the_file_frame_onto_the_map() {
        let p = Placement {
            unique_id: 1,
            position: [100.0, 5.0, 200.0],
            rotation: [0.0, 0.0, 0.0],
            scale: 2048,
        };
        let m = placement_matrix(&p);
        let o = MAP_ORIGIN;
        assert_eq!(
            m.rows[3],
            [
                store(f64::from(o) - 200.0),
                store(f64::from(o) - 100.0),
                5.0,
                1.0
            ]
        );
        // The extra half turn about z, then twice the size.
        let q = matrix::transform(Vec3::new(1.0, 0.0, 0.0), &m);
        assert!((q.x - (m.rows[3][0] - 2.0)).abs() < 1e-3 && (q.y - m.rows[3][1]).abs() < 1e-3);
        assert_eq!(q.z, 5.0);
    }

    fn triangle_model() -> Model {
        Model {
            bounds: unit_box(),
            collision_box: unit_box(),
            vertices: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
            ],
            indices: vec![0, 1, 2],
            normals: vec![Vec3::new(0.0, 0.0, 1.0)],
        }
    }

    #[test]
    fn a_triangle_beyond_one_face_is_left_out_and_one_reaching_in_is_kept() {
        let model = triangle_model();
        let mut m = IDENTITY;
        matrix::resize(&mut m, 3.0);
        m.rows[3] = [10.0, 0.0, 2.0, 1.0];
        let mut f = Vec::new();
        let near = Bounds::new(Vec3::new(9.0, -1.0, 1.0), Vec3::new(11.0, 1.0, 3.0));
        model_facets(&model, &near, &m, &mut f);
        assert_eq!(f.len(), 1);
        // The scale is taken out of the normal; `d` puts the plane through the vertices.
        assert_eq!(f[0].plane, Plane::new(Vec3::new(0.0, 0.0, 1.0), -2.0));
        assert_eq!(f[0].v[1], Vec3::new(13.0, 0.0, 2.0));
        let above = Bounds::new(Vec3::new(9.0, -1.0, 2.5), Vec3::new(11.0, 1.0, 3.0));
        f.clear();
        model_facets(&model, &above, &m, &mut f);
        assert!(f.is_empty());
    }

    #[test]
    fn a_doodad_answers_once_a_query_and_only_to_its_kind() {
        let model = Arc::new(triangle_model());
        let place = Placement {
            unique_id: 7,
            position: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            scale: 1024,
        };
        let d = Arc::new(Doodad::new(&place, 0, model));
        let t = d.matrix.rows[3];
        let q = Bounds::new(
            Vec3::new(t[0] - 2.0, t[1] - 2.0, t[2] - 1.0),
            Vec3::new(t[0] + 2.0, t[1] + 2.0, t[2] + 1.0),
        );
        let (mut f, mut ids, mut seen) = (Vec::new(), Vec::new(), Visited::default());
        chunk_doodads(
            &[d.clone(), d.clone()],
            &q,
            ID_DOODADS,
            &mut seen,
            &mut f,
            &mut ids,
        );
        assert!(f.is_empty());
        chunk_doodads(&[d.clone(), d.clone()], &q, 1, &mut seen, &mut f, &mut ids);
        assert_eq!((f.len(), ids.as_slice()), (1, &[0][..]));
        chunk_doodads(&[d], &q, 1, &mut seen, &mut f, &mut ids);
        assert_eq!(f.len(), 1);
    }

    #[test]
    fn a_doodad_not_read_yet_answers_with_its_box() {
        let place = Placement {
            unique_id: 3,
            position: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            scale: 1024,
        };
        let mut d = Doodad::new(&place, 0, Arc::new(triangle_model()));
        d.pending = Some(unit_box());
        let t = d.matrix.rows[3];
        let q = Bounds::new(
            Vec3::new(t[0] - 2.0, t[1] - 2.0, t[2] - 1.0),
            Vec3::new(t[0] + 2.0, t[1] + 2.0, t[2] + 1.0),
        );
        let (mut f, mut ids, mut seen) = (Vec::new(), Vec::new(), Visited::default());
        chunk_doodads(&[Arc::new(d)], &q, 1, &mut seen, &mut f, &mut ids);
        assert_eq!((f.len(), ids.len()), (12, 12));
    }
}
