//! BC1 (DXT1) encoding as the reference compresses a character bake: `0x4e9ba0` encodes every
//! level block by block with `0x4e7030` when the CPU has SSE and SSE2 (`0x86bb80() & 0x14`, set
//! from CPUID 1 EDX bits 25 and 26 at `0x86ba41` and `0x86ba57`), which every x86-64 CPU has.
//!
//! The block encoder fits a line through the block's colours and puts both end colours on it:
//!
//! 1. The mean is the 16-pixel sum per channel shifted right by 4, then scaled by the float
//!    nearest 1/255 (`0xa45564`). Every pixel is scaled the same way, minus the mean.
//! 2. The covariance of B, G and R against B, G, R and A, summed row by row, right to left.
//! 3. Eight power iterations from (1, 1, 1, 1), each divided by its largest lane (signed, alpha's
//!    lane included) through `rcpps`, or zeroed when that lane is 0; then the axis is normalised
//!    over all four lanes through `rsqrtps`, or zeroed when the sum of squares is 0.
//! 4. Each pixel's position on the axis is its B, G and R dot the axis. The lowest and highest
//!    position, both taken with 0 among them, give the end colours `mean + axis × t`, scaled by
//!    255, rounded half to even and clamped, then truncated to 5:6:5 (`& 0xf8`, `& 0xfc`).
//! 5. Equal ends give that colour twice and every index 0. Otherwise each pixel's index is its
//!    position rounded half to even on `(t − tmin) × (3 / (tmax − tmin))`: 0 takes the low end,
//!    3 the high end, 1 and 2 the colours a third and two thirds of the way. Colour 0 is always
//!    the larger 5:6:5 value, so the block is always in four-colour mode.
//!
//! `rcpps` and `rsqrtps` are estimates whose low bits differ between CPU makers, so the encoder
//! uses the same instructions where it can: it then gives the reference's blocks bit for bit on
//! the same CPU. Elsewhere it divides exactly, which can move an end or an index by one where a
//! value lands on a rounding edge.

/// The float nearest 1/255, the reference's byte-to-unit scale (`0xa45564`, 0x3b808081).
const INV_255: f32 = f32::from_bits(0x3b80_8081);

/// The block encoder's lane order: the reference's bake is BGRA in memory.
const B: usize = 0;
const G: usize = 1;
const R: usize = 2;

/// Encode one RGBA8 level as BC1 blocks in row order, each 4×4 block as the reference does.
/// A partial edge block, which the reference never encodes, repeats the level's last column or row.
pub fn encode_level(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let (w, h) = (width.max(1) as usize, height.max(1) as usize);
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    let mut out = Vec::with_capacity(bw * bh * 8);
    let mut block = [[0u8; 4]; 16];
    for by in 0..bh {
        for bx in 0..bw {
            for (i, px) in block.iter_mut().enumerate() {
                let x = (bx * 4 + i % 4).min(w - 1);
                let y = (by * 4 + i / 4).min(h - 1);
                let p = (y * w + x) * 4;
                *px = match rgba.get(p..p + 4) {
                    Some(s) => [s[2], s[1], s[0], s[3]],
                    None => [0; 4],
                };
            }
            out.extend_from_slice(&encode_block(&block));
        }
    }
    out
}

