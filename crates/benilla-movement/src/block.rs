//! The per-mover movement block, the unit's movement state at `unit+0x788`. Each field names its
//! offset in the block; fields join as the functions that read them are transcribed.

use crate::flags::{
    BACKWARD, DISABLE_GRAVITY, FALLING, FALLING_FAR, FLYING, HOVER, ON_TRANSPORT, PENDING_ROOT,
    ROOT, SAFE_FALL, SPLINE_ELEVATION, STRAFE_LEFT, SWIMMING, WALKING,
};
use crate::math::{Matrix, Vec2, Vec3};
use crate::matrix::transform;
use crate::x87::{fild_u32, store};

/// The step height of a unit the client does not control (`0xa4040c`).
const UNCONTROLLED_STEP_HEIGHT: f32 = 2.0;
/// `1/√2`, the share of each of two directions a diagonal move takes (`0x9e8d48`).
const DIAGONAL: f32 = f32::from_bits(0x3f35_04f3);
/// `2^-20`: a pitch this small is level (`0x9f1224`).
const LEVEL_PITCH: f32 = f32::from_bits(0x3580_0000);
/// The spline flag that marks it finished (`spline+0x20`).
pub const SPLINE_DONE: u32 = 0x400;
/// `MOVEMENTFLAG2_ALWAYS_ALLOW_PITCHING` (`+0x48`): a fall keeps the pitch bits.
const KEEP_PITCH: u16 = 0x20;
/// The pitch bits a fall clears unless [`KEEP_PITCH`] is set.
const PITCHING: u32 = 0xc0;
/// What a fall clears: swimming, ascending, descending, flying and a climb.
const LEFT_BY_A_FALL: u32 = 0x06e0_0000;
/// What a pending root keeps of the flags when it lands: everything but the moves, turns,
/// pitches and pending bits.
const KEPT_BY_A_ROOT: u32 = 0xff20_3f00;
/// The spline flag of a spline that falls: it holds the body to its own path unless the body
/// swims or flies.
pub(crate) const SPLINE_FALLS: u32 = 0x200;
/// The spline flag of a parabolic spline.
const SPLINE_PARABOLIC: u32 = 0x800;
/// The spline flag of a flying spline: the body moves in three dimensions and never jumps.
pub(crate) const SPLINE_FLIES: u32 = 0x2000;
/// The second-word bit (`+0x48`) that holds the body off gravity as [`DISABLE_GRAVITY`] does.
const FLOATS: u16 = 0x4;
/// A body this far from its spline, squared, is put on it (`0x9e2ff8`).
pub(crate) const SNAP_DISTANCE_SQ: f32 = 9.0;
/// `MOVEMENTFLAG2_NO_JUMPING` (`+0x48`).
const NO_JUMPING: u16 = 0x2;
/// The second-word bit (`+0x48`) with which a parabolic spline moves the body in three
/// dimensions.
const PARABOLIC_3D: u16 = 0x80;
/// The vertical speed a jump starts with, upward (`0xaa33dc`).
pub const JUMP_VELOCITY: f32 = f32::from_bits(0xc0fe_93d8);
/// The vertical speed a jump out of water starts with, upward (`0xaa33e0`).
pub const SWIM_JUMP_VELOCITY: f32 = f32::from_bits(0xc111_8c48);

/// The fields of a spline (`+0xbc`) the fall math reads.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SplineFall {
    /// The spline flags (`spline+0x20`); `0x200` falling, `0x800` parabolic.
    pub flags: u32,
    /// The spline's current time in ms (`spline+0x2c`).
    pub time_ms: u32,
    /// The ms its vertical effect started (`spline+0x210`).
    pub effect_start_ms: u32,
    /// Its vertical acceleration (`spline+0x20c`).
    pub vertical_acceleration: f32,
    /// The ms a falling spline has fallen (`spline+0x28`), which a snap to it carries over.
    pub fall_time_ms: u32,
    /// Where the spline puts the body now (`spline+0x1f8`).
    pub position: Vec3,
}

