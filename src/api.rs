//! Reading JPEG files: [`read`], the [`Still`] it gives, and what that
//! decodes to.
#![deny(missing_docs)]

mod adapter;
mod convert;
mod error;
mod layout;
mod limits;
mod rows;
mod still;
mod walk;

pub use error::{DecodeError, Limit, Malformed, Unsupported};
pub use layout::{Color, Layout};
pub use limits::DecodeLimits;
pub use rows::PixelRows;
pub use still::{DecodeOutput, DecodedPixels, Still, Truncated, decode, read};

/// The largest width and height that a JPEG file can declare.
pub const MAX_DIMENSION: u32 = 65_535;

/// The most pixels a picture may have under the default [`DecodeLimits`].
pub const MAX_PIXELS: u64 = 100_000_000;

/// Whether decoding uses vector kernels on this processor.
///
/// They are for SSE2, SSE4.1 and AVX2 on x86 and for NEON on AArch64. The
/// pixels are the same with and without them; only the time differs.
#[must_use]
pub fn uses_assembly() -> bool {
    adapter::uses_kernels()
}

/// The types a caller may keep or move to another thread.
#[cfg(test)]
const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<Still<'_>>();
    shared::<PixelRows<'_>>();
    shared::<DecodedPixels>();
    shared::<DecodeLimits>();
    shared::<DecodeError>();
};

/// Every x86-64 and AArch64 processor has at least SSE2 or NEON.
#[test]
fn kernels_are_used_where_there_are_some() {
    let expected = cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));
    if expected && !cfg!(miri) {
        assert!(uses_assembly());
    }
}
