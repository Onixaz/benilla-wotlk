//! The game objects in the facet map: each one the app streams in, linked where the map links it
//! (`0x7c2e70`, through [`benilla_movement::link`]) and answered through the object layer
//! (`0x4f6560`). A game object's map entity goes to the head of each chunk's and outdoor group's
//! entity list; a transport's or trapdoor's own M2 is a doodad with the object's guid (`0x783500`)
//! at the tail of each doodad list, growing each group's box it joins.

use std::collections::HashMap;
use std::sync::Arc;

use benilla_movement::doodad::{self, Doodad};
use benilla_movement::link;
use benilla_movement::math::{Bounds, Vec3};
use benilla_movement::object::{object_bounds, object_matrix, Collision, Entity, ObjectLayer};
use benilla_movement::terrain;
use benilla_movement::wmo;
use bevy::prelude::*;

use super::FacetMap;

/// A query kind under which a door (GameObject type 0) answers nothing (`0x70f550`).
const DOORS_IGNORED: u32 = 0x8000;
/// A game object's map entity's static flags (`0x781a10` with create flags 11): it collides, and
/// it links everywhere its box reaches.
const ENTITY_FLAGS: u32 = 0x2002;

/// A game object as the app streams it, what the facet map links and answers it by.
#[derive(Clone, Debug, PartialEq)]
pub struct FacetObject {
    pub guid: u64,
    /// The M2 its display shows (`GameObjectDisplayInfo`); an object without one is not linked.
    pub model: String,
    /// Its position in the world, its rotation as `0x982340` unpacks it and its scale, which its
    /// matrix is built from (`0x70cbe0`).
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: f32,
    /// The GameObject type id.
    pub go_type: u32,
    /// The id its facets carry: its transport's guid when it rides one, else its own (`0x4f6560`).
    pub id: u64,
    /// Whether its type may be solid now (`0x70d8d0`: a door only while closed).
    pub solid: bool,
    /// The object is placed as a doodad of its own M2 rather than a map entity: a transport's or
    /// trapdoor's world object (`0x711a10`, `0x783500`).
    pub doodad: bool,
    /// The WMO group its link cast hit (`0x7c28f0`), as the def's unique id and the root's group
    /// index; `None` links it outside.
    pub room: Option<(u32, u32)>,
}

/// The game objects the app streams in, in the order they came: the input the facet map links.
#[derive(Resource, Default, Clone, Debug)]
pub struct FacetObjects {
    pub list: Vec<FacetObject>,
    /// What changed in the list since the map last took it in.
    due: Due,
}

/// What of the list the map has yet to take in.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Due {
    /// The whole list.
    All,
    /// The entries at these places, which moved; the rest stand.
    Moved(Vec<usize>),
}

impl Default for Due {
    fn default() -> Self {
        Self::Moved(Vec::new())
    }
}

impl FacetObjects {
    /// The list changed: an object came, went or is another than it was.
    pub fn changed(&mut self) {
        self.due = Due::All;
    }

    /// Only the entry at `at` moved.
    pub fn moved(&mut self, at: usize) {
        if let Due::Moved(m) = &mut self.due {
            if !m.contains(&at) {
                m.push(at);
            }
        }
    }

    pub(super) fn take_due(&mut self) -> Due {
        std::mem::take(&mut self.due)
    }
}

/// Where a linked object sits: a chunk by tile and chunk index, or a WMO group by def and group.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Link {
    Chunk(usize, usize),
    Group(u32, usize),
}

/// One game object the map holds.
pub(super) struct Linked {
    input: FacetObject,
    /// Its M2's collision once read.
    model: Option<Arc<doodad::Model>>,
    entity: Arc<Entity>,
    doodad: Option<Arc<Doodad>>,
    links: Vec<Link>,
    /// What the object layer answers for it, built once with it (`0x4f6560`).
    collision: Option<Collision>,
}

/// The game objects of a facet map, by guid, in the order they came.
#[derive(Default)]
pub(super) struct Objects {
    list: Vec<Linked>,
    by_guid: bevy::platform::collections::HashMap<u64, usize>,
    /// The map changed under them: every object links afresh, in the order they came.
    stale: bool,
}

impl Objects {
    pub(super) fn mark_stale(&mut self) {
        self.stale = true;
    }

    pub(super) fn is_stale(&self) -> bool {
        self.stale
    }
}

