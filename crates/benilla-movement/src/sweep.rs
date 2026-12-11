//! Sweeping one face of the body against the world's facets: each facet that faces the move is
//! cut down to the part the face's swept prism can reach, and the distance along the move at
//! which the face first touches what is left is the contact.

use crate::math::{Facet, Plane, Vec3};
use crate::x87::store;

/// The most vertices a cut polygon holds: a triangle gains at most one per plane it is cut by.
pub const POLYGON_CAPACITY: usize = 15;

/// `1/720` yd, the band around a plane inside which a vertex counts as on it (`0xa37f14`).
pub(crate) const ON_PLANE: f32 = f32::from_bits(0x3ab6_0b61);
/// `−1/720` (`0xa37f18`).
const NEG_ON_PLANE: f32 = f32::from_bits(0xbab6_0b61);
/// `2^-22`, the move-to-normal cosine under which a distance is not divided by it (`0x9ea27c`).
const PARALLEL: f32 = f32::from_bits(0x3480_0000);
/// `−2^-20`: a vertex further behind the face than this is behind it (`0xa37f24`).
const BEHIND: f32 = f32::from_bits(0xb580_0000);
/// `−1/36` yd: after the cut, behind by more than this is truly behind (`0xa37f20`).
const DEEP_BEHIND: f32 = f32::from_bits(0xbce3_8e39);
/// `−1e-5`: a facet faces the move when `n·dir` is at most this (`0xa34eec`).
const FACING: f32 = f32::from_bits(0xb727_c5ac);

/// A convex polygon being cut: its vertices, and per vertex the plane that made it (`−1` for an
/// original vertex). 0xf4 bytes in the client: vertices, then tags, then the count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Polygon {
    pub v: [Vec3; POLYGON_CAPACITY],
    pub tag: [i32; POLYGON_CAPACITY],
    pub count: usize,
}

impl Default for Polygon {
    fn default() -> Self {
        Self {
            v: [Vec3::default(); POLYGON_CAPACITY],
            tag: [0; POLYGON_CAPACITY],
            count: 0,
        }
    }
}

impl Polygon {
    fn push(&mut self, tag: i32, v: Vec3) {
        self.tag[self.count] = tag;
        self.v[self.count] = v;
        self.count += 1;
    }
}

/// `n·p + d` in the order the clip's loops sum it: `(x·nx + z·nz) + y·ny`, then `d`.
#[inline]
fn plane_side(p: &Plane, v: Vec3) -> f64 {
    ((f64::from(v.x) * f64::from(p.n.x) + f64::from(v.z) * f64::from(p.n.z))
        + f64::from(v.y) * f64::from(p.n.y))
        + f64::from(p.d)
}

/// Cuts the polygon to the inside of `plane` (`0x75b710`), keeping vertices within 1/720 yd
/// outside it. A polygon all inside is left alone, one all outside is emptied, and one left with
/// fewer than three vertices is emptied. New vertices are tagged `plane_index`.
///
/// The extremes are kept unrounded on the stack while each vertex's depth is stored to `f32`, and
/// the edge tests read the stored depths. The binary builds each new vertex in the same stack
/// words as the later depths: one entering the plane over depths 9–11 (`0x75b951`), one leaving
/// it over depths 12–14 (`0x75ba2d`). The edges after it read those coordinates as depths, so a
/// polygon of ten or more vertices can keep vertices outside the plane.
pub fn trim_to_plane(polygon: &mut Polygon, plane_index: i32, plane: &Plane) {
    let n = polygon.count;
    let mut depth = [0.0f32; POLYGON_CAPACITY];
    let mut least = f64::from(f32::MAX);
    let mut most = f64::from(-f32::MAX);
    for (i, slot) in depth.iter_mut().enumerate().take(n) {
        let d = -plane_side(plane, polygon.v[i]);
        // `0x75b75c`, `0x75b76b`: a NaN depth moves neither extreme.
        if d < least {
            least = d;
        }
        if d > most {
            most = d;
        }
        *slot = store(d);
    }
    // `0x75b89a`: only a polygon whose shallowest vertex is above −1/720 is wholly inside.
    if f64::from(NEG_ON_PLANE) < least {
        return;
    }
    // `0x75b8ab`: and only one whose deepest is below 1/720 is wholly outside.
    if most < f64::from(ON_PLANE) {
        polygon.count = 0;
        return;
    }
    let source = *polygon;
    polygon.count = 0;
    let on = f64::from(ON_PLANE);
    let crossing = |prev: usize, cur: usize, dp: f64, dc: f64| {
        let (a, b) = (source.v[prev], source.v[cur]);
        let ex = f64::from(b.x) - f64::from(a.x);
        let ey = f64::from(b.y) - f64::from(a.y);
        let ez = f64::from(b.z) - f64::from(a.z);
        let t = dp / (dc - dp);
        Vec3::new(
            store(f64::from(a.x) - ex * t),
            store(f64::from(a.y) - ey * t),
            store(f64::from(a.z) - ez * t),
        )
    };
    let mut prev = n.wrapping_sub(1);
    for cur in 0..n {
        let (dp, dc) = (f64::from(depth[prev]), f64::from(depth[cur]));
        // `0x75b8fb`: the parity tests send a NaN depth down the not-below-zero arms.
        let prev_in = dp >= 0.0 || dp.is_nan();
        let cur_in = dc >= 0.0 || dc.is_nan();
        match (prev_in, cur_in) {
            (true, true) => polygon.push(source.tag[cur], source.v[cur]),
            (true, false) => {
                if dp > on {
                    let v = crossing(prev, cur, dp, dc);
                    depth[12..15].copy_from_slice(&[v.x, v.y, v.z]);
                    polygon.push(plane_index, v);
                }
            }
            (false, false) => {}
            (false, true) => {
                if dc > on {
                    let v = crossing(prev, cur, dp, dc);
                    depth[9..12].copy_from_slice(&[v.x, v.y, v.z]);
                    polygon.push(plane_index, v);
                }
                polygon.push(source.tag[cur], source.v[cur]);
            }
        }
        prev = cur;
    }
    if polygon.count < 3 {
        polygon.count = 0;
    }
}

