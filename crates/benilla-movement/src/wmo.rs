//! The map objects' share of the map's facet query (`0x7a55e0`): a WMO placed as the map builds
//! it from its MODF entry (`0x7bf460`, `0x7bf8b0`) and prepares it once its root is read
//! (`0x7b5d00`), the walk over the placed WMOs, each group's collision BSP walked for the query box
//! (`0x7ca920`), the hit faces batched (`0x7c7ae0`) and turned into facets (`0x782740`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use crate::doodad::{self, box_faces, overlaps, Doodad, DOODADS, ID_DOODADS};
use crate::liquid::{self, GroupLiquid, LIQUID};
use crate::math::{Bounds, Facet, Matrix, Plane, Vec3};
use crate::matrix::{self, IDENTITY};
use crate::object::{self, Entity, ObjectLayer, OBJECTS};
use crate::portal::Portals;
use crate::sse::rsqrtss;
use crate::visited::Visited;
use crate::x87::store;

/// The query is for the unit the client moves; beside a map object not loaded yet it meets a wall.
const ACTIVE_MOVER: u32 = 0x8000_0000;
/// The query kinds a WMO's own faces answer to.
pub const WMO: u32 = 0xf0;
/// Degrees to radians, `0.017453292` (`0x9e2b40`).
const DEG_TO_RAD: f32 = f32::from_bits(0x3c8e_fa35);
/// `π` (`0xa401c0`), added to the turn about z.
const PI: f32 = f32::from_bits(0x4049_0fdb);
/// `0.5` (`0x9e2ec4`).
const HALF: f32 = 0.5;
/// A def flag: not solid, so the def answers no query (`def+0xc`, set by `0x7801a0`). It is another
/// flag than hidden ([`crate::floor::DEF_UNDRAWN`]).
pub const DEF_NOT_SOLID: u32 = 0x100;
/// A def flag: the root is read and the groups are linked (`0x7b5d00`).
const DEF_PREPARED: u32 = 0x80;
/// A group flag (`group+0x30`, the MOGP flags) whose group the face query skips.
const GROUP_SKIPPED: u32 = 0x80;
/// A face a query has already met, kept in its MOPY flags while the group query runs.
const FACE_MET: u8 = 0x80;
/// The most faces one group query tests (`0xd2dbf8` against `0x2000`).
const MAX_TESTED: usize = 0x2000;
/// A BSP node's leaf flag.
pub const LEAF: u16 = 4;
/// A BSP child slot without a child.
pub const NO_CHILD: u16 = 0xffff;
/// The most faces a node may hold for its cached digest (`0x79aed4`).
const DIGEST_FACES: usize = 300;
/// The most distinct vertices a digest may hold (`0x79af5d`).
const DIGEST_VERTICES: usize = 450;
/// The batch table's limits (`0x7c7710`): batches, indices and faces.
const MAX_BATCHES: u32 = 32;
const MAX_INDICES: u32 = 0xc000;
const MAX_FACES: u32 = 0x4000;

/// One collision BSP node (MOBN, 16 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BspNode {
    /// The split axis in the low two bits, [`LEAF`] for a leaf.
    pub flags: u16,
    /// The child below the plane, `0xffff` for none.
    pub neg: u16,
    /// The child above it.
    pub pos: u16,
    /// A leaf's face count and first index into the group's MOBR.
    pub count: u16,
    pub start: u32,
    /// The split plane's distance along the axis.
    pub dist: f32,
}

/// A WMO group file, the fields the face query reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// The MOGP flags (`group+0x30`).
    pub flags: u32,
    /// The MOGP box (`group+0x34`), the BSP root's bounds.
    pub bounds: Bounds,
    /// MOVT (`group+0xe8`).
    pub vertices: Vec<Vec3>,
    /// MOVI, three a face (`group+0xe0`).
    pub indices: Vec<u16>,
    /// The MOPY flags, one a face (`group+0xdc`).
    pub face_flags: Vec<u8>,
    /// The MOPY materials, one a face (its second byte).
    pub face_materials: Vec<u8>,
    /// MOBN.
    pub nodes: Vec<BspNode>,
    /// MOBR, the leaves' face lists.
    pub refs: Vec<u16>,
    /// The group's run of the root's portal references, first and count (`group+0x50`, `+0x54` of
    /// `0x7af520`).
    pub portal_refs: (u16, u16),
    /// MLIQ, as the group's read keeps it; `None` for a group without one.
    pub liquid: Option<GroupLiquid>,
    /// The group's key in the node cache of leaf digests ([`Digests`]).
    pub digests: Digests,
}

/// A group's key in the BSP node cache (`0x79b1f0`, CVar `bspcache`): a number of its own, taken at
/// the group's first lookup and never given to another group. A copy takes a new one, so that a
/// copy changed afterwards never reads the original's digests; two groups with the same fields are
/// equal whatever their keys. A group must not change after its first lookup: the cache would
/// keep the digests of its old faces.
#[derive(Debug, Default)]
pub struct Digests(OnceLock<u64>);

