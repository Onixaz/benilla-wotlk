//! A falling body's move: each step sweeps the body along the fall, lands it on a floor it can
//! stand on, stops it under a ceiling a rising jump meets, or pushes it sideways off a face it
//! falls past, until the slice's time is spent.

use crate::block::MoveBlock;
use crate::facet::{has_level_plane, supports, LENGTH_EPSILON};
use crate::fall::{latch_far_fall, peak_time, time_to_drop};
use crate::flags::{FALLING, FALLING_FAR, MOVING};
use crate::math::{Vec2, Vec3};
use crate::resolve::Resolve;
use crate::x87::{fistp, ms_to_s, store};

/// `2^-22`: a step this short is no step (`0x9ea27c`).
const TINY: f32 = f32::from_bits(0x3480_0000);
/// `0.0005` s: a step that took no longer stalls (`0xa25098`).
const STALL_TIME: f32 = f32::from_bits(0x3a03_126f);
/// How far sideways a fall may carry the body per yard it drops (`0xa37f84`, `1.1866661`).
const SPREAD: f32 = f32::from_bits(0x3f97_e4ad);
/// Ms per second (`0x9ea080`).
const MS_PER_S: f32 = 1000.0;
/// Stalled steps a fall takes before it drops straight down, then stops.
const STALLS: u32 = 5;

/// Whether a rising body that meets something has met it on the way up (`0x75e040`): always with
/// `force`; never for a fall that started level or downward; on the way up when `time_fallen +
/// elapsed` is still short of the peak, never once `time_fallen` is past it, and between the two
/// when the sideways move `mv` is shorter than what the current speed covers until the peak.
pub fn meets_rising(b: &MoveBlock, time_fallen: f32, elapsed: f32, mv: Vec3, force: bool) -> bool {
    if force {
        return true;
    }
    let v = f64::from(b.fall_velocity);
    // `0x75e056`: only a start strictly upward, or NaN, goes on.
    if !(v < 0.0 || v.is_nan()) {
        return false;
    }
    let peak = peak_time(b);
    let tf = f64::from(time_fallen);
    // `0x75e06c`: strictly short of the peak at the step's end.
    if f64::from(elapsed) + tf < peak {
        return true;
    }
    // `0x75e083`: strictly past the peak at its start.
    if tf > peak {
        return false;
    }
    let reach = (peak - tf) * f64::from(b.current_speed);
    let (x, y) = (f64::from(mv.x), f64::from(mv.y));
    y * y + x * x < reach * reach
}

/// The seconds a fall step that met something took (`0x75eb00`): the time the fall takes to drop
/// the step's height (`0x988280`, on the way up when [`meets_rising`]), less `time_fallen`,
/// capped at `elapsed`. A step whose height the fall had already dropped takes none and moves
/// nothing; a sideways move longer than the time allows at `speed` is cut to it, and `distance`
/// to the cut move's length.
pub fn step_time(
    b: &MoveBlock,
    elapsed: f32,
    time_fallen: f32,
    mv: &mut Vec3,
    distance: &mut f32,
    force: bool,
    speed: f32,
) -> f64 {
    let upward = meets_rising(b, time_fallen, elapsed, *mv, force);
    let mut move_time = 0.0f32;
    // `0x75eb3d`: only a speed strictly over `2^-20` moves sideways.
    if f64::from(LENGTH_EPSILON) < f64::from(speed) {
        let (x, y) = (f64::from(mv.x), f64::from(mv.y));
        move_time = store((y * y + x * x).sqrt() / f64::from(speed) * f64::from(elapsed));
    }
    let drop = store((f64::from(b.fall_start_z) - f64::from(b.position.z)) - f64::from(mv.z));
    let fall_time = time_to_drop(b, drop, upward);
    let tf = f64::from(time_fallen);
    // `0x75eb82`: only a time strictly short of the drop's, or NaN, goes on.
    if !(tf < fall_time || tf.is_nan() || fall_time.is_nan()) {
        *mv = Vec3::default();
        *distance = 0.0;
        return 0.0;
    }
    let left = fall_time - tf;
    let el = f64::from(elapsed);
    // `0x75ebac`: the slice ends first.
    if el < left {
        return el;
    }
    let mt = f64::from(move_time);
    // `0x75ebc5`: only a sideways move strictly longer than the time left is cut.
    if mt <= left || mt.is_nan() || left.is_nan() {
        return left;
    }
    let s = left / mt;
    let x = f64::from(mv.x) * s;
    let y = s * f64::from(mv.y);
    mv.x = store(x);
    mv.y = store(y);
    let z = f64::from(mv.z);
    *distance = store(((x * x + y * y) + z * z).sqrt());
    left
}

