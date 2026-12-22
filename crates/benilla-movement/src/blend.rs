//! A unit the client does not move, between the statuses the server relays for it: how long it
//! keeps moving past its last status, a status's apply and the catch-up of one applied late, and
//! the blend toward the status queued next.

use crate::block::{MoveBlock, SPLINE_DONE};
use crate::fall::start_height_for;
use crate::falling::not_equal;
use crate::flags::{FALLING, FLYING, SWIMMING};
use crate::frame::in_world;
use crate::math::{Vec2, Vec3};
use crate::plot::PLOTTED;
use crate::resolve::Resolve;
use crate::x87::{fild_u32, store, MS_TO_S};

/// Past this many ms of moving with no status, a silent mover starts to slow (`0x6e9f89`).
const GLIDE_FROM_MS: u32 = 500;
/// Past this many ms its time stops (`0x6e9f91`).
const GLIDE_TO_MS: i32 = 1500;
/// The longest glide (`0x6e9fa3`).
const GLIDE_MS: i32 = 1000;
/// The pieces a late status catches up in (`0x6ea588`).
const CATCH_UP_MS: u32 = 250;
/// The flags whose motion a catch-up advances the anchor's clock for: the moves, ascending and
/// descending (`0x6ea5c0`).
const ADVANCES: u32 = 0x00c0_000f;
/// The second-word bit of a blend of the position (`0x6ea717`).
pub const BLEND_MOVE: u16 = 0x400;
/// The second-word bit of a blend of the facing (`0x6ea73c`).
pub const BLEND_FACING: u16 = 0x800;
/// The second-word bit of a blend of the pitch (`0x6ea767`).
pub const BLEND_PITCH: u16 = 0x1000;
/// The three blend bits.
pub const BLENDS: u16 = BLEND_MOVE | BLEND_FACING | BLEND_PITCH;
/// A blend over this ground speed, yd/s, drops (`0x9ec218`).
const BLEND_SPEED: f32 = 60.0;
/// `2^-20` (`0x9f1224`).
const EPSILON: f32 = f32::from_bits(0x3580_0000);
/// `2π` as the client keeps it, single (`0x9f193c`) and double (`0x9f1fe8`).
const TWO_PI: f32 = f32::from_bits(0x40c9_0fdb);
/// `π` (`0x9e8d34`).
const PI: f32 = f32::from_bits(0x4049_0fdb);
/// The merge a relayed status writes the flags with for a unit the client does not move
/// (`0x6ea9de`, `0x6eb8f3`).
pub const RELAYED: u32 = 0x77ff_fdff;

/// A status the server relayed for the unit, as the queue keeps it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
    /// The time it applies at, ms.
    pub time: u32,
    pub flags: u32,
    pub flags2: u16,
    pub position: Vec3,
    pub facing: f32,
    pub pitch: f32,
    /// The ms of its fall.
    pub fall_time_ms: u32,
    /// Its fall's starting vertical speed, downward positive.
    pub fall_velocity: f32,
    /// Its fall's ground direction.
    pub jump_dir: Vec2,
    /// Its fall's ground speed.
    pub jump_speed: f32,
    /// The height its climb started from.
    pub climb_start_z: f32,
    /// Its transport, zero for none.
    pub transport: u64,
    /// The node carries a status to blend toward and to apply (`node+0x50`).
    pub blends: bool,
    /// A teleport, which nothing blends toward (`node+0xc` is `0x2c`).
    pub teleport: bool,
}

/// An angle brought into `[0, 2π)` (`0x4c5090`).
fn wrap_two_pi(a: f32) -> f64 {
    let r = f64::from(a) % f64::from(TWO_PI);
    // `0x4c50a7`: only an ordered `0 > r` takes the lift.
    if 0.0 > r {
        r + f64::from(TWO_PI)
    } else {
        r
    }
}

/// An angle brought into `[−π, π]` (`0x4c50c0`).
pub(crate) fn wrap_pi(a: f32) -> f64 {
    let r = f64::from(a) % f64::from(TWO_PI);
    // `0x4c50db`, `0x4c50f2`: only ordered compares move it.
    if f64::from(-PI) > r {
        r + f64::from(TWO_PI)
    } else if f64::from(PI) < r {
        r - f64::from(TWO_PI)
    } else {
        r
    }
}

