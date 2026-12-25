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

use super::super::{quant::MAX_COEFFICIENT, tables::ZIGZAG};

/// The coefficients `at * 8` and seven more of the zigzag order, as places in a
/// table of the bytes of four rows from `first` on. What is in another row has a
/// place outside.
const fn places(at: usize, first: usize) -> [u8; 16] {
    let mut places = [0xFF; 16];
    let mut n = 0;
    while n < 8 {
        let place = ZIGZAG[at * 8 + n] as usize;
        if place / 8 >= first && place / 8 < first + 4 {
            let byte = ((place - first * 8) * 2) as u8;
            places[n * 2] = byte;
            places[n * 2 + 1] = byte + 1;
        }
        n += 1;
    }
    places
}

/// See [`forward`](super::super::fdct::forward). The samples, less 128, must be
/// from -158 to 158.
#[target_feature(enable = "neon")]
pub(in super::super) fn forward(samples: &[i16; 64]) -> [i16; 64] {
    let mut rows = [vdupq_n_s16(0); 8];
    for (row, samples) in rows.iter_mut().zip(samples.as_chunks::<8>().0) {
        // SAFETY: the pointer is that of eight values, which is what is read.
        *row = unsafe { vld1q_s16(samples.as_ptr()) };
    }
    transform(rows)
}

/// See [`forward_bytes`](super::super::fdct::forward_bytes).
#[inline]
#[target_feature(enable = "neon")]
pub(in super::super) fn forward_bytes(
    samples: &[u8],
    line: usize,
    or_white: bool,
) -> Option<[i16; 64]> {
    assert!(line <= 1 << 17 && samples.len() >= 7 * line + 8);
    let mut rows = [vdup_n_u8(0); 8];
    for (number, row) in rows.iter_mut().enumerate() {
        // SAFETY: the row starts at 7 * line at the most, and `samples` has all
        // of its eight bytes.
        *row = unsafe { vld1_u8(samples.as_ptr().add(number * line)) };
    }
    if or_white {
        let [a, b, c, d, e, f, g, h] = rows;
        let top = vmax_u8(vmax_u8(a, b), vmax_u8(c, d));
        let bottom = vmax_u8(vmax_u8(e, f), vmax_u8(g, h));
        if vmaxv_u8(vmax_u8(top, bottom)) == 255 {
            return None;
        }
    }
    let centre = vdup_n_u8(128);
    Some(transform(
        rows.map(|row| vreinterpretq_s16_u16(vsubl_u8(row, centre))),
    ))
}

/// With samples from -158 to 158 the sums of 16 bits do not overflow: the first
/// pass gives at most 8 * 4 * 158 = 5056, and the second adds up at most four of
/// these before it goes to 32 bits.
#[inline]
#[target_feature(enable = "neon")]
fn transform(rows: [int16x8_t; 8]) -> [i16; 64] {
    let factors = Factors::new();
    let rows = pass::<true, 11>(transpose(rows), &factors);
    let rows = pass::<false, 15>(transpose(rows), &factors);

    let [a, b, c, d, e, f, g, h] = rows.map(|row| vreinterpretq_u8_s16(row));
    let pick = |rows, places: &[u8; 16]| {
        // SAFETY: the pointer is that of 16 bytes, which is what is read.
        let places = unsafe { vld1q_u8(places.as_ptr()) };
        vreinterpretq_s16_u8(vqtbl4q_u8(rows, places))
    };
    let (top, bottom) = (uint8x16x4_t(a, b, c, d), uint8x16x4_t(e, f, g, h));
    // Up to two of eight are in none of the four rows.
    let two = pick(uint8x16x4_t(d, e, f, g), const { &places(2, 3) });
    let two = vcopyq_laneq_s16::<0, 4>(two, rows[1]);
    let five = pick(uint8x16x4_t(b, c, d, e), const { &places(5, 1) });
    let five = vcopyq_laneq_s16::<6, 4>(five, rows[5]);
    let out = [
        pick(top, const { &places(0, 0) }),
        vcopyq_laneq_s16::<2, 0>(pick(top, const { &places(1, 0) }), rows[4]),
        vcopyq_laneq_s16::<1, 3>(two, rows[2]),
        pick(top, const { &places(3, 0) }),
        pick(bottom, const { &places(4, 4) }),
        vcopyq_laneq_s16::<7, 3>(five, rows[6]),
        vcopyq_laneq_s16::<5, 7>(pick(bottom, const { &places(6, 4) }), rows[3]),
        pick(bottom, const { &places(7, 4) }),
    ];
    let mut block = [0; 64];
    for (block, row) in block.as_chunks_mut::<8>().0.iter_mut().zip(out) {
        // SAFETY: the pointer is that of eight values borrowed for writing,
        // which is what is written.
        unsafe { vst1q_s16(block.as_mut_ptr(), row) };
    }
    block
}

