//! The per-mover movement block, the unit's movement state at `unit+0x788`. Each field names its
//! offset in the block; fields join as the functions that read them are transcribed.

use crate::flags::SPLINE_ELEVATION;
use crate::math::Vec3;

/// The step height of a unit the client does not control (`0xa4040c`).
const UNCONTROLLED_STEP_HEIGHT: f32 = 2.0;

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
}

/// The movement block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MoveBlock {
    /// `+0x10`: the position, in the transport's frame when on one.
    pub position: Vec3,
    /// `+0x24`: the pitch, radians.
    pub pitch: f32,
    /// `+0x38`: the normal of the floor the body stands among
    /// ([`crate::ground::settle_floor_normal`]).
    pub floor_normal: Vec3,
    /// `+0x44`: the movement flags, [`crate::flags`].
    pub flags: u32,
    /// `+0x48`: the second flag word, [`crate::flags`].
    pub flags2: u16,
    /// `+0x80`: ms since the fall started.
    pub fall_time_ms: u32,
    /// `+0x84`: the height the fall started from.
    pub fall_start_z: f32,
    /// `+0x88`: the height a climb started from, while [`SPLINE_ELEVATION`] is set.
    pub climb_start_z: f32,
    /// `+0xb8`: the vertical speed at the fall's start, downward positive (a jump's is negative).
    pub fall_velocity: f32,
    /// `+0xbc`: the spline, when one moves the unit.
    pub spline: Option<SplineFall>,
    /// `+0xc8`: the collision body's half-width.
    pub collision_radius: f32,
    /// `+0xcc`: the collision body's height.
    pub collision_height: f32,
    /// `+0xd0`: how high a step the unit climbs, for a unit the client controls.
    pub step_height: f32,
}

impl MoveBlock {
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
}