/// The movement block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MoveBlock {
    /// `+0x04`: the block is in its transport's list of passengers.
    pub boarded: bool,
    /// `+0x08`: the transport the unit rides, zero for none.
    pub transport: u64,
    /// `+0x10`: the position, in the transport's frame when on one.
    pub position: Vec3,
    /// `+0x20`: the facing, radians.
    pub facing: f32,
    /// `+0x24`: the pitch, radians.
    pub pitch: f32,
    /// `+0x38`: the normal of the floor the body stands among
    /// ([`crate::ground::settle_floor_normal`]).
    pub floor_normal: Vec3,
    /// `+0x44`: the movement flags, [`crate::flags`].
    pub flags: u32,
    /// `+0x48`: the second flag word, [`crate::flags`].
    pub flags2: u16,
    /// `+0x4c`: where the current move started, the anchor the client plots it from.
    pub anchor_position: Vec3,
    /// `+0x58`: the facing at the anchor.
    pub anchor_facing: f32,
    /// `+0x5c`: the pitch at the anchor.
    pub anchor_pitch: f32,
    /// `+0x60`: ms since the anchor.
    pub anchor_elapsed_ms: u32,
    /// `+0x64`: the unit direction the movement flags move the body in.
    pub move_dir: Vec3,
    /// `+0x70`: the same direction on the ground plane.
    pub move_dir_2d: Vec2,
    /// `+0x78`: the cosine of the anchor's pitch.
    pub pitch_cos: f32,
    /// `+0x7c`: the sine of the anchor's pitch.
    pub pitch_sin: f32,
    /// `+0x80`: ms since the fall started.
    pub fall_time_ms: u32,
    /// `+0x84`: the height the fall started from.
    pub fall_start_z: f32,
    /// `+0x88`: the height a climb started from, while [`SPLINE_ELEVATION`] is set.
    pub climb_start_z: f32,
    /// `+0x8c`: the speed the body moves at now.
    pub current_speed: f32,
    /// `+0x90`: the walk speed.
    pub walk_speed: f32,
    /// `+0x94`: the run speed.
    pub run_speed: f32,
    /// `+0x98`: the run speed backward.
    pub run_back_speed: f32,
    /// `+0x9c`: the swim speed.
    pub swim_speed: f32,
    /// `+0xa0`: the swim speed backward.
    pub swim_back_speed: f32,
    /// `+0xa4`: the flight speed.
    pub flight_speed: f32,
    /// `+0xa8`: the flight speed backward.
    pub flight_back_speed: f32,
    /// `+0xac`: the turn rate, radians a second.
    pub turn_rate: f32,
    /// `+0xb0`: the pitch rate, radians a second.
    pub pitch_rate: f32,
    /// `+0xb4`: the height a hovering body is held over the ground.
    pub hover_height: f32,
    /// `+0xb8`: the vertical speed at the fall's start, downward positive (a jump's is negative).
    pub fall_velocity: f32,
    /// `+0xbc`: the spline, when one moves the unit.
    pub spline: Option<SplineFall>,
    /// The spline's length (`spline+0x38`), which over its time (`spline+0x2c`) is its speed.
    pub spline_length: f32,
    /// `+0xc8`: the collision body's half-width.
    pub collision_radius: f32,
    /// `+0xcc`: the collision body's height.
    pub collision_height: f32,
    /// `+0xd0`: how high a step the unit climbs, for a unit the client controls.
    pub step_height: f32,
    /// `+0xd4`: a blend's offset, the queued status's position less the body's when it was set.
    pub blend_offset: Vec3,
    /// `+0xe0`: the queued facing less the body's, in `[−π, π]`.
    pub blend_facing: f32,
    /// `+0xe4`: the queued pitch less the body's, in `[−π, π]`.
    pub blend_pitch: f32,
    /// `+0x130`: the ms a blend runs over.
    pub blend_ms: u32,
    /// `+0x134`: the ms a unit the client does not move has moved since its last status.
    pub start_delay_ms: u32,
}

impl MoveBlock {
    /// The pitch-to-angle stop (`0x6ef7a0`): the normalised delta to `pitch` at the pitch rate
    /// gives the stop's time and whether the turn is upward (`delta > 0`).
    pub fn pitch_to_angle_stop(&self, time: u32, pitch: f32) -> (u32, bool) {
        let diff = crate::x87::store(f64::from(pitch) - f64::from(self.pitch));
        let norm = crate::blend::wrap_pi(diff);
        let delta = crate::x87::store(norm);
        let stop = crate::x87::store(norm.abs() / f64::from(self.pitch_rate) * 1000.0);
        let stop_ms = crate::x87::fistp(f64::from(stop));
        (time.wrapping_add(stop_ms as u32), delta > 0.0)
    }

    /// How high a step the unit climbs (`0x6e8fc0`): its own `+0xd0` when the client controls it,
    /// 2 yd for any other.
    pub fn climb_height(&self, locally_controlled: bool) -> f64 {
        f64::from(if locally_controlled {
            self.step_height
        } else {
            UNCONTROLLED_STEP_HEIGHT
        })
    }

