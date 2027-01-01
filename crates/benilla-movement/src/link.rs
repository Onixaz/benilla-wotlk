//! Where the map links a game object (`0x7c2f80`): every game object's map entity (created with
//! static flags `0x2002`, `0x781a10`) and every transport's or trapdoor's own M2 (a doodad with
//! static flags `0x2010`, `0x783500`) carries `0x2000`, so it links through `0x7c2e70`. When its
//! link cast (`0x7c28f0`) hits a WMO group it links inside that WMO alone (`0x7c2d30`, see
//! [`interior_groups`]); else outside: into each outdoor group of each placed WMO its box reaches
//! (`0x7c2bf0`), then into each loaded chunk under its box (`0x7c2040`). An entity goes to the head
//! of each list, a doodad to the tail (`0x7c1ff0`, `0x7c2176`).

use crate::doodad::overlaps;
use crate::floor::DEF_UNDRAWN;
use crate::math::{Bounds, Matrix, Vec3};
use crate::matrix;
use crate::terrain::MAP_ORIGIN;
use crate::wmo::PlacedWmo;
use crate::x87::{fistp, store};

/// Chunks per map unit, `0.03` (`0xa40310`).
const CHUNKS_PER_UNIT: f32 = f32::from_bits(0x3cf5_c28f);
/// The half cell the chunk index rounds from, `0.5` (`0xaeedec`).
const HALF: f32 = 0.5;
/// The MOGI flags of a group no object links into (`0x7c2cad`).
const GROUP_UNLINKED: u32 = 0x41_0080;
/// The MOGI flag of an outdoor group (`0x7c2cb4`).
const GROUP_OUTDOOR: u32 = 0x8;
/// The MOGI flags of a group an object inside a WMO never links into by overlap (`0x7c2dff`).
const GROUP_NOT_INSIDE: u32 = GROUP_UNLINKED | GROUP_OUTDOOR;

/// The map chunks `b` covers, `[first row, first column, last row, last column]` in map chunks
/// (`0x7c2062`): each edge's distance from the map's corner, stored, scaled by [`CHUNKS_PER_UNIT`]
/// and stored, less a half, rounded to the nearest. The min-y edge's distance stays unstored.
pub fn chunk_range(b: &Bounds) -> [i32; 4] {
    let o = f64::from(MAP_ORIGIN);
    let k = f64::from(CHUNKS_PER_UNIT);
    let h = f64::from(HALF);
    let from_max_x = store(-(f64::from(b.max.x) - o));
    let from_max_y = store(-(f64::from(b.max.y) - o));
    let from_min_x = store(-(f64::from(b.min.x) - o));
    let cell = |v: f64| fistp(f64::from(store(v * k)) - h);
    let last_col = cell(-(f64::from(b.min.y) - o));
    let last_row = cell(f64::from(from_min_x));
    let first_col = cell(f64::from(from_max_y));
    let first_row = cell(f64::from(from_max_x));
    [first_row, first_col, last_row, last_col]
}

/// Whether a chunk whose box starts at `bottom` takes the link of an object whose box tops out at
/// `top` (`0x7c215c`): unless the chunk lies wholly above it; a NaN links.
pub fn chunk_reaches(bottom: f32, top: f32) -> bool {
    bottom.partial_cmp(&top) != Some(std::cmp::Ordering::Greater)
}

/// Whether `b` lies too far from the def's world box for the turned boxes to meet: `b` taken into
/// the def's space stays within `√3` of its half-diagonal of its centre, and twice that is asked.
fn far(def: &PlacedWmo, b: &Bounds) -> bool {
    let half = |lo: f32, hi: f32| (hi - lo) * 0.5;
    let (ex, ey, ez) = (
        half(b.min.x, b.max.x),
        half(b.min.y, b.max.y),
        half(b.min.z, b.max.z),
    );
    let reach = (ex * ex + ey * ey + ez * ez).sqrt() * 2.0 + 1.0;
    let out = |lo: f32, hi: f32, at: f32| at < lo - reach || at > hi + reach;
    out(def.bounds.min.x, def.bounds.max.x, b.min.x + ex)
        || out(def.bounds.min.y, def.bounds.max.y, b.min.y + ey)
        || out(def.bounds.min.z, def.bounds.max.z, b.min.z + ez)
}

