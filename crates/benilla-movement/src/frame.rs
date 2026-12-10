//! A frame's move: the body moves toward where the frame's input puts it, in steps that each
//! swim, fall, hover or walk with the time left, until the frame's time is used or the move
//! stops; and the swim and the fall entry those steps take.

use crate::block::SPLINE_FLIES;
use crate::body::body;
use crate::contact::{sweep_bevels, Contacts};
use crate::facet::{LENGTH_EPSILON, UNCONTROLLED_WALKABLE_COS, WALKABLE_COS};
use crate::fall::{drop_since_start_here, latch_far_fall};
use crate::falling::not_equal;
use crate::flags::{ASCENDING, FALLING, HOVER, ROOT};
use crate::lists::List;
use crate::math::{Facet, Vec2, Vec3};
use crate::push::slide;
use crate::resolve::{Resolve, StepEvents};
use crate::walkable::follows_facet;
use crate::x87::{fild_u32, store, MS_TO_S};

/// `2^-22` (`0x9ea27c`).
const TINY: f32 = f32::from_bits(0x3480_0000);
/// Half the span of world coordinates: the world runs from `-17066.666` to `+17066.666` on each
/// ground axis (`0x9e2acc`).
const WORLD_EDGE: f32 = f32::from_bits(0x4685_5555);
/// The whole span of world coordinates (`0x9e2ac8`).
const WORLD_SPAN: f32 = f32::from_bits(0x4705_5555);
/// How far inside the world's edge, past its radius, a body must stay to move (`0xa37f94`,
/// `71.375595`).
const EDGE_MARGIN: f32 = f32::from_bits(0x428e_c04e);
/// The flags that move the body at all: the four moves, a fall, ascending, descending and
/// hover. Any one keeps a frame's steps going.
const MOVES: u32 = 0x40c0_100f;
/// The extra push off a liquid surface or a face a swimmer meets (`0x9e1134`).
const OFF_FACE: f32 = f32::from_bits(0x3a83_126f);
/// Contacts with no ms of the move behind them that end a swim (`> 5`).
const STALLS: u32 = 5;

/// What a frame's move did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    /// The ms of the frame the move used: all of it unless a fall ended in it or a transport
    /// changed, which end the frame at the step that did it.
    pub used: u32,
    /// A step in it ended a fall: the body landed. The unit's landing runs in
    /// [`Unit::step_events`](crate::resolve::Unit::step_events).
    pub landed: bool,
}

/// Whether a point lies far enough inside the world to move at, `margin` from its edge on both
/// ground axes, with finite coordinates (`0x406de0`).
pub fn in_world(p: Vec3, margin: f32) -> bool {
    if !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite()) {
        return false;
    }
    let edge = f64::from(WORLD_EDGE);
    let (a, b) = (-(f64::from(p.x) - edge), -(f64::from(p.y) - edge));
    let m = f64::from(margin);
    let far = f64::from(WORLD_SPAN) - m;
    // `0x406e48`, `0x406e5b`, `0x406e64`, `0x406e6d`: ordered, inside on both sides.
    m <= b && far > b && m <= a && a < far
}