/// What one fall step met ([`Resolve::fall_step`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepHit {
    /// Nothing: the step moves its whole length.
    #[default]
    Clear,
    /// A facet, which the step moves up to.
    Facet,
    /// The gather failed: the step moves nothing.
    Failed,
}

/// The state one fall step reads and leaves.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FallStep {
    /// The push off the face met, kept from an earlier step when this one writes none.
    pub push: Vec2,
    /// The id of the facet met, kept when the gather fails.
    pub facet_id: u64,
    /// The step met a floor the body stands on.
    pub on_slope: bool,
    /// A rising jump met a ceiling.
    pub landed: bool,
}

/// How a fall loop ended.
enum End {
    /// At `end` seconds into the slice.
    At(f64),
    /// The fall stopped, at the time fallen.
    Stop,
}

impl Resolve<'_, '_> {
    /// One fall step along `mv`, `distance` long (`0x760fc0`): sweeps the body and cuts `mv` to
    /// the facet met. A floor this unit stands on at the end of the move ([`supports`]) is a
    /// landing on a slope. A body rising before its peak that meets a level plane with its top,
    /// within what its speed covers until the peak, lands at once. Any other face pushes the body
    /// sideways ([`crate::push::fall_slide`]). A failed gather zeroes `mv`.
    pub fn fall_step(
        &mut self,
        time_fallen: f32,
        mv: &mut Vec3,
        distance: &mut f32,
        s: &mut FallStep,
    ) -> StepHit {
        s.landed = false;
        s.on_slope = false;
        let len = *distance;
        let l = f64::from(len);
        // `0x760ff5`: only a length strictly under `2^-22` is no step.
        if l.abs() < f64::from(TINY) {
            s.facet_id = 0;
            return StepHit::Clear;
        }
        let inv = 1.0 / l;
        let dir = Vec3::new(
            store(f64::from(mv.x) * inv),
            store(f64::from(mv.y) * inv),
            store(f64::from(mv.z) * inv),
        );
        let Some(c) = self.sweep(dir, len) else {
            *mv = Vec3::default();
            return StepHit::Failed;
        };
        *distance = c.distance;
        if c.facet == self.facet_count() {
            s.facet_id = 0;
            return StepHit::Clear;
        }
        let d = f64::from(c.distance);
        *mv = Vec3::new(
            store(f64::from(dir.x) * d),
            store(f64::from(dir.y) * d),
            store(d * f64::from(dir.z)),
        );
        s.facet_id = self.facet_id(c.facet);
        let f = self.facet(c.facet);
        if supports(&f, self.block.position, *mv, self.locally_controlled()) {
            s.on_slope = true;
            return StepHit::Facet;
        }
        // `0x761205`: only a step strictly upward can meet a ceiling.
        if 0.0 < f64::from(dir.z) {
            let left = peak_time(self.block) - f64::from(time_fallen);
            // `0x76121a`: at or before the peak, and `0x76122c`: in reach of the speed.
            if 0.0 <= left
                && left * f64::from(self.block.current_speed) >= d
                && has_level_plane(c.contacts.planes())
            {
                s.landed = true;
                s.facet_id = 0;
                return StepHit::Facet;
            }
        }
        let [x, y] =
            crate::push::fall_slide(self.block, dir, c.distance, len, &f, c.contacts.planes());
        s.push = Vec2::new(x, y);
        StepHit::Facet
    }