impl Clone for Digests {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for Digests {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The next group key ([`Digests`]); 0 is never given.
static NEXT_GROUP_KEY: AtomicU64 = AtomicU64::new(1);

impl Digests {
    fn key(&self) -> u64 {
        *self
            .0
            .get_or_init(|| NEXT_GROUP_KEY.fetch_add(1, Ordering::Relaxed))
    }
}

/// The node cache's sets (`0x79b207`, `and edx,0x7f`) and ways a set (`0x79b22d`).
const CACHE_SETS: usize = 128;
const CACHE_WAYS: usize = 8;

/// The BSP node cache (`0x79b1f0`): 128 sets of 8 slots, each slot one node's digest. A node's set
/// comes from its key; a lookup scans the set's slots in turn and takes the one that holds the
/// node, or builds the digest (`0x79ae80`) into the first empty one, where the scan stops
/// (`0x79b21f`-`0x79b225`); in a full set, into the slot one round-robin count for all sets names
/// (`0xcdf7bc`, `+1 & 7`). A slot also keeps a leaf too big for a digest, which then
/// gives none. A digest depends only on the group's fixed fields, so which slot a node takes, or
/// whether it is built again after it was put out, changes only the time. One cache a thread.
#[derive(Default)]
struct NodeCache {
    /// Each slot's group key and node, `None` while empty; no slots until the first lookup.
    keys: Vec<Option<(u64, u32)>>,
    slots: Vec<CacheSlot>,
    round: usize,
    /// A digest build's places of the vertices met so far (12340 hashes them, `& 0x3ff`).
    place: std::collections::HashMap<u16, u16>,
}

/// One node's digest (`0x2460` bytes a slot in 12340): the leaf's distinct vertices in the order
/// its faces first name them, as indices into the group's MOVT, and each face's three corners as
/// places in that list; `fits` false for a leaf of more than 300 faces or 450 vertices
/// (`0x79aed4`, `0x79af5d`; the slot's state at `+0x4`, `0x79b28b`).
#[derive(Default)]
struct CacheSlot {
    fits: bool,
    vertices: Vec<u16>,
    corners: Vec<u16>,
}

impl NodeCache {
    /// The node's set: its key's bits mixed with its number, as 12340 mixes the node's address
    /// with its count (`0x79b1f9`-`0x79b207`).
    fn set(key: u64, node: u32) -> usize {
        ((key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as u32 ^ node) as usize & (CACHE_SETS - 1)
    }

    /// The slot holding `node` of `group`, built now if no slot holds it.
    fn lookup(&mut self, group: &Group, node: usize) -> usize {
        if self.keys.is_empty() {
            self.keys = vec![None; CACHE_SETS * CACHE_WAYS];
            self.slots = (0..CACHE_SETS * CACHE_WAYS)
                .map(|_| CacheSlot::default())
                .collect();
        }
        let key = (group.digests.key(), node as u32);
        let set = Self::set(key.0, key.1);
        let mut empty = None;
        for way in 0..CACHE_WAYS {
            match self.keys[set * CACHE_WAYS + way] {
                Some(k) if k == key => return set * CACHE_WAYS + way,
                None => {
                    empty = Some(way);
                    break;
                }
                Some(_) => {}
            }
        }
        let way = empty.unwrap_or_else(|| {
            self.round = self.round.wrapping_add(1);
            self.round & (CACHE_WAYS - 1)
        });
        let at = set * CACHE_WAYS + way;
        self.keys[at] = Some(key);
        self.slots[at].build(group, node, &mut self.place);
        at
    }
}

impl CacheSlot {
    /// The node's digest (`0x79ae80`).
    fn build(
        &mut self,
        group: &Group,
        node: usize,
        place: &mut std::collections::HashMap<u16, u16>,
    ) {
        place.clear();
        self.vertices.clear();
        self.corners.clear();
        self.fits = false;
        let Some(n) = group.nodes.get(node) else {
            return;
        };
        let start = n.start as usize;
        let faces = group
            .refs
            .get(start..start + usize::from(n.count))
            .unwrap_or(&[]);
        if faces.len() > DIGEST_FACES {
            return;
        }
        for &face in faces {
            for j in 0..3 {
                let Some(&v) = group.indices.get(3 * usize::from(face) + j) else {
                    return;
                };
                let at = match place.get(&v) {
                    Some(&at) => at,
                    None => {
                        if self.vertices.len() >= DIGEST_VERTICES {
                            return;
                        }
                        let at = self.vertices.len() as u16;
                        place.insert(v, at);
                        self.vertices.push(v);
                        at
                    }
                };
                self.corners.push(at);
            }
        }
        self.fits = true;
    }
}

/// A WMO root and its groups as the client holds them (`mapObj`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    /// The MOHD box (`mapObj+0x1a8`).
    pub bounds: Bounds,
    /// The MOGI boxes, one a group (`mapObj+0x130`).
    pub group_bounds: Vec<Bounds>,
    /// The MOGI flags, one a group, which the object links read (`0x7ae7b0`).
    pub group_flags: Vec<u32>,
    /// The MOMT ground types, one a material: a `TerrainType` id (`mapObj+0x160`, `+0x20`).
    pub ground_types: Vec<u32>,
    /// Whether each MOMT material is blended (`mapObj+0x160`, `+0x8` not 0).
    pub blended: Vec<bool>,
    /// The portals between the groups.
    pub portals: Portals,
    /// The root is read (`mapObj+0x1e0`).
    pub loaded: bool,
    /// Each group's file, `None` while it is not read (`mapObj+0x1f8`, bit 0 of `group+0x198`).
    pub groups: Vec<Option<Arc<Group>>>,
}

/// A MODF entry, the fields the map places a WMO by.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    /// The entry's unique id, which the map keeps one def per.
    pub unique_id: u32,
    /// The position as the file stores it, y up.
    pub position: [f32; 3],
    /// The rotation in degrees as the file stores it.
    pub rotation: [f32; 3],
    /// The box as the file stores it, min then max, y up.
    pub extents: [[f32; 3]; 2],
}

/// One group of a placed WMO (a node of `def+0x11c`).
#[derive(Clone, Debug, Default)]
pub struct PlacedGroup {
    /// The group's index into the root's groups (`group+0x50`).
    pub index: u32,
    /// The MOGI box turned into the world (`group+0x24`).
    pub bounds: Bounds,
    /// The doodads the group's MODR places, of set 0 and the placement's set (`group+0x78`).
    pub doodads: Vec<Arc<Doodad>>,
    /// The game objects inside the group (`group+0x84`).
    pub objects: Vec<Arc<Entity>>,
}

/// A placed WMO, the fields of its def the query reads.
#[derive(Clone, Debug, Default)]
pub struct PlacedWmo {
    pub unique_id: u32,
    /// The def's flags (`def+0xc`).
    pub flags: u32,
    /// The id its faces carry (`def+0x148`), 0 for a map's own WMOs.
    pub id: u64,
    /// Model space to world (`def+0x70`).
    pub matrix: Matrix,
    /// World to model space (`def+0xb0`).
    pub inverse: Matrix,
    /// The world box (`def+0x48`): the placement's own box until the root is read.
    pub bounds: Bounds,
    /// The root (`def+0xf4`); a def without one answers nothing.
    pub model: Option<Arc<Model>>,
    /// The groups, linked once the root is read (`def+0x11c`).
    pub groups: Vec<PlacedGroup>,
}

impl PlacedWmo {
    /// A WMO placed by `p` as the map builds its def (`0x7bf460`; `0x7bf8b0` for a map that is one
    /// WMO, whose `centre` is zero): the y-up position into the map's frame about `centre`, turned
    /// about z by the file's y plus `π`, about y by its x and about x by its z.
    pub fn new(p: &Placement, centre: Vec3) -> Self {
        let f = f64::from;
        let (cx, cy, cz) = (f(centre.x), f(centre.y), f(centre.z));
        let [px, py, pz] = p.position.map(f);
        let mut m = IDENTITY;
        m.rows[3] = [store(cx + -pz), store(-px + cy), store(cz + py), 1.0];
        let k = f(DEG_TO_RAD);
        let [rx, ry, rz] = p.rotation.map(f);
        let about_x = store(rz * k);
        let about_y = store(rx * k);
        let about_z = store(k * ry + f(PI));
        matrix::turn_z(&mut m, about_z);
        matrix::turn_y(&mut m, about_y);
        matrix::turn_x(&mut m, about_x);
        let [lo, hi] = p.extents.map(|v| v.map(f));
        let bounds = Bounds::new(
            Vec3::new(store(-hi[2] + cx), store(-hi[0] + cy), store(lo[1] + cz)),
            Vec3::new(store(-lo[2] + cx), store(-lo[0] + cy), store(hi[1] + cz)),
        );
        Self {
            unique_id: p.unique_id,
            flags: 0,
            id: 0,
            inverse: matrix::affine_inverse(&m),
            matrix: m,
            bounds,
            model: None,
            groups: Vec::new(),
        }
    }

    /// Links the def to its read root (`0x7b5d00`): the world box from the root's, and one group
    /// a MOGI entry (`0x7bde50`), each with its box turned into the world. The groups' doodads
    /// ([`Self::add_doodad`]) and objects are the caller's to add.
    pub fn prepare(&mut self, model: Arc<Model>) {
        self.flags |= DEF_PREPARED;
        self.bounds = matrix::turned_box(&self.matrix, &model.bounds);
        self.groups = model
            .group_bounds
            .iter()
            .enumerate()
            .map(|(i, b)| PlacedGroup {
                index: i as u32,
                bounds: matrix::turned_box(&self.matrix, b),
                ..PlacedGroup::default()
            })
            .collect();
        self.model = Some(model);
    }

    /// The world sphere of group `group` (`group+0x3c`, from the MOGI box at `0x7ae670` through
    /// the def matrix): the MOGI box's centre and half-diagonal before any doodad grows the box.
    pub fn group_sphere(&self, group: usize) -> Option<(Vec3, f32)> {
        let model = self.model.as_ref()?;
        let b = model.group_bounds.get(group)?;
        let local = Vec3::new(
            (b.min.x + b.max.x) * 0.5,
            (b.min.y + b.max.y) * 0.5,
            (b.min.z + b.max.z) * 0.5,
        );
        let (ex, ey, ez) = (b.max.x - local.x, b.max.y - local.y, b.max.z - local.z);
        let radius = (ex * ex + ey * ey + ez * ez).sqrt();
        Some((matrix::transform(local, &self.matrix), radius))
    }

    /// A MODD entry of this WMO placed as `0x7bef40` builds it: its position through the def's
    /// matrix (`0x4c2300`), its boxes as `0x7bdb10` sets them once the model is read.
    pub fn doodad(
        &self,
        unique_id: u32,
        position: Vec3,
        rotation: [f32; 4],
        scale: f32,
        model: Arc<doodad::Model>,
    ) -> Doodad {
        let m = doodad_matrix(position, rotation, scale, &self.matrix);
        let at = matrix::transform(position, &self.matrix);
        Doodad::loaded(unique_id, 0, m, at, model)
    }

