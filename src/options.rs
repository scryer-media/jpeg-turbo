/*
 * Copyright (c) 2023.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! Decoder options

use crate::colorspace::ColorSpace;
use crate::cpu;

/// Native JPEG reduced-IDCT output ratios. Dimensions are rounded up.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JpegScale {
    /// Decode at one half of the coded width and height.
    Half,
    /// Decode at one quarter of the coded width and height.
    Quarter,
    /// Decode at one eighth of the coded width and height.
    Eighth,
    /// Decode at three eighths of the coded width and height.
    ThreeEighths,
    /// Decode at five eighths of the coded width and height.
    FiveEighths,
    /// Decode at three quarters of the coded width and height.
    ThreeQuarters,
    /// Decode at seven eighths of the coded width and height.
    SevenEighths,
}

impl JpegScale {
    /// The numerator of the reduced output ratio.
    #[must_use]
    pub const fn numerator(self) -> usize {
        match self {
            Self::Half | Self::Quarter | Self::Eighth => 1,
            Self::ThreeEighths | Self::ThreeQuarters => 3,
            Self::FiveEighths => 5,
            Self::SevenEighths => 7,
        }
    }

    /// The denominator of the reduced output ratio (2, 4, or 8).
    #[must_use]
    pub const fn denominator(self) -> usize {
        match self {
            Self::Half => 2,
            Self::Quarter | Self::ThreeQuarters => 4,
            Self::Eighth | Self::ThreeEighths | Self::FiveEighths | Self::SevenEighths => 8,
        }
    }
}

/// Decoder options
#[derive(Debug, Copy, Clone)]
pub struct DecoderOptions {
    /// Images wider than this are refused. Default: 16384
    max_width: usize,
    /// Images taller than this are refused. Default: 16384
    max_height: usize,
    /// Output colorspace. Default: `ColorSpace::RGB`
    out_colorspace: ColorSpace,
    /// Maximum number of scans allowed for progressive images. Default: 100
    max_scans: usize,
    /// Reduced output size, or `None` for full size. Default: `None`
    scale: Option<JpegScale>,
    /// Maximum number of bytes kept of ICC profile chunks, and separately of
    /// Extended XMP segments. Default: 16 MiB
    max_metadata_size: usize,
    /// Whether to error out on image non-conformance. Default: false
    strict_mode: bool,
    /// Whether the decoder may use the vector code paths. Default: true
    use_unsafe: bool,
}

/// Initializers
impl DecoderOptions {
    /// The same as [`DecoderOptions::default`]
    ///
    /// The vector code paths stay on; to turn them off use
    /// [`set_use_unsafe(false)`](Self::set_use_unsafe).
    pub fn new_safe() -> DecoderOptions {
        DecoderOptions::default()
    }

    /// The same as [`DecoderOptions::default`]
    pub fn new_fast() -> DecoderOptions {
        DecoderOptions::default()
    }

    /// The same as [`DecoderOptions::default`]
    pub fn new_cmd() -> DecoderOptions {
        DecoderOptions::default()
    }
}

/// Limits and modes
impl DecoderOptions {
    /// Get maximum width configured for which the decoder
    /// should not try to decode images greater than this width
    pub const fn max_width(&self) -> usize {
        self.max_width
    }

    /// Get maximum height configured for which the decoder should
    /// not try to decode images greater than this height
    pub const fn max_height(&self) -> usize {
        self.max_height
    }

    /// Return true whether the decoder should be in strict mode
    /// And reject most errors
    pub fn strict_mode(&self) -> bool {
        self.strict_mode
    }
    /// Return true if the decoder should use unsafe
    /// routines where possible
    pub const fn use_unsafe(&self) -> bool {
        self.use_unsafe
    }

    /// Set maximum width for which the decoder should not try
    /// decoding images greater than that width
    ///
    /// # Arguments
    ///
    /// * `width`:  The maximum width allowed
    ///
    /// returns: DecoderOptions
    pub fn set_max_width(mut self, width: usize) -> Self {
        self.max_width = width;
        self
    }

    /// Set maximum height for which the decoder should not try
    /// decoding images greater than that height
    /// # Arguments
    ///
    /// * `height`: The maximum height allowed
    ///
    /// returns: DecoderOptions
    ///
    pub fn set_max_height(mut self, height: usize) -> Self {
        self.max_height = height;
        self
    }

    /// Whether the decoder may use its vector code. On by default.
    ///
    /// Without it the same pixels are decoded more slowly.
    pub fn set_use_unsafe(mut self, yes: bool) -> Self {
        self.use_unsafe = yes;
        self
    }

    /// Set whether the decoder should be in standards conforming/
    /// strict mode
    ///
    /// This reduces the error tolerance level for the decoders and invalid
    /// samples will be rejected by the decoder
    ///
    /// # Arguments
    ///
    /// * `yes`:
    ///
    /// returns: DecoderOptions
    ///
    pub fn set_strict_mode(mut self, yes: bool) -> Self {
        self.strict_mode = yes;
        self
    }
}

/// Output and scan options
impl DecoderOptions {
    /// Get maximum scans for which the jpeg decoder
    /// should not go above for progressive images
    pub const fn jpeg_get_max_scans(&self) -> usize {
        self.max_scans
    }

    /// Set maximum scans for which the jpeg decoder should
    /// not exceed when reconstructing images.
    ///
    /// The scan after them is refused before any of it is decoded.
    pub fn jpeg_set_max_scans(mut self, max_scans: usize) -> Self {
        self.max_scans = max_scans;
        self
    }

    /// Get the maximum number of bytes the decoder keeps of ICC profile
    /// chunks, and separately of Extended XMP segments
    pub const fn jpeg_get_max_metadata_size(&self) -> usize {
        self.max_metadata_size
    }

    /// Set the maximum number of bytes the decoder keeps of ICC profile
    /// chunks, and separately of Extended XMP segments.
    ///
    /// An Extended XMP segment also counts the memory of its record and GUID.
    /// A chunk or segment past the limit is dropped. The image still decodes,
    /// without that ICC profile or Extended XMP.
    pub fn jpeg_set_max_metadata_size(mut self, max_size: usize) -> Self {
        self.max_metadata_size = max_size;
        self
    }

    /// Get the scale for packed output, or `None` for full size.
    #[must_use]
    pub const fn jpeg_get_scale(&self) -> Option<JpegScale> {
        self.scale
    }

    /// Select native reduced-IDCT output for packed decoding.
    ///
    /// Pass `None` to restore full-size output. This does not change coded
    /// dimensions, raw component output, or scanline sessions.
    #[must_use]
    pub fn jpeg_set_scale(mut self, scale: impl Into<Option<JpegScale>>) -> Self {
        self.scale = scale.into();
        self
    }

    /// Get expected output colorspace set by the user for which the image
    /// is expected to be reconstructed into.
    ///
    /// This may be different from the
    pub const fn jpeg_get_out_colorspace(&self) -> ColorSpace {
        self.out_colorspace
    }
    /// Set expected colorspace for which the jpeg output is expected to be in
    ///
    /// This is mainly provided as is, we do not guarantee the decoder can convert to all colorspaces
    /// and the decoder can change it internally when it sees fit.
    #[must_use]
    pub fn jpeg_set_out_colorspace(mut self, colorspace: ColorSpace) -> Self {
        self.out_colorspace = colorspace;
        self
    }
}

/// Which vector code paths this decode uses
impl DecoderOptions {
    /// Whether the AVX2 code paths are used: allowed by
    /// [`set_use_unsafe`](Self::set_use_unsafe) and present on this CPU.
    pub fn use_avx2(&self) -> bool {
        self.use_unsafe && cpu::level() >= cpu::Level::Avx2
    }

    /// Whether SSE4.1 code paths can be used: allowed by
    /// [`set_use_unsafe`](Self::set_use_unsafe) and present on this CPU. The
    /// AVX2 ones come first where there are any.
    pub fn use_sse41(&self) -> bool {
        self.use_unsafe && cpu::level() >= cpu::Level::Sse41
    }

    /// Whether SSE2 code paths can be used: allowed by
    /// [`set_use_unsafe`](Self::set_use_unsafe) and present on this CPU. The
    /// SSE4.1 and AVX2 ones come first where there are any.
    pub fn use_sse2(&self) -> bool {
        self.use_unsafe && cpu::level() >= cpu::Level::Sse2
    }

    /// Whether the NEON code paths are used: allowed by
    /// [`set_use_unsafe`](Self::set_use_unsafe) and an aarch64 build, where
    /// NEON is always present.
    pub fn use_neon(&self) -> bool {
        self.use_unsafe && cpu::level() == cpu::Level::Neon
    }
}

impl Default for DecoderOptions {
    /// The defaults:
    ///
    /// - max_width: 16384
    /// - max_height: 16384
    /// - use_unsafe: true, vector code paths are used where the CPU has them
    /// - max_scans: 100 (progressive images only, a cap that prevents a specific DOS)
    /// - scale: `None`, full size
    /// - max_metadata_size: 16 MiB
    /// - strict_mode: false (slightly corrupt images are allowed)
    /// - out_colorspace: RGB
    fn default() -> Self {
        Self {
            out_colorspace: ColorSpace::RGB,
            max_width: 1 << 14,
            max_height: 1 << 14,
            max_scans: 100,
            scale: None,
            // room for an ICC profile of 255 chunks
            max_metadata_size: 1 << 24,
            strict_mode: false,
            use_unsafe: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DecoderOptions;

    #[test]
    fn set_use_unsafe_false_disables_intrinsics() {
        let options = DecoderOptions::default().set_use_unsafe(false);
        assert!(!options.use_avx2());
        assert!(!options.use_sse41());
        assert!(!options.use_sse2());
        assert!(!options.use_neon());
    }
}