impl FacetMap {
    /// Takes in the game objects as they stand: one gone is unlinked, one new or changed (or whose
    /// model just read) is linked afresh; `models` gives a model's collision once it is read.
    pub fn set_objects(
        &mut self,
        objects: &[FacetObject],
        models: &dyn Fn(&str) -> Option<Arc<doodad::Model>>,
    ) {
        let keep: HashMap<u64, ()> = objects.iter().map(|o| (o.guid, ())).collect();
        let gone: Vec<u64> = self
            .objects
            .list
            .iter()
            .map(|l| l.input.guid)
            .filter(|g| !keep.contains_key(g))
            .collect();
        for &guid in &gone {
            self.unlink(guid);
        }
        if !gone.is_empty() {
            self.objects
                .list
                .retain(|l| keep.contains_key(&l.input.guid));
            self.reindex();
        }
        for o in objects {
            self.set_object(o, models(&o.model));
        }
        if self.objects.stale {
            self.relink_all();
        }
    }

    /// Takes in one object as it stands, the others as they were: nothing for one that stands and
    /// whose model is read as before, else it is linked afresh.
    pub(super) fn set_object(&mut self, o: &FacetObject, model: Option<Arc<doodad::Model>>) {
        match self.objects.by_guid.get(&o.guid).copied() {
            Some(i) => {
                let l = &self.objects.list[i];
                if l.input == *o && l.model.is_some() == model.is_some() && !self.objects.stale {
                    return;
                }
                self.unlink(o.guid);
                let built = build(o, model);
                self.objects.list[i] = built;
                if !self.objects.stale {
                    self.link(i);
                }
            }
            None => {
                self.objects.list.push(build(o, model));
                let i = self.objects.list.len() - 1;
                self.objects.by_guid.insert(o.guid, i);
                if !self.objects.stale {
                    self.link(i);
                }
            }
        }
    }

    /// Makes the door `guid` solid or passable where it stands, as its state change does
    /// (`0x70d8ec`); nothing for an object of another type.
    pub fn set_door_solid(&mut self, guid: u64, solid: bool) {
        let Some(&i) = self.objects.by_guid.get(&guid) else {
            return;
        };
        let l = &mut self.objects.list[i];
        if l.input.go_type == 0 {
            l.input.solid = solid;
            l.collision = collision_of(&l.input, l.model.as_ref());
        }
    }

    /// Whether the game object `guid` stops a body now; `None` for one the map does not hold, or
    /// whose model has no hull.
    pub fn object_solid(&self, guid: u64) -> Option<bool> {
        if self.holds_wmo_object(guid) {
            return Some(true);
        }
        let l = &self.objects.list[*self.objects.by_guid.get(&guid)?];
        let hull = l.model.as_ref().is_some_and(|m| !m.normals.is_empty());
        hull.then(|| l.doodad.is_some() || l.collision.is_some())
    }

    /// Links every object afresh, in the order they came.
    pub(super) fn relink_all(&mut self) {
        self.objects.stale = false;
        let guids: Vec<u64> = self.objects.list.iter().map(|l| l.input.guid).collect();
        for g in &guids {
            self.unlink(*g);
        }
        for i in 0..self.objects.list.len() {
            self.link(i);
        }
    }

    /// Links afresh the objects linked into the def `uid`, as showing or hiding one does
    /// (`0x783ac0`-`0x783ade`): off a def now hidden, and into what else they reach.
    pub(super) fn relink_on(&mut self, uid: u32) {
        let on = |l: &Linked| {
            let into = |k: &Link| matches!(k, Link::Group(u, _) if *u == uid);
            l.links.iter().any(into)
        };
        let linked: Vec<usize> = (0..self.objects.list.len())
            .filter(|&i| on(&self.objects.list[i]))
            .collect();
        for i in linked {
            self.unlink(self.objects.list[i].input.guid);
            self.link(i);
        }
    }

    fn reindex(&mut self) {
        self.objects.by_guid = self
            .objects
            .list
            .iter()
            .enumerate()
            .map(|(i, l)| (l.input.guid, i))
            .collect();
    }

    /// Takes the object out of every list it is in.
    fn unlink(&mut self, guid: u64) {
        let Some(&i) = self.objects.by_guid.get(&guid) else {
            return;
        };
        let links = std::mem::take(&mut self.objects.list[i].links);
        let entity = self.objects.list[i].entity.clone();
        let doodad = self.objects.list[i].doodad.clone();
        for l in links {
            match l {
                Link::Chunk(t, c) => {
                    let Some(chunk) = self.tiles[t]
                        .as_mut()
                        .and_then(|tile| tile.chunks[c].as_mut())
                    else {
                        continue;
                    };
                    chunk.objects.retain(|e| !Arc::ptr_eq(e, &entity));
                    if let Some(d) = &doodad {
                        chunk.doodads.retain(|x| !Arc::ptr_eq(x, d));
                    }
                }
                Link::Group(uid, g) => {
                    let Some(def) = self
                        .def_slots
                        .get(&uid)
                        .and_then(|&at| self.defs.edit().get_mut(at))
                    else {
                        continue;
                    };
                    let Some(group) = Arc::make_mut(def).groups.get_mut(g) else {
                        continue;
                    };
                    group.objects.retain(|e| !Arc::ptr_eq(e, &entity));
                    if let Some(d) = &doodad {
                        group.doodads.retain(|x| !Arc::ptr_eq(x, d));
                    }
                }
            }
        }
    }

