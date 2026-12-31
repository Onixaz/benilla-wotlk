//! What the map answers a decal: the faces it lands on (`0x7a6af0`), and what tells a projection
//! kept from an earlier frame that they are still the same.

use std::hash::BuildHasher;

use benilla_assets::coords::wow_to_bevy;
use benilla_movement::floor::DEF_UNDRAWN;
use benilla_movement::map;
use benilla_movement::math::{Bounds, Vec3 as WowVec3};
use bevy::math::Vec3;
use bevy::platform::collections::HashSet;
use bevy::platform::hash::FixedHasher;

use super::FacetMap;

/// The widest box asked at once (yd). The query keeps no more faces of a building than its table
/// holds (`0x7c7710`), and a box this wide stays well under that in the most crowded places; one
/// gathered for several decals may be wider.
const WIDEST: f32 = 16.0;

/// The model of a game object that takes decals now: its def shown.
pub(crate) struct DecalObject {
    pub(crate) bounds: Bounds,
    /// A new number whenever another def, or this one elsewhere, stands here.
    pub(crate) version: u64,
    /// Whether it holds liquid.
    pub(crate) wet: bool,
}

impl FacetMap {
    /// The number naming the ground the map's own files put in it, the game objects' models left
    /// out: a new one whenever a tile or the one building of a map comes or goes, never 0 and never
    /// one another map had.
    pub(crate) fn ground_revision(&self) -> u64 {
        self.ground_revision
    }

    /// Every face that reaches into `query` and takes a decal, the ground's or with `liquid` the
    /// liquids', in Bevy coordinates: the terrain, and the faces drawn of the buildings and of the
    /// game objects' models shown, wound as they are drawn.
    pub(crate) fn decal_faces(&self, query: &Bounds, liquid: bool, f: &mut dyn FnMut([Vec3; 3])) {
        let to_bevy = |v: [WowVec3; 3]| v.map(|p| wow_to_bevy([p.x, p.y, p.z]));
        let mut facets = Vec::new();
        let (lo, hi) = (query.min, query.max);
        let parts = |wide: f32| (wide / WIDEST).ceil().max(1.0);
        let (across, along) = (parts(hi.x - lo.x), parts(hi.y - lo.y));
        if across * along == 1.0 {
            map::decal_facets(self, query, liquid, &mut facets);
            facets.iter().for_each(|facet| f(to_bevy(facet.v)));
            return;
        }
        let edge = |lo: f32, hi: f32, i: f32, of: f32| lo + (hi - lo) * (i / of);
        // The faces that reach out of a part, which another may give too.
        let mut shared = HashSet::new();
        for i in (0..across as u32).map(|i| i as f32) {
            for j in (0..along as u32).map(|j| j as f32) {
                let part = Bounds::new(
                    WowVec3::new(
                        edge(lo.x, hi.x, i, across),
                        edge(lo.y, hi.y, j, along),
                        lo.z,
                    ),
                    WowVec3::new(
                        edge(lo.x, hi.x, i + 1.0, across),
                        edge(lo.y, hi.y, j + 1.0, along),
                        hi.z,
                    ),
                );
                map::decal_facets(self, &part, liquid, &mut facets);
                for facet in &facets {
                    let v = facet.v;
                    // A building's own box about the part takes in more than the part.
                    let beside = v.iter().all(|p| p.x < part.min.x)
                        || v.iter().all(|p| p.x > part.max.x)
                        || v.iter().all(|p| p.y < part.min.y)
                        || v.iter().all(|p| p.y > part.max.y);
                    let inside = v.iter().all(|p| {
                        p.x > part.min.x && p.x < part.max.x && p.y > part.min.y && p.y < part.max.y
                    });
                    let bits = || v.map(|p| [p.x, p.y, p.z].map(f32::to_bits));
                    if inside || !beside && shared.insert(bits()) {
                        f(to_bevy(v));
                    }
                }
            }
        }
    }

    /// The game objects whose model is a WMO, those shown.
    pub(crate) fn decal_objects(&self) -> impl Iterator<Item = DecalObject> + '_ {
        self.object_wmos.held().filter_map(|(uid, wet)| {
            let def = self.def(uid).filter(|d| d.flags & DEF_UNDRAWN == 0)?;
            let pose = def.matrix.rows.map(|row| row.map(f32::to_bits));
            Some(DecalObject {
                bounds: def.bounds,
                version: FixedHasher.hash_one((uid, pose)),
                wet,
            })
        })
    }
}
