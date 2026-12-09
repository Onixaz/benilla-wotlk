//! Tests a world facet answers: whether it is steep, whether a body may stand on it at a point,
//! and the prism of planes a triangle sweeps along an offset.

use crate::math::{Facet, Plane, Vec3};
use crate::x87::store;

/// `cos 50°`, the steepest face a body we control walks (`0xa37f0c`).
pub const WALKABLE_COS: f32 = f32::from_bits(0x3f24_8dbb);
/// `cos 80°`, the steepest face a unit the client does not control walks (`0xa37f10`).
pub const UNCONTROLLED_WALKABLE_COS: f32 = f32::from_bits(0x3e31_d0d4);
/// `1/12` yd: how far outside a facet's edges a point may stand and still be on it (`0xa37f38`).
const EDGE_SLACK: f32 = f32::from_bits(0x3daa_aaab);
/// `2^-20`, the squared length under which an edge normal is degenerate, and the distance from
/// `n.z = 1` under which a plane is level (`0x9f1224`).
pub const LENGTH_EPSILON: f32 = f32::from_bits(0x3580_0000);

/// Whether a face is too steep to be a floor: `|n.z| ≤ cos 50°`, overhangs included; a NaN
/// normal is not (`0x75d2d0`).
pub fn is_steep(f: &Facet) -> bool {
    let nz = f64::from(f.plane.n.z);
    let w = f64::from(WALKABLE_COS);
    // `0x75d2f3`: C0 is set for `w < n.z` and for NaN.
    if w < nz || nz.is_nan() {
        return false;
    }
    nz >= 0.0 || -nz <= w
}

/// Whether any plane is level, `|n.z − 1| < 2^-20`; a NaN never is (`0x75de40`).
pub fn has_level_plane(planes: &[Plane]) -> bool {
    planes
        .iter()
        .any(|p| (f64::from(p.n.z) - 1.0).abs() < f64::from(LENGTH_EPSILON))
}

/// The edge after each vertex and the vertex opposite each edge (`0x75bc50`'s tables).
const NEXT: [usize; 3] = [1, 2, 0];
const OPPOSITE: [usize; 3] = [2, 0, 1];

/// The planes of the prism a triangle sweeps along `offset` (`0x75bc50`): one plane per edge,
/// containing the edge and the offset and facing away from the third vertex, then the cap,
/// `normal` through the first vertex moved by the offset. False, with the edges before it
/// already written, at the first edge too short or parallel to the offset to have a normal.
///
/// The edge normal mixes stack and stored precision exactly as the binary does: each term reads
/// either the `f64` difference left on the stack or its `f32` copy in a local.
pub fn prism_planes(
    vertices: &[Vec3],
    indices: [u8; 3],
    normal: Vec3,
    offset: Vec3,
    planes: &mut [Plane; 4],
) -> bool {
    let at = |i: usize| vertices[usize::from(indices[i])];
    let (ox, oy, oz) = (
        f64::from(offset.x),
        f64::from(offset.y),
        f64::from(offset.z),
    );
    for i in 0..3 {
        let (a, b, c) = (at(i), at(NEXT[i]), at(OPPOSITE[i]));
        let (ax, ay, az) = (f64::from(a.x), f64::from(a.y), f64::from(a.z));
        // The offset as `(a + o) − a`, which the binary computes rather than reading `o`.
        let dx = (ox + ax) - ax;
        let dy = (ay + oy) - ay;
        let dz = (az + oz) - az;
        let dy32 = f64::from(store(dy));
        let ex32 = f64::from(store(f64::from(b.x) - ax));
        let ey = f64::from(b.y) - ay;
        let ey32 = f64::from(store(ey));
        let ez = f64::from(b.z) - az;
        let ez32 = f64::from(store(ez));
        let nx = ey * dz - dy * ez;
        let ny = ez32 * dx - dz * ex32;
        let nz = ex32 * dy32 - dx * ey32;
        let len_sq = (nz * nz + ny * ny) + nx * nx;
        // `0x75bd3f`: only a length below the floor fails; a NaN goes on.
        if f64::from(LENGTH_EPSILON) > len_sq {
            return false;
        }
        let scale = 1.0 / len_sq.sqrt();
        let (nx, ny, nz) = (nx * scale, ny * scale, nz * scale);
        let mut plane = Plane::new(
            Vec3::new(store(nx), store(ny), store(nz)),
            store(-((nz * az + ny * ay) + nx * ax)),
        );
        let toward_third =
            ((f64::from(c.y) - ay) * ny + (f64::from(c.z) - az) * nz) + (f64::from(c.x) - ax) * nx;
        if toward_third > 0.0 {
            plane = Plane::new(Vec3::new(-plane.n.x, -plane.n.y, -plane.n.z), -plane.d);
        }
        planes[i] = plane;
    }
    let base = at(0);
    let (px, py, pz) = (
        f64::from(base.x) + ox,
        f64::from(base.y) + oy,
        f64::from(base.z) + oz,
    );
    let (nx, ny, nz) = (
        f64::from(normal.x),
        f64::from(normal.y),
        f64::from(normal.z),
    );
    planes[3] = Plane::new(normal, store(-((pz * nz + py * ny) + px * nx)));
    true
}

