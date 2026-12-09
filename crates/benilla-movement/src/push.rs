//! Where a move goes once it meets a facet: up a face it can step up, sideways off a wall it is
//! walking into, or sideways off a face it is falling past.

use crate::block::MoveBlock;
use crate::body::BEVEL_HEIGHT_RATIO;
use crate::facet::{is_steep, LENGTH_EPSILON, WALKABLE_COS};
use crate::flags::SPLINE_ELEVATION;
use crate::math::{Facet, Plane, Vec3};
use crate::sweep::ON_PLANE;
use crate::x87::store;

/// `2^-22`: a squared length or cosine under this is no direction (`0x9ea27c`).
const TINY: f32 = f32::from_bits(0x3480_0000);
/// The bevels' `n.z`, `−0.4756366` (`0xa37f30`).
const BEVEL_NZ: f32 = f32::from_bits(0xbef3_86a4);
/// The scale that turns the sum of two adjacent bevel normals into a unit vector, `0.638556`
/// (`0xa37f5c`).
const BEVEL_PAIR_SCALE: f32 = f32::from_bits(0x3f23_7868);
/// The clearance a push keeps from the face, `0.001` yd (`0x9e1134`).
const CLEARANCE: f32 = f32::from_bits(0x3a83_126f);

/// The direction the body is pushed when only its bevels touch (`0x75de80`): one bevel's normal,
/// the unit bisector of two, one of three, or nothing for four. `None` for no planes, more than
/// four, or any plane not a bevel (its `n.z` within `2^-20` of the bevels', a NaN never).
///
/// For three planes the binary takes the bevel facing `±x` when exactly one does and otherwise the
/// first facing `±y`; with none facing `±y` it reads an index it never wrote, and this takes the
/// first plane.
pub fn bevel_normal(planes: &[Plane]) -> Option<Vec3> {
    let n = planes.len();
    if n == 0 || n > 4 {
        return None;
    }
    let eps = f64::from(LENGTH_EPSILON);
    // `0x75deba`: only a distance strictly inside the band; a NaN refuses.
    let bevel = |p: &Plane| (f64::from(p.n.z) - f64::from(BEVEL_NZ)).abs() < eps;
    if !planes.iter().all(bevel) {
        return None;
    }
    let flat = |v: f32| f64::from(v).abs() < eps;
    Some(match n {
        1 => planes[0].n,
        2 => {
            let k = f64::from(BEVEL_PAIR_SCALE);
            let (a, b) = (planes[0].n, planes[1].n);
            Vec3::new(
                store((f64::from(b.x) + f64::from(a.x)) * k),
                store((f64::from(b.y) + f64::from(a.y)) * k),
                store((f64::from(b.z) + f64::from(a.z)) * k),
            )
        }
        3 => {
            let (mut across_x, mut across_y) = ([0usize; 3], [0usize; 3]);
            let (mut nx, mut ny) = (0, 0);
            for (i, p) in planes.iter().enumerate() {
                if flat(p.n.y) {
                    across_x[nx] = i;
                    nx += 1;
                } else if flat(p.n.x) {
                    across_y[ny] = i;
                    ny += 1;
                }
            }
            planes[if nx == 1 { across_x[0] } else { across_y[0] }].n
        }
        _ => Vec3::default(),
    })
}

