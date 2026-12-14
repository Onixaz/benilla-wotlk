//! Stepping up onto what the body walks into: lift the body by what is left of its step height,
//! carry it forward, set it back down, and decide from where it lands whether the step is
//! climbed. The body always ends where it started; a climb under way is the climb flag and the
//! height it started from, which the surface trace then follows.

use crate::facet::WALKABLE_COS;
use crate::fall::{drop_since_start_here, INV_GRAVITY};
use crate::falling::not_equal;
use crate::flags::{FALLING, SPLINE_ELEVATION};
use crate::math::{Facet, Vec2, Vec3};
use crate::push::{bevel_normal, climb};
use crate::resolve::Resolve;
use crate::sweep::ON_PLANE;
use crate::walkable::follows_facet;
use crate::x87::{fistp, store};

/// `2^-22` (`0x9ea27c`).
const TINY: f32 = f32::from_bits(0x3480_0000);
/// How far ahead a step reaches per yard of step height (`0xa37f78`, `1.1917536`).
const STEP_REACH: f32 = f32::from_bits(0x3f98_8b62);
/// `cos 10°`: a fall that clears the obstacle must land within 10° of the step's direction
/// (`0xa37f88`).
const PASS_COS: f32 = f32::from_bits(0x3f7c_1c5c);
/// Ms per second (`0x9ea080`).
const MS_PER_S: f32 = 1000.0;

impl Resolve<'_, '_> {
    /// Whether a body falling off the top of a step `height` high clears the obstacle along `dir`
    /// (`0x7619c0`). The fall runs from rest for the time a drop of the step's height takes,
    /// `√(2h/g)` rounded to whole ms, along the block's own ground direction (which the fall's
    /// start sets from the facing), with the move state saved around it; it clears when the body
    /// ends a radius or more from `from` within 10° of `dir`. The fall's start height and speed
    /// (`+0x84`, `+0xb8`) and the position stay as the fall left them.
    pub fn clears_obstacle(&mut self, dir: Vec2, from: Vec3, height: f32) -> bool {
        let h = f64::from(height);
        let seconds = ((h + h) * f64::from(INV_GRAVITY)).sqrt() * f64::from(MS_PER_S);
        let time = fistp(f64::from(store(seconds))) as u32;
        let saved = self.block.save_state();
        self.block.start_falling(0.0);
        let drop = drop_since_start_here(self.block, time);
        let d = self.block.move_dir_2d;
        let mv = Vec3::new(d.x, d.y, store(-drop));
        let mut t = 0u32;
        while t < time && self.block.flags & FALLING != 0 {
            t = t.wrapping_add(self.fall_loop(0, time.wrapping_sub(t), mv, false));
        }
        self.block.restore_state(&saved);
        let p = self.block.position;
        let dx = f64::from(p.x) - f64::from(from.x);
        let dy = f64::from(p.y) - f64::from(from.y);
        let len = (dy * dy + dx * dx).sqrt();
        // `0x761ab2`: only a distance strictly under the radius fails; a NaN goes on.
        if len < f64::from(self.block.collision_radius) {
            return false;
        }
        let inv = 1.0 / len;
        let cos = dx * inv * f64::from(dir.x) + dy * inv * f64::from(dir.y);
        cos > f64::from(PASS_COS)
    }

