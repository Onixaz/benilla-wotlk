//! A server spline (`+0xbc`): the curve through its points (`spline+0x34`) and the path that runs
//! a body along it, plotted each pass of a unit's move (`0x98ca00`).

use crate::block::{MoveBlock, SplineFall, SPLINE_DONE};
use crate::fall::{drop_after, time_to_drop_from_rest};
use crate::flags::{BACKWARD, FLYING, FORWARD, PENDING_ROOT, ROOT, SWIMMING};
use crate::math::{Matrix, Vec3};
use crate::matrix::transform;
use crate::x87::{fild_u32, fistp, fpatan, store, MS_TO_S};

/// The path has run out (`spline+0x20`).
pub const ENDED: u32 = 0x100;
/// The path falls to its destination under gravity.
pub const FALLS: u32 = 0x200;
/// The path carries a parabolic jump.
pub const PARABOLIC: u32 = 0x800;
/// The path flies.
pub const FLIES: u32 = 0x2000;
/// The path keeps the facing it was given.
pub const FIXED_FACING: u32 = 0x4000;
/// The curve is a Catmull-Rom spline.
pub const CATMULL_ROM: u32 = 0x4_0000;
/// The path loops.
pub const CYCLIC: u32 = 0x8_0000;
/// The path enters its loop at its first wrap.
pub const ENTER_CYCLE: u32 = 0x10_0000;
/// The path plays an animation tier once its effect starts; the low byte names it.
pub const ANIMATION: u32 = 0x20_0000;
/// The path holds the body where it is.
pub const FROZEN: u32 = 0x40_0000;
/// The path runs the body backward.
pub const BACKWARD_PATH: u32 = 0x800_0000;
/// The flags that make the curve a Catmull-Rom one (`0x98c7b0`).
const SMOOTH: u32 = CATMULL_ROM | FLIES;

/// Second-word bit (`+0x48`): a parabolic path's jump has left the ground.
pub const JUMPED: u16 = 0x80;
/// Second-word bit (`+0x48`): an animation path's tier has started.
pub const ANIMATING: u16 = 0x100;

/// The flags a plot returns with when the body does not run the path (`0x98ca27`).
const PLOTTED: u32 = 0x00c0_100f;
/// The square under which a direction is too short to normalize (`0x9ea27c`).
const SHORT: f32 = f32::from_bits(0x3480_0000);
/// The square under which a curve's velocity gives no direction (`0x9e8cd0`).
const STILL: f32 = f32::from_bits(0x38d1_b717);
/// A segment's length is summed over steps of this `t` (`0x9f1958`).
const LENGTH_STEP: f32 = f32::from_bits(0x3d4c_cccd);
/// The squared ground direction under which the facing is kept (`0xaa33e4`).
const FACING_MIN: f32 = f32::from_bits(0x3af2_5a26);
/// π (`0xaa33a4`).
const PI: f32 = f32::from_bits(0x4049_0fdb);
/// 2π (`0xb2d9f0`).
const TWO_PI: f32 = f32::from_bits(0x40c9_0fdb);
/// π/2, a bank's limit (`0x9e8d88`).
const HALF_PI: f32 = f32::from_bits(0x3fc9_0fdb);
/// `0.5` (`0x9e2ec4`).
const HALF: f32 = 0.5;
/// Seconds to ms (`0x9ea080`).
const S_TO_MS: f32 = 1000.0;

/// The Catmull-Rom basis, a row per control point (`0xac37b8`).
const BASIS: [[f32; 4]; 4] = [
    [-0.5, 1.0, -0.5, 0.0],
    [1.5, -2.5, 0.0, 1.0],
    [-1.5, 2.0, 0.5, 0.0],
    [0.5, -0.5, 0.0, 0.0],
];
/// Its first derivative, a row per control point (`0xac37f8`).
const BASIS_DER1: [[f32; 3]; 4] = [
    [-1.5, 2.0, -0.5],
    [4.5, -5.0, 0.0],
    [-4.5, 4.0, 0.5],
    [1.5, -1.0, 0.0],
];

/// The curve (`spline+0x34`): its points, of which the first and last are control points only,
/// each segment's length and the whole length.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Curve {
    /// The points (`+0x08`).
    pub points: Vec<Vec3>,
    /// Catmull-Rom rather than straight segments (`+0x1c0`).
    pub smooth: bool,
    /// Each segment's length (`+0x148`).
    pub segments: Vec<f32>,
    /// The whole length (`+0x04`).
    pub length: f32,
}

/// A frame on the curve (`0x4c43b0`): its direction, its side, its up and its position.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub a: Vec3,
    pub b: Vec3,
    pub c: Vec3,
    pub d: Vec3,
}

impl Curve {
    /// Sets the points (`0x4c3830`): with more than three, each segment's length
    /// (`0x4c41c0`) and their sum (`0x4c3c80`) are cached.
    pub fn new(points: Vec<Vec3>, smooth: bool) -> Self {
        let mut c = Self {
            points,
            smooth,
            segments: Vec::new(),
            length: 0.0,
        };
        if c.points.len() > 3 {
            let n = c.points.len() - 3;
            c.segments = (0..n).map(|s| store(c.segment_length(s))).collect();
            let mut sum = 0.0f64;
            for &l in &c.segments {
                sum += f64::from(l);
            }
            c.length = store(sum);
        }
        c
    }

    /// The segments' count, the points less the control points and one.
    fn count(&self) -> usize {
        self.points.len().saturating_sub(3)
    }

    /// The point at `seg + i` through the basis `rows` (`0x4c39d0`), each coordinate stored as
    /// it is summed.
    fn weigh(&self, seg: usize, t: f32, rows: &[[f32; 4]; 4]) -> Vec3 {
        let t = f64::from(t);
        let mut out = Vec3::default();
        for (i, r) in rows.iter().enumerate() {
            let w = ((f64::from(r[0]) * t + f64::from(r[1])) * t + f64::from(r[2])) * t
                + f64::from(r[3]);
            let p = self.points[seg + i];
            out.x = store(w * f64::from(p.x) + f64::from(out.x));
            out.y = store(f64::from(p.y) * w + f64::from(out.y));
            out.z = store(w * f64::from(p.z) + f64::from(out.z));
        }
        out
    }