/// The move up a face the body can step up (`0x75e0c0`): the height that carries the remaining move
/// `dir · distance` over the face of normal `n`, as `(0·z, 0·z, z)`. With the bevels touching
/// (`bevel`, from [`bevel_normal`]) a face no flatter than 50° is climbed along the bevel
/// direction, reversed, unless that direction is nothing. The height is capped by what is left of
/// the step and bounded below by a step down; `distance` is scaled by the share of the move that
/// the cap allows. A climb under way that would go down stops: `distance` becomes 0 and the rest of
/// the step is climbed.
pub fn climb(
    b: &MoveBlock,
    locally_controlled: bool,
    dir: Vec3,
    distance: &mut f32,
    n: Vec3,
    bevel: Option<Vec3>,
) -> Vec3 {
    let tiny = f64::from(TINY);
    let mut n = n;
    if let Some(bn) = bevel {
        let (bx, by, bz) = (f64::from(bn.x), f64::from(bn.y), f64::from(bn.z));
        let len_sq = (bx * bx + by * by) + bz * bz;
        let nz = f64::from(n.z);
        // `0x75e105`: a face flatter than 50°, or a NaN one, keeps its own normal;
        // `0x75e116`: so does a bevel direction strictly shorter than the floor.
        let steep = !(nz > f64::from(WALKABLE_COS) || nz.is_nan());
        let short = len_sq.abs() < tiny;
        if steep && !short {
            n = Vec3::new(-bn.x, -bn.y, -bn.z);
        }
    }
    let (nx, ny, nz) = (f64::from(n.x), f64::from(n.y), f64::from(n.z));
    let against = ((-ny * f64::from(dir.y) + -nz * f64::from(dir.z)) + -nx * f64::from(dir.x))
        * f64::from(*distance);
    // `0x75e17d`, `0x75e198`: a face within `2^-22` of vertical gives an endless height, down
    // only when the move is strictly into it.
    let up = if nz.abs() < tiny {
        if against < 0.0 {
            f64::from(-f32::MAX)
        } else {
            f64::from(f32::MAX)
        }
    } else {
        against / nz
    };
    let up32 = f64::from(store(up));
    // `0x75e1bb`: the unrounded height is tested.
    let z = if b.flags & SPLINE_ELEVATION != 0 && up < 0.0 {
        *distance = 0.0;
        b.climb_left(locally_controlled)
    } else {
        let left = b.climb_left(locally_controlled);
        // `0x75e1dd`: only a step left strictly under the height caps it.
        if left < up32 {
            *distance = store(left * (f64::from(*distance) / up32));
            left
        } else {
            let step = b.climb_height(locally_controlled);
            // `0x75e209`: only a height strictly below a step down is bounded.
            if up32 < -step {
                *distance = store(-(step * (f64::from(*distance) / up32)));
                -step
            } else {
                up32
            }
        }
    };
    Vec3::new(store(0.0 * z), store(0.0 * z), store(z))
}

/// The push sideways off a wall the move `dir · remaining` runs into (`0x75e250`): along the
/// wall normal's horizontal part, far enough to undo the move's way into the wall plus 0.001 yd,
/// then cut so the horizontal move plus the push is no longer than `reach`. A face turned down
/// and flatter than 50° pushes nothing. `z` is always 0.
pub fn slide(dir: Vec3, remaining: f32, reach: f32, n: Vec3) -> Vec3 {
    let (nx, ny, nz) = (f64::from(n.x), f64::from(n.y), f64::from(n.z));
    // `0x75e264`, `0x75e287`: a ceiling flatter than 50°.
    if nz < 0.0 && -nz > f64::from(WALKABLE_COS) {
        return Vec3::default();
    }
    let (ax, ay) = flat_unit(n);
    let remaining = f64::from(remaining);
    let against =
        ((-ny * f64::from(dir.y) + -nz * f64::from(dir.z)) + -nx * f64::from(dir.x)) * remaining;
    let t = push_length(n, ax, ay, against);
    let mut x = store(ax * t);
    let mut y = store(ay * t);
    let (mx, my) = (f64::from(dir.x) * remaining, remaining * f64::from(dir.y));
    let (sx, sy) = (mx + f64::from(x), my + f64::from(y));
    let len_sq = sy * sy + sx * sx;
    let reach = f64::from(reach);
    // `0x75e37d`: only a total strictly longer than the reach is cut; a NaN is not.
    if reach * reach < len_sq {
        let k = reach / len_sq.sqrt();
        x = store(sx * k - mx);
        y = store(sy * k - my);
    }
    Vec3::new(x, y, 0.0)
}

/// The push sideways off a face the falling body met after moving `moved` of `total` along `dir`
/// (`0x75e9c0`): away from the face, along the horizontal part of a steep face's push normal
/// ([`steep_slide_normal`]) or of the normal off the facet's nearest edge ([`edge_away`]), far
/// enough to undo the rest of the fall's way into it plus 0.001 yd. Only `x` and `y`.
pub fn fall_slide(
    b: &MoveBlock,
    dir: Vec3,
    moved: f32,
    total: f32,
    f: &Facet,
    planes: &[Plane],
) -> [f32; 2] {
    let n = if is_steep(f) {
        steep_slide_normal(b, f, planes)
    } else {
        let m = f64::from(moved);
        let at = Vec3::new(
            store(f64::from(dir.x) * m + f64::from(b.position.x)),
            store(f64::from(dir.y) * m + f64::from(b.position.y)),
            store(m * f64::from(dir.z) + f64::from(b.position.z)),
        );
        edge_away(f, at, dir)
    };
    let (nx, ny, nz) = (f64::from(n.x), f64::from(n.y), f64::from(n.z));
    let (ax, ay) = flat_unit(n);
    let against = ((-ny * f64::from(dir.y) + -nz * f64::from(dir.z)) + -nx * f64::from(dir.x))
        * (f64::from(total) - f64::from(moved));
    let t = push_length(n, ax, ay, against);
    [store(ax * t), store(ay * t)]
}

