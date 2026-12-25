//! SSE2 and SSE4.1 colour conversion: YCbCr to RGB, BGR, RGBA and BGRA.
//!
//! The arithmetic is that of the AVX2 kernels, with the same factors:
//!
//! - `R - Y = (2 * (Cr - 128) * 22971 + 2^14) >> 15`
//! - `B - Y = (2 * (Cb - 128) * 29033 + 2^14) >> 15`
//! - `G - Y = (-11277 * (Cb - 128) - 23401 * (Cr - 128) + 2^14) >> 15`
//!
//! The levels differ in the rounded product, for which SSE4.1 has one
//! instruction, and in how three bytes a pixel are put together, for which it
//! has a byte shuffle.

#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

use crate::unsafe_utils::{at, at_mut, load8, load8_samples, store16};

/// Sixteen samples in 16-bit lanes.
type Wide = [__m128i; 2];

const G_FACTORS: i32 = (-23_401 << 16) | (-11_277 & 0xFFFF);

/// `(2 * value * factor + 2^14) >> 15`, for `value` in `-128..=127`.
///
/// The high half of `8 * value * factor` is `2 * value * factor >> 14`; one
/// more, halved, rounds as adding `2^14` first does.
#[inline]
#[target_feature(enable = "sse2")]
fn scale_sse2(value: __m128i, factor: i16) -> __m128i {
    let product = _mm_mulhi_epi16(_mm_slli_epi16::<3>(value), _mm_set1_epi16(factor));
    _mm_srai_epi16::<1>(_mm_add_epi16(product, _mm_set1_epi16(1)))
}

/// `(2 * value * factor + 2^14) >> 15`, for `value` in `-128..=127`.
#[inline]
#[target_feature(enable = "sse4.1")]
fn scale_sse41(value: __m128i, factor: i16) -> __m128i {
    _mm_mulhrs_epi16(_mm_add_epi16(value, value), _mm_set1_epi16(factor))
}

/// Sixteen pixels of four bytes.
#[inline]
#[target_feature(enable = "sse2")]
fn interleave4(a: __m128i, b: __m128i, c: __m128i, d: __m128i) -> [__m128i; 4] {
    let ab_low = _mm_unpacklo_epi8(a, b);
    let ab_high = _mm_unpackhi_epi8(a, b);
    let cd_low = _mm_unpacklo_epi8(c, d);
    let cd_high = _mm_unpackhi_epi8(c, d);
    [
        _mm_unpacklo_epi16(ab_low, cd_low),
        _mm_unpackhi_epi16(ab_low, cd_low),
        _mm_unpacklo_epi16(ab_high, cd_high),
        _mm_unpackhi_epi16(ab_high, cd_high),
    ]
}

/// Sixteen pixels of three bytes.
#[inline]
#[target_feature(enable = "sse2")]
fn interleave3_sse2(a: __m128i, b: __m128i, c: __m128i) -> [__m128i; 3] {
    let first = _mm_set1_epi64x(0x0000_0000_00FF_FFFF);
    let second = _mm_set1_epi64x(0x00FF_FFFF_0000_0000);
    // Four pixels of four bytes, the last zero, to their twelve bytes.
    let [p0, p1, p2, p3] = interleave4(a, b, c, _mm_setzero_si128()).map(|pixels| {
        let pairs = _mm_or_si128(
            _mm_and_si128(pixels, first),
            _mm_srli_epi64::<8>(_mm_and_si128(pixels, second)),
        );
        let low = _mm_move_epi64(pairs);
        _mm_or_si128(low, _mm_srli_si128::<2>(_mm_xor_si128(pairs, low)))
    });
    [
        _mm_or_si128(p0, _mm_slli_si128::<12>(p1)),
        _mm_or_si128(_mm_srli_si128::<4>(p1), _mm_slli_si128::<8>(p2)),
        _mm_or_si128(_mm_srli_si128::<8>(p2), _mm_slli_si128::<4>(p3)),
    ]
}