impl MoveBlock {
    /// The ms since the anchor a move plots from (`0x6e9f50`): for a unit the client does not
    /// move that a plotted flag moves, `ms` joins the time since its last status, and past 500 ms
    /// the plot slows to rest over the next second and stops after it.
    pub fn plot_time(&mut self, ms: u32, active: bool) -> u32 {
        if active || self.flags & PLOTTED == 0 {
            return self.anchor_elapsed_ms;
        }
        self.start_delay_ms = self.start_delay_ms.wrapping_add(ms);
        let d = self.start_delay_ms;
        if d <= GLIDE_FROM_MS {
            return self.anchor_elapsed_ms;
        }
        let late = (d as i32).wrapping_sub(GLIDE_TO_MS).max(0);
        let glide = (d as i32).wrapping_sub(GLIDE_FROM_MS as i32).min(GLIDE_MS);
        let t = (self.anchor_elapsed_ms as i32).wrapping_sub(late).max(0);
        // `0x6e9fbd`: the square over 2000, truncated toward zero.
        let t = t.wrapping_sub(glide.wrapping_mul(glide) / 2000);
        t.max(0) as u32
    }

    /// Sets the blend toward `next`, the status queued next, from `now` (`0x6ea6a0`): none
    /// unless it carries a status that is no teleport, on the body's transport, and lies ahead;
    /// the position blends for a body a plotted flag moves, the facing when it differs, the
    /// pitch when it differs for a swimmer or a flyer.
    pub fn set_blend(&mut self, next: Option<&Status>, now: u32) {
        self.flags2 &= !BLENDS;
        self.blend_ms = 0;
        let Some(q) = next.filter(|q| q.blends && !q.teleport && q.transport == self.transport)
        else {
            return;
        };
        let ms = q.time.wrapping_sub(now);
        if ms == 0 {
            return;
        }
        if self.flags & PLOTTED != 0 {
            self.flags2 |= BLEND_MOVE;
        }
        if not_equal(self.facing, q.facing) {
            self.flags2 |= BLEND_FACING;
        }
        if self.flags & (SWIMMING | FLYING) != 0 && not_equal(self.pitch, q.pitch) {
            self.flags2 |= BLEND_PITCH;
        }
        let p = self.position;
        self.blend_offset = Vec3::new(
            store(f64::from(q.position.x) - f64::from(p.x)),
            store(f64::from(q.position.y) - f64::from(p.y)),
            store(f64::from(q.position.z) - f64::from(p.z)),
        );
        let facing = store(f64::from(q.facing) - f64::from(self.facing));
        self.blend_facing = store(wrap_pi(facing));
        let pitch = store(f64::from(q.pitch) - f64::from(self.pitch));
        self.blend_pitch = store(wrap_pi(pitch));
        self.blend_ms = ms;
    }

    /// Blends a piece's move toward `next` (`0x6ea7e0`): `target` is where the plot puts the body
    /// at `time`, `ms` the piece. With `t` the share of the blend left, the body goes to
    /// `(1 − t)·(next − offset·t) + t·target`, unless that is faster on the ground than 60 yd/s,
    /// which drops the position's blend; the facing and pitch turn the same way. Whether the
    /// position blends.
    pub fn blend(&mut self, next: Option<&Status>, time: u32, ms: u32, target: &mut Vec3) -> bool {
        let Some(q) = next else {
            self.flags2 &= !BLENDS;
            return false;
        };
        let rem = q.time.wrapping_sub(time) as i32;
        if rem < 0 {
            self.flags2 &= !BLENDS;
            return false;
        }
        let t = f64::from(rem) / fild_u32(self.blend_ms);
        let t_stored = store(t);
        let s = 1.0 - t;
        let s_stored = store(s);
        if self.flags2 & BLEND_MOVE != 0 {
            let o = self.blend_offset;
            let x = (f64::from(q.position.x) - f64::from(o.x) * t) * s;
            let y = (f64::from(q.position.y) - f64::from(o.y) * t) * s;
            let z = s * (f64::from(q.position.z) - f64::from(o.z) * t);
            let bx = x + f64::from(target.x) * t;
            let by = y + f64::from(target.y) * t;
            let bz = z + f64::from(target.z) * t;
            let dx = bx - f64::from(self.position.x);
            let dy = by - f64::from(self.position.y);
            let c = fild_u32(ms) * f64::from(MS_TO_S) * f64::from(BLEND_SPEED);
            let d2 = (dx * dx + dy * dy) + f64::from(EPSILON);
            // `0x6ea8e8`: only an ordered greater drops the blend.
            if d2 > c * c {
                self.flags2 &= !BLEND_MOVE;
            } else {
                *target = Vec3::new(store(bx), store(by), store(bz));
            }
        }
        // The facing runs on the unstored share; the pitch on the stored one after a facing.
        let mut t_now = t;
        if self.flags2 & BLEND_FACING != 0 {
            self.facing = self.blend_angle(q.facing, self.blend_facing, self.facing, t, s_stored);
            t_now = f64::from(t_stored);
        }
        if self.flags2 & BLEND_PITCH != 0 {
            self.pitch = self.blend_angle(q.pitch, self.blend_pitch, self.pitch, t_now, s_stored);
        }
        self.flags2 & BLEND_MOVE != 0
    }

