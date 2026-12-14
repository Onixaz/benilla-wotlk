//! The gather: bringing the facet lists up to date before a sweep, by asking the world for the
//! facets around the move. A move reuses the lists while its box stays inside the box they were
//! asked over; a fall or a step always asks again. The world is asked in world space, and a
//! body on a transport has the movement facets brought back into the transport's frame.

use crate::block::MoveBlock;
use crate::fall::drop_since_start_here;
use crate::flags::{FALLING, FLYING, SWIMMING};
use crate::lists::FacetLists;
use crate::math::{Bounds, Facet, Matrix, Vec3};
use crate::query::{collides_with, Mover, LIQUID};
use crate::sweep::ON_PLANE;
use crate::world::{fill_facets, FacetSource};
use crate::x87::store;

/// `1/6` yd, the margin a move's query box grows by (`0xa33b7c`).
const MOVE_MARGIN: f32 = f32::from_bits(0x3e2a_aaab);
/// How far a fall's box spreads sideways per yard it drops, negated (`0xa37f80`, `−1.1866661`).
const FALL_SPREAD: f32 = f32::from_bits(0xbf97_e4ad);
/// `√2`, a corner of the body's square from its centre (`0xa37f7c`).
const SQRT_2: f32 = f32::from_bits(0x3fb5_04f3);
/// How far ahead and below a step reaches per yard of step height and of distance (`0xa37f78`,
/// `1.1917536`).
const STEP_REACH: f32 = f32::from_bits(0x3f98_8b62);

/// What a gather reads besides the block and the lists.
pub struct Gather<'w> {
    /// The unit that owns the block.
    pub mover: Mover,
    /// The matrix of the transport the block rides (its `+0x8` names one), as the client's
    /// transport lookup (`0x74b4c0`) fills it.
    pub transport: Option<Matrix>,
    /// The world the facets come from.
    pub world: &'w mut dyn FacetSource,
}