/// `n`'s horizontal part, normalized unless its squared length is at most `2^-22` (a NaN too).
/// Kept unrounded, as the binary keeps it on the stack.
fn flat_unit(n: Vec3) -> (f64, f64) {
    let (x, y) = (f64::from(n.x), f64::from(n.y));
    let len_sq = y * y + x * x;
    // `0x75e2c3`, `0x75ea70`: only a length strictly over the floor.
    if f64::from(TINY) < len_sq {
        let inv = 1.0 / len_sq.sqrt();
        (x * inv, y * inv)
    } else {
        (x, y)
    }
}

/// How far along the unit `(ax, ay)` to push to undo `against` of a move into the face of normal
/// `n`, plus the clearance: divided by the push's cosine to the face unless that is under `2^-22`.
fn push_length(n: Vec3, ax: f64, ay: f64, against: f64) -> f64 {
    let cosine = (f64::from(n.y) * ay + f64::from(n.x) * ax) + f64::from(n.z) * 0.0;
    // `0x75e328`, `0x75ead4`: a NaN cosine divides.
    let t = if cosine.abs() < f64::from(TINY) {
        against
    } else {
        against / cosine
    };
    t + f64::from(CLEARANCE)
}

/// The normal a steep face pushes the falling body along (`0x75e760`). Touching it with exactly
/// two body planes whose crease leans out of the level, is not parallel to the face and (unless it
/// is vertical) does not run through the body's foot or low corners on the face's plane, the push
/// is the level direction across the crease at the facet edge nearest it, turned away from the
/// first plane; the first plane's normal, reversed, when that direction is nothing. Otherwise the
/// facet's own normal. With one plane the binary asks `0x75d890`, which tests `|a|·|b| < 0` and so
/// never holds; that branch is left out.
pub fn steep_slide_normal(b: &MoveBlock, f: &Facet, planes: &[Plane]) -> Vec3 {
    if let [p0, p1] = planes {
        if let Some(n) = crease_push(b, f, p0, p1) {
            return n;
        }
    }
    f.plane.n
}

/// The two-plane push of [`steep_slide_normal`], `None` where it falls back to the facet normal.
fn crease_push(b: &MoveBlock, f: &Facet, p0: &Plane, p1: &Plane) -> Option<Vec3> {
    let (ax, ay, az) = (f64::from(p0.n.x), f64::from(p0.n.y), f64::from(p0.n.z));
    let (bx, by, bz) = (f64::from(p1.n.x), f64::from(p1.n.y), f64::from(p1.n.z));
    let cx = bz * ay - az * by;
    let cy = bx * az - ax * bz;
    let cz = ax * by - bx * ay;
    let inv = 1.0 / ((cy * cy + cx * cx) + cz * cz).sqrt();
    let (ex, ey, ez) = (cx * inv, cy * inv, cz * inv);
    let crease = Vec3::new(store(ex), store(ey), store(ez));
    let eps = f64::from(LENGTH_EPSILON);
    // `0x75e7e9`: a crease strictly within `2^-20` of level; the unrounded `z` is tested.
    if ez.abs() < eps {
        return None;
    }
    let fnorm = f.plane.n;
    let along_face =
        store((ey * f64::from(fnorm.y) + ez * f64::from(fnorm.z)) + ex * f64::from(fnorm.x));
    // `0x6e9320`: a crease strictly within `2^-20` of the face's plane.
    if (f64::from(along_face) - 0.0).abs() < eps {
        return None;
    }
    // `0x75e83e`: a crease not within `2^-20` of vertical asks whether the body's low points lie
    // on the face's plane.
    let vertical = (f64::from(crease.z) - 1.0).abs() < eps;
    if !vertical && low_corner_on(b, &f.plane) {
        return None;
    }
    let point = three_plane_point(&f.plane, p0, p1);
    let edge = nearest_edge(f, crease, point);
    let v = cross3(crease, edge);
    let (vx, vy, vz) = (f64::from(v.x), f64::from(v.y), f64::from(v.z));
    let len = store(((vy * vy + vz * vz) + vx * vx).sqrt());
    // `0x482890`: a length strictly within `2^-22` of zero.
    if (f64::from(len) - 0.0).abs() < f64::from(TINY) {
        return Some(Vec3::new(-p0.n.x, -p0.n.y, -p0.n.z));
    }
    let inv = 1.0 / f64::from(len);
    let v = Vec3::new(store(vx * inv), store(inv * vy), store(inv * vz));
    let facing = (ax * f64::from(v.x) + f64::from(v.y) * ay) + az * f64::from(v.z);
    // `0x75e902`: only a direction strictly along the first plane is turned; a NaN is kept.
    Some(if facing > 0.0 {
        Vec3::new(-v.x, -v.y, -v.z)
    } else {
        v
    })
}

