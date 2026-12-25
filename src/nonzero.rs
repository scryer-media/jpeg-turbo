//! Which coefficients of a block are not zero.

use crate::mcu::DCT_BLOCK;
use crate::misc::UN_ZIGZAG;

/// Which AC coefficients of `block`, in natural order, are not zero: bit `k`
/// stands for zigzag index `k`. None above the index `last` may be.
///
/// The vector code needs no more than what every CPU of its architecture has,
/// so there is no choice to make at run time.
#[inline(always)]
pub(crate) fn nonzero_mask(block: &[i16; DCT_BLOCK], last: u8) -> u64 {
    #[cfg(all(target_arch = "aarch64", target_endian = "little", not(miri)))]
    let mask = {
        let _ = last;
        neon(block)
    };
    #[cfg(all(target_arch = "x86_64", not(miri)))]
    let mask = {
        let _ = last;
        sse2(block)
    };
    #[cfg(not(any(
        all(target_arch = "aarch64", target_endian = "little", not(miri)),
        all(target_arch = "x86_64", not(miri))
    )))]
    let mask = one_by_one(block, last);
    mask
}

/// The highest bit of `mask`, or 0 if there is none.
#[inline(always)]
pub(crate) const fn last_of(mask: u64) -> u8 {
    63 - (mask | 1).leading_zeros() as u8
}

#[cfg(any(
    test,
    not(any(
        all(target_arch = "aarch64", target_endian = "little", not(miri)),
        all(target_arch = "x86_64", not(miri))
    ))
))]
fn one_by_one(block: &[i16; DCT_BLOCK], last: u8) -> u64 {
    (1..=usize::from(last & 63)).fold(0, |mask, k| {
        mask | u64::from(block[UN_ZIGZAG[k] & 63] != 0) << k
    })
}

#[cfg(all(target_arch = "aarch64", target_endian = "little", not(miri)))]
#[inline(always)]
fn neon(block: &[i16; DCT_BLOCK]) -> u64 {
    use core::arch::aarch64::*;

    /// The places of the coefficients, by zigzag index.
    const PLACES: [[u8; 16]; 4] = {
        let mut places = [[0; 16]; 4];
        let mut k = 0;
        while k < 64 {
            places[k / 16][k % 16] = UN_ZIGZAG[k] as u8;
            k += 1;
        }
        places
    };
    const BITS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

    // SAFETY: every AArch64 CPU that the crate builds for has NEON. The loads
    // read the 64 elements of `block`, 32 at a time, and the 16 bytes of an
    // array each.
    unsafe {
        let low = vld1q_s16_x4(block.as_ptr());
        let high = vld1q_s16_x4(block.as_ptr().add(32));
        let bytes = |a, b| {
            vuzp1q_u8(
                vreinterpretq_u8_u16(vtstq_s16(a, a)),
                vreinterpretq_u8_u16(vtstq_s16(b, b)),
            )
        };
        let natural = uint8x16x4_t(
            bytes(low.0, low.1),
            bytes(low.2, low.3),
            bytes(high.0, high.1),
            bytes(high.2, high.3),
        );
        let bits = vld1q_u8(BITS.as_ptr());
        let zigzag = |k: usize| vandq_u8(vqtbl4q_u8(natural, vld1q_u8(PLACES[k].as_ptr())), bits);
        let quarters = vpaddq_u8(
            vpaddq_u8(zigzag(0), zigzag(1)),
            vpaddq_u8(zigzag(2), zigzag(3)),
        );
        let mask = vpaddq_u8(quarters, quarters);
        vgetq_lane_u64::<0>(vreinterpretq_u64_u8(mask)) & !1
    }
}

#[cfg(all(target_arch = "x86_64", not(miri)))]
#[inline(always)]
fn sse2(block: &[i16; DCT_BLOCK]) -> u64 {
    use core::arch::x86_64::*;

    /// The zigzag index of each place.
    const ORDER: [u8; 64] = {
        let mut order = [0; 64];
        let mut k = 0;
        while k < 64 {
            order[UN_ZIGZAG[k]] = k as u8;
            k += 1;
        }
        order
    };

    let mut natural = 0_u64;
    for (index, part) in block.as_chunks::<16>().0.iter().enumerate() {
        // SAFETY: every x86-64 CPU has SSE2. The loads read the 16 elements
        // of `part`, eight at a time, and need no alignment.
        let zero = unsafe {
            let low = _mm_loadu_si128(part.as_ptr().cast());
            let high = _mm_loadu_si128(part.as_ptr().add(8).cast());
            // Saturation leaves a value that is not zero as one.
            _mm_movemask_epi8(_mm_cmpeq_epi8(
                _mm_packs_epi16(low, high),
                _mm_setzero_si128(),
            ))
        };
        natural |= u64::from(!zero as u16) << (16 * index);
    }
    let mut mask = 0;
    while natural != 0 {
        mask |= 1_u64 << (ORDER[natural.trailing_zeros() as usize & 63] & 63);
        natural &= natural - 1;
    }
    mask & !1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_match_the_coefficients_one_by_one() {
        let mut state = 0x2545_F491_u32;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for round in 0..2000 {
            let density = round % 9 + 1;
            let mut block = [0_i16; 64];
            for value in &mut block {
                if random() % density == 0 {
                    *value =
                        [1, -1, 256, i16::MIN, i16::MAX, random() as i16][random() as usize % 6];
                }
            }
            let expected = one_by_one(&block, 63);
            assert_eq!(nonzero_mask(&block, 63), expected);
            assert_eq!(nonzero_mask(&block, last_of(expected)), expected);
        }
        for k in 0..64 {
            let mut block = [0; 64];
            block[UN_ZIGZAG[k]] = -3;
            let mask = nonzero_mask(&block, 63);
            assert_eq!(mask, 1 << k & !1);
            assert_eq!(usize::from(last_of(mask)), k);
        }
    }
}
