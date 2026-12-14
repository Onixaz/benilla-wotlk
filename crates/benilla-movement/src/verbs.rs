//! The movement verbs: what a start or stop of a move, strafe, turn, pitch, climb, swim or
//! flight, a facing or pitch set, the run mode, a root or a speed change does to the block. Each
//! moves the anchors to the body, so the plot ([`crate::plot`]) runs from there, and sets the
//! speed from the new flags. In a fall a move or strafe change waits as a pending bit, which the
//! landing applies ([`MoveBlock::apply_pending`]).

use crate::block::MoveBlock;
use crate::flags::{
    ASCENDING, BACKWARD, CAN_FLY, DESCENDING, DISABLE_GRAVITY, FALLING, FLYING, FORWARD, LEFT,
    PENDING_BACKWARD, PENDING_FORWARD, PENDING_ROOT, PENDING_STOP, PENDING_STRAFE_LEFT,
    PENDING_STRAFE_RIGHT, PENDING_STRAFE_STOP, PITCH_DOWN, PITCH_UP, RIGHT, ROOT, SAFE_FALL,
    SPLINE_ELEVATION, STRAFE_LEFT, STRAFE_RIGHT, SWIMMING, WALKING, WATER_WALKING,
    WATER_WALK_AT_ANY_PITCH,
};
use crate::x87::store;

/// The block's `+0x48` bit that refuses a strafe (`MOVEMENTFLAG2_NO_STRAFE`).
const NO_STRAFE: u16 = 0x1;
/// The block's `+0x48` bit that keeps the pitch bits out of water and flight
/// (`MOVEMENTFLAG2_ALWAYS_ALLOW_PITCHING`).
const ALWAYS_PITCHES: u16 = 0x20;
/// The block's `+0x48` bit of an interpolated turn, which a turn start clears.
const INTERPOLATED_TURNING: u16 = 0x800;
/// The block's `+0x48` bit of an interpolated pitch, which a pitch start clears.
const INTERPOLATED_PITCHING: u16 = 0x1000;
/// The second word's bit that floats the body as [`DISABLE_GRAVITY`] does.
const FLOATS: u16 = 0x4;
/// The least change of a facing or pitch the setters take, `2^-20` (`0x9f1224`).
const ANGLE_EPSILON: f32 = f32::from_bits(0x3580_0000);
/// The least change of a speed the speed setters take, `2^-22`.
const SPEED_EPSILON: f32 = f32::from_bits(0x3480_0000);
/// The steepest downward pitch at which a water walker stays on the surface (`−0.6457718`).
const WATER_WALK_PITCH: f32 = f32::from_bits(0xbf25_514d);
/// `2π` as the client keeps it (`0xb2d9f0`).
const TWO_PI: f32 = f32::from_bits(0x40c9_0fdb);

/// Which speed a speed change sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Walk,
    Run,
    RunBack,
    Swim,
    SwimBack,
    Flight,
    FlightBack,
}

impl MoveBlock {
    /// Falling, or free of the ground by swimming, flying, a float or gravity off (`0x6eaba0`).
    pub fn falling_or_free(&self) -> bool {
        if let Some(sf) = self.live_spline() {
            if sf & 0x200 == 0 && sf & 0x2000 != 0 {
                return true;
            }
            if sf & 0x200 != 0 {
                return self.flags & (FALLING | SWIMMING | FLYING) != 0;
            }
        }
        if self.flags2 & FLOATS != 0 || self.flags & DISABLE_GRAVITY != 0 {
            return true;
        }
        self.flags & (FALLING | SWIMMING | FLYING) != 0
    }

    /// The speed from the flags unless the body falls (the tail every verb shares).
    fn speed_unless_falling(&mut self) {
        if self.flags & FALLING == 0 {
            self.current_speed = store(self.move_speed(false));
        }
    }

