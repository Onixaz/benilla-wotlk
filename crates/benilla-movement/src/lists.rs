//! The two facet lists the layer keeps between calls and sweeps against: the world's movement
//! facets (`0xadba34`) and the liquid surfaces (`0xadba54`), each refilled by the gather, and the
//! box they were last asked over.

use crate::math::{Bounds, Facet};

/// Which list a sweep reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum List {
    /// The world's solid facets (`0xadba34`).
    Movement,
    /// The liquid surfaces, their normals turned to face down (`0xadba54`).
    Liquid,
}

/// The lists. Each facet has beside it the id the world gave it, which names what it came from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FacetLists {
    pub movement: Vec<Facet>,
    pub liquid: Vec<Facet>,
    /// The movement facets' ids (`0xadba44`).
    pub movement_ids: Vec<u64>,
    /// The liquid facets' ids (`0xadba64`).
    pub liquid_ids: Vec<u64>,
    /// The box the world was last asked over (`0xca1660`), zero at start as the client's. A move
    /// whose box lies inside it reuses the lists without asking again.
    pub query_box: Bounds,
}

impl FacetLists {
    /// The facets of one list.
    pub fn get(&self, list: List) -> &[Facet] {
        match list {
            List::Movement => &self.movement,
            List::Liquid => &self.liquid,
        }
    }
}
