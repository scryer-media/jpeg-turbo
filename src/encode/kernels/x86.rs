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

//! For x86-64: the transform with SSE2, which every such CPU has, and the
//! conversion of colours with AVX2.

use core::arch::x86_64::*;

/// See [`forward`](super::super::fdct::forward), but with the coefficients row
/// by row. The samples, less 128, must be from -158 to 158.
///
/// With that the sums of 16 bits do not overflow: the first pass gives at most
/// 8 * 4 * 158 = 5056, and the second adds up at most four of these before it
/// goes to 32 bits.
#[inline]
#[target_feature(enable = "sse2")]
pub(in super::super) fn forward(samples: &[i16; 64]) -> [i16; 64] {
    let mut rows = [_mm_setzero_si128(); 8];
    for (row, samples) in rows.iter_mut().zip(samples.as_chunks::<8>().0) {
        // SAFETY: the pointer is that of eight values of 16 bits, which is what
        // is read. It needs no alignment.
        *row = unsafe { _mm_loadu_si128(samples.as_ptr().cast()) };
    }
    let rows = pass::<true, 11>(transpose(rows));
    let rows = pass::<false, 15>(transpose(rows));
    let mut out = [0; 64];
    for (out, row) in out.as_chunks_mut::<8>().0.iter_mut().zip(rows) {
        // SAFETY: the pointer is that of eight values of 16 bits borrowed for
        // writing, which is what is written. It needs no alignment.
        unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), row) };
    }
    out
}

#[inline]
#[target_feature(enable = "sse2")]
fn transpose(rows: [__m128i; 8]) -> [__m128i; 8] {
    let [a, b, c, d, e, f, g, h] = rows;
    let two = |a, b| (_mm_unpacklo_epi16(a, b), _mm_unpackhi_epi16(a, b));
    let four = |a, b| (_mm_unpacklo_epi32(a, b), _mm_unpackhi_epi32(a, b));
    let ((ab0, ab4), (cd0, cd4)) = (two(a, b), two(c, d));
    let ((ef0, ef4), (gh0, gh4)) = (two(e, f), two(g, h));
    let ((top0, top2), (top4, top6)) = (four(ab0, cd0), four(ab4, cd4));
    let ((low0, low2), (low4, low6)) = (four(ef0, gh0), four(ef4, gh4));
    [
        _mm_unpacklo_epi64(top0, low0),
        _mm_unpackhi_epi64(top0, low0),
        _mm_unpacklo_epi64(top2, low2),
        _mm_unpackhi_epi64(top2, low2),
        _mm_unpacklo_epi64(top4, low4),
        _mm_unpackhi_epi64(top4, low4),
        _mm_unpacklo_epi64(top6, low6),
        _mm_unpackhi_epi64(top6, low6),
    ]
}

/// One pass of [`forward`](super::super::fdct::forward), with the constants of
/// sums multiplied out. `BITS` of fraction are rounded away.
#[inline]
#[target_feature(enable = "sse2")]
fn pass<const FIRST: bool, const BITS: i32>(d: [__m128i; 8]) -> [__m128i; 8] {
    /// Two values and their factors, one after the other.
    type Pairs = (__m128i, __m128i);

    #[inline]
    #[target_feature(enable = "sse2")]
    fn pairs(a: __m128i, b: __m128i) -> Pairs {
        (_mm_unpacklo_epi16(a, b), _mm_unpackhi_epi16(a, b))
    }
    /// The sums of each pair, multiplied by `x` and `y`.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn sums(pairs: Pairs, x: i16, y: i16) -> Pairs {
        let factors = _mm_set1_epi32(i32::from(y) << 16 | i32::from(x) & 0xFFFF);
        (
            _mm_madd_epi16(pairs.0, factors),
            _mm_madd_epi16(pairs.1, factors),
        )
    }
    #[inline]
    #[target_feature(enable = "sse2")]
    fn rounded<const BITS: i32>(sums: Pairs) -> __m128i {
        let half = _mm_set1_epi32(1 << (BITS - 1));
        let low = _mm_srai_epi32::<BITS>(_mm_add_epi32(sums.0, half));
        let high = _mm_srai_epi32::<BITS>(_mm_add_epi32(sums.1, half));
        _mm_packs_epi32(low, high)
    }

    let (tmp0, tmp7) = (_mm_add_epi16(d[0], d[7]), _mm_sub_epi16(d[0], d[7]));
    let (tmp1, tmp6) = (_mm_add_epi16(d[1], d[6]), _mm_sub_epi16(d[1], d[6]));
    let (tmp2, tmp5) = (_mm_add_epi16(d[2], d[5]), _mm_sub_epi16(d[2], d[5]));
    let (tmp3, tmp4) = (_mm_add_epi16(d[3], d[4]), _mm_sub_epi16(d[3], d[4]));

    let (tmp10, tmp13) = (_mm_add_epi16(tmp0, tmp3), _mm_sub_epi16(tmp0, tmp3));
    let (tmp11, tmp12) = (_mm_add_epi16(tmp1, tmp2), _mm_sub_epi16(tmp1, tmp2));
    let (out0, out4) = if FIRST {
        (
            _mm_slli_epi16::<2>(_mm_add_epi16(tmp10, tmp11)),
            _mm_slli_epi16::<2>(_mm_sub_epi16(tmp10, tmp11)),
        )
    } else {
        let even = pairs(tmp10, tmp11);
        (
            rounded::<2>(sums(even, 1, 1)),
            rounded::<2>(sums(even, 1, -1)),
        )
    };
    let even = pairs(tmp13, tmp12);
    let out2 = rounded::<BITS>(sums(even, 4433 + 6270, 4433));
    let out6 = rounded::<BITS>(sums(even, 4433, 4433 - 15137));

    let z = pairs(_mm_add_epi16(tmp4, tmp6), _mm_add_epi16(tmp5, tmp7));
    let (z3, z4) = (sums(z, 9633 - 16069, 9633), sums(z, 9633, 9633 - 3196));
    let (outer, inner) = (pairs(tmp4, tmp7), pairs(tmp5, tmp6));
    let odd = |z: Pairs, pairs, x, y| {
        let sums = sums(pairs, x, y);
        rounded::<BITS>((_mm_add_epi32(z.0, sums.0), _mm_add_epi32(z.1, sums.1)))
    };
    [
        out0,
        odd(z4, outer, -7373, 12299 - 7373),
        out2,
        odd(z3, inner, -20995, 25172 - 20995),
        out4,
        odd(z4, inner, 16819 - 20995, -20995),
        out6,
        odd(z3, outer, 2446 - 7373, -7373),
    ]
}