    /// How much of the step is left to climb (`0x6e9520`): the step height, less what the body has
    /// risen since the climb started while one is under way, and never below zero.
    pub fn climb_left(&self, locally_controlled: bool) -> f64 {
        let mut left = self.climb_height(locally_controlled);
        if self.flags & SPLINE_ELEVATION != 0 {
            left -= f64::from(self.position.z) - f64::from(self.climb_start_z);
        }
        // `0x6e955e`: only a positive height is kept; zero and NaN give +0.
        if 0.0 < left {
            left
        } else {
            0.0
        }
    }

    /// The flags of a spline that still runs: one there whose finished flag is clear
    /// (`0x4f5240`).
    pub fn live_spline(&self) -> Option<u32> {
        self.spline
            .map(|s| s.flags)
            .filter(|f| f & SPLINE_DONE == 0)
    }

    /// Whether gravity is off for the body (`0x6e9ad0`): a falling spline keeps it on, a flying
    /// one turns it off, and otherwise [`DISABLE_GRAVITY`] or its second-word bit does.
    pub fn gravity_off(&self) -> bool {
        if let Some(sf) = self.live_spline() {
            if sf & SPLINE_FALLS != 0 {
                return false;
            }
            if sf & SPLINE_FLIES != 0 {
                return true;
            }
        }
        self.flags2 & FLOATS != 0 || self.flags & DISABLE_GRAVITY != 0
    }

    /// Whether the body moves free of the ground (`0x75eda0`): swimming or flying, or with
    /// gravity off; under a falling spline only swimming or flying.
    pub fn moves_free(&self) -> bool {
        if let Some(sf) = self.live_spline() {
            if sf & SPLINE_FALLS != 0 {
                return self.flags & (SWIMMING | FLYING) != 0;
            }
            if sf & SPLINE_FLIES != 0 {
                return true;
            }
        }
        self.flags2 & FLOATS != 0
            || self.flags & DISABLE_GRAVITY != 0
            || self.flags & (SWIMMING | FLYING) != 0
    }

    /// Whether a landing is a soft one, with no grunt, dust or fall damage (`0x71c660`): on a live
    /// flying spline, floating, with gravity off, swimming or under feather fall; a live falling
    /// spline leaves only swimming and feather fall.
    pub fn lands_soft(&self) -> bool {
        let swims_or_floats = self.flags & (SWIMMING | SAFE_FALL) != 0;
        match self.live_spline() {
            // `0x71c675`: a falling spline skips to the last test.
            Some(f) if f & SPLINE_FALLS != 0 => swims_or_floats,
            // `0x71c68b`.
            Some(f) if f & SPLINE_FLIES != 0 => true,
            _ => self.flags2 & FLOATS != 0 || self.flags & DISABLE_GRAVITY != 0 || swims_or_floats,
        }
    }

    /// Whether the body moves in three dimensions (`0x75ee00`): free of the ground
    /// ([`Self::moves_free`]), or on a falling spline, or on a parabolic one with its
    /// second-word bit.
    pub fn moves_3d(&self) -> bool {
        self.moves_free()
            || self.on_parabola()
            || self.live_spline().is_some_and(|f| f & SPLINE_FALLS != 0)
    }

    /// Whether a live parabolic spline holds the body in the air (`0x723391`-`0x7233a6`).
    pub fn on_parabola(&self) -> bool {
        self.flags2 & PARABOLIC_3D != 0
            && self
                .live_spline()
                .is_some_and(|f| f & SPLINE_PARABOLIC != 0)
    }

    /// Whether the body's fall holds its base animation (`0x723350`): a far fall or one that
    /// started with a vertical speed, or a live falling spline, or a parabolic one in the air. A
    /// step off a ledge starts at rest (`0x98b728`), so it does not until it is a far fall.
    pub fn airborne(&self) -> bool {
        self.lands_loud() || self.live_spline().is_some_and(|f| f & SPLINE_FALLS != 0)
    }

    /// Whether the fall's end plays a landing (`0x73d320`-`0x73d32e`): the far fall, the start speed
    /// (`0x5fede0`) or the parabolic spline (`0x6eb1a5`).
    pub fn lands_loud(&self) -> bool {
        self.flags & FALLING != 0 && self.flags & FALLING_FAR != 0
            || self.falls_with_speed()
            || self.on_parabola()
    }