impl Gather<'_> {
    /// Gathers for a move by `mv` (`0x75f0a0`), the reach a sweep is about to cover. When the
    /// body's box moved by `mv` has both corners inside the cached query box the lists stand.
    /// Otherwise the world is asked over that box grown by 1/6 yd and joined with the cached
    /// box; a failed query returns false and keeps the cached box. A swimming body also asks
    /// for the liquid, each surface's plane turned over; any other has its liquid list
    /// emptied. The box asked over becomes the cached one.
    pub fn for_move(&mut self, b: &MoveBlock, lists: &mut FacetLists, mv: Vec3) -> bool {
        let (pos, mv) = self.to_world(b, mv);
        let body = body_box(b, pos);
        let moved = Bounds::new(add(body.min, mv), add(body.max, mv));
        if holds(&lists.query_box, moved.min) && holds(&lists.query_box, moved.max) {
            return true;
        }
        let c = f64::from(MOVE_MARGIN);
        let grown = Bounds::new(
            Vec3::new(
                store(f64::from(moved.min.x) - c),
                store(f64::from(moved.min.y) - c),
                store(f64::from(moved.min.z) - c),
            ),
            Vec3::new(
                store(f64::from(moved.max.x) + c),
                store(f64::from(moved.max.y) + c),
                store(c + f64::from(moved.max.z)),
            ),
        );
        let query = join(&grown, &lists.query_box);
        if !self.fill(b, lists, &body, &query) {
            return false;
        }
        lists.query_box = query;
        if let Some(t) = &self.transport {
            let inv = placement_inverse(t);
            for f in &mut lists.movement {
                // `0x75f467`: each component sums in its own order.
                to_transport(&inv, f, |[a, b, c], n| {
                    [
                        (b[0] * n[1] + c[0] * n[2]) + n[0] * a[0],
                        (n[0] * a[1] + b[1] * n[1]) + c[1] * n[2],
                        (n[0] * a[2] + b[2] * n[1]) + c[2] * n[2],
                    ]
                });
            }
        }
        true
    }

    /// Gathers for a fall or a step of `distance` along `dir` (`0x75ff90`), `time_ms` into it. It
    /// always asks the world, over the body's box joined with the box the move can reach: a
    /// falling body's box moved by the move less the drop to come (`0x9870d0` at the fall time
    /// plus `time_ms`) and, while it drops, spread sideways by 1.1866661 yd a yard; a swimming
    /// or flying body's box around the move's midpoint; a walking body's box pushed ahead by
    /// the step reach, the box around the midpoint, up by twice the step height (or the longer
    /// distance) and down by the step height and 1.19 times the distance. The box grows by
    /// 1/720 yd and is cached before the query, which may fail. The liquid list is filled or
    /// emptied as for [`Self::for_move`].
    pub fn for_step(
        &mut self,
        b: &MoveBlock,
        lists: &mut FacetLists,
        distance: f32,
        time_ms: u32,
        dir: Vec3,
    ) -> bool {
        let (pos, dir) = self.to_world(b, dir);
        // `0x7600b6` asks whether the position is valid and reads no answer.
        let body = body_box(b, pos);
        let mut q = body;
        let dist = f64::from(distance);
        let (dx, dy, dz) = (f64::from(dir.x), f64::from(dir.y), f64::from(dir.z));
        let (px, py, pz) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
        let r = f64::from(b.collision_radius);
        let locally_controlled = self.mover.locally_controlled;
        if b.flags & FALLING != 0 {
            let (mx, my) = (store(dx * dist), store(dy * dist));
            let ms = b.fall_time_ms.wrapping_add(time_ms);
            let mz = f64::from(store(dz * dist)) - drop_since_start_here(b, ms);
            let (mx, my) = (f64::from(mx), f64::from(my));
            let moved = Bounds::new(
                Vec3::new(
                    store(mx + f64::from(q.min.x)),
                    store(f64::from(q.min.y) + my),
                    store(f64::from(q.min.z) + mz),
                ),
                Vec3::new(
                    store(mx + f64::from(q.max.x)),
                    store(my + f64::from(q.max.y)),
                    store(mz + f64::from(q.max.z)),
                ),
            );
            q = join(&q, &moved);
            let spread = f64::from(store(mz)) * f64::from(FALL_SPREAD);
            // `0x760207`: only an ordered `0 < spread` spreads.
            if 0.0 < spread {
                q.min.x = store(f64::from(q.min.x) - spread);
                q.max.x = store(f64::from(q.max.x) + spread);
                q.min.y = store(f64::from(q.min.y) - spread);
                q.max.y = store(spread + f64::from(q.max.y));
            }
        } else if b.flags & (SWIMMING | FLYING) != 0 {
            let half = dist * 0.5;
            let cx = dx * half + px;
            let cy = f64::from(store(dy * half + py));
            let cz = f64::from(store(dz * half + pz));
            let rr = r * f64::from(SQRT_2);
            let h = f64::from(b.collision_height);
            // `0x7602f1`: the corner reach is the top unless ordered and above the height.
            let top = if rr > h { rr } else { h };
            let around = Bounds::new(
                Vec3::new(
                    store((cx - half) - rr),
                    store((cy - half) - rr),
                    store(cz - half),
                ),
                Vec3::new(
                    store((cx + half) + rr),
                    store((cy + half) + rr),
                    store((half + cz) + top),
                ),
            );
            q = join(&q, &around);
        } else {
            let reach = f64::from(store(r + f64::from(ON_PLANE)));
            let step = b.climb_height(locally_controlled);
            let ahead = f64::from(STEP_REACH) * step;
            // `0x760344`: the step's reach wins only an ordered `reach < step × 1.19`.
            let reach = if reach < ahead { ahead } else { reach };
            let ext = reach + dist;
            let (ex, ey, ez) = (dx * ext, dy * ext, ext * dz);
            let pushed = Bounds::new(
                Vec3::new(
                    store(ex + f64::from(q.min.x)),
                    store(f64::from(q.min.y) + ey),
                    store(f64::from(q.min.z) + ez),
                ),
                Vec3::new(
                    store(ex + f64::from(q.max.x)),
                    store(ey + f64::from(q.max.y)),
                    store(ez + f64::from(q.max.z)),
                ),
            );
            q = join(&q, &pushed);
            let half = dist * 0.5;
            let cx = dx * half + px;
            let cy = f64::from(store(dy * half + py));
            let cz = store(dz * half + pz);
            let reach = half + r * f64::from(SQRT_2);
            let around = Bounds::new(
                Vec3::new(store(cx - reach), store(cy - reach), cz),
                Vec3::new(store(cx + reach), store(reach + cy), cz),
            );
            q = join(&q, &around);
            let twice = step + step;
            // `0x76047e`: twice the step height wins only an ordered `distance < 2 × step`.
            let up = if dist < twice { twice } else { dist };
            q.max.z = store(up + f64::from(q.max.z));
            q.min.z = store(f64::from(q.min.z) - (step + dist * f64::from(STEP_REACH)));
        }
        let c = f64::from(ON_PLANE);
        q.min.x = store(f64::from(q.min.x) - c);
        q.min.y = store(f64::from(q.min.y) - c);
        q.min.z = store(f64::from(q.min.z) - c);
        q.max.x = store(f64::from(q.max.x) + c);
        q.max.y = store(f64::from(q.max.y) + c);
        q.max.z = store(c + f64::from(q.max.z));
        lists.query_box = q;
        if !self.fill(b, lists, &body, &q) {
            return false;
        }
        if let Some(t) = &self.transport {
            let inv = placement_inverse(t);
            for f in &mut lists.movement {
                // `0x760663`.
                to_transport(&inv, f, |[a, b, c], n| {
                    [
                        (b[0] * n[1] + c[0] * n[2]) + a[0] * n[0],
                        (b[1] * n[1] + c[1] * n[2]) + a[1] * n[0],
                        (b[2] * n[1] + c[2] * n[2]) + a[2] * n[0],
                    ]
                });
            }
        }
        true
    }

    /// The position and a direction in world space: through the transport's matrix when the
    /// block rides one.
    fn to_world(&self, b: &MoveBlock, v: Vec3) -> (Vec3, Vec3) {
        match &self.transport {
            Some(t) => (transform(t, b.position), rotate(t, v)),
            None => (b.position, v),
        }
    }

    /// The movement query, then the liquid list: filled for a swimming body with every plane
    /// turned over (`0x75f35c`), emptied for any other. False when the movement query fails.
    fn fill(
        &mut self,
        b: &MoveBlock,
        lists: &mut FacetLists,
        body: &Bounds,
        query: &Bounds,
    ) -> bool {
        let flags = collides_with(b, &self.mover);
        let (facets, ids) = (&mut lists.movement, &mut lists.movement_ids);
        if !fill_facets(self.world, body, query, flags, facets, ids) {
            return false;
        }
        if b.flags & SWIMMING != 0 {
            let (facets, ids) = (&mut lists.liquid, &mut lists.liquid_ids);
            fill_facets(self.world, body, query, LIQUID, facets, ids);
            for f in &mut lists.liquid {
                let p = &mut f.plane;
                p.n = Vec3::new(neg(p.n.x), neg(p.n.y), neg(p.n.z));
                p.d = neg(p.d);
            }
        } else {
            lists.liquid.clear();
            lists.liquid_ids.clear();
        }
        true
    }
}