/// See [`Quantizer::quantize`](super::super::quant::Quantizer::quantize), but
/// for the DC coefficient that goes further down.
#[inline]
#[target_feature(enable = "neon")]
pub(in super::super) fn quantize(
    coefficients: &[i16; 64],
    half: &[u16; 64],
    factor: &[u16; 64],
    scale: &[u16; 64],
) -> [i16; 64] {
    let most = vdupq_n_s16(MAX_COEFFICIENT as i16);
    let mut out = [0; 64];
    let factors = half.as_chunks::<8>().0.iter().zip(factor.as_chunks().0);
    let factors = factors.zip(scale.as_chunks::<8>().0);
    let values = coefficients.as_chunks::<8>().0.iter().zip(factors);
    for (out, (values, ((half, factor), scale))) in
        out.as_chunks_mut::<8>().0.iter_mut().zip(values)
    {
        let factor: &[u16; 8] = factor;
        // SAFETY: each pointer is that of eight values of 16 bits, which is what
        // is read.
        let (values, half, factor, scale) = unsafe {
            (
                vld1q_s16(values.as_ptr()),
                vld1q_s16(half.as_ptr().cast()),
                vld1q_s16(factor.as_ptr().cast()),
                vld1q_s16(scale.as_ptr().cast()),
            )
        };
        let sign = vshrq_n_s16::<15>(values);
        let magnitude = vaddq_s16(vabsq_s16(values), half);
        // These double the product before they take the upper 16 bits.
        let level = vqdmulhq_s16(vqdmulhq_s16(magnitude, factor), scale);
        let level = vminq_s16(level, most);
        let level = vsubq_s16(veorq_s16(level, sign), sign);
        // SAFETY: the pointer is that of eight values borrowed for writing,
        // which is what is written.
        unsafe { vst1q_s16(out.as_mut_ptr(), level) };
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

/// The constants of a pass, in the lanes of two registers.
struct Factors {
    even: int16x8_t,
    odd: int16x8_t,
}

impl Factors {
    #[inline]
    #[target_feature(enable = "neon")]
    fn new() -> Self {
        const EVEN: [i16; 8] = [
            4433 + 6270,
            4433,
            4433 - 15137,
            0,
            9633 - 16069,
            9633,
            9633 - 3196,
            0,
        ];
        const ODD: [i16; 8] = [
            12299 - 7373,
            -7373,
            25172 - 20995,
            -20995,
            16819 - 20995,
            2446 - 7373,
            0,
            0,
        ];
        // SAFETY: the pointers are those of eight values each, which is what is
        // read.
        let (mut even, mut odd) = unsafe {
            (
                vld1q_s16(const { &EVEN }.as_ptr()),
                vld1q_s16(const { &ODD }.as_ptr()),
            )
        };
        // Were they known to the compiler, it would make a register for each of
        // them, for every block.
        //
        // SAFETY: there are no instructions. The registers stay as they are.
        unsafe {
            core::arch::asm!(
                "/* {0:v} {1:v} */",
                inout(vreg) even,
                inout(vreg) odd,
                options(pure, nomem, nostack, preserves_flags),
            );
        }
        Self { even, odd }
    }
}

/// `a * x + b * y`, where `X` and `Y` are the lanes of the factors.
#[inline]
#[target_feature(enable = "neon")]
fn sums<const X: i32, const Y: i32>(
    a: int16x8_t,
    b: int16x8_t,
    factors: int16x8_t,
) -> [int32x4_t; 2] {
    let low = vmull_laneq_s16::<X>(vget_low_s16(a), factors);
    let high = vmull_high_laneq_s16::<X>(a, factors);
    [
        vmlal_laneq_s16::<Y>(low, vget_low_s16(b), factors),
        vmlal_high_laneq_s16::<Y>(high, b, factors),
    ]
}

/// One pass of [`forward`](super::super::fdct::forward), with the constants of
/// sums multiplied out. `BITS` of fraction are rounded away.
#[inline]
#[target_feature(enable = "neon")]
fn pass<const FIRST: bool, const BITS: i32>(
    d: [int16x8_t; 8],
    factors: &Factors,
) -> [int16x8_t; 8] {
    #[inline]
    #[target_feature(enable = "neon")]
    fn rounded<const BITS: i32>([low, high]: [int32x4_t; 2]) -> int16x8_t {
        vrshrn_high_n_s32::<BITS>(vrshrn_n_s32::<BITS>(low), high)
    }
    let add = |[a, b]: [int32x4_t; 2], [c, d]: [int32x4_t; 2]| [vaddq_s32(a, c), vaddq_s32(b, d)];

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
        let (sum, difference) = (
            [
                vaddl_s16(vget_low_s16(tmp10), vget_low_s16(tmp11)),
                vaddl_high_s16(tmp10, tmp11),
            ],
            [
                vsubl_s16(vget_low_s16(tmp10), vget_low_s16(tmp11)),
                vsubl_high_s16(tmp10, tmp11),
            ],
        );
        (rounded::<2>(sum), rounded::<2>(difference))
    };
    let out2 = rounded::<BITS>(sums::<0, 1>(tmp13, tmp12, factors.even));
    let out6 = rounded::<BITS>(sums::<1, 2>(tmp13, tmp12, factors.even));

    let (z3, z4) = (vaddq_s16(tmp4, tmp6), vaddq_s16(tmp5, tmp7));
    let (z3, z4) = (
        sums::<4, 5>(z3, z4, factors.even),
        sums::<5, 6>(z3, z4, factors.even),
    );
    [
        out0,
        rounded::<BITS>(add(z4, sums::<0, 1>(tmp7, tmp4, factors.odd))),
        out2,
        rounded::<BITS>(add(z3, sums::<2, 3>(tmp6, tmp5, factors.odd))),
        out4,
        rounded::<BITS>(add(z4, sums::<4, 3>(tmp5, tmp6, factors.odd))),
        out6,
        rounded::<BITS>(add(z3, sums::<5, 1>(tmp4, tmp7, factors.odd))),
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
        let low = ycbcr([r, g, b].map(|plane| vmovl_u8(vget_low_u8(plane))));
        let high = ycbcr([r, g, b].map(|plane| vmovl_high_u8(plane)));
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
fn ycbcr([r, g, b]: [uint16x8_t; 3]) -> [uint8x16_t; 3] {
    use super::super::samples::{CENTRE, fix};

    const fn factor(x: f64) -> u16 {
        fix(x) as u16
    }
    let (rl, gl, bl) = (vget_low_u16(r), vget_low_u16(g), vget_low_u16(b));

    let low = vmull_n_u16(rl, factor(0.299));
    let low = vmlal_n_u16(low, gl, factor(0.587));
    let low = vmlal_n_u16(low, bl, factor(0.114));
    let high = vmull_high_n_u16(r, factor(0.299));
    let high = vmlal_high_n_u16(high, g, factor(0.587));
    let high = vmlal_high_n_u16(high, b, factor(0.114));
    let luma = vrshrn_high_n_u32::<16>(vrshrn_n_u32::<16>(low), high);

    // What is taken away is never more than the centre.
    const { assert!(fix(0.5) == 1 << 15) };
    let centre = vdupq_n_u32(CENTRE as u32);
    let chroma = |more, less: [(uint16x8_t, u16); 2]| {
        let mut low = vshll_n_u16::<15>(vget_low_u16(more));
        let mut high = vshll_high_n_u16::<15>(more);
        for (less, by) in less {
            low = vmlsl_n_u16(low, vget_low_u16(less), by);
            high = vmlsl_high_n_u16(high, less, by);
        }
        vaddhn_high_u32(vaddhn_u32(low, centre), high, centre)
    };
    let cb = chroma(b, [(r, factor(0.16874)), (g, factor(0.33126))]);
    let cr = chroma(r, [(g, factor(0.41869)), (b, factor(0.08131))]);
    [luma, cb, cr].map(|plane| vreinterpretq_u8_u16(plane))
}
