//! Which coefficients of a block matter to a scan, a bit for each with the
//! first of them lowest.
//!
//! Each function has a portable version and one with the vector instructions
//! that every CPU of an architecture has: NEON on AArch64 and SSE2 on x86-64.
//! [`Vectors`] has them, and those with AVX2, for the code that is compiled
//! for each.

use super::Block;
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use super::kernels;

/// What a scan that adds the bit `low` needs to know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Refined {
    /// The magnitude is not zero without the bits below `low`.
    pub(super) present: u64,
    /// It is more than one.
    pub(super) old: u64,
    /// Its lowest bit is one.
    pub(super) odd: u64,
    /// The coefficient is above zero.
    pub(super) positive: u64,
}

/// The functions on a block, by the instructions they use.
pub(super) trait Vectors: Copy {
    /// See [`nonzero`].
    fn nonzero(self, block: &Block) -> u64;
    /// See [`present`].
    fn present(self, block: &Block, low: u32) -> u64;
    /// See [`refined`].
    fn refined(self, block: &Block, low: u32) -> Refined;
}

/// What every CPU of an architecture has.
#[derive(Clone, Copy)]
pub(super) struct Base;

impl Vectors for Base {
    #[inline(always)]
    fn nonzero(self, block: &Block) -> u64 {
        nonzero(block)
    }

    #[inline(always)]
    fn present(self, block: &Block, low: u32) -> u64 {
        present(block, low)
    }

    #[inline(always)]
    fn refined(self, block: &Block, low: u32) -> Refined {
        refined(block, low)
    }
}

/// The bits of `bits` that are in `of`, one after the other: the first, which is
/// the lowest, comes out highest.
#[inline(always)]
pub(super) fn gathered(bits: u64, mut of: u64) -> u64 {
    let mut out = 0;
    while of != 0 {
        out = out << 1 | bits >> of.trailing_zeros() & 1;
        of &= of - 1;
    }
    out
}

/// The coefficients that are not zero.
#[inline(always)]
pub(super) fn nonzero(block: &Block) -> u64 {
    #[cfg(target_arch = "aarch64")]
    if kernels::has_base() {
        // SAFETY: every CPU that Rust's AArch64 targets are for has NEON.
        return unsafe { neon::nonzero(block) };
    }
    #[cfg(target_arch = "x86_64")]
    if kernels::has_base() {
        // SAFETY: every x86-64 CPU has SSE2.
        return unsafe { sse2::nonzero(block) };
    }
    portable::present(block, 0)
}

/// The coefficients whose magnitude is not zero without its `low` lowest bits.
#[inline(always)]
pub(super) fn present(block: &Block, low: u32) -> u64 {
    #[cfg(target_arch = "aarch64")]
    if kernels::has_base() {
        // SAFETY: every CPU that Rust's AArch64 targets are for has NEON.
        return unsafe { neon::present(block, low) };
    }
    #[cfg(target_arch = "x86_64")]
    if kernels::has_base() {
        // SAFETY: every x86-64 CPU has SSE2.
        return unsafe { sse2::present(block, low) };
    }
    portable::present(block, low)
}

#[inline(always)]
pub(super) fn refined(block: &Block, low: u32) -> Refined {
    #[cfg(target_arch = "aarch64")]
    if kernels::has_base() {
        // SAFETY: every CPU that Rust's AArch64 targets are for has NEON.
        return unsafe { neon::refined(block, low) };
    }
    #[cfg(target_arch = "x86_64")]
    if kernels::has_base() {
        // SAFETY: every x86-64 CPU has SSE2.
        return unsafe { sse2::refined(block, low) };
    }
    portable::refined(block, low)
}

mod portable {
    use super::{Block, Refined};

    fn mask(block: &Block, is: impl Fn(i16) -> bool) -> u64 {
        let mut mask = 0;
        for (at, &value) in block.iter().enumerate() {
            mask |= u64::from(is(value)) << at;
        }
        mask
    }

    pub(super) fn present(block: &Block, low: u32) -> u64 {
        mask(block, |value| value.unsigned_abs() >> low != 0)
    }

