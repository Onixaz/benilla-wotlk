//! Whether the move follows a facet it meets: onto a floor, up a wall while a climb is under way,
//! or under a ceiling the top of the body runs into.

use crate::block::MoveBlock;
use crate::facet::{covers, UNCONTROLLED_WALKABLE_COS, WALKABLE_COS};
use crate::flags::SPLINE_ELEVATION;
use crate::math::Facet;
use crate::sweep::ON_PLANE;
use crate::x87::store;

/// Whether a top corner of the body lies within 1/720 yd of the facet's plane (`0x75cfe0`). A NaN
/// distance does not.
pub fn top_meets(b: &MoveBlock, f: &Facet) -> bool {
    let (px, py, pz) = (
        f64::from(b.position.x),
        f64::from(b.position.y),
        f64::from(b.position.z),
    );
    let r = f64::from(b.collision_radius);
    let (x0, x1) = (store(px - r), store(r + px));
    let (y0, y1) = (store(py - r), store(r + py));
    let top = f64::from(store(f64::from(b.collision_height) + pz));
    let n = &f.plane;
    [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
        .iter()
        .any(|&(x, y)| {
            let s = ((top * f64::from(n.n.z) + f64::from(x) * f64::from(n.n.x))
                + f64::from(y) * f64::from(n.n.y))
                + f64::from(n.d);
            // `0x75d075`: only a distance strictly inside the band.
            s.abs() < f64::from(ON_PLANE)
        })
}

/// What [`follows_facet`] decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Follow {
    /// Whether the move goes on along the facet rather than stopping at it. The binary returns
    /// the climb bit itself (`0x04000000`) on one path; every caller tests it only for zero.
    pub follows: bool,
    /// Whether a ceiling the top of the body meets ended a climb.
    pub climb_ended: bool,
}

/// Whether the move follows the facet it met (`0x75d1c0`). A floor for this unit (above
/// `cos 50°` for one the client controls, `cos 80°` for others, a NaN normal too) is followed,
/// and ends a climb when the body stands over it. A face turned down that the top of the body
/// touches ends a climb and is followed when flatter than 50°. Any other face is followed only
/// while a climb is under way.
pub fn follows_facet(b: &mut MoveBlock, f: &Facet, locally_controlled: bool) -> Follow {
    let floor = f64::from(if locally_controlled {
        WALKABLE_COS
    } else {
        UNCONTROLLED_WALKABLE_COS
    });
    let nz = f64::from(f.plane.n.z);
    let mut out = Follow::default();
    // `0x75d209`: C0 is set for `floor < n.z` and for NaN.
    if floor < nz || nz.is_nan() {
        if covers(f, b.position) {
            b.flags &= !SPLINE_ELEVATION;
        }
        out.follows = true;
        return out;
    }
    // `0x75d23c`: only a face turned down (`0 > n.z`) can be a ceiling.
    if nz < 0.0 && top_meets(b, f) {
        if b.flags & SPLINE_ELEVATION != 0 {
            out.climb_ended = true;
            b.flags &= !SPLINE_ELEVATION;
        }
        out.follows = -nz > f64::from(WALKABLE_COS);
        return out;
    }
    out.follows = b.flags & SPLINE_ELEVATION != 0;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Plane, Vec3};

    fn mover(flags: u32) -> MoveBlock {
        MoveBlock {
            flags,
            collision_radius: 0.5,
            collision_height: 2.0,
            ..MoveBlock::default()
        }
    }

    /// A triangle around the origin's column with the given normal through `(0, 0, z)`.
    fn face(n: Vec3, z: f32) -> Facet {
        let d = -(n.z * z);
        Facet {
            plane: Plane::new(n, d),
            v: [
                Vec3::new(-5.0, -5.0, z),
                Vec3::new(5.0, -5.0, z),
                Vec3::new(0.0, 5.0, z),
            ],
        }
    }

    #[test]
    fn a_floor_under_the_body_is_followed_and_ends_the_climb() {
        let mut b = mover(SPLINE_ELEVATION);
        let got = follows_facet(&mut b, &face(Vec3::new(0.0, 0.0, 1.0), 0.0), true);
        assert!(got.follows && !got.climb_ended);
        assert_eq!(b.flags, 0);
    }

    #[test]
    fn a_ceiling_at_the_top_ends_the_climb_and_is_followed_when_flat() {
        let mut b = mover(SPLINE_ELEVATION);
        let got = follows_facet(&mut b, &face(Vec3::new(0.0, 0.0, -1.0), 2.0), true);
        assert_eq!(
            got,
            Follow {
                follows: true,
                climb_ended: true
            }
        );
        assert_eq!(b.flags, 0);
        // Out of reach of the top, a ceiling is followed only while climbing.
        let mut b = mover(0);
        let got = follows_facet(&mut b, &face(Vec3::new(0.0, 0.0, -1.0), 3.0), true);
        assert!(!got.follows);
    }

    #[test]
    fn a_wall_is_followed_only_while_climbing() {
        let wall = face(Vec3::new(1.0, 0.0, 0.0), 0.0);
        assert!(follows_facet(&mut mover(SPLINE_ELEVATION), &wall, true).follows);
        assert!(!follows_facet(&mut mover(0), &wall, true).follows);
    }

    #[test]
    fn a_unit_we_do_not_control_follows_steeper_floors() {
        let slope = face(Vec3::new(0.866, 0.0, 0.5), 0.0);
        assert!(!follows_facet(&mut mover(0), &slope, true).follows);
        assert!(follows_facet(&mut mover(0), &slope, false).follows);
    }
}