    /// The velocity at `t` on segment `seg` (`0x4c3a70` with the derivative's basis).
    fn velocity(&self, seg: usize, t: f32) -> Vec3 {
        let t = f64::from(t);
        let mut out = Vec3::default();
        for (i, r) in BASIS_DER1.iter().enumerate() {
            let w = (f64::from(r[0]) * t + f64::from(r[1])) * t + f64::from(r[2]);
            let p = self.points[seg + i];
            out.x = store(w * f64::from(p.x) + f64::from(out.x));
            out.y = store(f64::from(p.y) * w + f64::from(out.y));
            out.z = store(w * f64::from(p.z) + f64::from(out.z));
        }
        out
    }

    /// The point at `t` on segment `seg` (`0x4c3fd0`): between its two inner points, straight
    /// or through the basis.
    pub fn evaluate(&self, seg: usize, t: f32) -> Vec3 {
        if self.smooth {
            return self.weigh(seg, t, &BASIS);
        }
        let (a, b) = (self.points[seg + 1], self.points[seg + 2]);
        let t = f64::from(t);
        Vec3::new(
            store((f64::from(b.x) - f64::from(a.x)) * t + f64::from(a.x)),
            store((f64::from(b.y) - f64::from(a.y)) * t + f64::from(a.y)),
            store((f64::from(b.z) - f64::from(a.z)) * t + f64::from(a.z)),
        )
    }

    /// A segment's length (`0x4c40b0`): straight, or summed over twenty chords (`0x4c3b10`).
    fn segment_length(&self, seg: usize) -> f64 {
        if !self.smooth {
            let (a, b) = (self.points[seg + 1], self.points[seg + 2]);
            let dx = f64::from(b.x) - f64::from(a.x);
            let dy = f64::from(b.y) - f64::from(a.y);
            let dz = f64::from(b.z) - f64::from(a.z);
            return (dx * dx + dz * dz + dy * dy).sqrt();
        }
        let mut step = LENGTH_STEP;
        let mut length = 0f32;
        let mut prev = self.weigh(seg, 0.0, &BASIS);
        let mut sum = 0.0;
        for _ in 0..20 {
            let cur = self.weigh(seg, step, &BASIS);
            let dx = f64::from(cur.x) - f64::from(prev.x);
            let dy = f64::from(cur.y) - f64::from(prev.y);
            let dz = f64::from(cur.z) - f64::from(prev.z);
            prev = cur;
            sum = (dz * dz + dy * dy + dx * dx).sqrt() + f64::from(length);
            length = store(sum);
            step = store(f64::from(step) + f64::from(LENGTH_STEP));
        }
        sum
    }

    /// The segment and its own `t` a share `t` of the length falls in (`0x4c3bd0`).
    fn segment_at(&self, t: f32) -> (usize, f32) {
        let count = self.count();
        if count <= 1 {
            return (0, t);
        }
        let target = f64::from(self.length) * f64::from(t);
        let mut before = 0.0f64;
        let mut seg = 0;
        while seg < count - 1 {
            let after = f64::from(self.segments[seg]) + before;
            // `0x4c3c2d`: only an ordered greater stops the walk.
            if after > target {
                break;
            }
            before = after;
            seg += 1;
        }
        (
            seg,
            store((target - before) / f64::from(self.segments[seg])),
        )
    }

    /// The point a share `t` of the length along (`0x4c3870`): the first point at or under 0, the
    /// last at or over 1, else the arclength point.
    pub fn pos(&self, t: f32) -> Vec3 {
        let tf = f64::from(t);
        // `0x4c3881`, `0x4c38a6`: only an ordered compare takes an end.
        if tf <= 0.0 {
            return self.points.first().copied().unwrap_or_default();
        }
        if tf >= 1.0 {
            return self.points.last().copied().unwrap_or_default();
        }
        let (seg, st) = self.segment_at(t);
        self.evaluate(seg, st)
    }

    /// The frame a share `t` of the length along (`0x4c3980`, `0x4c43b0`): `t` held to `[0, 1]`,
    /// the position, and the segment's chord as the direction, or on a Catmull-Rom curve its
    /// velocity when that runs within 60° of the chord; a still velocity keeps `dir`.
    pub fn frame(&self, t: f32, dir: Vec3) -> Frame {
        // `0x4c398c`: only an ordered `t < 0` takes zero; anything not under 1 takes 1.
        let t = if t < 0.0 {
            0.0
        } else if 1.0 > t {
            t
        } else {
            1.0
        };
        let (seg, st) = self.segment_at(t);
        let d = self.evaluate(seg, st);
        let (p, q) = (self.points[seg + 1], self.points[seg + 2]);
        let (dx, dy, dz) = (
            f64::from(q.x) - f64::from(p.x),
            f64::from(q.y) - f64::from(p.y),
            f64::from(q.z) - f64::from(p.z),
        );
        let mut chord = Vec3::new(store(dx), store(dy), store(dz));
        let sq = dz * dz + dy * dy + dx * dx;
        if f64::from(SHORT) < sq {
            let inv = 1.0 / sq.sqrt();
            chord = Vec3::new(store(dx * inv), store(dy * inv), store(dz * inv));
        }
        let mut a = dir;
        if !self.smooth {
            a = chord;
        } else {
            let v = self.velocity(seg, st);
            let (vx, vy, vz) = (f64::from(v.x), f64::from(v.y), f64::from(v.z));
            let s = vz * vz + vy * vy + vx * vx;
            if f64::from(STILL) < s {
                let inv = 1.0 / s.sqrt();
                let (nx, ny, nz) = (vx * inv, vy * inv, vz * inv);
                let dot =
                    nz * f64::from(chord.z) + ny * f64::from(chord.y) + nx * f64::from(chord.x);
                // `0x4c4540`: an ordered `dot < 0.5` takes the chord.
                a = if dot < f64::from(HALF) {
                    chord
                } else {
                    Vec3::new(store(nx), store(ny), store(nz))
                };
            }
        }
        let mut b = Vec3::new(-a.y, a.x, 0.0);
        let sq = f64::from(b.y) * f64::from(b.y) + f64::from(b.x) * f64::from(b.x);
        if f64::from(SHORT) < sq {
            let inv = 1.0 / sq.sqrt();
            b.x = store(inv * f64::from(b.x));
            b.y = store(inv * f64::from(b.y));
        }
        let c = Vec3::new(
            store(-(f64::from(a.z) * f64::from(b.y))),
            store(f64::from(a.z) * f64::from(b.x)),
            store(f64::from(a.x) * f64::from(b.y) - f64::from(a.y) * f64::from(b.x)),
        );
        Frame { a, b, c, d }
    }
}

