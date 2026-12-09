//! The client's float model. 12340 runs the x87 at 53-bit precision, round to nearest, every
//! exception masked (control word `0x027f`: the runtime start `0x40f264` and the entry `0x406d70`
//! set it, and the Direct3D device is created with `D3DCREATE_FPU_PRESERVE`, `0x68f4d4` and
//! `0x6a1184`). The movement code uses no SSE.
//!
//! So an operation on the stack rounds to `f64`, and only a store to a 32-bit slot
//! (`fstp dword`) rounds to `f32`. A transcription computes in `f64`, keeps the client's operand
//! order (an add or multiply is commutative, but a regrouped sum is a different sum), and
//! converts to `f32` exactly where the binary stores. A function that returns in `ST(0)` returns
//! `f64`.
//!
//! The x87 keeps a 15-bit exponent even at 53-bit precision, so a result below `f64`'s normal
//! range rounds differently; no value in the movement math comes near it.
//!
//! An x87 compare also orders NaN: each branch here is written so a NaN takes the path the
//! binary's flag test takes, which is not always the path of the C comparison that the
//! reconstructed source spells.

/// A `u32` count loaded by `fild` with the binary's `+2^32` fix-up for a negative read
/// (`fadd [0x9e23ac]`), which together are exact.
#[inline]
pub fn fild_u32(v: u32) -> f64 {
    f64::from(v)
}

/// Milliseconds to seconds as the client converts them: the count by `fild`, times `0.001f`
/// (`0x9e1134`), which is `0.0010000000474974513` and not `0.001`.
#[inline]
pub fn ms_to_s(ms: u32) -> f64 {
    fild_u32(ms) * f64::from(MS_TO_S)
}

/// A store to a 32-bit slot, `fstp dword`.
#[inline]
pub fn store(v: f64) -> f32 {
    v as f32
}

/// `0.001`, the ms-to-seconds factor (`0x9e1134`).
pub const MS_TO_S: f32 = f32::from_bits(0x3a83_126f);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seconds_factor_is_the_f32_constant() {
        assert_eq!(f64::from(MS_TO_S), 0.001_000_000_047_497_451_3);
        assert_eq!(ms_to_s(1000), 1000.0 * 0.001_000_000_047_497_451_3);
    }

    #[test]
    fn a_count_with_the_top_bit_set_loads_unsigned() {
        assert_eq!(fild_u32(0x8000_0000), 2_147_483_648.0);
        assert_eq!(fild_u32(u32::MAX), 4_294_967_295.0);
    }

    #[test]
    fn a_store_rounds_to_nearest_f32() {
        assert_eq!(store(0.1).to_bits(), 0.1f32.to_bits());
        assert_eq!(store(1.0 + f64::EPSILON).to_bits(), 1.0f32.to_bits());
    }
}
