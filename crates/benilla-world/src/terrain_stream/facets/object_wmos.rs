//! The game objects whose model is a WMO: each one a map object def of its own in the map's list
//! (`0x783500` -> `0x7bf120`), answered by the map objects' share of the facet query like a placed
//! building. A transport's def carries the object's guid as its faces' id (`def+0x148`, set by
//! `0x711a10` for types 11, 15 and 35), so a body that lands on its faces boards it, and moves
//! with it each frame (`0x7134a0` -> `0x7b67b0`, which recomputes the boxes and re-places the
//! doodads, `0x7b64f0`).

use std::collections::HashMap;
use std::sync::Arc;

use benilla_movement::math::{Bounds, Matrix, Vec3};
use benilla_movement::matrix::affine_inverse;
use benilla_movement::wmo::{self, PlacedWmo};
use bevy::prelude::*;

use super::{place_props, props_of, FacetMap, FacetModels, Prop};

/// A game object whose model is a WMO, as the app streams it.
#[derive(Clone, Debug, PartialEq)]
pub struct FacetWmoObject {
    pub guid: u64,
    /// The WMO its display shows (`GameObjectDisplayInfo`).
    pub model: String,
    /// Model space to world (`def+0x70`): the object's position turned about z by its facing
    /// (`0x7bf120`), or a transport's own matrix (`0x7b67b0`). No scale: the def has none.
    pub matrix: Matrix,
    /// The id its faces carry (`def+0x148`): the object's guid for a transport or trapdoor, else 0.
    pub id: u64,
}

/// The WMO game objects the app streams in, in the order they came.
#[derive(Resource, Default, Clone, Debug)]
pub struct FacetWmoObjects(pub Vec<FacetWmoObject>);

/// One WMO game object's def as the map holds it, with what re-placing it needs.
struct Held {
    input: FacetWmoObject,
    /// The def's unique id in the map's list.
    uid: u32,
    root: Arc<wmo::Model>,
    props: Vec<Prop>,
}

/// The map's WMO game objects, by guid.
#[derive(Default)]
pub(super) struct ObjectWmos {
    held: HashMap<u64, Held>,
    /// The next def's unique id: a def created without one takes the next of a count down
    /// (`0xce04a4`), clear of the map's own.
    next_uid: u32,
}

/// Where the count down starts, below the map-global WMO's id.
const FIRST_UID: u32 = super::GLOBAL_WMO_UID - 1;

/// The def of `root` placed by `input` (`0x7bf120`, then `0x7b64f0` once the root is read): the
/// boxes through its matrix, its groups linked and its set-0 doodads placed. A game object's def
/// takes no doodad set of its own (`0x711a10` passes none).
fn place(input: &FacetWmoObject, uid: u32, root: &Arc<wmo::Model>, props: &[Prop]) -> PlacedWmo {
    let at = Vec3::new(
        input.matrix.rows[3][0],
        input.matrix.rows[3][1],
        input.matrix.rows[3][2],
    );
    let mut def = PlacedWmo {
        unique_id: uid,
        flags: 0,
        id: input.id,
        matrix: input.matrix,
        inverse: affine_inverse(&input.matrix),
        bounds: Bounds::new(at, at),
        model: None,
        groups: Vec::new(),
    };
    def.prepare(root.clone());
    place_props(&mut def, props);
    def
}

impl FacetMap {
    /// Takes in the WMO game objects as they stand: one gone leaves the map's list, one new joins
    /// it at the tail once `models` reads its WMO, one whose placement changed is re-placed where
    /// it stands in the list.
    pub fn set_wmo_objects(&mut self, objects: &[FacetWmoObject], models: &dyn FacetModels) {
        let gone: Vec<u64> = self
            .object_wmos
            .held
            .keys()
            .copied()
            .filter(|g| !objects.iter().any(|o| o.guid == *g))
            .collect();
        for guid in gone {
            if let Some(h) = self.object_wmos.held.remove(&guid) {
                self.remove_def(h.uid);
            }
        }
        for o in objects {
            if let Some(h) = self.object_wmos.held.get(&o.guid) {
                if h.input.model == o.model {
                    if h.input != *o {
                        self.move_wmo_object(o.guid, o.matrix, o.id);
                    }
                    continue;
                }
                let uid = h.uid;
                self.object_wmos.held.remove(&o.guid);
                self.remove_def(uid);
            }
            let Some(m) = models.wmo(&o.model) else {
                continue;
            };
            let Some(root) = m.movement.clone() else {
                continue;
            };
            if self.object_wmos.next_uid == 0 {
                self.object_wmos.next_uid = FIRST_UID;
            }
            let uid = self.object_wmos.next_uid;
            self.object_wmos.next_uid -= 1;
            // The props as linked at the identity: their MODD placements, read once.
            let mut scratch = PlacedWmo::default();
            scratch.prepare(root.clone());
            let props = props_of(m, &scratch, 0, models);
            let def = place(o, uid, &root, &props);
            self.push_def(def);
            self.object_wmos.held.insert(
                o.guid,
                Held {
                    input: o.clone(),
                    uid,
                    root,
                    props,
                },
            );
        }
    }

    /// Moves the WMO game object `guid` to `matrix` (`0x7b67b0`), its boxes and doodads with it,
    /// in place in the map's list; nothing for one the map does not hold or that has not moved.
    pub fn move_wmo_object(&mut self, guid: u64, matrix: Matrix, id: u64) {
        let Some(h) = self.object_wmos.held.get_mut(&guid) else {
            return;
        };
        if h.input.matrix == matrix && h.input.id == id {
            return;
        }
        h.input.matrix = matrix;
        h.input.id = id;
        let def = place(&h.input, h.uid, &h.root, &h.props);
        if let Some(slot) = self
            .def_slots
            .get(&h.uid)
            .and_then(|&at| self.defs.get_mut(at))
        {
            *slot = Arc::new(def);
        }
    }

    /// Whether the map holds a def for the WMO game object `guid`.
    pub fn holds_wmo_object(&self, guid: u64) -> bool {
        self.object_wmos.held.contains_key(&guid)
    }
}