    /// Starts a move forward or backward (`0x988a20`). In a fall with a direction already set it
    /// only latches the pending start (unless `force`); from a fall with none the body takes
    /// the direction and the walk speed, the air nudge. Clears a pending stop. Whether the move
    /// started.
    pub fn start_move(&mut self, forward: bool, force: bool) -> bool {
        self.flags &= !(PENDING_STOP | PENDING_FORWARD | PENDING_BACKWARD);
        let f = self.flags;
        let mut nudge = false;
        if !force && f & FALLING != 0 {
            if f & 0xf != 0 {
                if forward {
                    if f & FORWARD == 0 {
                        self.flags = f | PENDING_FORWARD;
                    }
                } else if f & BACKWARD == 0 {
                    self.flags = f | PENDING_BACKWARD;
                }
                return false;
            }
            nudge = true;
        }
        self.flags = if forward {
            (f & !BACKWARD) | FORWARD
        } else {
            (f & !FORWARD) | BACKWARD
        };
        self.anchor_here();
        self.set_move_direction(nudge);
        if self.flags & FALLING == 0 || nudge {
            self.current_speed = store(self.move_speed(nudge));
        }
        true
    }

    /// Starts a strafe (`0x988b00`), as [`Self::start_move`] for the strafe bits; refused under
    /// the second word's no-strafe bit.
    pub fn start_strafe(&mut self, left: bool) -> bool {
        self.flags &= !(PENDING_STRAFE_STOP | PENDING_STRAFE_LEFT | PENDING_STRAFE_RIGHT);
        let f = self.flags;
        if self.flags2 & NO_STRAFE != 0 {
            return false;
        }
        let mut nudge = false;
        if f & FALLING != 0 {
            if f & 0xf != 0 {
                if left {
                    if f & STRAFE_LEFT == 0 {
                        self.flags = f | PENDING_STRAFE_LEFT;
                    }
                } else if f & STRAFE_RIGHT == 0 {
                    self.flags = f | PENDING_STRAFE_RIGHT;
                }
                return false;
            }
            nudge = true;
        }
        self.flags = if left {
            (f & !STRAFE_RIGHT) | STRAFE_LEFT
        } else {
            (f & !STRAFE_LEFT) | STRAFE_RIGHT
        };
        self.update_anchors(nudge);
        if self.flags & FALLING == 0 || nudge {
            self.current_speed = store(self.move_speed(nudge));
        }
        true
    }

    /// Ends a climb up a step under way, starting a fall from it unless the body is already
    /// falling or free (the head of `0x98c8d0` and `0x98bf80`).
    fn end_climb(&mut self) {
        if self.flags & SPLINE_ELEVATION != 0 {
            self.flags &= !SPLINE_ELEVATION;
            if !self.falling_or_free() {
                self.start_falling(0.0);
            }
        }
    }

    /// Stops a move (`0x98c8d0`): without a move it drops a pending start; in a fall it latches
    /// the pending stop; else the move stops at once ([`Self::force_stop_move`]). Whether it
    /// stopped.
    pub fn stop_move(&mut self) -> bool {
        let f = self.flags;
        if f & 0x3 == 0 {
            if f & (PENDING_FORWARD | PENDING_BACKWARD) != 0 {
                self.flags = f & !(PENDING_FORWARD | PENDING_BACKWARD);
            }
            return false;
        }
        self.end_climb();
        if self.flags & FALLING != 0 {
            self.flags = (self.flags & !(PENDING_FORWARD | PENDING_BACKWARD)) | PENDING_STOP;
            return false;
        }
        self.force_stop_move();
        true
    }

    /// Stops a strafe (`0x98bf80`), as [`Self::stop_move`] for the strafe bits.
    pub fn stop_strafe(&mut self) -> bool {
        let f = self.flags;
        if f & 0xc == 0 {
            if f & (PENDING_STRAFE_LEFT | PENDING_STRAFE_RIGHT) != 0 {
                self.flags = f & !(PENDING_STRAFE_LEFT | PENDING_STRAFE_RIGHT);
            }
            return false;
        }
        self.end_climb();
        if self.flags & FALLING != 0 {
            self.flags =
                (self.flags & !(PENDING_STRAFE_LEFT | PENDING_STRAFE_RIGHT)) | PENDING_STRAFE_STOP;
            return false;
        }
        self.force_stop_strafe();
        true
    }