/// A unit's path (`+0xbc`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    /// `+0x20`.
    pub flags: u32,
    /// `+0x24`: the time the path started, ms.
    pub start_ms: u32,
    /// `+0x28`: the ms since it started.
    pub elapsed_ms: u32,
    /// `+0x2c`: the ms it runs.
    pub duration_ms: u32,
    /// `+0x30`.
    pub id: u32,
    /// `+0x34`.
    pub curve: Curve,
    /// `+0x1f8`: where it ends.
    pub destination: Vec3,
    /// `+0x204`: the factor on its duration.
    pub duration_mod: f32,
    /// `+0x208`: the factor the next loop takes.
    pub next_duration_mod: f32,
    /// `+0x20c`: a parabolic path's vertical acceleration.
    pub vertical_acceleration: f32,
    /// `+0x210`: the ms its vertical effect or animation starts at.
    pub effect_start_ms: u32,
    /// `+0x10`: what the body faces when the path runs out, its flag in [`Self::flags`].
    pub facing: FinalFacing,
}

/// What a path's end faces (`spline+0x10`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FinalFacing {
    #[default]
    None,
    /// A point, flag `0x8000` (`0x6e9640`).
    Point(Vec3),
    /// An object, flag `0x10000` (`0x6e9670`).
    Target(u64),
    /// An angle, flag `0x20000` (`0x6e96a0`).
    Angle(f32),
}

/// The final facing's flags (`0x6e9640`, `0x6e9670`, `0x6e96a0`).
const FACES: u32 = 0x3_8000;
/// The flags with which a monster move takes no path and its end is forced (`0x6eb688`,
/// `0x6f11e9`).
pub const SNAPS: u32 = 0x180_0000;
/// The flag that turns a root into a pending one on a snap (`0x9873a0`).
const SNAP_UNROOTS: u32 = 0x100_0000;

impl Path {
    /// An empty path ended at `destination` (`0x9870f0`).
    pub fn at(destination: Vec3) -> Self {
        Self {
            destination,
            ..Self::default()
        }
    }

    /// Carries the path into another frame with its block (`0x98b770`): its points and its end
    /// through `m`, the facing at its end turned by `angle`. The binary leaves the end
    /// (`+0x1f8`) in the old frame and turns an end point's x as an angle (`0x98b7af`), which
    /// would stop the body off its path.
    pub fn change_frame(&mut self, b: &mut MoveBlock, m: &Matrix, angle: f32) {
        let points = self.curve.points.iter().map(|&p| transform(p, m)).collect();
        self.curve = Curve::new(points, self.curve.smooth);
        self.destination = transform(self.destination, m);
        self.facing = match self.facing {
            FinalFacing::Point(p) => FinalFacing::Point(transform(p, m)),
            FinalFacing::Angle(a) => FinalFacing::Angle(crate::verbs::normalize_angle(a + angle)),
            other => other,
        };
        self.sync(b);
    }

    /// The fields the block's fall math reads.
    pub fn mirror(&self) -> SplineFall {
        SplineFall {
            flags: self.flags,
            time_ms: self.duration_ms,
            effect_start_ms: self.effect_start_ms,
            vertical_acceleration: self.vertical_acceleration,
            fall_time_ms: self.elapsed_ms,
            position: self.destination,
        }
    }

    /// Puts the block's copy of the path's fields and length in step with it.
    pub fn sync(&self, b: &mut MoveBlock) {
        b.spline = Some(self.mirror());
        b.spline_length = self.curve.length;
    }

    /// Starts the path on `points` at `time` (`0x98c770`): its clock, curve and factors; the
    /// body starts moving, a root waits while it falls or jumps, and a falling path ends flight
    /// and starts a fall.
    pub fn start(
        &mut self,
        b: &mut MoveBlock,
        time: u32,
        points: Vec<Vec3>,
        duration_ms: u32,
        flags: u32,
        id: u32,
    ) {
        self.flags = flags;
        self.start_ms = time;
        self.elapsed_ms = 0;
        self.duration_ms = duration_ms;
        self.curve = Curve::new(points, flags & SMOOTH != 0);
        self.id = id;
        self.next_duration_mod = 1.0;
        self.duration_mod = 1.0;
        self.sync(b);
        b.start_move(flags & BACKWARD_PATH == 0, true);
        if b.flags & ROOT != 0 && self.flags & (FALLS | PARABOLIC) != 0 {
            b.flags = (b.flags & !ROOT) | PENDING_ROOT;
        }
        if self.flags & FALLS != 0 {
            if b.flags & FLYING != 0 {
                b.stop_flying();
            }
            // `0x988370` refuses while the path falls, so this sets nothing.
            b.start_falling(0.0);
        }
        self.effect_start_ms = 0;
        self.vertical_acceleration = 0.0;
        self.sync(b);
    }

    /// Restarts a looping path on its loop at `time` (`0x98c940`): the first point drops and
    /// the loop's last segment leads into it.
    fn enter_loop(&mut self, b: &mut MoveBlock, time: u32) {
        let n = self.curve.points.len();
        if n < 4 {
            return;
        }
        let mut points = self.curve.points[1..].to_vec();
        points[0] = self.curve.points[n - 3];
        let (duration, flags, id) = (self.duration_ms, self.flags, self.id);
        self.start(b, time, points, duration, flags, id);
    }

    /// Where the path puts the body at `time` (`0x98ca00`), its facing, direction and pitch
    /// written to the block; `None` when the body is not on it and nothing else moves it.
    pub fn plot(&mut self, b: &mut MoveBlock, time: u32) -> Option<Vec3> {
        let r = self.plot_inner(b, time);
        self.sync(b);
        r
    }