/// One block as `0x4e7030` encodes it: 16 BGRA pixels in row order to 8 bytes.
pub(crate) fn encode_block(px: &[[u8; 4]; 16]) -> [u8; 8] {
    // The mean: an integer sum shifted right by 4, then scaled (`0x4e704f`..`0x4e70df`).
    let mut mean = [0f32; 4];
    for (c, m) in mean.iter_mut().enumerate() {
        let sum: u32 = px.iter().map(|p| u32::from(p[c])).sum();
        *m = (sum >> 4) as f32 * INV_255;
    }
    let unit = |p: [u8; 4], c: usize| f32::from(p[c]) * INV_255 - mean[c];

    // The covariance rows B, G and R, each against all four lanes: every row of the block adds
    // its pixels from the right (`0x4e7100`..`0x4e723d`).
    let mut cov = [[0f32; 4]; 3];
    for row in px.as_chunks::<4>().0 {
        for &p in row.iter().rev() {
            let d: [f32; 4] = std::array::from_fn(|c| unit(p, c));
            for (r, cov_r) in cov.iter_mut().enumerate() {
                for (c, v) in cov_r.iter_mut().enumerate() {
                    *v += d[r] * d[c];
                }
            }
        }
    }

    // Eight power iterations, each scaled by the reciprocal estimate of its largest lane
    // (`0x4e7256`..`0x4e72ae`).
    let mut v = [1f32; 4];
    for _ in 0..8 {
        let w: [f32; 4] =
            std::array::from_fn(|c| v[R] * cov[R][c] + v[G] * cov[G][c] + v[B] * cov[B][c]);
        let pair = [
            maxps(w[0], w[1]),
            maxps(w[1], w[0]),
            maxps(w[2], w[3]),
            maxps(w[3], w[2]),
        ];
        let top = [
            maxps(pair[0], pair[2]),
            maxps(pair[1], pair[3]),
            maxps(pair[2], pair[0]),
            maxps(pair[3], pair[1]),
        ];
        let inv = rcp(top);
        v = std::array::from_fn(|c| {
            let r = if top[c] != 0.0 { inv[c] } else { 0.0 };
            r * w[c]
        });
    }
    // Normalised over all four lanes by the inverse square root estimate (`0x4e72b0`..`0x4e72dd`).
    let sq: [f32; 4] = std::array::from_fn(|c| v[c] * v[c]);
    let len2 = (sq[0] + sq[1]) + (sq[2] + sq[3]);
    let inv_len = rsqrt(len2);
    let axis: [f32; 4] = std::array::from_fn(|c| if len2 != 0.0 { inv_len * v[c] } else { 0.0 });

    // Each pixel's position on the axis from its B, G and R; the range starts with 0 in it
    // (`0x4e72e0`..`0x4e741b`: three of the four running minimums and maximums start at 0).
    let mut t = [0f32; 16];
    let (mut tmin, mut tmax) = (0f32, 0f32);
    for (ti, &p) in t.iter_mut().zip(px) {
        *ti = unit(p, B) * axis[B] + unit(p, G) * axis[G] + unit(p, R) * axis[R];
        tmin = tmin.min(*ti);
        tmax = tmax.max(*ti);
    }

    // The ends on the line, rounded, clamped and truncated to 5:6:5 (`0x4e73ee`..`0x4e74a1`).
    let end = |at: f32| -> u16 {
        let e: [u8; 4] =
            std::array::from_fn(|c| cvtps2dq((at * axis[c] + mean[c]) * 255.0).clamp(0, 255) as u8);
        (u16::from(e[R] & 0xf8) << 8) | (u16::from(e[G] & 0xfc) << 3) | u16::from(e[B] >> 3)
    };
    let (high, low) = (end(tmax), end(tmin));
    if high == low {
        return block_bytes(high, low, 0);
    }

    // Indices by rounding each position on three steps; codes so that colour 0 is the high end
    // (`0x4e74b1`..`0x4e7626`).
    let scale = 3.0 / (tmax - tmin);
    let mut indices = 0u32;
    for (i, &ti) in t.iter().enumerate() {
        indices |= code(cvtps2dq((ti - tmin) * scale)) << (2 * i);
    }
    indices ^= 0x5555_5555;
    // Colour 0 must be the larger: swap the ends and their codes (`0x4e762b`..`0x4e7635`).
    if high < low {
        block_bytes(low, high, indices ^ 0x5555_5555)
    } else {
        block_bytes(high, low, indices)
    }
}

/// A block's 8 bytes: colour 0, colour 1, then 2 bits per pixel in row order.
fn block_bytes(c0: u16, c1: u16, indices: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[..2].copy_from_slice(&c0.to_le_bytes());
    b[2..4].copy_from_slice(&c1.to_le_bytes());
    b[4..].copy_from_slice(&indices.to_le_bytes());
    b
}