    /// One angle's blend (`0x6ea917`): `a + s·wrapπ(wrap2π(next − t·offset) − a)`, wrapped.
    fn blend_angle(&self, next: f32, offset: f32, a: f32, t: f64, s: f32) -> f32 {
        let toward = wrap_two_pi(store(f64::from(next) - t * f64::from(offset)));
        let turn = wrap_pi(store(toward - f64::from(a)));
        store(wrap_two_pi(store(turn * f64::from(s) + f64::from(a))))
    }

    /// Writes a relayed status at its time (`0x6ea9b0`, after its transport): the flags through
    /// [`RELAYED`], the position, facing and pitch, the fall's start height from its clock, the
    /// anchors and the speed.
    pub fn write_status(&mut self, s: &Status) {
        self.flags ^= (s.flags ^ self.flags) & RELAYED;
        self.position = s.position;
        self.facing = s.facing;
        self.pitch = s.pitch;
        if self.flags & FALLING != 0 {
            self.fall_time_ms = s.fall_time_ms;
            self.fall_start_z = store(start_height_for(self, s.fall_time_ms));
        }
        self.update_anchors(false);
        self.update_speed(false);
    }

    /// Takes a relayed status as the relay's apply writes it (`0x6eb8ef`): the flags through
    /// `mask`, the second word, the base status (`0x988920`), then the fall (`0x988990`) or the
    /// direction (`0x987ef0`). Whether a fall ended, which lands the unit (`0x73d3d0`).
    pub fn take_status(&mut self, s: &Status, mask: u32) -> bool {
        let was = self.flags & FALLING;
        self.flags ^= (self.flags ^ s.flags) & mask;
        self.flags2 = s.flags2;
        self.position = s.position;
        self.anchor_position = s.position;
        self.facing = s.facing;
        self.anchor_facing = s.facing;
        self.pitch = s.pitch;
        self.anchor_pitch = s.pitch;
        self.anchor_elapsed_ms = 0;
        self.climb_start_z = s.climb_start_z;
        if self.flags & FALLING == 0 {
            self.current_speed = store(self.move_speed(false));
        }
        if self.flags & FALLING != 0 {
            self.fall_time_ms = s.fall_time_ms;
            self.fall_velocity = s.fall_velocity;
            self.fall_start_z = store(start_height_for(self, s.fall_time_ms));
            self.move_dir_2d = s.jump_dir;
            self.move_dir = Vec3::new(s.jump_dir.x, s.jump_dir.y, 0.0);
            self.current_speed = s.jump_speed;
            return false;
        }
        self.set_move_direction(false);
        was != 0
    }
}

