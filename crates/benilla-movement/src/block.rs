//! The per-mover movement block, the unit's movement state at `unit+0x788`. Each field names its
//! offset in the block; fields join as the functions that read them are transcribed.

/// A position or direction, three `f32` as the block stores them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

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
    /// `+0x44`: the movement flags, [`crate::flags`].
    pub flags: u32,
    /// `+0x80`: ms since the fall started.
    pub fall_time_ms: u32,
    /// `+0x84`: the height the fall started from.
    pub fall_start_z: f32,
    /// `+0xb8`: the vertical speed at the fall's start, downward positive (a jump's is negative).
    pub fall_velocity: f32,
    /// `+0xbc`: the spline, when one moves the unit.
    pub spline: Option<SplineFall>,
}