    fn plot_inner(&mut self, b: &mut MoveBlock, time: u32) -> Option<Vec3> {
        let mut out = b.position;
        if b.flags & (FORWARD | BACKWARD) == 0 {
            return (b.flags & PLOTTED != 0).then_some(out);
        }
        if self.flags & FROZEN != 0 {
            return Some(out);
        }
        self.elapsed_ms = time.wrapping_sub(self.start_ms);
        // `0x98ca86`: the factored duration rounds half up by a chop.
        let mut duration = (fild_u32(self.duration_ms) * f64::from(self.duration_mod)
            + f64::from(HALF))
        .trunc() as i64 as u32;
        let t = if duration == 0 {
            self.flags |= ENDED;
            1.0
        } else if (self.elapsed_ms as i32) < 0 {
            0.0
        } else if self.elapsed_ms < duration {
            f64::from(self.elapsed_ms as i32) / fild_u32(duration)
        } else if self.flags & CYCLIC == 0 {
            self.flags |= ENDED;
            1.0
        } else {
            self.elapsed_ms = self.elapsed_ms.wrapping_sub(duration);
            self.start_ms = time.wrapping_sub(self.elapsed_ms);
            if self.flags & ENTER_CYCLE != 0 {
                self.enter_loop(b, self.start_ms);
                self.flags &= !ENTER_CYCLE;
            }
            self.duration_mod = self.next_duration_mod;
            self.next_duration_mod = 1.0;
            // `0x48bcf0`: the stored product plus a half, chopped.
            let m = store(fild_u32(self.duration_ms) * f64::from(self.duration_mod));
            duration = (f64::from(m) + f64::from(HALF)).trunc() as i64 as u32;
            if duration != 0 {
                f64::from(self.elapsed_ms as i32) / fild_u32(duration)
            } else {
                1.0
            }
        };
        let f = self.curve.frame(store(t), b.move_dir);
        // `0x98cbd8`: a fixed-facing or falling path keeps the facing.
        if self.flags & (FIXED_FACING | FALLS) == 0 {
            let (a0, a1) = (f64::from(f.a.x), f64::from(f.a.y));
            if a0 * a0 + a1 * a1 > f64::from(FACING_MIN) {
                b.facing = fpatan(f.a.y, f.a.x);
            }
        }
        if self.flags & BACKWARD_PATH != 0 {
            b.facing = store(f64::from(b.facing) - f64::from(PI));
        }
        if 0.0 > b.facing {
            b.facing = store(f64::from(TWO_PI) + f64::from(b.facing));
        }
        b.move_dir = f.a;
        if b.flags & (SWIMMING | FLYING) != 0 {
            b.pitch = store(f64::from(f.a.z).asin());
        } else if self.flags & FLIES != 0 {
            b.floor_normal = self.bank(b, duration, f.c);
        }
        out = f.d;
        if self.flags & ANIMATION != 0 {
            if b.flags2 & ANIMATING == 0 && self.elapsed_ms > self.effect_start_ms {
                b.flags2 |= ANIMATING;
            }
        } else if self.flags & PARABOLIC != 0 {
            if self.elapsed_ms > self.effect_start_ms && b.flags2 & JUMPED == 0 {
                b.fall_start_z = b.position.z;
                b.flags2 |= JUMPED;
            }
            let z = self.height(b, self.elapsed_ms, out.z);
            out.z = store(z);
            if z > f64::from(b.fall_start_z) {
                b.fall_start_z = b.position.z;
            }
        } else if self.flags & FALLS != 0 {
            let z = store(self.height(b, self.elapsed_ms, out.z));
            out.z = z;
            if (f64::from(z) - f64::from(self.destination.z)).abs() < f64::from(SHORT) {
                let d = store(f64::from(b.fall_start_z) - f64::from(z));
                let ms = store(time_to_drop_from_rest(d, false) * f64::from(S_TO_MS));
                let ms = fistp(f64::from(ms));
                if self.elapsed_ms as i32 > ms {
                    self.elapsed_ms = ms as u32;
                }
                self.flags |= ENDED;
            }
        }
        Some(out)
    }

    /// A flying path's bank (`0x98cc82`-`0x98ce10`): the curve frame's up turned about the body's
    /// direction by twice the signed ground angle from it to where the path is a second on, held
    /// to ±π/2.
    fn bank(&self, b: &MoveBlock, duration: u32, up: Vec3) -> Vec3 {
        let mut t = if duration == 0 {
            1.0
        } else {
            f64::from(self.elapsed_ms.wrapping_add(1000) as i32) / fild_u32(duration)
        };
        // `0x98ccc2`: a looping path wraps a share past its end.
        if self.flags & CYCLIC != 0 && t > 1.0 {
            t -= 1.0;
        }
        let ahead = self.curve.pos(store(t.clamp(0.0, 1.0)));
        let p = b.position;
        let dir = flat_unit(f64::from(b.move_dir.x), f64::from(b.move_dir.y));
        let to = flat_unit(
            f64::from(store(f64::from(ahead.x) - f64::from(p.x))),
            f64::from(store(f64::from(ahead.y) - f64::from(p.y))),
        );
        let dot = store(dir.1 * to.1 + to.0 * dir.0).clamp(-1.0, 1.0);
        let cross = to.1 * dir.0 - dir.1 * to.0;
        let a = f64::from(dot).acos();
        // `0x98cd9f`: a turn to the right, or an unordered one, keeps the sign.
        let a = if cross < 0.0 || cross.is_nan() { a } else { -a };
        let angle = store((a + a).clamp(-f64::from(HALF_PI), f64::from(HALF_PI)));
        rotate(b.move_dir, angle, up)
    }