/// The body's box at `pos` (`0x75cd00`): the square of half-width `r` around it, from its feet
/// up its height.
pub fn body_box(b: &MoveBlock, pos: Vec3) -> Bounds {
    let r = f64::from(b.collision_radius);
    Bounds::new(
        Vec3::new(
            store(f64::from(pos.x) - r),
            store(f64::from(pos.y) - r),
            pos.z,
        ),
        Vec3::new(
            store(f64::from(pos.x) + r),
            store(f64::from(pos.y) + r),
            store(f64::from(b.collision_height) + f64::from(pos.z)),
        ),
    )
}

/// Whether a box holds a point, its faces included; a NaN on either side does not (`0x75b5b0`).
pub fn holds(b: &Bounds, p: Vec3) -> bool {
    let within = |lo: f32, v: f32, hi: f32| {
        let (lo, v, hi) = (f64::from(lo), f64::from(v), f64::from(hi));
        lo <= v && v <= hi
    };
    within(b.min.x, p.x, b.max.x) && within(b.min.y, p.y, b.max.y) && within(b.min.z, p.z, b.max.z)
}

/// The box holding both (`0x715130`). Each bound is `other`'s unless `this` is strictly beyond
/// it, so a NaN on either side gives `other`'s.
pub fn join(this: &Bounds, other: &Bounds) -> Bounds {
    let lo = |a: f32, b: f32| if f64::from(a) < f64::from(b) { a } else { b };
    let hi = |a: f32, b: f32| if f64::from(a) > f64::from(b) { a } else { b };
    Bounds::new(
        Vec3::new(
            lo(this.min.x, other.min.x),
            lo(this.min.y, other.min.y),
            lo(this.min.z, other.min.z),
        ),
        Vec3::new(
            hi(this.max.x, other.max.x),
            hi(this.max.y, other.max.y),
            hi(this.max.z, other.max.z),
        ),
    )
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(
        store(f64::from(a.x) + f64::from(b.x)),
        store(f64::from(a.y) + f64::from(b.y)),
        store(f64::from(a.z) + f64::from(b.z)),
    )
}

