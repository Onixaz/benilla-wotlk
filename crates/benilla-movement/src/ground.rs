//! The floor normal: the mean normal of the facets facing up that reach into the body's box.

use crate::block::MoveBlock;
use crate::math::{Facet, Plane, Vec3};
use crate::sweep::{trim_to_plane, Polygon};
use crate::x87::{fild_u32, store};

/// `cos 89°`: a facet whose `n.z` is at most this is not floor (`0xa37f64`).
const FLOOR_FACING: f32 = f32::from_bits(0x3c8e_f859);

/// The normalized mean normal of the facets facing up by more than 1° (a NaN normal included)
/// whose triangles keep some area inside every one of `planes`; straight up when none does
/// (`0x75ec10`). The sum is kept in `f32`, one facet at a time.
pub fn mean_floor_normal(facets: &[Facet], planes: &[Plane]) -> Vec3 {
    let mut sum = Vec3::default();
    let mut hits = 0u32;
    let mut polygon = Polygon::default();
    for f in facets {
        let nz = f64::from(f.plane.n.z);
        // `0x75ec74`: C0 is set for `cos 89° < n.z` and for NaN.
        if !(f64::from(FLOOR_FACING) < nz || nz.is_nan()) {
            continue;
        }
        polygon.v[..3].copy_from_slice(&f.v);
        polygon.tag[..3].copy_from_slice(&[-1; 3]);
        polygon.count = 3;
        let mut inside = true;
        for (i, p) in planes.iter().enumerate() {
            trim_to_plane(&mut polygon, i as i32, p);
            if polygon.count == 0 {
                inside = false;
                break;
            }
        }
        if !inside {
            continue;
        }
        hits += 1;
        sum = Vec3::new(
            store(f64::from(f.plane.n.x) + f64::from(sum.x)),
            store(f64::from(f.plane.n.y) + f64::from(sum.y)),
            store(f64::from(f.plane.n.z) + f64::from(sum.z)),
        );
    }
    if hits == 0 {
        return Vec3::new(0.0, 0.0, 1.0);
    }
    let inv = 1.0 / fild_u32(hits);
    let x = inv * f64::from(sum.x);
    let y = f64::from(sum.y) * inv;
    let z = inv * f64::from(sum.z);
    let scale = 1.0 / ((z * z + y * y) + x * x).sqrt();
    Vec3::new(store(x * scale), store(y * scale), store(z * scale))
}

/// Sets the block's floor normal from the facets that reach into the body's box, from the feet
/// to the top (`0x75ee60`).
pub fn settle_floor_normal(b: &mut MoveBlock, facets: &[Facet]) {
    let (px, py, pz) = (
        f64::from(b.position.x),
        f64::from(b.position.y),
        f64::from(b.position.z),
    );
    let (r, h) = (f64::from(b.collision_radius), f64::from(b.collision_height));
    let n = Vec3::new;
    let planes = [
        Plane::new(n(1.0, 0.0, 0.0), store(-px - r)),
        Plane::new(n(-1.0, 0.0, 0.0), store(px - r)),
        Plane::new(n(0.0, 1.0, 0.0), store(-py - r)),
        Plane::new(n(0.0, -1.0, 0.0), store(py - r)),
        Plane::new(n(0.0, 0.0, 1.0), store(-pz - h)),
        Plane::new(n(0.0, 0.0, -1.0), b.position.z),
    ];
    b.floor_normal = mean_floor_normal(facets, &planes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri(n: Vec3, z: f32, at: f32) -> Facet {
        Facet {
            plane: Plane::new(n, -z),
            v: [
                Vec3::new(at - 1.0, -1.0, z),
                Vec3::new(at + 1.0, -1.0, z),
                Vec3::new(at, 1.0, z),
            ],
        }
    }

    fn mover() -> MoveBlock {
        MoveBlock {
            collision_radius: 0.5,
            collision_height: 2.0,
            floor_normal: Vec3::new(9.0, 9.0, 9.0),
            ..MoveBlock::default()
        }
    }

    #[test]
    fn no_floor_in_reach_is_straight_up() {
        let mut b = mover();
        settle_floor_normal(&mut b, &[tri(Vec3::new(0.0, 0.0, 1.0), 0.0, 10.0)]);
        assert_eq!(b.floor_normal, Vec3::new(0.0, 0.0, 1.0));
    }

    #[test]
    fn the_floors_in_reach_are_averaged() {
        let a = Vec3::new(0.6, 0.0, 0.8);
        let c = Vec3::new(-0.6, 0.0, 0.8);
        let mut b = mover();
        settle_floor_normal(&mut b, &[tri(a, 0.5, 0.0), tri(c, 0.5, 0.0)]);
        assert!(b.floor_normal.x.abs() < 1e-6);
        assert!((b.floor_normal.z - 1.0).abs() < 1e-6);
        // A wall and a face turned down do not count.
        let mut b = mover();
        let wall = tri(Vec3::new(1.0, 0.0, 0.0), 0.5, 0.0);
        let down = tri(Vec3::new(0.0, 0.0, -1.0), 0.5, 0.0);
        settle_floor_normal(&mut b, &[wall, down, tri(a, 0.5, 0.0)]);
        assert_eq!(b.floor_normal, a);
    }
}
