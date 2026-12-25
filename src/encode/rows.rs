//! Encoding a picture that comes a few rows at a time.

use std::fmt;

use super::{
    EncodeError, EncodeInput, EncodeOptions,
    picture::{Picture, Pixels},
};

/// Encodes a picture whose rows come from the top down, any number at a time.
///
/// The file is the one that [`encode_rgb8`](crate::encode_rgb8) and the other
/// functions give for the same pixels and options. The rows are not kept; what
/// is, [`EncodeOptions::memory_estimate`] says, and
/// [`EncodeOptions::with_max_memory`] limits it.
///
/// ```
/// use jpeg_turbo::{EncodeOptions, RowEncoder};
///
/// let options = EncodeOptions::new(80);
/// let mut encoder = RowEncoder::rgb8(320, 200, &options)?;
/// for y in 0..200 {
///     encoder.push_rows(&[y; 320 * 3])?;
/// }
/// let file = encoder.finish()?;
/// # Ok::<(), jpeg_turbo::EncodeError>(())
/// ```
#[must_use = "`finish` makes the file"]
pub struct RowEncoder<'a> {
    picture: Picture<'a>,
    pixels: Pixels,
    row: usize,
    height: u32,
}

impl<'a> RowEncoder<'a> {
    /// Rows of red, green and blue.
    pub fn rgb8(width: u32, height: u32, options: &EncodeOptions<'a>) -> Result<Self, EncodeError> {
        Self::new(width, height, options, Pixels::Rgb)
    }

    /// Rows of red, green, blue and alpha. A JPEG file has no alpha: it is
    /// ignored, and the colour under transparent pixels is encoded as it is.
    pub fn rgba8(
        width: u32,
        height: u32,
        options: &EncodeOptions<'a>,
    ) -> Result<Self, EncodeError> {
        Self::new(width, height, options, Pixels::Rgba)
    }

    /// Rows of grey.
    pub fn gray8(
        width: u32,
        height: u32,
        options: &EncodeOptions<'a>,
    ) -> Result<Self, EncodeError> {
        Self::new(width, height, options, Pixels::Gray)
    }

    pub(super) fn new(
        width: u32,
        height: u32,
        options: &EncodeOptions<'a>,
        pixels: Pixels,
    ) -> Result<Self, EncodeError> {
        let input = match pixels {
            Pixels::Rgb => EncodeInput::Rgb8,
            Pixels::Rgba => EncodeInput::Rgba8,
            Pixels::Gray => EncodeInput::Gray8,
        };
        Ok(Self {
            picture: options.picture(width, height, input)?,
            pixels,
            // The width has been checked, and is less than 65536.
            row: width as usize * pixels.bytes(),
            height,
        })
    }

    /// Takes the next rows, any whole number of them. When this gives an error
    /// none of them was taken.
    pub fn push_rows(&mut self, rows: &[u8]) -> Result<(), EncodeError> {
        if !rows.len().is_multiple_of(self.row) {
            return Err(EncodeError::RowLength {
                expected: self.row,
                actual: rows.len(),
            });
        }
        let after = self.picture.rows() as u64 + (rows.len() / self.row) as u64;
        if after > u64::from(self.height) {
            return Err(EncodeError::RowCount {
                expected: self.height,
                actual: after,
            });
        }
        for row in rows.chunks_exact(self.row) {
            self.picture.push_pixels(row, self.pixels);
        }
        Ok(())
    }

    /// Ends the picture and gives the file. All rows must have been pushed.
    pub fn finish(self) -> Result<Vec<u8>, EncodeError> {
        let rows = self.picture.rows() as u64;
        if rows != u64::from(self.height) {
            return Err(EncodeError::RowCount {
                expected: self.height,
                actual: rows,
            });
        }
        Ok(self.picture.finish())
    }
}

impl fmt::Debug for RowEncoder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RowEncoder")
            .field("row", &self.row)
            .field("height", &self.height)
            .field("rows_taken", &self.picture.rows())
            .finish_non_exhaustive()
    }
}
