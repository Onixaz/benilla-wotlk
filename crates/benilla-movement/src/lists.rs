//! The two facet lists the layer keeps between calls and sweeps against: the world's movement
//! facets (`0xadba34`) and the liquid surfaces (`0xadba54`), each refilled by the gather.

use crate::math::Facet;

/// Which list a sweep reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum List {
    /// The world's solid facets (`0xadba34`).
    Movement,
    /// The liquid surfaces, their normals turned to face down (`0xadba54`).
    Liquid,
}

/// The lists.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FacetLists {
    pub movement: Vec<Facet>,
    pub liquid: Vec<Facet>,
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
