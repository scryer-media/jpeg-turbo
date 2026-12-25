//! SSE2 inverse transforms: the arithmetic of `scalar::idct_int` and
//! `scalar::idct4x4` in 16-bit lanes with 32-bit products.
//!
//! The portable functions work in 32 bits. Coefficients outside 16 bits, and
//! blocks whose first pass leaves 16 bits, go to them; no other input can
//! give a different result.
//!
//! SSE4.1 has nothing to add here, so its level runs these too.

#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

use super::{CONST_BITS, OUTPUT_SHIFT, PASS1_ROUND, PASS1_SHIFT, SCALE_BITS, scalar};
use crate::unsafe_utils::{at, at_mut, load4, store8};

type Rows = [__m128i; 8];

const ONE: i16 = 1 << CONST_BITS;

/// The factors of two neighbouring 16-bit lanes.
#[inline]
#[target_feature(enable = "sse2")]
fn pair(low: i16, high: i16) -> __m128i {
    _mm_set1_epi32((i32::from(high) << 16) | (i32::from(low) & 0xFFFF))
}

/// `low[i] * a + high[i] * b` for lanes interleaved by an unpack.
#[inline]
#[target_feature(enable = "sse2")]
fn dot(lanes: __m128i, a: i16, b: i16) -> __m128i {
    _mm_madd_epi16(lanes, pair(a, b))
}

/// The even part's four terms, already rounded, and the odd part's four, to
/// the eight results of a pass.
#[inline]
#[target_feature(enable = "sse2")]
fn butterfly<const SHIFT: i32>(even: [__m128i; 4], odd: [__m128i; 4]) -> Rows {
    let [x0, x1, x2, x3] = even;
    let [t0, t1, t2, t3] = odd;
    [
        _mm_srai_epi32::<SHIFT>(_mm_add_epi32(x0, t3)),
        _mm_srai_epi32::<SHIFT>(_mm_add_epi32(x1, t2)),
        _mm_srai_epi32::<SHIFT>(_mm_add_epi32(x2, t1)),
        _mm_srai_epi32::<SHIFT>(_mm_add_epi32(x3, t0)),
        _mm_srai_epi32::<SHIFT>(_mm_sub_epi32(x3, t0)),
        _mm_srai_epi32::<SHIFT>(_mm_sub_epi32(x2, t1)),
        _mm_srai_epi32::<SHIFT>(_mm_sub_epi32(x1, t2)),
        _mm_srai_epi32::<SHIFT>(_mm_sub_epi32(x0, t3)),
    ]
}

/// One pass over four columns. Each argument holds two rows, interleaved.
#[inline]
#[target_feature(enable = "sse2")]
fn four<const SHIFT: i32>(
    r04: __m128i,
    r26: __m128i,
    r13: __m128i,
    r57: __m128i,
    round: __m128i,
) -> Rows {
    let sum = _mm_add_epi32(dot(r04, ONE, ONE), round);
    let difference = _mm_add_epi32(dot(r04, ONE, -ONE), round);
    let t2 = dot(r26, 4433, -10704);
    let t3 = dot(r26, 10703, 4433);
    butterfly::<SHIFT>(
        [
            _mm_add_epi32(sum, t3),
            _mm_add_epi32(difference, t2),
            _mm_sub_epi32(difference, t2),
            _mm_sub_epi32(sum, t3),
        ],
        [
            _mm_add_epi32(dot(r13, 2260, -6436), dot(r57, 9633, -11363)),
            _mm_add_epi32(dot(r13, 6437, -11362), dot(r57, 2261, 9633)),
            _mm_add_epi32(dot(r13, 9633, -2259), dot(r57, -11362, -6436)),
            _mm_add_epi32(dot(r13, 11363, 9633), dot(r57, 6437, 2260)),
        ],
    )
}

/// `four` where rows four to seven are zero.
#[inline]
#[target_feature(enable = "sse2")]
fn four_sparse<const SHIFT: i32>(r02: __m128i, r13: __m128i, round: __m128i) -> Rows {
    butterfly::<SHIFT>(
        [
            _mm_add_epi32(dot(r02, ONE, 10703), round),
            _mm_add_epi32(dot(r02, ONE, 4433), round),
            _mm_add_epi32(dot(r02, ONE, -4433), round),
            _mm_add_epi32(dot(r02, ONE, -10703), round),
        ],
        [
            dot(r13, 2260, -6436),
            dot(r13, 6437, -11362),
            dot(r13, 9633, -2259),
            dot(r13, 11363, 9633),
        ],
    )
}

#[inline]
#[target_feature(enable = "sse2")]
fn pack(low: Rows, high: Rows) -> Rows {
    core::array::from_fn(|row| _mm_packs_epi32(low[row], high[row]))
}