impl Resolve<'_, '_> {
    /// Catches a status applied at `time` up by `ms` (`0x6ea550`): for a body a plotted flag
    /// moves and no live spline holds, in moves of 250 ms and then the rest, each plotted from
    /// the anchor and moved to where it stays inside the world.
    pub fn catch_up(&mut self, time: u32, ms: u32) {
        let mut ms = ms;
        if ms == 0 || self.block.flags & PLOTTED == 0 {
            return;
        }
        if self
            .block
            .spline
            .is_some_and(|s| s.flags & SPLINE_DONE == 0)
        {
            return;
        }
        let mut time = time;
        if ms > CATCH_UP_MS {
            let pieces = (ms - (CATCH_UP_MS + 1)) / CATCH_UP_MS + 1;
            for _ in 0..pieces {
                self.catch_up_piece(time, CATCH_UP_MS, CATCH_UP_MS);
                ms -= CATCH_UP_MS;
                time = time.wrapping_add(CATCH_UP_MS);
            }
        }
        let b = &mut *self.block;
        if b.flags & ADVANCES != 0 {
            b.anchor_elapsed_ms = b.anchor_elapsed_ms.wrapping_add(ms);
        }
        let at = self.block.anchor_elapsed_ms;
        self.catch_up_to(time, ms, at);
    }

    /// One 250 ms piece of [`Self::catch_up`] (`0x6ea5c0`).
    fn catch_up_piece(&mut self, time: u32, ms: u32, plot_ms: u32) {
        let b = &mut *self.block;
        if b.flags & ADVANCES != 0 {
            b.anchor_elapsed_ms = b.anchor_elapsed_ms.wrapping_add(ms);
        }
        self.catch_up_to(time, ms, plot_ms);
    }