/// The groups of `def`, by their place in its group list, an object outside every WMO links into
/// (`0x7c2bf0`): none unless the def takes links and its root is read and its MOHD box reaches
/// the object's box `b` taken into the def's space (`0x7f9430`, `0x7ae7e0`); then each read
/// outdoor group (MOGI flag `0x8`, none of `0x410080`) whose MOGI box reaches it (`0x7ae8d0`).
pub fn outdoor_groups(def: &PlacedWmo, b: &Bounds) -> Vec<usize> {
    let mut out = Vec::new();
    if def.flags & DEF_UNDRAWN != 0 {
        return out;
    }
    let Some(model) = &def.model else { return out };
    if !model.loaded || far(def, b) {
        return out;
    }
    let local = matrix::turned_box(&def.inverse, b);
    if !overlaps(&local, &model.bounds) {
        return out;
    }
    for (i, g) in def.groups.iter().enumerate() {
        let n = g.index as usize;
        let flags = model.group_flags.get(n).copied().unwrap_or(0);
        if flags & GROUP_UNLINKED != 0 || flags & GROUP_OUTDOOR == 0 {
            continue;
        }
        let read = model.groups.get(n).is_some_and(Option::is_some);
        let reaches = model
            .group_bounds
            .get(n)
            .is_some_and(|gb| overlaps(&local, gb));
        if read && reaches {
            out.push(i);
        }
    }
    out
}

/// The groups of `def`, by their place in its group list, an object whose link cast hit the def's
/// group `hit` (a root group index) links into (`0x7c2d30`): none unless its root is read and its
/// MOHD box reaches the object's box `b` taken into the def's space (`0x7f9430`, `0x7ae7e0`); then
/// the hit group, and each other read group with none of `0x410088` whose MOGI box reaches it
/// (`0x7ae8d0`).
pub fn interior_groups(def: &PlacedWmo, hit: u32, b: &Bounds) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(model) = &def.model else { return out };
    if !model.loaded {
        return out;
    }
    let local = matrix::turned_box(&def.inverse, b);
    if !overlaps(&local, &model.bounds) {
        return out;
    }
    if let Some(i) = def.groups.iter().position(|g| g.index == hit) {
        out.push(i);
    }
    for (i, g) in def.groups.iter().enumerate() {
        let n = g.index as usize;
        if g.index == hit || model.group_flags.get(n).copied().unwrap_or(0) & GROUP_NOT_INSIDE != 0
        {
            continue;
        }
        let read = model.groups.get(n).is_some_and(Option::is_some);
        let reaches = model
            .group_bounds
            .get(n)
            .is_some_and(|gb| overlaps(&local, gb));
        if read && reaches {
            out.push(i);
        }
    }
    out
}