    /// Stops a move outright (`0x98bd10`): the move bits and a pending stop clear and the anchors
    /// move to the body. The spline part of the binary is the spline's own.
    pub fn force_stop_move(&mut self) {
        self.flags &= !(FORWARD | BACKWARD | PENDING_STOP);
        self.speed_unless_falling();
        self.update_anchors(false);
    }

    /// Halts the body (`0x6e9980`): the fall ends, the pending bits, the climb and the vertical
    /// moves clear, and every turn, pitch, strafe and move stops.
    pub fn halt(&mut self) {
        self.stop_falling();
        self.flags &= 0xfb30_3fff;
        self.stop_turn();
        self.stop_pitch();
        if self.flags & (STRAFE_LEFT | STRAFE_RIGHT) != 0 {
            self.force_stop_strafe();
        }
        self.force_stop_move();
        self.flags &= !(FALLING | crate::flags::FALLING_FAR);
    }

    /// Stops a strafe outright (`0x988ba0`).
    pub fn force_stop_strafe(&mut self) {
        self.flags &= !(STRAFE_LEFT | STRAFE_RIGHT | PENDING_STRAFE_STOP);
        self.speed_unless_falling();
        self.update_anchors(false);
    }

    /// Applies what waited for the fall to end (`0x6eb3b0`): a pending stop, a pending strafe
    /// stop, then the latched starts, and clears the pending bits (`0x1fc000`). Returns the move
    /// bits that changed (`& 0xf`) and whether a pending stop ran, for the caller's input update.
    pub fn apply_pending(&mut self) -> (u32, bool) {
        let before = self.flags;
        let stopped = before & PENDING_STOP != 0;
        if stopped {
            self.force_stop_move();
        }
        if self.flags & PENDING_STRAFE_STOP != 0 {
            self.force_stop_strafe();
        }
        if self.flags & (PENDING_FORWARD | PENDING_BACKWARD) != 0 {
            self.start_move(self.flags & PENDING_FORWARD != 0, false);
        }
        if self.flags & (PENDING_STRAFE_LEFT | PENDING_STRAFE_RIGHT) != 0 {
            self.start_strafe(self.flags & PENDING_STRAFE_LEFT != 0);
        }
        self.flags &= 0xffe0_3fff;
        ((self.flags ^ before) & 0xf, stopped)
    }

    /// Starts a turn (`0x988df0`), clearing the interpolated turn.
    pub fn start_turn(&mut self, left: bool) {
        self.flags = if left {
            (self.flags & !RIGHT) | LEFT
        } else {
            (self.flags & !LEFT) | RIGHT
        };
        self.flags2 &= !INTERPOLATED_TURNING;
        self.update_anchors(false);
    }

    /// Stops a turn (`0x989010`); whether one was under way.
    pub fn stop_turn(&mut self) -> bool {
        if self.flags & (LEFT | RIGHT) == 0 {
            return false;
        }
        self.flags &= !(LEFT | RIGHT);
        self.update_anchors(false);
        true
    }

    /// Starts a pitch (`0x989220`), only swimming or flying unless the second word always
    /// allows it.
    pub fn start_pitch(&mut self, up: bool) {
        if self.flags & (SWIMMING | FLYING) == 0 && self.flags2 & ALWAYS_PITCHES == 0 {
            return;
        }
        self.flags = if up {
            (self.flags & !PITCH_DOWN) | PITCH_UP
        } else {
            (self.flags & !PITCH_UP) | PITCH_DOWN
        };
        self.flags2 &= !INTERPOLATED_PITCHING;
        self.update_anchors(false);
    }

    /// Stops a pitch (`0x989450`); whether one was under way.
    pub fn stop_pitch(&mut self) -> bool {
        if self.flags & (PITCH_UP | PITCH_DOWN) == 0 {
            return false;
        }
        self.flags &= !(PITCH_UP | PITCH_DOWN);
        self.update_anchors(false);
        true
    }