    /// Plots `plot_ms` from the anchor and moves there in `ms` when the body plus the plot lies
    /// inside the world (`0x6ea5db`, `0x6ea64f`).
    fn catch_up_to(&mut self, time: u32, ms: u32, plot_ms: u32) {
        let (d, _) = self.block.plot(plot_ms);
        let p = self.block.position;
        let at = Vec3::new(
            store(f64::from(p.x) + f64::from(d.x)),
            store(f64::from(p.y) + f64::from(d.y)),
            store(f64::from(p.z) + f64::from(d.z)),
        );
        if in_world(at, 0.0) {
            self.request_move(time, ms, d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flags::{FORWARD, LEFT};

    fn runner() -> MoveBlock {
        MoveBlock {
            flags: FORWARD,
            run_speed: 7.0,
            current_speed: 7.0,
            anchor_elapsed_ms: 2000,
            ..MoveBlock::default()
        }
    }

    #[test]
    fn our_own_body_and_a_still_one_plot_their_whole_time() {
        let mut b = runner();
        assert_eq!(b.plot_time(100, true), 2000);
        assert_eq!(b.start_delay_ms, 0);
        b.flags = 0;
        assert_eq!(b.plot_time(100, false), 2000);
        assert_eq!(b.start_delay_ms, 0);
    }

    #[test]
    fn a_silent_mover_glides_to_rest_a_second_past_half_a_second() {
        let mut b = runner();
        // 500 ms of silence: the whole time.
        assert_eq!(b.plot_time(500, false), 2000);
        // 1000 ms: the glide is 500, cut by 500²/2000.
        assert_eq!(b.plot_time(500, false), 2000 - 125);
        // 1500 ms: the glide is the whole second, cut by 1000²/2000.
        assert_eq!(b.plot_time(500, false), 2000 - 500);
        // 2500 ms: the clock past 1500 is taken off too.
        assert_eq!(b.plot_time(1000, false), 2000 - 1000 - 500);
        // Far past it, nothing is left.
        assert_eq!(b.plot_time(10_000, false), 0);
    }

    fn queued(time: u32) -> Status {
        Status {
            time,
            position: Vec3::new(10.0, 0.0, 0.0),
            facing: 1.0,
            pitch: 0.5,
            blends: true,
            ..Status::default()
        }
    }

    #[test]
    fn a_blend_is_set_only_toward_a_status_ahead_on_the_same_transport() {
        let mut b = runner();
        b.set_blend(Some(&queued(1100)), 1000);
        assert_eq!(b.flags2 & BLENDS, BLEND_MOVE | BLEND_FACING);
        assert_eq!(b.blend_ms, 100);
        assert_eq!(b.blend_offset, Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(b.blend_facing, 1.0);
        for q in [
            Status {
                teleport: true,
                ..queued(1100)
            },
            Status {
                blends: false,
                ..queued(1100)
            },
            Status {
                transport: 7,
                ..queued(1100)
            },
            queued(1000),
        ] {
            b.set_blend(Some(&q), 1000);
            assert_eq!((b.flags2 & BLENDS, b.blend_ms), (0, 0), "{q:?}");
        }
    }

    #[test]
    fn a_swimmer_blends_its_pitch_and_a_still_body_only_its_facing() {
        let mut b = runner();
        b.flags = SWIMMING;
        b.set_blend(Some(&queued(1100)), 1000);
        assert_eq!(b.flags2 & BLENDS, BLEND_FACING | BLEND_PITCH);
    }

    #[test]
    fn the_blend_lands_on_the_queued_status_at_its_time() {
        let mut b = runner();
        b.set_blend(Some(&queued(1100)), 1000);
        let q = queued(1100);
        let mut target = Vec3::new(0.7, 0.0, 0.0);
        // Halfway: t = 0.5, so 0.5·(10 − 5) + 0.5·0.7.
        assert!(b.blend(Some(&q), 1050, 50, &mut target));
        assert_eq!(target, Vec3::new(2.85, 0.0, 0.0));
        b.position = Vec3::new(9.5, 0.0, 0.0);
        let mut target = Vec3::new(3.0, 0.0, 0.0);
        assert!(b.blend(Some(&q), 1100, 50, &mut target));
        assert_eq!(target, Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(b.facing, 1.0);
    }

    #[test]
    fn a_blend_faster_than_60_yd_a_second_drops() {
        let mut b = runner();
        let far = Status {
            position: Vec3::new(100.0, 0.0, 0.0),
            ..queued(1100)
        };
        b.set_blend(Some(&far), 1000);
        let mut target = Vec3::new(0.7, 0.0, 0.0);
        assert!(!b.blend(Some(&far), 1050, 16, &mut target));
        assert_eq!(target, Vec3::new(0.7, 0.0, 0.0));
        assert_eq!(b.flags2 & BLEND_MOVE, 0);
        // A status behind the piece ends every blend.
        b.flags2 |= BLEND_FACING;
        assert!(!b.blend(Some(&far), 1200, 16, &mut target));
        assert_eq!(b.flags2 & BLENDS, 0);
    }

    #[test]
    fn angles_wrap_as_the_client_wraps_them() {
        assert_eq!(wrap_pi(4.0), 4.0 - f64::from(TWO_PI));
        assert_eq!(wrap_pi(-4.0), -4.0 + f64::from(TWO_PI));
        assert_eq!(wrap_pi(PI), f64::from(PI));
        assert_eq!(wrap_two_pi(-1.0), -1.0 + f64::from(TWO_PI));
        assert!(wrap_two_pi(f32::NAN).is_nan());
    }

    #[test]
    fn a_relayed_status_keeps_the_client_s_own_bits() {
        let mut b = runner();
        b.flags = FORWARD | 0x200 | 0x8000_0000;
        let s = Status {
            flags: LEFT,
            position: Vec3::new(1.0, 2.0, 3.0),
            ..Status::default()
        };
        assert!(!b.take_status(&s, RELAYED));
        assert_eq!(b.flags, LEFT | 0x200 | 0x8000_0000);
        assert_eq!(b.anchor_position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(b.anchor_elapsed_ms, 0);
    }

    #[test]
    fn a_relayed_landing_reports_it_and_a_relayed_fall_takes_its_launch() {
        let mut b = runner();
        let fall = Status {
            flags: FALLING,
            fall_time_ms: 500,
            fall_velocity: -7.95,
            jump_dir: Vec2::new(0.0, 1.0),
            jump_speed: 7.0,
            position: Vec3::new(0.0, 0.0, 10.0),
            ..Status::default()
        };
        assert!(!b.take_status(&fall, RELAYED));
        assert_eq!(b.fall_velocity, -7.95);
        assert_eq!(b.move_dir_2d, Vec2::new(0.0, 1.0));
        assert_eq!(b.fall_start_z, store(start_height_for(&b, 500)));
        assert!(b.take_status(&Status::default(), RELAYED));
    }
}