impl Resolve<'_, '_> {
    /// Moves the body through one frame (`0x762e00`): `ms` long from `time`, toward its position
    /// plus `delta`. The move goes in steps while a flag in `0x40c0100f` moves the body and no
    /// root holds it. Each step gathers the facets for the time left
    /// ([`Gather::for_step`](crate::gather::Gather::for_step)) and then swims
    /// ([`Self::swim`]) for a body that moves in three dimensions, falls ([`Self::fall`]),
    /// hovers ([`Self::hover`]) or walks ([`Self::walk`]), at the frame's speed: `delta`'s
    /// length over the frame, its vertical part kept only for a body free of the ground. After
    /// each step the unit's [`step_events`](crate::resolve::Unit::step_events) run.
    ///
    /// A step that changes the transport or ends a fall ends the frame there, its unused ms taken
    /// off the anchor's clock; a change of speed off a spline ends it too. A failed gather gives
    /// up the frame's time ([`Unit::skip_time`](crate::resolve::Unit::skip_time)). The floor
    /// normal settles at the end ([`settle_floor_normal`](crate::ground::settle_floor_normal)
    /// unless a flying spline moves the body). A target outside the world moves nothing and uses
    /// the frame.
    pub fn frame(&mut self, time: u32, ms: u32, delta: Vec3) -> Frame {
        let mut out = Frame::default();
        if ms == 0 {
            return out;
        }
        let p = self.block.position;
        let target = Vec3::new(
            store(f64::from(p.x) + f64::from(delta.x)),
            store(f64::from(p.y) + f64::from(delta.y)),
            store(f64::from(p.z) + f64::from(delta.z)),
        );
        let margin = store(f64::from(self.block.collision_radius) + f64::from(EDGE_MARGIN));
        if !in_world(target, margin) {
            out.used = ms;
            return out;
        }
        let vz = if self.block.moves_3d() {
            f64::from(delta.z)
        } else {
            0.0
        };
        let (dx, dy) = (f64::from(delta.x), f64::from(delta.y));
        let len = ((dy * dy + dx * dx) + vz * vz).sqrt();
        let speed = store(len / (fild_u32(ms) * f64::from(MS_TO_S)));
        let mut dir = Vec3::default();
        // `0x762ed4`: only an ordered length under `2^-20` has no direction.
        if len.abs() >= f64::from(LENGTH_EPSILON) || len.is_nan() {
            let inv = 1.0 / len;
            dir = Vec3::new(store(dx * inv), store(dy * inv), store(vz * inv));
        }
        let mut used = 0u32;
        let mut floor = true;
        while used < ms {
            let flags = self.block.flags;
            if flags & MOVES == 0 || flags & ROOT != 0 {
                break;
            }
            let left = ms.wrapping_sub(used);
            let at = time.wrapping_add(used);
            let distance = store(fild_u32(left) * f64::from(MS_TO_S) * f64::from(speed));
            let gathered = {
                let Self {
                    block,
                    lists,
                    gather,
                    ..
                } = self;
                gather.for_step(block, lists, distance, left, dir)
            };
            if !gathered {
                if self.block.live_spline().is_some() {
                    self.toward_spline_target(target, time, ms);
                    floor = false;
                } else {
                    self.unit.skip_time(self.block, left);
                    let b = &mut *self.block;
                    b.anchor_elapsed_ms = b.anchor_elapsed_ms.wrapping_sub(left);
                }
                used = ms;
                break;
            }
            let before = StepEvents {
                flags: self.block.flags,
                flags2: self.block.flags2,
                fell_with_speed: self.block.falls_with_speed(),
                ..StepEvents::default()
            };
            let speed_before = self.block.current_speed;
            let transport = self.block.transport;
            let dir_2d = Vec2::new(dir.x, dir.y);
            let step = if self.block.moves_3d() {
                self.swim(at, left, distance, dir)
            } else if self.block.flags & FALLING != 0 {
                self.fall(at, left, distance, dir_2d)
            } else if self.block.flags & HOVER != 0 {
                self.hover(at, left, distance, dir)
            } else {
                self.walk(left, distance, dir_2d)
            };
            used = used.wrapping_add(step);
            let changed = self.block.transport != transport;
            self.unit.step_events(
                self.block,
                &StepEvents {
                    time: used.wrapping_add(time),
                    left: ms.wrapping_sub(used),
                    transport_changed: changed,
                    ..before
                },
            );
            let landed = self.block.flags & FALLING == 0 && before.flags & FALLING != 0;
            if changed || landed {
                out.landed |= landed;
                let unused = left.wrapping_sub(step);
                let b = &mut *self.block;
                b.anchor_elapsed_ms = b.anchor_elapsed_ms.saturating_sub(unused);
                break;
            }
            // `0x7630d4`: a speed that changed, a NaN one included, is set anew from the flags.
            if self.block.live_spline().is_none()
                && (self.block.current_speed != speed_before || speed_before.is_nan())
            {
                self.block.update_speed(false);
                break;
            }
            let b = &mut *self.block;
            if b.anchor_elapsed_ms == 0 && b.flags & 0xf != 0 {
                b.anchor_elapsed_ms = ms.wrapping_sub(used);
            }
        }
        let flying = self
            .block
            .live_spline()
            .is_some_and(|f| f & SPLINE_FLIES != 0);
        if floor && !flying {
            let Self { block, lists, .. } = self;
            crate::ground::settle_floor_normal(block, &lists.movement);
        }
        out.used = used;
        out
    }