/// Sixteen pixels of three bytes.
#[inline]
#[target_feature(enable = "sse4.1")]
fn interleave3_sse41(a: __m128i, b: __m128i, c: __m128i) -> [__m128i; 3] {
    let a = _mm_shuffle_epi8(
        a,
        _mm_setr_epi8(0, 11, 6, 1, 12, 7, 2, 13, 8, 3, 14, 9, 4, 15, 10, 5),
    );
    let b = _mm_shuffle_epi8(
        b,
        _mm_setr_epi8(5, 0, 11, 6, 1, 12, 7, 2, 13, 8, 3, 14, 9, 4, 15, 10),
    );
    let c = _mm_shuffle_epi8(
        c,
        _mm_setr_epi8(10, 5, 0, 11, 6, 1, 12, 7, 2, 13, 8, 3, 14, 9, 4, 15),
    );
    let second = _mm_setr_epi8(0, -1, 0, 0, -1, 0, 0, -1, 0, 0, -1, 0, 0, -1, 0, 0);
    let third = _mm_setr_epi8(0, 0, -1, 0, 0, -1, 0, 0, -1, 0, 0, -1, 0, 0, -1, 0);
    [
        _mm_blendv_epi8(_mm_blendv_epi8(a, b, second), c, third),
        _mm_blendv_epi8(_mm_blendv_epi8(b, c, second), a, third),
        _mm_blendv_epi8(_mm_blendv_epi8(c, a, second), b, third),
    ]
}

#[inline]
#[target_feature(enable = "sse2")]
fn load(samples: &[i16], start: usize) -> Wide {
    [load8(at(samples, start)), load8(at(samples, start + 8))]
}

#[inline]
#[target_feature(enable = "sse2")]
fn load_samples(samples: &[u8], start: usize) -> Wide {
    [
        load8_samples(at(samples, start)),
        load8_samples(at(samples, start + 8)),
    ]
}

/// `(3 * current + other + bias) >> 2` from sample `start` on.
#[inline]
#[target_feature(enable = "sse2")]
fn blend(current: &[u8], other: &[u8], start: usize, bias: i16) -> Wide {
    let current = load_samples(current, start);
    let other = load_samples(other, start);
    core::array::from_fn(|half| {
        let three = _mm_add_epi16(current[half], _mm_add_epi16(current[half], current[half]));
        let sum = _mm_add_epi16(_mm_add_epi16(three, other[half]), _mm_set1_epi16(bias));
        _mm_srai_epi16::<2>(sum)
    })
}

/// Where groups of sixteen start that cover `width` samples: one after
/// another, and a last one that may overlap the one before it.
#[inline(always)]
fn sixteens(width: usize) -> impl Iterator<Item = usize> {
    let last = width - 16;
    (0..last).step_by(16).chain([last])
}

macro_rules! kernels {
    (#[$feature:meta] $scale:ident, $interleave3:ident, $sixteen:ident, $block:ident, $row:ident, $pair:ident) => {
        /// Converts sixteen pixels into the start of `out`.
        #[inline]
        #[$feature]
        fn $sixteen<const CHANNELS: usize, const SWAP: bool>(
            y: Wide,
            cb: Wide,
            cr: Wide,
            out: &mut [u8],
        ) {
            let middle = _mm_set1_epi16(128);
            let half = |half: usize| {
                let cb = _mm_sub_epi16(cb[half], middle);
                let cr = _mm_sub_epi16(cr[half], middle);
                let green = |lanes| {
                    let sum = _mm_madd_epi16(lanes, _mm_set1_epi32(G_FACTORS));
                    _mm_srai_epi32::<15>(_mm_add_epi32(sum, _mm_set1_epi32(1 << 14)))
                };
                let green = _mm_packs_epi32(
                    green(_mm_unpacklo_epi16(cb, cr)),
                    green(_mm_unpackhi_epi16(cb, cr)),
                );
                [
                    _mm_add_epi16(y[half], $scale(cr, 22_971)),
                    _mm_add_epi16(y[half], green),
                    _mm_add_epi16(y[half], $scale(cb, 29_033)),
                ]
            };
            let low = half(0);
            let high = half(1);
            let mut red = _mm_packus_epi16(low[0], high[0]);
            let green = _mm_packus_epi16(low[1], high[1]);
            let mut blue = _mm_packus_epi16(low[2], high[2]);
            if SWAP {
                core::mem::swap(&mut red, &mut blue);
            }
            if CHANNELS == 4 {
                let out: &mut [u8; 64] = at_mut(out, 0);
                let pixels = interleave4(red, green, blue, _mm_set1_epi8(-1));
                for (index, pixels) in pixels.into_iter().enumerate() {
                    store16(at_mut(out, index * 16), pixels);
                }
            } else {
                let out: &mut [u8; 48] = at_mut(out, 0);
                let pixels = $interleave3(red, green, blue);
                for (index, pixels) in pixels.into_iter().enumerate() {
                    store16(at_mut(out, index * 16), pixels);
                }
            }
        }

        /// Converts sixteen pixels to `offset` in `out`, and moves it on.
        #[$feature]
        pub(crate) fn $block<const CHANNELS: usize, const SWAP: bool>(
            y: &[i16; 16],
            cb: &[i16; 16],
            cr: &[i16; 16],
            out: &mut [u8],
            offset: &mut usize,
        ) {
            let end = *offset + 16 * CHANNELS;
            let out = out.get_mut(*offset..end).expect("room for sixteen pixels");
            $sixteen::<CHANNELS, SWAP>(load(y, 0), load(cb, 0), load(cr, 0), out);
            *offset = end;
        }

        /// Converts a row of at least sixteen pixels.
        #[$feature]
        pub(crate) fn $row<const CHANNELS: usize, const SWAP: bool>(
            y: &[i16],
            cb: &[i16],
            cr: &[i16],
            out: &mut [u8],
            width: usize,
        ) {
            assert!(width >= 16);
            let (y, cb, cr) = (&y[..width], &cb[..width], &cr[..width]);
            let out = &mut out[..width * CHANNELS];
            for start in sixteens(width) {
                $sixteen::<CHANNELS, SWAP>(
                    load(y, start),
                    load(cb, start),
                    load(cr, start),
                    &mut out[start * CHANNELS..],
                );
            }
        }

        /// Converts two rows of at least sixteen pixels that share a row of
        /// chroma, which is upsampled on the way.
        #[$feature]
        pub(crate) fn $pair<const CHANNELS: usize, const SWAP: bool>(
            y_top: &[u8],
            y_bottom: &[u8],
            [cb, cb_near, cb_far]: [&[u8]; 3],
            [cr, cr_near, cr_far]: [&[u8]; 3],
            top: &mut [u8],
            mut bottom: Option<&mut [u8]>,
            width: usize,
        ) {
            assert!(width >= 16);
            for start in sixteens(width) {
                $sixteen::<CHANNELS, SWAP>(
                    load_samples(y_top, start),
                    blend(cb, cb_near, start, 1),
                    blend(cr, cr_near, start, 1),
                    &mut top[start * CHANNELS..],
                );
                if let Some(bottom) = &mut bottom {
                    $sixteen::<CHANNELS, SWAP>(
                        load_samples(y_bottom, start),
                        blend(cb, cb_far, start, 2),
                        blend(cr, cr_far, start, 2),
                        &mut bottom[start * CHANNELS..],
                    );
                }
            }
        }
    };
}

