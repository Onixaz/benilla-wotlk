//! The game objects whose model is a WMO: each one a map object def of its own in the map's list
//! (`0x783500` -> `0x7bf120`), answered by the map objects' share of the facet query like a placed
//! building. A transport's def carries the object's guid as its faces' id (`def+0x148`, set by
//! `0x711a10` for types 11, 15 and 35), so a body that lands on its faces boards it, and moves
//! with it each frame (`0x7134a0` -> `0x7b67b0`, which recomputes the boxes and re-places the
//! doodads, `0x7b64f0`). A destructible building holds a def for each of its damage states
//! (`0x710be0`) and swaps them by two flags alone: hidden (`0x783a60`) and not solid (`0x7801a0`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use benilla_movement::doodad::Doodad;
use benilla_movement::floor::{DEF_MOVED, DEF_UNDRAWN};
use benilla_movement::math::{Bounds, Matrix, Vec3};
use benilla_movement::matrix::{affine_inverse, turned_box};
use benilla_movement::wmo::{self, PlacedWmo, DEF_NOT_SOLID};
use bevy::prelude::*;

use super::{place_props, props_of, FacetMap, FacetModels, Prop};

/// A def of a game object whose model is a WMO, as the app streams it.
#[derive(Clone, Debug, PartialEq)]
pub struct FacetWmoObject {
    pub guid: u64,
    /// Which of the object's defs it is: 0 but for a destructible building, which has several.
    pub part: u8,
    /// The WMO its display shows (`GameObjectDisplayInfo`).
    pub model: String,
    /// Model space to world (`def+0x70`): the object's position turned about z by its facing
    /// (`0x7bf120`), or a transport's own matrix (`0x7b67b0`). No scale: the def has none.
    pub matrix: Matrix,
    /// The id its faces carry (`def+0x148`): the object's guid for a transport or trapdoor, else 0.
    pub id: u64,
    /// The client hides it (`0x783a60`).
    pub hidden: bool,
    /// Queries meet its faces (`0x7801a0`), hidden or not.
    pub solid: bool,
    /// It was placed by [`Self::matrix`] after its creation (`0x7b64fc`), so the floor ray meets it
    /// from inside a group's box alone.
    pub moved: bool,
}

impl FacetWmoObject {
    /// The def's own name: its object's guid and its part.
    fn key(&self) -> (u64, u8) {
        (self.guid, self.part)
    }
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
    /// Whether a group of it holds liquid.
    wet: bool,
    props: Vec<Prop>,
    /// Its doodads by MODD index while it is re-placed, kept for its room.
    doodads: Vec<Placing>,
}

/// One MODD doodad while its def is re-placed: the held one, and whether it stands at the new
/// matrix yet.
#[derive(Default)]
struct Placing {
    doodad: Option<Arc<Doodad>>,
    placed: bool,
}

/// The map's WMO game objects' defs, by guid and part.
#[derive(Default)]
pub(super) struct ObjectWmos {
    held: HashMap<(u64, u8), Held>,
    /// The next def's unique id: a def created without one takes the next of a count down
    /// (`0xce04a4`), clear of the map's own.
    next_uid: u32,
}

impl ObjectWmos {
    /// The unique id of each def held, and whether its model holds liquid.
    pub(super) fn held(&self) -> impl Iterator<Item = (u32, bool)> + '_ {
        self.held.values().map(|h| (h.uid, h.wet))
    }
}

/// Where the count down starts, below the map-global WMO's id.
const FIRST_UID: u32 = super::GLOBAL_WMO_UID - 1;

/// The def flags a [`FacetWmoObject`] says.
const INPUT_FLAGS: u32 = DEF_UNDRAWN | DEF_NOT_SOLID | DEF_MOVED;

/// The def's flags that `input` sets.
fn flags(input: &FacetWmoObject) -> u32 {
    let flag = |on: bool, bit: u32| if on { bit } else { 0 };
    flag(input.hidden, DEF_UNDRAWN)
        | flag(!input.solid, DEF_NOT_SOLID)
        | flag(input.moved, DEF_MOVED)
}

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
        flags: flags(input),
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

/// Moves `def`, placed by [`place`] from the same root and `props`, to `input` in place: the same
/// boxes and doodads in the same order, over the storage it holds (`0x7b64f0`).
fn re_place(
    def: &mut PlacedWmo,
    input: &FacetWmoObject,
    root: &wmo::Model,
    props: &[Prop],
    doodads: &mut Vec<Placing>,
) {
    def.flags = def.flags & !INPUT_FLAGS | flags(input);
    def.id = input.id;
    def.matrix = input.matrix;
    def.inverse = affine_inverse(&input.matrix);
    def.bounds = turned_box(&def.matrix, &root.bounds);
    // One hold of each doodad, however many groups link it, so it can be written.
    doodads.clear();
    doodads.resize_with(
        props
            .iter()
            .map(|p| usize::from(p.index) + 1)
            .max()
            .unwrap_or(0),
        Placing::default,
    );
    for (g, b) in def.groups.iter_mut().zip(&root.group_bounds) {
        g.bounds = turned_box(&def.matrix, b);
        g.objects.clear();
        for d in g.doodads.drain(..) {
            if let Some(slot) = doodads.get_mut(d.unique_id as usize) {
                slot.doodad.get_or_insert(d);
            }
        }
    }
    for p in props {
        let slot = &mut doodads[usize::from(p.index)];
        if !slot.placed {
            slot.placed = true;
            let d = def.doodad(
                u32::from(p.index),
                p.position,
                p.orientation,
                p.scale,
                p.model.clone(),
            );
            match slot.doodad.as_mut().and_then(Arc::get_mut) {
                Some(held) => *held = d,
                None => slot.doodad = Some(Arc::new(d)),
            }
        }
        if let Some(d) = slot.doodad.clone() {
            def.add_doodad(p.group, d);
        }
    }
    doodads.clear();
}

