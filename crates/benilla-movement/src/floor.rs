//! What a unit stands on, by the ray its link casts down (`0x7c2a70`): the `TerrainType` id of the
//! WMO face under it, or that the ground answers. A unit keeps the answer at `+0xa40`, which its
//! footprints (`0x723b61`), footstep spray (`0x723ce6`), footstep sound (`0x7472e8`) and death thud
//! (`0x74666f`) read.
//!
//! The ray meets every WMO of the map's list (`0x7c27b7`), a game object's too, by the faces of its
//! render and detail geometry, and the portals of a room (`0x7af520`): an opening is as near as the
//! ground has to come under a unit, whatever floor lies beyond it.

use std::sync::Arc;

use crate::math::{Bounds, Vec3};
use crate::matrix;
use crate::portal::{self, Portals};
use crate::wmo::{self, BspNode, Group, Model, PlacedWmo, RayFaces, LEAF, NO_CHILD};
use crate::x87::{store, MS_TO_S};

/// How far over the unit's link point the ray starts (`0x9e3004`).
pub const LIFT: f32 = 0.1;
/// How far the ray reaches under that point, and over it when nothing is under it (`0x9ea080`).
pub const REACH: f32 = 1000.0;
/// The share of the ray's length at which a face still counts (`0xa40314`).
const LONGEST: f32 = 1.05;
/// A def flag: hidden, which no ray meets (`def+0xc`, `0x7c27d1`) and nothing links into (`0x7c2c25`).
pub const DEF_UNDRAWN: u32 = 0x20;
/// A def flag: placed by a matrix, as a transport's is (`0x7b64fc`).
pub const DEF_MOVED: u32 = 0x400;
/// How far past the nearest face a portal still takes its place, as a share of the ray
/// (`0x9e8cd0`).
const PORTAL_TIE: f32 = 1.0e-4;
/// The MOGI flags of a group the ray passes (`0x7c2664`).
const GROUP_PASSED: u32 = 0x41_0080;
/// The MOGI flag of an outdoor group (`0x7c268c`).
const GROUP_OUTDOOR: u32 = 0x8;
/// The MOPY flag of a face that is drawn (`0x7c667c`).
const FACE_RENDERED: u8 = 0x20;
/// The MOPY flag of a face that only collides, read where that one is clear (`0x7c66b8`).
const FACE_COLLIDES: u8 = 0x08;
/// The MOPY flag of a detail face, read where both are clear (`0x7c66e4`).
const FACE_DETAIL: u8 = 0x04;

/// What is under a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Floor {
    /// No WMO, or the ground over it: the chunk's terrain type answers (`0x7a0530`).
    Ground,
    /// A WMO: the `TerrainType` id of the face's material (`0x7b39b0`), or `None`, the reference's
    /// -1, where only a collision face is under the unit.
    Wmo(Option<u32>),
}

/// The group a record holds (`record+0x0`, `+0x4`): its def's unique id and the group's index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub def: u32,
    pub group: usize,
}

/// The groups a unit's link cast stops at (`0x7c28f0`), a moved def's ahead of a placed one's
/// (`0x7c2a44`). Each is the nearest face or portal of its kind of def, else its nearest detail
/// face (`0x7c2817`-`0x7c2854`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Links {
    pub moved: Option<Link>,
    pub placed: Option<Link>,
}

/// One way the link cast looks: where the ray starts and ends, and the point an interior group's
/// box has to hold (`0x7c28f0` `[ebp+0xc]`, `[ebp+0x10]` and `[ebp+0x14]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Leg {
    pub from: Vec3,
    pub to: Vec3,
    pub point: Vec3,
}

/// A link cast's two ways: down from over the link point, and up from it when nothing is under
/// it (`0x7c29a0`), each [`REACH`] past that point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub down: Leg,
    pub up: Leg,
    /// Both kinds of def keep their link. A game object (`0x7c2e70`) keeps a placed def's only
    /// where no moved def's is met (`0x7c29ec`-`0x7c29fb`).
    pub both: bool,
}

impl Pose {
    /// A unit's (`0x7c2a70`): one point a tenth of a yard over its link point (`0x9e3004`) starts
    /// the ray down and is its box point; the way up starts at the link point itself, which
    /// overwrites that point (`0x7c29a0`-`0x7c29c9`).
    pub fn unit(at: Vec3) -> Self {
        let from = Vec3::new(at.x, at.y, at.z + LIFT);
        Self {
            down: Leg {
                from,
                to: Vec3::new(at.x, at.y, at.z - REACH),
                point: from,
            },
            up: Leg {
                from: at,
                to: Vec3::new(at.x, at.y, at.z + REACH),
                point: at,
            },
            both: true,
        }
    }
}

/// The nearest faces in one kind of def, as shares of the ray, with their groups.
#[derive(Clone, Copy)]
struct Nearest {
    /// The nearest face of any kind or portal, which is compared with the ground.
    any: Option<(f32, Link)>,
    /// The nearest face that has a material, and that material's terrain type.
    drawn: Option<(f32, Option<u32>, Link)>,
}

impl Nearest {
    /// What is compared with the ground: a detail face where nothing else is met (`0x7c2817`).
    fn near(&self) -> Option<f32> {
        self.any.map(|(t, _)| t).or(self.drawn.map(|(t, ..)| t))
    }

    /// The group linked: the record compared with the ground's.
    fn link(&self) -> Option<Link> {
        self.any.map(|(_, l)| l).or(self.drawn.map(|(.., l)| l))
    }
}

const NOTHING: Nearest = Nearest {
    any: None,
    drawn: None,
};

/// What is under a unit whose link point is `at`, with the ground at `ground` below or above it.
pub fn under(defs: &[Arc<PlacedWmo>], at: Vec3, ground: Option<f32>) -> Floor {
    // A moved def answers before a placed one, whichever is nearer (`0x7c2a44`).
    match race(defs, Pose::unit(at), ground)
        .into_iter()
        .flatten()
        .next()
    {
        Some(h) => Floor::Wmo(h.drawn.and_then(|(_, kind, _)| kind)),
        None => Floor::Ground,
    }
}

/// The groups the link cast `pose` stops at, with the ground at `ground` under the way down's
/// start or over it: the groups a unit's or a game object's map links go into, and the rooms the
/// name and area walks read (`0x7a1430`).
pub fn links(defs: &[Arc<PlacedWmo>], pose: Pose, ground: Option<f32>) -> Links {
    let [moved, placed] = race(defs, pose, ground).map(|h| h.and_then(|h| h.link()));
    Links { moved, placed }
}

/// The link cast `pose` (`0x7c28f0`): each kind of def's nearest faces, those the ground under
/// the way down's start is no nearer than (`0x7c2a03`); and with nothing met and no ground, the
/// way up's, which the ground does not race.
fn race(defs: &[Arc<PlacedWmo>], pose: Pose, ground: Option<f32>) -> [Option<Nearest>; 2] {
    // Ground over the start is none (`0x7c2953`), read on the share before its store: a NaN
    // ground stays, and one a hair over the start goes though its share stores as -0.
    let ground = ground.and_then(|z| {
        let share = ground_share(pose.down.from.z, z);
        (share >= 0.0 || share.is_nan()).then(|| store(share))
    });
    let hits = cast(defs, pose.down, pose.both);
    if ground.is_none() && hits.iter().all(|h| h.near().is_none()) {
        let hits = cast(defs, pose.up, pose.both);
        return hits.map(|h| h.near().is_some().then_some(h));
    }
    hits.map(|h| {
        // Only ground nearer clears a record (`0x7c2a03`, `test ah,5`): a tie or a NaN keeps it.
        let near = h
            .near()
            .is_some_and(|t| ground.is_none_or(|g| g >= t || g.is_nan()));
        near.then_some(h)
    })
}

