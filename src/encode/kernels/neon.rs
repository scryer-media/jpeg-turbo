// The transform is ported from libjpeg-turbo, commit a09e1684e478,
// `src/jfdctint.c`:
//
//   jfdctint.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1991-1996, Thomas G. Lane.
//     libjpeg-turbo Modifications:
//     Copyright (C) 2015, 2020, 2022, D. R. Commander.
//
//   For conditions of distribution and use, see the accompanying README.ijg
//   file.
//
// Changed here: written in Rust with vector instructions, for 8-bit samples
// only, and with 16 bits for a value where that is exact.

//! For AArch64, all of whose CPUs that Rust's targets are for have NEON.

use core::arch::aarch64::*;

use super::super::tables::ZIGZAG;

/// The bytes of the coefficients in zigzag order, as places in a table of the
/// 64 bytes of four rows. The first table starts at the first row, the second
/// at the fifth. What is in the other one has a place outside.
const PLACES: [[[u8; 16]; 8]; 2] = {
    let mut places = [[[0xFF; 16]; 8]; 2];
    let mut at = 0;
    while at < 64 {
        let place = ZIGZAG[at] as usize;
        let byte = (place % 32 * 2) as u8;
        places[place / 32][at / 8][at % 8 * 2] = byte;
        places[place / 32][at / 8][at % 8 * 2 + 1] = byte + 1;
        at += 1;
    }
    places
};

/// See [`forward`](super::super::fdct::forward). The samples, less 128, must be
/// from -158 to 158.
///
/// With that the sums of 16 bits do not overflow: the first pass gives at most
/// 8 * 4 * 158 = 5056, and the second adds up at most four of these before it
/// goes to 32 bits.
#[target_feature(enable = "neon")]
pub(in super::super) fn forward(samples: &[i16; 64]) -> [i16; 64] {
    let mut rows = [vdupq_n_s16(0); 8];
    for (row, samples) in rows.iter_mut().zip(samples.as_chunks::<8>().0) {
        // SAFETY: the pointer is that of eight values, which is what is read.
        *row = unsafe { vld1q_s16(samples.as_ptr()) };
    }
    let rows = pass::<true, 11>(transpose(rows));
    let rows = pass::<false, 15>(transpose(rows)).map(|row| vreinterpretq_u8_s16(row));
    let first = uint8x16x4_t(rows[0], rows[1], rows[2], rows[3]);
    let second = uint8x16x4_t(rows[4], rows[5], rows[6], rows[7]);
    let mut out = [0; 64];
    let places = PLACES[0].iter().zip(&PLACES[1]);
    for (out, (low, high)) in out.as_chunks_mut::<8>().0.iter_mut().zip(places) {
        // SAFETY: each pointer is that of 16 bytes, which is what is read and
        // what is written. `out` is borrowed for writing.
        unsafe {
            let values = vqtbl4q_u8(first, vld1q_u8(low.as_ptr()));
            let values = vqtbx4q_u8(values, second, vld1q_u8(high.as_ptr()));
            vst1q_s16(out.as_mut_ptr(), vreinterpretq_s16_u8(values));
        }
    }
    out
}

#[inline]
#[target_feature(enable = "neon")]
fn transpose(rows: [int16x8_t; 8]) -> [int16x8_t; 8] {
    let [a, b, c, d, e, f, g, h] = rows;
    // Pairs of values, then of pairs, then of halves.
    let two = |a, b| {
        let both = vtrnq_s16(a, b);
        (vreinterpretq_s32_s16(both.0), vreinterpretq_s32_s16(both.1))
    };
    let four = |a, b| {
        let both = vtrnq_s32(a, b);
        (vreinterpretq_s64_s32(both.0), vreinterpretq_s64_s32(both.1))
    };
    let ((ab0, ab1), (cd0, cd1)) = (two(a, b), two(c, d));
    let ((ef0, ef1), (gh0, gh1)) = (two(e, f), two(g, h));
    let ((top0, top2), (top1, top3)) = (four(ab0, cd0), four(ab1, cd1));
    let ((low0, low2), (low1, low3)) = (four(ef0, gh0), four(ef1, gh1));
    let left = |a, b| vreinterpretq_s16_s64(vtrn1q_s64(a, b));
    let right = |a, b| vreinterpretq_s16_s64(vtrn2q_s64(a, b));
    [
        left(top0, low0),
        left(top1, low1),
        left(top2, low2),
        left(top3, low3),
        right(top0, low0),
        right(top1, low1),
        right(top2, low2),
        right(top3, low3),
    ]
}

