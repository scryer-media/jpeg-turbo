//! The masks of a block with AVX2. The transform and the conversion of colours are
//! in `x86.rs`.

use core::arch::x86_64::*;

use super::{
    super::{
        Block,
        masks::{Base, Refined, Symbols, Vectors},
    },
    Level, x86,
};

/// Stands for a CPU that has what [`Level::Avx2`] names, as [`Avx2::get`] makes
/// the only ones there are.
#[derive(Clone, Copy)]
pub(in super::super) struct Avx2(());

impl Avx2 {
    #[inline]
    pub(in super::super) fn get() -> Option<Self> {
        (Level::get() >= Level::Avx2).then_some(Self(()))
    }
}

impl Vectors for Avx2 {
    const MANY: u32 = Base::MANY;

    #[inline(always)]
    fn nonzero(self, block: &Block) -> u64 {
        // SAFETY: the CPU has AVX2, or there were no `self`.
        unsafe { nonzero(block) }
    }

    #[inline(always)]
    fn present(self, block: &Block, low: u32) -> u64 {
        // SAFETY: the CPU has AVX2, or there were no `self`.
        unsafe { present(block, low) }
    }

    #[inline(always)]
    fn refined(self, block: &Block, low: u32) -> Refined {
        // SAFETY: the CPU has AVX2, or there were no `self`.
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
        Base.symbols(block, all, low, parts, out)
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn load(block: &Block) -> [__m256i; 4] {
    let (quarters, _) = block.as_chunks::<16>();
    [0, 1, 2, 3].map(|at| {
        let quarter = &quarters[at];
        // SAFETY: the pointer is that of 16 values of 16 bits, which is what is
        // read. It needs no alignment.
        unsafe { _mm256_loadu_si256(quarter.as_ptr().cast()) }
    })
}

/// The mask of the coefficients for which `is` gives ones.
#[inline]
#[target_feature(enable = "avx2")]
fn mask(quarters: [__m256i; 4], is: impl Fn(__m256i) -> __m256i) -> u64 {
    let [a, b, c, d] = quarters.map(is);
    let half = |a, b| {
        // Packing works on each half of a vector.
        let bytes = _mm256_permute4x64_epi64::<0b11_01_10_00>(x86::packed(a, b));
        u64::from(_mm256_movemask_epi8(bytes) as u32)
    };
    half(c, d) << 32 | half(a, b)
}

#[inline]
#[target_feature(enable = "avx2")]
fn nonzero(block: &Block) -> u64 {
    let zero = _mm256_setzero_si256();
    !mask(load(block), |values| _mm256_cmpeq_epi16(values, zero))
}

/// The coefficients whose magnitudes have any of `bits`.
#[inline]
#[target_feature(enable = "avx2")]
fn any(magnitudes: [__m256i; 4], bits: i16) -> u64 {
    let bits = _mm256_set1_epi16(bits);
    let zero = _mm256_setzero_si256();
    !mask(magnitudes, |values| {
        _mm256_cmpeq_epi16(_mm256_and_si256(values, bits), zero)
    })
}

#[inline]
#[target_feature(enable = "avx2")]
fn present(block: &Block, low: u32) -> u64 {
    any(
        load(block).map(|values| _mm256_abs_epi16(values)),
        -1 << low,
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn refined(block: &Block, low: u32) -> Refined {
    let values = load(block);
    let magnitudes = values.map(|values| _mm256_abs_epi16(values));
    let zero = _mm256_setzero_si256();
    Refined {
        present: any(magnitudes, -1 << low),
        old: any(magnitudes, -2 << low),
        odd: any(magnitudes, 1 << low),
        positive: mask(values, |values| _mm256_cmpgt_epi16(values, zero)),
    }
}