    /// Starts a fall from rest unless the body already falls or moves free of the ground
    /// (`0x98b710`); whether it started.
    pub fn start_falling_unless_free(&mut self) -> bool {
        if self.flags & FALLING != 0 || self.moves_free() {
            return false;
        }
        self.start_falling(0.0)
    }

    /// Drops the spline (`0x98b730`): the second word's jump bit clears, and a body that had one
    /// and is not falling takes the flags' speed again.
    pub fn release_path(&mut self) {
        self.flags2 &= !crate::spline::JUMPED;
        if self.spline.take().is_none() {
            return;
        }
        self.spline_length = 0.0;
        if self.flags & FALLING == 0 {
            self.current_speed = store(self.move_speed(false));
        }
    }

    /// Whether the body falls with a vertical speed: falling, with a speed other than zero or a
    /// NaN one (`0x5fede0`).
    pub fn falls_with_speed(&self) -> bool {
        // `0x5fedf6`: only an equal zero is no speed.
        self.flags & FALLING != 0 && f64::from(self.fall_velocity) != 0.0
    }

    /// Starts a jump (`0x9883f0`), [`JUMP_VELOCITY`] upward, or [`SWIM_JUMP_VELOCITY`] for a
    /// swimmer. Refused for a hoverer out of water when `hover_holds`, on a flying spline, while
    /// flying, rooted or already falling, with gravity off unless the second word's float bit
    /// says so, and with `MOVEMENTFLAG2_NO_JUMPING`.
    pub fn start_jump(&mut self, hover_holds: bool) -> bool {
        if hover_holds && self.flags & HOVER != 0 && self.flags & SWIMMING == 0 {
            return false;
        }
        if self.live_spline().is_some_and(|f| f & SPLINE_FLIES != 0) {
            return false;
        }
        if self.flags & (FLYING | ROOT | FALLING) != 0 {
            return false;
        }
        if self.flags2 & FLOATS == 0 && self.gravity_off() {
            return false;
        }
        if self.flags2 & NO_JUMPING != 0 {
            return false;
        }
        self.start_falling(if self.flags & SWIMMING != 0 {
            SWIM_JUMP_VELOCITY
        } else {
            JUMP_VELOCITY
        });
        true
    }

    /// The direction the anchor faces (`0x987e30`): on the ground plane from the facing, and in
    /// three dimensions from the pitch too for a swimmer or a flyer pitched more than `2^-20`
    /// (or NaN), level otherwise. The sine and cosine are the x87's `fsincos`, stored to `f32`.
    pub fn face_direction(&mut self) {
        let (sin, cos) = f64::from(self.anchor_facing).sin_cos();
        self.move_dir_2d = Vec2::new(store(cos), store(sin));
        let pitch = f64::from(self.anchor_pitch);
        // `0x987e79`: only a pitch strictly under the floor is level.
        if self.flags & (SWIMMING | FLYING) != 0
            && (pitch.abs() >= f64::from(LEVEL_PITCH) || pitch.is_nan())
        {
            let (ps, pc) = pitch.sin_cos();
            self.pitch_cos = store(pc);
            self.pitch_sin = store(ps);
            let (c, d) = (f64::from(self.pitch_cos), self.move_dir_2d);
            self.move_dir = Vec3::new(
                store(c * f64::from(d.x)),
                store(c * f64::from(d.y)),
                self.pitch_sin,
            );
        } else {
            self.move_dir = Vec3::new(self.move_dir_2d.x, self.move_dir_2d.y, 0.0);
            self.pitch_sin = 0.0;
            self.pitch_cos = 1.0;
        }
    }