    /// Links object `i` where `0x7c2e70` links it: inside the WMO its link cast hit, else each
    /// outdoor group its box reaches (`0x7c2bf0`), then each loaded chunk under it (`0x7c2040`).
    fn link(&mut self, i: usize) {
        let l = &self.objects.list[i];
        // A doodad is placed once its model is read (`0x7b5740`).
        if l.input.doodad && l.doodad.is_none() {
            return;
        }
        let bounds = object_box(l);
        let (entity, doodad) = (l.entity.clone(), l.doodad.clone());
        let mut links = Vec::new();
        // `0x7c2f27`: a cast that hit a group links inside its def alone (`0x7c2d30`).
        if let Some((uid, hit)) = l.input.room {
            if let Some(def) = self
                .def_slots
                .get(&uid)
                .and_then(|&at| self.defs.edit().get_mut(at))
            {
                let groups = link::interior_groups(def, hit, &bounds);
                let def = Arc::make_mut(def);
                for g in groups {
                    match &doodad {
                        Some(d) => def.add_doodad(g, d.clone()),
                        None => def.groups[g].objects.insert(0, entity.clone()),
                    }
                    links.push(Link::Group(uid, g));
                }
            }
            self.objects.list[i].links = links;
            return;
        }
        for def in self.defs.edit().iter_mut() {
            let groups = link::outdoor_groups(def, &bounds);
            if groups.is_empty() {
                continue;
            }
            let uid = def.unique_id;
            let def = Arc::make_mut(def);
            for g in groups {
                match &doodad {
                    Some(d) => def.add_doodad(g, d.clone()),
                    None => def.groups[g].objects.insert(0, entity.clone()),
                }
                links.push(Link::Group(uid, g));
            }
        }
        // `0x7c2046`: a map that is one WMO has no chunks to link into.
        if !self.wmo_only {
            let [r0, c0, r1, c1] = link::chunk_range(&bounds);
            for row in r0..=r1 {
                for col in c0..=c1 {
                    let t = (((row >> 4) & 0x3f) * 64 + ((col >> 4) & 0x3f)) as usize;
                    let c = ((row & 0xf) * 16 + (col & 0xf)) as usize;
                    let Some(chunk) = self.tiles[t]
                        .as_mut()
                        .and_then(|tile| tile.chunks[c].as_mut())
                    else {
                        continue;
                    };
                    if !link::chunk_reaches(terrain::chunk_bounds(chunk).min.z, bounds.max.z) {
                        continue;
                    }
                    match &doodad {
                        Some(d) => chunk.doodads.push(d.clone()),
                        None => chunk.objects.insert(0, entity.clone()),
                    }
                    links.push(Link::Chunk(t, c));
                }
            }
        }
        self.objects.list[i].links = links;
    }
}

/// The GameObject type of a lift (`TRANSPORT`), the one type whose own M2 the map marks for the
/// decals (`0x711a5b` -> `0x77fe00`, def flag `0x1000`).
const LIFT: u32 = 11;
/// How many lifts the decal projector takes (`0x7e365f`).
const DECAL_LIFTS: usize = 10;