impl FacetMap {
    /// Takes in the WMO game objects' defs as they stand: one gone leaves the map's list, one new
    /// joins it at the tail once `models` reads its WMO, one whose placement or flags changed takes
    /// them where it stands in the list.
    pub fn set_wmo_objects(&mut self, objects: &[FacetWmoObject], models: &dyn FacetModels) {
        let listed: HashSet<(u64, u8)> = objects.iter().map(FacetWmoObject::key).collect();
        let gone: Vec<(u64, u8)> = self
            .object_wmos
            .held
            .keys()
            .copied()
            .filter(|k| !listed.contains(k))
            .collect();
        for key in gone {
            if let Some(h) = self.object_wmos.held.remove(&key) {
                self.remove_def(h.uid);
            }
        }
        for o in objects {
            if let Some(h) = self.object_wmos.held.get(&o.key()) {
                if h.input.model == o.model {
                    self.place_wmo_object(o);
                    continue;
                }
                let uid = h.uid;
                self.object_wmos.held.remove(&o.key());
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
                o.key(),
                Held {
                    input: o.clone(),
                    uid,
                    wet: root.groups.iter().flatten().any(|g| g.liquid.is_some()),
                    root,
                    props,
                    doodads: Vec::new(),
                },
            );
        }
    }

    /// Moves the WMO game object `guid`, one with a single def, to `matrix` (`0x7b67b0`), its boxes
    /// and doodads with it, in place in the map's list, `hidden` or shown (`0x783a60`); nothing for
    /// one the map does not hold or that stands as it did.
    pub fn move_wmo_object(&mut self, guid: u64, matrix: Matrix, id: u64, hidden: bool) {
        let Some(h) = self.object_wmos.held.get_mut(&(guid, 0)) else {
            return;
        };
        if (h.input.matrix, h.input.id, h.input.hidden) == (matrix, id, hidden) {
            return;
        }
        let turned = h.input.hidden != hidden;
        (h.input.matrix, h.input.id, h.input.hidden) = (matrix, id, hidden);
        self.write_def((guid, 0), true, turned);
    }

    /// Places the def `o` names as `o` says, and shows or hides it (`0x783a60`) and makes it solid
    /// or not (`0x7801a0`), in place in the map's list; nothing for one the map does not hold, one
    /// of another model or one that stands as it did.
    pub fn place_wmo_object(&mut self, o: &FacetWmoObject) {
        let Some(h) = self.object_wmos.held.get_mut(&o.key()) else {
            return;
        };
        if h.input == *o || h.input.model != o.model {
            return;
        }
        let placed = (h.input.matrix, h.input.id) != (o.matrix, o.id);
        let turned = h.input.hidden != o.hidden;
        h.input.clone_from(o);
        self.write_def(o.key(), placed, turned);
    }

    /// Writes the held def's flags, and where it was `placed` anew its boxes and doodads too. One
    /// `turned` hidden or shown links the objects on it afresh (`0x783a60`); the solid flag leaves
    /// them where they are (`0x7801a0`).
    fn write_def(&mut self, key: (u64, u8), placed: bool, turned: bool) {
        let Some(h) = self.object_wmos.held.get_mut(&key) else {
            return;
        };
        let Some(slot) = self
            .def_slots
            .get(&h.uid)
            .and_then(|&at| self.defs.edit().get_mut(at))
        else {
            return;
        };
        if !placed {
            let def = Arc::make_mut(slot);
            def.flags = def.flags & !INPUT_FLAGS | flags(&h.input);
        } else if let Some(def) = Arc::get_mut(slot) {
            re_place(def, &h.input, &h.root, &h.props, &mut h.doodads);
        } else {
            *slot = Arc::new(place(&h.input, h.uid, &h.root, &h.props));
        }
        let uid = h.uid;
        if turned {
            self.relink_on(uid);
        }
    }

    /// The WMO game objects the map holds but `guid`, for a test to list again.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn wmo_objects_without(&self, guid: u64) -> Vec<FacetWmoObject> {
        let held = self.object_wmos.held.values().map(|h| h.input.clone());
        held.filter(|o| o.guid != guid).collect()
    }

    /// Whether the map holds a def for the WMO game object `guid`.
    pub fn holds_wmo_object(&self, guid: u64) -> bool {
        self.object_wmos.held.contains_key(&(guid, 0))
    }

    /// The box of the model the def `part` of the WMO game object `guid` stands by (`0x780130`), its
    /// root's, in the model's own space; `None` until the model is read.
    pub fn wmo_object_box(&self, guid: u64, part: u8) -> Option<Bounds> {
        Some(self.object_wmos.held.get(&(guid, part))?.root.bounds)
    }

    /// The unique id of the def the map holds for the WMO game object `guid`, its `part`'s.
    pub(crate) fn wmo_object_uid(&self, guid: u64, part: u8) -> Option<u32> {
        self.object_wmos.held.get(&(guid, part)).map(|h| h.uid)
    }
}