/// One pass of [`forward`](super::super::fdct::forward), with the constants of
/// sums multiplied out. `BITS` of fraction are rounded away.
#[inline]
#[target_feature(enable = "neon")]
fn pass<const FIRST: bool, const BITS: i32>(d: [int16x8_t; 8]) -> [int16x8_t; 8] {
    /// `a * x + b * y`, rounded.
    #[inline]
    #[target_feature(enable = "neon")]
    fn two<const BITS: i32>(a: int16x8_t, x: i16, b: int16x8_t, y: i16) -> int16x8_t {
        let low = vmlal_n_s16(vmull_n_s16(vget_low_s16(a), x), vget_low_s16(b), y);
        let high = vmlal_high_n_s16(vmull_high_n_s16(a, x), b, y);
        vrshrn_high_n_s32::<BITS>(vrshrn_n_s32::<BITS>(low), high)
    }

    let (tmp0, tmp7) = (vaddq_s16(d[0], d[7]), vsubq_s16(d[0], d[7]));
    let (tmp1, tmp6) = (vaddq_s16(d[1], d[6]), vsubq_s16(d[1], d[6]));
    let (tmp2, tmp5) = (vaddq_s16(d[2], d[5]), vsubq_s16(d[2], d[5]));
    let (tmp3, tmp4) = (vaddq_s16(d[3], d[4]), vsubq_s16(d[3], d[4]));

    let (tmp10, tmp13) = (vaddq_s16(tmp0, tmp3), vsubq_s16(tmp0, tmp3));
    let (tmp11, tmp12) = (vaddq_s16(tmp1, tmp2), vsubq_s16(tmp1, tmp2));
    let (out0, out4) = if FIRST {
        (
            vshlq_n_s16::<2>(vaddq_s16(tmp10, tmp11)),
            vshlq_n_s16::<2>(vsubq_s16(tmp10, tmp11)),
        )
    } else {
        let low = vaddl_s16(vget_low_s16(tmp10), vget_low_s16(tmp11));
        let high = vaddl_high_s16(tmp10, tmp11);
        let sum = vrshrn_high_n_s32::<2>(vrshrn_n_s32::<2>(low), high);
        let low = vsubl_s16(vget_low_s16(tmp10), vget_low_s16(tmp11));
        let high = vsubl_high_s16(tmp10, tmp11);
        (sum, vrshrn_high_n_s32::<2>(vrshrn_n_s32::<2>(low), high))
    };
    let out2 = two::<BITS>(tmp13, 4433 + 6270, tmp12, 4433);
    let out6 = two::<BITS>(tmp13, 4433, tmp12, 4433 - 15137);

    let (z3, z4) = (vaddq_s16(tmp4, tmp6), vaddq_s16(tmp5, tmp7));
    let sums = |x, y| {
        (
            vmlal_n_s16(vmull_n_s16(vget_low_s16(z3), x), vget_low_s16(z4), y),
            vmlal_high_n_s16(vmull_high_n_s16(z3, x), z4, y),
        )
    };
    let (z3, z4) = (sums(9633 - 16069, 9633), sums(9633, 9633 - 3196));
    let odd = |z: (int32x4_t, int32x4_t), a, x, b, y| {
        let low = vmlal_n_s16(vmlal_n_s16(z.0, vget_low_s16(a), x), vget_low_s16(b), y);
        let high = vmlal_high_n_s16(vmlal_high_n_s16(z.1, a, x), b, y);
        vrshrn_high_n_s32::<BITS>(vrshrn_n_s32::<BITS>(low), high)
    };
    [
        out0,
        odd(z4, tmp7, 12299 - 7373, tmp4, -7373),
        out2,
        odd(z3, tmp6, 25172 - 20995, tmp5, -20995),
        out4,
        odd(z4, tmp5, 16819 - 20995, tmp6, -20995),
        out6,
        odd(z3, tmp4, 2446 - 7373, tmp7, -7373),
    ]
}

