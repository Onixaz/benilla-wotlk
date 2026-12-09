//! The one call the layer makes out to the world: the map's facet query (`0x7a5f20`), which the
//! app answers from its collision data, and the list fill in front of it.

use crate::facet::WALKABLE_COS;
use crate::math::{Bounds, Facet};
use crate::query::WALKABLE_ONLY;

/// The world's facet query (`0x7a5f20`).
pub trait FacetSource {
    /// Fills the empty `facets`, and `ids` with one id per facet in the same order, with the
    /// world's collision triangles that reach into `query`, of the kinds `flags` names
    /// ([`crate::query`]). `body` is the box of the body itself, which the map reads besides the
    /// query box. Returns whether the query succeeded; the client reads only the low byte of its
    /// answer.
    fn query_facets(
        &mut self,
        body: &Bounds,
        query: &Bounds,
        flags: u32,
        facets: &mut Vec<Facet>,
        ids: &mut Vec<u64>,
    ) -> bool;
}

impl<F> FacetSource for F
where
    F: FnMut(&Bounds, &Bounds, u32, &mut Vec<Facet>, &mut Vec<u64>) -> bool,
{
    fn query_facets(
        &mut self,
        body: &Bounds,
        query: &Bounds,
        flags: u32,
        facets: &mut Vec<Facet>,
        ids: &mut Vec<u64>,
    ) -> bool {
        self(body, query, flags, facets, ids)
    }
}

/// Fills a facet list from the world (`0x783910`): empties it, then asks the world. With
/// [`WALKABLE_ONLY`] it keeps only the facets a body can stand on, `n.z ≥ cos 50°` and a NaN
/// `n.z`, and a failed query leaves the list empty. The binary also takes a status word it
/// zeroes and passes on; every movement caller passes none.
pub fn fill_facets(
    world: &mut dyn FacetSource,
    body: &Bounds,
    query: &Bounds,
    flags: u32,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) -> bool {
    facets.clear();
    ids.clear();
    if flags & WALKABLE_ONLY == 0 {
        return world.query_facets(body, query, flags, facets, ids);
    }
    // The binary fills a list of its own (`0xcd8500`) and copies the kept facets over.
    if !world.query_facets(body, query, flags, facets, ids) {
        facets.clear();
        ids.clear();
        return false;
    }
    let mut kept = 0;
    for i in 0..facets.len().min(ids.len()) {
        let nz = f64::from(facets[i].plane.n.z);
        // `0x7839e4`: dropped only for an ordered `cos 50° > n.z`.
        if nz >= f64::from(WALKABLE_COS) || nz.is_nan() {
            facets[kept] = facets[i];
            ids[kept] = ids[i];
            kept += 1;
        }
    }
    facets.truncate(kept);
    ids.truncate(kept);
    true
}

/// [`fill_facets`] with the query box as the body's own (`0x783a40`).
pub fn fill_facets_in(
    world: &mut dyn FacetSource,
    query: &Bounds,
    flags: u32,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) -> bool {
    fill_facets(world, query, query, flags, facets, ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Plane, Vec3};

    fn up(nz: f32) -> Facet {
        Facet {
            plane: Plane::new(Vec3::new(0.0, 0.0, nz), 0.0),
            ..Facet::default()
        }
    }

    #[test]
    fn the_walkable_filter_keeps_cos_50_and_nan_and_drops_steeper() {
        let below = f32::from_bits(WALKABLE_COS.to_bits() - 1);
        let mut world = |_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>| {
            f.extend([up(1.0), up(below), up(WALKABLE_COS), up(f32::NAN), up(-1.0)]);
            i.extend([1, 2, 3, 4, 5]);
            true
        };
        let (mut f, mut i) = (vec![up(0.5)], vec![9]);
        let b = Bounds::default();
        assert!(fill_facets(
            &mut world,
            &b,
            &b,
            WALKABLE_ONLY,
            &mut f,
            &mut i
        ));
        assert_eq!(i, [1, 3, 4]);
        assert_eq!(f.len(), 3);
        assert!(fill_facets(&mut world, &b, &b, 0, &mut f, &mut i));
        assert_eq!(i, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_failed_filtered_query_leaves_the_list_empty() {
        let mut world = |_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>| {
            f.push(up(1.0));
            i.push(1);
            false
        };
        let (mut f, mut i) = (Vec::new(), Vec::new());
        let b = Bounds::default();
        assert!(!fill_facets(
            &mut world,
            &b,
            &b,
            WALKABLE_ONLY,
            &mut f,
            &mut i
        ));
        assert!(f.is_empty() && i.is_empty());
        // Without the filter the list holds what the world wrote.
        assert!(!fill_facets(&mut world, &b, &b, 0, &mut f, &mut i));
        assert_eq!(i, [1]);
    }
}