/// A map entity's box as `0x780240` sets it: the model's box `b` through the object's matrix
/// (`0x984860`) when it is the right way out on every axis, else the point at the translation.
pub fn entity_bounds(m: &Matrix, b: &Bounds) -> Bounds {
    let [x, y, z, _] = m.rows[3];
    let p = Vec3::new(x, y, z);
    if b.max.x > b.min.x && b.max.y > b.min.y && b.max.z > b.min.z {
        matrix::turned_box(m, b)
    } else {
        Bounds::new(p, p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wmo::{Model, Placement};
    use std::sync::Arc;

    #[test]
    fn a_box_covers_the_chunks_its_edges_round_into() {
        // A box inside one chunk at the map's corner.
        let o = MAP_ORIGIN;
        let b = Bounds::new(
            Vec3::new(o - 20.0, o - 20.0, 0.0),
            Vec3::new(o - 10.0, o - 10.0, 1.0),
        );
        assert_eq!(chunk_range(&b), [0, 0, 0, 0]);
        // A box over the chunks' corner reaches four.
        let c = Bounds::new(
            Vec3::new(o - 40.0, o - 40.0, 0.0),
            Vec3::new(o - 30.0, o - 30.0, 1.0),
        );
        assert_eq!(chunk_range(&c), [0, 0, 1, 1]);
    }

    #[test]
    fn a_chunk_above_the_object_takes_no_link() {
        assert!(chunk_reaches(5.0, 5.0));
        assert!(chunk_reaches(4.0, 5.0));
        assert!(!chunk_reaches(6.0, 5.0));
        assert!(chunk_reaches(f32::NAN, 5.0));
    }

    fn def(flags: u32) -> PlacedWmo {
        let b = Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(10.0, 10.0, 10.0));
        let far = Bounds::new(Vec3::new(50.0, 50.0, 0.0), Vec3::new(60.0, 60.0, 10.0));
        let mut d = PlacedWmo::new(&Placement::default(), Vec3::default());
        d.prepare(Arc::new(Model {
            bounds: Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(60.0, 60.0, 10.0)),
            group_bounds: vec![b, b, b, far],
            group_flags: vec![flags, 0, flags | 0x80, flags],
            ground_types: Vec::new(),
            blended: Vec::new(),
            portals: Default::default(),
            loaded: true,
            groups: vec![Some(Arc::default()); 4],
        }));
        d
    }

    #[test]
    fn an_object_links_into_the_outdoor_groups_its_box_reaches() {
        // The placement turns the model half a turn about z: take the box through the def.
        let d = def(0x8);
        let at = matrix::turned_box(
            &d.matrix,
            &Bounds::new(Vec3::new(1.0, 1.0, 1.0), Vec3::new(2.0, 2.0, 2.0)),
        );
        assert_eq!(outdoor_groups(&d, &at), vec![0]);
        assert!(outdoor_groups(&def(0), &at).is_empty());
        let mut off = def(0x8);
        off.flags |= DEF_UNDRAWN;
        assert!(outdoor_groups(&off, &at).is_empty());
    }

    #[test]
    fn an_object_inside_links_into_its_hit_group_then_the_indoor_groups_it_reaches() {
        // Groups 0 and 1 are indoor; group 2 is unlinked, group 3 out of reach.
        let d = def(0);
        let at = matrix::turned_box(
            &d.matrix,
            &Bounds::new(Vec3::new(1.0, 1.0, 1.0), Vec3::new(2.0, 2.0, 2.0)),
        );
        assert_eq!(interior_groups(&d, 1, &at), vec![1, 0]);
        assert_eq!(interior_groups(&d, 3, &at), vec![3, 0, 1]);
        // An outdoor group takes no link by overlap, only as the hit group.
        assert_eq!(interior_groups(&def(0x8), 1, &at), vec![1]);
        // Out of the MOHD box, nothing.
        let away = matrix::turned_box(
            &d.matrix,
            &Bounds::new(Vec3::new(70.0, 70.0, 1.0), Vec3::new(71.0, 71.0, 2.0)),
        );
        assert!(interior_groups(&d, 1, &away).is_empty());
    }

    #[test]
    fn a_flat_model_box_leaves_the_entity_a_point() {
        let mut m = crate::matrix::IDENTITY;
        m.rows[3] = [5.0, 6.0, 7.0, 1.0];
        let flat = Bounds::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, 1.0, 0.0));
        let p = Vec3::new(5.0, 6.0, 7.0);
        assert_eq!(entity_bounds(&m, &flat), Bounds::new(p, p));
        let solid = Bounds::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, 1.0, 2.0));
        assert_eq!(entity_bounds(&m, &solid).max, Vec3::new(6.0, 7.0, 9.0));
    }
}