/// A sign flip through the stack (`fld`, `fchs`, `fstp`).
fn neg(v: f32) -> f32 {
    store(-f64::from(v))
}

fn row(m: &Matrix, i: usize) -> [f64; 4] {
    m.rows[i].map(f64::from)
}

/// A point through the matrix (`0x4c2300`).
pub fn transform(m: &Matrix, p: Vec3) -> Vec3 {
    let (a, b, c, d) = (row(m, 0), row(m, 1), row(m, 2), row(m, 3));
    let (x, y, z) = (f64::from(p.x), f64::from(p.y), f64::from(p.z));
    Vec3::new(
        store(((c[0] * z + b[0] * y) + x * a[0]) + d[0]),
        store(((c[1] * z + b[1] * y) + a[1] * x) + d[1]),
        store(((c[2] * z + b[2] * y) + a[2] * x) + d[2]),
    )
}

/// A direction through the matrix's rotation, as `0x75f15e` and `0x760033` turn the move.
fn rotate(m: &Matrix, v: Vec3) -> Vec3 {
    let (a, b, c) = (row(m, 0), row(m, 1), row(m, 2));
    let (x, y, z) = (f64::from(v.x), f64::from(v.y), f64::from(v.z));
    Vec3::new(
        store((c[0] * z + b[0] * y) + a[0] * x),
        store((z * c[1] + y * b[1]) + a[1] * x),
        store((z * c[2] + y * b[2]) + x * a[2]),
    )
}

/// The inverse of a rotation and translation (`0x4c2fc0`): the rotation transposed, the
/// translation turned back through it.
pub fn placement_inverse(m: &Matrix) -> Matrix {
    let (a, b, c, d) = (m.rows[0], m.rows[1], m.rows[2], m.rows[3]);
    let w = |v: f32| f64::from(v);
    let (x, y, z) = (-w(d[0]), -w(d[1]), -w(d[2]));
    let t0 = w(a[0]) * x + (w(a[1]) * y + w(a[2]) * z);
    let t1 = w(b[0]) * x + (w(b[2]) * z + w(b[1]) * y);
    let t2 = (w(c[2]) * z + w(c[1]) * y) + w(c[0]) * x;
    Matrix {
        rows: [
            [a[0], b[0], c[0], 0.0],
            [a[1], b[1], c[1], 0.0],
            [a[2], b[2], c[2], 0.0],
            [store(t0), store(t1), store(t2), 1.0],
        ],
    }
}

