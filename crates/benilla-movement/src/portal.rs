//! A WMO's portals as a ray that looks for a floor meets them (`0x7af520`).

/// A ray this near parallel to a portal's plane, by the cosine, crosses it only through [`SNAP`]
/// (`0xa41d28`, a double).
const PARALLEL: f64 = 1.0e-4;
/// A ray that starts this near a portal's plane, in yards, crosses it at its start (`0x9e3004`).
pub const SNAP: f32 = 0.1;

/// A portal: its plane (MOPT, `n·p + d`) and its corners (MOPV).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Portal {
    pub plane: [f32; 4],
    pub corners: Vec<[f32; 3]>,
}

/// A WMO root's portals (`mapObj+0x138`) and the groups' references to them (MOPR, `+0x13c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Portals {
    pub all: Vec<Portal>,
    pub refs: Vec<PortalRef>,
}

/// One reference: a portal out of the group that holds it, the group behind it, and MOPR's sign
/// for the portal's plane (`ref+0x4`), which tells the two groups apart by the side a point lies on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortalRef {
    pub portal: u16,
    pub group: u16,
    pub side: i16,
}

/// How far from `from` along the unit vector `dir` a portal of this plane and these corners is
/// crossed (`0x982fb0`, inside the outline by `0x9830d0`), at the start within `snap` yards of the
/// plane. `None` behind the start.
///
/// 12340 keeps the x87 unit at 53 bits (its graphics device is made with `FPU_PRESERVE`,
/// `0x68f4d4`), so the sums, the division and the point's products are a double's, in its order;
/// only the distance and the point are stored as floats, for the caller and the outline test.
pub fn crossing(
    plane: [f32; 4],
    corners: &[[f32; 3]],
    from: [f32; 3],
    dir: [f32; 3],
    snap: f32,
) -> Option<f32> {
    let [nx, ny, nz, d] = plane.map(f64::from);
    let ([sx, sy, sz], [dx, dy, dz]) = (from.map(f64::from), dir.map(f64::from));
    let snap = f64::from(snap);
    let toward = dy * ny + dz * nz + nx * dx;
    let at = if toward.abs() < PARALLEL {
        if (sy * ny + sz * nz + sx * nx + d).abs() >= snap {
            return None;
        }
        0.0
    } else {
        let off = sx * nx + sz * nz + sy * ny + d;
        if off.abs() < snap {
            0.0
        } else {
            -(off / toward)
        }
    };
    let p = [(sx, dx), (sy, dy), (sz, dz)].map(|(s, d)| (at * d + s) as f32);
    let at = at as f32;
    (at >= 0.0 && holds(corners, plane, p)).then_some(at)
}

/// Whether a portal's outline holds a point on or near its plane (`0x9830d0`): its edges are
/// counted in the two axes left once the normal's largest one is dropped. A door's frame and the
/// floor under it have points on the outline itself, so which axis is dropped and which comparisons
/// take an equal value are the reference's: on a door across x the lintel and the posts are in and
/// the sill is out. Its differences and products are a double's, as on 12340's 53-bit x87 unit
/// (see [`crossing`]): on a slanted edge a float's rounding answers the other way.
pub fn holds(corners: &[[f32; 3]], plane: [f32; 4], p: [f32; 3]) -> bool {
    let (u, v) = KEPT_AXES[dropped_axis(plane)];
    let Some(mut prev) = corners.last() else {
        return false;
    };
    let mut prev_over = prev[v] >= p[v];
    let mut inside = false;
    for cur in corners {
        let over = cur[v] >= p[v];
        if over != prev_over && crosses(cur, prev, p, (u, v)) == over {
            inside = !inside;
        }
        (prev, prev_over) = (cur, over);
    }
    inside
}

/// The product test of an edge from `prev` to `cur` that straddles `p` along `v` (`0x9831a6`-
/// `0x9831e7`), at 53 bits.
fn crosses(cur: &[f32; 3], prev: &[f32; 3], p: [f32; 3], (u, v): (usize, usize)) -> bool {
    let [cu, cv, pu, pv, qu, qv] = [cur[u], cur[v], prev[u], prev[v], p[u], p[v]].map(f64::from);
    (cu - qu) * (pv - cv) <= (pu - cu) * (cv - qv)
}

/// The axis of a plane's normal that is dropped (`0x9829b0`): x or y only where it is strictly the
/// largest, so a tie goes to the later axis.
fn dropped_axis(plane: [f32; 4]) -> usize {
    let [nx, ny, nz] = [plane[0].abs(), plane[1].abs(), plane[2].abs()];
    if nx > ny {
        if nx > nz {
            0
        } else {
            2
        }
    } else if ny > nz {
        1
    } else {
        2
    }
}