    /// The direction the movement flags move the body in (`0x987ef0`): the facing direction
    /// ([`Self::face_direction`]), reversed for backward, turned a right angle for a strafe, and
    /// for a move and a strafe together their sum scaled by `1/√2`. A falling body keeps its
    /// direction unless `force`.
    pub fn set_move_direction(&mut self, force: bool) {
        if self.flags & FALLING != 0 && !force {
            return;
        }
        self.face_direction();
        let f = self.flags;
        let neg = |v: f32| store(-f64::from(v));
        if f & (FORWARD_OR_BACK) != 0 && f & STRAFES != 0 {
            let (mut flat, mut dir) = (self.move_dir_2d, self.move_dir);
            if f & BACKWARD != 0 {
                flat = Vec2::new(neg(flat.x), neg(flat.y));
                dir = Vec3::new(neg(dir.x), neg(dir.y), neg(dir.z));
            }
            self.strafe_turn();
            let d = self.move_dir_2d;
            self.move_dir = Vec3::new(
                store(f64::from(d.x) + f64::from(dir.x)),
                store(f64::from(d.y) + f64::from(dir.y)),
                dir.z,
            );
            self.move_dir_2d = Vec2::new(
                store(f64::from(d.x) + f64::from(flat.x)),
                store(f64::from(d.y) + f64::from(flat.y)),
            );
            let k = f64::from(DIAGONAL);
            let m = self.move_dir;
            self.move_dir = Vec3::new(
                store(f64::from(m.x) * k),
                store(f64::from(m.y) * k),
                store(f64::from(m.z) * k),
            );
            let d = self.move_dir_2d;
            self.move_dir_2d = Vec2::new(store(f64::from(d.x) * k), store(k * f64::from(d.y)));
        } else if f & STRAFES != 0 {
            self.strafe_turn();
            self.move_dir = Vec3::new(self.move_dir_2d.x, self.move_dir_2d.y, 0.0);
        } else if f & BACKWARD != 0 {
            let (m, d) = (self.move_dir, self.move_dir_2d);
            self.move_dir = Vec3::new(neg(m.x), neg(m.y), neg(m.z));
            self.move_dir_2d = Vec2::new(neg(d.x), neg(d.y));
        }
    }

    /// The ground direction turned a right angle for a strafe: `(y, x)` with `x` negated for a
    /// strafe left and `y` for a strafe right.
    fn strafe_turn(&mut self) {
        let d = self.move_dir_2d;
        let neg = |v: f32| store(-f64::from(v));
        self.move_dir_2d = if self.flags & STRAFE_LEFT != 0 {
            Vec2::new(neg(d.y), d.x)
        } else {
            Vec2::new(d.y, neg(d.x))
        };
    }

    /// Carries the body into another frame of reference by `m`, a transport's inverse to board
    /// it (`0x98ba20`) or its matrix to leave it (`0x98b9a0`): the position through `m` and the
    /// facing turned by `angle` (`0x4f47b0`, `0x4f46e0`), then the move's own state
    /// ([`Self::transport_transform`]).
    pub fn change_frame(&mut self, m: &Matrix, angle: f32) {
        let old = self.position;
        self.position = transform(old, m);
        self.facing =
            crate::verbs::normalize_angle(store(f64::from(self.facing) + f64::from(angle)));
        self.transport_transform(m, angle, old);
    }

    /// The move's state through `m` (`0x98b850`): the fall's and the climb's start heights at the
    /// body's place before the change, the anchor, the anchor's facing turned by `angle`, and the
    /// move direction turned, its ground part renormalized over `2^-22`. A spline the binary
    /// turns after it is not the block's.
    pub fn transport_transform(&mut self, m: &Matrix, angle: f32, old: Vec3) {
        let r = |i: usize, j: usize| f64::from(m.rows[i][j]);
        let (ox, oy) = (f64::from(old.x), f64::from(old.y));
        let height =
            |z: f32| store(((r(1, 2) * oy + r(2, 2) * f64::from(z)) + r(0, 2) * ox) + r(3, 2));
        self.fall_start_z = height(self.fall_start_z);
        self.climb_start_z = height(self.climb_start_z);
        self.anchor_position = transform(self.anchor_position, m);
        self.anchor_facing =
            crate::verbs::normalize_angle(store(f64::from(self.anchor_facing) + f64::from(angle)));
        let d = self.move_dir;
        let (x, y, z) = (f64::from(d.x), f64::from(d.y), f64::from(d.z));
        self.move_dir = Vec3::new(
            store((r(2, 0) * z + r(1, 0) * y) + r(0, 0) * x),
            store((r(0, 1) * x + r(2, 1) * z) + r(1, 1) * y),
            store((r(1, 2) * y + r(0, 2) * x) + r(2, 2) * z),
        );
        let (gx, gy) = (f64::from(self.move_dir.x), f64::from(self.move_dir.y));
        let len2 = gx * gx + gy * gy;
        self.move_dir_2d = Vec2::new(self.move_dir.x, self.move_dir.y);
        // `0x98b94a`: only a squared length over `2^-22` renormalizes.
        if f64::from(f32::from_bits(0x3480_0000)) < len2 {
            let inv = 1.0 / len2.sqrt();
            self.move_dir_2d = Vec2::new(store(gx * inv), store(gy * inv));
        }
    }