/// Whether the body's foot or one of its four low corners lies within 1/720 yd of `plane`
/// (`0x75d740`). A NaN distance does not.
fn low_corner_on(b: &MoveBlock, plane: &Plane) -> bool {
    let (px, py, pz) = (
        f64::from(b.position.x),
        f64::from(b.position.y),
        f64::from(b.position.z),
    );
    let r = f64::from(b.collision_radius);
    let low = store(pz + r * f64::from(BEVEL_HEIGHT_RATIO));
    let (x0, x1) = (store(px - r), store(r + px));
    let (y0, y1) = (store(py - r), store(r + py));
    let points = [
        b.position,
        Vec3::new(x1, y1, low),
        Vec3::new(x0, y1, low),
        Vec3::new(x1, y0, low),
        Vec3::new(x0, y0, low),
    ];
    points.iter().any(|p| {
        let s = ((f64::from(p.x) * f64::from(plane.n.x) + f64::from(p.z) * f64::from(plane.n.z))
            + f64::from(p.y) * f64::from(plane.n.y))
            + f64::from(plane.d);
        s.abs() < f64::from(ON_PLANE)
    })
}

/// The point where three planes meet (`0x75d680`): the rows are the normals, solved by the
/// inverse built from the adjugate over the determinant, each rounded to `f32` as the binary
/// stores its matrices.
fn three_plane_point(a: &Plane, b: &Plane, c: &Plane) -> Vec3 {
    let m = [
        a.n.x, a.n.y, a.n.z, b.n.x, b.n.y, b.n.z, c.n.x, c.n.y, c.n.z,
    ];
    let rhs = [-a.d, -b.d, -c.d].map(f64::from);
    let inv = inverse3(&m, store(det3(&m))).map(f64::from);
    Vec3::new(
        store((inv[1] * rhs[1] + inv[2] * rhs[2]) + inv[0] * rhs[0]),
        store((inv[5] * rhs[2] + inv[4] * rhs[1]) + inv[3] * rhs[0]),
        store((inv[7] * rhs[1] + inv[8] * rhs[2]) + inv[6] * rhs[0]),
    )
}

/// A 3×3 determinant, row-major, in the binary's order of products and sums (`0x4c51f0`).
fn det3(m: &[f32; 9]) -> f64 {
    let e = |i: usize| f64::from(m[i]);
    let t = |a: usize, b: usize, c: usize| (e(a) * e(b)) * e(c);
    ((((t(6, 1, 5) + t(2, 3, 7)) + t(8, 0, 4)) - t(6, 2, 4)) - t(8, 1, 3)) - t(0, 7, 5)
}

/// The inverse of a 3×3 matrix with determinant `det`: its adjugate, each entry stored to `f32`,
/// times `1/det` stored to `f32` (`0x4c54e0`, the adjugate `0x4c5430`).
fn inverse3(m: &[f32; 9], det: f32) -> [f32; 9] {
    let e = |i: usize| f64::from(m[i]);
    let minor = |a: usize, b: usize, c: usize, d: usize| e(a) * e(b) - e(c) * e(d);
    let adj = [
        store(minor(4, 8, 7, 5)),
        store(-minor(8, 1, 7, 2)),
        store(minor(5, 1, 4, 2)),
        store(-minor(3, 8, 5, 6)),
        store(minor(0, 8, 6, 2)),
        store(-minor(5, 0, 3, 2)),
        store(minor(7, 3, 4, 6)),
        store(-minor(7, 0, 6, 1)),
        store(minor(4, 0, 3, 1)),
    ];
    let scale = f64::from(store(1.0 / f64::from(det)));
    adj.map(|a| store(f64::from(a) * scale))
}