    /// The fall loop (`0x7612b0`): moves the body along `mv` and the fall for `elapsed` ms, step
    /// by step ([`Self::fall_step`]), each step taking the time the fall needs for its height
    /// ([`step_time`]) and the next one going on with what is left of the move plus the push.
    /// Returns the ms used, rounded to nearest.
    ///
    /// It ends when the move is used up, the time is spent (within 0.5 ms), a rising jump meets
    /// a ceiling (the fall restarts from there: [`FALLING_FAR`], the clock and speed zeroed), or
    /// the body lands on a slope. After five stalled steps (none longer than 0.5 ms) the move
    /// drops straight down, and a sixth stall stops the fall; so does a body pushed sideways
    /// further than both its move and 1.1866661 times its drop. Each sideways step projects the
    /// current speed onto the new direction.
    ///
    /// With `notify`, a landing tells the unit (`time` is the slice's start), a fall still
    /// running latches [`FALLING_FAR`] and keeps its direction and speed, the body attaches to
    /// the last facet's object, and a fall that ended applies the pending moves (returning at
    /// once when they changed the move bits). A body that slid moves its anchors.
    pub fn fall_loop(&mut self, time: u32, elapsed: u32, mv: Vec3, notify: bool) -> u32 {
        let mut mv = mv;
        let mut time_fallen = 0.0f32;
        let total = store(ms_to_s(elapsed));
        let start_time = store(ms_to_s(self.block.fall_time_ms));
        let mut stall = 0u32;
        let mut step = FallStep::default();
        let mut slid = false;
        let mut flattened = false;
        let mut iterations = 0u32;
        let mut move_2d = Vec2::new(mv.x, mv.y);
        let saved_dir_2d = self.block.move_dir_2d;
        let saved_dir = self.block.move_dir;
        let (x, y, z) = (f64::from(mv.x), f64::from(mv.y), f64::from(mv.z));
        let mut length = store(((y * y + x * x) + z * z).sqrt());
        let (mx, my) = (f64::from(move_2d.x), f64::from(move_2d.y));
        let mut length_2d = store((my * my + mx * mx).sqrt());
        let saved_speed = self.block.current_speed;
        let vertical = store(z.abs());
        let start = Vec2::new(self.block.position.x, self.block.position.y);
        let start_length_2d = length_2d;
        // The move as the loop's top reads it off the x87 stack: the stored `f32` words, except
        // after a drop straight down, whose `z` and length stay unrounded.
        let (mut len_x87, mut mv_x87) = (f64::from(length), [x, y, z]);
        let end = 'fall: loop {
            // `0x7613b1`: only a length strictly under `2^-20` is used up.
            if len_x87.abs() < f64::from(LENGTH_EPSILON) {
                break End::At(f64::from(total));
            }
            let mut distance = store(len_x87);
            let inv = 1.0 / len_x87;
            let dir = Vec3::new(
                store(mv_x87[0] * inv),
                store(mv_x87[1] * inv),
                store(mv_x87[2] * inv),
            );
            let fall_time = store(f64::from(start_time) + f64::from(time_fallen));
            let hit = self.fall_step(fall_time, &mut mv, &mut distance, &mut step);
            let dt = match hit {
                StepHit::Failed => {
                    let skip = self.ms(f64::from(total) - f64::from(time_fallen));
                    let b = &mut *self.block;
                    b.anchor_elapsed_ms = b.anchor_elapsed_ms.wrapping_sub(skip);
                    b.fall_time_ms = b.fall_time_ms.wrapping_sub(skip);
                    self.unit.skip_time(self.block, skip);
                    break End::At(f64::from(total));
                }
                StepHit::Clear => f64::from(total) - f64::from(time_fallen),
                StepHit::Facet => step_time(
                    self.block,
                    store(f64::from(total) - f64::from(time_fallen)),
                    fall_time,
                    &mut mv,
                    &mut distance,
                    step.landed,
                    length_2d,
                ),
            };
            let p = &mut self.block.position;
            *p = Vec3::new(
                store(f64::from(p.x) + f64::from(mv.x)),
                store(f64::from(p.y) + f64::from(mv.y)),
                store(f64::from(p.z) + f64::from(mv.z)),
            );
            let fallen = f64::from(time_fallen) + dt;
            time_fallen = store(fallen);
            if step.landed {
                let b = &mut *self.block;
                b.flags |= FALLING_FAR;
                b.fall_time_ms = 0;
                b.fall_velocity = 0.0;
                b.fall_start_z = b.position.z;
                break End::At(fallen);
            }
            if step.on_slope {
                break End::Stop;
            }
            // `0x761490`: the time is spent once within 0.5 ms; a NaN goes on.
            if fallen + f64::from(STALL_TIME) >= f64::from(total) {
                break End::At(f64::from(total));
            }
            slid = true;
            let left = f64::from(length) - f64::from(distance);
            length = store(left);
            // `0x7614b3`: a step no longer than 0.5 ms, or NaN, stalls.
            if dt > f64::from(STALL_TIME) {
                stall = 1;
            } else {
                stall += 1;
                if stall > STALLS {
                    if flattened || !not_equal(length_2d, 0.0) {
                        break End::Stop;
                    }
                    // Five stalls: drop straight down with what is left.
                    stall = 0;
                    iterations += 1;
                    self.block.current_speed = 0.0;
                    flattened = true;
                    let z = f64::from(dir.z) * f64::from(length);
                    mv = Vec3::new(0.0, 0.0, store(z));
                    length = store(z.abs());
                    len_x87 = z.abs();
                    mv_x87 = [0.0, 0.0, z];
                    continue;
                }
            }
            mv = Vec3::new(
                store(f64::from(dir.x) * left + f64::from(step.push.x)),
                store(f64::from(dir.y) * left + f64::from(step.push.y)),
                store(left * f64::from(dir.z)),
            );
            if iterations != 0 {
                let p = self.block.position;
                let tx = store(f64::from(p.x) - f64::from(start.x));
                let ty = store(f64::from(p.y) - f64::from(start.y));
                let dx = f64::from(mv.x) + f64::from(tx);
                let dy = f64::from(mv.y) + f64::from(ty);
                let far = dx * dx + dy * dy;
                let reach = f64::from(start_length_2d) + f64::from(LENGTH_EPSILON);
                let drop = f64::from(vertical) * f64::from(SPREAD);
                // `0x76155d`, `0x761575`: pushed strictly further than both.
                if reach * reach < far && drop * drop < far {
                    break 'fall End::Stop;
                }
            }
            move_2d = Vec2::new(mv.x, mv.y);
            let (x, y) = (f64::from(move_2d.x), f64::from(move_2d.y));
            let l2 = (y * y + x * x).sqrt();
            length_2d = store(l2);
            // `0x7616ad`: only a length strictly under `2^-20` has no direction.
            if l2.abs() < f64::from(LENGTH_EPSILON) {
                self.block.current_speed = 0.0;
            } else {
                let inv = 1.0 / l2;
                let (x, y) = (x * inv, y * inv);
                move_2d = Vec2::new(store(x), store(y));
                let d = self.block.move_dir_2d;
                let speed =
                    (y * f64::from(d.y) + x * f64::from(d.x)) * f64::from(self.block.current_speed);
                self.block.current_speed = store(speed);
                // `0x7616f0`: only a speed strictly below zero is zeroed; a NaN is kept.
                if speed < 0.0 {
                    self.block.current_speed = 0.0;
                }
            }
            iterations += 1;
            self.block.move_dir_2d = move_2d;
            let (x, y, z) = (f64::from(mv.x), f64::from(mv.y), f64::from(mv.z));
            let len = ((y * y + x * x) + z * z).sqrt();
            length = store(len);
            self.block.move_dir = Vec3::new(move_2d.x, move_2d.y, 0.0);
            len_x87 = len;
            mv_x87 = [x, y, z];
        };
        let end = match end {
            End::At(t) => t,
            End::Stop => {
                self.block.stop_falling();
                f64::from(time_fallen)
            }
        };
        let used = self.ms(end);
        if !step.landed {
            self.block.fall_time_ms = self.block.fall_time_ms.wrapping_add(used);
        }
        if notify {
            if step.landed {
                self.unit.fall_reset(self.block, used.wrapping_add(time));
            }
            if self.block.flags & FALLING != 0 {
                latch_far_fall(self.block);
                let b = &mut *self.block;
                // `0x761846`: a NaN speed counts as moving.
                if b.flags & FALLING != 0 && b.fall_velocity != 0.0 && b.flags & MOVING != 0 {
                    b.current_speed = saved_speed;
                    b.move_dir_2d = saved_dir_2d;
                    b.move_dir = saved_dir;
                }
                if step.facet_id != 0 {
                    self.unit.set_transport(self.block, step.facet_id);
                }
            } else {
                if step.facet_id != 0 {
                    self.unit.set_transport(self.block, step.facet_id);
                }
                if self.unit.pending_actions(self.block) {
                    return used;
                }
            }
        }
        if slid {
            self.block.update_anchors(false);
        }
        used
    }

    /// Seconds to whole ms as the fall loop rounds them: times 1000, stored to `f32`, then
    /// `fistp`.
    fn ms(&self, seconds: f64) -> u32 {
        fistp(f64::from(store(seconds * f64::from(MS_PER_S)))) as u32
    }
}

/// Whether two values differ by `2^-20` or more, a NaN included (`0x6e9320`).
pub fn not_equal(a: f32, b: f32) -> bool {
    let d = (f64::from(a) - f64::from(b)).abs();
    d >= f64::from(LENGTH_EPSILON) || d.is_nan()
}
