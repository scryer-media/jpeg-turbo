//! Loads and stores for the SSE2 and SSE4.1 kernels, on arrays, so that
//! those kernels need no `unsafe` of their own for memory.

#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

#[inline]
#[target_feature(enable = "sse2")]
pub(crate) fn load4(from: &[i32; 4]) -> __m128i {
    // SAFETY: the array is the 16 bytes read; the load needs no alignment.
    unsafe { _mm_loadu_si128(from.as_ptr().cast()) }
}

#[inline]
#[target_feature(enable = "sse2")]
pub(crate) fn load8(from: &[i16; 8]) -> __m128i {
    // SAFETY: the array is the 16 bytes read; the load needs no alignment.
    unsafe { _mm_loadu_si128(from.as_ptr().cast()) }
}

/// Eight samples, each widened to 16 bits.
#[inline]
#[target_feature(enable = "sse2")]
pub(crate) fn load8_samples(from: &[u8; 8]) -> __m128i {
    // SAFETY: the array is the eight bytes read; the load needs no alignment.
    let samples = unsafe { _mm_loadl_epi64(from.as_ptr().cast()) };
    _mm_unpacklo_epi8(samples, _mm_setzero_si128())
}

#[inline]
#[target_feature(enable = "sse2")]
pub(crate) fn store8(to: &mut [i16; 8], value: __m128i) {
    // SAFETY: the array is the 16 bytes written; the store needs no alignment.
    unsafe { _mm_storeu_si128(to.as_mut_ptr().cast(), value) }
}

/// The low eight bytes of `value`.
#[inline]
#[target_feature(enable = "sse2")]
pub(crate) fn store8_samples(to: &mut [u8; 8], value: __m128i) {
    // SAFETY: the array is the eight bytes written; the store needs no alignment.
    unsafe { _mm_storel_epi64(to.as_mut_ptr().cast(), value) }
}

#[inline]
#[target_feature(enable = "sse2")]
pub(crate) fn store16(to: &mut [u8; 16], value: __m128i) {
    // SAFETY: the array is the 16 bytes written; the store needs no alignment.
    unsafe { _mm_storeu_si128(to.as_mut_ptr().cast(), value) }
}

/// The `N` elements of `slice` from `start`.
#[inline(always)]
pub(crate) fn at<T, const N: usize>(slice: &[T], start: usize) -> &[T; N] {
    slice[start..].first_chunk().expect("enough elements")
}

/// The `N` elements of `slice` from `start`.
#[inline(always)]
pub(crate) fn at_mut<T, const N: usize>(slice: &mut [T], start: usize) -> &mut [T; N] {
    slice[start..].first_chunk_mut().expect("enough elements")
}
