//! The pixels a few rows at a time.

use std::ops::Range;

/// Some rows of the picture, as RGBA8 from
/// [`Still::decode_pixel_rows`](crate::Still::decode_pixel_rows) or as RGB8
/// from [`Still::decode_rgb_rows`](crate::Still::decode_rgb_rows).
#[derive(Clone, Debug)]
pub struct PixelRows<'a> {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) channels: usize,
    pub(super) rows: Range<u32>,
    pub(super) pixels: &'a [u8],
}

impl PixelRows<'_> {
    /// Which rows of the picture these are, counted from the top. The next
    /// ones handed out start where these end, and the last ones end at
    /// [`Self::height`].
    #[must_use]
    pub fn rows(&self) -> Range<u32> {
        self.rows.clone()
    }

    /// The width of the picture in pixels, at the size it is decoded at.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The height of the whole picture in pixels, at the size it is decoded
    /// at.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The bytes of a pixel: 4 for RGBA8 and 3 for RGB8.
    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The bytes from the start of one row to that of the next in
    /// [`Self::pixels`]. It is always the width times [`Self::channels`], as
    /// nothing lies between two rows.
    #[must_use]
    pub fn stride(&self) -> usize {
        self.width as usize * self.channels
    }

    /// The pixels of all the rows from left to right, [`Self::stride`] bytes
    /// for each of [`Self::rows`].
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        self.pixels
    }

    /// The pixels of row `y` of the picture, [`Self::stride`] bytes; `None`
    /// unless it is in [`Self::rows`].
    #[must_use]
    pub fn row(&self, y: u32) -> Option<&[u8]> {
        if !self.rows.contains(&y) {
            return None;
        }
        let start = (y - self.rows.start) as usize * self.stride();
        self.pixels.get(start..start + self.stride())
    }
}