/// A step 0..=3 on the line (low end first) to its 2-bit code before the final flip: the
/// reference adds `(q + 1) >> 1` in 16 bits, saturates to a byte and keeps the low 2 bits
/// (`0x4e7512`..`0x4e7621`), so 0, 1, 2, 3 give 0, 2, 3, 1.
pub(crate) fn code(q: i32) -> u32 {
    let q = q.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    let half = ((q as u16).wrapping_add(1) >> 1) as i16;
    let m = q
        .wrapping_add(half)
        .clamp(i16::from(i8::MIN), i16::from(i8::MAX)) as i8;
    u32::from(m as u8 & 3)
}

/// `cvtps2dq` under the default rounding: nearest, ties to even; NaN or out of range gives
/// `i32::MIN`.
pub(crate) fn cvtps2dq(x: f32) -> i32 {
    if x.is_nan() || !(-2_147_483_648.0..2_147_483_648.0).contains(&x) {
        i32::MIN
    } else {
        x.round_ties_even() as i32
    }
}

/// `maxps` per lane: the first operand when it is greater, else the second.
fn maxps(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else {
        b
    }
}

/// The reference's `rcpps`, the CPU's own estimate where there is one.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "x86", target_feature = "sse")
))]
fn rcp(x: [f32; 4]) -> [f32; 4] {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::{_mm_loadu_ps, _mm_rcp_ps, _mm_storeu_ps};
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::{_mm_loadu_ps, _mm_rcp_ps, _mm_storeu_ps};
    let mut out = [0f32; 4];
    // SAFETY: SSE is enabled for this target, and both pointers cover four floats.
    unsafe { _mm_storeu_ps(out.as_mut_ptr(), _mm_rcp_ps(_mm_loadu_ps(x.as_ptr()))) };
    out
}

/// The reference's `rsqrtps`, the CPU's own estimate where there is one.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "x86", target_feature = "sse")
))]
fn rsqrt(x: f32) -> f32 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::{_mm_cvtss_f32, _mm_rsqrt_ps, _mm_set1_ps};
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::{_mm_cvtss_f32, _mm_rsqrt_ps, _mm_set1_ps};
    // SAFETY: SSE is enabled for this target (part of the x86_64 baseline).
    unsafe { _mm_cvtss_f32(_mm_rsqrt_ps(_mm_set1_ps(x))) }
}

/// Without SSE, an exact reciprocal in place of the estimate.
#[cfg(not(any(
    target_arch = "x86_64",
    all(target_arch = "x86", target_feature = "sse")
)))]
fn rcp(x: [f32; 4]) -> [f32; 4] {
    x.map(|v| 1.0 / v)
}