#[inline]
#[target_feature(enable = "sse2")]
fn pass<const SHIFT: i32>(rows: Rows, round: i32) -> Rows {
    let [r0, r1, r2, r3, r4, r5, r6, r7] = rows;
    let round = _mm_set1_epi32(round);
    let low = four::<SHIFT>(
        _mm_unpacklo_epi16(r0, r4),
        _mm_unpacklo_epi16(r2, r6),
        _mm_unpacklo_epi16(r1, r3),
        _mm_unpacklo_epi16(r5, r7),
        round,
    );
    let high = four::<SHIFT>(
        _mm_unpackhi_epi16(r0, r4),
        _mm_unpackhi_epi16(r2, r6),
        _mm_unpackhi_epi16(r1, r3),
        _mm_unpackhi_epi16(r5, r7),
        round,
    );
    pack(low, high)
}

#[inline]
#[target_feature(enable = "sse2")]
fn transpose(rows: Rows) -> Rows {
    let [r0, r1, r2, r3, r4, r5, r6, r7] = rows;
    let a0 = _mm_unpacklo_epi16(r0, r1);
    let a1 = _mm_unpackhi_epi16(r0, r1);
    let a2 = _mm_unpacklo_epi16(r2, r3);
    let a3 = _mm_unpackhi_epi16(r2, r3);
    let a4 = _mm_unpacklo_epi16(r4, r5);
    let a5 = _mm_unpackhi_epi16(r4, r5);
    let a6 = _mm_unpacklo_epi16(r6, r7);
    let a7 = _mm_unpackhi_epi16(r6, r7);

    let b0 = _mm_unpacklo_epi32(a0, a2);
    let b1 = _mm_unpackhi_epi32(a0, a2);
    let b2 = _mm_unpacklo_epi32(a1, a3);
    let b3 = _mm_unpackhi_epi32(a1, a3);
    let b4 = _mm_unpacklo_epi32(a4, a6);
    let b5 = _mm_unpackhi_epi32(a4, a6);
    let b6 = _mm_unpacklo_epi32(a5, a7);
    let b7 = _mm_unpackhi_epi32(a5, a7);
    [
        _mm_unpacklo_epi64(b0, b4),
        _mm_unpackhi_epi64(b0, b4),
        _mm_unpacklo_epi64(b1, b5),
        _mm_unpackhi_epi64(b1, b5),
        _mm_unpacklo_epi64(b2, b6),
        _mm_unpackhi_epi64(b2, b6),
        _mm_unpacklo_epi64(b3, b7),
        _mm_unpackhi_epi64(b3, b7),
    ]
}

/// Whether a lane is at an end of the 16-bit range, as one that was packed
/// from outside it is.
#[inline]
#[target_feature(enable = "sse2")]
fn saturated(rows: &[__m128i]) -> bool {
    let mut most = _mm_setzero_si128();
    let mut least = most;
    for &row in rows {
        most = _mm_max_epi16(most, row);
        least = _mm_min_epi16(least, row);
    }
    let ends = _mm_or_si128(
        _mm_cmpeq_epi16(most, _mm_set1_epi16(i16::MAX)),
        _mm_cmpeq_epi16(least, _mm_set1_epi16(i16::MIN)),
    );
    _mm_movemask_epi8(ends) != 0
}

/// Transposes the last pass's result, clamps it to a sample and stores it.
#[inline]
#[target_feature(enable = "sse2")]
fn finish(columns: Rows, output: &mut [i16], stride: usize) {
    for (row, samples) in transpose(columns).into_iter().enumerate() {
        let samples = _mm_max_epi16(samples, _mm_setzero_si128());
        let samples = _mm_min_epi16(samples, _mm_set1_epi16(255));
        store8(at_mut(output, row * stride), samples);
    }
}

#[inline(always)]
fn check(output: &[i16], stride: usize) {
    assert!(stride >= 8 && stride <= output.len().saturating_sub(8) / 7);
}

#[target_feature(enable = "sse2")]
pub fn idct_1x1(coefficients: &mut [i32; 64], output: &mut [i16], stride: usize) {
    check(output, stride);
    let sample = (coefficients[0].wrapping_add(1028) >> 3).clamp(0, 255);
    for row in 0..8 {
        store8(at_mut(output, row * stride), _mm_set1_epi16(sample as i16));
    }
}

