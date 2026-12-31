//! What a straight way through the world meets first (`0x77f310`, `0x7a3b70`): the buildings with
//! what stands in them, then the map's chunks with theirs, each on the data the facet queries read.
//! The camera, the mouse pick, a vehicle's shot, a decal's ground and the weather ask it.
//!
//! Every surface stops the way from both its sides. An impassable chunk's fence never does: only
//! the box query of a moving body puts one up (`0x7a43d0`).

use std::ops::ControlFlow;
use std::sync::Arc;

use crate::doodad::{self, Doodad};
use crate::floor::{crosses, holds, DEF_MOVED};
use crate::liquid::{kept_only, ChunkLiquid, GroupLiquid, KEPT_TYPE, LIQUID, WMO_TILE};
use crate::map::{MapData, Tile, CELLS_PER_UNIT, TERRAIN};
use crate::math::{Bounds, Matrix, Vec3};
use crate::matrix;
use crate::object::{Collision, Entity, ObjectLayer, SKIPPED, SOLID};
use crate::terrain::{self, Chunk, MAP_ORIGIN};
use crate::visited::Visited;
use crate::wmo::{
    self, ignore_flags, Group, Model, PlacedWmo, RayFaces, RaySkips, DEF_NOT_SOLID, LEAF, NO_CHILD,
};
use crate::x87::{fistp, store};

/// The kinds the buildings' pass answers to (`0x7a3b8a`).
const BUILDINGS: u32 = 0x40f3_00ff;
/// The kinds the chunks' pass answers to (`0x7a3c2e`).
const CHUNKS: u32 = 0x40f3_010f;
/// The kind that asks a map's own doodad for its collision hull (`0x7a288c`); `0xe` asks for what
/// is drawn, which this trace leaves out.
const HULLS: u32 = 0x1;
/// The kind that asks an object, or a doodad with an id, for its collision hull (`0x7a27ec`,
/// `0x7a2a5e`); `0x60_0000` asks for what is drawn, which this trace leaves out.
const ID_HULLS: u32 = 0x10_0000;

/// The kinds a building's own faces and liquid answer the weather by (`0x7adcef`).
const WEATHER: u32 = 0x22_0122;
/// The least reach the weather's height is asked with (`0x9f1968`).
const LEAST_REACH: f32 = 0.01;

/// The slack at a building face's edges (`0xa32f78`).
pub(crate) const FACE_SLACK: f32 = 0.002;
/// The slack at the edges of a terrain or liquid triangle (`0x9f1968`).
const GROUND_SLACK: f32 = 0.01;
/// The slack at a collision hull's edges (`0xa32b48`).
const HULL_SLACK: f32 = 1.0e-6;
/// The least part of the way, and the least way, a hull is tested on (`0x9ea558`, read at `0x81cf20`).
const LEAST: f32 = 1.0e-5;
/// How far from a BSP node's plane or box an end still counts as on it (`0x9f1968`).
const PLANE_SLACK: f32 = 0.01;
/// The last cell row or column a way goes on past (`0x7a3637`).
const LAST_CELL: i32 = 0x2000;
/// The most cells a way is walked over (`0x7a2317`, `0x7a248c`: `0x7fc` words, two a cell).
const MOST_CELLS: usize = 0x7fc / 2;

/// The first thing a way meets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Met {
    /// Where, as a share of the way.
    pub share: f32,
    pub point: Vec3,
    /// The guid the trace leaves behind (`0xcd7768`): the building's, else that of the doodad met in
    /// one, 0 for what has none and for all that the chunks' pass meets (`0x7a3c5d`).
    pub id: u64,
}

/// The first thing of the kinds `flags` names on the way from `from` to `to`.
pub fn cast(map: &dyn MapData, from: Vec3, to: Vec3, flags: u32) -> Option<Met> {
    let way = Way::new(from, to)?;
    let mut best = 1.0f32;
    let mut visited = Visited::default();
    let mut met = None;
    if flags & BUILDINGS != 0 {
        met = buildings(map, &way, flags, &mut best, &mut visited);
    }
    if flags & CHUNKS != 0 && !map.wmo_only() && chunks(map, &way, flags, &mut best, &mut visited) {
        met = Some(0);
    }
    met.map(|id| Met {
        share: best,
        point: way.at(best),
        id,
    })
}

/// A straight way: its ends, its direction as a unit vector and its length.
#[derive(Clone, Copy)]
struct Way {
    from: Vec3,
    to: Vec3,
    dir: Vec3,
    length: f32,
}

impl Way {
    /// `None` for a way with no length, which meets nothing.
    fn new(from: Vec3, to: Vec3) -> Option<Self> {
        let f = f64::from;
        let (x, y, z) = (
            f(to.x) - f(from.x),
            f(to.y) - f(from.y),
            f(to.z) - f(from.z),
        );
        let length = (x * x + y * y + z * z).sqrt();
        let k = 1.0 / length;
        (length > 0.0).then(|| Self {
            from,
            to,
            dir: Vec3::new(store(x * k), store(y * k), store(z * k)),
            length: store(length),
        })
    }

    /// The way through `m`.
    fn through(&self, m: &Matrix) -> Option<Self> {
        Self::new(
            matrix::transform(self.from, m),
            matrix::transform(self.to, m),
        )
    }

    /// The same way counted from `o`.
    fn relative_to(&self, o: Vec3) -> Self {
        let less = |p: Vec3| Vec3::new(p.x - o.x, p.y - o.y, p.z - o.z);
        Self {
            from: less(self.from),
            to: less(self.to),
            ..*self
        }
    }

    fn at(&self, share: f32) -> Vec3 {
        between(self.from, self.to, share)
    }

    /// Where the way's line crosses `triangle`, as a share of the way; nothing behind its start.
    fn crosses(&self, triangle: [Vec3; 3], slack: f32) -> Option<f32> {
        let t = crossing(self.from, self.dir, triangle, slack)?;
        let share = store(f64::from(t) / f64::from(self.length));
        (share >= 0.0).then_some(share)
    }

    /// As [`Self::crosses`], where it is strictly nearer than `best`, which it then sets.
    fn nearer(&self, triangle: [Vec3; 3], slack: f32, best: &mut f32) -> bool {
        match self.crosses(triangle, slack) {
            Some(share) if share < *best => {
                *best = share;
                true
            }
            _ => false,
        }
    }
}

fn between(a: Vec3, b: Vec3, share: f32) -> Vec3 {
    let f = f64::from;
    let axis = |a: f32, b: f32| store(f(a) + (f(b) - f(a)) * f(share));
    Vec3::new(axis(a.x, b.x), axis(a.y, b.y), axis(a.z, b.z))
}