    /// Moves the anchor to where the body is now (`0x9881d0`): its position, facing and pitch,
    /// the clock back to zero, and the direction the flags move it in
    /// ([`Self::set_move_direction`]). The owner call that follows (`0x5eeb70`) is empty.
    pub fn update_anchors(&mut self, force: bool) {
        self.anchor_position = self.position;
        self.anchor_facing = self.facing;
        self.anchor_pitch = self.pitch;
        self.anchor_elapsed_ms = 0;
        self.set_move_direction(force);
    }

    /// The speed the flags move the body at (`0x987570`): none without a move, ascent or descent;
    /// a live spline's own speed; else the flight, swim or ground speed, the backward one when it
    /// is the slower and the body moves backward, and on the ground the walk speed when it is the
    /// slower and the body walks (or `walk` asks for it).
    pub fn move_speed(&self, walk: bool) -> f64 {
        let f = self.flags;
        if f & 0x00c0_000f == 0 {
            return 0.0;
        }
        if let Some(s) = self.spline.filter(|s| s.flags & SPLINE_DONE == 0) {
            if s.time_ms == 0 {
                return 0.0;
            }
            return f64::from(self.spline_length) / fild_u32(s.time_ms) * 1000.0;
        }
        // `0x9875d7` and the like: the backward speed wins only when it is not above the
        // forward one; a NaN keeps the forward speed.
        let slower = |fwd: f32, back: f32| {
            if f & BACKWARD != 0
                && !(f64::from(fwd) < f64::from(back) || fwd.is_nan() || back.is_nan())
            {
                f64::from(back)
            } else {
                f64::from(fwd)
            }
        };
        if f & FLYING != 0 {
            return slower(self.flight_speed, self.flight_back_speed);
        }
        if f & SWIMMING != 0 {
            return slower(self.swim_speed, self.swim_back_speed);
        }
        if f & WALKING != 0 || walk {
            // `0x987665`: the walk speed only when strictly below the run speed.
            let (run, w) = (f64::from(self.run_speed), f64::from(self.walk_speed));
            return if run > w { w } else { run };
        }
        slower(self.run_speed, self.run_back_speed)
    }

    /// Sets the current speed from the flags (`0x9880c0`), unless the body falls and `walk` is
    /// not asked.
    pub fn update_speed(&mut self, walk: bool) {
        if self.flags & FALLING == 0 || walk {
            self.current_speed = store(self.move_speed(walk));
        }
    }

    /// Starts a fall at vertical speed `velocity`, downward positive (`0x988370`). Refused, false,
    /// while rooted or on a transport, or while a spline holds either bit. The anchors move to
    /// the body; swimming, flight and a climb end; the pitch bits clear unless the second word
    /// keeps them; the fall clock starts at the body's height.
    pub fn start_falling(&mut self, velocity: f32) -> bool {
        let hold = ON_TRANSPORT | ROOT;
        if self.flags & hold != 0 || self.spline.is_some_and(|s| s.flags & hold != 0) {
            return false;
        }
        self.update_anchors(false);
        self.flags = (self.flags & !LEFT_BY_A_FALL) | FALLING;
        if self.flags2 & KEEP_PITCH == 0 {
            self.flags &= !PITCHING;
        }
        self.fall_time_ms = 0;
        self.fall_start_z = self.position.z;
        self.fall_velocity = velocity;
        true
    }

    /// Ends a fall (`0x988490`): clears the fall bits, roots a pending root, then moves the
    /// anchors to the body and sets the speed from the flags. Nothing happens when the body was
    /// not falling and no root is pending.
    pub fn stop_falling(&mut self) {
        let was = self.flags & FALLING;
        if was != 0 {
            self.flags &= !(FALLING | FALLING_FAR);
        }
        if self.flags & PENDING_ROOT != 0 {
            self.flags = (self.flags & KEPT_BY_A_ROOT) | ROOT;
        } else if was == 0 {
            return;
        }
        self.update_anchors(true);
        self.current_speed = store(self.move_speed(false));
    }

    /// Ends a fall as [`Self::stop_falling`] does but moves the anchors whether or not the body
    /// fell (`0x9886e0`).
    pub fn end_fall_here(&mut self) {
        if self.flags & FALLING != 0 {
            self.flags &= !(FALLING | FALLING_FAR);
        }
        if self.flags & PENDING_ROOT != 0 {
            self.flags = (self.flags & KEPT_BY_A_ROOT) | ROOT;
        }
        self.update_anchors(true);
        self.current_speed = store(self.move_speed(false));
    }

