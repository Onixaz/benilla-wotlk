//! The map layer's one SSE instruction. Where the processor reports SSE (`0x79efb7` sets
//! `0xcf08f8`), the client normalises a facet's plane with `rsqrtss`, an approximation whose bits
//! are the processor's own; every other step of that path is x87 ([`crate::x87`]).

/// `rsqrtss`: the processor's approximate `1/√x`.
///
/// Deviation: a target without the instruction takes `1/√x` rounded to `f32`, which differs from
/// any processor's approximation in its low bits.
#[inline]
pub fn rsqrtss(x: f32) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::{_mm_cvtss_f32, _mm_rsqrt_ss, _mm_set_ss};
        // SAFETY: SSE is part of the x86_64 baseline.
        unsafe { _mm_cvtss_f32(_mm_rsqrt_ss(_mm_set_ss(x))) }
    }
    #[cfg(all(target_arch = "x86", target_feature = "sse"))]
    {
        use core::arch::x86::{_mm_cvtss_f32, _mm_rsqrt_ss, _mm_set_ss};
        // SAFETY: the target enables SSE.
        unsafe { _mm_cvtss_f32(_mm_rsqrt_ss(_mm_set_ss(x))) }
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "x86", target_feature = "sse")
    )))]
    {
        (1.0 / f64::from(x).sqrt()) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_approximation_is_within_its_documented_error() {
        // Intel and AMD both bound the relative error by 1.5 · 2⁻¹².
        for x in [1.0f32, 2.0, 0.25, 123.456, 1e-3, 7.5e5] {
            let exact = 1.0 / f64::from(x).sqrt();
            let err = (f64::from(rsqrtss(x)) - exact).abs() / exact;
            assert!(err <= 1.5 / 4096.0, "{x}: {err}");
        }
    }
}