    /// The height the path holds the body at `time` ms in, from the curve's `z` (`0x987d20`):
    /// a parabolic path's arc over its effect, a falling path's drop from the fall's start
    /// down to its destination.
    pub fn height(&self, b: &MoveBlock, time: u32, z: f32) -> f64 {
        if time == 0 || time >= self.duration_ms {
            return f64::from(z);
        }
        let k = f64::from(MS_TO_S);
        if self.flags & PARABOLIC != 0 {
            if time <= self.effect_start_ms {
                return f64::from(z);
            }
            let ek = fild_u32(self.effect_start_ms) * k;
            let e = fild_u32(time) * k - ek;
            let f = k * fild_u32(self.duration_ms) - ek;
            let a = f64::from(self.vertical_acceleration);
            let rise = f * a * f64::from(HALF) * e;
            return rise - f64::from(HALF) * (e * (a * e)) + f64::from(z);
        }
        if self.flags & FALLS != 0 {
            let h = f64::from(b.fall_start_z) - drop_after(store(fild_u32(time) * k), false, 0.0);
            // `0x987e0d`: only an ordered greater keeps the drop.
            return if h > f64::from(self.destination.z) {
                h
            } else {
                f64::from(self.destination.z)
            };
        }
        f64::from(z)
    }

    /// Whether the path has run out by `time`, as its plot finds it: stopped or ended, a factored
    /// duration of zero (`0x98ca95`), or past that duration and not looping (`0x98cab6`,
    /// `0x98cabe`).
    pub fn runs_out_by(&self, time: u32) -> bool {
        if !self.live() || self.flags & ENDED != 0 {
            return true;
        }
        let duration = (fild_u32(self.duration_ms) * f64::from(self.duration_mod) + f64::from(HALF))
            .trunc() as i64 as u32;
        let elapsed = time.wrapping_sub(self.start_ms);
        duration == 0 || ((elapsed as i32) >= 0 && elapsed >= duration && self.flags & CYCLIC == 0)
    }

    /// Whether the path still runs (`0x4f5240`).
    pub fn live(&self) -> bool {
        self.flags & SPLINE_DONE == 0
    }

    /// Sets what the body faces at the end (`0x6e9640`, `0x6e9670`, `0x6e96a0`).
    pub fn set_facing(&mut self, b: &mut MoveBlock, facing: FinalFacing) {
        self.flags |= match facing {
            FinalFacing::None => 0,
            FinalFacing::Point(_) => 0x8000,
            FinalFacing::Target(_) => 0x1_0000,
            FinalFacing::Angle(_) => 0x2_0000,
        };
        self.facing = facing;
        self.sync(b);
    }

    /// A parabolic path's arc (`0x6e96c0`): with no effect delay the jump leaves the ground at
    /// once, which the unit's jump event follows; whether it did.
    pub fn set_parabolic(&mut self, b: &mut MoveBlock, acceleration: f32, effect_ms: u32) -> bool {
        self.vertical_acceleration = acceleration;
        self.effect_start_ms = effect_ms;
        self.sync(b);
        if effect_ms != 0 {
            b.flags2 &= !JUMPED;
            return false;
        }
        b.flags2 |= JUMPED;
        true
    }

    /// An animation path's tier (`0x6e9780`): the tier in the flags' low byte from `effect_ms`;
    /// whether the tier starts at once, its step bit already set (`0x6e97b8`).
    pub fn set_animation(&mut self, b: &mut MoveBlock, tier: u8, effect_ms: u32) -> bool {
        self.flags = (self.flags & !0xff) | u32::from(tier);
        self.effect_start_ms = effect_ms;
        self.sync(b);
        if effect_ms == 0 {
            b.flags2 |= ANIMATING;
        }
        effect_ms == 0
    }

    /// Ends the path for a unit the client does not move (`0x6eae70`): it is done, a falling or
    /// parabolic path's fall ends and the jump bit clears. Whether a parabolic path landed.
    pub fn stop(&mut self, b: &mut MoveBlock) -> bool {
        self.flags |= SPLINE_DONE;
        self.sync(b);
        if self.flags & (FALLS | PARABOLIC) != 0 {
            b.stop_falling();
        }
        b.flags2 &= !JUMPED;
        self.flags & PARABOLIC != 0
    }

    /// Ends a path where it is told to (`0x6f11b0` after its flush): the path is emptied with
    /// its end at `end` and id `id`, the body is put there when 3 yd off or the flags force it,
    /// and the ended path stops ([`Self::stop`]). Whether a parabolic path landed.
    pub fn snap(&mut self, b: &mut MoveBlock, end: Vec3, id: u32, flags: u32) -> bool {
        // `0x9870f0`: only the flags and the end are reset.
        self.flags = 0;
        self.destination = end;
        // `0x9873a0`: the unrooting flag puts a root off until a landing.
        if flags & SNAP_UNROOTS != 0 && b.flags & ROOT != 0 {
            b.flags = (b.flags & !ROOT) | PENDING_ROOT;
        }
        self.id = id;
        self.curve = Curve::default();
        self.sync(b);
        b.put_on_spline(end, flags & SNAPS != 0);
        self.elapsed_ms = self.duration_ms;
        self.flags |= ENDED;
        self.stop(b)
    }

    /// The spline's root (`0x6eb9d0` before the list): the body tries the root and an existing
    /// path ends at its end.
    pub fn root(path: Option<&mut Self>, b: &mut MoveBlock) {
        b.try_root();
        if let Some(p) = path {
            p.sync(b);
            b.put_on_spline(p.destination, false);
            p.elapsed_ms = p.duration_ms;
            p.flags |= ENDED;
            p.sync(b);
        }
    }

    /// A path that ran out while the body moved on it (`0x6eb0b0`'s first branch): the move
    /// stops, the body is put on its end, faces as the path says (`target` gives an object's
    /// position) and the path stops. `None` when the path has not run out; else whether a
    /// parabolic path landed.
    pub fn finish(
        &mut self,
        b: &mut MoveBlock,
        target: impl FnOnce(u64) -> Option<Vec3>,
    ) -> Option<bool> {
        if !self.live() || b.flags & (FORWARD | BACKWARD) == 0 || self.flags & ENDED == 0 {
            return None;
        }
        b.force_stop_move();
        self.sync(b);
        b.put_on_spline(self.destination, false);
        match self.facing {
            _ if self.flags & FACES == 0 => {}
            FinalFacing::Angle(a) if self.flags & 0x2_0000 != 0 => b.facing = a,
            FinalFacing::Target(g) if self.flags & 0x1_0000 != 0 => {
                if let Some(t) = target(g) {
                    b.set_facing(facing_to(b.position, t), 0.0);
                }
            }
            FinalFacing::Point(t) if self.flags & 0x8000 != 0 => {
                b.facing = facing_to(b.position, t);
            }
            _ => {}
        }
        Some(self.stop(b))
    }
}

