//! The unit's collision body. It is not a capsule: a square box of half-width `r` from the feet up
//! to height `h`, axis-aligned (it never turns with the facing), whose lower part is cut by four
//! bevel planes through the foot point, so the bottom is an inverted square pyramid with its apex
//! at the feet. The bevels slope 61.6° and meet the box's corners `r·1.849399` above the feet.
//!
//! The body is 9 planes (a point is inside when `n·p + d ≤ 0` for all of them) and 9 points: the
//! foot, the four low corners and the four high corners, with 9 faces over them.

use crate::math::{Plane, Vec3};
use crate::x87::store;

/// The bevel normal's horizontal part, `0.87964189` (`0xa37f28`).
const BEVEL_RUN: f32 = f32::from_bits(0x3f61_3036);
/// The bevel normal's vertical part, `0.4756366` (`0xa37f2c`).
const BEVEL_RISE: f32 = f32::from_bits(0x3ef3_86a4);
/// The corner height over the radius, `1.849399` (`0xa32830`), `1/tan 28.4°`.
pub const BEVEL_HEIGHT_RATIO: f32 = f32::from_bits(0x3fec_b91b);

/// The faces as point indices: the four sides, the top, then the four bevel triangles from the
/// foot (`0x75ca80`, written byte by byte).
pub const FACES: [u8; 32] = [
    1, 2, 6, 5, 3, 4, 8, 7, 2, 3, 7, 6, 4, 1, 5, 8, 5, 6, 7, 8, 0, 1, 2, 0, 3, 4, 0, 2, 3, 0, 4, 1,
];

/// The body's planes and points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Body {
    pub planes: [Plane; 9],
    pub points: [Vec3; 9],
}

/// The 9 planes of a body standing at `position` (`0x75c8f0`): `−x`, `+x`, `+y`, `−y`, the top,
/// then the bevels facing `−x`, `+x`, `+y`, `−y`.
pub fn body_planes(position: Vec3, height: f32, radius: f32) -> [Plane; 9] {
    let (px, py, pz) = (
        f64::from(position.x),
        f64::from(position.y),
        f64::from(position.z),
    );
    let (r, h) = (f64::from(radius), f64::from(height));
    let (k, c) = (f64::from(BEVEL_RUN), f64::from(BEVEL_RISE));
    let n = Vec3::new;
    // The bevels' `d` carry the binary's literal zero terms (`fldz; fmul`), which turn a −0 sum
    // into +0 and an infinite coordinate into NaN.
    [
        Plane::new(n(-1.0, 0.0, 0.0), store(px - r)),
        Plane::new(n(1.0, 0.0, 0.0), store(-px - r)),
        Plane::new(n(0.0, 1.0, 0.0), store(-py - r)),
        Plane::new(n(0.0, -1.0, 0.0), store(py - r)),
        Plane::new(n(0.0, 0.0, 1.0), store(-pz - h)),
        Plane::new(
            n(-BEVEL_RUN, 0.0, -BEVEL_RISE),
            store((px * k + pz * c) + py * 0.0),
        ),
        Plane::new(
            n(BEVEL_RUN, 0.0, -BEVEL_RISE),
            store((pz * c - px * k) + py * 0.0),
        ),
        Plane::new(
            n(0.0, BEVEL_RUN, -BEVEL_RISE),
            store((pz * c + px * 0.0) - py * k),
        ),
        Plane::new(
            n(0.0, -BEVEL_RUN, -BEVEL_RISE),
            store((pz * c + px * 0.0) + py * k),
        ),
    ]
}