    /// The fall step of a frame (`0x7618b0`): `elapsed` ms of the fall plus `distance` along the
    /// ground direction `dir`. A boarded body detaches first and moves nothing when that took it
    /// off. A move under `2^-22` only runs the fall clock. With no movement facets the body moves
    /// freely; else the fall loop resolves it ([`Self::fall_loop`], telling the unit). The floor
    /// normal becomes straight up. Returns the ms used.
    pub fn fall(&mut self, time: u32, elapsed: u32, distance: f32, dir: Vec2) -> u32 {
        if self.detach() || elapsed == 0 {
            return 0;
        }
        let b = &mut *self.block;
        let drop = drop_since_start_here(b, b.fall_time_ms.wrapping_add(elapsed));
        let d = f64::from(distance);
        let (mx, my, mz) = (f64::from(dir.x) * d, d * f64::from(dir.y), -drop);
        let len = ((my * my + mz * mz) + mx * mx).sqrt();
        // `0x761935`: only an ordered move under `2^-22` is no move.
        if len.abs() < f64::from(TINY) {
            b.fall_time_ms = b.fall_time_ms.wrapping_add(elapsed);
            return elapsed;
        }
        let used = if self.facet_count() == 0 {
            let b = &mut *self.block;
            let p = b.position;
            b.position = Vec3::new(
                store(f64::from(p.x) + mx),
                store(my + f64::from(p.y)),
                store(mz + f64::from(p.z)),
            );
            b.fall_time_ms = b.fall_time_ms.wrapping_add(elapsed);
            latch_far_fall(b);
            elapsed
        } else {
            let mv = Vec3::new(store(mx), store(my), store(mz));
            self.fall_loop(time, elapsed, mv, true)
        };
        self.block.floor_normal = Vec3::new(0.0, 0.0, 1.0);
        used
    }

    /// The swim (`0x760b40`), also the move of a body flying or with gravity off: `distance`
    /// along `dir` in sweeps over `elapsed` ms. A boarded body detaches first and moves nothing
    /// when that took it off. A move strictly under `2^-20` moves nothing.
    ///
    /// Short of a movement facet, a body with gravity that has met none yet sweeps the liquid
    /// surfaces too. A face or surface met takes the share of the time its distance covers, and
    /// the swim goes on along the face with the rest, pushed off it by 0.001 yd. A swimmer
    /// rising that meets the surface jumps out of the water ([`MoveBlock::start_jump`]). It ends
    /// when the move is used, the time is spent, after more than five contacts with no time
    /// behind them, or when the move left is shorter than `2^-20`. The anchors move when the
    /// swim met something. Returns `elapsed`.
    ///
    /// [`MoveBlock::start_jump`]: crate::block::MoveBlock::start_jump
    pub fn swim(&mut self, _time: u32, elapsed: u32, distance: f32, dir: Vec3) -> u32 {
        if self.detach() || elapsed == 0 {
            return 0;
        }
        let e = f64::from(LENGTH_EPSILON);
        // `0x760b8c`: only an ordered distance under `2^-20` is no move.
        if f64::from(distance).abs() < e {
            return elapsed;
        }
        let total = store(fild_u32(elapsed));
        let mut consumed = 0.0f32;
        let mut remaining = distance;
        let mut stalls = 0u32;
        let mut solid = false;
        let mut moved = false;
        let mut dir = dir;
        let Some(mut c) = self.sweep(dir, distance) else {
            return elapsed;
        };
        let anchors = loop {
            let mut list = List::Movement;
            if c.facet < self.facet_count() {
                solid = true;
            } else {
                if !solid && !self.block.gravity_off() {
                    let Some(l) = self.sweep_in(List::Liquid, dir, remaining) else {
                        return elapsed;
                    };
                    c = l;
                    list = List::Liquid;
                }
                if c.facet == self.lists.get(list).len() {
                    let md = f64::from(c.distance);
                    let v = Vec3::new(
                        store(f64::from(dir.x) * md),
                        store(f64::from(dir.y) * md),
                        store(md * f64::from(dir.z)),
                    );
                    let p = &mut self.block.position;
                    *p = Vec3::new(
                        store(f64::from(v.x) + f64::from(p.x)),
                        store(f64::from(v.y) + f64::from(p.y)),
                        store(f64::from(v.z) + f64::from(p.z)),
                    );
                    break moved;
                }
            }
            let md = f64::from(c.distance);
            let (dx, dy, dz) = (f64::from(dir.x), f64::from(dir.y), f64::from(dir.z));
            let p = &mut self.block.position;
            *p = Vec3::new(
                store(dx * md + f64::from(p.x)),
                store(dy * md + f64::from(p.y)),
                store(f64::from(p.z) + dz * md),
            );
            let share = md / f64::from(remaining);
            let progress = (f64::from(total) - f64::from(consumed)) * share;
            let left = f64::from(remaining) - md;
            let spent;
            // `0x760dc0`: a contact with more than a ms behind it, by `2^-20`, makes progress.
            if 1.0 < progress + e {
                stalls = 1;
                spent = f64::from(consumed) + progress;
                consumed = store(spent);
            } else {
                stalls += 1;
                if stalls > STALLS {
                    break true;
                }
                spent = f64::from(consumed);
            }
            if !solid && self.block.flags & ASCENDING != 0 {
                if not_equal(total, store(spent)) {
                    moved = true;
                }
                self.block.start_jump(true);
                break moved;
            }
            // `0x760e05`: only an ordered `total − spent < 1` ends the swim.
            if f64::from(total) - spent < 1.0 {
                break not_equal(total, store(spent)) || moved;
            }
            let n = self.lists.get(list)[c.facet].plane.n;
            moved = true;
            let (nx, ny, nz) = (f64::from(n.x), f64::from(n.y), f64::from(n.z));
            let against = (-ny * dy + -nz * dz) + -nx * dx;
            let push = against * left + f64::from(OFF_FACE);
            let x = dx * left + nx * push;
            let y = ny * push + dy * left;
            let z = nz * push + left * dz;
            dir = Vec3::new(store(x), store(y), store(z));
            let len = ((y * y + z * z) + x * x).sqrt();
            remaining = store(len);
            // `0x760eaf`: only an ordered length under `2^-20` ends the swim.
            if len.abs() < e {
                break true;
            }
            let inv = 1.0 / len;
            dir = Vec3::new(
                store(x * inv),
                store(inv * f64::from(dir.y)),
                store(inv * f64::from(dir.z)),
            );
            let Some(next) = self.sweep(dir, remaining) else {
                return elapsed;
            };
            c = next;
        };
        if anchors {
            self.block.update_anchors(false);
        }
        elapsed
    }