/// The facing from `from` toward `to` on the ground (`0x4f5130`), in `(−π, π]`: a step under
/// `2^-22` across x faces up or down y by its sign, one across y alone faces along x.
pub fn facing_to(from: Vec3, to: Vec3) -> f32 {
    let dx = f64::from(to.x) - f64::from(from.x);
    let dy = f64::from(to.y) - f64::from(from.y);
    let eps = f64::from(SHORT_STEP);
    // `0x4f5153`: only an ordered |dx| under the step faces along y, a NaN y upward.
    if dx.abs() < eps {
        return store(f64::from(if dy < 0.0 { 1.5 } else { HALF }) * f64::from(PI));
    }
    // `0x4f518b`: an ordered |dy| under the step faces along x.
    if dy.abs() < eps {
        return if from.x > to.x { PI } else { 0.0 };
    }
    store(dy.atan2(dx))
}

/// The step under which a direction's component is none (`0x9ea27c`).
const SHORT_STEP: f32 = f32::from_bits(0x3480_0000);

/// A ground vector made unit length when longer than [`SHORT`] (`0x48b820`), stored.
fn flat_unit(x: f64, y: f64) -> (f64, f64) {
    let sq = y * y + x * x;
    if f64::from(SHORT) < sq {
        let inv = 1.0 / sq.sqrt();
        (f64::from(store(x * inv)), f64::from(store(inv * y)))
    } else {
        (x, y)
    }
}

