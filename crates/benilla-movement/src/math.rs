//! The stored shapes the layer works on: vectors, planes and the world's facets, each in `f32`
//! as the client keeps them in memory. Arithmetic on them is written out per function, in the
//! client's order ([`crate::x87`]), so these types carry no operators.

/// A position or direction, three `f32`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

/// A direction on the ground plane, two `f32`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// A plane `n·p + d = 0`; a point is inside it when `n·p + d ≤ 0`. 16 bytes, `n` then `d`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Plane {
    pub n: Vec3,
    pub d: f32,
}

impl Plane {
    pub const fn new(n: Vec3, d: f32) -> Self {
        Self { n, d }
    }
}

/// An axis-aligned box, `min` then `max` (24 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub min: Vec3,
    pub max: Vec3,
}

impl Bounds {
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    /// The box around both (`0x715130`): per axis `other`'s side unless it lies inside this one's
    /// (`0x714d10`, `0x714d70`), so a NaN in `other` wins.
    pub fn union(&self, other: &Bounds) -> Bounds {
        let lo = |a: f32, b: f32| if b > a { a } else { b };
        let hi = |a: f32, b: f32| if b < a { a } else { b };
        Bounds::new(
            Vec3::new(
                lo(self.min.x, other.min.x),
                lo(self.min.y, other.min.y),
                lo(self.min.z, other.min.z),
            ),
            Vec3::new(
                hi(self.max.x, other.max.x),
                hi(self.max.y, other.max.y),
                hi(self.max.z, other.max.z),
            ),
        )
    }
}

/// A 4×4 transform as the client stores it: rows `a`, `b`, `c`, then `d`, the translation; a
/// point transforms as a row, `p·M`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Matrix {
    pub rows: [[f32; 4]; 4],
}

/// One world triangle as the movement facet list holds it: its plane, then its three vertices
/// (a 0x34-byte record).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facet {
    pub plane: Plane,
    pub v: [Vec3; 3],
}
