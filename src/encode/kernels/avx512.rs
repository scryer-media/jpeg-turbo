//! For x86-64 CPUs with the parts of AVX-512 that came with Ice Lake and Zen 4.
//!
//! Vectors have 512 bits where that takes half the instructions or fewer: for
//! the masks and the symbols of a block, and to put its coefficients in zigzag
//! order. The transform stays with the 256 of AVX2, as some CPUs run slower while
//! they multiply wider vectors, and so does the conversion of colours, which has
//! nothing to gain.

use core::arch::x86_64::*;

use super::{
    super::{
        Block,
        masks::{Refined, Symbols, Vectors},
        tables::ZIGZAG,
    },
    Level, x86,
};

/// Stands for a CPU that has what [`Level::Avx512`] names, as [`Avx512::get`]
/// makes the only ones there are.
#[derive(Clone, Copy)]
pub(in super::super) struct Avx512(());

impl Avx512 {
    #[inline]
    pub(in super::super) fn get() -> Option<Self> {
        (Level::get() >= Level::Avx512).then_some(Self(()))
    }

    /// See [`x86::forward_two`].
    #[inline]
    pub(in super::super) fn forward_two(
        self,
        samples: &[u8],
        line: usize,
        or_white: bool,
    ) -> [Option<Block>; 2] {
        // SAFETY: the CPU has the features, or there were no `self`.
        unsafe { forward_two(samples, line, or_white) }
    }
}

impl Vectors for Avx512 {
    const MANY: u32 = 10;

    #[inline(always)]
    fn nonzero(self, block: &Block) -> u64 {
        // SAFETY: the CPU has the features, or there were no `self`.
        unsafe { nonzero(block) }
    }

    #[inline(always)]
    fn present(self, block: &Block, low: u32) -> u64 {
        // SAFETY: the CPU has the features, or there were no `self`.
        unsafe { present(block, low) }
    }

    #[inline(always)]
    fn refined(self, block: &Block, low: u32) -> Refined {
        // SAFETY: the CPU has the features, or there were no `self`.
        unsafe { refined(block, low) }
    }

    #[inline(always)]
    fn symbols(
        self,
        block: &Block,
        all: u64,
        low: u32,
        parts: &[u8; 64],
        out: &mut Symbols,
    ) -> u64 {
        // SAFETY: the CPU has the features, or there were no `self`.
        unsafe { symbols(block, all, low, parts, out) }
    }
}

/// The same value. The compiler does not know any more where it comes from, and so
/// does not make one shuffle that takes three steps of two that take one each.
#[inline]
#[target_feature(enable = "avx512f,avx512vl")]
fn unknown(mut value: __m256i) -> __m256i {
    // SAFETY: there are no instructions. The register stays as it is.
    unsafe {
        core::arch::asm!(
            "/* {0} */",
            inout(ymm_reg) value,
            options(pure, nomem, nostack, preserves_flags),
        );
    }
    value
}

/// The bytes of an array that has as many as a vector.
#[inline]
#[target_feature(enable = "avx512f")]
fn bytes(from: &[u8; 64]) -> __m512i {
    // SAFETY: the pointer is that of 64 bytes, which is what is read. It needs no
    // alignment.
    unsafe { _mm512_loadu_si512(from.as_ptr().cast()) }
}

#[inline]
#[target_feature(enable = "avx512f")]
fn load(block: &Block) -> [__m512i; 2] {
    let (halves, _) = block.as_chunks::<32>();
    // SAFETY: the pointers are those of 32 values of 16 bits, which is what is
    // read. They need no alignment.
    [&halves[0], &halves[1]].map(|half| unsafe { _mm512_loadu_si512(half.as_ptr().cast()) })
}