fn sub(a: Vec3, b: Vec3) -> [f64; 3] {
    [
        f64::from(a.x) - f64::from(b.x),
        f64::from(a.y) - f64::from(b.y),
        f64::from(a.z) - f64::from(b.z),
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Where the line from `from` along `dir` crosses a triangle, in lengths of `dir` (`0x983490`, `0x9836b0`),
/// from either side of it. The first coordinate, along `b - a`, has to lie within `slack` of both
/// its ends (`0x98359b`-`0x9835b3`); the second only over its lower end (`0x9835ee`), its upper end
/// being the sum's (`0x9835fa`-`0x98360b`). So the slack past the corner `b` is narrower than past
/// `c`.
pub(crate) fn crossing(from: Vec3, dir: Vec3, [a, b, c]: [Vec3; 3], slack: f32) -> Option<f32> {
    let dir = [dir.x, dir.y, dir.z].map(f64::from);
    let (e1, e2) = (sub(b, a), sub(c, a));
    let p = cross(dir, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-6 {
        return None;
    }
    let slack = f64::from(slack);
    let s = sub(from, a);
    let u = dot(s, p) / det;
    if !(-slack..=1.0 + slack).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(dir, q) / det;
    (v >= -slack && u + v <= 1.0 + slack).then(|| store(dot(e2, q) / det))
}

/// The collision hulls on the way, each once however many lists hold it, tested once the pass's
/// faces are (`0x81df10`, `0x81e110`).
struct Hulls<'a> {
    way: &'a Way,
    flags: u32,
    layer: Option<&'a dyn ObjectLayer>,
    visited: &'a mut Visited,
    list: Vec<Hull<'a>>,
}

enum Hull<'a> {
    Doodad(&'a Doodad),
    Object(Collision),
}

impl<'a> Hulls<'a> {
    /// A list's doodads (`0x7a2760`). One not read yet is passed. The client also passes one it has
    /// not drawn since it was made (`0x81d040`), so its answer hangs on where the camera has looked;
    /// here a doodad stops a way from the start.
    fn doodads(&mut self, list: &'a [Arc<Doodad>]) {
        if self.flags & (HULLS | ID_HULLS) == 0 {
            return;
        }
        for d in list {
            let kind = if d.id != 0 { ID_HULLS } else { HULLS };
            if self.flags & kind != 0
                && d.pending.is_none()
                && crosses(&d.bounds, self.way.from, self.way.to)
                && self.visited.meet(Arc::as_ptr(d))
            {
                self.list.push(Hull::Doodad(d));
            }
        }
    }

    /// A list's game objects (`0x7a2960`), as far as the first that does not collide.
    fn objects(&mut self, list: &[Arc<Entity>]) {
        let Some(layer) = self.layer else { return };
        if self.flags & ID_HULLS == 0 {
            return;
        }
        for e in list {
            if e.flags & SOLID == 0 {
                break;
            }
            if e.flags & SKIPPED != 0 {
                continue;
            }
            if let Some(c) = layer.collision(e.guid, e.param, self.flags) {
                if crosses(&c.bounds, self.way.from, self.way.to)
                    && self.visited.meet(Arc::as_ptr(e))
                {
                    self.list.push(Hull::Object(c));
                }
            }
        }
    }

    /// The nearest hull no further than `best`, which it sets; the guid of a doodad (`0x7a3525`).
    fn meet(self, best: &mut f32) -> Option<u64> {
        if *best < LEAST || self.way.length < LEAST {
            return None;
        }
        let mut met = None;
        for hull in &self.list {
            let (model, m, id) = match hull {
                Hull::Doodad(d) => (&d.model, &d.matrix, d.id),
                Hull::Object(c) => (&c.model, &c.matrix, 0),
            };
            if hull_crossed(model, m, self.way, best) {
                met = Some(id);
            }
        }
        met
    }
}

/// Whether the way meets a model's collision triangles no further than `best`, which it sets: the
/// way goes through the inverse of the model's matrix (`0x81e2a8`).
fn hull_crossed(model: &doodad::Model, m: &Matrix, way: &Way, best: &mut f32) -> bool {
    let Some(way) = matrix::inverse(m).and_then(|m| way.through(&m)) else {
        return false;
    };
    /// How far past the way's box a triangle may lie, well over what its slack can reach.
    const PAST: f32 = 0.01;
    let (p, q) = (way.from, way.to);
    let lo = [p.x.min(q.x), p.y.min(q.y), p.z.min(q.z)].map(|v| v - PAST);
    let hi = [p.x.max(q.x), p.y.max(q.y), p.z.max(q.z)].map(|v| v + PAST);
    // Which sides of the box each vertex lies past.
    let codes: Vec<u8> = model
        .vertices
        .iter()
        .map(|v| {
            u8::from(v.x < lo[0])
                | u8::from(v.x > hi[0]) << 1
                | u8::from(v.y < lo[1]) << 2
                | u8::from(v.y > hi[1]) << 3
                | u8::from(v.z < lo[2]) << 4
                | u8::from(v.z > hi[2]) << 5
        })
        .collect();
    let mut met = false;
    for t in model.indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(usize::from);
        if a.max(b).max(c) >= codes.len() || codes[a] & codes[b] & codes[c] != 0 {
            continue;
        }
        let [a, b, c] = [a, b, c].map(|i| model.vertices[i]);
        if let Some(share) = way.crosses([a, b, c], HULL_SLACK) {
            if share <= *best {
                *best = share;
                met = true;
            }
        }
    }
    met
}

/// A group the way's line goes through: how much of the way there is before its box, its def and its
/// place in the def's list.
type Room = (f32, u32, u32);

thread_local! {
    /// [`buildings`]' groups, reused across casts.
    static ROOMS: std::cell::RefCell<Vec<Room>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The buildings' pass (`0x7a30d0`): of each solid def on the way, the groups on it, the nearest
/// first, each by its faces and its liquid; then the hulls of the doodads and game objects inside
/// them all. Gives the guid of what it met.
fn buildings(
    map: &dyn MapData,
    way: &Way,
    flags: u32,
    best: &mut f32,
    visited: &mut Visited,
) -> Option<u64> {
    let defs = map.map_objects();
    let mut rooms = ROOMS.take();
    rooms.clear();
    for (i, def) in defs.iter().enumerate() {
        let Some(model) = def.model.as_deref().filter(|m| m.loaded) else {
            continue;
        };
        if def.flags & DEF_NOT_SOLID != 0 || !crosses(&def.bounds, way.from, way.to) {
            continue;
        }
        let from = matrix::transform(way.from, &def.inverse);
        for (j, g) in def.groups.iter().enumerate() {
            let at = g.index as usize;
            let read = matches!(model.groups.get(at), Some(Some(_)));
            if let Some(b) = model.group_bounds.get(at) {
                if read && crosses(&g.bounds, way.from, way.to) {
                    rooms.push((before(b, from) / way.length, i as u32, j as u32));
                }
            }
        }
    }
    rooms.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut hulls = Hulls {
        way,
        flags,
        layer: map.objects(),
        visited,
        list: Vec::new(),
    };
    let types = |id| map.liquid_type_flags(id);
    let mut building = None;
    // The way in the space of the def met last, as a building's groups mostly follow each other.
    let mut turned: Option<(u32, Option<Way>)> = None;
    for &(share, i, j) in &rooms {
        let def: &PlacedWmo = &defs[i as usize];
        let placed = &def.groups[j as usize];
        let local = match turned {
            Some((of, way)) if of == i => way,
            _ => way.through(&def.inverse),
        };
        turned = Some((i, local));
        if let (Some(model), Some(local)) = (def.model.as_deref(), local) {
            // `0x7a33ce`
            if share <= *best
                && room_crossed(model, placed.index, &local, flags, &types, best).is_some()
            {
                building = Some(def.id);
            }
        }
        hulls.doodads(&placed.doodads);
        hulls.objects(&placed.objects);
    }
    ROOMS.set(rooms);
    // `0x7a3bf4`: a building's own guid goes over that of a doodad met in front of it.
    match (building, hulls.meet(best)) {
        (Some(0) | None, Some(id)) => Some(id),
        (building, _) => building,
    }
}

/// How far `p` lies from a box, 0 inside it (`0x7a324d`).
fn before(b: &Bounds, p: Vec3) -> f32 {
    if holds(b, p) {
        return 0.0;
    }
    let gap = |lo: f32, hi: f32, v: f32| f64::from(v) - f64::from(v.max(lo).min(hi));
    let (x, y, z) = (
        gap(b.min.x, b.max.x, p.x),
        gap(b.min.y, b.max.y, p.y),
        gap(b.min.z, b.max.z, p.z),
    );
    store((x * x + y * y + z * z).sqrt())
}

/// What a way met in a group: the face, if it met one before any liquid (`0x7aedc6`).
struct RoomMet {
    face: Option<usize>,
}

/// Whether the way, in the building's space, meets the group `index` (`0x7cb2f0`) no further than
/// `best`, which it sets: a face `flags` names, or its liquid.
fn room_crossed(
    model: &Model,
    index: u32,
    way: &Way,
    flags: u32,
    types: &dyn Fn(u32) -> u32,
    best: &mut f32,
) -> Option<RoomMet> {
    let (Some(Some(group)), Some(bounds)) = (
        model.groups.get(index as usize),
        model.group_bounds.get(index as usize),
    ) else {
        return None;
    };
    // `0x7a33e7`: the box as the root holds it, which no doodad grows.
    if !crosses(bounds, way.from, way.to) {
        return None;
    }
    let skips = RaySkips {
        flags: ignore_flags(flags) as u16,
        blended: &model.blended,
    };
    let (mut face_met, mut wet) = (None, false);
    wmo::ray_faces(group, way.from, way.to, skips, |faces| {
        let mut test = |face: usize| {
            let corner = |i: usize| {
                let v = *group.indices.get(face * 3 + i)?;
                group.vertices.get(usize::from(v)).copied()
            };
            let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) else {
                return;
            };
            // `0x7c6d03`: a later face takes a tie.
            if let Some(share) = way.crosses([a, b, c], FACE_SLACK) {
                if share <= *best {
                    *best = share;
                    face_met = Some(face);
                }
            }
        };
        walk(group, faces, 0, way.from, way.to, &group.bounds, &mut test);
    });
    if flags & LIQUID != 0 {
        if let Some(l) = &group.liquid {
            wet = pool_crossed(l, way, flags, types, best);
        }
    }
    (wet || face_met.is_some()).then_some(RoomMet { face: face_met })
}

/// The leaves of the BSP node `node`, whose box is `bounds`, that the way from `from` to `to`
/// reaches, the side it starts on first (`0x7ca180`).
fn walk(
    group: &Group,
    faces: &mut RayFaces<'_>,
    node: usize,
    from: Vec3,
    to: Vec3,
    bounds: &Bounds,
    test: &mut dyn FnMut(usize),
) {
    let Some(&n) = group.nodes.get(node) else {
        return;
    };
    if n.flags & LEAF != 0 {
        faces.leaf(node, test);
        return;
    }
    let axis = usize::from(n.flags & 3).min(2);
    let on = |v: Vec3| [v.x, v.y, v.z][axis];
    let (a, b) = (on(from), on(to));
    let (lo, hi) = (on(bounds.min), on(bounds.max));
    // `0x7ca1be`, `0x7ca1ea`: the box counts that much further down at both its sides.
    if (a - lo < -PLANE_SLACK && b - lo < -PLANE_SLACK)
        || (hi - a < PLANE_SLACK && hi - b < PLANE_SLACK)
    {
        return;
    }
    let cut = |v: Vec3| match axis {
        0 => Vec3 { x: n.dist, ..v },
        1 => Vec3 { y: n.dist, ..v },
        _ => Vec3 { z: n.dist, ..v },
    };
    let above = Bounds::new(cut(bounds.min), bounds.max);
    let below = Bounds::new(bounds.min, cut(bounds.max));
    let mut side = |child: u16, bounds: &Bounds, from: Vec3, to: Vec3| {
        // A child always follows its parent in the file, so a bad file cannot loop.
        if child != NO_CHILD && usize::from(child) > node {
            walk(group, faces, usize::from(child), from, to, bounds, test);
        }
    };
    let (a, b) = (a - n.dist, b - n.dist);
    if a.abs() <= PLANE_SLACK || b.abs() <= PLANE_SLACK {
        side(n.pos, &above, from, to);
        side(n.neg, &below, from, to);
    } else if a > 0.0 && b > 0.0 {
        side(n.pos, &above, from, to);
    } else if a < 0.0 && b < 0.0 {
        side(n.neg, &below, from, to);
    } else {
        let mid = between(from, to, a / (a - b));
        if a > 0.0 {
            side(n.pos, &above, from, mid);
            side(n.neg, &below, mid, to);
        } else {
            side(n.neg, &below, from, mid);
            side(n.pos, &above, mid, to);
        }
    }
}

/// Whether the way, in the building's space, meets a group's liquid nearer than `best`, which it
/// sets (`0x7c9dd0`, `0x7c8dd0`): two triangles a wet tile it passes over. The client's own walk
/// leaves out the tile a way enters where it changes row inside a column (`0x7c92e8`), so now and
/// then a slanted way falls through its water; that is a bug, and here every tile answers.
fn pool_crossed(
    l: &GroupLiquid,
    way: &Way,
    flags: u32,
    types: &dyn Fn(u32) -> u32,
    best: &mut f32,
) -> bool {
    /// How far short of its last tile's edge the pool's box ends (`0x9e3004`).
    const SHORT: f64 = 0.1;
    if l.kind == 0 || (kept_only(flags) && types(l.kind) & KEPT_TYPE == 0) {
        return false;
    }
    let tile = f64::from(WMO_TILE);
    let corner = l.corner.map(f64::from);
    let size = l.tiles.map(|n| (f64::from(n) * tile - SHORT).max(0.0));
    // The way over the pool's square; its height is the triangles' to test.
    let (a, d) = (
        [way.from.x, way.from.y].map(f64::from),
        [way.to.x - way.from.x, way.to.y - way.from.y].map(f64::from),
    );
    let (mut near, mut far) = (0.0f64, 1.0f64);
    for i in 0..2 {
        let (lo, hi) = (corner[i] - a[i], corner[i] + size[i] - a[i]);
        if d[i] == 0.0 {
            if lo > 0.0 || hi < 0.0 {
                return false;
            }
            continue;
        }
        let (s, e) = (lo / d[i], hi / d[i]);
        near = near.max(s.min(e));
        far = far.min(s.max(e));
    }
    if near > far {
        return false;
    }
    let tiles = |t: f64| [0, 1].map(|i| (a[i] + d[i] * t - corner[i]) / tile);
    let mut met = false;
    cells_along(tiles(near), tiles(far), |[x, y]| {
        if (0..l.tiles[0]).contains(&x) && (0..l.tiles[1]).contains(&y) {
            let flags = l.tile_flags.get((l.tiles[0] * y + x) as usize);
            if flags.is_some_and(|f| f & 0xf != 0xf) {
                let w = l.width;
                met |= tile_crossed(&l.vertices, w * y + x, w, way, best);
            }
        }
        ControlFlow::Continue(())
    });
    met
}

/// Whether the way meets one of a liquid tile's two triangles nearer than `best`, which it sets:
/// `first` is the tile's first vertex and `row` the vertices a row (`0x7a38eb`, `0x7c8f4b`).
fn tile_crossed(vertices: &[Vec3], first: i32, row: i32, way: &Way, best: &mut f32) -> bool {
    let mut met = false;
    for t in [[0, row + 1, row], [0, 1, row + 1]] {
        let corner = |i: i32| {
            usize::try_from(first + i)
                .ok()
                .and_then(|i| vertices.get(i))
        };
        if let [Some(&a), Some(&b), Some(&c)] = t.map(corner) {
            met |= way.nearer([a, b, c], GROUND_SLACK, best);
        }
    }
    met
}

/// The cells of a grid of unit squares the way from `a` to `b` passes over, in its order, until
/// `visit` stops it: along one row or column (`0x7a2180`, `0x7a20e0`), else from edge to edge along
/// the axis it goes further on (`0x7a23e0`, `0x7a2230`).
fn cells_along(a: [f64; 2], b: [f64; 2], mut visit: impl FnMut([i32; 2]) -> ControlFlow<()>) {
    let cell = |v: f64| fistp(v - 0.5);
    let (first, last) = (a.map(cell), b.map(cell));
    let mut left = MOST_CELLS;
    let mut visit = |lead: usize, i: i32, j: i32| {
        left = left.checked_sub(1)?;
        let at = if lead == 0 { [i, j] } else { [j, i] };
        visit(at).is_continue().then_some(())
    };
    let mut go = || {
        for lead in [0, 1] {
            if first[1 - lead] == last[1 - lead] {
                let mut i = first[lead];
                let step = (last[lead] - i).signum();
                loop {
                    visit(lead, i, first[1 - lead])?;
                    if i == last[lead] {
                        return Some(());
                    }
                    i += step;
                }
            }
        }
        let lead = usize::from((b[1] - a[1]).abs() > (b[0] - a[0]).abs());
        let side = 1 - lead;
        let step = if first[lead] < last[lead] { 1 } else { -1 };
        let slope = (b[side] - a[side]) / (b[lead] - a[lead]);
        let (mut i, mut j) = (first[lead], first[side]);
        let mut edge = f64::from(i + i32::from(step > 0));
        visit(lead, i, j)?;
        while i != last[lead] + step {
            let at = cell(a[side] + (edge - a[lead]) * slope);
            if at != j {
                j = at;
                visit(lead, i, j)?;
            }
            i += step;
            edge += f64::from(step);
            visit(lead, i, j)?;
        }
        Some(())
    };
    go();
}

/// A cell's four triangles as grid offsets from its north-west corner: the centre first, then the
/// pairs of `0xa3fb30`.
const CELL_TRIANGLES: [[usize; 3]; 4] = [[9, 0, 17], [9, 1, 0], [9, 17, 18], [9, 18, 1]];

/// The chunks' pass (`0x7a39f0`, `0x7a3570`): the cells the way passes over, by their terrain and
/// liquid, then the hulls of the doodads and game objects their chunks list. A chunk that is not
/// there ends the way. Whether it met anything no further than `best`, which it sets.
fn chunks(map: &dyn MapData, way: &Way, flags: u32, best: &mut f32, visited: &mut Visited) -> bool {
    let cells = |p: Vec3| {
        let from = |v: f32| f64::from(store(f64::from(MAP_ORIGIN) - f64::from(v)));
        [p.x, p.y].map(|v| from(v) * f64::from(CELLS_PER_UNIT))
    };
    let mut hulls = Hulls {
        way,
        flags,
        layer: map.objects(),
        visited,
        list: Vec::new(),
    };
    let types = |id| map.liquid_type_flags(id);
    let mut entered: Option<([i32; 2], &Chunk, Way)> = None;
    let mut met = false;
    cells_along(cells(way.from), cells(way.to), |[row, col]| {
        if !(0..=LAST_CELL).contains(&row) || !(0..=LAST_CELL).contains(&col) {
            return ControlFlow::Break(());
        }
        let at = [row >> 3, col >> 3];
        let (chunk, local) = match entered {
            Some((of, chunk, local)) if of == at => (chunk, local),
            _ => {
                let Some(chunk) = chunk_at(map, at) else {
                    return ControlFlow::Break(());
                };
                let local = way.relative_to(terrain::chunk_origin(chunk));
                hulls.doodads(&chunk.doodads);
                hulls.objects(&chunk.objects);
                entered = Some((at, chunk, local));
                (chunk, local)
            }
        };
        let (row, col) = (row & 7, col & 7);
        if flags & TERRAIN != 0 {
            met |= cell_crossed(chunk, row, col, &local, best);
        }
        if flags & LIQUID != 0 {
            for l in &chunk.liquids {
                if !kept_only(flags) || types(l.kind) & KEPT_TYPE != 0 {
                    met |= sheet_crossed(l, row, col, &local, best);
                }
            }
        }
        ControlFlow::Continue(())
    });
    hulls.meet(best).is_some() || met
}

/// The height the weather falls to at `at`, looked for `reach` over and under it (`0x7ade10`): the
/// terrain and its liquid there, at any depth, or higher what the way down meets first of the
/// buildings and of the hulls of the doodads in them and in the chunk. No game object is asked, and
/// no def that moves (`0x7adc85`). `None` over a hole nothing covers, and where no chunk is.
pub fn weather_height(map: &dyn MapData, at: Vec3, reach: f32) -> Option<f32> {
    if reach < LEAST_REACH {
        return None;
    }
    let chunk = match map.wmo_only() {
        true => None,
        false => {
            let cell = |v: f32| ((MAP_ORIGIN - v) * CELLS_PER_UNIT).floor() as i32;
            let (row, col) = (cell(at.x), cell(at.y));
            Some((chunk_at(map, [row >> 3, col >> 3])?, row & 7, col & 7))
        }
    };
    let (terrain, liquid) = chunk.map_or((None, None), |(c, row, col)| ground(c, row, col, at));
    let ground = match (terrain, liquid) {
        (Some(t), Some(l)) => Some(t.max(l)),
        (t, l) => t.or(l),
    };

    let way = Way::new(
        Vec3::new(at.x, at.y, at.z + reach),
        Vec3::new(at.x, at.y, at.z - reach),
    )?;
    let mut best = 1.0f32;
    let mut visited = Visited::default();
    let mut hulls = Hulls {
        way: &way,
        flags: HULLS,
        layer: None,
        visited: &mut visited,
        list: Vec::new(),
    };
    // `0x7adae3`: with no chunk, a def that moves counts too.
    let skipped = match chunk {
        Some(_) => DEF_NOT_SOLID | DEF_MOVED,
        None => DEF_NOT_SOLID,
    };
    let types = |id| map.liquid_type_flags(id);
    let mut nearest = 1.0f32;
    for def in map.map_objects() {
        let Some(model) = def.model.as_deref().filter(|m| m.loaded) else {
            continue;
        };
        if def.flags & skipped != 0 || !crosses(&def.bounds, way.from, way.to) {
            continue;
        }
        if let Some(local) = way.through(&def.inverse) {
            if let Some(along) = building_met(model, &local, &types, &mut nearest) {
                if nearest < best {
                    best = lifted(nearest, along, way.length);
                }
            }
        }
        for g in &def.groups {
            if crosses(&g.bounds, way.from, way.to) {
                hulls.doodads(&g.doodads);
            }
        }
    }
    if let Some((c, ..)) = chunk {
        hulls.doodads(&c.doodads);
    }
    hulls.meet(&mut best);
    if best >= 1.0 {
        return terrain.and(ground);
    }
    let height = way.at(best).z;
    Some(ground.map_or(height, |g| height.max(g)))
}

/// Whether the way meets one of a building's groups, taken in their order (`0x7aecb0`), nearer than
/// `nearest`, which it sets: how far the way runs along the unit normal of the face met last, 0 for
/// a building of which it met only liquid.
fn building_met(
    model: &Model,
    way: &Way,
    types: &dyn Fn(u32) -> u32,
    nearest: &mut f32,
) -> Option<f32> {
    let (mut met, mut normal) = (false, None);
    for (i, group) in model.groups.iter().enumerate() {
        let Some(m) = room_crossed(model, i as u32, way, WEATHER, types, nearest) else {
            continue;
        };
        met = true;
        if let (Some(face), Some(g)) = (m.face, group) {
            let corner = |k: usize| g.vertices[usize::from(g.indices[face * 3 + k])];
            normal = Some(cross(sub(corner(1), corner(0)), sub(corner(2), corner(0))));
        }
    }
    let along = normal.map_or(0.0, |n| {
        store(dot(sub(way.to, way.from), n) / dot(n, n).sqrt().max(f64::MIN_POSITIVE))
    });
    met.then_some(along)
}

/// The share `share` of a building met by a way `length` long, as the weather's height counts it
/// (`0x7add23`-`0x7add47`): a face met from its front stays where it is; one met from its back, and
/// liquid, count two yards higher, less the cosine between the way and the face's normal.
fn lifted(share: f32, along: f32, length: f32) -> f32 {
    if along < 0.0 {
        return share;
    }
    let yard = 1.0 / f64::from(length);
    let up = yard + (1.0 - f64::from(along) * yard) * yard;
    store(f64::from(share) - up).max(0.0)
}

/// The terrain (`0x7ad3b0`) and the first liquid (`0x7c55d0`) of a chunk's cell at `at`, whatever
/// their height.
fn ground(c: &Chunk, row: i32, col: i32, at: Vec3) -> (Option<f32>, Option<f32>) {
    let o = terrain::chunk_origin(c);
    let height = |lo: f32, hi: f32, test: &dyn Fn(&Way, &mut f32) -> bool| {
        let p = |z| Vec3::new(at.x - o.x, at.y - o.y, z);
        let way = Way::new(p(hi + 1.0), p(lo - 1.0))?;
        let mut best = 1.0f32;
        test(&way, &mut best).then(|| store(f64::from(way.at(best).z) + f64::from(o.z)))
    };
    let span = |v: &mut dyn Iterator<Item = f32>| {
        v.fold((f32::MAX, f32::MIN), |(lo, hi), z| (lo.min(z), hi.max(z)))
    };
    let (lo, hi) = span(&mut c.heights.iter().copied());
    let terrain = height(lo, hi, &|way, best| cell_crossed(c, row, col, way, best));
    let liquid = c.liquids.iter().find_map(|l| {
        let (lo, hi) = span(&mut l.vertices.iter().map(|v| v.z));
        height(lo, hi, &|way, best| sheet_crossed(l, row, col, way, best))
    });
    (terrain, liquid)
}

/// The chunk at `row`, `col` of the map, if it is there.
fn chunk_at(map: &dyn MapData, [row, col]: [i32; 2]) -> Option<&Chunk> {
    match map.tile((row >> 4 & 0x3f) as u32, (col >> 4 & 0x3f) as u32) {
        Tile::Loaded(t) => t.chunk((row & 0xf) as u32, (col & 0xf) as u32),
        _ => None,
    }
}

/// Whether the way, from the chunk's corner, meets a cell's terrain nearer than `best`, which it sets
/// (`0x7d8730`). A cell under a hole has none.
fn cell_crossed(c: &Chunk, row: i32, col: i32, way: &Way, best: &mut f32) -> bool {
    if c.holes & 1u16 << ((col >> 1) + (row >> 1) * 4) != 0 {
        return false;
    }
    let base = (row * 17 + col) as usize;
    let mut met = false;
    for t in CELL_TRIANGLES {
        let v = t.map(|k| {
            let (x, y) = terrain::grid(base + k);
            Vec3::new(x, y, c.heights[base + k])
        });
        met |= way.nearer(v, GROUND_SLACK, best);
    }
    met
}

/// Whether the way, from the chunk's corner, meets a chunk liquid's tile nearer than `best`, which it
/// sets (`0x7a3850`).
fn sheet_crossed(l: &ChunkLiquid, row: i32, col: i32, way: &Way, best: &mut f32) -> bool {
    let vertices = l.end[1] - l.begin[1] + 1;
    let first = (row - l.begin[0]) * vertices - l.begin[1] + col;
    l.has_tile(col, row) && tile_crossed(&l.vertices, first, vertices, way, best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::TileData;
    use crate::object::{object_bounds, object_matrix};
    use crate::terrain::{chunk_bounds, chunk_origin};
    use crate::wmo::{BspNode, Placement};

    /// The camera's kinds (`0x605d60`), a shot's (`0x6fcd60`) and the mouse's first leg's
    /// (`0x4f9930`).
    const CAMERA: u32 = 0x10_0171;
    const SHOT: u32 = 0x10_0111;
    const MOUSE: u32 = 0x100_0124;
    const ANY_LIQUID: u32 = 0x2_0000;
    const KEPT_LIQUID: u32 = 0x1_0000;

    /// The map's middle: four chunks round its corner, the buildings and one object layer.
    #[derive(Default)]
    struct World {
        chunks: Vec<Chunk>,
        defs: Vec<Arc<PlacedWmo>>,
        object: Option<Collision>,
    }

    impl TileData for World {
        fn chunk(&self, row: u32, col: u32) -> Option<&Chunk> {
            let at = [512 + row as i32, 512 + col as i32];
            self.chunks.iter().find(|c| [c.row, c.col] == at)
        }
    }

    impl ObjectLayer for World {
        fn collision(&self, _: u64, _: u32, _: u32) -> Option<Collision> {
            self.object.clone()
        }
    }

    impl MapData for World {
        fn wmo_only(&self) -> bool {
            self.chunks.is_empty()
        }
        fn tile(&self, row: u32, col: u32) -> Tile<'_> {
            match (row, col) {
                (32, 32) => Tile::Loaded(self),
                _ => Tile::Absent,
            }
        }
        fn map_objects(&self) -> &[Arc<PlacedWmo>] {
            &self.defs
        }
        fn objects(&self) -> Option<&dyn ObjectLayer> {
            Some(self)
        }
        fn liquid_type_flags(&self, id: u32) -> u32 {
            if id == 13 {
                KEPT_TYPE
            } else {
                0
            }
        }
    }

    fn chunk(row: i32, col: i32) -> Chunk {
        Chunk {
            row,
            col,
            z: 0.0,
            heights: [0.0; 145],
            holes: 0,
            impassable: false,
            doodads: Vec::new(),
            objects: Vec::new(),
            liquids: Vec::new(),
        }
    }

    /// A point `x` and `y` yards into the chunk at 512, 512, `z` up.
    fn at(x: f32, y: f32, z: f32) -> Vec3 {
        let o = chunk_origin(&chunk(512, 512));
        Vec3::new(o.x - x, o.y - y, z)
    }

    fn share(w: &World, from: Vec3, to: Vec3, flags: u32) -> Option<f32> {
        cast(w, from, to, flags).map(|m| m.share)
    }

    /// The same numbers every run, from 0 to 1.
    fn numbers() -> impl FnMut() -> f32 {
        let mut x = 0x2545_f491u32;
        move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as f32 / (1 << 24) as f32
        }
    }

    #[test]
    fn the_ground_stops_a_way_from_both_its_sides() {
        let mut w = World {
            chunks: vec![chunk(512, 512)],
            ..World::default()
        };
        let (over, under) = (at(10.0, 5.0, 3.0), at(10.0, 5.0, -1.0));
        let m = cast(&w, over, under, SHOT).expect("the ground");
        assert_eq!((m.share, m.point.z, m.id), (0.75, 0.0, 0));
        assert_eq!(share(&w, under, over, SHOT), Some(0.25));
        // No terrain asked, a hole there, and a way that stops short.
        assert_eq!(share(&w, over, under, SHOT & !TERRAIN), None);
        assert_eq!(share(&w, over, at(10.0, 5.0, 0.5), SHOT), None);
        w.chunks[0].holes = 1 << 4;
        assert_eq!(share(&w, over, under, SHOT), None);
    }

    #[test]
    fn an_impassable_chunks_fence_stops_no_way() {
        let mut fenced = chunk(512, 513);
        fenced.impassable = true;
        let w = World {
            chunks: vec![chunk(512, 512), fenced],
            ..World::default()
        };
        let (a, b) = (at(10.0, 5.0, 2.0), at(10.0, 60.0, 2.0));
        assert!(chunk_bounds(&w.chunks[1]).max.y < a.y);
        assert_eq!(share(&w, a, b, SHOT), None);
    }

    /// The walk from cell to cell passes over no cell the way crosses: its answer is that of every
    /// triangle tested in turn.
    #[test]
    fn the_cells_on_the_way_hold_the_nearest_of_all_the_ground() {
        let mut n = numbers();
        let mut w = World::default();
        for (row, col) in [(512, 512), (512, 513), (513, 512), (513, 513)] {
            let mut c = chunk(row, col);
            c.heights = std::array::from_fn(|_| n() * 6.0);
            w.chunks.push(c);
        }
        let mut met = 0;
        for _ in 0..4000 {
            let mut end = || at(0.2 + n() * 66.0, 0.2 + n() * 66.0, n() * 12.0 - 2.0);
            let (from, to) = (end(), end());
            let way = Way::new(from, to).expect("two points");
            let mut all = 1.0;
            for c in &w.chunks {
                let local = way.relative_to(chunk_origin(c));
                for cell in 0..64 {
                    cell_crossed(c, cell / 8, cell % 8, &local, &mut all);
                }
            }
            let got = share(&w, from, to, TERRAIN);
            assert_eq!(got, (all < 1.0).then_some(all), "{from:?} -> {to:?}");
            met += usize::from(got.is_some());
        }
        assert!(met > 1000, "{met} of the ways met the ground");
    }

    /// A square of two faces, 10 yards each way at `z`, as one leaf.
    fn floor(z: f32, flags: u8, material: u8) -> Group {
        let corner = |x, y| Vec3::new(x, y, z);
        Group {
            bounds: Bounds::new(corner(-10.0, -10.0), corner(10.0, 10.0)),
            vertices: vec![
                corner(-10.0, -10.0),
                corner(10.0, -10.0),
                corner(10.0, 10.0),
                corner(-10.0, 10.0),
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
            face_flags: vec![flags; 2],
            face_materials: vec![material; 2],
            nodes: vec![leaf(0, 2)],
            refs: vec![0, 1],
            ..Group::default()
        }
    }

    fn leaf(start: u32, count: u16) -> BspNode {
        BspNode {
            flags: LEAF,
            neg: NO_CHILD,
            pos: NO_CHILD,
            count,
            start,
            dist: 0.0,
        }
    }

    /// A building of the groups, each in its box and 5 yards over it, at the map's origin and
    /// turned half round, as a placement with no rotation is (`0x7bf460`). Material 1 is blended.
    fn building(groups: Vec<Group>) -> PlacedWmo {
        let reach =
            |lo: f32, hi: f32| Bounds::new(Vec3::new(-10.0, -10.0, lo), Vec3::new(10.0, 10.0, hi));
        let model = Model {
            bounds: reach(-50.0, 50.0),
            group_bounds: groups
                .iter()
                .map(|g| reach(g.bounds.min.z, g.bounds.max.z + 5.0))
                .collect(),
            blended: vec![false, true],
            loaded: true,
            groups: groups.into_iter().map(|g| Some(Arc::new(g))).collect(),
            ..Model::default()
        };
        let mut def = PlacedWmo::new(&Placement::default(), Vec3::default());
        def.prepare(Arc::new(model));
        def
    }

    fn town(def: PlacedWmo) -> World {
        World {
            defs: vec![Arc::new(def)],
            ..World::default()
        }
    }

    const TOP: Vec3 = Vec3::new(1.0, 2.0, 4.0);
    const BOTTOM: Vec3 = Vec3::new(1.0, 2.0, -4.0);

    /// The mask a trace's kinds give (`0x7ae140`), by the kind of face: the camera passes what is
    /// marked for it, a shot the details, the mouse what only collides and what is blended.
    #[test]
    fn a_way_passes_the_faces_its_kinds_leave_out() {
        const NO_CAMERA: u8 = 0x02;
        const DETAIL: u8 = 0x04;
        const COLLIDES: u8 = 0x08;
        const RENDERED: u8 = 0x20;
        for (face, material, camera, shot, mouse) in [
            (RENDERED, 0, true, true, true),
            (RENDERED, 1, true, true, false),
            (RENDERED, 0xff, true, true, true),
            (NO_CAMERA | RENDERED, 0, false, true, true),
            (DETAIL, 0, true, false, true),
            (COLLIDES, 0xff, true, true, false),
        ] {
            let w = town(building(vec![floor(0.0, face, material)]));
            for (flags, stops) in [(CAMERA, camera), (SHOT, shot), (MOUSE, mouse)] {
                let met = share(&w, TOP, BOTTOM, flags);
                assert_eq!(met, stops.then_some(0.5), "{face:#x} {material} {flags:#x}");
                assert_eq!(share(&w, BOTTOM, TOP, flags), met, "from the other side");
            }
        }
    }

    #[test]
    fn the_nearest_group_answers_and_a_def_that_is_not_solid_does_not() {
        let mut def = building(vec![floor(-3.0, 0x20, 0), floor(0.0, 0x20, 0)]);
        def.id = 7;
        let w = town(def.clone());
        let m = cast(&w, TOP, BOTTOM, SHOT).expect("the upper floor");
        assert_eq!((m.share, m.id), (0.5, 7));
        assert_eq!(share(&w, BOTTOM, TOP, SHOT), Some(0.125));
        def.flags |= DEF_NOT_SOLID;
        assert_eq!(share(&town(def), TOP, BOTTOM, SHOT), None);
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// How high the weather falls to over a chunk 300 yards down with `def` over it.
    fn weather_over(def: PlacedWmo) -> f32 {
        let mut c = chunk(512, 512);
        c.z = -300.0;
        let w = World {
            chunks: vec![c],
            ..town(def)
        };
        weather_height(&w, at(1.0, 1.0, 0.0), 40.0).expect("the ground, however far down")
    }

    /// The weather falls past the faces that only collide and past a ship, which its height is never
    /// asked of, but on a map with no chunks (`0x7adae3`).
    #[test]
    fn the_weather_falls_on_what_is_drawn_and_stands_still() {
        for (face, stops) in [(0x20, true), (0x04, true), (0x02, true), (0x08, false)] {
            let z = weather_over(building(vec![floor(1.0, face, 0)]));
            assert!(near(z, if stops { 1.0 } else { -300.0 }), "{face:#x}: {z}");
        }
        let mut ship = building(vec![floor(1.0, 0x20, 0)]);
        ship.flags |= DEF_MOVED;
        assert!(near(weather_over(ship.clone()), -300.0));
        let sea = town(ship);
        let z = weather_height(&sea, at(1.0, 1.0, 0.0), 40.0);
        assert!(z.is_some_and(|z| near(z, 1.0)), "{z:?}");
        assert_eq!(weather_height(&sea, at(1.0, 1.0, 0.0), 0.005), None);
    }

    /// The back of a face counts two yards higher than it lies, less the cosine between the fall and
    /// its normal; a building's water two yards, but over a floor its lift is that floor's.
    #[test]
    fn the_weather_stops_short_of_the_back_of_a_face_and_of_a_pool() {
        let near = |z: f32, want: f32| assert!(near(z, want), "{z} for {want}");
        let slope = |tilt: f32, corners: [u16; 6]| {
            let mut g = floor(0.0, 0x20, 0);
            g.vertices.iter_mut().for_each(|v| v.z = v.x * tilt);
            let high = Vec3::new(10.0, 10.0, 10.0);
            g.bounds = Bounds::new(Vec3::new(-10.0, -10.0, -10.0), high);
            g.indices = corners.to_vec();
            weather_over(building(vec![g]))
        };
        let (front, back) = ([0, 1, 2, 0, 2, 3], [0, 2, 1, 0, 3, 2]);
        near(slope(0.0, front), 0.0);
        near(slope(0.0, back), 1.0);
        // A normal 0.8 up.
        near(slope(0.75, front), 0.75);
        near(slope(0.75, back), 0.75 + 1.2);
        let pool = |bottom: u8| {
            let mut g = floor(-5.0, bottom, 0);
            let (vertices, tiles) = ([3, 3], [2, 2]);
            let (heights, wet) = ([2.0; 9], vec![1u8; 4]);
            g.liquid = GroupLiquid::new(0x4, 0x1000, 13, vertices, tiles, [0.0; 2], &heights, wet);
            weather_over(building(vec![g]))
        };
        near(pool(0x08), 4.0);
        near(pool(0x20), 2.0);
    }

    /// The highest of the ground, its liquid and a doodad's hull; nothing over a hole, and no game
    /// object.
    #[test]
    fn the_weather_falls_on_the_highest_of_the_chunk() {
        let fall = |c: Chunk| {
            let w = World {
                chunks: vec![c],
                ..World::default()
            };
            let z = weather_height(&w, at(10.0, 5.0, 0.0), 40.0)?;
            Some((z * 1000.0).round() / 1000.0)
        };
        let mut c = chunk(512, 512);
        assert_eq!(fall(c.clone()), Some(0.0));
        let wet = |z: f32| {
            ChunkLiquid::mh2o(
                &chunk(512, 512),
                2,
                0,
                0,
                8,
                8,
                vec![true; 64],
                &[z; 81],
                z,
                z,
            )
        };
        c.liquids = vec![wet(2.0), wet(3.0)];
        assert_eq!(fall(c.clone()), Some(2.0), "the first liquid");
        c.liquids = vec![wet(-2.0)];
        assert_eq!(fall(c.clone()), Some(0.0));
        c.holes = !0;
        assert_eq!(fall(c.clone()), None);
        let d = prop(0, at(12.0, 5.0, 4.0), 6.0);
        c.doodads = vec![Arc::new(Doodad { id: 9, ..d.clone() })];
        assert_eq!(fall(c.clone()), None, "one that is a game object's");
        c.doodads = vec![Arc::new(d)];
        assert_eq!(fall(c), Some(4.0));
    }

    /// The BSP walk reaches every leaf a face the way crosses is in: its answer is that of every
    /// face tested in turn.
    #[test]
    fn the_split_faces_answer_as_all_of_them_do() {
        let mut n = numbers();
        let mut g = Group {
            bounds: Bounds::new(Vec3::new(-10.0, -10.0, 0.0), Vec3::new(10.0, 10.0, 5.0)),
            ..Group::default()
        };
        for i in 0..200u16 {
            let mid = [n() * 16.0 - 8.0, n() * 16.0 - 8.0, 1.0 + n() * 3.0];
            for j in 0..3 {
                let [x, y, z] = mid.map(|v| v + n() * 2.0 - 1.0);
                g.vertices.push(Vec3::new(x, y, z));
                g.indices.push(3 * i + j);
            }
            g.face_flags.push(0x20);
            g.face_materials.push(0);
        }
        // Eight leaves under splits on each axis, a face in every leaf it reaches into.
        let bounds = g.bounds;
        split(&mut g, (0..200).collect(), bounds, 0);
        let all: Vec<[Vec3; 3]> = (g.vertices.as_chunks::<3>().0).to_vec();
        let w = town(building(vec![g]));
        let inverse = w.defs[0].inverse;
        let mut met = 0;
        for _ in 0..4000 {
            let mut end = || Vec3::new(n() * 24.0 - 12.0, n() * 24.0 - 12.0, n() * 7.0 - 1.0);
            let (from, to) = (end(), end());
            let way = Way::new(from, to).and_then(|w| w.through(&inverse));
            let way = way.expect("two points");
            let nearest = all
                .iter()
                .filter_map(|&t| way.crosses(t, FACE_SLACK))
                .filter(|&t| t <= 1.0)
                .fold(None, |a: Option<f32>, t| Some(a.map_or(t, |a| a.min(t))));
            let got = share(&w, from, to, SHOT);
            assert_eq!(got.is_some(), nearest.is_some(), "{from:?} -> {to:?}");
            if let (Some(a), Some(b)) = (got, nearest) {
                assert!((a - b).abs() < 1e-5, "{a} for {b}, {from:?} -> {to:?}");
                met += 1;
            }
        }
        assert!(met > 1000, "{met} of the ways met a face");
    }

    fn split(g: &mut Group, faces: Vec<u16>, b: Bounds, depth: usize) -> u16 {
        let node = g.nodes.len();
        if depth == 3 {
            g.nodes.push(leaf(g.refs.len() as u32, faces.len() as u16));
            g.refs.extend(faces);
            return node as u16;
        }
        let of = |v: Vec3| [v.x, v.y, v.z][depth];
        let dist = (of(b.min) + of(b.max)) * 0.5;
        g.nodes.push(BspNode {
            flags: depth as u16,
            dist,
            ..leaf(0, 0)
        });
        for above in [false, true] {
            let kept = faces.iter().copied().filter(|&f| {
                let v = &g.vertices[3 * usize::from(f)..][..3];
                v.iter().any(|&v| (of(v) >= dist) == above)
            });
            let kept = kept.collect();
            let child = split(g, kept, b, depth + 1);
            let n = &mut g.nodes[node];
            *(if above { &mut n.pos } else { &mut n.neg }) = child;
        }
        node as u16
    }

    /// A square hull of side 1 at `z` 0 of its model.
    fn hull() -> Arc<doodad::Model> {
        let v = |x, y| Vec3::new(x, y, 0.0);
        let b = Bounds::new(v(-0.5, -0.5), v(0.5, 0.5));
        Arc::new(doodad::Model {
            bounds: b,
            collision_box: b,
            vertices: vec![v(-0.5, -0.5), v(0.5, -0.5), v(0.5, 0.5), v(-0.5, 0.5)],
            indices: vec![0, 1, 2, 0, 2, 3],
            normals: vec![Vec3::new(0.0, 0.0, 1.0); 2],
        })
    }

    /// The hull at `p`, turned on its edge's way and `scale` times as large.
    fn prop(id: u64, p: Vec3, scale: f32) -> Doodad {
        let m = object_matrix(p, [0.0, 0.0, 0.6, 0.8], scale);
        Doodad::loaded(1, id, m, p, hull())
    }

    #[test]
    fn a_doodad_stops_a_way_by_its_scaled_hull_once_it_is_read() {
        let (over, under) = (at(10.0, 5.0, 8.0), at(10.0, 5.0, -8.0));
        let world = |d: Doodad| {
            let mut c = chunk(512, 512);
            c.doodads.push(Arc::new(d));
            World {
                chunks: vec![c],
                ..World::default()
            }
        };
        let d = prop(0, at(12.0, 5.0, 4.0), 6.0);
        let w = world(d.clone());
        assert_eq!(share(&w, over, under, SHOT), Some(0.25));
        assert_eq!(share(&w, under, over, CAMERA & !TERRAIN), Some(0.75));
        // The mouse's trace asks for no hull, and a small one is not on the way.
        assert_eq!(share(&w, over, under, 0x120), Some(0.5));
        let small = world(prop(0, at(12.0, 5.0, 4.0), 1.0));
        assert_eq!(share(&small, over, under, SHOT), Some(0.5));
        let unread = Doodad {
            pending: Some(d.extent),
            ..d.clone()
        };
        assert_eq!(share(&world(unread), over, under, SHOT), Some(0.5));
        // One with an id answers to another kind, and what the chunks' pass meets leaves no id.
        let w = world(Doodad { id: 9, ..d });
        assert_eq!(share(&w, over, under, 0x111), Some(0.5));
        let m = cast(&w, over, under, SHOT).expect("the hull");
        assert_eq!((m.share, m.id), (0.25, 0));
    }

    #[test]
    fn a_doodad_in_a_building_leaves_its_id_unless_the_building_has_one() {
        let mut def = building(vec![floor(0.0, 0x20, 0)]);
        let d = prop(9, Vec3::new(1.0, 2.0, 2.0), 1.0);
        def.add_doodad(0, Arc::new(d));
        let m = cast(&town(def.clone()), TOP, BOTTOM, SHOT).expect("the hull");
        assert_eq!((m.share, m.id), (0.25, 9));
        def.id = 7;
        let m = cast(&town(def), TOP, BOTTOM, SHOT).expect("the hull");
        assert_eq!((m.share, m.id), (0.25, 7));
    }

    #[test]
    fn a_game_object_stops_a_way_that_asks_for_objects() {
        let m = object_matrix(at(10.0, 5.0, 4.0), [0.0, 0.0, 0.0, 1.0], 2.0);
        let mut c = chunk(512, 512);
        let e = Entity {
            guid: 5,
            param: 0,
            flags: SOLID,
        };
        c.objects.push(Arc::new(e));
        let mut w = World {
            chunks: vec![c],
            object: Some(Collision {
                id: 5,
                bounds: object_bounds(&m, &hull()),
                matrix: m,
                model: hull(),
            }),
            ..World::default()
        };
        let (over, under) = (at(10.0, 5.2, 8.0), at(10.0, 5.2, -8.0));
        assert_eq!(share(&w, over, under, SHOT), Some(0.25));
        assert_eq!(share(&w, over, under, 0x151), Some(0.5));
        w.chunks[0].objects[0] = Arc::new(Entity {
            flags: SOLID | SKIPPED,
            ..e
        });
        assert_eq!(share(&w, over, under, SHOT), Some(0.5));
    }

    #[test]
    fn a_chunks_liquid_stops_a_way_that_asks_for_it() {
        let mut c = chunk(512, 512);
        let mut wet = vec![true; 64];
        wet[0] = false;
        let sheet = ChunkLiquid::mh2o(&c, 2, 0, 0, 8, 8, wet, &[2.0; 81], 2.0, 2.0);
        c.liquids.push(sheet);
        let mut w = World {
            chunks: vec![c],
            ..World::default()
        };
        let (over, under) = (at(10.0, 5.0, 4.0), at(10.0, 5.0, -4.0));
        assert_eq!(share(&w, over, under, TERRAIN | ANY_LIQUID), Some(0.25));
        assert_eq!(share(&w, over, under, TERRAIN), Some(0.5));
        // The first tile is dry, and the kind that keeps to flagged types passes this one.
        let (dry, below) = (at(2.0, 2.0, 4.0), at(2.0, 2.0, -4.0));
        assert_eq!(share(&w, dry, below, ANY_LIQUID), None);
        assert_eq!(share(&w, over, under, KEPT_LIQUID), None);
        w.chunks[0].liquids[0].kind = 13;
        assert_eq!(share(&w, over, under, KEPT_LIQUID), Some(0.25));
    }

    #[test]
    fn a_buildings_pool_stops_a_way_over_its_wet_tiles() {
        let mut g = floor(0.0, 0x20, 0);
        let mut tiles = vec![1u8; 4];
        tiles[3] = 0xf;
        g.liquid = GroupLiquid::new(
            0x4,
            0x1000,
            13,
            [3, 3],
            [2, 2],
            [0.0, 0.0],
            &[2.0; 9],
            tiles,
        );
        let w = town(building(vec![g]));
        let down = |x: f32, y: f32, flags: u32| {
            share(&w, Vec3::new(-x, -y, 4.0), Vec3::new(-x, -y, -4.0), flags)
        };
        assert_eq!(down(1.0, 2.0, SHOT | ANY_LIQUID), Some(0.25));
        assert_eq!(down(1.0, 2.0, SHOT), Some(0.5));
        assert_eq!(down(6.0, 6.0, SHOT | ANY_LIQUID), Some(0.5), "the dry tile");
        assert_eq!(
            down(-1.0, 2.0, SHOT | ANY_LIQUID),
            Some(0.5),
            "past its edge"
        );
        // Along its length, off its square at both ends.
        let slant = share(
            &w,
            Vec3::new(2.0, -1.0, 3.0),
            Vec3::new(-10.0, -1.0, 1.0),
            ANY_LIQUID,
        );
        assert!(slant.is_some_and(|t| (t - 0.5).abs() < 1e-5), "{slant:?}");
    }

    #[test]
    fn a_way_with_no_length_meets_nothing() {
        let w = World {
            chunks: vec![chunk(512, 512)],
            ..World::default()
        };
        let p = at(10.0, 5.0, 0.0);
        assert_eq!(cast(&w, p, p, SHOT), None);
    }
}
