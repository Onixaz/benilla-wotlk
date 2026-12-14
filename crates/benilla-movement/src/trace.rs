//! The walk over the ground: the body moves along the ground direction, follows the faces it
//! meets, steps up what it can, slides along walls, and at the end of the move looks for ground
//! under it, starting a fall when there is none it can stand on.

use crate::facet::LENGTH_EPSILON;
use crate::falling::not_equal;
use crate::flags::SPLINE_ELEVATION;
use crate::math::{Vec2, Vec3};
use crate::push::{bevel_normal, climb, slide};
use crate::resolve::Resolve;
use crate::step::is_too_steep;
use crate::walkable::follows_facet;
use crate::x87::{fild_u32, store};

/// `2^-22` (`0x9ea27c`).
const TINY: f32 = f32::from_bits(0x3480_0000);
/// How far below the move the ground is looked for, per yard moved (`0xa32830`, `1.849399`).
const GROUND_REACH: f32 = f32::from_bits(0x3fec_b91b);
/// The shortest move left that the walk goes on with (`0x9e1134`, `0.001`).
const SHORTEST_MOVE: f32 = f32::from_bits(0x3a83_126f);
/// A climb onto a steep face ends without a fall only when the move points into the face by more
/// than this (`0xa34eec`, `-1e-5`).
const INTO_FACE: f32 = f32::from_bits(0xb727_c5ac);
/// Contacts with less than a ms of the move behind them that end the walk (`> 5`).
const STALLS: u32 = 5;

/// How the walk ends.
enum End {
    /// On the facet at this index of the movement list, or on none (the list's length).
    At(usize),
    /// In a fall.
    Fall,
}