    /// Puts a spline's body at `target` with no collision when the facets could not be gathered
    /// (`0x75d3c0`): the floor normal becomes the one square to the move and level across it,
    /// and the step's events run at the frame's end.
    fn toward_spline_target(&mut self, target: Vec3, time: u32, ms: u32) {
        let b = &mut *self.block;
        let p = b.position;
        let mut dx = f64::from(target.x) - f64::from(p.x);
        let mut dy = f64::from(target.y) - f64::from(p.y);
        let mut dz = f64::from(target.z) - f64::from(p.z);
        let len_sq = (dz * dz + dy * dy) + dx * dx;
        let tiny = f64::from(TINY);
        // `0x75d3f9`: only a length strictly over `2^-22`, squared, is scaled.
        if tiny < len_sq {
            let inv = 1.0 / len_sq.sqrt();
            (dx, dy, dz) = (dx * inv, dy * inv, dz * inv);
        }
        let (mut ax, mut ay) = (dy, -dx);
        let flat_sq = dx * dx + dy * dy;
        // `0x75d42c`: the same for the level direction across the move.
        if tiny < flat_sq {
            let inv = 1.0 / flat_sq.sqrt();
            (ax, ay) = (inv * dy, inv * -dx);
        }
        b.floor_normal = Vec3::new(store(ay * dz), store(-(dz * ax)), store(dy * ax - dx * ay));
        b.position = target;
        let e = StepEvents {
            time: time.wrapping_add(ms),
            flags: b.flags,
            flags2: b.flags2,
            ..StepEvents::default()
        };
        self.unit.step_events(self.block, &e);
    }

    /// Takes a boarded body off its transport before a fall or a swim: whether the unit did,
    /// which ends the step (`0x6ec7b0` with zero).
    pub(crate) fn detach(&mut self) -> bool {
        self.block.transport != 0 && self.block.boarded && self.unit.set_transport(self.block, 0)
    }
}

/// How fast a hovering body climbs or sinks to its hover height, yd/s (`0xa37f90`).
const HOVER_CLIMB: f32 = 3.5;
/// A hover height under this is none (`0xa37f14`, `1/720`).
const NO_HEIGHT: f32 = f32::from_bits(0x3ab6_0b61);