#[target_feature(enable = "sse2")]
pub fn idct(coefficients: &mut [i32; 64], output: &mut [i16], stride: usize) {
    check(output, stride);
    // A coefficient that is not zero stays so when it is packed.
    let rows: Rows = core::array::from_fn(|row| {
        _mm_packs_epi32(
            load4(at(coefficients, row * 8)),
            load4(at(coefficients, row * 8 + 4)),
        )
    });
    let mut ac = _mm_srli_si128::<2>(rows[0]);
    for &row in &rows[1..] {
        ac = _mm_or_si128(ac, row);
    }
    if _mm_movemask_epi8(_mm_cmpeq_epi16(ac, _mm_setzero_si128())) == 0xFFFF {
        return idct_1x1(coefficients, output, stride);
    }
    if saturated(&rows) {
        return scalar::idct_int(coefficients, output, stride);
    }
    let first = pass::<PASS1_SHIFT>(rows, PASS1_ROUND);
    if saturated(&first) {
        return scalar::idct_int(coefficients, output, stride);
    }
    finish(
        pass::<OUTPUT_SHIFT>(transpose(first), SCALE_BITS),
        output,
        stride,
    );
}

/// Only the first four coefficients of the first four rows may be other than
/// zero. The coefficients are left as they are, which keeps it so.
#[target_feature(enable = "sse2")]
pub fn idct_4x4(coefficients: &mut [i32; 64], output: &mut [i16], stride: usize) {
    check(output, stride);
    let zero = _mm_setzero_si128();
    let rows: [__m128i; 4] =
        core::array::from_fn(|row| _mm_packs_epi32(load4(at(coefficients, row * 8)), zero));
    if saturated(&rows) {
        return scalar::idct4x4(coefficients, output, stride);
    }
    let first = four_sparse::<PASS1_SHIFT>(
        _mm_unpacklo_epi16(rows[0], rows[2]),
        _mm_unpacklo_epi16(rows[1], rows[3]),
        _mm_set1_epi32(PASS1_ROUND),
    );
    let first = pack(first, [zero; 8]);
    if saturated(&first) {
        return scalar::idct4x4(coefficients, output, stride);
    }
    let [c0, c1, c2, c3, ..] = transpose(first);
    let round = _mm_set1_epi32(SCALE_BITS);
    let low = four_sparse::<OUTPUT_SHIFT>(
        _mm_unpacklo_epi16(c0, c2),
        _mm_unpacklo_epi16(c1, c3),
        round,
    );
    let high = four_sparse::<OUTPUT_SHIFT>(
        _mm_unpackhi_epi16(c0, c2),
        _mm_unpackhi_epi16(c1, c3),
        round,
    );
    finish(pack(low, high), output, stride);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::IDCTPtr;

    #[test]
    fn transforms_match_the_portable_functions() {
        if !is_x86_feature_detected!("sse2") {
            return;
        }
        // SAFETY: the CPU was asked for SSE2 above, all that the kernels need.
        let kernels: [(IDCTPtr, IDCTPtr, usize); 3] = [
            (|a, b, c| unsafe { idct(a, b, c) }, scalar::idct_int, 8),
            (|a, b, c| unsafe { idct_4x4(a, b, c) }, scalar::idct4x4, 4),
            (
                |a, b, c| unsafe { idct_1x1(a, b, c) },
                scalar::idct_int_1x1,
                1,
            ),
        ];
        let mut state = 0x2545_F491_u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for (kernel, portable, side) in kernels {
            // Ranges on both sides of 16 bits, up to all of 32, and one in
            // `sparse` coefficients set.
            for bits in 1..=32 {
                for round in 0..64 {
                    let sparse = [1, 2, 5, 30][round % 4];
                    let mut block = [0; 64];
                    for row in 0..side {
                        for column in 0..side {
                            if next() % sparse == 0 {
                                block[row * 8 + column] = next().cast_signed() >> (32 - bits);
                            }
                        }
                    }
                    let stride = [8, 13][round / 4 % 2];
                    let mut expected = vec![-7; stride * 7 + 8 + 3];
                    let mut actual = expected.clone();
                    portable(&mut block.clone(), &mut expected, stride);
                    kernel(&mut block, &mut actual, stride);
                    assert_eq!(actual, expected, "{side} of 8, {bits} bits");
                    for (index, &coefficient) in block.iter().enumerate() {
                        assert!(
                            side == 8 || index / 8 < side && index % 8 < side || coefficient == 0
                        );
                    }
                }
            }
            // The ends of the 16-bit range, where the kernel hands over.
            for value in [32766, 32767, 32768, -32767, -32768, -32769] {
                for index in 0..side {
                    let mut block = [0; 64];
                    block[index * 9] = value;
                    block[0] += 5;
                    let mut expected = [0; 64];
                    let mut actual = [0; 64];
                    portable(&mut block.clone(), &mut expected, 8);
                    kernel(&mut block, &mut actual, 8);
                    assert_eq!(actual, expected, "{side} of 8, {value} at {index}");
                }
            }
            for (length, stride) in [(63, 8), (64, 7), (64, usize::MAX / 7 + 1)] {
                let short = std::panic::catch_unwind(|| {
                    kernel(&mut [0; 64], &mut [0; 64][..length], stride);
                });
                assert!(short.is_err(), "{length} samples, {stride} a row");
            }
        }
    }
}