/// The body at `position` (`0x75ca80`, whose radius is the block's `+0xc8`). The corner height
/// `r·1.849399` stays on the x87 stack until `z` is added; it is never rounded to `f32`.
pub fn body(position: Vec3, height: f32, radius: f32) -> Body {
    let planes = body_planes(position, height, radius);
    let (px, py, pz) = (
        f64::from(position.x),
        f64::from(position.y),
        f64::from(position.z),
    );
    let (r, h) = (f64::from(radius), f64::from(height));
    let low = store(r * f64::from(BEVEL_HEIGHT_RATIO) + pz);
    let high = store(h + pz);
    let (x0, x1) = (store(-r + px), store(r + px));
    let (y0, y1) = (store(-r + py), store(r + py));
    let n = Vec3::new;
    Body {
        planes,
        points: [
            position,
            n(x0, y0, low),
            n(x0, y1, low),
            n(x1, y1, low),
            n(x1, y0, low),
            n(x0, y0, high),
            n(x0, y1, high),
            n(x1, y1, high),
            n(x1, y0, high),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(p: &Plane, q: Vec3) -> f64 {
        f64::from(p.n.x) * f64::from(q.x)
            + f64::from(p.n.y) * f64::from(q.y)
            + f64::from(p.n.z) * f64::from(q.z)
            + f64::from(p.d)
    }

    #[test]
    fn the_bevels_pass_through_the_foot_and_meet_the_low_corners() {
        let foot = Vec3::new(10.0, 20.0, 5.0);
        let b = body(foot, 2.0, 0.5);
        for p in &b.planes[5..] {
            assert!(side(p, foot).abs() < 1e-5, "{p:?}");
        }
        // Each low corner lies on the two bevels and the two sides that meet there.
        let corner = b.points[1];
        for i in [0, 3, 5, 8] {
            assert!(side(&b.planes[i], corner).abs() < 1e-5, "plane {i}");
        }
        assert!((f64::from(corner.z) - 5.0 - 0.5 * f64::from(BEVEL_HEIGHT_RATIO)).abs() < 1e-5);
        assert_eq!(b.points[5].z, 7.0);
        assert_eq!(b.points[0], foot);
    }

    #[test]
    fn a_point_inside_the_box_is_inside_every_plane_and_one_beside_the_foot_is_not() {
        let b = body(Vec3::default(), 2.0, 0.5);
        let inside = Vec3::new(0.1, -0.2, 1.5);
        assert!(b.planes.iter().all(|p| side(p, inside) <= 0.0));
        // Beside the foot, under a bevel: outside, though inside the box.
        let under = Vec3::new(0.4, 0.0, 0.1);
        assert!(side(&b.planes[6], under) > 0.0);
    }

    #[test]
    fn the_faces_are_the_binarys_table() {
        assert_eq!(&FACES[..4], &[1, 2, 6, 5]);
        assert_eq!(&FACES[16..20], &[5, 6, 7, 8]);
        assert_eq!(&FACES[20..], &[0, 1, 2, 0, 3, 4, 0, 2, 3, 0, 4, 1]);
    }

    #[test]
    fn the_bevel_zero_term_makes_a_negative_zero_positive() {
        // `(−0·k + −0·c)` is −0; the literal `+ y·0` makes it +0.
        let planes = body_planes(Vec3::new(-0.0, 1.0, -0.0), 2.0, 0.5);
        assert_eq!(planes[5].d.to_bits(), 0);
        // An infinite coordinate makes it NaN.
        let planes = body_planes(Vec3::new(0.0, f32::INFINITY, 0.0), 2.0, 0.5);
        assert!(planes[5].d.is_nan());
    }

    #[test]
    fn the_corner_height_is_added_unrounded() {
        let r = f32::from_bits(0x3e24_ea4b);
        let z = f32::from_bits(0xc035_d2f2);
        let b = body(Vec3::new(0.0, 0.0, z), 2.0, r);
        assert_eq!(b.points[1].z.to_bits(), 0xc022_c30b);
        // Rounding `r·1.849399` to f32 first would give the next float down.
        let rounded =
            store(f64::from(store(f64::from(r) * f64::from(BEVEL_HEIGHT_RATIO))) + f64::from(z));
        assert_eq!(rounded.to_bits(), 0xc022_c30a);
    }
}