/// The ground under a hovering body ([`Resolve::hover_height`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HoverGround {
    /// How far below the body the ground is, up to twice the hover height; zero under `1/720`.
    pub height: f32,
    /// No ground within twice the hover height.
    pub none: bool,
    /// The id of the ground's facet.
    pub facet_id: u64,
}

impl Resolve<'_, '_> {
    /// The ground under a hovering body (`0x75f520`): the bevels of the body swept straight down
    /// twice the hover height, the facets gathered for that move first. A slope too steep for the
    /// unit closer than the hover height counts as the hover height. `None` when the gather
    /// fails.
    pub fn hover_height(&mut self) -> Option<HoverGround> {
        let b = &*self.block;
        let h = f64::from(b.hover_height);
        let reach = store(h + h);
        let mut out = HoverGround {
            height: reach,
            ..HoverGround::default()
        };
        let mv = Vec3::new(0.0, 0.0, store(-(h + h)));
        let shape = body(b.position, b.collision_height, b.collision_radius);
        {
            let Self {
                block,
                lists,
                gather,
                ..
            } = self;
            if !gather.for_move(block, lists, mv) {
                return None;
            }
        }
        let count = self.facet_count();
        let mut facet = count;
        let mut contacts = Contacts::default();
        sweep_bevels(
            &self.lists.movement,
            Vec3::new(0.0, 0.0, -1.0),
            reach,
            mv,
            &shape,
            &mut facet,
            &mut contacts,
            &mut out.height,
        );
        if facet < self.facet_count() {
            out.facet_id = self.facet_id(facet);
            let f = self.facet(facet);
            // `0x75f98b`: only a hover height strictly above the ground's distance.
            if f64::from(self.block.hover_height) > f64::from(out.height)
                && steep_for(&f, self.locally_controlled())
            {
                out.height = self.block.hover_height;
            }
        } else {
            out.none = true;
        }
        // `0x75f9b3`: only a height strictly under `1/720` is none.
        if f64::from(NO_HEIGHT) > f64::from(out.height) {
            out.height = 0.0;
        }
        Some(out)
    }

