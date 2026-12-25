//! SSE2 chroma upsampling, eight samples at a time. SSE4.1 has nothing to
//! add here, so its level runs these too.

#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

use super::scalar;
use crate::unsafe_utils::{at, at_mut, load8, store8};

#[inline]
#[target_feature(enable = "sse2")]
fn times_three(samples: __m128i) -> __m128i {
    _mm_add_epi16(samples, _mm_add_epi16(samples, samples))
}

#[target_feature(enable = "sse2")]
pub fn upsample_horizontal(
    input: &[i16],
    _in_near: &[i16],
    _in_far: &[i16],
    _scratch: &mut [i16],
    output: &mut [i16],
) {
    horizontal::<2, 1, 2>(input, output);
}

#[target_feature(enable = "sse2")]
fn horizontal<const SHIFT: i32, const EVEN: i16, const ODD: i16>(
    input: &[i16],
    output: &mut [i16],
) {
    assert_eq!(input.len() * 2, output.len());
    let len = input.len();
    if len < 10 {
        return scalar::upsample_horizontal_filtered::<SHIFT, EVEN, ODD>(input, output);
    }
    output[0] = (4 * input[0] + EVEN) >> SHIFT;
    output[1] = (3 * input[0] + input[1] + ODD) >> SHIFT;

    // Eight samples and the one on each side of them.
    let eight = |input: &[i16; 10], output: &mut [i16; 16]| {
        let current = times_three(load8(at(input, 1)));
        let even = _mm_add_epi16(current, load8(at(input, 0)));
        let odd = _mm_add_epi16(current, load8(at(input, 2)));
        let even = _mm_srai_epi16::<SHIFT>(_mm_add_epi16(even, _mm_set1_epi16(EVEN)));
        let odd = _mm_srai_epi16::<SHIFT>(_mm_add_epi16(odd, _mm_set1_epi16(ODD)));
        store8(at_mut(output, 0), _mm_unpacklo_epi16(even, odd));
        store8(at_mut(output, 8), _mm_unpackhi_epi16(even, odd));
    };
    for (input, output) in input
        .windows(10)
        .step_by(8)
        .zip(output[2..].chunks_exact_mut(16))
    {
        eight(at(input, 0), at_mut(output, 0));
    }
    // The last eight, which may overlap those before them.
    eight(at(input, len - 10), at_mut(output, 2 * len - 18));

    output[2 * len - 2] = (3 * input[len - 1] + input[len - 2] + EVEN) >> SHIFT;
    output[2 * len - 1] = (4 * input[len - 1] + ODD) >> SHIFT;
}

#[target_feature(enable = "sse2")]
pub fn upsample_vertical(
    input: &[i16],
    in_near: &[i16],
    in_far: &[i16],
    _scratch: &mut [i16],
    output: &mut [i16],
) {
    vertical::<true>(input, in_near, in_far, output);
}

#[target_feature(enable = "sse2")]
fn vertical<const ROUND: bool>(input: &[i16], in_near: &[i16], in_far: &[i16], output: &mut [i16]) {
    let len = input.len();
    assert_eq!(len * 2, output.len());
    assert_eq!(in_near.len(), len);
    assert_eq!(in_far.len(), len);
    if len < 8 {
        return scalar::upsample_vertical_filtered::<ROUND>(input, in_near, in_far, output);
    }
    let (top, bottom) = output.split_at_mut(len);
    let mut eight = |start: usize| {
        let current = times_three(load8(at(input, start)));
        let mut near = _mm_add_epi16(current, load8(at(in_near, start)));
        let mut far = _mm_add_epi16(current, load8(at(in_far, start)));
        if ROUND {
            near = _mm_srai_epi16::<2>(_mm_add_epi16(near, _mm_set1_epi16(1)));
            far = _mm_srai_epi16::<2>(_mm_add_epi16(far, _mm_set1_epi16(2)));
        }
        store8(at_mut(top, start), near);
        store8(at_mut(bottom, start), far);
    };
    for start in (0..=len - 8).step_by(8) {
        eight(start);
    }
    if !len.is_multiple_of(8) {
        eight(len - 8);
    }
}

#[target_feature(enable = "sse2")]
pub fn upsample_hv(
    input: &[i16],
    in_near: &[i16],
    in_far: &[i16],
    scratch: &mut [i16],
    output: &mut [i16],
) {
    let len = input.len();
    assert_eq!(len * 4, output.len());
    // The sums stay unrounded until both filters have run.
    let sums = &mut scratch[..len * 2];
    vertical::<false>(input, in_near, in_far, sums);
    let (top, bottom) = output.split_at_mut(len * 2);
    horizontal::<4, 8, 7>(&sums[..len], top);
    horizontal::<4, 8, 7>(&sums[len..], bottom);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::UpSampler;

    #[test]
    fn upsampling_matches_the_portable_functions() {
        if !is_x86_feature_detected!("sse2") {
            return;
        }
        // SAFETY: the CPU was asked for SSE2 above, all that the kernels need.
        let kernels: [(UpSampler, UpSampler, usize); 3] = [
            (
                |a, b, c, d, e| unsafe { upsample_horizontal(a, b, c, d, e) },
                scalar::upsample_horizontal,
                2,
            ),
            (
                |a, b, c, d, e| unsafe { upsample_vertical(a, b, c, d, e) },
                scalar::upsample_vertical,
                2,
            ),
            (
                |a, b, c, d, e| unsafe { upsample_hv(a, b, c, d, e) },
                scalar::upsample_hv,
                4,
            ),
        ];
        for len in (3..=80).chain([255, 256, 1280]) {
            for pattern in 0..4 {
                let row = |seed: usize| -> Vec<i16> {
                    (0..len)
                        .map(|x| match pattern {
                            0 => 0,
                            1 => 255,
                            2 => ((x + seed) % 2 * 255) as i16,
                            _ => ((x * 79 + seed * 53 + x * x) % 256) as i16,
                        })
                        .collect()
                };
                let (input, near, far) = (row(0), row(1), row(2));
                for (index, (kernel, portable, factor)) in kernels.into_iter().enumerate() {
                    let mut expected = vec![-1234; len * factor + 12];
                    let mut actual = expected.clone();
                    let mut scratch = vec![0; len * 2];
                    let range = 5..5 + len * factor;
                    portable(
                        &input,
                        &near,
                        &far,
                        &mut scratch,
                        &mut expected[range.clone()],
                    );
                    kernel(&input, &near, &far, &mut scratch, &mut actual[range]);
                    assert_eq!(actual, expected, "{index}, len {len}, pattern {pattern}");
                }
            }
        }
    }
}