/// See [`ycbcr_row`](super::super::samples::ycbcr_row). Converts as many pixels
/// as make whole vectors, and gives their number.
#[target_feature(enable = "neon")]
pub(in super::super) fn ycbcr_row<const N: usize>(
    pixels: &[u8],
    luma: &mut [u8],
    cb: &mut [u8],
    cr: &mut [u8],
) -> usize {
    const { assert!(N == 3 || N == 4) };
    let mut done = 0;
    let planes = luma.as_chunks_mut::<16>().0.iter_mut();
    let planes = planes.zip(cb.as_chunks_mut::<16>().0);
    let planes = planes.zip(cr.as_chunks_mut::<16>().0);
    for (pixels, ((luma, cb), cr)) in pixels.chunks_exact(16 * N).zip(planes) {
        // SAFETY: `pixels` has 16 pixels of `N` bytes, which is what is read.
        let (r, g, b) = unsafe {
            if N == 3 {
                let uint8x16x3_t(r, g, b) = vld3q_u8(pixels.as_ptr());
                (r, g, b)
            } else {
                let uint8x16x4_t(r, g, b, _) = vld4q_u8(pixels.as_ptr());
                (r, g, b)
            }
        };
        let low = ycbcr(
            vmovl_u8(vget_low_u8(r)),
            vmovl_u8(vget_low_u8(g)),
            vmovl_u8(vget_low_u8(b)),
        );
        let high = ycbcr(vmovl_high_u8(r), vmovl_high_u8(g), vmovl_high_u8(b));
        // SAFETY: each pointer is that of 16 bytes borrowed for writing, which
        // is what is written.
        unsafe {
            vst1q_u8(luma.as_mut_ptr(), vuzp1q_u8(low[0], high[0]));
            vst1q_u8(cb.as_mut_ptr(), vuzp1q_u8(low[1], high[1]));
            vst1q_u8(cr.as_mut_ptr(), vuzp1q_u8(low[2], high[2]));
        }
        done += 16;
    }
    done
}

/// Eight pixels. The low byte of each 16 bits is a sample, and the high one is
/// zero.
#[inline]
#[target_feature(enable = "neon")]
fn ycbcr(r: uint16x8_t, g: uint16x8_t, b: uint16x8_t) -> [uint8x16_t; 3] {
    use super::super::samples::{CENTRE, HALF, fix};

    const fn factor(x: f64) -> u16 {
        fix(x) as u16
    }
    let (rl, gl, bl) = (vget_low_u16(r), vget_low_u16(g), vget_low_u16(b));

    let half = vdupq_n_u32(HALF as u32);
    let low = vmlal_n_u16(half, rl, factor(0.299));
    let low = vmlal_n_u16(low, gl, factor(0.587));
    let low = vmlal_n_u16(low, bl, factor(0.114));
    let high = vmlal_high_n_u16(half, r, factor(0.299));
    let high = vmlal_high_n_u16(high, g, factor(0.587));
    let high = vmlal_high_n_u16(high, b, factor(0.114));
    let luma = vuzp2q_u16(vreinterpretq_u16_u32(low), vreinterpretq_u16_u32(high));

    // What is taken away is never more than the centre.
    let centre = vdupq_n_u32(CENTRE as u32);
    let chroma = |more, more_low, less: [(uint16x8_t, uint16x4_t, u16); 2]| {
        let mut low = vmlal_n_u16(centre, more_low, factor(0.5));
        let mut high = vmlal_high_n_u16(centre, more, factor(0.5));
        for (less, less_low, by) in less {
            low = vmlsl_n_u16(low, less_low, by);
            high = vmlsl_high_n_u16(high, less, by);
        }
        let both = vuzp2q_u16(vreinterpretq_u16_u32(low), vreinterpretq_u16_u32(high));
        vreinterpretq_u8_u16(both)
    };
    let cb = chroma(b, bl, [(r, rl, factor(0.16874)), (g, gl, factor(0.33126))]);
    let cr = chroma(r, rl, [(g, gl, factor(0.41869)), (b, bl, factor(0.08131))]);
    [vreinterpretq_u8_u16(luma), cb, cr]
}