    /// Tries to step up the face of normal `n` that the move along `dir` met (`0x761b00`). False
    /// only when a sweep's gather fails.
    ///
    /// The step reaches ahead `max(r + 1/720, step × 1.1917536)`. Against a face no steeper than
    /// vertical and no flatter than 50° the step goes straight into it, unless a probe that way
    /// finds no facet with the same normal. The body rises by what is left of the step height
    /// ([`climb_left`](crate::block::MoveBlock::climb_left)); a climb whose total rise is under
    /// `2^-22` ends there. It then moves ahead, following a face it meets that the move follows
    /// ([`follows_facet`], the push [`climb`]), and is refused when it is blocked within its
    /// radius. It comes back down the height it rose: landing nowhere, on a floor, or on a slope
    /// it slides off and clears ([`Self::clears_obstacle`]) climbs, setting [`SPLINE_ELEVATION`]
    /// and, for a new climb, the height it started from. Anything else ends the climb.
    pub fn step_up(&mut self, dir: Vec2, n: Vec3) -> bool {
        let saved = self.block.position;
        let controlled = self.locally_controlled();
        let reach = store(f64::from(self.block.collision_radius) + f64::from(ON_PLANE));
        let ahead = self.block.climb_height(controlled) * f64::from(STEP_REACH);
        // `0x761c7d`: the step's reach wins only an ordered `reach < step × 1.19`.
        let reach = if f64::from(reach) < ahead {
            store(ahead)
        } else {
            reach
        };
        let mut mv = dir;
        let nz = f64::from(n.z);
        // `0x761ca3`, `0x761cb4`: `0 ≤ n.z ≤ cos 50°`, ordered.
        if nz <= f64::from(WALKABLE_COS) && 0.0 <= nz {
            let (nx, ny) = (f64::from(n.x), f64::from(n.y));
            let inv = 1.0 / (nx * nx + ny * ny).sqrt();
            mv = Vec2::new(store(-(nx * inv)), store(-(ny * inv)));
            let Some(c) = self.sweep(Vec3::new(mv.x, mv.y, 0.0), reach) else {
                return false;
            };
            // `0x4bf540`: a different normal, a NaN component included.
            if c.facet == self.facet_count() || differs(self.facet(c.facet).plane.n, n) {
                mv = dir;
            }
        }
        let left = store(self.block.climb_left(controlled));
        let Some(c) = self.sweep(Vec3::new(0.0, 0.0, 1.0), left) else {
            return false;
        };
        let mut up = c.distance;
        let b = &mut *self.block;
        let rise = if b.flags & SPLINE_ELEVATION != 0 {
            (f64::from(b.position.z) - f64::from(b.climb_start_z)) + f64::from(up)
        } else {
            f64::from(up)
        };
        // `0x761de0`: only a rise strictly under `2^-22` ends the climb.
        if rise.abs() < f64::from(TINY) {
            b.flags &= !SPLINE_ELEVATION;
            return true;
        }
        b.position.z = store(f64::from(up) + f64::from(b.position.z));
        let Some(c) = self.sweep(Vec3::new(mv.x, mv.y, 0.0), reach) else {
            return false;
        };
        let (mut facet, mut moved) = (c.facet, c.distance);
        let d = f64::from(moved);
        let p = &mut self.block.position;
        p.x = store(f64::from(p.x) + f64::from(mv.x) * d);
        p.y = store(f64::from(p.y) + f64::from(mv.y) * d);
        if not_equal(moved, reach) {
            let f = self.facet(facet);
            if follows_facet(self.block, &f, controlled).follows {
                let mut remaining = store(f64::from(reach) - f64::from(moved));
                let bevel = bevel_normal(c.contacts.planes());
                let along = Vec3::new(mv.x, mv.y, 0.0);
                let push = climb(
                    self.block,
                    controlled,
                    along,
                    &mut remaining,
                    f.plane.n,
                    bevel,
                );
                let r = f64::from(remaining);
                let sx = f64::from(mv.x) * r + f64::from(push.x);
                let sy = r * f64::from(mv.y) + f64::from(push.y);
                let pz = f64::from(push.z);
                let mut slide = Vec3::new(store(sx), store(sy), push.z);
                let length = store(((sx * sx + sy * sy) + pz * pz).sqrt());
                // `0x482900`: a length within `2^-22` of zero is no slide.
                if (f64::from(length) - 0.0).abs() >= f64::from(TINY) || length.is_nan() {
                    slide = scale(slide, 1.0 / f64::from(length));
                    let Some(c) = self.sweep(slide, length) else {
                        return false;
                    };
                    facet = c.facet;
                    slide = scale(slide, f64::from(c.distance));
                    let (x, y) = (f64::from(slide.x), f64::from(slide.y));
                    moved = store((y * y + x * x).sqrt() + f64::from(moved));
                    let p = &mut self.block.position;
                    *p = Vec3::new(
                        store(f64::from(slide.x) + f64::from(p.x)),
                        store(f64::from(slide.y) + f64::from(p.y)),
                        store(f64::from(slide.z) + f64::from(p.z)),
                    );
                    up = store(f64::from(slide.z) + f64::from(up));
                }
            }
        }
        // `0x761fff`: blocked within the radius, a NaN included, refuses the step.
        let r = self.block.collision_radius;
        if facet != self.facet_count()
            && (f64::from(r) >= f64::from(moved) || r.is_nan() || moved.is_nan())
        {
            let b = &mut *self.block;
            b.flags &= !SPLINE_ELEVATION;
            b.position = saved;
            return true;
        }
        let Some(c) = self.sweep(Vec3::new(0.0, 0.0, -1.0), up) else {
            return false;
        };
        let b = &mut *self.block;
        b.position.z = store(f64::from(b.position.z) - f64::from(c.distance));
        let climbs = c.facet == self.facet_count()
            || !is_too_steep(&self.facet(c.facet))
            || self.clears_obstacle(mv, saved, store(f64::from(up) - f64::from(c.distance)));
        let b = &mut *self.block;
        b.position = saved;
        if climbs {
            if b.flags & SPLINE_ELEVATION == 0 {
                b.climb_start_z = saved.z;
            }
            b.flags |= SPLINE_ELEVATION;
        } else {
            b.flags &= !SPLINE_ELEVATION;
        }
        true
    }
}

/// Whether a facet is too steep to stand on for any unit, `n.z ≤ cos 50°`; a NaN is not
/// (`0x75b690`).
pub fn is_too_steep(f: &Facet) -> bool {
    !(f64::from(WALKABLE_COS) < f64::from(f.plane.n.z) || f.plane.n.z.is_nan())
}

/// Whether two vectors differ in any component, a NaN component always (`0x4bf540`).
fn differs(a: Vec3, b: Vec3) -> bool {
    let ne = |x: f32, y: f32| f64::from(x) != f64::from(y);
    ne(b.x, a.x) || ne(b.y, a.y) || ne(b.z, a.z)
}

/// A vector times `k`, each component stored to `f32` (`0x4c35a0`; `0x4c35d0` passes `1/s`).
fn scale(v: Vec3, k: f64) -> Vec3 {
    Vec3::new(
        store(f64::from(v.x) * k),
        store(f64::from(v.y) * k),
        store(k * f64::from(v.z)),
    )
}