/// The axes an outline is counted in, by the dropped one (`0xb2d6f4`): the one compared for the
/// crossing first, then the one the edge has to straddle.
const KEPT_AXES: [(usize, usize); 3] = [(1, 2), (2, 0), (0, 1)];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_crosses_a_portal_in_its_outline_and_ahead() {
        let level = Portal {
            plane: [0.0, 0.0, -1.0, 2.0],
            corners: vec![
                [-1.0, -1.0, 2.0],
                [1.0, -1.0, 2.0],
                [1.0, 1.0, 2.0],
                [-1.0, 1.0, 2.0],
            ],
        };
        let down = [0.0, 0.0, -1.0];
        let from = |x, z| crossing(level.plane, &level.corners, [x, 0.5, z], down, SNAP);
        assert_eq!(from(0.5, 5.0), Some(3.0));
        assert_eq!(from(1.5, 5.0), None, "beside it");
        assert_eq!(from(0.5, 1.0), None, "behind");
        assert_eq!(from(0.5, 1.95), Some(0.0), "at it");
        let along = [1.0, 0.0, 0.0];
        let level_ray = |z| crossing(level.plane, &level.corners, [0.5, 0.5, z], along, SNAP);
        assert_eq!((level_ray(2.05), level_ray(2.2)), (Some(0.0), None));
    }

    /// 12340 works the crossing at 53 bits and stores only its distance as a float: a ray down onto
    /// a ramp's portal, whose distance a float's sums and division round one step longer.
    #[test]
    fn a_crossing_is_worked_at_53_bits() {
        let ramp = [
            [-5.0, -5.0, 0.25],
            [5.0, -5.0, 0.25],
            [5.0, 5.0, 7.75],
            [-5.0, 5.0, 7.75],
        ];
        let plane = [0.0, -0.6, 0.8, -3.2];
        let from = [1.229_016_9, 2.417_869_8, 17.542_322];
        let at = crossing(plane, &ramp, from, [0.0, 0.0, -1.0], SNAP);
        assert_eq!(at, Some(11.728_92));
    }

    /// A door across x whose far post leans in, and points on that post: the product test at 53
    /// bits (`0x9831a6`) puts the first in and the second out, where floats answer the other way.
    #[test]
    fn a_slanted_post_is_counted_at_53_bits() {
        let x = 1234.5;
        let corners = [
            [x, -2.5, 0.0],
            [x, 2.5, 0.0],
            [x, 1.75, 4.25],
            [x, -2.5, 4.25],
        ];
        let at = |y, z| holds(&corners, [1.0, 0.0, 0.0, -x], [x, y, z]);
        assert!(at(2.366_129_6, 0.758_598_7), "in");
        assert!(!at(2.277_716, 1.259_609_8), "out");
    }

    /// A door across `normal`'s axis, 10 yards wide and 10 high, its corners in the reference's
    /// order (sill, then up the far post), and a ray down from a point of it: a body standing in
    /// the doorway, whose ray starts on the portal's plane (`0x7af643`).
    fn door_holds(normal: [f32; 3], corners: [[f32; 3]; 4], at: [f32; 3]) -> bool {
        let [nx, ny, nz] = normal;
        let d = -(nx * at[0] + ny * at[1] + nz * at[2]);
        crossing([nx, ny, nz, d], &corners, at, [0.0, 0.0, -1.0], SNAP) == Some(0.0)
    }

    const ACROSS_X: [[f32; 3]; 4] = [
        [0.0, -5.0, 0.0],
        [0.0, 5.0, 0.0],
        [0.0, 5.0, 10.0],
        [0.0, -5.0, 10.0],
    ];

    #[test]
    fn a_door_holds_its_lintel_and_posts_and_not_its_sill() {
        let at = |y, z| door_holds([1.0, 0.0, 0.0], ACROSS_X, [0.0, y, z]);
        assert!(at(0.0, 5.0));
        assert!(!at(5.5, 5.0) && !at(0.0, 10.5) && !at(0.0, -0.5));
        assert!(at(0.0, 10.0), "the lintel");
        assert!(at(-5.0, 5.0) && at(5.0, 5.0), "the posts");
        assert!(!at(0.0, 0.0), "the sill");
        assert!(at(-5.0, 10.0) && !at(5.0, 0.0), "the corners");
    }

    /// With y dropped, x is the axis an edge straddles (`0xb2d6f4`, `(2, 0)`): of a door across y,
    /// one post is out and the other in, and the sill and lintel are out.
    #[test]
    fn a_door_across_y_counts_its_edges_along_x() {
        let corners = ACROSS_X.map(|[x, y, z]| [y, x, z]);
        let at = |x, z| door_holds([0.0, 1.0, 0.0], corners, [x, 0.0, z]);
        assert!(at(0.0, 5.0));
        assert!(at(5.0, 5.0) && !at(-5.0, 5.0), "the posts");
        assert!(!at(0.0, 0.0) && !at(0.0, 10.0), "the sill and the lintel");
    }

    /// A normal whose largest components tie drops the later axis (`0x9829b0`): a door in a wall
    /// at 45 degrees counts as one across y, a level portal tilted 45 degrees about x as a floor's.
    #[test]
    fn a_tie_drops_the_later_axis() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let wall = [
            [-5.0, 5.0, 0.0],
            [5.0, -5.0, 0.0],
            [5.0, -5.0, 10.0],
            [-5.0, 5.0, 10.0],
        ];
        let at = |x: f32, y: f32, z| door_holds([s, s, 0.0], wall, [x, y, z]);
        assert!(at(0.0, 0.0, 5.0));
        assert!(!at(0.0, 0.0, 10.0), "the lintel, as across y");
        assert!(at(5.0, -5.0, 5.0), "the post at +x, as across y");
        // A ramp's portal, its normal tied between y and z: z is dropped, so the edge at the
        // greatest y is in and the one at the least is out.
        let ramp = [
            [-5.0, -5.0, 5.0],
            [5.0, -5.0, 5.0],
            [5.0, 5.0, -5.0],
            [-5.0, 5.0, -5.0],
        ];
        let plane = [0.0, s, s, 0.0];
        let on = |x: f32, y: f32| {
            let p = [x, y, -y];
            crossing(plane, &ramp, p, [0.0, 0.0, -1.0], SNAP) == Some(0.0)
        };
        assert!(on(0.0, 0.0));
        assert!(on(0.0, 5.0) && !on(0.0, -5.0), "the high and the low edge");
    }
}