    /// Puts the body on its spline's point `at` when it lies 3 yd or more away, or a NaN
    /// distance, or always with `force` (`0x6e9470`): a falling spline hands the body its fall
    /// clock and moves the anchors, any other ends the fall. Whether it did.
    pub fn put_on_spline(&mut self, at: Vec3, force: bool) -> bool {
        let p = self.position;
        let (dx, dy, dz) = (
            f64::from(at.x) - f64::from(p.x),
            f64::from(at.y) - f64::from(p.y),
            f64::from(at.z) - f64::from(p.z),
        );
        // `0x6e94b0`: only an ordered distance under 3 yd stays.
        if !force && (dx * dx + dy * dy) + dz * dz < f64::from(SNAP_DISTANCE_SQ) {
            return false;
        }
        self.position = at;
        match self.spline {
            Some(s) if s.flags & SPLINE_FALLS != 0 => {
                self.fall_time_ms = s.fall_time_ms;
                self.update_anchors(false);
            }
            _ => self.end_fall_here(),
        }
        true
    }

    /// What a probe saves and puts back (`0x75b480`, `0x75b4f0`): the anchors, the fall clock, the
    /// directions, the flags and the speed.
    pub fn save_state(&self) -> SavedState {
        SavedState {
            anchor_position: self.anchor_position,
            anchor_facing: self.anchor_facing,
            anchor_pitch: self.anchor_pitch,
            anchor_elapsed_ms: self.anchor_elapsed_ms,
            fall_time_ms: self.fall_time_ms,
            move_dir: self.move_dir,
            move_dir_2d: self.move_dir_2d,
            flags: self.flags,
            current_speed: self.current_speed,
        }
    }

    /// Puts back what [`Self::save_state`] saved.
    pub fn restore_state(&mut self, s: &SavedState) {
        self.anchor_position = s.anchor_position;
        self.anchor_facing = s.anchor_facing;
        self.anchor_pitch = s.anchor_pitch;
        self.anchor_elapsed_ms = s.anchor_elapsed_ms;
        self.fall_time_ms = s.fall_time_ms;
        self.move_dir = s.move_dir;
        self.move_dir_2d = s.move_dir_2d;
        self.flags = s.flags;
        self.current_speed = s.current_speed;
    }
}

/// The forward and backward bits.
const FORWARD_OR_BACK: u32 = 0x3;
/// The two strafe bits.
const STRAFES: u32 = 0xc;