/// The distance along `direction` at which `planes[plane_index]` first reaches the polygon
/// (`0x75c0b0`): each vertex's distance from the plane, divided by the move's cosine to it unless
/// the move runs nearly parallel, never below zero. A polygon wholly behind the plane is first cut
/// by the other eight planes and refused if what is left is still more than 1/36 yd behind.
/// Writes the distance and returns true only when it is less than `*distance`.
pub fn first_contact(
    polygon: &mut Polygon,
    planes: &[Plane; 9],
    plane_index: usize,
    distance: &mut f32,
    direction: Vec3,
) -> bool {
    let plane = &planes[plane_index];
    let (dx, dy, dz) = (
        f64::from(direction.x),
        f64::from(direction.y),
        f64::from(direction.z),
    );
    let (nx, ny, nz, pd) = (
        f64::from(plane.n.x),
        f64::from(plane.n.y),
        f64::from(plane.n.z),
        f64::from(plane.d),
    );
    let cosine = (dz * nz + dy * ny) + nx * dx;
    let parallel = cosine.abs() < f64::from(PARALLEL);
    let along = |v: Vec3| {
        let t = ((f64::from(v.z) * nz + f64::from(v.x) * nx) + f64::from(v.y) * ny) + pd;
        // `0x75c149`: a NaN cosine divides.
        if parallel {
            t
        } else {
            t / cosine
        }
    };
    let mut best = f64::from(*distance);
    let mut behind = true;
    for &v in &polygon.v[..polygon.count] {
        let t = along(v);
        if t < best {
            best = if t > 0.0 { t } else { 0.0 };
        }
        if t > f64::from(BEHIND) {
            behind = false;
        }
    }
    if behind {
        for (i, other) in planes.iter().enumerate() {
            if i == plane_index {
                continue;
            }
            trim_to_plane(polygon, i as i32, other);
            if polygon.count == 0 {
                return false;
            }
        }
        // The best distance comes back from its `f32` local after the calls (`0x75c38b`).
        best = f64::from(store(best));
        // `0x75c4d3`: only a vertex nearer than 1/36 yd behind counts; a NaN does not.
        if !polygon.v[..polygon.count]
            .iter()
            .any(|&v| along(v) > f64::from(DEEP_BEHIND))
        {
            return false;
        }
    }
    // `0x75c590`: C0 is set for a smaller distance and for NaN.
    if best < f64::from(*distance) || best.is_nan() {
        *distance = store(best);
        true
    } else {
        false
    }
}