#[cfg(test)]
std::thread_local! {
    /// How often [`FacetMap::decal_lifts`] ran on this thread.
    static DECAL_LIFT_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl FacetMap {
    /// The lifts that a decal with bit 0 of its mode is drawn on again (`0x7e35f6` -> `0x7a2aa0`,
    /// kinds `0x2000000`), by guid: each def not [`wmo::DEF_NOT_SOLID`] whose box meets `query`,
    /// each of its groups read whose box meets it, each lift's own M2 in that group's doodads
    /// that is read and whose box meets it, in that order, once for each group that holds it and
    /// at most [`DECAL_LIFTS`]. A lift whose box reaches no building's group links into the
    /// chunks alone, which the walk does not visit.
    pub fn decal_lifts(&self, query: &Bounds) -> Vec<u64> {
        #[cfg(test)]
        DECAL_LIFT_WALKS.set(DECAL_LIFT_WALKS.get() + 1);
        let mut out = Vec::new();
        for def in self.defs.iter() {
            if def.flags & wmo::DEF_NOT_SOLID != 0 || !doodad::overlaps(query, &def.bounds) {
                continue;
            }
            let Some(model) = &def.model else { continue };
            for g in &def.groups {
                // `0x7ae4c0`: the group's file is read.
                let read = model.loaded
                    && model
                        .groups
                        .get(g.index as usize)
                        .is_some_and(Option::is_some);
                if !read || !doodad::overlaps(query, &g.bounds) {
                    continue;
                }
                for d in &g.doodads {
                    // Def flag `0x80`: its model is read.
                    if d.pending.is_some() || !doodad::overlaps(query, &d.extent) {
                        continue;
                    }
                    if !self.is_lift(d.id) {
                        continue;
                    }
                    out.push(d.id);
                    if out.len() == DECAL_LIFTS {
                        return out;
                    }
                }
            }
        }
        out
    }

    /// How often [`Self::decal_lifts`] ran on this thread.
    #[cfg(test)]
    pub(crate) fn decal_lift_walks() -> usize {
        DECAL_LIFT_WALKS.get()
    }

    /// Marks every doodad linked into a building as not read yet (def flag `0x80` clear), its own
    /// box as the one it was opened with: a map's doodad is linked before its model is read, which
    /// a test of a GameObject's own M2, linked once read, can't reach otherwise.
    #[cfg(test)]
    pub(crate) fn unread_building_doodads(&mut self) {
        for def in self.defs.edit().iter_mut() {
            for g in &mut Arc::make_mut(def).groups {
                for d in &mut g.doodads {
                    let d = Arc::make_mut(d);
                    d.pending = Some(d.extent);
                }
            }
        }
    }

    /// Whether the doodad id names a lift's own M2: a map's doodads carry none.
    fn is_lift(&self, id: u64) -> bool {
        self.objects
            .by_guid
            .get(&id)
            .and_then(|&i| self.objects.list.get(i))
            .is_some_and(|l| l.input.doodad && l.input.go_type == LIFT && l.doodad.is_some())
    }
}

/// The object's matrix (`0x70cbe0`).
fn matrix_of(o: &FacetObject) -> benilla_movement::math::Matrix {
    let [x, y, z] = o.position;
    object_matrix(Vec3::new(x, y, z), o.rotation, o.scale)
}

/// What the map holds for `o`: its entity, and its doodad when it is placed as one.
fn build(o: &FacetObject, model: Option<Arc<doodad::Model>>) -> Linked {
    let doodad = match (&model, o.doodad) {
        (Some(m), true) => {
            let mx = matrix_of(o);
            let [x, y, z, _] = mx.rows[3];
            // `0x7b5870`: the doodad takes the object's matrix; its id is the object's guid.
            Some(Arc::new(Doodad::loaded(
                0,
                o.guid,
                mx,
                Vec3::new(x, y, z),
                m.clone(),
            )))
        }
        _ => None,
    };
    Linked {
        input: o.clone(),
        collision: collision_of(o, model.as_ref()),
        model,
        entity: Arc::new(Entity {
            guid: o.guid,
            param: 0,
            flags: ENTITY_FLAGS,
        }),
        doodad,
        links: Vec::new(),
    }
}

/// The box an object links by: a doodad's world box (`0x7bdb10`), an entity's as `0x780240` sets
/// it from its model's box, a point at its position while its model is not read.
fn object_box(l: &Linked) -> Bounds {
    if let Some(d) = &l.doodad {
        return d.extent;
    }
    let m = matrix_of(&l.input);
    match &l.model {
        Some(model) => link::entity_bounds(&m, &model.bounds),
        None => {
            let [x, y, z, _] = m.rows[3];
            Bounds::new(Vec3::new(x, y, z), Vec3::new(x, y, z))
        }
    }
}

/// Whether a box is empty on some axis (`0x70bd20`).
fn empty(b: &Bounds) -> bool {
    let above = |hi: f32, lo: f32| hi.partial_cmp(&lo) == Some(std::cmp::Ordering::Greater);
    !(above(b.max.x, b.min.x) && above(b.max.y, b.min.y) && above(b.max.z, b.min.z))
}

/// What `0x4f6560` answers for a map entity that may be solid now (`0x70f550`): its model, its
/// collision box through its matrix when not empty, and its matrix.
fn collision_of(o: &FacetObject, model: Option<&Arc<doodad::Model>>) -> Option<Collision> {
    if o.doodad || !o.solid {
        return None;
    }
    let model = model?.clone();
    let matrix = matrix_of(o);
    let bounds = object_bounds(&matrix, &model);
    if empty(&bounds) {
        return None;
    }
    Some(Collision {
        id: o.id,
        model,
        bounds,
        matrix,
    })
}

impl ObjectLayer for FacetMap {
    /// `0x4f6560`: a game object that is collidable for `flags` (`0x70f550`: no door under
    /// [`DOORS_IGNORED`], else one whose type may be solid with a box that is not empty) answers
    /// with its model, its collision box through its matrix and its matrix.
    fn collision(&self, guid: u64, _param: u32, flags: u32) -> Option<Collision> {
        let l = &self.objects.list[*self.objects.by_guid.get(&guid)?];
        if flags & DOORS_IGNORED != 0 && l.input.go_type == 0 {
            return None;
        }
        l.collision.clone()
    }
}