/// `a × b`, each component stored to `f32` (`0x5fec70`).
fn cross3(a: Vec3, b: Vec3) -> Vec3 {
    let (ax, ay, az) = (f64::from(a.x), f64::from(a.y), f64::from(a.z));
    let (bx, by, bz) = (f64::from(b.x), f64::from(b.y), f64::from(b.z));
    Vec3::new(
        store(bz * ay - az * by),
        store(az * bx - bz * ax),
        store(by * ax - bx * ay),
    )
}

/// The unit direction of the facet edge nearest the line through `point` along `line`
/// (`0x75d4b0`): for an edge parallel to the line (cosine within `2^-20` of 1), the squared
/// distance from its start to the line; otherwise the square of its start's distance to the plane
/// through the line that the edge and line span. An edge under `2^-22` long is skipped; zero when
/// every edge is.
fn nearest_edge(f: &Facet, line: Vec3, point: Vec3) -> Vec3 {
    let (lx, ly, lz) = (f64::from(line.x), f64::from(line.y), f64::from(line.z));
    let (px, py, pz) = (f64::from(point.x), f64::from(point.y), f64::from(point.z));
    let mut best = f32::MAX;
    let mut out = Vec3::default();
    for i in 0..3 {
        let (v, w) = (f.v[i], f.v[(i + 1) % 3]);
        let (vx, vy, vz) = (f64::from(v.x), f64::from(v.y), f64::from(v.z));
        let (dx, dy, dz) = (
            vx - f64::from(w.x),
            vy - f64::from(w.y),
            vz - f64::from(w.z),
        );
        let len = ((dz * dz + dy * dy) + dx * dx).sqrt();
        // `0x75d543`: only an edge strictly shorter than the floor is skipped.
        if len.abs() < f64::from(TINY) {
            continue;
        }
        let inv = 1.0 / len;
        let (ux, uy, uz) = (dx * inv, dy * inv, inv * dz);
        let cosine = (lz * uz + ly * uy) + lx * ux;
        let dist_sq = if (cosine - 1.0).abs() < f64::from(LENGTH_EPSILON) {
            let (ax, ay, az) = (vx - px, vy - py, vz - pz);
            let t = (ay * ly + az * lz) + ax * lx;
            let rx = vx - (lx * t + px);
            let ry = vy - (ly * t + py);
            let rz = vz - (t * lz + pz);
            (rz * rz + ry * ry) + rx * rx
        } else {
            let n1 = lz * uy - ly * uz;
            let n2 = lx * uz - lz * ux;
            let n3 = ly * ux - lx * uy;
            let d = -((pz * n3 + py * n2) + px * n1);
            let s = ((n1 * vx + n2 * vy) + n3 * vz) + d;
            s * s
        };
        // `0x75d637`: only a strictly nearer edge; a NaN is not.
        if f64::from(best) > dist_sq {
            best = store(dist_sq);
            out = Vec3::new(store(ux), store(uy), store(uz));
        }
    }
    out
}