    /// Starts swimming (`0x989660`): flight and a climb end, the anchors move to the body, a
    /// fall ends.
    pub fn start_swim(&mut self) {
        let was = self.flags;
        self.flags = (was & 0xf9ff_ffff) | SWIMMING;
        self.anchor_here();
        if was & FALLING == 0 {
            self.set_move_direction(false);
        }
        self.stop_falling();
        self.speed_unless_falling();
    }

    /// Stops swimming (`0x98bff0`): swimming and the climb bits end, and the pitch with its bits
    /// unless the second word keeps them; a body neither falling nor free starts to fall.
    pub fn stop_swim(&mut self) {
        if self.flags2 & ALWAYS_PITCHES == 0 {
            self.flags &= 0xff1f_ff3f;
            self.anchor_pitch = 0.0;
            self.pitch = 0.0;
        } else {
            self.flags &= 0xff1f_ffff;
        }
        if !self.falling_or_free() {
            self.start_falling(0.0);
        }
        self.speed_unless_falling();
        self.update_anchors(false);
    }

    /// Takes flight (`0x989890`) when the unit may fly and no root waits: flight replaces a
    /// swim, a fall and a climb. Whether it did.
    pub fn start_flight(&mut self) -> bool {
        let f = self.flags;
        if f & CAN_FLY == 0 || f & PENDING_ROOT != 0 {
            return false;
        }
        self.flags = (f & 0xfbdf_cfff) | FLYING;
        self.update_anchors(false);
        self.speed_unless_falling();
        true
    }

    /// Ends flight (`0x98c240`): flight, the climb and pitch bits and the pitch end; a body
    /// neither falling nor free starts to fall.
    pub fn stop_flying(&mut self) {
        self.flags &= 0xfd3f_ff3f;
        self.anchor_pitch = 0.0;
        self.pitch = 0.0;
        if !self.falling_or_free() {
            self.start_falling(0.0);
        }
        self.speed_unless_falling();
        self.update_anchors(false);
    }

    /// Starts an ascent or a descent (`0x9898e0`) while swimming or flying, without a strafe
    /// refusal in the second word. Whether it did.
    pub fn start_vertical(&mut self, ascend: bool) -> bool {
        if self.flags & (SWIMMING | FLYING) == 0 || self.flags2 & NO_STRAFE != 0 {
            return false;
        }
        self.flags |= if ascend { ASCENDING } else { DESCENDING };
        self.update_anchors(false);
        self.speed_unless_falling();
        true
    }

    /// Ends an ascent and a descent (`0x989940`) while swimming or flying.
    pub fn stop_vertical(&mut self) -> bool {
        let f = self.flags;
        if f & (SWIMMING | FLYING) == 0 {
            return false;
        }
        self.flags = f & !(ASCENDING | DESCENDING);
        self.speed_unless_falling();
        self.anchor_here();
        if f & FALLING == 0 {
            self.set_move_direction(false);
        }
        true
    }

    /// Sets the facing, turned out of the transport's frame by `transport_facing` and brought into
    /// `[0, 2π)` (`0x98c480`). A change of at least `2^-20` moves the anchors unless the body
    /// falls; the turn bits clear either way.
    pub fn set_facing(&mut self, facing: f32, transport_facing: f32) {
        let f = normalize_angle(store(f64::from(facing) - f64::from(transport_facing)));
        if (f64::from(f) - f64::from(self.facing)).abs() >= f64::from(ANGLE_EPSILON) {
            self.facing = f;
            if self.flags & FALLING == 0 {
                self.update_anchors(false);
            }
        }
        self.flags &= !(LEFT | RIGHT);
    }

    /// Sets the pitch (`0x989bc0`). A swimmer or flyer moves its anchors; a still water walker
    /// pitched to or below `−0.6457718` reports true, which drops it into the water. The pitch
    /// bits clear either way.
    pub fn set_pitch(&mut self, pitch: f32) -> bool {
        let mut sink = false;
        if (f64::from(pitch) - f64::from(self.pitch)).abs() >= f64::from(ANGLE_EPSILON) {
            let f = self.flags;
            self.pitch = pitch;
            if f & (SWIMMING | FLYING) != 0 {
                self.update_anchors(false);
            } else if f & WATER_WALKING != 0
                && f & 0x00c0_100f == 0
                && self.flags2 & WATER_WALK_AT_ANY_PITCH == 0
                && pitch <= WATER_WALK_PITCH
            {
                sink = true;
            }
        }
        self.flags &= !(PITCH_UP | PITCH_DOWN);
        sink
    }

