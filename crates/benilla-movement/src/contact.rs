//! How far the whole body moves along a direction before it touches a facet: each body face that
//! leads the move sweeps its prism through the facets, and the nearest contact wins, with every
//! face that touches within 1/720 yd of it kept as a contact plane.

use crate::block::MoveBlock;
use crate::body::{body, Body, FACES};
use crate::facet::prism_planes;
use crate::flags::SWIMMING;
use crate::lists::{FacetLists, List};
use crate::math::{Facet, Plane, Vec3};
use crate::sweep::{sweep_face, ON_PLANE};
use crate::x87::store;

/// `2^-20`: a distance this short is no move at all (`0x9f1224`).
const NO_MOVE: f32 = f32::from_bits(0x3580_0000);
/// `1/36` yd, the shortest move the prisms are built for (`0xa3f854`).
const SHORTEST_REACH: f32 = f32::from_bits(0x3ce3_8e39);
/// The share of its height a swimming body sweeps the liquid with (`0x9e9ee4`).
const SWIM_HEIGHT_SCALE: f32 = 0.75;

/// The body planes that touch at the contact distance, the nearest first. At most the nine faces
/// of the body, each at most once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Contacts {
    pub planes: [Plane; 9],
    pub count: usize,
}

impl Contacts {
    /// The planes in order.
    pub fn planes(&self) -> &[Plane] {
        &self.planes[..self.count]
    }

    /// Records one face's contact at `d` against the nearest so far, `best` (`0x75cebb`,
    /// `0x75fe98`): one nearer than `best − 1/720` starts the list, one short of `best + 1/720`
    /// joins it, and one nearer than `best` becomes `best`, its plane moved to the front. A NaN
    /// contact joins nothing.
    fn record(&mut self, best: &mut f32, d: f32, plane: Plane) {
        let (h, d64, on) = (f64::from(*best), f64::from(d), f64::from(ON_PLANE));
        if d64 < h - on {
            self.planes[0] = plane;
            self.count = 1;
        } else if on + h > d64 {
            self.planes[self.count] = plane;
            self.count += 1;
        }
        if d64 < h {
            *best = d;
            if self.count > 1 {
                self.planes.swap(self.count - 1, 0);
            }
        }
    }
}

/// Whether a body face leads the move: `n·move > 0`, a NaN included (`0x75ce5a`, `0x75fe33`).
fn leads(n: Vec3, mv: Vec3, sum: impl Fn(f64, f64, f64) -> f64) -> bool {
    let d = sum(
        f64::from(n.x) * f64::from(mv.x),
        f64::from(n.y) * f64::from(mv.y),
        f64::from(n.z) * f64::from(mv.z),
    );
    d > 0.0 || d.is_nan()
}

/// Sweeps the four bevel faces (`0x75cd70`). Each bevel leading `mv` builds its triangle's prism
/// along `mv` and sweeps it through `facets` from `distance`; contacts land in `contacts`
/// against `best`, the facet met in `facet`.
#[allow(clippy::too_many_arguments)]
pub fn sweep_bevels(
    facets: &[Facet],
    direction: Vec3,
    distance: f32,
    mv: Vec3,
    b: &Body,
    facet: &mut usize,
    contacts: &mut Contacts,
    best: &mut f32,
) {
    let up = Plane::new(Vec3::new(0.0, 0.0, 1.0), 0.0);
    let mut bounds = [up; 4];
    for i in 0..4 {
        let plane = b.planes[5 + i];
        // `0x75ce3f`: `(n.z·m.z + n.x·m.x) + n.y·m.y`.
        if !leads(plane.n, mv, |x, y, z| (z + x) + y) {
            continue;
        }
        let tri = [FACES[20 + 3 * i], FACES[21 + 3 * i], FACES[22 + 3 * i]];
        if !prism_planes(&b.points, tri, plane.n, mv, &mut bounds) {
            continue;
        }
        let mut d = distance;
        if sweep_face(
            facets,
            direction,
            &bounds[..3],
            &b.planes,
            5 + i,
            &mut d,
            facet,
        ) {
            contacts.record(best, d, plane);
        }
    }
}

/// The result of [`sweep_body`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Contact {
    /// How far the body moves before it touches: `0` under 1/720 yd, the full distance when it
    /// meets nothing.
    pub distance: f32,
    /// The facet met, the list's length when none.
    pub facet: usize,
    /// The body planes that touch.
    pub contacts: Contacts,
}