/// The ground's share of the ray when it lies at `z` under a start at `from_z`
/// (`0x7c293e`-`0x7c294a`): the drop times the `f32` thousandth (`0x9e1134`), at the unit's 53
/// bits, before its store (`0x7c2950`). Not the drop over [`REACH`], which can round to another
/// `f32`.
fn ground_share(from_z: f32, z: f32) -> f64 {
    (f64::from(from_z) - f64::from(z)) * f64::from(MS_TO_S)
}

/// The nearest faces on the way `leg` (`0x7c2700`), of the moved defs, then of the others;
/// without `both`, the others' only where no moved def's is met.
fn cast(defs: &[Arc<PlacedWmo>], leg: Leg, both: bool) -> [Nearest; 2] {
    let (from, to) = (leg.from, leg.to);
    let mut hits = [NOTHING; 2];
    for def in defs {
        let Some(model) = def.model.as_deref() else {
            continue;
        };
        if def.flags & DEF_UNDRAWN != 0 || !crosses(&def.bounds, from, to) {
            continue;
        }
        let moved = def.flags & DEF_MOVED != 0;
        let ray = Ray::new(
            matrix::transform(from, &def.inverse),
            matrix::transform(to, &def.inverse),
        );
        let point = matrix::transform(leg.point, &def.inverse);
        let hit = &mut hits[usize::from(!moved)];
        for (i, group) in model.groups.iter().enumerate() {
            let (Some(group), Some(bounds)) = (group, model.group_bounds.get(i)) else {
                continue;
            };
            let flags = model.group_flags.get(i).copied().unwrap_or(0);
            if flags & GROUP_PASSED != 0 || !crosses(bounds, ray.from, ray.to) {
                continue;
            }
            // An interior, and any group of a moved def, answers only from inside its box.
            if (moved || flags & GROUP_OUTDOOR == 0) && !holds(bounds, point) {
                continue;
            }
            let link = Link {
                def: def.unique_id,
                group: i,
            };
            wmo::ray_faces(group, ray.from, ray.to, |faces| {
                ray.meet(model, group, faces, 0, link, hit);
            });
            if flags & GROUP_OUTDOOR == 0 {
                ray.meet_portals(model, group, link, hit);
            }
        }
    }
    if !both && hits[0].near().is_some() {
        hits[1] = NOTHING;
    }
    hits
}

/// A ray in a def's space.
struct Ray {
    from: Vec3,
    to: Vec3,
}

impl Ray {
    fn new(from: Vec3, to: Vec3) -> Self {
        Self { from, to }
    }

    /// The faces of `group` under the BSP node `node` (`0x7ca600`), the side the ray starts on
    /// first, as a later face wins a tie; at a leaf, those the group's walk `faces` tests.
    fn meet(
        &self,
        model: &Model,
        group: &Group,
        faces: &mut RayFaces<'_>,
        node: usize,
        link: Link,
        hit: &mut Nearest,
    ) {
        let Some(n) = group.nodes.get(node) else {
            return;
        };
        if n.flags & LEAF != 0 {
            faces.leaf(node, |face| self.meet_face(model, group, face, link, hit));
            return;
        }
        let (a, b) = (axis(self.from, n), axis(self.to, n));
        // As the reference's, wide enough for a face that lies in the plane.
        const SLACK: f32 = 0.01;
        let above = (n.pos, a.max(b) >= n.dist - SLACK);
        let below = (n.neg, a.min(b) <= n.dist + SLACK);
        let order = if a >= n.dist {
            [above, below]
        } else {
            [below, above]
        };
        for (child, reached) in order {
            // A child always follows its parent in the file, so a bad file cannot loop.
            if reached && child != NO_CHILD && usize::from(child) > node {
                self.meet(model, group, faces, usize::from(child), link, hit);
            }
        }
    }

    /// One face the walk tests (`0x7c6600`): either side of it stops the ray. A face with none of
    /// the three kinds' flags keeps no record, so its crossing is not worked out.
    fn meet_face(&self, model: &Model, group: &Group, face: usize, link: Link, hit: &mut Nearest) {
        let Some(&flags) = group.face_flags.get(face) else {
            return;
        };
        if flags & (FACE_RENDERED | FACE_COLLIDES | FACE_DETAIL) == 0 {
            return;
        }
        let corner = |i: usize| {
            let v = *group.indices.get(face * 3 + i)?;
            group.vertices.get(usize::from(v)).copied()
        };
        let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) else {
            return;
        };
        let Some(t) = self.crossing([a, b, c]) else {
            return;
        };
        // A detail face alone is no floor of its own to compare with the ground (`0x7c66e4`).
        if flags & (FACE_RENDERED | FACE_COLLIDES) != 0 && hit.any.is_none_or(|(n, _)| t <= n) {
            hit.any = Some((t, link));
        }
        // A collision face gives no material, one flagged detail as well included (`0x7c66b8`).
        let has_material =
            flags & FACE_RENDERED != 0 || flags & (FACE_COLLIDES | FACE_DETAIL) == FACE_DETAIL;
        if has_material && hit.drawn.is_none_or(|(n, ..)| t <= n) {
            let kind = group
                .face_materials
                .get(face)
                .and_then(|m| model.ground_types.get(usize::from(*m)));
            hit.drawn = Some((t, kind.copied(), link));
        }
    }

    /// The portals of a room (`0x7af520`, from `0x7c1eb3`): the nearest crossed, a later one on a
    /// tie (`0x7af66d`), takes the nearest face's place unless it lies past it by
    /// [`PORTAL_TIE`] (`0x7c1ebc`). Its record names the group on the side of its plane the ray
    /// starts on (`0x7af6c9`-`0x7af6fe`), this one or the one behind it. The floor's material
    /// stays (`0x7c1ef0`), so an opening with a floor beyond it answers with that floor, and one
    /// without with no material.
    fn meet_portals(&self, model: &Model, group: &Group, link: Link, hit: &mut Nearest) {
        let Portals { all, refs } = &model.portals;
        let (start, count) = group.portal_refs;
        let dir = sub(self.to, self.from);
        let length = dot(dir, dir).sqrt();
        let dir = [dir.x / length, dir.y / length, dir.z / length];
        let from = [self.from.x, self.from.y, self.from.z];
        let mut nearest: Option<(f32, Link)> = None;
        let refs = refs
            .iter()
            .skip(usize::from(start))
            .take(usize::from(count));
        // Its other side has to be read (`0x7af613`).
        for r in refs.filter(|r| matches!(model.groups.get(usize::from(r.group)), Some(Some(_)))) {
            let Some(p) = all.get(usize::from(r.portal)) else {
                continue;
            };
            let Some(t) = portal::crossing(p.plane, &p.corners, from, dir, portal::SNAP) else {
                continue;
            };
            let t = t / length;
            if t > LONGEST || nearest.is_some_and(|(n, _)| t > n) {
                continue;
            }
            let group = if starts_ahead(p.plane, from) == (r.side > 0) {
                link.group
            } else {
                usize::from(r.group)
            };
            nearest = Some((t, Link { group, ..link }));
        }
        if let Some((t, link)) = nearest {
            if t - hit.any.map_or(LONGEST, |(n, _)| n) < PORTAL_TIE {
                hit.any = Some((t, link));
            }
        }
    }

    /// Where the ray crosses a triangle, as a share of its length (`0x983490`). The first
    /// coordinate, along `b - a`, has to lie within the slack of both its ends
    /// (`0x98359b`-`0x9835b3`); the second only over its lower end (`0x9835ee`), its upper end
    /// being the sum's (`0x9835fa`-`0x98360b`). So the slack past the corner `b` is narrower than
    /// past `c`.
    fn crossing(&self, [a, b, c]: [Vec3; 3]) -> Option<f32> {
        /// The slack at a triangle's edges (`0xa32f78`, passed at `0x7c6670` and `0x7c6b56`).
        const EDGE: f32 = 0.002;
        let (dir, e1, e2) = (sub(self.to, self.from), sub(b, a), sub(c, a));
        let p = cross(dir, e2);
        let det = dot(e1, p);
        if det.abs() < 1e-6 {
            return None;
        }
        let s = sub(self.from, a);
        let u = dot(s, p) / det;
        let q = cross(s, e1);
        let v = dot(dir, q) / det;
        let t = dot(e2, q) / det;
        let within = (-EDGE..=1.0 + EDGE).contains(&u) && v >= -EDGE && u + v <= 1.0 + EDGE;
        (within && (0.0..=LONGEST).contains(&t)).then_some(t)
    }
}