/// Whether `point` stands over the facet: inside its three edges carried straight up, with 1/12 yd of
/// slack (`0x75d0a0`). A degenerate edge leaves its plane level, which every point passes.
pub fn covers(f: &Facet, point: Vec3) -> bool {
    let up = Vec3::new(0.0, 0.0, 1.0);
    let mut planes = [Plane::new(up, 0.0); 4];
    // The binary ignores whether the prism was built.
    prism_planes(&f.v, [0, 1, 2], f.plane.n, up, &mut planes);
    let (x, y, z) = (f64::from(point.x), f64::from(point.y), f64::from(point.z));
    planes[..3].iter().all(|p| {
        let s =
            ((f64::from(p.n.z) * z + f64::from(p.n.x) * x) + f64::from(p.n.y) * y) + f64::from(p.d);
        // `0x75d193`: only a distance past the slack refuses; equal and NaN pass.
        s <= f64::from(EDGE_SLACK) || s.is_nan()
    })
}

/// Whether a body at `position` moved by `delta` may stand on the facet: the face is a floor for
/// this unit (above `cos 50°` for one we control, `cos 80°` for others) and the moved point stands
/// over it (`0x75d340`). A NaN normal counts as a floor.
pub fn supports(f: &Facet, position: Vec3, delta: Vec3, locally_controlled: bool) -> bool {
    let point = Vec3::new(
        store(f64::from(position.x) + f64::from(delta.x)),
        store(f64::from(position.y) + f64::from(delta.y)),
        store(f64::from(position.z) + f64::from(delta.z)),
    );
    let floor = f64::from(if locally_controlled {
        WALKABLE_COS
    } else {
        UNCONTROLLED_WALKABLE_COS
    });
    let nz = f64::from(f.plane.n.z);
    (floor < nz || nz.is_nan()) && covers(f, point)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(nz: f32) -> Facet {
        let nx = (1.0 - nz * nz).max(0.0).sqrt();
        Facet {
            plane: Plane::new(Vec3::new(nx, 0.0, nz), 0.0),
            v: [Vec3::default(); 3],
        }
    }

    /// The triangle (0,0,0), (1,0,0), (0,1,0), level.
    fn floor() -> Facet {
        Facet {
            plane: Plane::new(Vec3::new(0.0, 0.0, 1.0), 0.0),
            v: [
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
            ],
        }
    }

    fn side(p: &Plane, q: Vec3) -> f64 {
        f64::from(p.n.x) * f64::from(q.x)
            + f64::from(p.n.y) * f64::from(q.y)
            + f64::from(p.n.z) * f64::from(q.z)
            + f64::from(p.d)
    }

    #[test]
    fn steep_is_within_fifty_degrees_of_vertical_either_way() {
        assert!(!is_steep(&face(0.9)));
        assert!(is_steep(&face(0.5)));
        assert!(is_steep(&face(0.0)));
        assert!(is_steep(&face(-0.5)));
        assert!(!is_steep(&face(-0.9)));
        assert!(!is_steep(&face(f32::NAN)));
        // Exactly at cos 50° on either side counts as steep.
        assert!(is_steep(&face(WALKABLE_COS)));
        assert!(is_steep(&face(-WALKABLE_COS)));
    }

    #[test]
    fn a_level_plane_is_within_two_to_the_minus_twenty_of_up() {
        let plane = |nz: f32| Plane::new(Vec3::new(0.0, 0.0, nz), 0.0);
        assert!(has_level_plane(&[plane(0.5), plane(1.0)]));
        assert!(has_level_plane(&[plane(1.0 + 4e-7)]));
        assert!(!has_level_plane(&[plane(1.0 + 1.2e-6)]));
        assert!(!has_level_plane(&[plane(f32::NAN)]));
        assert!(!has_level_plane(&[]));
    }

    #[test]
    fn the_prism_walls_face_out_and_the_cap_rides_the_offset() {
        let f = floor();
        let mut planes = [Plane::default(); 4];
        assert!(prism_planes(
            &f.v,
            [0, 1, 2],
            f.plane.n,
            Vec3::new(0.0, 0.0, 1.0),
            &mut planes
        ));
        let inside = Vec3::new(0.2, 0.2, 0.5);
        assert!(planes[..3].iter().all(|p| side(p, inside) < 0.0));
        assert!(planes[..3]
            .iter()
            .any(|p| side(p, Vec3::new(2.0, 2.0, 0.0)) > 0.0));
        // Each wall is vertical.
        assert!(planes[..3].iter().all(|p| p.n.z == 0.0));
        // The cap is the facet's normal through the moved first vertex, z = 1.
        assert_eq!(planes[3], Plane::new(Vec3::new(0.0, 0.0, 1.0), -1.0));
    }

    #[test]
    fn a_degenerate_edge_stops_the_prism_after_the_edges_before_it() {
        let v = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
        ];
        let marker = Plane::new(Vec3::new(9.0, 9.0, 9.0), 9.0);
        let mut planes = [marker; 4];
        let up = Vec3::new(0.0, 0.0, 1.0);
        assert!(!prism_planes(&v, [0, 1, 2], up, up, &mut planes));
        assert_ne!(planes[0], marker);
        assert_eq!(planes[1], marker);
        assert_eq!(planes[3], marker);
    }

    #[test]
    fn a_point_covers_the_facet_up_to_a_twelfth_of_a_yard_past_an_edge() {
        let f = floor();
        assert!(covers(&f, Vec3::new(0.2, 0.2, 0.0)));
        assert!(covers(&f, Vec3::new(0.2, -0.05, 0.0)));
        assert!(!covers(&f, Vec3::new(0.2, -0.2, 0.0)));
        // Height does not matter: the prism is vertical.
        assert!(covers(&f, Vec3::new(0.2, 0.2, 50.0)));
    }

    #[test]
    fn a_unit_we_do_not_control_stands_on_steeper_faces() {
        let mut f = floor();
        let z = Vec3::default();
        let at = Vec3::new(0.1, 0.1, 0.0);
        f.plane.n.z = 0.7;
        assert!(supports(&f, at, z, true));
        f.plane.n.z = 0.5;
        assert!(!supports(&f, at, z, true));
        assert!(supports(&f, at, z, false));
        f.plane.n.z = 0.1;
        assert!(!supports(&f, at, z, false));
        // The moved point decides: off the triangle is no support.
        f.plane.n.z = 1.0;
        assert!(!supports(&f, at, Vec3::new(2.0, 0.0, 0.0), true));
    }
}