    pub(super) fn refined(block: &Block, low: u32) -> Refined {
        Refined {
            present: present(block, low),
            old: present(block, low + 1),
            odd: mask(block, |value| value.unsigned_abs() >> low & 1 != 0),
            positive: mask(block, |value| value > 0),
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use core::arch::aarch64::*;

    use super::{Block, Refined};

    #[inline]
    #[target_feature(enable = "neon")]
    fn load(values: &[i16; 8]) -> int16x8_t {
        // SAFETY: the pointer is that of eight values, which is what is read.
        // It needs no alignment.
        unsafe { vld1q_s16(values.as_ptr()) }
    }

    /// The mask of the coefficients for which `is` gives ones.
    #[inline]
    #[target_feature(enable = "neon")]
    fn mask(block: &Block, is: impl Fn(int16x8_t) -> uint16x8_t) -> u64 {
        let [a, b, c, d, e, f, g, h] = block.as_chunks::<8>().0 else {
            unreachable!("a block has 64 coefficients");
        };
        let weights = vreinterpretq_u8_u64(vdupq_n_u64(0x8040_2010_0804_0201));
        let sixteen = |low, high| {
            let low = vreinterpretq_u8_u16(is(load(low)));
            let high = vreinterpretq_u8_u16(is(load(high)));
            vandq_u8(vuzp1q_u8(low, high), weights)
        };
        let first = vpaddq_u8(sixteen(a, b), sixteen(c, d));
        let last = vpaddq_u8(sixteen(e, f), sixteen(g, h));
        let all = vpaddq_u8(first, last);
        vgetq_lane_u64::<0>(vreinterpretq_u64_u8(vpaddq_u8(all, all)))
    }

    #[inline]
    #[target_feature(enable = "neon")]
    pub(super) fn nonzero(block: &Block) -> u64 {
        mask(block, |values| vtstq_s16(values, values))
    }

    #[inline]
    #[target_feature(enable = "neon")]
    pub(super) fn present(block: &Block, low: u32) -> u64 {
        let least = vdupq_n_s16(1 << low);
        mask(block, |values| vcgeq_s16(vabsq_s16(values), least))
    }

    #[inline]
    #[target_feature(enable = "neon")]
    pub(super) fn refined(block: &Block, low: u32) -> Refined {
        let bit = vdupq_n_s16(1 << low);
        Refined {
            present: present(block, low),
            old: present(block, low + 1),
            odd: mask(block, |values| vtstq_s16(vabsq_s16(values), bit)),
            positive: mask(block, |values| vcgtzq_s16(values)),
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod sse2 {
    use core::arch::x86_64::*;

    use super::{Block, Refined};

    #[inline]
    #[target_feature(enable = "sse2")]
    fn load(values: &[i16; 8]) -> __m128i {
        // SAFETY: the pointer is that of eight values, which is what is read.
        // It needs no alignment.
        unsafe { _mm_loadu_si128(values.as_ptr().cast()) }
    }

    #[inline]
    #[target_feature(enable = "sse2")]
    fn abs(values: __m128i) -> __m128i {
        let sign = _mm_srai_epi16::<15>(values);
        _mm_sub_epi16(_mm_xor_si128(values, sign), sign)
    }

    /// The mask of the coefficients for which `is` gives ones.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn mask(block: &Block, is: impl Fn(__m128i) -> __m128i) -> u64 {
        let mut mask = 0;
        for (at, values) in block.as_chunks::<16>().0.iter().enumerate() {
            let [low, high] = values.as_chunks::<8>().0 else {
                unreachable!("sixteen values are two times eight");
            };
            let bytes = _mm_packs_epi16(is(load(low)), is(load(high)));
            mask |= (_mm_movemask_epi8(bytes) as u64) << (16 * at);
        }
        mask
    }

    #[inline]
    #[target_feature(enable = "sse2")]
    pub(super) fn nonzero(block: &Block) -> u64 {
        let zero = _mm_setzero_si128();
        !mask(block, |values| _mm_cmpeq_epi16(values, zero))
    }

    #[inline]
    #[target_feature(enable = "sse2")]
    pub(super) fn present(block: &Block, low: u32) -> u64 {
        let below = _mm_set1_epi16((1 << low) - 1);
        mask(block, |values| _mm_cmpgt_epi16(abs(values), below))
    }

    #[inline]
    #[target_feature(enable = "sse2")]
    pub(super) fn refined(block: &Block, low: u32) -> Refined {
        let bit = _mm_set1_epi16(1 << low);
        let zero = _mm_setzero_si128();
        Refined {
            present: present(block, low),
            old: present(block, low + 1),
            odd: mask(block, |values| {
                _mm_cmpeq_epi16(_mm_and_si128(abs(values), bit), bit)
            }),
            positive: mask(block, |values| _mm_cmpgt_epi16(values, zero)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_arch = "x86_64")]
    fn check(vectors: impl Vectors, block: &Block) {
        assert_eq!(vectors.nonzero(block), portable::present(block, 0));
        for low in 0..4 {
            assert_eq!(vectors.present(block, low), portable::present(block, low));
            let refined = portable::refined(block, low);
            assert_eq!(vectors.refined(block, low), refined);
        }
    }

    #[test]
    fn vectors_give_what_the_portable_code_gives() {
        let mut state = 1_u32;
        for round in 0..2000 {
            let block: Block = std::array::from_fn(|at| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let value = (state >> 16) as i16;
                match round % 6 {
                    0 => (value % 1025).clamp(-1024, 1023),
                    1 => value % 5,
                    4 => value % 4096,
                    5 => value,
                    2 => [0, 0, 0, 1, -1, 2, -4, 1023][(value & 7) as usize],
                    _ => i16::from(at == round / 6 % 64) * (value % 9),
                }
            });
            assert_eq!(nonzero(&block), portable::present(&block, 0));
            #[cfg(target_arch = "x86_64")]
            if let Some(vectors) = kernels::Avx2::get() {
                check(vectors, &block);
            }
            for low in 0..4 {
                assert_eq!(present(&block, low), portable::present(&block, low));
                assert_eq!(refined(&block, low), portable::refined(&block, low));
            }
        }
    }
}