    /// Links `d` into the group at `group` (`0x7bf740`); a read doodad grows the group's box and
    /// the def's by its own (`0x7b55e0`, `0x7b4fa0`).
    pub fn add_doodad(&mut self, group: usize, d: Arc<Doodad>) {
        if d.pending.is_none() {
            let g = &mut self.groups[group];
            g.bounds = g.bounds.union(&d.extent);
            self.bounds = self.bounds.union(&d.extent);
        }
        self.groups[group].doodads.push(d);
    }
}

/// A WMO doodad's matrix (`0x7bef40`): its MODD position, rotation and scale, then the def's.
pub fn doodad_matrix(position: Vec3, rotation: [f32; 4], scale: f32, def: &Matrix) -> Matrix {
    let mut m = IDENTITY;
    matrix::translate(&mut m, position);
    matrix::rotate(&mut m, rotation);
    matrix::resize(&mut m, scale);
    matrix::mul(&m, def)
}

/// A destructible building's stand-in while it is not built (a node of `0xaeede8`): a sphere the
/// query box must stay clear of.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sphere {
    /// The centre (`+0xc`).
    pub centre: Vec3,
    /// The radius (`+0x18`).
    pub radius: f32,
}

/// The query box's centre, as `f64` and stored, and the box about it (`0x7a5610`).
fn centred_box(query: &Bounds) -> ([f64; 3], Vec3, Bounds) {
    let f = f64::from;
    let half = f(HALF);
    let cx = (f(query.max.x) + f(query.min.x)) * half;
    let cy = (f(query.max.y) + f(query.min.y)) * half;
    let cz = (f(query.max.z) + f(query.min.z)) * half;
    let centre = Vec3::new(store(cx), store(cy), store(cz));
    let centred = Bounds::new(
        Vec3::new(
            store(f(query.min.x) + -cx),
            store(f(query.min.y) + -cy),
            store(f(query.min.z) + -cz),
        ),
        Vec3::new(
            store(f(query.max.x) + -cx),
            store(f(query.max.y) + -cy),
            store(f(query.max.z) + -cz),
        ),
    );
    ([cx, cy, cz], centre, centred)
}

/// The query box in the def's model space, from its centre and the box about it.
fn local_box(def: &PlacedWmo, centre: Vec3, centred: &Bounds) -> Bounds {
    let f = f64::from;
    let c = matrix::transform(centre, &def.inverse);
    let turned = matrix::turned_box_3x3(&def.inverse, centred);
    Bounds::new(
        Vec3::new(
            store(f(turned.min.x) + f(c.x)),
            store(f(turned.min.y) + f(c.y)),
            store(f(turned.min.z) + f(c.z)),
        ),
        Vec3::new(
            store(f(c.x) + f(turned.max.x)),
            store(f(c.y) + f(turned.max.y)),
            store(f(c.z) + f(turned.max.z)),
        ),
    )
}

/// The map objects' share of the camera's box query (`0x7a4ee0`) and of a decal's (`0x7a6940`): the
/// building faces and the liquid `flags` names, of the defs without the flag `skipped`. Unlike
/// [`map_object_facets`] it leaves out the groups' doodads and game objects, and passes a def or a
/// group not loaded yet.
pub fn open_facets(
    defs: &[Arc<PlacedWmo>],
    query: &Bounds,
    flags: u32,
    skipped: u32,
    liquid_flags: &dyn Fn(u32) -> u32,
    facets: &mut Vec<Facet>,
) {
    let (_, centre, centred) = centred_box(query);
    let mut ids = Vec::new();
    for def in defs {
        if def.flags & skipped != 0 || !overlaps(query, &def.bounds) {
            continue;
        }
        let Some(model) = def.model.as_ref().filter(|m| m.loaded) else {
            continue;
        };
        let local = local_box(def, centre, &centred);
        // `0x7cb180`: the faces for a WMO kind, the liquid for a liquid one.
        if flags & WMO != 0 {
            wmo_facets(model, def, &local, flags, liquid_flags, facets, &mut ids);
        } else if flags & LIQUID != 0 {
            liquid::map_object_liquid(model, def, &local, flags, liquid_flags, facets, &mut ids);
        }
    }
}

/// The map objects' facets (`0x7a55e0`): fails for a query near a pending building, or reaching
/// a map object not loaded yet unless it is for the unit the client moves. `liquid_flags` gives a
/// LiquidType's flags.
#[allow(clippy::too_many_arguments)]
pub fn map_object_facets(
    spheres: &[Sphere],
    defs: &[Arc<PlacedWmo>],
    layer: Option<&dyn ObjectLayer>,
    body: &Bounds,
    query: &Bounds,
    flags: u32,
    liquid_flags: &dyn Fn(u32) -> u32,
    visited: &mut Visited,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) -> bool {
    let f = f64::from;
    let ([cx, cy, cz], centre, centred) = centred_box(query);
    // `0x7a56a6`: the query's sphere must not reach into a pending building's.
    for s in spheres {
        let (dx, dy, dz) = (
            f(query.max.x) - f(query.min.x),
            f(query.max.y) - f(query.min.y),
            f(query.max.z) - f(query.min.z),
        );
        let r = ((dz * dz + dy * dy) + dx * dx).sqrt() + f(s.radius);
        let (ex, ey, ez) = (f(s.centre.x) - cx, f(s.centre.y) - cy, f(s.centre.z) - cz);
        let q = (ez * ez + ey * ey) + ex * ex;
        if q < r * r {
            return false;
        }
    }
    for def in defs {
        if def.flags & DEF_NOT_SOLID != 0 {
            continue;
        }
        let Some(model) = &def.model else { continue };
        if !overlaps(query, &def.bounds) {
            continue;
        }
        if !model.loaded || def.groups.is_empty() {
            // `0x7a59f7`: a wall of the def's box for the unit the client moves, if it is clear of it.
            if flags & ACTIVE_MOVER == 0 || overlaps(&def.bounds, body) {
                return false;
            }
            box_faces(&def.bounds, facets, ids);
            continue;
        }
        let local = local_box(def, centre, &centred);
        // `0x7ae7e0`: the local box must reach the root's.
        if model.loaded && overlaps(&model.bounds, &local) {
            if flags & WMO != 0 {
                wmo_facets(model, def, &local, flags, liquid_flags, facets, ids);
            }
            // `0x7a58d2`: the WMO's liquid.
            if flags & LIQUID != 0 {
                liquid::map_object_liquid(model, def, &local, flags, liquid_flags, facets, ids);
            }
        }
        for g in &def.groups {
            if !overlaps(query, &g.bounds) {
                continue;
            }
            // `0x7ae4c0`: the group's file is read.
            let read = model.loaded
                && model
                    .groups
                    .get(g.index as usize)
                    .is_some_and(Option::is_some);
            if !read {
                if flags & ACTIVE_MOVER == 0 {
                    return false;
                }
                box_faces(&g.bounds, facets, ids);
                continue;
            }
            if flags & (DOODADS | ID_DOODADS) != 0 {
                doodad::chunk_doodads(&g.doodads, query, flags, visited, facets, ids);
            }
            if flags & OBJECTS != 0 {
                object::entity_facets(&g.objects, layer, query, flags, visited, facets, ids);
            }
        }
    }
    true
}

