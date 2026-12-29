//! What a file may ask for.

use super::{DecodeError, MAX_PIXELS};

/// The most bytes of application and comment segments under the defaults.
const MAX_METADATA_BYTES: u64 = 16 << 20;
/// The most scans under the defaults.
const MAX_SCANS: u32 = 100;

/// Bounds on what [`read`](crate::read) accepts and what a decode may take.
///
/// ```
/// use jpeg_turbo::DecodeLimits;
///
/// let limits = DecodeLimits::default()
///     .with_max_width(8192)
///     .with_max_height(8192)
///     .with_max_memory(256 << 20);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[must_use]
pub struct DecodeLimits {
    max_pixels: u64,
    max_width: u32,
    max_height: u32,
    max_scans: u32,
    max_metadata_bytes: u64,
    max_memory: u64,
}

impl DecodeLimits {
    /// Allows pictures of at most `max_pixels` pixels, with any width and
    /// height, and any memory. Scans and metadata keep the limits of the
    /// [default](Self::default).
    pub const fn new(max_pixels: u64) -> Self {
        Self {
            max_pixels,
            max_width: u32::MAX,
            max_height: u32::MAX,
            max_scans: MAX_SCANS,
            max_metadata_bytes: MAX_METADATA_BYTES,
            max_memory: u64::MAX,
        }
    }

    /// Sets the most pixels a picture may have.
    pub const fn with_max_pixels(mut self, max_pixels: u64) -> Self {
        self.max_pixels = max_pixels;
        self
    }

    /// Sets the largest width in pixels.
    pub const fn with_max_width(mut self, max_width: u32) -> Self {
        self.max_width = max_width;
        self
    }

    /// Sets the largest height in pixels.
    pub const fn with_max_height(mut self, max_height: u32) -> Self {
        self.max_height = max_height;
        self
    }

    /// Sets the most scans a file may have. Each scan of a progressive file
    /// goes over the whole picture again, however few bytes it has.
    pub const fn with_max_scans(mut self, max_scans: u32) -> Self {
        self.max_scans = max_scans;
        self
    }

    /// Sets the most bytes a file may have in its application and comment
    /// segments, which hold the ICC profile, Exif and XMP.
    pub const fn with_max_metadata_bytes(mut self, max_metadata_bytes: u64) -> Self {
        self.max_metadata_bytes = max_metadata_bytes;
        self
    }

    /// Sets the most bytes a decode may allocate, held against
    /// [`Still::memory_estimate`](crate::Still::memory_estimate) before
    /// anything is decoded. [`read`](crate::read) holds it against what the
    /// file's metadata and tables take before it copies or builds them.
    /// `u64::MAX` is no limit.
    pub const fn with_max_memory(mut self, max_memory: u64) -> Self {
        self.max_memory = max_memory;
        self
    }

    /// The most pixels a picture may have.
    #[must_use]
    pub const fn max_pixels(&self) -> u64 {
        self.max_pixels
    }

    /// The largest width in pixels.
    #[must_use]
    pub const fn max_width(&self) -> u32 {
        self.max_width
    }

    /// The largest height in pixels.
    #[must_use]
    pub const fn max_height(&self) -> u32 {
        self.max_height
    }

    /// The most scans a file may have.
    #[must_use]
    pub const fn max_scans(&self) -> u32 {
        self.max_scans
    }

    /// The most bytes of application and comment segments.
    #[must_use]
    pub const fn max_metadata_bytes(&self) -> u64 {
        self.max_metadata_bytes
    }

    /// The most bytes a decode may allocate.
    #[must_use]
    pub const fn max_memory(&self) -> u64 {
        self.max_memory
    }

    /// Refuses what may take `estimate` bytes when that is over the limit.
    pub(super) fn check_memory(&self, estimate: u64) -> Result<(), DecodeError> {
        if estimate > self.max_memory {
            return Err(DecodeError::TooMuchMemory {
                estimate,
                limits: *self,
            });
        }
        Ok(())
    }

    /// Whether a picture of this size may be decoded, and its RGBA8 pixels
    /// can be one buffer.
    pub(super) fn allow(&self, width: u32, height: u32) -> bool {
        let pixels = u64::from(width) * u64::from(height);
        width <= self.max_width
            && height <= self.max_height
            && pixels <= self.max_pixels.min(isize::MAX as u64 / 4)
    }
}

impl Default for DecodeLimits {
    /// [`MAX_PIXELS`] pixels, 100 scans and 16 MiB of metadata, with no limit
    /// on either side alone or on memory.
    fn default() -> Self {
        Self::new(MAX_PIXELS)
    }
}

impl From<u64> for DecodeLimits {
    /// [`DecodeLimits::new`].
    fn from(max_pixels: u64) -> Self {
        Self::new(max_pixels)
    }
}