/// See [`ycbcr_row`](super::super::samples::ycbcr_row). Converts as many pixels
/// as make whole vectors, and gives their number.
#[target_feature(enable = "avx2")]
pub(in super::super) fn ycbcr_row<const N: usize>(
    pixels: &[u8],
    luma: &mut [u8],
    cb: &mut [u8],
    cr: &mut [u8],
) -> usize {
    use super::super::samples::{CENTRE, HALF, fix};

    const { assert!(N == 3 || N == 4) };
    /// Two factors, the first for the lower half of 32 bits.
    const fn factors(x: i32, y: i32) -> i32 {
        assert!(x == x as i16 as i32 && y == y as i16 as i32);
        y << 16 | x & 0xFFFF
    }
    // Green's part of luma does not fit 16 bits with a sign, so it is divided.
    const RED_GREEN_LUMA: i32 = factors(fix(0.299), fix(0.587) - 0x4000);
    const BLUE_GREEN_LUMA: i32 = factors(fix(0.114), 0x4000);
    const RED_GREEN_CB: i32 = factors(-fix(0.16874), -fix(0.33126));
    const BLUE_GREEN_CR: i32 = factors(-fix(0.08131), -fix(0.41869));
    const { assert!(fix(0.5) == 1 << 15) };

    // The bytes of a pixel in 32 bits, with zeros between: red and green, and
    // blue and green.
    let place = |first: i8| -> __m256i {
        let mut places = [-1_i8; 32];
        for (at, place) in places.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let pixel = (at % 4 * N) as i8;
            (place[0], place[2]) = (pixel + first, pixel + 1);
        }
        // SAFETY: the pointer is that of 32 bytes, which is what is read. It
        // needs no alignment.
        unsafe { _mm256_loadu_si256(places.as_ptr().cast()) }
    };
    let (red_green, blue_green) = (place(0), place(2));
    let [half, centre] = [HALF, CENTRE].map(|value| _mm256_set1_epi32(value));
    let sum = |a, b| _mm256_add_epi32(a, b);
    let times = |a, factors| _mm256_madd_epi16(a, _mm256_set1_epi32(factors));

    // Eight pixels as [Y, Cb, Cr], in 32 bits each.
    let eight = |pixels: &[u8]| -> [__m256i; 3] {
        assert!(pixels.len() >= 4 * N + 16);
        // SAFETY: 16 bytes are read from the start and 16 from the fifth pixel
        // on, and `pixels` has that many.
        let four = unsafe {
            let low = _mm_loadu_si128(pixels.as_ptr().cast());
            let high = _mm_loadu_si128(pixels.as_ptr().add(4 * N).cast());
            _mm256_set_m128i(high, low)
        };
        let rg = _mm256_shuffle_epi8(four, red_green);
        let bg = _mm256_shuffle_epi8(four, blue_green);
        let luma = sum(times(rg, RED_GREEN_LUMA), times(bg, BLUE_GREEN_LUMA));
        // 0.5 is 15 bits up. The sample is in the low half of 32 bits.
        let low = _mm256_set1_epi32(0xFFFF);
        let halved = |a| _mm256_slli_epi32::<15>(_mm256_and_si256(a, low));
        let cb = sum(halved(bg), times(rg, RED_GREEN_CB));
        let cr = sum(halved(rg), times(bg, BLUE_GREEN_CR));
        [
            _mm256_srli_epi32::<16>(sum(luma, half)),
            _mm256_srli_epi32::<16>(sum(cb, centre)),
            _mm256_srli_epi32::<16>(sum(cr, centre)),
        ]
    };

    let order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
    let mut done = 0;
    let planes = luma.as_chunks_mut::<32>().0.iter_mut();
    let planes = planes.zip(cb.as_chunks_mut::<32>().0);
    let planes = planes.zip(cr.as_chunks_mut::<32>().0);
    for ((luma, cb), cr) in planes {
        // The last vector of three bytes a pixel reads up to four bytes behind
        // its own.
        let Some(pixels) = pixels.get(done * N..(done + 32) * N + 4) else {
            break;
        };
        let parts: [[__m256i; 3]; 4] = [0, 8, 16, 24].map(|at| eight(&pixels[at * N..]));
        for (number, plane) in [luma, cb, cr].into_iter().enumerate() {
            let [a, b, c, d] = parts.map(|part| part[number]);
            // Packing works on each half of a vector, so what comes out is in
            // groups of four that are out of order.
            let low = _mm256_packus_epi32(a, b);
            let high = _mm256_packus_epi32(c, d);
            let all = _mm256_packus_epi16(low, high);
            let all = _mm256_permutevar8x32_epi32(all, order);
            // SAFETY: the pointer is that of 32 bytes borrowed for writing,
            // which is what is written. It needs no alignment.
            unsafe { _mm256_storeu_si256(plane.as_mut_ptr().cast(), all) };
        }
        done += 32;
    }
    done
}