impl Resolve<'_, '_> {
    /// Walks the body `distance` along the ground direction `dir` over `elapsed` ms (`0x7620f0`),
    /// and returns `elapsed`: the walk always uses the whole time, or no time when an empty
    /// movement list starts a fall.
    ///
    /// The move goes out in sweeps. One that meets nothing gets the share of the time it covers,
    /// and the next restarts along `dir` with what is left; once less than a ms is left the body
    /// looks for ground `1.849399 · distance` below it. A face it meets is followed
    /// ([`follows_facet`], the push [`climb`]) with the time scaled to the share of the move left,
    /// or else stepped up ([`Self::step_up`]), or slid along ([`slide`]). A climb under way is
    /// capped at the step height above where it started. The walk stops after more than five
    /// contacts within a ms, when the time runs out, or when less than 0.001 yd is left.
    ///
    /// The vertical part of the move is held to `distance / r` of rise over the whole walk. It
    /// ends standing on the facet last met, attached to its owner through
    /// [`Unit::set_transport`](crate::resolve::Unit::set_transport) and with the anchors renewed
    /// when the move was cut short; and it ends in a fall
    /// ([`MoveBlock::start_falling`](crate::block::MoveBlock::start_falling)) on no ground, on
    /// ground too steep, or when a ceiling ended a climb.
    pub fn walk(&mut self, elapsed: u32, distance: f32, dir: Vec2) -> u32 {
        let d = f64::from(distance);
        // `0x762110`: only a distance strictly under `2^-20` is no move.
        if d.abs() < f64::from(LENGTH_EPSILON) {
            return elapsed;
        }
        if self.facet_count() == 0 {
            return if self.block.start_falling(0.0) {
                0
            } else {
                elapsed
            };
        }
        let controlled = self.locally_controlled();
        let total = store(fild_u32(elapsed));
        let mut time_left = total;
        let mut time_used = 0.0f32;
        let mut remaining = distance;
        let mut length_2d = distance;
        let mut stalls = 0u32;
        let mut cut = false;
        let mut climb_ended = false;
        let mut dir_2d = dir;
        let mut rise_left = store(d / f64::from(self.block.collision_radius));
        let mut mv = Vec3::new(dir.x, dir.y, 0.0);
        let mut transport: u64;
        let Some(mut c) = self.sweep(mv, distance) else {
            return elapsed;
        };
        let end = loop {
            let md = f64::from(c.distance);
            let (mut sx, mut sy, mut sz) = (
                f64::from(mv.x) * md,
                f64::from(mv.y) * md,
                f64::from(mv.z) * md,
            );
            let mut moved = md;
            let rl = f64::from(rise_left);
            // `0x762340`: a rise within what is left, or a NaN, goes through.
            if rl >= sz || rl.is_nan() || sz.is_nan() {
                rise_left = store(rl - sz);
            } else {
                let s = rl / sz;
                cut = true;
                (sx, sy, sz) = (sx * s, sy * s, sz * s);
                moved = md * s;
                rise_left = 0.0;
            }
            let step = Vec2::new(store(sx), store(sy));
            let p = &mut self.block.position;
            *p = Vec3::new(
                store(f64::from(p.x) + sx),
                store(f64::from(p.y) + sy),
                store(f64::from(p.z) + sz),
            );
            let count = self.facet_count();
            if c.facet >= count {
                let tu = f64::from(time_left) + f64::from(time_used);
                time_used = store(tu);
                let left = f64::from(total) - tu;
                // `0x7623cc`: an ordered `left ≥ 1` goes on.
                if left >= 1.0 {
                    time_left = store(left);
                    remaining = store(left / f64::from(total) * d);
                    dir_2d = dir;
                    mv = Vec3::new(dir.x, dir.y, 0.0);
                    let Some(next) = self.sweep(mv, remaining) else {
                        return elapsed;
                    };
                    c = next;
                    continue;
                }
                let reach = store(d * f64::from(GROUND_REACH));
                let Some(g) = self.sweep(Vec3::new(0.0, 0.0, -1.0), reach) else {
                    return elapsed;
                };
                let b = &mut *self.block;
                b.position.z = store(f64::from(b.position.z) - f64::from(g.distance));
                let stepping = b.flags & SPLINE_ELEVATION != 0;
                if g.facet == self.facet_count() {
                    transport = 0;
                    break if stepping {
                        End::At(g.facet)
                    } else {
                        End::Fall
                    };
                }
                transport = self.facet_id(g.facet);
                let f = self.facet(g.facet);
                if !is_too_steep(&f) {
                    self.block.flags &= !SPLINE_ELEVATION;
                    break End::At(g.facet);
                }
                if !stepping {
                    break End::Fall;
                }
                let n = f.plane.n;
                let into =
                    f64::from(n.y) * f64::from(dir_2d.y) + f64::from(n.x) * f64::from(dir_2d.x);
                // `0x7628f0`: a move not into the face by more than `1e-5` falls; a NaN does not.
                if into > f64::from(INTO_FACE) {
                    break End::Fall;
                }
                break End::At(g.facet);
            }
            transport = self.facet_id(c.facet);
            let rem = f64::from(remaining);
            let share = store(moved / rem * f64::from(time_left));
            remaining = store(rem - moved);
            let (x, y) = (f64::from(step.x), f64::from(step.y));
            length_2d = store(f64::from(length_2d) - (y * y + x * x).sqrt());
            // `0x762481`: a contact with less than a ms behind it, or a NaN one, stalls.
            if f64::from(share) < 1.0 || share.is_nan() {
                stalls += 1;
                if stalls > STALLS {
                    cut = true;
                    break End::At(c.facet);
                }
            } else {
                stalls = 1;
            }
            let tu = f64::from(time_used) + f64::from(share);
            time_used = store(tu);
            time_left = store(f64::from(time_left) - f64::from(share));
            // `0x7624c6`: only an ordered `total − used < 1` ends the walk.
            if f64::from(total) - tu < 1.0 {
                if not_equal(total, store(tu)) {
                    cut = true;
                }
                break End::At(c.facet);
            }
            let f = self.facet(c.facet);
            let n = f.plane.n;
            let follow = follows_facet(self.block, &f, controlled);
            climb_ended |= follow.climb_ended;
            let push = if follow.follows {
                self.climb_face(&c.contacts, mv, &mut remaining, &mut time_left, n)
            } else {
                if climb_ended {
                    break End::Fall;
                }
                cut = true;
                let was_stepping = self.block.flags & SPLINE_ELEVATION != 0;
                let bevel = bevel_normal(c.contacts.planes());
                if !self.step_up(dir_2d, n) {
                    return elapsed;
                }
                if self.block.flags & SPLINE_ELEVATION != 0 {
                    let before = remaining;
                    let push = climb(self.block, controlled, mv, &mut remaining, n, bevel);
                    time_left = scale_time(remaining, before, time_left);
                    push
                } else if was_stepping {
                    break End::Fall;
                } else {
                    slide(mv, remaining, length_2d, n)
                }
            };
            let r = f64::from(remaining);
            let nx = f64::from(mv.x) * r + f64::from(push.x);
            let ny = f64::from(mv.y) * r + f64::from(push.y);
            let nz = f64::from(mv.z) * r + f64::from(push.z);
            let next = Vec3::new(store(nx), store(ny), store(nz));
            let len = ((ny * ny + nz * nz) + nx * nx).sqrt();
            remaining = store(len);
            // `0x7626b6`: only an ordered length under 0.001 yd ends the walk.
            if len < f64::from(SHORTEST_MOVE) {
                cut = true;
                break End::At(c.facet);
            }
            dir_2d = Vec2::new(next.x, next.y);
            let inv = 1.0 / f64::from(remaining);
            mv = Vec3::new(
                store(f64::from(next.x) * inv),
                store(f64::from(next.y) * inv),
                store(inv * f64::from(next.z)),
            );
            let before_2d = length_2d;
            let (dx, dy) = (f64::from(dir_2d.x), f64::from(dir_2d.y));
            let len_2d = (dy * dy + dx * dx).sqrt();
            length_2d = store(len_2d);
            // `0x762719`: a ground direction shorter than `2^-22` is left as it is.
            if len_2d.abs() >= f64::from(TINY) || len_2d.is_nan() {
                let k = 1.0 / len_2d;
                dir_2d = Vec2::new(store(dx * k), store(dy * k));
            }
            // `0x762746`: a ground move that shrank by more than `2^-20` was cut.
            if f64::from(LENGTH_EPSILON) < f64::from(before_2d) - len_2d {
                cut = true;
            }
            let b = &*self.block;
            if b.flags & SPLINE_ELEVATION != 0 && f64::from(next.z) > f64::from(LENGTH_EPSILON) {
                let top = store(f64::from(next.z) + f64::from(b.position.z));
                let cap = b.climb_height(controlled) + f64::from(b.climb_start_z);
                // `0x762788`: a rise that stays within the step, or a NaN one, goes on.
                if cap < f64::from(top) {
                    let allowed = cap - f64::from(b.position.z);
                    remaining = store(allowed / f64::from(next.z) * f64::from(remaining));
                    if not_equal(store(allowed), next.z) {
                        cut = true;
                    }
                    // `0x7627d7`: only an ordered `0.001 > remaining` falls.
                    if f64::from(SHORTEST_MOVE) > f64::from(remaining) {
                        break End::Fall;
                    }
                }
            }
            let Some(next) = self.sweep(mv, remaining) else {
                return elapsed;
            };
            c = next;
        };
        match end {
            End::At(facet) if !climb_ended => {
                if facet < self.facet_count() {
                    if cut {
                        self.block.update_anchors(false);
                    }
                    self.unit.set_transport(self.block, transport);
                    return elapsed;
                }
                if self.block.flags & SPLINE_ELEVATION != 0 {
                    return elapsed;
                }
            }
            _ => {}
        }
        self.block.start_falling(0.0);
        elapsed
    }

    /// Climbs a face the walk follows: the push [`climb`] with the bevels the contact touched,
    /// and the time left scaled by the share of the move the climb left.
    fn climb_face(
        &mut self,
        contacts: &crate::contact::Contacts,
        mv: Vec3,
        remaining: &mut f32,
        time_left: &mut f32,
        n: Vec3,
    ) -> Vec3 {
        let controlled = self.locally_controlled();
        let before = *remaining;
        let bevel = bevel_normal(contacts.planes());
        let push = climb(self.block, controlled, mv, remaining, n, bevel);
        *time_left = scale_time(*remaining, before, *time_left);
        push
    }
}

/// The time left scaled by the share of the move a climb left, `remaining / before · time`.
fn scale_time(remaining: f32, before: f32, time: f32) -> f32 {
    store(f64::from(remaining) / f64::from(before) * f64::from(time))
}