/// A batch of the table (`0xcd8080`): a group's faces the face query met (`0x7c7ae0`), or its
/// liquid's triangles (`0x7c94b0`), batched as the client batches them before turning them into
/// facets.
enum Batch<'a> {
    Faces(&'a Group, Vec<u16>),
    Liquid(&'a GroupLiquid, Vec<[u16; 3]>),
}

/// The batch table's fill (`0xcb752c`, `0xcb7534`, `0xcb7530`), reset per def (`0x7a5871`).
#[derive(Default)]
pub(crate) struct Table {
    batches: u32,
    indices: u32,
    faces: u32,
}

impl Table {
    /// A liquid batch asking for `indices` indices (`0x7a6140`, `0x7a6190`): false with no batch
    /// left or no room for the indices, the batch then holding no face.
    pub(crate) fn liquid(&mut self, indices: u32) -> bool {
        if self.batches + 1 >= MAX_BATCHES {
            return false;
        }
        self.batches += 1;
        if self.indices.wrapping_add(indices) >= MAX_INDICES {
            return false;
        }
        self.indices += indices;
        true
    }
}

/// The faces the WMO's groups hold in the local box `local`, each group's liquid after its faces
/// for a liquid query (`0x7cb833`), as facets with the def's id (`0x7aef00`, then `0x782740`).
fn wmo_facets(
    model: &Model,
    def: &PlacedWmo,
    local: &Bounds,
    flags: u32,
    liquid_flags: &dyn Fn(u32) -> u32,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) {
    let ignore = ignore_flags(flags);
    let mut table = Table::default();
    let mut batches = Vec::new();
    for (i, b) in model.group_bounds.iter().enumerate() {
        if !overlaps(local, b) {
            continue;
        }
        let Some(Some(group)) = model.groups.get(i) else {
            continue;
        };
        if group.flags & GROUP_SKIPPED != 0 {
            continue;
        }
        let hits = group_faces(group, local, ignore);
        // `0x7c7d2e`: a batch for one to `0x2000` faces, if the table has room (`0x7c7710`).
        let n = hits.len() as u32;
        if n != 0
            && n <= MAX_TESTED as u32
            && table.batches + 1 < MAX_BATCHES
            && table.indices + 3 * n < MAX_INDICES
            && table.faces + n < MAX_FACES
        {
            table.batches += 1;
            table.indices += 3 * n;
            table.faces += n;
            batches.push(Batch::Faces(group, hits));
        }
        if flags & LIQUID == 0 {
            continue;
        }
        let Some(l) = &group.liquid else { continue };
        if let Some((faces, n)) = liquid::group_liquid_tris(l, local, flags, liquid_flags) {
            if table.liquid(n) {
                batches.push(Batch::Liquid(l, faces));
            }
        }
    }
    let start = facets.len();
    for b in &batches {
        match b {
            Batch::Faces(group, faces) => {
                for &face in faces {
                    let k = 3 * usize::from(face);
                    let v = |j: usize| group.vertices[usize::from(group.indices[k + j])];
                    facets.push(triangle_facet(v(0), v(1), v(2), &def.matrix));
                }
            }
            Batch::Liquid(l, faces) => liquid::push_faces(faces, &l.vertices, &def.matrix, facets),
        }
    }
    ids.resize(start, 0);
    ids.resize(facets.len(), def.id);
}

/// The MOPY flags a query skips (`0x7ae140`).
pub(crate) fn ignore_flags(flags: u32) -> u32 {
    if flags & 0x80 != 0 {
        return 0x2ca;
    }
    let mut ignore = 0xee;
    if flags & 0x10 != 0 {
        ignore = 0xc6;
    }
    if flags & 0x20 != 0 {
        ignore &= !0x24;
    }
    if flags & 0x40 == 0 {
        ignore &= !0x2;
    }
    if flags & 0x4000 == 0 {
        ignore &= !0x40;
    }
    if flags & 0x100_0000 != 0 {
        if flags & 0x4000_0000 != 0 {
            return 0xffff_fcdb;
        }
        ignore |= 0x100;
    }
    ignore
}

/// One group's face query (`0x7cb7b0`): the faces in `local` not of a kind `ignore` names, in the
/// order the BSP walk meets them.
fn group_faces(group: &Group, local: &Bounds, ignore: u32) -> Vec<u16> {
    SCRATCH.with_borrow_mut(|scratch| {
        scratch.fit(group.face_flags.len());
        let mut q = Query {
            group,
            local,
            ray: None,
            ignore: (ignore | u32::from(FACE_MET)) as u16,
            blended: &[],
            scratch,
            tested: 0,
            hits: Vec::new(),
        };
        if !group.nodes.is_empty() {
            q.walk(0, local, &group.bounds);
        }
        q.scratch.clear_met();
        q.hits
    })
}

/// A mask bit: a ray passes a face of a blended material (`0x7c6c6b`).
const PASS_BLENDED: u16 = 0x100;
/// A mask bit: a ray passes a face of any other material, or of none (`0x7c6c73`).
const PASS_OPAQUE: u16 = 0x200;

/// The faces a ray's walk skips, besides one it has met.
#[derive(Clone, Copy, Debug)]
pub struct RaySkips<'a> {
    /// The MOPY flags, and the kinds of material: `0x100` the blended ones, `0x200` the others.
    pub flags: u16,
    /// The root's [`Model::blended`].
    pub blended: &'a [bool],
}

/// The faces a link cast skips (`0x7c78ca`).
pub(crate) const LINK_SKIPS: RaySkips = RaySkips {
    flags: 0x02,
    blended: &[],
};

/// How far a ray's box reaches past its ends for the digest's outcodes (`0x9f1968`).
const RAY_BOX_SLACK: f32 = 0.01;

/// A ray's box for a leaf digest's outcodes (`0x7c67d9`-`0x7c682f`): the least and the most of
/// its two ends on each axis, less and plus [`RAY_BOX_SLACK`], kept in the unit's 53 bits.
#[derive(Clone, Copy)]
struct RayBox {
    lo: [f64; 3],
    hi: [f64; 3],
}

impl RayBox {
    fn new(from: Vec3, to: Vec3) -> Self {
        let slack = f64::from(RAY_BOX_SLACK);
        let (a, b) = ([from.x, from.y, from.z], [to.x, to.y, to.z]);
        let lo = [0, 1, 2].map(|i| f64::from(a[i].min(b[i])) - slack);
        let hi = [0, 1, 2].map(|i| f64::from(a[i].max(b[i])) + slack);
        Self { lo, hi }
    }

    /// A vertex's outcode (`0x7c6842`-`0x7c6894`): strictly outside each side.
    fn code(&self, v: Vec3) -> u8 {
        let v = [f64::from(v.x), f64::from(v.y), f64::from(v.z)];
        let mut c = 0u8;
        for (i, (out_lo, out_hi)) in [(0x20, 0x10), (0x8, 0x4), (0x2, 0x1)]
            .into_iter()
            .enumerate()
        {
            if self.lo[i] > v[i] {
                c |= out_lo;
            }
            if self.hi[i] < v[i] {
                c |= out_hi;
            }
        }
        c
    }
}

/// One group's walk along a ray (`0x7cb260`): the faces of each BSP leaf the walk reaches that
/// it tests, each at most once (`0x80`, the met mark, `0x7c6644`), none that its [`RaySkips`] name, at most `0x2000` (`0xd2dbf8`); a leaf small enough for a
/// digest (the node cache, CVar `bspcache`, on by default: `0x7c6790`) passes only the faces its
/// vertices' outcodes leave against the ray's box (`0x7c6b2c`). The marks clear when the walk
/// ends (`0x7c7610`).
pub struct RayFaces<'a> {
    q: Query<'a>,
}

/// Runs `walk` over one group's [`RayFaces`] for the ray `from` -> `to` in the group's space.
pub fn ray_faces<R>(
    group: &Group,
    from: Vec3,
    to: Vec3,
    skips: RaySkips<'_>,
    walk: impl FnOnce(&mut RayFaces<'_>) -> R,
) -> R {
    SCRATCH.with_borrow_mut(|scratch| {
        scratch.fit(group.face_flags.len());
        let hits = std::mem::take(&mut scratch.ray_hits);
        let mut faces = RayFaces {
            q: Query {
                group,
                local: &group.bounds,
                ray: Some(RayBox::new(from, to)),
                ignore: skips.flags | u16::from(FACE_MET),
                blended: skips.blended,
                scratch,
                tested: 0,
                hits,
            },
        };
        let r = walk(&mut faces);
        let Query {
            scratch, mut hits, ..
        } = faces.q;
        scratch.clear_met();
        hits.clear();
        scratch.ray_hits = hits;
        r
    })
}

impl RayFaces<'_> {
    /// The faces of leaf `node` the walk tests, in their order (`0x7c9ab0`).
    pub fn leaf(&mut self, node: usize, mut test: impl FnMut(usize)) {
        self.q.hits.clear();
        self.q.leaf(node);
        for &face in &self.q.hits {
            test(usize::from(face));
        }
    }
}