/// The mask of the coefficients for which `is` gives a one.
#[inline]
#[target_feature(enable = "avx512f")]
fn mask(halves: [__m512i; 2], is: impl Fn(__m512i) -> __mmask32) -> u64 {
    let [low, high] = halves.map(is);
    u64::from(high) << 32 | u64::from(low)
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
fn nonzero(block: &Block) -> u64 {
    mask(load(block), |values| _mm512_test_epi16_mask(values, values))
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
fn present(block: &Block, low: u32) -> u64 {
    let above = _mm512_set1_epi16(-1 << low);
    mask(load(block), |values| {
        _mm512_test_epi16_mask(_mm512_abs_epi16(values), above)
    })
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
fn refined(block: &Block, low: u32) -> Refined {
    let values = load(block);
    let magnitudes = values.map(|values| _mm512_abs_epi16(values));
    let any = |bits: i16| {
        let bits = _mm512_set1_epi16(bits);
        mask(magnitudes, |values| _mm512_test_epi16_mask(values, bits))
    };
    let zero = _mm512_setzero_si512();
    Refined {
        present: any(-1 << low),
        old: any(-2 << low),
        odd: any(1 << low),
        positive: mask(values, |values| _mm512_cmpgt_epi16_mask(values, zero)),
    }
}

/// The numbers from `first` on, `step` apart.
const fn count(first: u8, step: u8) -> [u8; 64] {
    let mut numbers = [first; 64];
    let mut at = 1;
    while at < 64 {
        numbers[at] = numbers[at - 1].wrapping_add(step);
        at += 1;
    }
    numbers
}

/// A byte of one vector and the byte in the same place of another, in turns,
/// from the place `first` on.
const fn in_turns(first: u8) -> [u8; 64] {
    let mut places = [0; 64];
    let mut at = 0;
    while at < 64 {
        places[at] = first + at as u8 / 2 + at as u8 % 2 * 64;
        at += 1;
    }
    places
}

/// How many bits a number of four bits has, and `more` if it has any.
const fn lengths(more: i8) -> __m128i {
    let mut lengths = [0; 16];
    let mut at = 1_usize;
    while at < 16 {
        lengths[at] = at.ilog2() as i8 + 1 + more;
        at += 1;
    }
    // SAFETY: both are 16 bytes, for which any value is valid.
    unsafe { core::mem::transmute(lengths) }
}

/// See [`Vectors::symbols`].
#[inline]
#[target_feature(enable = "bmi2,popcnt,avx512f,avx512bw,avx512vbmi,avx512vbmi2")]
fn symbols(block: &Block, all: u64, low: u32, parts: &[u8; 64], out: &mut Symbols) -> u64 {
    let shift = _mm_cvtsi32_si128(low as i32);
    let magnitudes = load(block).map(|values| _mm512_srl_epi16(_mm512_abs_epi16(values), shift));
    let [first, second] = magnitudes;
    let even = bytes(const { &count(0, 2) });
    let odd = bytes(const { &count(1, 2) });
    let lower = _mm512_permutex2var_epi8(first, even, second);
    let upper = _mm512_permutex2var_epi8(first, odd, second);

    // Four bits at a time, of which the highest that are not zero have the
    // greatest length.
    let nibble = _mm512_set1_epi8(15);
    let length = |table, nibbles| _mm512_shuffle_epi8(_mm512_broadcast_i32x4(table), nibbles);
    let bits = [
        length(const { lengths(0) }, _mm512_and_si512(lower, nibble)),
        length(
            const { lengths(4) },
            _mm512_and_si512(_mm512_srli_epi16::<4>(lower), nibble),
        ),
        length(const { lengths(8) }, upper),
    ];
    let [a, b, c] = bits;
    let bits = _mm512_max_epu8(_mm512_max_epu8(a, b), c);

    // From here on only the coefficients that are in `all`, one after the other.
    let number = all.count_ones();
    let there = _bzhi_u64(!0, number);
    let places = bytes(const { &count(0, 1) });
    let bits = _mm512_maskz_compress_epi8(all, bits);
    let at = _mm512_maskz_compress_epi8(all, places);
    // The place of the one before, and that of the DC coefficient for the first.
    let before = _mm512_maskz_permutexvar_epi8(!1, bytes(const { &count(255, 1) }), at);
    let ones = _mm512_set1_epi8(-1);
    let zeros = _mm512_add_epi8(_mm512_sub_epi8(at, before), ones);
    let high = _mm512_set1_epi8(-16);
    // The lowest four bits of `zeros` above those of `bits`.
    let symbols = _mm512_ternarylogic_epi64::<0xEA>(_mm512_slli_epi16::<4>(zeros), high, bits);
    let part = _mm512_permutexvar_epi8(at, bytes(parts));

    let (low_half, high_half) = out.index.split_at_mut(32);
    // SAFETY: each half has 32 values of 16 bits, which is what is written. The
    // pointers need no alignment.
    unsafe {
        let from = bytes(const { &in_turns(0) });
        let index = _mm512_permutex2var_epi8(symbols, from, part);
        _mm512_storeu_si512(low_half.as_mut_ptr().cast(), index);
        if number > 32 {
            let from = bytes(const { &in_turns(32) });
            let index = _mm512_permutex2var_epi8(symbols, from, part);
            _mm512_storeu_si512(high_half.as_mut_ptr().cast(), index);
        }
    }
    let long = _mm512_mask_cmpgt_epu8_mask(there, zeros, nibble);
    if long != 0 {
        // SAFETY: the pointer is that of 64 bytes borrowed for writing, which is
        // what is written. It needs no alignment.
        unsafe { _mm512_storeu_si512(out.zeros.as_mut_ptr().cast(), zeros) };
    }
    long
}

/// Where the bytes of 32 coefficients are, from number `first` of the zigzag order
/// on: in the upper or in the lower four rows of a block, row by row; and those
/// that are in the lower ones.
const fn places(first: usize) -> ([u8; 64], u64) {
    let (mut places, mut lower) = ([0; 64], 0);
    let mut at = 0;
    while at < 32 {
        let place = ZIGZAG[first + at];
        places[2 * at] = place % 32 * 2;
        places[2 * at + 1] = place % 32 * 2 + 1;
        if place >= 32 {
            lower |= 3 << (2 * at);
        }
        at += 1;
    }
    (places, lower)
}

/// See [`x86::rows_of_two`]. Compiled for AVX2 alone: with AVX-512 the compiler
/// makes several instructions of each that packs or multiplies.
#[inline(never)]
#[target_feature(enable = "avx2")]
fn rows_of_two(samples: &[u8], line: usize, or_white: bool) -> ([__m256i; 8], i32) {
    x86::rows_of_two(samples, line, or_white)
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi")]
fn forward_two(samples: &[u8], line: usize, or_white: bool) -> [Option<Block>; 2] {
    let (rows, white) = rows_of_two(samples, line, or_white);
    // They come from memory. Read two at a time they would have to wait until
    // both are there.
    let rows = rows.map(|row| unknown(row));
    let two = |a, b| _mm512_inserti64x4::<1>(_mm512_castsi256_si512(a), b);
    let [a, b, c, d, e, f, g, h] = rows;
    let (ab, cd, ef, gh) = (two(a, b), two(c, d), two(e, f), two(g, h));
    // Four rows of the left block, and of the right one.
    let left = |a, b| _mm512_shuffle_i64x2::<0b10_00_10_00>(a, b);
    let right = |a, b| _mm512_shuffle_i64x2::<0b11_01_11_01>(a, b);

    let block = |upper, lower| {
        let mut block = [0; 64];
        let halves = block.as_chunks_mut::<32>().0.iter_mut();
        for (half, (from, is_lower)) in halves.zip(const { &[places(0), places(32)] }) {
            let from = bytes(from);
            let values = _mm512_permutexvar_epi8(from, upper);
            let values = _mm512_mask_permutexvar_epi8(values, *is_lower, from, lower);
            // SAFETY: the pointer is that of 32 values of 16 bits borrowed for
            // writing, which is what is written. It needs no alignment.
            unsafe { _mm512_storeu_si512(half.as_mut_ptr().cast(), values) };
        }
        block
    };
    [
        (white & 0xFF == 0).then(|| block(left(ab, cd), left(ef, gh))),
        (white >> 8 == 0).then(|| block(right(ab, cd), right(ef, gh))),
    ]
}