kernels!(
    #[target_feature(enable = "sse2")]
    scale_sse2,
    interleave3_sse2,
    sixteen_sse2,
    block_sse2,
    row_sse2,
    pair_sse2
);
kernels!(
    #[target_feature(enable = "sse4.1")]
    scale_sse41,
    interleave3_sse41,
    sixteen_sse41,
    block_sse41,
    row_sse41,
    pair_sse41
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color_convert::ColorConvertRowPtr;
    use crate::color_convert::scalar::ycbcr_to_rgb_row_scalar;
    use crate::decoder::ColorConvert16Ptr;

    type Pair = crate::color_convert::PairFn;

    struct Kernels {
        name: &'static str,
        channels: usize,
        block: ColorConvert16Ptr,
        row: ColorConvertRowPtr,
        pair: Pair,
        portable: ColorConvertRowPtr,
    }

    /// The kernels that this CPU can run.
    fn kernels() -> Vec<Kernels> {
        let mut all = Vec::new();
        macro_rules! level {
            ($feature:tt, $block:ident, $row:ident, $pair:ident) => {
                if is_x86_feature_detected!($feature) {
                    level!($feature, $block, $row, $pair, 3, false);
                    level!($feature, $block, $row, $pair, 3, true);
                    level!($feature, $block, $row, $pair, 4, false);
                    level!($feature, $block, $row, $pair, 4, true);
                }
            };
            ($feature:tt, $block:ident, $row:ident, $pair:ident, $channels:literal, $swap:literal) => {
                all.push(Kernels {
                    name: concat!($feature, " ", $channels, " ", $swap),
                    channels: $channels,
                    // SAFETY: the CPU was asked for the feature, all that the
                    // kernels need.
                    block: |a, b, c, d, e| unsafe { $block::<$channels, $swap>(a, b, c, d, e) },
                    row: |a, b, c, d, e| unsafe { $row::<$channels, $swap>(a, b, c, d, e) },
                    pair: |a, b, c, d, e, f, g| unsafe {
                        $pair::<$channels, $swap>(a, b, c, d, e, f, g);
                    },
                    portable: ycbcr_to_rgb_row_scalar::<$channels, $swap>,
                })
            };
        }
        level!("sse2", block_sse2, row_sse2, pair_sse2);
        level!("sse4.1", block_sse41, row_sse41, pair_sse41);
        all
    }

    fn samples(seed: usize, count: usize) -> Vec<i16> {
        (0..count)
            .map(|x| ((x * x * 31 + x * 79 + seed * 53) % 256) as i16)
            .collect()
    }

    #[test]
    fn every_chroma_matches_the_portable_function() {
        // Each pair of chroma values, with luma that runs through its range.
        let luma: Vec<i16> = (0..65_536)
            .map(|x| ((x + x / 256) * 5 % 256) as i16)
            .collect();
        let cb: Vec<i16> = (0..65_536).map(|x| (x / 256) as i16).collect();
        let cr: Vec<i16> = (0..65_536).map(|x| (x % 256) as i16).collect();
        for kernels in kernels() {
            let mut expected = vec![0; 65_536 * kernels.channels];
            let mut actual = expected.clone();
            (kernels.portable)(&luma, &cb, &cr, &mut expected, 65_536);
            (kernels.row)(&luma, &cb, &cr, &mut actual, 65_536);
            assert!(actual == expected, "{}", kernels.name);
        }
    }

    #[test]
    fn rows_and_blocks_match_the_portable_function() {
        for kernels in kernels() {
            for width in 16..=80 {
                let [y, cb, cr] = [1, 2, 3].map(|seed| samples(seed, width));
                let bytes = width * kernels.channels;
                let mut expected = vec![0xA5; bytes + 9];
                let mut actual = expected.clone();
                (kernels.portable)(&y, &cb, &cr, &mut expected[..bytes], width);
                (kernels.row)(&y, &cb, &cr, &mut actual[..bytes], width);
                assert_eq!(actual, expected, "{} width {width}", kernels.name);
            }
            let [y, cb, cr] = [1, 2, 3].map(|seed| samples(seed, 16));
            let bytes = 16 * kernels.channels;
            let mut expected = vec![0xA5; bytes + 12];
            let mut actual = expected.clone();
            (kernels.portable)(&y, &cb, &cr, &mut expected[5..], 16);
            let mut offset = 5;
            (kernels.block)(at(&y, 0), at(&cb, 0), at(&cr, 0), &mut actual, &mut offset);
            assert_eq!(offset, 5 + bytes);
            assert_eq!(actual, expected, "{}", kernels.name);
            let short = std::panic::catch_unwind(|| {
                let mut out = vec![0; bytes - 1];
                (kernels.block)(&[0; 16], &[0; 16], &[0; 16], &mut out, &mut 0);
            });
            assert!(short.is_err());
        }
    }

    #[test]
    fn pairs_of_rows_match_upsampling_and_converting() {
        for kernels in kernels() {
            for width in 16..=80 {
                let rows: Vec<_> = (1..=8).map(|seed| samples(seed, width)).collect();
                let bytes_of: Vec<Vec<u8>> = rows
                    .iter()
                    .map(|row| row.iter().map(|&sample| sample as u8).collect())
                    .collect();
                let blend = |current: usize, other: usize, bias: i16| -> Vec<i16> {
                    (0..width)
                        .map(|x| (3 * rows[current][x] + rows[other][x] + bias) >> 2)
                        .collect()
                };
                let bytes = width * kernels.channels;
                let mut expected = [vec![0xA5; bytes + 9], vec![0xA5; bytes + 9]];
                (kernels.portable)(
                    &rows[0],
                    &blend(2, 3, 1),
                    &blend(5, 6, 1),
                    &mut expected[0][..bytes],
                    width,
                );
                (kernels.portable)(
                    &rows[1],
                    &blend(2, 4, 2),
                    &blend(5, 7, 2),
                    &mut expected[1][..bytes],
                    width,
                );
                for both in [true, false] {
                    let mut top = vec![0xA5; bytes + 9];
                    let mut bottom = top.clone();
                    (kernels.pair)(
                        &bytes_of[0],
                        &bytes_of[1],
                        [&bytes_of[2], &bytes_of[3], &bytes_of[4]],
                        [&bytes_of[5], &bytes_of[6], &bytes_of[7]],
                        &mut top[..bytes],
                        both.then_some(&mut bottom[..bytes]),
                        width,
                    );
                    assert_eq!(top, expected[0], "{} width {width}", kernels.name);
                    if both {
                        assert_eq!(bottom, expected[1], "{} width {width}", kernels.name);
                    } else {
                        assert!(bottom.iter().all(|&byte| byte == 0xA5));
                    }
                }
            }
        }
    }
}