/// A vertex's outcode against a query box, the faces' planes inclusive (`0x7c74f0`).
fn box_code(b: &Bounds, v: Vec3) -> u8 {
    u8::from(b.min.x >= v.x) << 5
        | u8::from(b.max.x <= v.x) << 4
        | u8::from(b.min.y >= v.y) << 3
        | u8::from(b.max.y <= v.y) << 2
        | u8::from(b.min.z >= v.z) << 1
        | u8::from(b.max.z <= v.z)
}

/// A face query's reused marks, the faces met and the digest's vertices, each listed for clearing.
#[derive(Default)]
struct Scratch {
    met: Vec<u64>,
    met_faces: Vec<u16>,
    /// A ray walk's faces of one leaf, kept for the next walk.
    ray_hits: Vec<u16>,
    /// A digest pass's outcodes, one a vertex of the leaf's digest, [`NO_CODE`] until worked out.
    codes: Vec<u16>,
    /// The node cache of leaf digests ([`NodeCache`]).
    cache: NodeCache,
}

/// A digest vertex whose outcode is not worked out yet.
const NO_CODE: u16 = 0xffff;

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
}

impl Scratch {
    /// Room for `faces` faces' marks and any `u16` vertex index.
    fn fit(&mut self, faces: usize) {
        let words = faces.div_ceil(64);
        if self.met.len() < words {
            self.met.resize(words, 0);
        }
    }

    fn met(&self, face: usize) -> bool {
        self.met[face >> 6] >> (face & 63) & 1 != 0
    }

    fn meet(&mut self, face: u16) {
        self.met[usize::from(face) >> 6] |= 1 << (face & 63);
        self.met_faces.push(face);
    }

    fn clear_met(&mut self) {
        for &f in &self.met_faces {
            self.met[usize::from(f) >> 6] = 0;
        }
        self.met_faces.clear();
    }
}

/// A group face query's state (`0x7cb7b0`'s locals and the lists at `0xd25bf8`, `0xd29bf8`).
struct Query<'a> {
    group: &'a Group,
    /// The query box in the group's space; the outcodes test against it.
    local: &'a Bounds,
    /// A ray's walk ([`RayFaces`]): its box, the outcodes' strict bounds in the unit's 53 bits.
    /// `None` for a box query.
    ray: Option<RayBox>,
    /// The skipped flags with [`FACE_MET`].
    ignore: u16,
    /// A ray's [`RaySkips::blended`].
    blended: &'a [bool],
    /// The faces tested, which count as [`FACE_MET`] on top of their MOPY flags.
    scratch: &'a mut Scratch,
    tested: usize,
    hits: Vec<u16>,
}

fn axis(v: &Vec3, a: usize) -> f32 {
    match a {
        0 => v.x,
        1 => v.y,
        _ => v.z,
    }
}

fn set_axis(v: &mut Vec3, a: usize, x: f32) {
    match a {
        0 => v.x = x,
        1 => v.y = x,
        _ => v.z = x,
    }
}

impl Query<'_> {
    /// The walk from `node` with its bounds `b` for the box `q` (`0x7ca920`).
    fn walk(&mut self, node: u16, q: &Bounds, b: &Bounds) {
        let Some(&n) = self.group.nodes.get(usize::from(node)) else {
            return;
        };
        if n.flags & LEAF != 0 {
            self.leaf(usize::from(node));
            return;
        }
        let a = usize::from(n.flags & 3).min(2);
        // `0x7ca95f`: the node's bounds must reach the box; NaN goes on.
        if axis(&b.min, a) > axis(&q.max, a) || axis(&b.max, a) < axis(&q.min, a) {
            return;
        }
        let mut above = *b;
        set_axis(&mut above.min, a, n.dist);
        let mut below = *b;
        set_axis(&mut below.max, a, n.dist);
        if n.dist < axis(&q.min, a) {
            if n.pos != NO_CHILD {
                self.walk(n.pos, q, &above);
            }
            return;
        }
        if n.dist > axis(&q.max, a) {
            if n.neg != NO_CHILD {
                self.walk(n.neg, q, &below);
            }
            return;
        }
        if n.pos != NO_CHILD {
            let mut part = *q;
            set_axis(&mut part.min, a, n.dist);
            self.walk(n.pos, &part, &above);
        }
        if n.neg != NO_CHILD {
            let mut part = *q;
            set_axis(&mut part.max, a, n.dist);
            self.walk(n.neg, &part, &below);
        }
    }

    /// A leaf's faces (`0x7ca8c0`): through the node's cached digest (`0x7c7230`) when the node
    /// is small enough for one, else face by face (`0x7c9b10`).
    fn leaf(&mut self, node: usize) {
        let group = self.group;
        let Some(n) = group.nodes.get(node) else {
            return;
        };
        let start = n.start as usize;
        let faces = group
            .refs
            .get(start..start + usize::from(n.count))
            .unwrap_or(&[]);
        if 3 * faces.len() <= DIGEST_VERTICES {
            match self.ray {
                Some(ray) => self.small_leaf(faces, |v| ray.code(v)),
                None => {
                    let b = *self.local;
                    self.small_leaf(faces, |v| box_code(&b, v));
                }
            }
            return;
        }
        let mut cache = std::mem::take(&mut self.scratch.cache);
        let slot = cache.lookup(group, node);
        let fits = cache.slots[slot].fits;
        if fits {
            self.digest(&cache.slots[slot], faces);
        }
        self.scratch.cache = cache;
        if fits {
            return;
        }
        if self.ray.is_some() {
            for &face in faces {
                self.ray_face(face);
            }
        } else {
            for &face in faces {
                self.one_face(face);
            }
        }
    }

    /// Whether face `i` is of a skipped kind or met already.
    fn skipped(&self, i: usize) -> bool {
        (self.ignore as u8) & self.group.face_flags[i] != 0
            || self.passes_material(i)
            || self.scratch.met(i)
    }

    /// Whether face `i` is of a kind of material the ray passes (`0x7c6c51`-`0x7c6c79`); a box
    /// query reads the flags alone (`0x7c9b10`).
    fn passes_material(&self, i: usize) -> bool {
        if self.ray.is_none() || self.ignore & (PASS_BLENDED | PASS_OPAQUE) == 0 {
            return false;
        }
        let material = self.group.face_materials.get(i).copied().unwrap_or(0xff);
        // Material `0xff` is none, whatever the table holds there.
        let blended = material != 0xff && self.blended.get(usize::from(material)) == Some(&true);
        self.ignore & if blended { PASS_BLENDED } else { PASS_OPAQUE } != 0
    }

    fn vertex(&self, face: u16, j: usize) -> Vec3 {
        let i = self.group.indices[3 * usize::from(face) + j];
        self.group.vertices[usize::from(i)]
    }

    /// Takes `face` into the tested list and marks it; false once the list is full.
    fn take(&mut self, face: u16) -> bool {
        if self.tested >= MAX_TESTED {
            return false;
        }
        self.tested += 1;
        self.scratch.meet(face);
        true
    }

    /// The digest's pass over a leaf (`0x7c74f0`): each face not skipped and not met, outcoded
    /// by its vertices against the query box with the faces' planes inclusive. Each of the
    /// digest's vertices is outcoded once, when a face first needs it.
    fn digest(&mut self, d: &CacheSlot, faces: &[u16]) {
        let b = self.local;
        let ray = self.ray;
        let code = |v: Vec3| ray.map_or_else(|| box_code(b, v), |r| r.code(v));
        let group = self.group;
        let vertices = &d.vertices[..];
        let corners = &d.corners[..3 * faces.len()];
        let mut codes = std::mem::take(&mut self.scratch.codes);
        codes.clear();
        codes.resize(vertices.len(), NO_CODE);
        for (k, &face) in faces.iter().enumerate() {
            let i = usize::from(face);
            let original = group.face_flags[i] & 0x7f;
            if self.ignore & u16::from(original) != 0 {
                continue;
            }
            if self.skipped(i) {
                continue;
            }
            if !self.take(face) {
                break;
            }
            let mut c = 0xffu8;
            for &at in &corners[3 * k..3 * k + 3] {
                let at = usize::from(at);
                if codes[at] == NO_CODE {
                    codes[at] = u16::from(code(group.vertices[usize::from(vertices[at])]));
                }
                c &= codes[at] as u8;
            }
            if c & 0x3f == 0 {
                self.hits.push(face);
            }
        }
        self.scratch.codes = codes;
    }

    /// [`Self::digest`]'s answer at a leaf that always fits one, from the faces alone: to list a
    /// leaf's vertices and look the list up takes longer than to outcode them.
    fn small_leaf(&mut self, faces: &[u16], code: impl Fn(Vec3) -> u8) {
        let group = self.group;
        for &face in faces {
            let i = usize::from(face);
            if self.skipped(i) {
                continue;
            }
            if !self.take(face) {
                break;
            }
            let corners = group.indices.get(3 * i..3 * i + 3).unwrap_or(&[]);
            let outside = corners.iter().fold(0x3f, |c, &v| {
                c & group.vertices.get(usize::from(v)).map_or(0, |&v| code(v))
            });
            if outside == 0 {
                self.hits.push(face);
            }
        }
    }

    /// One face by itself on a ray's walk (`0x7c6600`): marked and kept, with no outcodes.
    fn ray_face(&mut self, face: u16) {
        if self.skipped(usize::from(face)) || !self.take(face) {
            return;
        }
        self.hits.push(face);
    }

    /// One face by itself (`0x7c9b10`): kept unless all three vertices lie outside one face of
    /// the box (`0x7c7a00`).
    fn one_face(&mut self, face: u16) {
        let i = usize::from(face);
        if self.skipped(i) {
            return;
        }
        if !self.take(face) {
            return;
        }
        let v = [
            self.vertex(face, 0),
            self.vertex(face, 1),
            self.vertex(face, 2),
        ];
        let b = self.local;
        let negative = |x: f64| store(x).is_sign_negative();
        for a in 0..3 {
            let (lo, hi) = (f64::from(axis(&b.min, a)), f64::from(axis(&b.max, a)));
            let above = v.iter().all(|p| negative(hi - f64::from(axis(p, a))));
            let below = v.iter().all(|p| negative(f64::from(axis(p, a)) - lo));
            if above || below {
                return;
            }
        }
        self.hits.push(face);
    }
}