/// The push off the facet edge nearest `point` (`0x75db00`): the level-to-the-face direction
/// across that edge, `edge × n`, turned to face along `dir`. Each edge is normalized unless its
/// squared length is at most `2^-22`; the first stays unrounded on the stack, a later one that is
/// strictly nearer replaces it with its stored `f32` copy, and the third edge is built from its
/// `x` on the stack and its `y`, `z` from their stored copies.
pub fn edge_away(f: &Facet, point: Vec3, dir: Vec3) -> Vec3 {
    let tiny = f64::from(TINY);
    let (qx, qy, qz) = (f64::from(point.x), f64::from(point.y), f64::from(point.z));
    let [v0, v1, v2] =
        f.v.map(|v| [f64::from(v.x), f64::from(v.y), f64::from(v.z)]);
    // `point`'s offset from the point `t` along `e` from `start`.
    let off_line = |start: [f64; 3], e: [f64; 3], t: f64| {
        let rx = qx - (e[0] * t + start[0]);
        let ry = qy - (e[1] * t + start[1]);
        let rz = qz - (e[2] * t + start[2]);
        (rx, ry, rz)
    };

    // Edge 0, `v1 − v0`.
    let mut e0 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
    let len_sq = (e0[1] * e0[1] + e0[2] * e0[2]) + e0[0] * e0[0];
    if tiny < len_sq {
        let inv = 1.0 / len_sq.sqrt();
        e0 = [e0[0] * inv, e0[1] * inv, e0[2] * inv];
    }
    let (ax, ay, az) = (qx - v0[0], qy - v0[1], qz - v0[2]);
    let t = (az * e0[2] + ay * e0[1]) + ax * e0[0];
    let (rx, ry, rz) = off_line(v0, e0, t);
    let mut best = store((ry * ry + rz * rz) + rx * rx);
    let mut edge = e0;

    // Edge 1, `v2 − v1`.
    let mut e1 = [v2[0] - v1[0], v2[1] - v1[1], v2[2] - v1[2]];
    let len_sq = (e1[2] * e1[2] + e1[1] * e1[1]) + e1[0] * e1[0];
    if tiny < len_sq {
        let inv = 1.0 / len_sq.sqrt();
        e1 = [e1[0] * inv, e1[1] * inv, inv * e1[2]];
    }
    let e1_32 = e1.map(|c| f64::from(store(c)));
    let ax = f64::from(store(qx - v1[0]));
    let (ay, az) = (qy - v1[1], qz - v1[2]);
    let t = (az * e1[2] + ay * e1[1]) + ax * e1[0];
    let (rx, ry, rz) = off_line(v1, e1, t);
    let d1 = (rz * rz + ry * ry) + rx * rx;
    // `0x75dc7c`: only a strictly nearer edge; a NaN is not.
    if f64::from(best) > d1 {
        best = store(d1);
        edge = e1_32;
    }

    // Edge 2, `v0 − v2`.
    let e2 = [v0[0] - v2[0], v0[1] - v2[1], v0[2] - v2[2]];
    let e2_32 = e2.map(|c| f64::from(store(c)));
    let len_sq = (e2[1] * e2[1] + e2[2] * e2[2]) + e2[0] * e2[0];
    let e2 = if tiny < len_sq {
        let inv = 1.0 / len_sq.sqrt();
        [e2[0] * inv, e2_32[1] * inv, inv * e2_32[2]]
    } else {
        e2_32
    };
    let e2_32 = e2.map(|c| f64::from(store(c)));
    let ax = f64::from(store(qx - v2[0]));
    let (ay, az) = (qy - v2[1], qz - v2[2]);
    let t = (az * e2[2] + ay * e2[1]) + ax * e2[0];
    let (rx, ry, rz) = off_line(v2, e2, t);
    let d2 = (rz * rz + ry * ry) + rx * rx;
    // `0x75dd8b`: only a strictly nearer edge; a NaN is not.
    if d2 < f64::from(best) {
        edge = e2_32;
    }

    let [ex, ey, ez] = edge;
    let (nx, ny, nz) = (
        f64::from(f.plane.n.x),
        f64::from(f.plane.n.y),
        f64::from(f.plane.n.z),
    );
    let ox = nz * ey - ny * ez;
    let oy = ez * nx - nz * ex;
    let oz = ex * ny - ey * nx;
    let along = (f64::from(dir.z) * oz + f64::from(dir.y) * oy) + ox * f64::from(dir.x);
    // `0x75ddff`: only a push strictly against the move is turned.
    if along < 0.0 {
        Vec3::new(store(-ox), store(-oy), store(-oz))
    } else {
        Vec3::new(store(ox), store(oy), store(oz))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bevel(nx: f32, ny: f32) -> Plane {
        Plane::new(Vec3::new(nx, ny, BEVEL_NZ), 0.0)
    }

    const K: f32 = 0.879_641_9;

    #[test]
    fn bevels_push_along_their_own_bisector() {
        assert_eq!(bevel_normal(&[]), None);
        let one = bevel(K, 0.0);
        assert_eq!(bevel_normal(&[one]), Some(one.n));
        let two = bevel_normal(&[bevel(K, 0.0), bevel(0.0, K)]).unwrap();
        assert!((two.x - two.y).abs() < 1e-7 && two.x > 0.0);
        let three = bevel_normal(&[bevel(K, 0.0), bevel(0.0, K), bevel(0.0, -K)]).unwrap();
        assert_eq!(three, bevel(K, 0.0).n);
        let four = [bevel(K, 0.0), bevel(-K, 0.0), bevel(0.0, K), bevel(0.0, -K)];
        assert_eq!(bevel_normal(&four), Some(Vec3::default()));
        // A side face is not a bevel.
        let side = Plane::new(Vec3::new(1.0, 0.0, 0.0), 0.0);
        assert_eq!(bevel_normal(&[one, side]), None);
    }

    fn mover(flags: u32) -> MoveBlock {
        MoveBlock {
            flags,
            collision_radius: 0.5,
            collision_height: 2.0,
            step_height: 1.0,
            ..MoveBlock::default()
        }
    }

    #[test]
    fn a_ramp_is_climbed_by_its_rise_over_the_move() {
        // A 45° ramp facing −x, moving +x by 0.5: rise 0.5.
        let n = Vec3::new(
            -std::f32::consts::FRAC_1_SQRT_2,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
        );
        let mut d = 0.5;
        let up = climb(&mover(0), true, Vec3::new(1.0, 0.0, 0.0), &mut d, n, None);
        assert!((up.z - 0.5).abs() < 1e-6, "{up:?}");
        assert_eq!(d, 0.5);
        // A step higher than the step height is capped, and the distance scaled to match.
        let mut d = 4.0;
        let up = climb(&mover(0), true, Vec3::new(1.0, 0.0, 0.0), &mut d, n, None);
        assert_eq!(up.z, 1.0);
        assert!((d - 1.0).abs() < 1e-6);
        // A unit the client does not control climbs 2 yd.
        let mut d = 4.0;
        let up = climb(&mover(0), false, Vec3::new(1.0, 0.0, 0.0), &mut d, n, None);
        assert_eq!(up.z, 2.0);
    }

    #[test]
    fn a_climb_that_would_go_down_stops_at_what_is_left() {
        let mut b = mover(SPLINE_ELEVATION);
        b.position.z = 0.25;
        let n = Vec3::new(
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
        );
        let mut d = 0.5;
        let up = climb(&b, true, Vec3::new(1.0, 0.0, 0.0), &mut d, n, None);
        assert_eq!((up.z, d), (0.75, 0.0));
    }

    #[test]
    fn a_wall_pushes_out_by_the_way_in_and_a_ceiling_by_nothing() {
        let n = Vec3::new(-1.0, 0.0, 0.0);
        let dir = Vec3::new(
            std::f32::consts::FRAC_1_SQRT_2,
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
        );
        let p = slide(dir, 1.0, 10.0, n);
        assert!(
            (p.x + std::f32::consts::FRAC_1_SQRT_2 + 0.001).abs() < 1e-6,
            "{p:?}"
        );
        assert_eq!((p.y, p.z), (0.0, 0.0));
        let ceiling = Vec3::new(0.0, 0.0, -1.0);
        assert_eq!(slide(dir, 1.0, 10.0, ceiling), Vec3::default());
        // A short reach cuts the push so the whole move stays within it.
        let p = slide(dir, 1.0, 0.5, n);
        let (sx, sy) = (dir.x + p.x, dir.y + p.y);
        assert!(((sx * sx + sy * sy).sqrt() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn three_planes_meet_at_their_common_point() {
        let p = three_plane_point(
            &Plane::new(Vec3::new(1.0, 0.0, 0.0), -1.0),
            &Plane::new(Vec3::new(0.0, 1.0, 0.0), -2.0),
            &Plane::new(Vec3::new(0.0, 0.0, 1.0), -3.0),
        );
        assert_eq!(p, Vec3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn the_edge_push_lies_in_the_face_across_the_nearest_edge() {
        let f = Facet {
            plane: Plane::new(Vec3::new(0.0, 0.0, 1.0), 0.0),
            v: [
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(4.0, 0.0, 0.0),
                Vec3::new(0.0, 4.0, 0.0),
            ],
        };
        // Nearest the first edge, along y = 0; the push turns to face the move.
        let p = edge_away(&f, Vec3::new(2.0, 0.1, 0.0), Vec3::new(0.0, -1.0, -1.0));
        assert_eq!(p, Vec3::new(0.0, -1.0, 0.0));
        let p = edge_away(&f, Vec3::new(2.0, 0.1, 0.0), Vec3::new(0.0, 1.0, -1.0));
        assert_eq!(p, Vec3::new(0.0, 1.0, 0.0));
    }
}