/// How far the body of `b` moves along `direction` (a unit vector) before it touches a facet of
/// `list`, up to `distance` (`0x75f9d0`). From `from`, or from the block's own position, when the
/// lists are first brought up to date for the move by `gather` (`0x75f0a0`); `None` when that
/// fails. A swimming body sweeps the liquid at three quarters of its height.
///
/// Every move is built at least 1/36 yd long, a NaN one too, and a distance under `2^-20` is no
/// move: zero, touching nothing.
#[allow(clippy::too_many_arguments)]
pub fn sweep_body(
    b: &MoveBlock,
    lists: &mut FacetLists,
    list: List,
    direction: Vec3,
    distance: f32,
    from: Option<Vec3>,
    gather: impl FnOnce(&mut FacetLists, Vec3) -> bool,
) -> Option<Contact> {
    let mut contact = Contact::default();
    // `0x75f9fc`: only an ordered distance under the floor is no move.
    if f64::from(distance).abs() < f64::from(NO_MOVE) {
        contact.facet = lists.get(list).len();
        return Some(contact);
    }
    let mut height = f64::from(b.collision_height);
    if b.flags & SWIMMING != 0 && list == List::Liquid {
        height *= f64::from(SWIM_HEIGHT_SCALE);
    }
    let start = from.unwrap_or(b.position);
    // `0x75fc5d`: a distance at or under 1/36, or NaN, is built at 1/36.
    let reach = if f64::from(SHORTEST_REACH) < f64::from(distance) {
        f64::from(distance)
    } else {
        f64::from(SHORTEST_REACH)
    };
    let mv = Vec3::new(
        store(reach * f64::from(direction.x)),
        store(f64::from(direction.y) * reach),
        store(reach * f64::from(direction.z)),
    );
    let shape = body(start, store(height), b.collision_radius);
    if from.is_none() && !gather(lists, mv) {
        return None;
    }
    let facets = lists.get(list);
    contact.facet = facets.len();
    let mut best = distance;
    sweep_bevels(
        facets,
        direction,
        distance,
        mv,
        &shape,
        &mut contact.facet,
        &mut contact.contacts,
        &mut best,
    );
    let up = Plane::new(Vec3::new(0.0, 0.0, 1.0), 0.0);
    let mut bounds = [up; 5];
    for i in 0..5 {
        let plane = shape.planes[i];
        // `0x75fe17`: `(n.y·m.y + m.z·n.z) + m.x·n.x`.
        if !leads(plane.n, mv, |x, y, z| (y + z) + x) {
            continue;
        }
        let quad = [
            FACES[4 * i],
            FACES[4 * i + 1],
            FACES[4 * i + 2],
            FACES[4 * i + 3],
        ];
        if !prism_planes(&shape.points, quad, plane.n, mv, &mut bounds) {
            continue;
        }
        let mut d = distance;
        if sweep_face(
            facets,
            direction,
            &bounds[..4],
            &shape.planes,
            i,
            &mut d,
            &mut contact.facet,
        ) {
            contact.contacts.record(&mut best, d, plane);
        }
    }
    // `0x75ff5d`: a contact under 1/720 is none; a NaN is kept.
    contact.distance = if f64::from(best) < f64::from(ON_PLANE) {
        0.0
    } else {
        best
    };
    Some(contact)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square wall at `x = at` facing `−x`, two triangles from `y, z = −10` to `10`.
    fn wall(at: f32) -> Vec<Facet> {
        let n = Plane::new(Vec3::new(-1.0, 0.0, 0.0), at);
        let p = |y: f32, z: f32| Vec3::new(at, y, z);
        vec![
            Facet {
                plane: n,
                v: [p(-10.0, -10.0), p(10.0, -10.0), p(10.0, 10.0)],
            },
            Facet {
                plane: n,
                v: [p(-10.0, -10.0), p(10.0, 10.0), p(-10.0, 10.0)],
            },
        ]
    }

    /// A level floor at `z = at`, two triangles from `x, y = −10` to `10`.
    fn floor(at: f32) -> Vec<Facet> {
        let n = Plane::new(Vec3::new(0.0, 0.0, 1.0), -at);
        let p = |x: f32, y: f32| Vec3::new(x, y, at);
        vec![
            Facet {
                plane: n,
                v: [p(-10.0, -10.0), p(10.0, -10.0), p(10.0, 10.0)],
            },
            Facet {
                plane: n,
                v: [p(-10.0, -10.0), p(10.0, 10.0), p(-10.0, 10.0)],
            },
        ]
    }

    fn mover() -> MoveBlock {
        MoveBlock {
            collision_radius: 0.5,
            collision_height: 2.0,
            ..MoveBlock::default()
        }
    }

    fn sweep(facets: Vec<Facet>, direction: Vec3, distance: f32) -> Contact {
        let mut lists = FacetLists {
            movement: facets,
            ..FacetLists::default()
        };
        sweep_body(
            &mover(),
            &mut lists,
            List::Movement,
            direction,
            distance,
            Some(Vec3::default()),
            |_, _| unreachable!("a sweep from a given point gathers nothing"),
        )
        .unwrap()
    }

    #[test]
    fn the_leading_side_meets_a_wall_at_its_distance_less_the_radius() {
        let c = sweep(wall(2.0), Vec3::new(1.0, 0.0, 0.0), 3.0);
        assert!((c.distance - 1.5).abs() < 1e-5, "{c:?}");
        assert!(c.facet < 2);
        // The `+x` bevel's outer edge is the side's lower edge, so it touches at the same
        // distance; it is swept first and the side ties with it.
        let n: Vec<Vec3> = c.contacts.planes().iter().map(|p| p.n).collect();
        assert_eq!(n.len(), 2);
        assert_eq!(n[1], Vec3::new(1.0, 0.0, 0.0));
        assert!(n[0].x > 0.0 && n[0].z < 0.0);
    }

    #[test]
    fn a_wall_out_of_reach_is_not_met() {
        let c = sweep(wall(5.0), Vec3::new(1.0, 0.0, 0.0), 3.0);
        assert_eq!(c.distance, 3.0);
        assert_eq!(c.facet, 2);
        assert_eq!(c.contacts.count, 0);
    }

    #[test]
    fn the_foot_meets_a_floor_below_and_all_four_bevels_touch() {
        let c = sweep(floor(-1.0), Vec3::new(0.0, 0.0, -1.0), 3.0);
        assert!((c.distance - 1.0).abs() < 1e-5, "{c:?}");
        assert_eq!(c.contacts.count, 4);
        assert!(c.contacts.planes().iter().all(|p| p.n.z < 0.0));
    }

    #[test]
    fn a_contact_under_a_720th_of_a_yard_is_none() {
        let c = sweep(wall(0.5005), Vec3::new(1.0, 0.0, 0.0), 3.0);
        assert_eq!(c.distance, 0.0);
        assert!(c.facet < 2);
    }

    #[test]
    fn no_distance_is_no_move_and_meets_nothing() {
        let c = sweep(wall(0.5), Vec3::new(1.0, 0.0, 0.0), 0.0);
        assert_eq!(
            c,
            Contact {
                facet: 2,
                ..Contact::default()
            }
        );
    }

    #[test]
    fn a_sweep_from_the_block_gathers_first_and_a_failed_gather_is_none() {
        let mut lists = FacetLists::default();
        let b = mover();
        let dir = Vec3::new(1.0, 0.0, 0.0);
        let got = sweep_body(&b, &mut lists, List::Movement, dir, 3.0, None, |l, mv| {
            // The move handed to the gather is the full reach along the direction.
            assert_eq!(mv, Vec3::new(3.0, 0.0, 0.0));
            l.movement = wall(2.0);
            true
        });
        assert!((got.unwrap().distance - 1.5).abs() < 1e-5);
        let failed = sweep_body(&b, &mut lists, List::Movement, dir, 3.0, None, |_, _| false);
        assert_eq!(failed, None);
    }

    #[test]
    fn a_short_move_is_built_a_36th_of_a_yard_long() {
        let mut lists = FacetLists::default();
        let dir = Vec3::new(0.0, 1.0, 0.0);
        let mut seen = None;
        sweep_body(
            &mover(),
            &mut lists,
            List::Movement,
            dir,
            0.01,
            None,
            |_, mv| {
                seen = Some(mv);
                true
            },
        );
        assert_eq!(seen, Some(Vec3::new(0.0, SHORTEST_REACH, 0.0)));
    }

    #[test]
    fn a_tie_joins_the_list_and_the_nearer_plane_leads() {
        let mut c = Contacts::default();
        let mut best = 5.0;
        let a = Plane::new(Vec3::new(1.0, 0.0, 0.0), 0.0);
        let b = Plane::new(Vec3::new(0.0, 1.0, 0.0), 0.0);
        c.record(&mut best, 2.0, a);
        assert_eq!((c.count, best), (1, 2.0));
        // Within 1/720 and nearer: it joins and moves to the front.
        c.record(&mut best, 1.9995, b);
        assert_eq!((c.count, best), (2, 1.9995));
        assert_eq!(c.planes(), &[b, a]);
        // A NaN joins nothing and changes nothing.
        c.record(&mut best, f32::NAN, a);
        assert_eq!((c.count, best), (2, 1.9995));
    }
}