/// `v` as a row vector (`0x5fed20`) through the rotation by `angle` about `axis`, made unit length
/// (`0x4c5820`).
fn rotate(axis: Vec3, angle: f32, v: Vec3) -> Vec3 {
    let (x, y, z) = (f64::from(axis.x), f64::from(axis.y), f64::from(axis.z));
    let inv = 1.0 / ((z * z + y * y) + x * x).sqrt();
    let (x, y, z) = (
        f64::from(store(x * inv)),
        f64::from(store(y * inv)),
        f64::from(store(inv * z)),
    );
    let (s, c) = crate::x87::fsincos(angle);
    let (s, c) = (f64::from(s), f64::from(c));
    let xy = f64::from(store(y * x));
    let yz = f64::from(store(z * y));
    let xz = f64::from(store(z * x));
    let sz = f64::from(store(s * z));
    let t = 1.0 - c;
    let txy = f64::from(store(xy * t));
    let txz = f64::from(store(xz * t));
    let m = [
        [
            store(x * x * t + c),
            store(xy * t + sz),
            store(xz * t - s * y),
        ],
        [store(txy - sz), store(y * y * t + c), store(t * yz + s * x)],
        [
            store(txz + s * y),
            store(t * yz - s * x),
            store(c + z * z * t),
        ],
    ];
    let m = m.map(|r| r.map(f64::from));
    let (vx, vy, vz) = (f64::from(v.x), f64::from(v.y), f64::from(v.z));
    Vec3::new(
        store(m[1][0] * vy + m[2][0] * vz + vx * m[0][0]),
        store(m[1][1] * vy + m[0][1] * vx + m[2][1] * vz),
        store(m[1][2] * vy + m[0][2] * vx + m[2][2] * vz),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(n: usize) -> Vec<Vec3> {
        (0..n)
            .map(|i| Vec3::new(i as f32 * 2.0, 0.0, 0.0))
            .collect()
    }

    #[test]
    fn a_straight_curve_measures_its_segments_between_the_control_points() {
        let c = Curve::new(line(5), false);
        assert_eq!(c.segments, vec![2.0, 2.0]);
        assert_eq!(c.length, 4.0);
        assert_eq!(c.evaluate(1, 0.5), Vec3::new(5.0, 0.0, 0.0));
    }

    #[test]
    fn three_points_cache_no_length() {
        let c = Curve::new(line(3), true);
        assert!(c.segments.is_empty());
        assert_eq!(c.length, 0.0);
    }

    #[test]
    fn a_catmull_rom_curve_through_evenly_spaced_points_is_the_line() {
        let c = Curve::new(line(6), true);
        for s in &c.segments {
            assert!((s - 2.0).abs() < 1e-5, "{s}");
        }
        assert_eq!(c.evaluate(0, 0.0), Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(c.evaluate(0, 0.5), Vec3::new(3.0, 0.0, 0.0));
        assert_eq!(c.evaluate(2, 1.0), Vec3::new(8.0, 0.0, 0.0));
    }

    #[test]
    fn the_share_of_the_length_picks_the_segment_and_its_t() {
        let c = Curve::new(line(6), false);
        assert_eq!(c.segment_at(0.0), (0, 0.0));
        assert_eq!(c.segment_at(0.5), (1, 0.5));
        assert_eq!(c.segment_at(1.0), (2, 1.0));
    }

    #[test]
    fn the_frame_holds_t_to_the_curve_and_takes_the_chord() {
        let c = Curve::new(line(5), false);
        let f = c.frame(-1.0, Vec3::default());
        assert_eq!(f.d, Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(f.a, Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(f.b, Vec3::new(-0.0, 1.0, 0.0));
        assert_eq!(
            c.frame(f32::NAN, Vec3::default()).d,
            Vec3::new(6.0, 0.0, 0.0)
        );
    }

    #[test]
    fn a_still_catmull_rom_velocity_keeps_the_direction_given() {
        let p = Vec3::new(1.0, 1.0, 1.0);
        let c = Curve::new(vec![p; 4], true);
        let dir = Vec3::new(0.0, 1.0, 0.0);
        assert_eq!(c.frame(0.5, dir).a, dir);
    }

    fn running(points: Vec<Vec3>, duration: u32, flags: u32) -> (Path, MoveBlock) {
        let mut b = MoveBlock {
            run_speed: 7.0,
            ..MoveBlock::default()
        };
        let mut p = Path::default();
        p.start(&mut b, 1000, points, duration, flags, 1);
        (p, b)
    }

    #[test]
    fn a_path_starts_the_body_forward_and_runs_its_clock_from_the_start() {
        let (mut p, mut b) = running(line(5), 1000, 0);
        assert_eq!(b.flags & FORWARD, FORWARD);
        assert_eq!(p.plot(&mut b, 1500), Some(Vec3::new(4.0, 0.0, 0.0)));
        assert_eq!(p.elapsed_ms, 500);
        assert_eq!(b.facing, 0.0);
        assert_eq!(b.spline.unwrap().fall_time_ms, 500);
        assert_eq!(p.plot(&mut b, 2500), Some(Vec3::new(6.0, 0.0, 0.0)));
        assert_eq!(p.flags & ENDED, ENDED);
    }

    #[test]
    fn a_backward_path_faces_away_from_its_direction() {
        let (mut p, mut b) = running(line(5), 1000, BACKWARD_PATH);
        assert_eq!(b.flags & BACKWARD, BACKWARD);
        p.plot(&mut b, 1500);
        assert_eq!(b.facing, store(f64::from(TWO_PI) + f64::from(-PI)));
    }

    #[test]
    fn a_body_not_moving_stays_where_it_is() {
        let (mut p, mut b) = running(line(5), 1000, 0);
        b.flags &= !FORWARD;
        b.position = Vec3::new(9.0, 9.0, 9.0);
        assert_eq!(p.plot(&mut b, 1500), None);
        b.flags |= crate::flags::STRAFE_LEFT;
        assert_eq!(p.plot(&mut b, 1500), Some(Vec3::new(9.0, 9.0, 9.0)));
    }

    #[test]
    fn a_loop_wraps_its_clock() {
        let (mut p, mut b) = running(line(5), 1000, CYCLIC);
        assert_eq!(p.plot(&mut b, 2250), Some(Vec3::new(3.0, 0.0, 0.0)));
        assert_eq!(p.start_ms, 2000);
        assert_eq!(p.elapsed_ms, 250);
        assert_eq!(p.flags & ENDED, 0);
    }

    #[test]
    fn entering_a_loop_restarts_on_the_loop_points() {
        let pts = line(6);
        let (mut p, mut b) = running(pts.clone(), 1000, CYCLIC | ENTER_CYCLE);
        p.plot(&mut b, 2250);
        assert_eq!(p.curve.points[0], pts[3]);
        assert_eq!(p.curve.points[1..], pts[2..]);
        assert_eq!(p.flags & ENTER_CYCLE, 0);
        assert_eq!(p.start_ms, 2000);
        assert_eq!(p.elapsed_ms, 0);
    }

    #[test]
    fn a_frozen_path_holds_the_body() {
        let (mut p, mut b) = running(line(5), 1000, FROZEN);
        b.position = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(p.plot(&mut b, 1500), Some(Vec3::new(1.0, 2.0, 3.0)));
        assert_eq!(p.elapsed_ms, 0);
    }

    #[test]
    fn a_falling_path_starts_no_fall_of_its_own() {
        let (_, b) = running(line(5), 1000, FALLS);
        assert_eq!(b.flags & crate::flags::FALLING, 0);
    }

    #[test]
    fn a_falling_path_drops_to_its_destination_and_ends() {
        let pts = vec![Vec3::new(0.0, 0.0, 10.0); 4];
        let (mut p, mut b) = running(pts, 5000, FALLS);
        p.destination = Vec3::new(0.0, 0.0, 0.0);
        b.fall_start_z = 10.0;
        let z = p.plot(&mut b, 1500).unwrap().z;
        assert_eq!(
            f64::from(z),
            f64::from(store(
                10.0 - drop_after(store(500.0 * f64::from(MS_TO_S)), false, 0.0)
            ))
        );
        assert_eq!(p.flags & ENDED, 0);
        assert_eq!(p.plot(&mut b, 4500).unwrap().z, 0.0);
        assert_eq!(p.flags & ENDED, ENDED);
        let fall = fistp(f64::from(store(
            time_to_drop_from_rest(10.0, false) * 1000.0,
        )));
        assert_eq!(p.elapsed_ms, fall as u32);
    }

    #[test]
    fn a_parabolic_path_arcs_over_its_effect_and_lifts_the_fall_start() {
        let (mut p, mut b) = running(line(5), 1000, PARABOLIC);
        p.vertical_acceleration = 20.0;
        p.effect_start_ms = 200;
        assert_eq!(p.plot(&mut b, 1100).unwrap().z, 0.0);
        assert_eq!(b.flags2 & JUMPED, 0);
        b.position.z = 1.0;
        let z = p.plot(&mut b, 1600).unwrap().z;
        assert_eq!(b.flags2 & JUMPED, JUMPED);
        let k = f64::from(MS_TO_S);
        let (e, f) = (600.0 * k - 200.0 * k, k * 1000.0 - 200.0 * k);
        assert_eq!(z, store(f * 20.0 * 0.5 * e - 0.5 * (e * (20.0 * e))));
        assert_eq!(b.fall_start_z, 1.0);
    }

    #[test]
    fn an_animation_path_starts_its_tier_after_its_effect_start() {
        let (mut p, mut b) = running(line(5), 1000, ANIMATION | 3);
        p.effect_start_ms = 300;
        p.plot(&mut b, 1300);
        assert_eq!(b.flags2 & ANIMATING, 0);
        p.plot(&mut b, 1301);
        assert_eq!(b.flags2 & ANIMATING, ANIMATING);
    }

    /// A tier set with no effect delay starts at once, so the step never starts it again
    /// (`0x6e97b8`).
    #[test]
    fn an_animation_with_no_delay_starts_its_tier_when_set() {
        let (mut p, mut b) = running(line(5), 1000, ANIMATION);
        assert!(!p.set_animation(&mut b, 3, 200));
        assert_eq!(b.flags2 & ANIMATING, 0);
        assert!(p.set_animation(&mut b, 3, 0));
        assert_eq!(b.flags2 & ANIMATING, ANIMATING);
        assert_eq!(p.flags & 0xff, 3);
    }

    #[test]
    fn a_path_that_ran_out_stops_the_body_on_its_end_facing_its_angle() {
        let (mut p, mut b) = running(line(5), 1000, 0);
        p.set_facing(&mut b, FinalFacing::Angle(1.0));
        b.position = Vec3::new(5.9, 0.0, 0.0);
        assert_eq!(p.finish(&mut b, |_| None), None, "still running");
        p.plot(&mut b, 2500);
        assert_eq!(p.finish(&mut b, |_| None), Some(false));
        assert_eq!(b.flags & FORWARD, 0);
        assert_eq!(b.facing, 1.0);
        assert!(!p.live());
        assert_eq!(b.live_spline(), None);
    }

    #[test]
    fn a_snap_puts_the_body_on_a_far_end_and_leaves_a_near_one() {
        let (mut p, mut b) = running(line(5), 1000, 0);
        p.snap(&mut b, Vec3::new(1.0, 0.0, 0.0), 7, 0);
        assert_eq!(b.position, Vec3::default(), "under 3 yd the body stays");
        assert_eq!((p.id, p.live()), (7, false));
        p.snap(&mut b, Vec3::new(4.0, 0.0, 0.0), 8, 0);
        assert_eq!(b.position, Vec3::new(4.0, 0.0, 0.0));
        p.snap(&mut b, Vec3::new(4.5, 0.0, 0.0), 9, SNAPS);
        assert_eq!(b.position, Vec3::new(4.5, 0.0, 0.0), "forced");
    }

    #[test]
    fn a_spline_root_roots_the_body_and_ends_the_path() {
        let (mut p, mut b) = running(line(5), 1000, 0);
        Path::root(Some(&mut p), &mut b);
        assert_eq!(b.flags & (ROOT | FORWARD), ROOT);
        assert_eq!(p.flags & ENDED, ENDED);
        assert_eq!(p.elapsed_ms, p.duration_ms);
    }

    #[test]
    fn the_facing_to_a_point_takes_its_bearing_and_the_axes_by_hand() {
        let o = Vec3::default();
        assert_eq!(
            facing_to(o, Vec3::new(0.0, 1.0, 0.0)),
            store(0.5 * f64::from(PI))
        );
        assert_eq!(
            facing_to(o, Vec3::new(0.0, -1.0, 0.0)),
            store(1.5 * f64::from(PI))
        );
        assert_eq!(facing_to(o, Vec3::new(-1.0, 0.0, 0.0)), PI);
        assert_eq!(
            facing_to(o, Vec3::new(-1.0, -1.0, 0.0)),
            store((-1.0f64).atan2(-1.0))
        );
    }

    /// A flying path banks the floor normal into the turn ahead (`0x98cc82`), stays level on a
    /// straight run, and a flyer pitches instead.
    #[test]
    fn a_flying_path_banks_into_its_turn() {
        let (mut p, mut b) = running(line(8), 4000, FLIES);
        let at = p.plot(&mut b, 2000).unwrap();
        b.position = at;
        p.plot(&mut b, 2100);
        assert_eq!(b.floor_normal, Vec3::new(0.0, 0.0, 1.0), "straight: level");
        // East, then a left turn to the north.
        let pts = vec![
            Vec3::new(-10.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(10.0, 0.0, 0.0),
            Vec3::new(20.0, 0.0, 0.0),
            Vec3::new(20.0, 10.0, 0.0),
            Vec3::new(20.0, 20.0, 0.0),
            Vec3::new(20.0, 30.0, 0.0),
        ];
        let (mut p, mut b) = running(pts.clone(), 4000, FLIES);
        b.position = p.plot(&mut b, 2400).unwrap();
        p.plot(&mut b, 2500);
        let n = b.floor_normal;
        assert!(n.y > 0.1 && n.z > 0.0, "leans left into the turn, {n:?}");
        assert!((f64::from(n.x).hypot(f64::from(n.y)).hypot(f64::from(n.z)) - 1.0).abs() < 1e-5);
        let (mut p, mut b) = running(pts, 4000, FLIES);
        b.flags |= FLYING;
        b.position = p.plot(&mut b, 2400).unwrap();
        p.plot(&mut b, 2500);
        assert_eq!(b.floor_normal, Vec3::default(), "a flyer pitches, no bank");
    }

    /// A climbing flying path with no turn keeps its curve frame's up, tipped back off straight up
    /// (`0x98cdf7` turns the frame's up).
    #[test]
    fn a_climbing_flying_path_banks_its_frame_up() {
        let pts: Vec<Vec3> = (0..8)
            .map(|i| Vec3::new(i as f32 * 2.0, 0.0, i as f32 * 2.0))
            .collect();
        let (mut p, mut b) = running(pts, 4000, FLIES);
        b.position = p.plot(&mut b, 2000).unwrap();
        p.plot(&mut b, 2100);
        let n = b.floor_normal;
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!(
            (n.x + h).abs() < 1e-6 && n.y.abs() < 1e-6 && (n.z - h).abs() < 1e-6,
            "{n:?}"
        );
    }

    /// The facing follows a flying path's curve, and a falling or fixed-facing path keeps it
    /// (`0x98cbd8`).
    #[test]
    fn a_flying_path_turns_the_body_and_a_falling_one_does_not() {
        let pts: Vec<Vec3> = (0..5).map(|i| Vec3::new(0.0, i as f32, 0.0)).collect();
        let (mut p, mut b) = running(pts.clone(), 1000, FLIES);
        p.plot(&mut b, 1500);
        assert!((b.facing - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        let (mut p, mut b) = running(pts, 1000, FALLS);
        p.plot(&mut b, 1500);
        assert_eq!(b.facing, 0.0);
    }

    #[test]
    fn a_swimming_body_pitches_along_the_path() {
        let pts: Vec<Vec3> = (0..5).map(|i| Vec3::new(i as f32, 0.0, i as f32)).collect();
        let (mut p, mut b) = running(pts, 1000, 0);
        b.flags |= SWIMMING;
        p.plot(&mut b, 1500);
        let a = b.move_dir;
        assert_eq!(b.pitch, store(f64::from(a.z).asin()));
        assert!(b.pitch > 0.7);
    }
}
