//! Reading JPEG files: [`read`], the [`Still`] it gives, and what that
//! decodes to.
#![deny(missing_docs)]

mod adapter;
mod coded;
mod error;
mod layout;
mod limits;
mod rows;
mod scale;
mod still;
mod walk;

pub use coded::{Channel, CodedRows, PlaneRows};
pub use error::{DecodeError, Limit, Malformed, Unsupported};
pub use layout::{Color, Layout};
pub use limits::DecodeLimits;
pub use rows::PixelRows;
pub use scale::Scale;
pub use still::{DecodeOutput, DecodedPixels, Still, Truncated, decode, read};

/// The largest width and height that a JPEG file can declare.
pub const MAX_DIMENSION: u32 = 65_535;

/// The most pixels a picture may have under the default [`DecodeLimits`].
pub const MAX_PIXELS: u64 = 100_000_000;

/// Whether both decoding and encoding use vector kernels on this processor.
///
/// They are for AVX2, SSE4.1 and SSE2 on x86 and for NEON on AArch64, and in the
/// encoder for AVX-512 too. On 32-bit x86 this is false: decoding has kernels
/// there, and encoding has none. The pixels and the files are the same with and
/// without them; only the time differs.
#[must_use]
pub fn uses_assembly() -> bool {
    crate::encode::HAS_KERNELS && adapter::uses_kernels()
}

/// The types a caller may keep or move to another thread.
#[cfg(test)]
const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<Still<'_>>();
    shared::<PixelRows<'_>>();
    shared::<CodedRows<'_>>();
    shared::<PlaneRows<'_>>();
    shared::<DecodedPixels>();
    shared::<DecodeLimits>();
    shared::<DecodeError>();
};

/// Every AArch64 processor has NEON. A build that tests a level may be held to go
/// without.
#[test]
fn kernels_are_used_where_there_are_some() {
    if cfg!(target_arch = "aarch64") {
        let is_held = crate::cpu::level() == crate::cpu::Level::Portable;
        assert_eq!(uses_assembly(), !is_held);
    }
    if cfg!(target_arch = "x86") {
        assert!(!uses_assembly());
    }
}