    /// Sets the run mode (`0x98b0e0`): walking off for a run, on for a walk.
    pub fn set_run_mode(&mut self, run: bool) {
        if run {
            self.flags &= !WALKING;
        } else {
            self.flags |= WALKING;
        }
        self.update_anchors(false);
        self.speed_unless_falling();
    }

    /// A root (`0x98c4f0`): already rooted, nothing; falling without a spline, pending; else the
    /// root, which ends a fall and stops every move, turn and pitch.
    pub fn try_root(&mut self) {
        let f = self.flags;
        if f & ROOT != 0 {
            return;
        }
        if f & FALLING != 0 && self.spline.is_none() {
            self.flags = f | PENDING_ROOT;
            return;
        }
        self.flags = f | ROOT;
        self.stop_falling();
        self.flags &= 0xff20_3f00;
        self.speed_unless_falling();
    }

    /// Lifts a root (`0x98c550`) and a pending one; with `fall`, a body neither falling nor free
    /// starts to fall.
    pub fn un_root(&mut self, fall: bool) {
        self.flags &= !(PENDING_ROOT | ROOT);
        if fall && !self.falling_or_free() {
            self.start_falling(0.0);
        }
    }

    /// Changes a speed (`0x98a0b0` and its siblings): a change under `2^-22` is none; else the
    /// anchors move to the body and the current speed follows. Whether it changed.
    pub fn change_speed(&mut self, which: Speed, v: f32) -> bool {
        let slot = match which {
            Speed::Walk => &mut self.walk_speed,
            Speed::Run => &mut self.run_speed,
            Speed::RunBack => &mut self.run_back_speed,
            Speed::Swim => &mut self.swim_speed,
            Speed::SwimBack => &mut self.swim_back_speed,
            Speed::Flight => &mut self.flight_speed,
            Speed::FlightBack => &mut self.flight_back_speed,
        };
        if (f64::from(v) - f64::from(*slot)).abs() < f64::from(SPEED_EPSILON) {
            return false;
        }
        *slot = v;
        self.update_anchors(false);
        self.speed_unless_falling();
        true
    }

    /// The anchors to the body, the clock back to zero, without the direction.
    fn anchor_here(&mut self) {
        self.anchor_position = self.position;
        self.anchor_facing = self.facing;
        self.anchor_pitch = self.pitch;
        self.anchor_elapsed_ms = 0;
    }

    /// A knockback's launch (`0x6e9ff0`) off a transport: swimming or flight ends, a root waits
    /// as pending, the flight grant goes, the fall starts at `vz` (downward positive) along the
    /// ground direction `dir` at `xy_speed`, and the flags plant a forward move with a pending
    /// stop, so the landing stops it. The transport-frame turn of `dir` is the caller's.
    pub fn launch(&mut self, dir: crate::math::Vec2, xy_speed: f32, vz: f32) {
        if self.flags & SWIMMING != 0 {
            self.stop_swim();
        } else if self.flags & FLYING != 0 {
            self.stop_flying();
        }
        if self.flags & ROOT != 0 {
            self.flags = (self.flags & !ROOT) | PENDING_ROOT;
        }
        self.flags &= !CAN_FLY;
        self.start_falling(vz);
        self.move_dir_2d = dir;
        self.move_dir = crate::math::Vec3::new(dir.x, dir.y, 0.0);
        self.current_speed = xy_speed;
        self.flags = (self.flags & !BACKWARD) | FORWARD | PENDING_STOP;
    }

    /// Grants or revokes feather fall (`0x987440`), then rebases a fall in progress on it
    /// (`0x987410`): the vertical speed now under the new cap, the fall time zero and the fall's
    /// start at the body.
    pub fn feather_fall(&mut self, on: bool) {
        if on {
            self.flags |= SAFE_FALL;
        } else {
            self.flags &= !SAFE_FALL;
        }
        if self.flags & FALLING != 0 {
            self.fall_velocity = store(crate::fall::fall_speed(self));
            self.fall_time_ms = 0;
            self.fall_start_z = self.position.z;
        }
    }