/// Without SSE, an exact inverse square root in place of the estimate.
#[cfg(not(any(
    target_arch = "x86_64",
    all(target_arch = "x86", target_feature = "sse")
)))]
fn rsqrt(x: f32) -> f32 {
    1.0 / x.sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A level of `w`×`h` RGBA pixels from `f(x, y)`.
    fn level(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = f(x, y);
                out.extend_from_slice(&[r, g, b, 255]);
            }
        }
        out
    }

    /// One colour truncates to 5:6:5 (R 7 → 0, G 130 → 32, B 255 → 31) and both colours are it,
    /// every index 0; rounding would make R 1.
    #[test]
    fn a_flat_block_truncates_to_565_with_equal_ends() {
        let px = level(4, 4, |_, _| [7, 130, 255]);
        assert_eq!(
            encode_level(4, 4, &px),
            [0x1f, 0x04, 0x1f, 0x04, 0, 0, 0, 0]
        );
    }

    /// G 128 and 129 in a checker: the mean is floored to 128, the range keeps 0 as its low end,
    /// and both ends truncate to G 32, so the block is flat.
    #[test]
    fn ends_that_truncate_alike_give_a_flat_block() {
        let px = level(4, 4, |x, y| [0, 128 + ((x + y) % 2) as u8, 0]);
        assert_eq!(
            encode_level(4, 4, &px),
            [0x00, 0x04, 0x00, 0x04, 0, 0, 0, 0]
        );
    }

    /// G steps 40, 90, 140, 190 across the columns, R alternates 100 and 140 down the rows: the
    /// line follows G through the mean, so both ends keep the mean's R 120 (5:6:5 15), not an
    /// extreme pixel's 100 or 140. High end G 190 (47) is colour 0, low end G 40 (10) colour 1;
    /// columns 0..3 take codes 1, 3, 2, 0, each row 0b00_10_11_01.
    #[test]
    fn the_ends_lie_on_the_fitted_line() {
        let px = level(4, 4, |x, y| {
            [100 + 40 * (y % 2) as u8, 40 + 50 * x as u8, 0]
        });
        assert_eq!(
            encode_level(4, 4, &px),
            [0xe0, 0x7d, 0x40, 0x79, 0x2d, 0x2d, 0x2d, 0x2d]
        );
    }

    /// Down the rows G rises 60, 110, 160, 210 while R falls 200, 190, 180, 170, B 30: the high
    /// end (R 170, G 210) is the smaller 5:6:5 value 0xae83, so the ends swap and the low end
    /// (R 200, G 60) 0xc9e3 is colour 0. Rows 0..3 take codes 0, 2, 3, 1.
    #[test]
    fn colour_0_is_the_larger_end_in_four_colour_mode() {
        let px = level(4, 4, |_, y| [200 - 10 * y as u8, 60 + 50 * y as u8, 30]);
        assert_eq!(
            encode_level(4, 4, &px),
            [0xe3, 0xc9, 0x83, 0xae, 0x00, 0xaa, 0xff, 0x55]
        );
    }

    /// Fourteen pixels R 130, G 68, B 37 and the last two R 132, G 67, B 38: the floored mean
    /// R 130, G 67, B 37 lies below every pixel on the line, so the range keeps 0 as its low end
    /// and the low end is the mean (0x8204), the high end G 68 (0x8224). The last two sit a fifth
    /// of the way up and take code 3, the colour a third of the way; ranged over the pixels alone
    /// they would be the low end itself, code 1.
    #[test]
    fn the_range_keeps_the_mean_when_every_pixel_lies_on_one_side() {
        let px = level(4, 4, |x, y| {
            if y * 4 + x < 14 {
                [130, 68, 37]
            } else {
                [132, 67, 38]
            }
        });
        assert_eq!(
            encode_level(4, 4, &px),
            [0x24, 0x82, 0x04, 0x82, 0x00, 0x00, 0x00, 0xf0]
        );
    }

    /// The index is the position rounded half to even: 0.5 → 0, 1.5 → 2, 2.5 → 2; the steps map
    /// to codes 0, 2, 3, 1 before the flip.
    #[test]
    fn indices_round_half_to_even() {
        assert_eq!(cvtps2dq(0.5), 0);
        assert_eq!(cvtps2dq(1.5), 2);
        assert_eq!(cvtps2dq(2.5), 2);
        assert_eq!(cvtps2dq(2.5001), 3);
        assert_eq!([0, 1, 2, 3].map(code), [0, 2, 3, 1]);
    }

    /// Blocks are written in row order, a partial one repeating the edge: an 8×4 level of two flat
    /// colours gives two blocks, and a 2×2 level one.
    #[test]
    fn blocks_are_in_row_order() {
        let px = level(8, 4, |x, _| if x < 4 { [255, 0, 0] } else { [0, 0, 255] });
        let out = encode_level(8, 4, &px);
        assert_eq!(&out[..4], &[0x00, 0xf8, 0x00, 0xf8]);
        assert_eq!(&out[8..12], &[0x1f, 0x00, 0x1f, 0x00]);
        assert_eq!(
            encode_level(2, 2, &level(2, 2, |_, _| [255, 0, 0])).len(),
            8
        );
    }
}