/// Whether `from` lies on the side of `plane` its normal points to, or on it (`0x7af6b2`-`0x7af6d7`):
/// `(nz·z + ny·y) + x·nx + d` at the unit's 53 bits, against 0; a NaN is behind.
fn starts_ahead(plane: [f32; 4], [x, y, z]: [f32; 3]) -> bool {
    let [nx, ny, nz, d] = plane.map(f64::from);
    let [x, y, z] = [x, y, z].map(f64::from);
    nz * z + ny * y + x * nx + d >= 0.0
}

fn axis(p: Vec3, n: &BspNode) -> f32 {
    [p.x, p.y, p.z][usize::from(n.flags & 3).min(2)]
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

fn dot(a: Vec3, b: Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(
        a.y * b.z - a.z * b.y,
        a.z * b.x - a.x * b.z,
        a.x * b.y - a.y * b.x,
    )
}

fn sides(b: &Bounds, p: Vec3) -> [(f32, f32, f32); 3] {
    [
        (b.min.x, b.max.x, p.x),
        (b.min.y, b.max.y, p.y),
        (b.min.z, b.max.z, p.z),
    ]
}

/// Whether a box holds a point (`0x75b5b0`).
fn holds(b: &Bounds, p: Vec3) -> bool {
    sides(b, p).iter().all(|(lo, hi, p)| lo <= p && p <= hi)
}

/// Whether the way from `from` to `to` meets a box (`0x7f9480`).
fn crosses(b: &Bounds, from: Vec3, to: Vec3) -> bool {
    let (mut near, mut far) = (0.0f32, 1.0f32);
    for ((lo, hi, a), (_, _, z)) in sides(b, from).into_iter().zip(sides(b, to)) {
        let d = z - a;
        if d == 0.0 {
            if a < lo || a > hi {
                return false;
            }
            continue;
        }
        let (s, e) = ((lo - a) / d, (hi - a) / d);
        near = near.max(s.min(e));
        far = far.min(s.max(e));
    }
    near <= far
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portal::{Portal, PortalRef};
    use crate::wmo::Placement;

    /// The flags of a face that is drawn and stood on.
    const SOLID: u8 = 0x20;
    const OUTDOOR: u32 = GROUP_OUTDOOR;

    /// A square floor of `flags` faces, 10 yards each way at `z`, whose material is `material`.
    fn floor(z: f32, flags: u8, material: u8) -> Group {
        let corner = |x, y| Vec3::new(x, y, z);
        Group {
            vertices: vec![
                corner(-10.0, -10.0),
                corner(10.0, -10.0),
                corner(10.0, 10.0),
                corner(-10.0, 10.0),
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
            face_flags: vec![flags; 2],
            face_materials: vec![material; 2],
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

    /// A WMO of the groups with their MOGI flags, whose materials 0 and 1 are of terrain types 7
    /// and 9; each group's box reaches 5 yards over its floor.
    fn wmo(groups: Vec<(u32, Group)>) -> PlacedWmo {
        let reach =
            |lo: f32, hi: f32| Bounds::new(Vec3::new(-10.0, -10.0, lo), Vec3::new(10.0, 10.0, hi));
        let model = Model {
            bounds: reach(-500.0, 500.0),
            group_bounds: groups
                .iter()
                .map(|(_, g)| reach(g.vertices[0].z, g.vertices[0].z + 5.0))
                .collect(),
            group_flags: groups.iter().map(|(f, _)| *f).collect(),
            ground_types: vec![7, 9],
            portals: Portals::default(),
            loaded: true,
            groups: groups.into_iter().map(|(_, g)| Some(Arc::new(g))).collect(),
        };
        let mut def = PlacedWmo::new(&Placement::default(), Vec3::default());
        def.prepare(Arc::new(model));
        def
    }

    /// What is under a unit linked at `z`, over ground at `ground`.
    fn at(defs: Vec<PlacedWmo>, z: f32, ground: Option<f32>) -> Floor {
        let defs: Vec<_> = defs.into_iter().map(Arc::new).collect();
        under(&defs, Vec3::new(1.0, 2.0, z), ground)
    }

    #[test]
    fn a_floor_answers_with_its_faces_material() {
        for group in [0, OUTDOOR] {
            for (material, kind) in [(0, Some(7)), (1, Some(9)), (0xff, None)] {
                let def = wmo(vec![(group, floor(0.0, SOLID, material))]);
                assert_eq!(at(vec![def], 1.0, Some(-3.0)), Floor::Wmo(kind));
            }
        }
        assert_eq!(at(vec![], 1.0, Some(-3.0)), Floor::Ground);
    }

    #[test]
    fn the_nearer_of_floor_and_ground_answers() {
        let def = || vec![wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))])];
        assert_eq!(at(def(), 1.0, Some(0.5)), Floor::Ground);
        assert_eq!(at(def(), 1.0, Some(-0.5)), Floor::Wmo(Some(7)));
        // Ground over the unit is none, as in a cellar.
        assert_eq!(at(def(), 1.0, Some(30.0)), Floor::Wmo(Some(7)));
        // Two floors: the upper one.
        let two = wmo(vec![
            (OUTDOOR, floor(-2.0, SOLID, 0)),
            (OUTDOOR, floor(0.0, SOLID, 1)),
        ]);
        assert_eq!(at(vec![two], 1.0, None), Floor::Wmo(Some(9)));
    }

    /// Ground at the floor's very share keeps the floor (`0x7c2a03`, `0x7c2a11`): only ground
    /// nearer than it answers, for a moved def's link as for a placed one's.
    #[test]
    fn ground_level_with_the_floor_keeps_the_floor() {
        let pose = Pose::unit(Vec3::new(1.0, 2.0, 1.0));
        // 12340's share of the ground (`0x7c293e`-`0x7c2950`), written out apart from the code's.
        let share =
            |z: f32| ((f64::from(pose.down.from.z) - f64::from(z)) * f64::from(0.001f32)) as f32;
        for moved in [false, true] {
            let mut def = wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))]);
            def.flags |= if moved { DEF_MOVED } else { 0 };
            let defs = [Arc::new(def)];
            let t = cast(&defs, pose.down, true)[usize::from(!moved)]
                .near()
                .expect("the floor is met");
            assert!(t > 0.0, "the floor lies under the start");
            // The ground's height whose share is the floor's, a few steps of an f32 from the
            // nearest, and the lowest one over it whose share is less.
            let mut z = pose.down.from.z - t * REACH;
            for _ in 0..1024 {
                if share(z) == t {
                    break;
                }
                z = if share(z) > t {
                    z.next_up()
                } else {
                    z.next_down()
                };
            }
            assert_eq!(share(z), t, "a ground height level with the floor");
            // The floor's share is of the whole ray, 0.1 yd longer than the ground's thousand
            // yards, so that height lies over the floor: shares, not yards, are compared.
            assert!(z > 0.0, "the tie lies over the floor, at {z}");
            let mut higher = z.next_up();
            while share(higher) >= t {
                higher = higher.next_up();
            }
            let link = Some(Link { def: 0, group: 0 });
            let kept = links(&defs, pose, Some(z));
            assert_eq!(
                under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(z)),
                Floor::Wmo(Some(7))
            );
            assert_eq!(
                if moved { kept.moved } else { kept.placed },
                link,
                "moved {moved}"
            );
            assert_eq!(
                under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(higher)),
                Floor::Ground
            );
            assert_eq!(links(&defs, pose, Some(higher)), Links::default());
        }
    }

    /// The ground's share is the drop times the `f32` thousandth at 53 bits (`0x7c294a`), which
    /// rounds otherwise than the drop over a thousand yards does at some heights.
    #[test]
    fn the_grounds_share_is_its_drop_times_a_thousandth() {
        let from = 1.1f32;
        let mut differ = 0;
        let mut z = -3.0f32;
        while z < from {
            let x87 = ((f64::from(from) - f64::from(z)) * f64::from(0.001f32)) as f32;
            assert_eq!(
                store(ground_share(from, z)).to_bits(),
                x87.to_bits(),
                "at {z}"
            );
            differ += usize::from((from - z) / REACH != x87);
            z += 0.001;
        }
        assert!(differ > 0, "some heights round apart");
    }

    /// The ground over the start is none by its share before the store (`0x7c2953`): ground a
    /// hair over a start at 0, whose share stores as -0, is none, so the cast looks up; and only
    /// ground nearer than a record clears it (`0x7c2a03`), so a NaN ground is ground that clears
    /// nothing and leaves no way up.
    #[test]
    fn the_ground_over_the_start_is_read_before_its_store() {
        let over = || [Arc::new(wmo(vec![(OUTDOOR, floor(5.0, SOLID, 0))]))];
        // A start at -0.1 + 0.1 = 0, and the least ground over it.
        let at = Vec3::new(1.0, 2.0, -0.1);
        assert_eq!(Pose::unit(at).down.from.z, 0.0);
        let hair = f32::from_bits(1);
        assert_eq!(
            store(ground_share(0.0, hair)).to_bits(),
            (-0.0f32).to_bits()
        );
        assert_eq!(under(&over(), at, Some(hair)), Floor::Wmo(Some(7)));
        let up = links(&over(), Pose::unit(at), Some(hair)).placed;
        assert_eq!(up, Some(Link { def: 0, group: 0 }));
        // A NaN ground: no way up, and nothing under.
        let at = Vec3::new(1.0, 2.0, 1.0);
        assert_eq!(under(&over(), at, Some(f32::NAN)), Floor::Ground);
        assert_eq!(under(&over(), at, None), Floor::Wmo(Some(7)));
        // Nor does it clear a floor under the start.
        let under_it = [Arc::new(wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))]))];
        assert_eq!(under(&under_it, at, Some(f32::NAN)), Floor::Wmo(Some(7)));
        let kept = links(&under_it, Pose::unit(at), Some(f32::NAN)).placed;
        assert_eq!(kept, Some(Link { def: 0, group: 0 }));
    }

    #[test]
    fn a_passed_group_and_a_hidden_def_answer_nothing() {
        for flag in [0x80, 0x1_0000, 0x40_0000] {
            let def = wmo(vec![(OUTDOOR | flag, floor(0.0, SOLID, 0))]);
            assert_eq!(at(vec![def], 1.0, Some(-3.0)), Floor::Ground, "{flag:#x}");
        }
        let mut def = wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))]);
        def.flags |= DEF_UNDRAWN;
        assert_eq!(at(vec![def], 1.0, Some(-3.0)), Floor::Ground);
    }

    #[test]
    fn a_room_answers_only_a_unit_in_its_box() {
        // The group's box ends 5 yards over its floor.
        for (group, moved, answers) in [
            (OUTDOOR, false, true),
            (0, false, false),
            (OUTDOOR, true, false),
        ] {
            let mut def = wmo(vec![(group, floor(0.0, SOLID, 0))]);
            def.flags |= if moved { DEF_MOVED } else { 0 };
            let floor = at(vec![def], 8.0, Some(-3.0));
            assert_eq!(floor == Floor::Wmo(Some(7)), answers, "{group} {moved}");
        }
    }

    #[test]
    fn a_ship_answers_before_the_building_under_or_over_its_deck() {
        for building in [-1.0, 0.5] {
            let mut ship = wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))]);
            ship.flags |= DEF_MOVED;
            let placed = wmo(vec![(OUTDOOR, floor(building, SOLID, 1))]);
            assert_eq!(at(vec![placed, ship], 1.0, None), Floor::Wmo(Some(7)));
        }
    }

    #[test]
    fn a_face_answers_by_its_flags() {
        let on = |flags| {
            at(
                vec![wmo(vec![(OUTDOOR, floor(0.0, flags, 0))])],
                1.0,
                Some(-3.0),
            )
        };
        assert_eq!(on(SOLID), Floor::Wmo(Some(7)));
        assert_eq!(on(0x04), Floor::Wmo(Some(7)), "detail");
        assert_eq!(on(FACE_COLLIDES), Floor::Wmo(None), "collision alone");
        assert_eq!(on(SOLID | 0x02), Floor::Ground);
        assert_eq!(on(0), Floor::Ground);
    }

    #[test]
    fn a_collision_face_flagged_detail_gives_no_material() {
        let both = FACE_COLLIDES | FACE_DETAIL;
        let over = |z: f32, flags| {
            wmo(vec![
                (OUTDOOR, floor(z, flags, 0)),
                (OUTDOOR, floor(z - 0.1, SOLID, 1)),
            ])
        };
        // It is the nearest face, and the floor under it has the material.
        assert_eq!(
            at(vec![over(0.0, both)], 1.0, Some(-0.05)),
            Floor::Wmo(Some(9))
        );
        let alone = wmo(vec![(OUTDOOR, floor(0.0, both, 0))]);
        assert_eq!(at(vec![alone], 1.0, Some(-3.0)), Floor::Wmo(None));
        // Without the collision flag, or with the drawn one, which is read first, it answers.
        for flags in [FACE_DETAIL, SOLID | both] {
            assert_eq!(
                at(vec![over(0.0, flags)], 1.0, None),
                Floor::Wmo(Some(7)),
                "{flags:#x}"
            );
        }
    }

    #[test]
    fn a_floor_reaches_a_little_past_its_edge() {
        // Wider boxes than the 20 yard floor, so only the faces' edges decide, and a leaf too big
        // for a digest, whose outcodes would drop a face past its edge by more than 0.01.
        let wide = || {
            let mut def = wmo(vec![(OUTDOOR, undigested(floor(0.0, SOLID, 0)))]);
            let mut model = Model::clone(def.model.as_deref().unwrap());
            for b in model.group_bounds.iter_mut().chain([&mut model.bounds]) {
                (b.min.x, b.min.y, b.max.x, b.max.y) = (-12.0, -12.0, 12.0, 12.0);
            }
            def.prepare(Arc::new(model));
            Arc::new(def)
        };
        for (past, answers) in [(0.01, Floor::Wmo(Some(7))), (0.2, Floor::Ground)] {
            let far = 10.0 + past;
            for (x, y) in [(far, 2.0), (-far, 2.0), (2.0, far), (2.0, -far)] {
                let floor = under(&[wide()], Vec3::new(x, y, 1.0), Some(-3.0));
                assert_eq!(floor, answers, "{x} {y}");
            }
        }
    }

    /// A face is met out to 1.05 of the ray (`0xa40314`), past its end, in a box the ray reaches.
    #[test]
    fn a_floor_is_met_out_to_a_twentieth_past_the_rays_end() {
        let deep = |z: f32, leaf: fn(Group) -> Group| {
            let mut def = wmo(vec![(OUTDOOR, leaf(floor(z, SOLID, 0)))]);
            let mut model = Model::clone(def.model.as_deref().unwrap());
            for b in model.group_bounds.iter_mut().chain([&mut model.bounds]) {
                (b.min.z, b.max.z) = (-1100.0, 10.0);
            }
            def.prepare(Arc::new(model));
            def
        };
        // The way down runs from 1.1 to -999, 1000.1 yards: -1048.5 lies at 1.0495 of it,
        // -1049.6 at 1.0506. A leaf too big for a digest tests each face by itself.
        assert_eq!(
            at(vec![deep(-1048.5, undigested)], 1.0, None),
            Floor::Wmo(Some(7))
        );
        assert_eq!(
            at(vec![deep(-1049.6, undigested)], 1.0, None),
            Floor::Ground
        );
        // A digest's outcodes drop a face past the ray's end and its 0.01 slack (`0x7c6b2c`).
        assert_eq!(at(vec![deep(-1048.5, |g| g)], 1.0, None), Floor::Ground);
        assert_eq!(
            at(vec![deep(-999.0 - 0.009, |g| g)], 1.0, None),
            Floor::Wmo(Some(7))
        );
    }

    /// `group` with 300 more faces in its leaf, which keep no record (flags 0), so that the leaf
    /// is too big for a digest (`0x79aed4`, more than 300 faces) and its faces are tested one by one
    /// (`0x7c9aec`).
    fn undigested(mut group: Group) -> Group {
        for _ in 0..300 {
            group.indices.extend([0, 1, 2]);
            group.face_flags.push(0);
            group.face_materials.push(0);
            group.refs.push(group.refs.len() as u16);
        }
        group.nodes[0].count = group.refs.len() as u16;
        group
    }

    /// Just past a floor's edge, its edge slack (`0xa32f78`) meets the ray where the leaf is
    /// tested face by face; a digest's outcodes drop the floor, whose corners all lie past the
    /// ray's box and its 0.01 slack (`0x9f1968`, `0x7c6b2c`).
    #[test]
    fn a_digest_drops_a_face_its_edge_slack_would_meet() {
        // The floor reaches x 10; its faces' slack, 0.002 of their 20 yards, to 10.04.
        let past = |leaf: fn(Group) -> Group, x: f32| {
            let mut def = wmo(vec![(OUTDOOR, leaf(floor(0.0, SOLID, 0)))]);
            // Boxes that hold the ray, so that only the faces' tests decide.
            let mut model = Model::clone(def.model.as_deref().unwrap());
            for b in model.group_bounds.iter_mut().chain([&mut model.bounds]) {
                (b.min.x, b.max.x) = (-11.0, 11.0);
            }
            def.prepare(Arc::new(model));
            under(&[Arc::new(def)], Vec3::new(x, 2.0, 1.0), Some(-3.0))
        };
        assert_eq!(past(undigested, 10.02), Floor::Wmo(Some(7)));
        assert_eq!(past(|g| g, 10.02), Floor::Ground);
        // Within the box's slack the digest passes it.
        assert_eq!(past(|g| g, 10.005), Floor::Wmo(Some(7)));
    }

    /// A face is tested once in a group's walk (`0x7c6644`), and the walk tests at most `0x2000`
    /// faces (`0xd2dbf8`); a face whose file sets `0x80` or `0x02` is not tested (`0x7c78ca`).
    #[test]
    fn a_groups_walk_tests_each_face_once_and_at_most_0x2000() {
        // A file's 0x80 passes the face as its 0x02 does.
        for flags in [0x02, 0x80] {
            let defs = vec![Arc::new(wmo(vec![(OUTDOOR, floor(0.0, SOLID | flags, 0))]))];
            assert_eq!(
                under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(-3.0)),
                Floor::Ground
            );
        }
        // The def's half turn about z (`0x7bf460`) puts the unit over face 0 of the floor in the
        // group's space (-1, -2), not face 1.
        let only = |face: u16| {
            let mut g = floor(0.0, SOLID, 0);
            (g.refs, g.nodes[0].count) = (vec![face], 1);
            let defs = vec![Arc::new(wmo(vec![(OUTDOOR, g)]))];
            under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(-3.0))
        };
        assert_eq!((only(0), only(1)), (Floor::Wmo(Some(7)), Floor::Ground));
        // 0x2000 faces with no record fill the walk's list before the floor's two, in a leaf
        // too big for a digest.
        let full = |extra: usize| {
            let mut g = floor(0.0, SOLID, 0);
            let floor_faces = g.refs.clone();
            g.refs.clear();
            for _ in 0..extra {
                g.indices.extend([0, 1, 2]);
                g.face_flags.push(0);
                g.face_materials.push(0);
                g.refs.push((g.face_flags.len() - 1) as u16);
            }
            // The face under the unit (0) first.
            g.refs.extend(&floor_faces);
            g.nodes[0].count = g.refs.len() as u16;
            let defs = vec![Arc::new(wmo(vec![(OUTDOOR, g)]))];
            under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(-3.0))
        };
        assert_eq!(full(0x2000 - 2), Floor::Wmo(Some(7)));
        assert_eq!(
            full(0x2000 - 1),
            Floor::Wmo(Some(7)),
            "the face under it is the last"
        );
        assert_eq!(full(0x2000), Floor::Ground);
        // Met once: a leaf listing a face again does not test it again. Two leaves list face 0,
        // the floor's face under the unit; the second copy is skipped, so face 2, a copy of it of
        // material 1 listed between them, keeps the tie.
        let mut g = floor(0.0, SOLID, 0);
        g.vertices.extend([
            Vec3::new(-10.0, -10.0, 0.0),
            Vec3::new(10.0, -10.0, 0.0),
            Vec3::new(10.0, 10.0, 0.0),
        ]);
        g.indices.extend([4, 5, 6]);
        g.face_flags.push(SOLID);
        g.face_materials.push(1);
        // Root splits on z at 0.5: both children are reached by the way down (pos first).
        g.nodes = vec![
            BspNode {
                flags: 2,
                neg: 2,
                pos: 1,
                count: 0,
                start: 0,
                dist: 0.5,
            },
            BspNode {
                flags: LEAF,
                neg: NO_CHILD,
                pos: NO_CHILD,
                count: 2,
                start: 0,
                dist: 0.0,
            },
            BspNode {
                flags: LEAF,
                neg: NO_CHILD,
                pos: NO_CHILD,
                count: 1,
                start: 2,
                dist: 0.0,
            },
        ];
        // Leaf 1: face 0, then face 2; leaf 2: face 0 again.
        g.refs = vec![0, 2, 0];
        let small = g.clone();
        let defs = vec![Arc::new(wmo(vec![(OUTDOOR, g)]))];
        assert_eq!(
            under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(-3.0)),
            Floor::Wmo(Some(9))
        );
        // The same where both leaves are too big for a digest: tested face by face (`0x7c9aec`),
        // the mark holds as well (`0x7c6616`).
        let mut g = small;
        let pad = |g: &mut Group| -> Vec<u16> {
            (0..300)
                .map(|_| {
                    g.indices.extend([0, 1, 2]);
                    g.face_flags.push(0);
                    g.face_materials.push(0);
                    (g.face_flags.len() - 1) as u16
                })
                .collect()
        };
        let (pad1, pad2) = (pad(&mut g), pad(&mut g));
        g.refs = [vec![0, 2], pad1, vec![0], pad2].concat();
        (g.nodes[1].start, g.nodes[1].count) = (0, 302);
        (g.nodes[2].start, g.nodes[2].count) = (302, 301);
        let defs = vec![Arc::new(wmo(vec![(OUTDOOR, g)]))];
        assert_eq!(
            under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(-3.0)),
            Floor::Wmo(Some(9))
        );
    }

    /// A group's walk clears its met marks when it ends (`0x7c7610`, from `0x7cb2d5`): the next
    /// group's walk, and the next cast, test their faces again.
    #[test]
    fn a_groups_walk_clears_its_marks_when_it_ends() {
        // Group 0's floor, 2 yards down, is walked first and marks faces 0 and 1; group 1's,
        // nearer, has faces of the same numbers.
        let defs = vec![Arc::new(wmo(vec![
            (OUTDOOR, floor(-2.0, SOLID, 1)),
            (OUTDOOR, floor(0.0, SOLID, 0)),
        ]))];
        for _ in 0..2 {
            assert_eq!(
                under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(-3.0)),
                Floor::Wmo(Some(7))
            );
        }
        // One group alone, cast twice.
        let defs = vec![Arc::new(wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))]))];
        for _ in 0..2 {
            assert_eq!(
                under(&defs, Vec3::new(1.0, 2.0, 1.0), Some(-3.0)),
                Floor::Wmo(Some(7))
            );
        }
    }

    /// An outdoor group's box is tested against the ray as an indoor one's is (`0x7ae880`): its
    /// floor under the unit is not met where the ray misses the group's box.
    #[test]
    fn an_outdoor_floor_answers_only_where_the_ray_meets_its_groups_box() {
        let shifted = |lo: f32, hi: f32| {
            let mut def = wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))]);
            let mut model = Model::clone(def.model.as_deref().unwrap());
            (model.group_bounds[0].min.x, model.group_bounds[0].max.x) = (lo, hi);
            def.prepare(Arc::new(model));
            def
        };
        assert_eq!(
            at(vec![shifted(-10.0, 10.0)], 1.0, None),
            Floor::Wmo(Some(7))
        );
        assert_eq!(at(vec![shifted(20.0, 30.0)], 1.0, None), Floor::Ground);
    }

    /// The edge slack is lopsided at the corners (`0x983490`): the coordinate along the first
    /// edge stops at `1 + slack` (`0x9835ab`), the one along the second only through the sum. A
    /// ray just past the first edge's far corner misses a face that one just past the second's
    /// far corner meets, though both lie within the sum's slack.
    #[test]
    fn a_faces_slack_past_its_second_corner_is_narrower_than_past_its_third() {
        // A two-yard face in the group's space, set so that the unit (-1, -2 there, under the
        // def's half turn) lies at `u` along its first edge and `v` along its second.
        let face = |u: f32, v: f32| {
            let a = Vec3::new(-1.0 - 2.0 * u, -2.0 - 2.0 * v, 0.0);
            let mut g = floor(0.0, SOLID, 0);
            g.vertices = vec![
                a,
                Vec3::new(a.x + 2.0, a.y, 0.0),
                Vec3::new(a.x, a.y + 2.0, 0.0),
            ];
            g.indices = vec![0, 1, 2];
            (g.face_flags, g.face_materials) = (vec![SOLID], vec![0]);
            (g.refs, g.nodes[0].count) = (vec![0], 1);
            at(vec![wmo(vec![(OUTDOOR, g)])], 1.0, Some(-3.0))
        };
        // Past the second corner, 0.003 along the first edge and 0.0015 back along the second:
        // the sum 1.0015 is within 1.002, but 1.003 is past the first coordinate's 1.002.
        assert_eq!(face(1.003, -0.0015), Floor::Ground);
        // The same past the third corner meets it: the second coordinate has no upper bound.
        assert_eq!(face(-0.0015, 1.003), Floor::Wmo(Some(7)));
        // Inside the face and just over its first edge's end, both meet it.
        assert_eq!(face(0.5, 0.25), Floor::Wmo(Some(7)));
        assert_eq!(face(1.0015, -0.001), Floor::Wmo(Some(7)));
    }

    /// A room whose floor of `flags` faces is at 0, with a second room behind the portal.
    fn room_with(group: u32, flags: u8, plane: [f32; 4], corners: Vec<[f32; 3]>) -> PlacedWmo {
        let mut room = floor(0.0, flags, 0);
        room.portal_refs = (1, 1);
        let mut def = wmo(vec![(group, room), (OUTDOOR | 0x80, floor(0.0, SOLID, 1))]);
        let mut model = Model::clone(def.model.as_deref().unwrap());
        model.portals = Portals {
            all: vec![Portal { plane, corners }],
            // The first is another group's.
            refs: vec![
                PortalRef {
                    portal: 9,
                    group: 0,
                    side: 1,
                },
                PortalRef {
                    portal: 0,
                    group: 1,
                    side: 1,
                },
            ],
        };
        def.model = Some(Arc::new(model));
        def
    }

    /// That room with a level opening at `z`, 5 yards each way.
    fn opening(group: u32, flags: u8, z: f32) -> PlacedWmo {
        let corners = [(-5.0, -5.0), (5.0, -5.0), (5.0, 5.0), (-5.0, 5.0)];
        let corners = corners.map(|(x, y)| [x, y, z]).to_vec();
        room_with(group, flags, [0.0, 0.0, 1.0, -z], corners)
    }

    #[test]
    fn an_opening_over_the_ground_answers_with_the_floor_beyond_it() {
        // The ground lies between the opening and the floor.
        let (z, ground) = (3.0, Some(1.0));
        assert_eq!(
            at(vec![opening(0, SOLID, 2.0)], z, ground),
            Floor::Wmo(Some(7))
        );
        assert_eq!(
            at(vec![opening(0, 0, 2.0)], z, ground),
            Floor::Wmo(None),
            "no floor"
        );
        assert_eq!(
            at(vec![opening(0, SOLID, 0.5)], z, ground),
            Floor::Ground,
            "under it"
        );
        assert_eq!(
            at(vec![opening(0, SOLID, 4.0)], z, ground),
            Floor::Ground,
            "over the unit"
        );
        assert_eq!(
            at(vec![opening(OUTDOOR, SOLID, 2.0)], z, ground),
            Floor::Ground,
            "outdoors"
        );
        // Beside the opening, and with the room behind it not read.
        let beside = under(
            &[Arc::new(opening(0, SOLID, 2.0))],
            Vec3::new(7.0, 2.0, z),
            ground,
        );
        assert_eq!(beside, Floor::Ground);
        let mut unread = opening(0, SOLID, 2.0);
        let mut model = Model::clone(unread.model.as_deref().unwrap());
        model.groups[1] = None;
        unread.model = Some(Arc::new(model));
        assert_eq!(at(vec![unread], z, ground), Floor::Ground);
    }

    #[test]
    fn an_opening_just_past_a_floor_takes_its_place() {
        // A tenth of a yard is the window; the ground lies between the floor and the opening.
        for (z, answers) in [(-0.05, Floor::Ground), (-0.2, Floor::Wmo(Some(7)))] {
            assert_eq!(
                at(vec![opening(0, SOLID, z)], 1.0, Some(-0.02)),
                answers,
                "{z}"
            );
        }
    }

    #[test]
    fn a_unit_in_a_doorway_stands_on_the_rooms_floor() {
        // The ground covers the room's floor at the door, whose plane is `off` yards from the unit
        // in the def's space, half a turn from the map's (`0x7bf460`).
        let def = wmo(vec![(0, floor(0.0, SOLID, 0))]);
        let unit = matrix::transform(Vec3::new(1.0, 2.0, 1.0), &def.inverse);
        assert!((unit.x + 1.0).abs() < 1e-5 && (unit.y + 2.0).abs() < 1e-5);
        let door = |off: f32| {
            let x = unit.x + off;
            let corners = [(-5.0, 0.0), (5.0, 0.0), (5.0, 4.0), (-5.0, 4.0)];
            room_with(
                0,
                SOLID,
                [1.0, 0.0, 0.0, -x],
                corners.map(|(y, z)| [x, y, z]).to_vec(),
            )
        };
        for (off, answers) in [
            (0.05, Floor::Wmo(Some(7))),
            (-0.05, Floor::Wmo(Some(7))),
            (0.2, Floor::Ground),
            (-0.2, Floor::Ground),
        ] {
            assert_eq!(at(vec![door(off)], 1.0, Some(0.2)), answers, "{off}");
        }
        // A level opening this close over the ray's start, 0.1 yards over the unit, too.
        for (z, answers) in [(1.15, Floor::Wmo(Some(7))), (1.3, Floor::Ground)] {
            assert_eq!(
                at(vec![opening(0, SOLID, z)], 1.0, Some(0.2)),
                answers,
                "{z}"
            );
        }
    }

    /// `0x9830d0` on the door's outline itself: a unit whose ray starts at the height of the
    /// lintel is in the doorway, one at the height of the sill is not.
    #[test]
    fn a_doorway_holds_its_lintel_and_not_its_sill() {
        let def = wmo(vec![(0, floor(0.0, SOLID, 0))]);
        let start = matrix::transform(Vec3::new(1.0, 2.0, 1.0 + LIFT), &def.inverse);
        let door = |low: f32, high: f32| {
            let corners = [(-5.0, low), (5.0, low), (5.0, high), (-5.0, high)];
            room_with(
                0,
                SOLID,
                [1.0, 0.0, 0.0, -start.x],
                corners.map(|(y, z)| [start.x, y, z]).to_vec(),
            )
        };
        let (z, ground) = (start.z, Some(0.2));
        assert_eq!(
            at(vec![door(z - 4.0, z)], 1.0, ground),
            Floor::Wmo(Some(7)),
            "the lintel"
        );
        assert_eq!(
            at(vec![door(z, z + 4.0)], 1.0, ground),
            Floor::Ground,
            "the sill"
        );
    }

    #[test]
    fn a_detail_face_under_a_unit_keeps_the_ray_from_turning_up() {
        let two = wmo(vec![
            (OUTDOOR, floor(0.0, 0x04, 0)),
            (OUTDOOR, floor(4.0, SOLID, 1)),
        ]);
        assert_eq!(at(vec![two], 1.0, None), Floor::Wmo(Some(7)));
    }

    #[test]
    fn a_unit_with_nothing_under_it_answers_with_what_is_over_it() {
        // Its box reaches 5 yards over its floor, so an outdoor group.
        let def = || vec![wmo(vec![(OUTDOOR, floor(4.0, SOLID, 0))])];
        assert_eq!(at(def(), 1.0, None), Floor::Wmo(Some(7)));
        assert_eq!(at(def(), 1.0, Some(-3.0)), Floor::Ground);
        // Further than the ray reaches either way.
        assert_eq!(at(def(), 1060.0, None), Floor::Ground);
        assert_eq!(at(def(), -1060.0, None), Floor::Ground);
    }

    /// The links of a unit linked at `z` over ground at `ground`.
    fn links_at(defs: Vec<PlacedWmo>, z: f32, ground: Option<f32>, both: bool) -> Links {
        let defs: Vec<_> = defs.into_iter().map(Arc::new).collect();
        let pose = Pose {
            both,
            ..Pose::unit(Vec3::new(1.0, 2.0, z))
        };
        links(&defs, pose, ground)
    }

    fn link(def: u32, group: usize) -> Option<Link> {
        Some(Link { def, group })
    }

    fn named(mut def: PlacedWmo, unique_id: u32) -> PlacedWmo {
        def.unique_id = unique_id;
        def
    }

    #[test]
    fn a_link_names_the_def_and_group_of_the_floor_under_it() {
        let two = || {
            named(
                wmo(vec![
                    (OUTDOOR, floor(-2.0, SOLID, 0)),
                    (OUTDOOR, floor(0.0, SOLID, 1)),
                ]),
                5,
            )
        };
        let placed = Links {
            moved: None,
            placed: link(5, 1),
        };
        assert_eq!(links_at(vec![two()], 1.0, None, true), placed);
        assert_eq!(links_at(vec![two()], 1.0, Some(-0.5), true), placed);
        assert_eq!(
            links_at(vec![two()], 1.0, Some(0.5), true),
            Links::default(),
            "the ground is nearer"
        );
        let mut ship = two();
        ship.flags |= DEF_MOVED;
        let both = Links {
            moved: link(5, 1),
            placed: link(7, 0),
        };
        let house = named(wmo(vec![(OUTDOOR, floor(-1.0, SOLID, 0))]), 7);
        assert_eq!(
            links_at(vec![house.clone(), ship.clone()], 1.0, None, true),
            both
        );
        // Each kind's link races the ground on its own (`0x7c2a03`, `0x7c2a11`).
        let raced = Links {
            placed: None,
            ..both
        };
        assert_eq!(links_at(vec![house, ship], 1.0, Some(-0.5), true), raced);
        // A detail face links where nothing else is met.
        let detail = named(wmo(vec![(OUTDOOR, floor(0.0, FACE_DETAIL, 0))]), 3);
        assert_eq!(links_at(vec![detail], 1.0, None, true).placed, link(3, 0));
    }

    /// `0x7c6600` keeps a face as near as the best (`t <= best`), over every group and def of the
    /// walk.
    #[test]
    fn a_later_face_wins_a_tie_across_groups_and_defs() {
        let pair = wmo(vec![
            (OUTDOOR, floor(0.0, SOLID, 0)),
            (OUTDOOR, floor(0.0, SOLID, 1)),
        ]);
        assert_eq!(
            links_at(vec![named(pair, 1)], 1.0, None, true).placed,
            link(1, 1)
        );
        let one = |id| named(wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))]), id);
        assert_eq!(
            links_at(vec![one(1), one(2)], 1.0, None, true).placed,
            link(2, 0)
        );
        assert_eq!(
            links_at(vec![one(2), one(1)], 1.0, None, true).placed,
            link(1, 0)
        );
    }

    /// A room that no floor of its own stops the ray in, whose level opening at 0 lies over a
    /// yard's floor a thousandth of a yard over it; the yard's group first or second.
    fn yard_and_room(yard_first: bool) -> (PlacedWmo, usize, usize) {
        let (room, yard) = if yard_first { (1, 0) } else { (0, 1) };
        let mut groups = vec![(0, floor(0.0, 0, 0)), (OUTDOOR, floor(0.001, SOLID, 1))];
        groups[0].1.portal_refs = (0, 1);
        if yard_first {
            groups.reverse();
        }
        let mut def = wmo(groups);
        let mut model = Model::clone(def.model.as_deref().unwrap());
        let corners = [(-5.0, -5.0), (5.0, -5.0), (5.0, 5.0), (-5.0, 5.0)];
        model.portals = Portals {
            all: vec![Portal {
                plane: [0.0, 0.0, 1.0, 0.0],
                corners: corners.map(|(x, y)| [x, y, 0.0]).to_vec(),
            }],
            refs: vec![PortalRef {
                portal: 0,
                group: yard as u16,
                side: 1,
            }],
        };
        def.model = Some(Arc::new(model));
        (def, room, yard)
    }

    /// `0x7af520` runs right after each room's faces (`0x7c1eb3`), against the nearest record so
    /// far: a later group's nearer floor still takes the opening's place, and a later opening
    /// takes the place of a floor no more than [`PORTAL_TIE`] nearer.
    #[test]
    fn a_rooms_opening_is_raced_where_the_walk_reaches_it() {
        let (def, _, yard) = yard_and_room(false);
        assert_eq!(links_at(vec![def], 1.0, None, true).placed, link(0, yard));
        let (def, room, _) = yard_and_room(true);
        assert_eq!(links_at(vec![def], 1.0, None, true).placed, link(0, room));
    }

    /// The opening's record names the group on the side of its plane the ray starts on
    /// (`0x7af6c9`-`0x7af6fe`): the room itself where the start's side agrees with the
    /// reference's sign, else the group behind it.
    #[test]
    fn an_opening_links_the_group_on_the_starts_side() {
        for (side, z, group) in [(1, 0.5, 0), (-1, 0.5, 1), (1, 1.15, 1), (-1, 1.15, 0)] {
            let mut def = opening(0, 0, z);
            let mut model = Model::clone(def.model.as_deref().unwrap());
            model.portals.refs[1].side = side;
            def.model = Some(Arc::new(model));
            let links = links_at(vec![def], 1.0, None, true);
            assert_eq!(links.placed, link(0, group), "{side} {z}");
        }
    }

    /// Of a room's portals crossed as near, the later one's record stands (`0x7af66d`): two
    /// references to one opening, of opposite signs, name the room or the group behind it by
    /// their order.
    #[test]
    fn a_later_opening_wins_a_tie() {
        for (sides, group) in [([1, -1], 1), ([-1, 1], 0)] {
            let mut def = opening(0, 0, 0.5);
            let mut model = Model::clone(def.model.as_deref().unwrap());
            let mut room = Group::clone(model.groups[0].as_deref().unwrap());
            room.portal_refs = (1, 2);
            model.groups[0] = Some(Arc::new(room));
            let r = model.portals.refs[1];
            model.portals.refs.truncate(1);
            model
                .portals
                .refs
                .extend(sides.map(|side| PortalRef { side, ..r }));
            def.model = Some(Arc::new(model));
            let links = links_at(vec![def], 1.0, None, true);
            assert_eq!(links.placed, link(0, group), "{sides:?}");
        }
    }

    #[test]
    fn a_game_object_keeps_a_placed_defs_link_only_without_a_moved_ones() {
        let mut ship = named(wmo(vec![(OUTDOOR, floor(0.0, SOLID, 0))]), 1);
        ship.flags |= DEF_MOVED;
        let house = || named(wmo(vec![(OUTDOOR, floor(-1.0, SOLID, 0))]), 2);
        let first = Links {
            moved: link(1, 0),
            placed: None,
        };
        assert_eq!(links_at(vec![house(), ship], 1.0, None, false), first);
        let alone = Links {
            moved: None,
            placed: link(2, 0),
        };
        assert_eq!(links_at(vec![house()], 1.0, None, false), alone);
    }

    /// A game object's ray starts over its anchor and its box point is its own (`0x7c2e70`): a
    /// room's box has to hold that point, wherever the ray starts.
    #[test]
    fn a_game_objects_room_holds_its_box_point_not_its_start() {
        let room = || vec![Arc::new(named(wmo(vec![(0, floor(0.0, SOLID, 0))]), 4))];
        let at = |z: f32| Vec3::new(1.0, 2.0, z);
        let pose = |point: f32| Pose {
            down: Leg {
                from: at(8.0),
                to: at(1.0 - REACH),
                point: at(point),
            },
            up: Leg {
                from: at(1.0),
                to: at(1.0 + REACH),
                point: at(point),
            },
            both: false,
        };
        // The box ends 5 yards over the floor.
        assert_eq!(links(&room(), pose(1.15), None).placed, link(4, 0));
        assert_eq!(links(&room(), pose(8.0), None), Links::default());
    }

    #[test]
    fn a_unit_with_nothing_under_it_links_into_what_is_over_it() {
        let def = || named(wmo(vec![(OUTDOOR, floor(4.0, SOLID, 0))]), 6);
        assert_eq!(links_at(vec![def()], 1.0, None, true).placed, link(6, 0));
        // Ground under it keeps the ray from turning up (`0x7c2997`).
        assert_eq!(
            links_at(vec![def()], 1.0, Some(-3.0), true),
            Links::default()
        );
    }
}