    /// A teleport (`0x98ba90`): the body to `position` facing `facing`, the pitch to zero, the
    /// fall ended (`0x98baba`), the flags masked with `0xf9003f00` (`0x98bac8`), which drops
    /// flight, swimming, the climb bits, the moves, turns and pitches and the pending bits, and
    /// the anchors moved to it. A spline the binary ends after the speed is not the block's.
    pub fn teleport(&mut self, position: crate::math::Vec3, facing: f32) {
        self.position = position;
        self.facing = facing;
        self.pitch = 0.0;
        self.stop_falling();
        self.flags &= 0xf900_3f00;
        self.update_anchors(false);
        self.speed_unless_falling();
    }
}

/// An angle brought into `[0, 2π)`.
pub fn normalize_angle(a: f32) -> f32 {
    let r = f64::from(a) % f64::from(TWO_PI);
    store(if r < 0.0 { r + f64::from(TWO_PI) } else { r })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Vec3;

    fn standing() -> MoveBlock {
        MoveBlock {
            position: Vec3::new(1.0, 2.0, 3.0),
            walk_speed: 2.5,
            run_speed: 7.0,
            run_back_speed: 4.5,
            swim_speed: 4.722_222,
            swim_back_speed: 2.5,
            flight_speed: 7.0,
            flight_back_speed: 4.5,
            ..MoveBlock::default()
        }
    }

    #[test]
    fn a_launch_ends_the_swim_defers_the_root_and_plants_a_forward_that_stops_on_landing() {
        let mut b = standing();
        b.flags = SWIMMING | ROOT | CAN_FLY | BACKWARD;
        let dir = crate::math::Vec2::new(0.6, 0.8);
        b.launch(dir, 12.0, -5.0);
        assert_eq!(b.flags & (SWIMMING | ROOT | CAN_FLY | BACKWARD), 0);
        assert_eq!(
            b.flags & (FALLING | PENDING_ROOT | FORWARD | PENDING_STOP),
            FALLING | PENDING_ROOT | FORWARD | PENDING_STOP
        );
        assert_eq!((b.fall_velocity, b.current_speed), (-5.0, 12.0));
        assert_eq!(b.move_dir_2d, dir);
        assert_eq!(b.move_dir, Vec3::new(0.6, 0.8, 0.0));
        // The landing roots the pending root, which takes the move with it.
        b.stop_falling();
        assert_eq!(b.flags & (ROOT | FORWARD | FALLING), ROOT);
    }

    #[test]
    fn a_start_moves_the_anchor_and_takes_the_run_speed() {
        let mut b = standing();
        b.anchor_elapsed_ms = 99;
        assert!(b.start_move(true, false));
        assert_eq!(b.flags & 0xf, FORWARD);
        assert_eq!(b.anchor_position, b.position);
        assert_eq!(b.anchor_elapsed_ms, 0);
        assert_eq!(b.current_speed, 7.0);
        assert!(b.start_move(false, false));
        assert_eq!(b.flags & 0xf, BACKWARD);
        assert_eq!(b.current_speed, 4.5);
    }

    #[test]
    fn mid_air_a_press_waits_as_a_pending_bit_and_the_landing_applies_it() {
        let mut b = standing();
        b.start_move(true, false);
        b.start_falling(0.0);
        // A strafe pressed in the air waits; a release of W waits as a pending stop.
        assert!(!b.start_strafe(true));
        assert_eq!(
            b.flags & (STRAFE_LEFT | PENDING_STRAFE_LEFT),
            PENDING_STRAFE_LEFT
        );
        assert!(!b.stop_move());
        assert_eq!(b.flags & (FORWARD | PENDING_STOP), FORWARD | PENDING_STOP);
        b.stop_falling();
        let (changed, stopped) = b.apply_pending();
        assert!(stopped);
        assert_eq!(b.flags & 0xf, STRAFE_LEFT);
        assert_eq!(changed, FORWARD | STRAFE_LEFT);
        assert_eq!(b.flags & 0x001f_c000, 0);
    }

    #[test]
    fn a_press_released_in_the_same_fall_cancels_its_pending_start() {
        let mut b = standing();
        b.start_move(true, false);
        b.start_falling(0.0);
        b.start_move(false, false);
        assert_ne!(b.flags & PENDING_BACKWARD, 0);
        // The S release finds no backward bit and drops the pending start.
        b.stop_move();
        // W is still held: a stop of the move latches the stop instead.
        assert_ne!(b.flags & PENDING_STOP, 0);
    }

    #[test]
    fn a_press_from_a_still_fall_takes_the_walk_speed_at_once() {
        let mut b = standing();
        b.start_falling(0.0);
        assert!(b.start_move(true, false));
        assert_eq!(b.flags & FORWARD, FORWARD);
        assert_eq!(b.current_speed, 2.5);
    }

    #[test]
    fn a_root_in_a_fall_waits_and_otherwise_wipes_the_moves() {
        let mut b = standing();
        b.start_move(true, false);
        b.start_turn(true);
        b.try_root();
        assert_eq!(b.flags & (ROOT | 0xff), ROOT);
        let mut b = standing();
        b.start_move(true, false);
        b.start_falling(0.0);
        b.try_root();
        assert_eq!(b.flags & (ROOT | PENDING_ROOT), PENDING_ROOT);
    }

    #[test]
    fn leaving_water_starts_a_fall_and_drops_the_pitch() {
        let mut b = standing();
        b.start_swim();
        b.pitch = 0.4;
        b.anchor_pitch = 0.4;
        b.stop_swim();
        assert_eq!(b.flags & (SWIMMING | FALLING), FALLING);
        assert_eq!((b.pitch, b.anchor_pitch), (0.0, 0.0));
    }

    #[test]
    fn flight_needs_the_grant_and_replaces_a_fall() {
        let mut b = standing();
        b.start_falling(0.0);
        assert!(!b.start_flight());
        b.flags |= CAN_FLY;
        assert!(b.start_flight());
        assert_eq!(b.flags & (FLYING | FALLING), FLYING);
        b.stop_flying();
        assert_eq!(b.flags & (FLYING | FALLING), FALLING);
    }

    #[test]
    fn a_facing_set_turns_out_of_the_transport_and_wraps() {
        let mut b = standing();
        b.set_facing(0.5, 1.0);
        let want = normalize_angle(-0.5);
        assert_eq!(b.facing, want);
        assert!(b.facing > 5.0);
    }

    #[test]
    fn a_teleport_drops_flight_swim_and_the_moves() {
        let mut b = standing();
        b.flags |= CAN_FLY;
        b.start_flight();
        b.start_move(true, false);
        b.teleport(Vec3::new(5.0, 6.0, 7.0), 1.0);
        assert_eq!(b.flags & (FLYING | FORWARD), 0);
        assert_ne!(b.flags & CAN_FLY, 0);
        assert_eq!(b.anchor_position, Vec3::new(5.0, 6.0, 7.0));
    }

    #[test]
    fn a_feather_fall_mid_fall_restarts_the_fall_at_the_capped_speed_from_the_body() {
        let mut b = MoveBlock {
            position: Vec3::new(0.0, 0.0, 50.0),
            ..Default::default()
        };
        b.start_falling(0.0);
        b.fall_time_ms = 2000;
        b.feather_fall(true);
        assert_ne!(b.flags & SAFE_FALL, 0);
        assert_eq!(b.fall_velocity, crate::fall::SAFE_FALL_TERMINAL_VELOCITY);
        assert_eq!((b.fall_time_ms, b.fall_start_z), (0, 50.0));
        let mut g = MoveBlock::default();
        g.feather_fall(true);
        g.feather_fall(false);
        assert_eq!(
            (g.flags & SAFE_FALL, g.fall_velocity, g.fall_time_ms),
            (0, 0.0, 0)
        );
    }
}