    /// The hover (`0x762980`): `distance` along `dir` over `elapsed` ms, the height above the
    /// ground ([`Self::hover_height`]) moving toward the hover height by at most 3.5 yd/s. With
    /// no ground under it the body starts falling and falls ([`Self::fall`]) when it can.
    ///
    /// The move goes out in sweeps; a face met takes the share of the time its distance covers,
    /// and the hover goes on with the rest, pushed off a face the move follows by 0.001 yd past
    /// it, or slid along any other ([`slide`]). It ends as the swim does. The anchors move when
    /// the hover met something, and the body attaches to the last facet's object, the ground's
    /// at first. Returns `elapsed`, or what the fall used.
    pub fn hover(&mut self, time: u32, elapsed: u32, distance: f32, dir: Vec3) -> u32 {
        if elapsed == 0 {
            return 0;
        }
        let Some(ground) = self.hover_height() else {
            return elapsed;
        };
        if ground.none && self.block.start_falling_unless_free() {
            let used = self.fall(time, elapsed, distance, Vec2::new(dir.x, dir.y));
            if used != 0 {
                return used;
            }
        }
        let t = fild_u32(elapsed);
        let total = store(t);
        let climb = t * f64::from(MS_TO_S) * f64::from(HOVER_CLIMB);
        let d = f64::from(distance);
        let (mx, my) = (f64::from(dir.x) * d, f64::from(dir.y) * d);
        let mut mz = d * f64::from(dir.z);
        let delta = f64::from(self.block.hover_height) - f64::from(ground.height);
        // `0x762a44`, `0x762a55`: the body sinks or rises to its hover height by at most the
        // climb; a NaN gap takes the climb.
        mz += if -climb > delta {
            -climb
        } else if delta < climb {
            delta
        } else {
            climb
        };
        let len = ((my * my + mx * mx) + mz * mz).sqrt();
        let mut remaining = store(len);
        let mut dir = dir;
        // `0x762a87`: only a length strictly under `2^-22` keeps the given direction.
        if len.abs() >= f64::from(TINY) || len.is_nan() {
            let inv = 1.0 / len;
            dir = Vec3::new(store(mx * inv), store(my * inv), store(mz * inv));
        }
        let e = f64::from(LENGTH_EPSILON);
        // `0x762acf`: only an ordered length under `2^-20` is no move.
        if len.abs() < e {
            return elapsed;
        }
        let mut facet_id = ground.facet_id;
        let mut consumed = 0.0f32;
        let mut stalls = 0u32;
        let mut moved = false;
        let controlled = self.locally_controlled();
        let Some(mut c) = self.sweep(dir, remaining) else {
            return elapsed;
        };
        let anchors = loop {
            if c.facet >= self.facet_count() {
                let md = f64::from(c.distance);
                let v = Vec3::new(
                    store(f64::from(dir.x) * md),
                    store(f64::from(dir.y) * md),
                    store(md * f64::from(dir.z)),
                );
                let p = &mut self.block.position;
                *p = Vec3::new(
                    store(f64::from(v.x) + f64::from(p.x)),
                    store(f64::from(v.y) + f64::from(p.y)),
                    store(f64::from(v.z) + f64::from(p.z)),
                );
                break moved;
            }
            let id = self.facet_id(c.facet);
            if id != 0 {
                facet_id = id;
            }
            let md = f64::from(c.distance);
            let (dx, dy, dz) = (f64::from(dir.x), f64::from(dir.y), f64::from(dir.z));
            let p = &mut self.block.position;
            *p = Vec3::new(
                store(dx * md + f64::from(p.x)),
                store(dy * md + f64::from(p.y)),
                store(dz * md + f64::from(p.z)),
            );
            let share = md / f64::from(remaining);
            let progress = (f64::from(total) - f64::from(consumed)) * share;
            let left = f64::from(remaining) - md;
            remaining = store(left);
            let spent;
            // `0x762bba`: a contact with more than a ms behind it, by `2^-20`, makes progress.
            if 1.0 < progress + e {
                stalls = 1;
                spent = f64::from(consumed) + progress;
                consumed = store(spent);
            } else {
                stalls += 1;
                if stalls > STALLS {
                    break true;
                }
                spent = f64::from(consumed);
            }
            // `0x762bec`: only an ordered `total − spent < 1` ends the hover.
            if f64::from(total) - spent < 1.0 {
                break not_equal(total, store(spent)) || moved;
            }
            let slid = Vec3::new(store(dx * left), store(dy * left), store(left * dz));
            let f = self.facet(c.facet);
            let n = f.plane.n;
            let push = if follows_facet(self.block, &f, controlled).follows {
                let (nx, ny, nz) = (f64::from(n.x), f64::from(n.y), f64::from(n.z));
                let against = (-ny * dy + -nz * dz) + -nx * dx;
                let k = against * f64::from(remaining) + f64::from(OFF_FACE);
                Vec3::new(store(nx * k), store(ny * k), store(k * nz))
            } else {
                let (sx, sy) = (f64::from(slid.x), f64::from(slid.y));
                let reach = store((sy * sy + sx * sx).sqrt());
                slide(dir, remaining, reach, n)
            };
            moved = true;
            let x = f64::from(slid.x) + f64::from(push.x);
            let y = f64::from(slid.y) + f64::from(push.y);
            let z = f64::from(slid.z) + f64::from(push.z);
            dir = Vec3::new(store(x), store(y), store(z));
            let len = ((y * y + z * z) + x * x).sqrt();
            remaining = store(len);
            // `0x762d1f`: only an ordered length under `2^-20` ends the hover.
            if len.abs() < e {
                break true;
            }
            let inv = 1.0 / len;
            dir = Vec3::new(
                store(x * inv),
                store(inv * f64::from(dir.y)),
                store(inv * f64::from(dir.z)),
            );
            let Some(next) = self.sweep(dir, remaining) else {
                return elapsed;
            };
            c = next;
        };
        if anchors {
            self.block.update_anchors(false);
        }
        self.unit.set_transport(self.block, facet_id);
        elapsed
    }
}

/// Whether a face is too steep for this unit to stand on: `n.z ≤ cos 50°` for one the client
/// controls, `cos 80°` for others; a NaN is not (`0x75b6c0`).
fn steep_for(f: &Facet, locally_controlled: bool) -> bool {
    let k = if locally_controlled {
        WALKABLE_COS
    } else {
        UNCONTROLLED_WALKABLE_COS
    };
    let nz = f64::from(f.plane.n.z);
    !(f64::from(k) < nz || nz.is_nan())
}
