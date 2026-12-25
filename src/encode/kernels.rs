//! Transforms and conversions with vector instructions.
//!
//! What runs everywhere is beside each caller, and is the definition: a kernel
//! gives the same integers for every input it is given. NEON and SSE2 are there
//! on every CPU of their architectures; whether AVX2 is, is asked at run time.

#[cfg(target_arch = "aarch64")]
pub(super) mod neon;
#[cfg(target_arch = "x86_64")]
pub(super) mod x86;

/// Whether the functions in [`x86`] that need more than SSE2 may run. They are
/// all compiled for the same features.
#[cfg(target_arch = "x86_64")]
#[inline]
pub(super) fn has_avx2() -> bool {
    is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("bmi1")
        && is_x86_feature_detected!("bmi2")
        && is_x86_feature_detected!("lzcnt")
}