/// The part of the block a probe saves and puts back ([`MoveBlock::save_state`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SavedState {
    anchor_position: Vec3,
    anchor_facing: f32,
    anchor_pitch: f32,
    anchor_elapsed_ms: u32,
    fall_time_ms: u32,
    move_dir: Vec3,
    move_dir_2d: Vec2,
    flags: u32,
    current_speed: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matrix::{affine_inverse, z_turn};

    /// Dropping a spline clears the jump bit and puts a still-moving body back on its flags'
    /// speed; a falling one keeps its speed (`0x98b733`, `0x98b74c`).
    #[test]
    fn releasing_a_path_restores_the_flags_speed_unless_falling() {
        let spline = Some(SplineFall {
            flags: 0x2000,
            time_ms: 1000,
            ..Default::default()
        });
        let mut b = MoveBlock {
            flags: crate::flags::FORWARD,
            flags2: crate::spline::JUMPED,
            run_speed: 7.0,
            spline,
            spline_length: 40.0,
            current_speed: 40.0,
            ..Default::default()
        };
        b.release_path();
        assert_eq!((b.spline, b.flags2, b.current_speed), (None, 0, 7.0));
        let mut b = MoveBlock {
            flags: crate::flags::FORWARD | FALLING,
            spline,
            current_speed: 40.0,
            ..Default::default()
        };
        b.release_path();
        assert_eq!((b.spline, b.current_speed), (None, 40.0));
    }

    #[test]
    fn boarding_and_leaving_carry_the_fall_with_the_body() {
        let mut deck = z_turn(1.0);
        deck.rows[3] = [10.0, -4.0, 70.0, 1.0];
        let mut b = MoveBlock {
            position: Vec3::new(12.0, -3.0, 85.0),
            facing: 0.5,
            ..Default::default()
        };
        b.start_falling(0.0);
        b.fall_start_z = 90.0;
        b.change_frame(&affine_inverse(&deck), -1.0);
        assert!((b.position.z - 15.0).abs() < 1e-4, "{:?}", b.position);
        assert!(
            (b.fall_start_z - 20.0).abs() < 1e-4,
            "the start rides the frame: {}",
            b.fall_start_z
        );
        assert!((b.facing - (0.5 - 1.0 + std::f32::consts::TAU)).abs() < 1e-5);
        b.change_frame(&deck, 1.0);
        assert!((b.position.z - 85.0).abs() < 1e-4);
        assert!((b.fall_start_z - 90.0).abs() < 1e-4);
        assert!((b.position.x - 12.0).abs() < 1e-4 && (b.position.y + 3.0).abs() < 1e-4);
    }

    /// What holds a body's base in the air (`0x723350`) and what lands with an anim
    /// (`0x73d320`-`0x73d32e`): the start speed, not the speed by now, and the far bit.
    #[test]
    fn a_fall_from_rest_is_none_until_it_is_far() {
        let on = |flags, fall_velocity, flags2, spline: Option<u32>| MoveBlock {
            flags,
            fall_velocity,
            flags2,
            spline: spline.map(|flags| SplineFall {
                flags,
                ..Default::default()
            }),
            ..Default::default()
        };
        for (b, airborne, loud) in [
            (on(0, 0.0, 0, None), false, false),
            (on(0, -7.9, 0, None), false, false),
            (on(FALLING_FAR, 0.0, 0, None), false, false),
            (on(FALLING, 0.0, 0, None), false, false),
            (on(FALLING, -7.9, 0, None), true, true),
            (on(FALLING | FALLING_FAR, 0.0, 0, None), true, true),
            (on(0, 0.0, 0, Some(SPLINE_FALLS)), true, false),
            (
                on(0, 0.0, 0, Some(SPLINE_FALLS | SPLINE_DONE)),
                false,
                false,
            ),
            (on(0, 0.0, 0, Some(SPLINE_PARABOLIC)), false, false),
            (on(0, 0.0, PARABOLIC_3D, Some(SPLINE_PARABOLIC)), true, true),
            (on(0, 0.0, PARABOLIC_3D, None), false, false),
        ] {
            assert_eq!(b.airborne(), airborne, "{:#x} {:?}", b.flags, b.spline);
            assert_eq!(b.lands_loud(), loud, "{:#x} {:?}", b.flags, b.spline);
        }
        let mut b = on(0, -7.9, 0, None);
        b.start_falling(0.0);
        assert!(!b.airborne(), "a step off a ledge");
    }

    #[test]
    fn a_landing_is_soft_on_a_flying_spline_afloat_or_under_feather_fall() {
        let spline = |flags| SplineFall {
            flags,
            ..Default::default()
        };
        let soft = |flags, flags2, sp: Option<SplineFall>| {
            MoveBlock {
                flags,
                flags2,
                spline: sp,
                ..Default::default()
            }
            .lands_soft()
        };
        assert!(!soft(FALLING, 0, None), "a plain fall lands hard");
        assert!(!soft(0x800, 0, None), "ROOT is no soft landing");
        for f in [SWIMMING, SAFE_FALL, DISABLE_GRAVITY] {
            assert!(soft(f, 0, None), "{f:#x}");
        }
        assert!(soft(0, FLOATS, None));
        assert!(soft(0, 0, Some(spline(SPLINE_FLIES))));
        assert!(
            !soft(0, 0, Some(spline(SPLINE_FLIES | SPLINE_DONE))),
            "a finished spline counts for nothing"
        );
        assert!(
            !soft(DISABLE_GRAVITY, FLOATS, Some(spline(SPLINE_FALLS))),
            "a falling spline keeps only swimming and feather fall"
        );
        assert!(soft(SAFE_FALL, 0, Some(spline(SPLINE_FALLS))));
    }

    /// `0x6ef7a0`: the stop time is the normalised delta at the pitch rate, in ms, and the turn's
    /// direction is the delta's sign.
    #[test]
    fn the_pitch_to_angle_stop_times_the_turn_and_its_direction() {
        let b = MoveBlock {
            pitch: 0.0,
            pitch_rate: 2.0,
            ..Default::default()
        };
        assert_eq!(b.pitch_to_angle_stop(1000, 1.0), (1500, true));
        assert_eq!(b.pitch_to_angle_stop(1000, -0.5), (1250, false));
        let past_pi = MoveBlock {
            pitch: 0.0,
            pitch_rate: 1.0,
            ..Default::default()
        };
        let (at, up) = past_pi.pitch_to_angle_stop(1000, 4.0);
        assert!(!up, "past pi the shortest turn is downward");
        assert!(at > 1000 && at < 4000);
    }
}
