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

/// A store to a 32-bit integer slot, `fistp dword`: round half to even, and the integer
/// indefinite `0x80000000` for a NaN or a value out of range.
#[inline]
pub fn fistp(v: f64) -> i32 {
    let r = v.round_ties_even();
    if (-2_147_483_648.0..2_147_483_648.0).contains(&r) {
        r as i32
    } else {
        i32::MIN
    }
}

/// A double to an integer by truncation (`0x88b9c0`), the integer indefinite out of range.
#[inline]
pub fn truncate(v: f64) -> i32 {
    let t = v.trunc();
    if (-2_147_483_648.0..2_147_483_648.0).contains(&t) {
        t as i32
    } else {
        i32::MIN
    }
}

/// `fsincos` on an `f32` angle, each result stored by `fstp dword`: `(sin, cos)`. The instruction
/// works in the 64-bit significand whatever the precision control, so only the processor's own
/// gives its bits.
///
/// Deviation: a target without the x87 takes `f64` `sin` and `cos` rounded to `f32`, which can
/// differ in the last bit.
#[inline]
pub fn fsincos(angle: f32) -> (f32, f32) {
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    {
        let (mut s, mut c) = (0f32, 0f32);
        // SAFETY: the x87 is part of every x86 and x86_64 processor; the block loads one value,
        // leaves two and stores both, so the register stack is empty again at its end.
        unsafe {
            core::arch::asm!(
                "fld dword ptr [{a}]",
                "fsincos",
                "fstp dword ptr [{c}]",
                "fstp dword ptr [{s}]",
                a = in(reg) &angle,
                c = in(reg) &mut c,
                s = in(reg) &mut s,
                out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
                out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
                options(nostack),
            );
        }
        (s, c)
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    {
        let a = f64::from(angle);
        (a.sin() as f32, a.cos() as f32)
    }
}

/// `fpatan` on two `f32` loads, `atan2(y, x)`, stored by `fstp dword`. Like `fsincos` it works
/// in the 64-bit significand whatever the precision control.
///
/// Deviation: a target without the x87 takes `f64` `atan2` rounded to `f32`, which can differ in
/// the last bit.
#[inline]
pub fn fpatan(y: f32, x: f32) -> f32 {
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    {
        let mut r = 0f32;
        // SAFETY: the block loads two values, `fpatan` leaves one and the store pops it, so the
        // register stack is empty again at its end.
        unsafe {
            core::arch::asm!(
                "fld dword ptr [{y}]",
                "fld dword ptr [{x}]",
                "fpatan",
                "fstp dword ptr [{r}]",
                y = in(reg) &y,
                x = in(reg) &x,
                r = in(reg) &mut r,
                out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
                out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
                options(nostack),
            );
        }
        r
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    {
        f64::from(y).atan2(f64::from(x)) as f32
    }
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
    fn an_integer_store_rounds_half_to_even_and_overflows_to_indefinite() {
        assert_eq!(fistp(2.5), 2);
        assert_eq!(fistp(3.5), 4);
        assert_eq!(fistp(-0.5), 0);
        assert_eq!(fistp(f64::NAN), i32::MIN);
        assert_eq!(fistp(3e9), i32::MIN);
    }

    #[test]
    fn the_sine_and_cosine_are_the_rounded_values() {
        for a in [0.0f32, 0.5, 1.0, 3.0, -2.0, 6.0] {
            let (s, c) = fsincos(a);
            assert!((f64::from(s) - f64::from(a).sin()).abs() < 1e-7, "{a}");
            assert!((f64::from(c) - f64::from(a).cos()).abs() < 1e-7, "{a}");
        }
        assert_eq!(fsincos(0.0), (0.0, 1.0));
    }

    #[test]
    fn a_store_rounds_to_nearest_f32() {
        assert_eq!(store(0.1).to_bits(), 0.1f32.to_bits());
        assert_eq!(store(1.0 + f64::EPSILON).to_bits(), 1.0f32.to_bits());
    }
}