/// Sweeps one face of the body along `direction` against `facets` (`0x75c5a0`). Each facet facing
/// the move is cut by `bounds` (the face's swept prism) and measured with [`first_contact`]; the
/// nearest contact at or under `*distance` wins, the later facet on a tie. Writes the distance and
/// the facet's index, and returns whether any facet was met.
pub fn sweep_face(
    facets: &[Facet],
    direction: Vec3,
    bounds: &[Plane],
    planes: &[Plane; 9],
    plane_index: usize,
    distance: &mut f32,
    facet_index: &mut usize,
) -> bool {
    let (dx, dy, dz) = (
        f64::from(direction.x),
        f64::from(direction.y),
        f64::from(direction.z),
    );
    let mut found = false;
    let mut polygon = Polygon::default();
    for (i, f) in facets.iter().enumerate() {
        let n = f.plane.n;
        let facing = (f64::from(n.z) * dz + f64::from(n.y) * dy) + f64::from(n.x) * dx;
        // `0x75c61f`: only a facet clearly not facing the move is passed; a NaN is measured.
        if facing > f64::from(FACING) {
            continue;
        }
        polygon.v[..3].copy_from_slice(&f.v);
        polygon.tag[..3].fill(-1);
        polygon.count = 3;
        for (j, bound) in bounds.iter().enumerate() {
            trim_to_plane(&mut polygon, j as i32, bound);
            if polygon.count == 0 {
                break;
            }
        }
        if polygon.count == 0 {
            continue;
        }
        let mut d = f32::MAX;
        if first_contact(&mut polygon, planes, plane_index, &mut d, direction) && d <= *distance {
            *distance = d;
            *facet_index = i;
            found = true;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::body_planes;

    fn square(z: f32) -> Polygon {
        let mut p = Polygon::default();
        for (x, y) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            p.push(-1, Vec3::new(x, y, z));
        }
        p
    }

    /// The plane `x ≤ c`, inside toward −x.
    fn x_at_most(c: f32) -> Plane {
        Plane::new(Vec3::new(1.0, 0.0, 0.0), -c)
    }

    /// A wall facing −x at `x = at`, spanning y and z widely.
    fn wall(at: f32) -> Facet {
        Facet {
            plane: Plane::new(Vec3::new(-1.0, 0.0, 0.0), at),
            v: [
                Vec3::new(at, -10.0, -10.0),
                Vec3::new(at, 10.0, -10.0),
                Vec3::new(at, 0.0, 10.0),
            ],
        }
    }

    #[test]
    fn a_polygon_inside_is_kept_and_one_outside_is_emptied() {
        let mut p = square(0.0);
        trim_to_plane(&mut p, 0, &x_at_most(5.0));
        assert_eq!(p, square(0.0));
        let mut p = square(0.0);
        trim_to_plane(&mut p, 0, &x_at_most(-5.0));
        assert_eq!(p.count, 0);
        // Within 1/720 yd outside still counts as inside.
        let mut p = square(0.0);
        trim_to_plane(&mut p, 0, &x_at_most(0.999));
        assert_eq!(p.count, 4);
    }

    #[test]
    fn a_cut_polygon_gains_tagged_vertices_on_the_plane() {
        let mut p = square(0.0);
        trim_to_plane(&mut p, 7, &x_at_most(0.5));
        assert_eq!(p.count, 4);
        let new: Vec<_> = (0..p.count).filter(|&i| p.tag[i] == 7).collect();
        assert_eq!(new.len(), 2);
        for i in new {
            assert_eq!(p.v[i].x, 0.5);
        }
        assert!(p.v[..p.count].iter().all(|v| v.x <= 0.5));
    }

    #[test]
    fn the_contact_is_the_distance_to_the_nearest_vertex_along_the_move() {
        // A body at the origin, radius 0.5; its +x side (plane 1) swept along +x to a wall at 5.
        let planes = body_planes(Vec3::default(), 2.0, 0.5);
        let mut d = 10.0;
        let mut index = usize::MAX;
        let dir = Vec3::new(1.0, 0.0, 0.0);
        let bounds: [Plane; 0] = [];
        assert!(sweep_face(
            &[wall(5.0)],
            dir,
            &bounds,
            &planes,
            1,
            &mut d,
            &mut index
        ));
        assert_eq!((d, index), (4.5, 0));
        // The nearest of several, and a later facet wins a tie.
        let mut d = 10.0;
        assert!(sweep_face(
            &[wall(7.0), wall(3.25), wall(5.0), wall(3.25)],
            dir,
            &bounds,
            &planes,
            1,
            &mut d,
            &mut index
        ));
        assert_eq!((d, index), (2.75, 3));
    }

    #[test]
    fn a_facet_out_of_reach_or_facing_away_leaves_the_distance() {
        let planes = body_planes(Vec3::default(), 2.0, 0.5);
        let dir = Vec3::new(1.0, 0.0, 0.0);
        let mut index = usize::MAX;
        let mut d = 10.0;
        assert!(!sweep_face(
            &[wall(12.0)],
            dir,
            &[],
            &planes,
            1,
            &mut d,
            &mut index
        ));
        assert_eq!(d, 10.0);
        let mut away = wall(5.0);
        away.plane.n.x = 1.0;
        assert!(!sweep_face(
            &[away],
            dir,
            &[],
            &planes,
            1,
            &mut d,
            &mut index
        ));
        // A bound that cuts the whole wall away leaves nothing to meet.
        let gone = [x_at_most(4.0)];
        assert!(!sweep_face(
            &[wall(5.0)],
            dir,
            &gone,
            &planes,
            1,
            &mut d,
            &mut index
        ));
        assert_eq!(index, usize::MAX);
    }

    #[test]
    fn a_wall_just_behind_the_face_is_met_at_zero_and_one_deeper_is_not_met() {
        let planes = body_planes(Vec3::default(), 2.0, 0.5);
        let dir = Vec3::new(1.0, 0.0, 0.0);
        let mut index = 0;
        // 0.01 yd behind the +x side: inside the 1/36 yd band, met at once.
        let mut d = 10.0;
        assert!(sweep_face(
            &[wall(0.49)],
            dir,
            &[],
            &planes,
            1,
            &mut d,
            &mut index
        ));
        assert_eq!(d, 0.0);
        // 0.1 yd behind: past the band, the face has already passed it.
        let mut d = 10.0;
        assert!(!sweep_face(
            &[wall(0.4)],
            dir,
            &[],
            &planes,
            1,
            &mut d,
            &mut index
        ));
        assert_eq!(d, 10.0);
    }
}