/// A batched triangle as a facet (`0x782740`, the SSE path): the normal from the model-space
/// edges, turned by the def's 3×3 and normalised with `rsqrtss`, the vertices through the matrix,
/// the plane through the first.
pub fn triangle_facet(a: Vec3, b: Vec3, c: Vec3, m: &Matrix) -> Facet {
    let f = f64::from;
    let (dx, dy, dz) = (f(b.x) - f(a.x), f(b.y) - f(a.y), f(b.z) - f(a.z));
    let (ex, ey, ez) = (f(c.x) - f(a.x), f(c.y) - f(a.y), f(c.z) - f(a.z));
    let nx = dy * ez - dz * ey;
    let ny = dz * ex - ez * dx;
    let nz = dx * ey - ex * dy;
    let r = |i: usize, j: usize| f(m.rows[i][j]);
    let mut n = Vec3::new(
        store((r(2, 0) * nz + r(1, 0) * ny) + r(0, 0) * nx),
        store((r(2, 1) * nz + r(1, 1) * ny) + r(0, 1) * nx),
        store((ny * r(1, 2) + nz * r(2, 2)) + nx * r(0, 2)),
    );
    let v = [
        matrix::transform(a, m),
        matrix::transform(b, m),
        matrix::transform(c, m),
    ];
    let len2 = (f(n.x) * f(n.x) + f(n.y) * f(n.y)) + f(n.z) * f(n.z);
    if len2 == 0.0 {
        n = Vec3::new(0.0, 0.0, 1.0);
    } else {
        let k = f(rsqrtss(store(len2)));
        n = Vec3::new(store(k * f(n.x)), store(k * f(n.y)), store(k * f(n.z)));
    }
    let p = v[0];
    let d = -((f(p.z) * f(n.z) + f(p.y) * f(n.y)) + f(p.x) * f(n.x));
    Facet {
        plane: Plane::new(n, store(d)),
        v,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-leaf group: a unit square of two faces on z = 0.
    fn square() -> Group {
        Group {
            flags: 0,
            bounds: Bounds::new(Vec3::new(0.0, 0.0, -1.0), Vec3::new(1.0, 1.0, 1.0)),
            vertices: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(1.0, 1.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
            face_flags: vec![0, 0],
            face_materials: vec![0, 0],
            nodes: vec![BspNode {
                flags: LEAF,
                neg: NO_CHILD,
                pos: NO_CHILD,
                count: 2,
                start: 0,
                dist: 0.0,
            }],
            refs: vec![0, 1],
            ..Group::default()
        }
    }

    #[test]
    fn a_box_meets_the_faces_not_wholly_outside_one_of_its_sides() {
        let g = square();
        let away = Bounds::new(Vec3::new(5.0, 0.0, -0.5), Vec3::new(6.0, 1.0, 0.5));
        assert!(group_faces(&g, &away, 0x84).is_empty());
        // A vertex on a side counts as outside it.
        let touching = Bounds::new(Vec3::new(1.0, 0.0, -0.5), Vec3::new(2.0, 1.0, 0.5));
        assert!(group_faces(&g, &touching, 0x84).is_empty());
        let all = Bounds::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(2.0, 2.0, 1.0));
        assert_eq!(group_faces(&g, &all, 0x84), vec![0, 1]);
    }

    /// A ray's box outcodes a vertex as outside a side only when it lies strictly past it
    /// (`0x7c6842`-`0x7c6894`: `test ah,0x41` for the least, `test ah,0x5` / `jp` for the most),
    /// unlike a box's query: a face whose corners lie on the side or past it still meets the ray.
    #[test]
    fn a_rays_box_keeps_a_vertex_on_its_side() {
        let slack = RAY_BOX_SLACK;
        let tested = |g: &Group, x: f32| {
            let mut faces = Vec::new();
            ray_faces(
                g,
                Vec3::new(x, 0.5, 1.0),
                Vec3::new(x, 0.5, -1.0),
                LINK_SKIPS,
                |r| r.leaf(0, |f| faces.push(f)),
            );
            faces
        };
        // The most side: the ray at -0.01 reaches x 0 exactly, where vertices 0 and 3 lie; the
        // others lie past it, at x 1.
        let g = square();
        assert_eq!(f64::from(-slack) + f64::from(slack), 0.0);
        assert_eq!(tested(&g, -slack), vec![0, 1]);
        assert!(tested(&g, -2.0 * slack).is_empty(), "past the side");
        // The least side: the square moved to x -63/64..1/64, vertices 1 and 2 on the side, and
        // the ray at 1/64 + 0.01 (exact in a float), whose box reaches x 1/64 exactly.
        let v = 1.0f32 / 64.0;
        let mut g = square();
        for p in &mut g.vertices {
            p.x += v - 1.0;
        }
        let x = v + slack;
        assert_eq!(f64::from(x) - f64::from(slack), f64::from(v));
        assert_eq!(tested(&g, x), vec![0, 1]);
        assert!(tested(&g, x + slack).is_empty(), "past the side");
    }

    /// The node cache (`0x79ae80`): a leaf takes a digest with at most 300 faces (`0x79aed4`) and
    /// 450 distinct vertices (`0x79af5d`), its vertices in the order its faces first name them and
    /// each face's corners as places in that list; a bigger leaf takes none.
    #[test]
    fn a_leaf_takes_a_digest_up_to_300_faces_and_450_vertices() {
        // Faces 0..=300 share 150 vertices in a strip; faces 301..451 each have three of their
        // own, 450 in all; face 451 adds one more to two of theirs.
        let mut indices = Vec::new();
        for k in 0..301u16 {
            indices.extend([k % 150, (k + 1) % 150, (k + 2) % 150]);
        }
        for k in 0..150u16 {
            indices.extend([150 + 3 * k, 151 + 3 * k, 152 + 3 * k]);
        }
        indices.extend([150, 151, 600]);
        let faces = indices.len() / 3;
        let leaf = |start: u32, count: u16| BspNode {
            flags: LEAF,
            neg: NO_CHILD,
            pos: NO_CHILD,
            count,
            start,
            dist: 0.0,
        };
        let refs: Vec<u16> = (0..301)
            .chain(0..301)
            .chain(301..451)
            .chain(301..452)
            .collect();
        let g = Group {
            vertices: vec![Vec3::new(0.0, 0.0, 0.0); 601],
            indices,
            face_flags: vec![0; faces],
            face_materials: vec![0; faces],
            nodes: vec![
                BspNode {
                    flags: 0,
                    neg: 1,
                    pos: 2,
                    ..BspNode::default()
                },
                leaf(0, 300),
                leaf(301, 301),
                leaf(602, 150),
                leaf(752, 151),
            ],
            refs,
            ..Group::default()
        };
        let mut cache = NodeCache::default();
        let at = cache.lookup(&g, 1);
        let strip = &cache.slots[at];
        assert!(strip.fits, "300 faces");
        assert_eq!(strip.vertices.len(), 150);
        assert_eq!(&strip.vertices[..4], &[0, 1, 2, 3]);
        assert_eq!(&strip.corners[..6], &[0, 1, 2, 1, 2, 3]);
        let at = cache.lookup(&g, 2);
        assert!(!cache.slots[at].fits, "301 faces");
        let at = cache.lookup(&g, 3);
        let own = &cache.slots[at];
        assert!(own.fits, "450 vertices");
        assert_eq!(own.vertices.len(), 450);
        assert_eq!(own.vertices[0], 150);
        let at = cache.lookup(&g, 4);
        assert!(!cache.slots[at].fits, "451 vertices");
        // A leaf's walk takes its digest from the cache: the strip's faces all meet a box about them.
        let all = Bounds::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.0));
        let mut one = g.clone();
        one.nodes = vec![leaf(0, 300)];
        assert_eq!(
            group_faces(&one, &all, 0x84),
            (0..300).collect::<Vec<u16>>()
        );
    }

    /// The node cache's slots (`0x79b1f0`): a node's set holds 8; a new node takes the first empty
    /// slot of its set, where the scan stops (`0x79b21f`-`0x79b225`), so an empty set fills from
    /// its first slot up, and a full set gives the slot a round-robin count names (`0xcdf7bc`,
    /// `+1 & 7`, `0x79b24f`), one count for all sets. A node already held keeps its slot.
    #[test]
    fn the_node_cache_holds_8_nodes_a_set_and_puts_one_out_in_turn() {
        // Nodes n, n + 128, n + 256 ... share a set: the set mixes the key with the node's number
        // in its low 7 bits.
        let mut g = square();
        g.nodes = vec![g.nodes[0]; 128 * 10];
        let mut cache = NodeCache::default();
        let set = NodeCache::set(g.digests.key(), 0);
        let slots: Vec<usize> = (0..9).map(|k| cache.lookup(&g, 128 * k)).collect();
        let base = set * CACHE_WAYS;
        let mut want: Vec<usize> = (base..base + 8).collect();
        want.push(base + 1);
        assert_eq!(slots, want);
        // The ninth put out the second (node 128, slot 1); node 0 is still held, the next new
        // node takes slot 2, and node 768 is still in slot 6.
        assert_eq!(cache.lookup(&g, 0), base);
        assert_eq!(cache.lookup(&g, 128 * 9), base + 2);
        assert_eq!(cache.lookup(&g, 128 * 6), base + 6);
        // Another set's first put-out goes on with the same count: slot 3, not slot 1.
        let other = NodeCache::set(g.digests.key(), 1);
        assert_ne!(other, set);
        let slots: Vec<usize> = (0..9).map(|k| cache.lookup(&g, 1 + 128 * k)).collect();
        let base = other * CACHE_WAYS;
        let mut want: Vec<usize> = (base..base + 8).collect();
        want.push(base + 3);
        assert_eq!(slots, want);
        assert_eq!(cache.keys.len(), CACHE_SETS * CACHE_WAYS);
    }

    /// The node cache tells groups apart (12340 keys it by the node's address), and a node put out
    /// of it is built again with the same faces: each group's leaf answers with its own faces.
    #[test]
    fn the_node_cache_keeps_each_groups_own_digest() {
        let all = Bounds::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(2.0, 2.0, 1.0));
        // `far` moves face 1 out of the box, by its corners alone: a digest read from another
        // group, or from the group before the change, would still pass it.
        let far = |g: &mut Group| {
            g.vertices.extend([
                Vec3::new(10.0, 0.0, 0.0),
                Vec3::new(11.0, 0.0, 0.0),
                Vec3::new(11.0, 1.0, 0.0),
            ]);
            g.indices = vec![0, 1, 2, 4, 5, 6];
        };
        let one = square();
        let mut two = square();
        far(&mut two);
        assert_eq!(group_faces(&one, &all, 0x84), vec![0, 1]);
        assert_eq!(group_faces(&two, &all, 0x84), vec![0]);
        // A copy changed afterwards reads its own digest, not the original's.
        let mut copy = one.clone();
        far(&mut copy);
        assert_eq!(group_faces(&copy, &all, 0x84), vec![0]);
        // More nodes than the cache holds, in one group, then the first again.
        let mut many = square();
        many.nodes = vec![many.nodes[0]; CACHE_SETS * CACHE_WAYS + 1];
        let mut cache = NodeCache::default();
        for n in 0..many.nodes.len() {
            let at = cache.lookup(&many, n);
            assert_eq!(cache.slots[at].corners, vec![0, 1, 2, 0, 2, 3]);
        }
        let at = cache.lookup(&many, 0);
        assert_eq!(cache.slots[at].vertices, vec![0, 1, 2, 3]);
        assert_eq!(group_faces(&one, &all, 0x84), vec![0, 1]);
    }

    #[test]
    fn a_face_listed_twice_answers_once() {
        let mut g = square();
        g.refs = vec![0, 1, 0];
        g.nodes[0].count = 3;
        let all = Bounds::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(2.0, 2.0, 1.0));
        assert_eq!(group_faces(&g, &all, 0x84), vec![0, 1]);
    }

    #[test]
    fn a_liquid_query_batches_each_groups_liquid_after_its_faces() {
        let mut g = square();
        let tiles = vec![0; 4];
        let lq = GroupLiquid::new(0, 0x1000, 0, [3, 3], [2, 2], [0.0; 2], &[0.5; 9], tiles);
        g.liquid = lq;
        let b = Bounds::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(9.0, 9.0, 1.0));
        let model = Model {
            bounds: b,
            group_bounds: vec![b],
            group_flags: vec![0],
            ground_types: Vec::new(),
            blended: Vec::new(),
            portals: Portals::default(),
            loaded: true,
            groups: vec![Some(Arc::new(g))],
        };
        let mut def = PlacedWmo::new(&Placement::default(), Vec3::default());
        def.id = 3;
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        wmo_facets(&model, &def, &b, 0x3_00f0, &|_| 0, &mut f, &mut ids);
        // The square's two faces on z = 0, then the pool's eight on z = 0.5.
        let z: Vec<f32> = f.iter().map(|x: &Facet| x.v[0].z).collect();
        assert_eq!(z.len(), 10);
        assert!(z[..2].iter().all(|&z| z == 0.0) && z[2..].iter().all(|&z| z == 0.5));
        assert_eq!(ids, vec![3; 10]);
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        wmo_facets(&model, &def, &b, 0xf0, &|_| 0, &mut f, &mut ids);
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn a_liquid_batch_takes_a_batch_even_without_room_for_its_indices() {
        let mut t = Table::default();
        assert!(t.liquid(6));
        assert!(!t.liquid(MAX_INDICES));
        assert_eq!((t.batches, t.indices), (2, 6));
        t.batches = MAX_BATCHES - 1;
        assert!(!t.liquid(6));
        assert_eq!(t.batches, MAX_BATCHES - 1);
    }

    #[test]
    fn a_skipped_kind_is_not_met() {
        let mut g = square();
        g.face_flags = vec![0x4, 0];
        let all = Bounds::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(2.0, 2.0, 1.0));
        assert_eq!(group_faces(&g, &all, 0x84), vec![1]);
    }

    #[test]
    fn the_split_walks_only_the_sides_the_box_reaches() {
        let mut g = square();
        g.nodes = vec![
            BspNode {
                flags: 0,
                neg: 1,
                pos: 2,
                count: 0,
                start: 0,
                dist: 0.5,
            },
            BspNode {
                flags: LEAF,
                neg: NO_CHILD,
                pos: NO_CHILD,
                count: 1,
                start: 1,
                dist: 0.0,
            },
            BspNode {
                flags: LEAF,
                neg: NO_CHILD,
                pos: NO_CHILD,
                count: 1,
                start: 0,
                dist: 0.0,
            },
        ];
        let right = Bounds::new(Vec3::new(0.6, -1.0, -1.0), Vec3::new(2.0, 2.0, 1.0));
        assert_eq!(group_faces(&g, &right, 0x84), vec![0]);
        let left = Bounds::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(0.4, 2.0, 1.0));
        assert_eq!(group_faces(&g, &left, 0x84), vec![1]);
    }

    #[test]
    fn the_ignore_flags_follow_the_query_kinds() {
        assert_eq!(ignore_flags(0x111), 0x84);
        assert_eq!(ignore_flags(0x80), 0x2ca);
        assert_eq!(ignore_flags(0x4040), 0xee);
        assert_eq!(ignore_flags(0x100_0000 | 0x4000_0000), 0xffff_fcdb);
    }

    #[test]
    fn a_triangle_facet_faces_up_and_passes_through_its_vertices() {
        let mut m = IDENTITY;
        m.rows[3] = [10.0, 20.0, 5.0, 1.0];
        let f = triangle_facet(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            &m,
        );
        assert!((f.plane.n.z - 1.0).abs() < 1e-3 && f.plane.n.x == 0.0);
        assert_eq!(f.v[0], Vec3::new(10.0, 20.0, 5.0));
        assert!((f.plane.d + 5.0 * f.plane.n.z).abs() < 1e-6);
    }

    #[test]
    fn a_def_is_placed_about_the_map_centre() {
        let p = Placement {
            unique_id: 1,
            position: [100.0, 30.0, 200.0],
            rotation: [0.0, 0.0, 0.0],
            extents: [[90.0, 20.0, 190.0], [110.0, 40.0, 210.0]],
        };
        let c = Vec3::new(1000.0, 1000.0, 0.0);
        let d = PlacedWmo::new(&p, c);
        assert_eq!(d.matrix.rows[3][..3], [800.0, 900.0, 30.0]);
        assert_eq!(d.bounds.min, Vec3::new(790.0, 890.0, 20.0));
        assert_eq!(d.bounds.max, Vec3::new(810.0, 910.0, 40.0));
    }

    fn placed(model: Model) -> PlacedWmo {
        let mut d = PlacedWmo::new(
            &Placement {
                unique_id: 1,
                position: [0.0; 3],
                rotation: [0.0, 180.0, 0.0],
                extents: [[-5.0; 3], [5.0; 3]],
            },
            Vec3::default(),
        );
        d.prepare(Arc::new(model));
        d
    }

    #[test]
    fn a_read_wmo_answers_its_faces_and_an_unread_one_walls_the_mover() {
        let g = square();
        let model = Model {
            bounds: g.bounds,
            group_bounds: vec![g.bounds],
            group_flags: vec![0],
            ground_types: Vec::new(),
            blended: Vec::new(),
            portals: Portals::default(),
            loaded: true,
            groups: vec![Some(Arc::new(g))],
        };
        let def = Arc::new(placed(model.clone()));
        let q = Bounds::new(Vec3::new(-0.5, -0.5, -0.5), Vec3::new(1.5, 1.5, 0.5));
        let body = Bounds::new(Vec3::new(5.0, 5.0, 5.0), Vec3::new(6.0, 6.0, 6.0));
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        let mut seen = Visited::default();
        let defs = [def];
        assert!(map_object_facets(
            &[],
            &defs,
            None,
            &body,
            &q,
            0x111,
            &|_| 0,
            &mut seen,
            &mut f,
            &mut ids
        ));
        assert_eq!((f.len(), ids.len()), (2, 2));

        let mut unread = model;
        unread.groups = vec![None];
        let defs = [Arc::new(placed(unread))];
        f.clear();
        ids.clear();
        assert!(!map_object_facets(
            &[],
            &defs,
            None,
            &body,
            &q,
            0x111,
            &|_| 0,
            &mut seen,
            &mut f,
            &mut ids
        ));
        f.clear();
        ids.clear();
        let mover = 0x8000_0111;
        assert!(map_object_facets(
            &[],
            &defs,
            None,
            &body,
            &q,
            mover,
            &|_| 0,
            &mut seen,
            &mut f,
            &mut ids
        ));
        assert_eq!(f.len(), 12);
    }

    #[test]
    fn a_pending_building_near_the_query_fails_it() {
        let q = Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
        let near = Sphere {
            centre: Vec3::new(3.0, 0.5, 0.5),
            radius: 1.0,
        };
        let far = Sphere {
            centre: Vec3::new(30.0, 0.5, 0.5),
            radius: 1.0,
        };
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        let mut seen = Visited::default();
        assert!(!map_object_facets(
            &[near],
            &[],
            None,
            &q,
            &q,
            0x111,
            &|_| 0,
            &mut seen,
            &mut f,
            &mut ids
        ));
        assert!(map_object_facets(
            &[far],
            &[],
            None,
            &q,
            &q,
            0x111,
            &|_| 0,
            &mut seen,
            &mut f,
            &mut ids
        ));
    }

    #[test]
    fn the_union_takes_the_other_side_unless_it_lies_inside_and_a_nan_wins() {
        let a = Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
        let b = Bounds::new(Vec3::new(1.0, -1.0, f32::NAN), Vec3::new(3.0, 1.0, 2.0));
        let u = a.union(&b);
        assert_eq!((u.min.x, u.min.y), (0.0, -1.0));
        assert!(u.min.z.is_nan());
        assert_eq!((u.max.x, u.max.y, u.max.z), (3.0, 2.0, 2.0));
    }

    #[test]
    fn a_box_inside_out_on_every_axis_stays_the_doodads_point() {
        let mut m = IDENTITY;
        m.rows[3] = [5.0, 6.0, 7.0, 1.0];
        let at = Vec3::new(1.0, 2.0, 3.0);
        let inside_out = Bounds::new(Vec3::new(1.0, 1.0, 1.0), Vec3::new(-1.0, -1.0, -1.0));
        assert_eq!(doodad::extent(&m, &inside_out, at), Bounds::new(at, at));
        let flat = Bounds::new(Vec3::new(1.0, 1.0, -1.0), Vec3::new(-1.0, -1.0, 1.0));
        assert_eq!(doodad::extent(&m, &flat, at).min.z, 6.0);
    }

    #[test]
    fn a_read_doodad_grows_its_group_and_the_def() {
        let p = Placement {
            extents: [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0]],
            ..Placement::default()
        };
        let mut def = PlacedWmo::new(&p, Vec3::default());
        def.prepare(Arc::new(Model {
            bounds: Bounds::new(Vec3::default(), Vec3::new(1.0, 1.0, 1.0)),
            group_bounds: vec![Bounds::new(Vec3::default(), Vec3::new(1.0, 1.0, 1.0))],
            group_flags: vec![0],
            ground_types: Vec::new(),
            blended: Vec::new(),
            portals: Portals::default(),
            loaded: true,
            groups: vec![None],
        }));
        let before = def.groups[0].bounds;
        let model = Arc::new(doodad::Model {
            bounds: Bounds::new(Vec3::default(), Vec3::new(1.0, 1.0, 50.0)),
            ..doodad::Model::default()
        });
        let d = def.doodad(1, Vec3::default(), [0.0, 0.0, 0.0, 1.0], 1.0, model);
        let top = d.extent.max.z;
        assert!(top > before.max.z);
        let mut waiting = d.clone();
        waiting.pending = Some(Bounds::default());
        def.add_doodad(0, Arc::new(waiting));
        assert_eq!(def.groups[0].bounds, before);
        def.add_doodad(0, Arc::new(d));
        assert_eq!(def.groups[0].bounds.max.z, top);
        assert_eq!(def.bounds.max.z, top);
        assert_eq!(def.groups[0].doodads.len(), 2);
    }
}