/// A world facet into the transport's frame through `inv`: its vertices, then its normal by
/// `turn` from the rotation's rows and the normal, and the plane offset through the first
/// vertex from the unrounded normal.
fn to_transport(inv: &Matrix, f: &mut Facet, turn: impl Fn([[f64; 4]; 3], [f64; 3]) -> [f64; 3]) {
    for v in &mut f.v {
        *v = transform(inv, *v);
    }
    let n = [f.plane.n.x, f.plane.n.y, f.plane.n.z].map(f64::from);
    let [x, y, z] = turn([row(inv, 0), row(inv, 1), row(inv, 2)], n);
    let v0 = f.v[0];
    f.plane.n = Vec3::new(store(x), store(y), store(z));
    f.plane.d = store(-((z * f64::from(v0.z) + y * f64::from(v0.y)) + x * f64::from(v0.x)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Plane;
    use std::cell::Cell;

    fn mover() -> MoveBlock {
        MoveBlock {
            position: Vec3::new(10.0, 20.0, 5.0),
            collision_radius: 0.5,
            collision_height: 2.0,
            step_height: 1.0,
            ..MoveBlock::default()
        }
    }

    fn floor(z: f32) -> Facet {
        Facet {
            plane: Plane::new(Vec3::new(0.0, 0.0, 1.0), -z),
            v: [
                Vec3::new(-100.0, -100.0, z),
                Vec3::new(100.0, -100.0, z),
                Vec3::new(0.0, 100.0, z),
            ],
        }
    }

    /// A world of one floor at z = 4 that counts its queries.
    fn world(
        asked: &Cell<u32>,
    ) -> impl FnMut(&Bounds, &Bounds, u32, &mut Vec<Facet>, &mut Vec<u64>) -> bool + '_ {
        move |_, _, _, f, i| {
            asked.set(asked.get() + 1);
            f.push(floor(4.0));
            i.push(7);
            true
        }
    }

    #[test]
    fn a_move_inside_the_cached_box_asks_nothing() {
        let asked = Cell::new(0);
        let mut w = world(&asked);
        let mut g = Gather {
            mover: Mover::default(),
            transport: None,
            world: &mut w,
        };
        let mut lists = FacetLists::default();
        let b = mover();
        assert!(g.for_move(&b, &mut lists, Vec3::new(1.0, 0.0, 0.0)));
        // The first query joins the zero box the client starts with.
        let cached = lists.query_box;
        assert_eq!(cached.min.x, 0.0);
        assert_eq!(cached.max.x, store(11.5 + f64::from(MOVE_MARGIN)));
        assert!(g.for_move(&b, &mut lists, Vec3::new(0.5, 0.0, 0.0)));
        assert_eq!(lists.query_box, cached);
        // A step always asks, over a box of its own: here the corners of the body's square.
        assert!(g.for_step(&b, &mut lists, 0.0, 0, Vec3::new(1.0, 0.0, 0.0)));
        let corner = store(10.0 - 0.5 * f64::from(SQRT_2));
        let want = store(f64::from(corner) - f64::from(ON_PLANE));
        assert_eq!(lists.query_box.min.x, want);
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn a_swimming_gather_turns_the_liquid_over_and_a_walking_one_empties_it() {
        let asked = Cell::new(0);
        let mut w = world(&asked);
        let mut g = Gather {
            mover: Mover::default(),
            transport: None,
            world: &mut w,
        };
        let mut lists = FacetLists::default();
        let mut b = mover();
        b.flags = SWIMMING;
        assert!(g.for_step(&b, &mut lists, 1.0, 0, Vec3::new(1.0, 0.0, 0.0)));
        assert_eq!(
            lists.liquid[0].plane,
            Plane::new(Vec3::new(-0.0, -0.0, -1.0), 4.0)
        );
        assert_eq!(lists.liquid_ids, [7]);
        b.flags = 0;
        assert!(g.for_step(&b, &mut lists, 1.0, 0, Vec3::new(1.0, 0.0, 0.0)));
        assert!(lists.liquid.is_empty() && lists.liquid_ids.is_empty());
    }

    #[test]
    fn the_inverse_placement_undoes_a_turn_and_a_shift() {
        // A quarter turn about z, then a shift.
        let m = Matrix {
            rows: [
                [0.0, 1.0, 0.0, 0.0],
                [-1.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [3.0, -2.0, 1.0, 1.0],
            ],
        };
        let p = Vec3::new(1.0, 2.0, 3.0);
        let w = transform(&m, p);
        assert_eq!(w, Vec3::new(1.0, -1.0, 4.0));
        assert_eq!(transform(&placement_inverse(&m), w), p);
        assert_eq!(
            rotate(&m, Vec3::new(1.0, 0.0, 0.0)),
            Vec3::new(0.0, 1.0, 0.0)
        );
    }

    #[test]
    fn a_body_on_a_transport_gets_the_facets_in_the_transports_frame() {
        let asked = Cell::new(0);
        let mut w = world(&asked);
        // The transport sits 100 yd up: the world's floor at 4 is the deck's −96.
        let shift = Matrix {
            rows: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 100.0, 1.0],
            ],
        };
        let mut g = Gather {
            mover: Mover::default(),
            transport: Some(shift),
            world: &mut w,
        };
        let mut lists = FacetLists::default();
        assert!(g.for_move(&mover(), &mut lists, Vec3::new(1.0, 0.0, 0.0)));
        assert_eq!(lists.movement[0], floor(-96.0));
        // The cached box stays in world space.
        assert_eq!(lists.query_box.max.z, store(f64::from(MOVE_MARGIN) + 107.0));
    }
}
