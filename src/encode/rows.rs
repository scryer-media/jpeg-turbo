//! Encoding a picture that comes a few rows at a time.

use std::{fmt, io};

use super::{
    EncodeError, EncodeInput, EncodeOptions,
    output::{Held, Output, Written},
    picture::{Picture, Pixels},
    planar::{self, PlanarFormat},
};
use crate::PlaneRows;

/// Encodes a picture whose rows come from the top down, any number at a time.
///
/// The file is the one that [`encode_rgb8`](crate::encode_rgb8) and the other
/// functions give for the same picture and options. The rows are not kept; what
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
    rows: Rows<'a>,
    file: Held,
}

impl<'a> RowEncoder<'a> {
    /// Rows of red, green and blue.
    pub fn rgb8(width: u32, height: u32, options: &EncodeOptions<'a>) -> Result<Self, EncodeError> {
        Self::new(width, height, options, EncodeInput::Rgb8)
    }

    /// Rows of red, green, blue and alpha. A JPEG file has no alpha: it is
    /// ignored, and the colour under transparent pixels is encoded as it is.
    pub fn rgba8(
        width: u32,
        height: u32,
        options: &EncodeOptions<'a>,
    ) -> Result<Self, EncodeError> {
        Self::new(width, height, options, EncodeInput::Rgba8)
    }

    /// Rows of grey.
    pub fn gray8(
        width: u32,
        height: u32,
        options: &EncodeOptions<'a>,
    ) -> Result<Self, EncodeError> {
        Self::new(width, height, options, EncodeInput::Gray8)
    }

    /// Rows of planes, which [`push_plane_rows`](Self::push_plane_rows) takes.
    /// They are encoded as they are, as [`encode_planes`](crate::encode_planes)
    /// does.
    ///
    /// The rows that [`Still::decode_coded_rows`](crate::Still::decode_coded_rows)
    /// hands out can be passed on as they come. A file is then encoded again
    /// without its picture ever being held, neither as pixels nor as planes:
    ///
    /// ```
    /// use jpeg_turbo::{DecodeLimits, EncodeOptions, PlanarFormat, RowEncoder, read};
    ///
    /// fn at_quality(file: &[u8], quality: u8) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    ///     let still = read(file, DecodeLimits::default())?;
    ///     let format = PlanarFormat::new(still.width(), still.height(), still.layout());
    ///     let mut encoder = RowEncoder::planes(&format, &EncodeOptions::new(quality))?;
    ///     still.decode_coded_rows(|rows| -> Result<(), Box<dyn std::error::Error>> {
    ///         Ok(encoder.push_plane_rows(rows.planes())?)
    ///     })?;
    ///     Ok(encoder.finish()?)
    /// }
    /// # let file = jpeg_turbo::encode_rgb8(&[90; 40 * 30 * 3], 40, 30, &EncodeOptions::new(95))?;
    /// # assert_eq!(read(&at_quality(&file, 50)?, DecodeLimits::default())?.width(), 40);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// That is for files in grey and [`Color::YCbCr`](crate::Color::YCbCr) of a
    /// layout that is written. At a reduced size the format is that of
    /// [`Still::scaled_width`](crate::Still::scaled_width),
    /// [`Still::scaled_height`](crate::Still::scaled_height) and
    /// [`Still::scaled_layout`](crate::Still::scaled_layout).
    pub fn planes(format: &PlanarFormat, options: &EncodeOptions<'a>) -> Result<Self, EncodeError> {
        Self::new(format.width(), format.height(), options, format.input())
    }

    fn new(
        width: u32,
        height: u32,
        options: &EncodeOptions<'a>,
        input: EncodeInput,
    ) -> Result<Self, EncodeError> {
        let mut file = Held::new();
        let rows = Rows::new(width, height, options, input, &mut file)?;
        Ok(Self { rows, file })
    }

    /// Takes the next rows of pixels, any whole number of them. When this gives an
    /// error other than [`EncodeError::OutOfMemory`] none of them was taken.
    pub fn push_rows(&mut self, rows: &[u8]) -> Result<(), EncodeError> {
        self.rows.push(rows, &mut self.file)
    }

    /// Takes the next rows of every plane, for an encoder made with
    /// [`planes`](Self::planes): those of the luma, and in colour then those of the
    /// blue and of the red colour difference that belong to them. When this gives
    /// an error other than [`EncodeError::OutOfMemory`] none of them was taken.
    ///
    /// Any number of rows may come at a time that does not divide a row of
    /// chroma: in 4:2:0 an even number of rows of luma, except at the end of a
    /// picture whose height is odd.
    pub fn push_plane_rows(&mut self, planes: &[PlaneRows<'_>]) -> Result<(), EncodeError> {
        self.rows.push_planes(planes, &mut self.file)
    }

    /// Ends the picture and gives the file. All rows must have been pushed.
    pub fn finish(mut self) -> Result<Vec<u8>, EncodeError> {
        self.rows.finish(&mut self.file)?;
        self.file.file()
    }
}

impl fmt::Debug for RowEncoder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.rows.debug("RowEncoder", f)
    }
}

/// Encodes as [`RowEncoder`] does, and writes the file to `W` instead of holding
/// it. [`EncodeOptions::memory_estimate_into`] says what is held besides.
///
/// A baseline file with the
/// [standard Huffman tables](EncodeOptions::with_optimized_huffman), as
/// [`Effort::Fastest`](crate::Effort::Fastest) has them, is written as the rows
/// come, some ten thousand bytes at a time. Any other is written by
/// [`finish`](Self::finish), scan after scan.
///
/// ```
/// use jpeg_turbo::{EncodeInput, EncodeOptions, RowWriter};
///
/// let options = EncodeOptions::new(80);
/// let file = Vec::new(); // or a `File`, or any other writer
/// let mut encoder = RowWriter::new(320, 200, EncodeInput::Rgb8, &options, file)?;
/// for y in 0..200 {
///     encoder.push_rows(&[y; 320 * 3])?;
/// }
/// let file = encoder.finish()?;
/// # assert!(file.starts_with(&[0xFF, 0xD8]) && file.ends_with(&[0xFF, 0xD9]));
/// # Ok::<(), jpeg_turbo::EncodeError>(())
/// ```
#[must_use = "`finish` ends the file"]
pub struct RowWriter<'a, W> {
    rows: Rows<'a>,
    out: Written<W>,
}

impl<'a, W: io::Write> RowWriter<'a, W> {
    /// For a picture that comes as `input`. Nothing is written yet.
    pub fn new(
        width: u32,
        height: u32,
        input: EncodeInput,
        options: &EncodeOptions<'a>,
        out: W,
    ) -> Result<Self, EncodeError> {
        let mut out = Written(out);
        let rows = Rows::new(width, height, options, input, &mut out)?;
        Ok(Self { rows, out })
    }

    /// Takes rows as [`RowEncoder::push_rows`] does. After an
    /// [`EncodeError::Write`] every call gives that error again.
    pub fn push_rows(&mut self, rows: &[u8]) -> Result<(), EncodeError> {
        self.rows.push(rows, &mut self.out)
    }

    /// Takes rows as [`RowEncoder::push_plane_rows`] does. After an
    /// [`EncodeError::Write`] every call gives that error again.
    pub fn push_plane_rows(&mut self, planes: &[PlaneRows<'_>]) -> Result<(), EncodeError> {
        self.rows.push_planes(planes, &mut self.out)
    }

    /// Ends the picture, writes the rest of the file and gives back the writer,
    /// which is not flushed. All rows must have been pushed.
    pub fn finish(mut self) -> Result<W, EncodeError> {
        self.rows.finish(&mut self.out)?;
        Ok(self.out.0)
    }
}

impl<W> fmt::Debug for RowWriter<'_, W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.rows.debug("RowWriter", f)
    }
}

/// What both have in common.
struct Rows<'a> {
    picture: Picture<'a>,
    input: EncodeInput,
    height: u32,
    /// Why the file cannot be ended any more.
    failed: Option<EncodeError>,
}

impl<'a> Rows<'a> {
    fn new(
        width: u32,
        height: u32,
        options: &EncodeOptions<'a>,
        input: EncodeInput,
        out: &mut dyn Output,
    ) -> Result<Self, EncodeError> {
        Ok(Self {
            picture: options.picture(width, height, input, false, out)?,
            input,
            height,
            failed: None,
        })
    }

    fn push(&mut self, rows: &[u8], out: &mut dyn Output) -> Result<(), EncodeError> {
        self.failed.map_or(Ok(()), Err)?;
        let Some(pixels) = Pixels::of(self.input) else {
            return Err(EncodeError::Input(self.input));
        };
        // The width is less than 65536.
        let row = self.picture.size().0 * pixels.bytes();
        if !rows.len().is_multiple_of(row) {
            return Err(EncodeError::RowLength {
                expected: row,
                actual: rows.len(),
            });
        }
        let after = self.picture.rows() as u64 + (rows.len() / row) as u64;
        if after > u64::from(self.height) {
            return Err(EncodeError::RowCount {
                expected: self.height,
                actual: after,
            });
        }
        for row in rows.chunks_exact(row) {
            self.picture
                .push_pixels(row, pixels, out)
                .inspect_err(|&error| self.failed = Some(error))?;
        }
        Ok(())
    }

    fn push_planes(
        &mut self,
        planes: &[PlaneRows<'_>],
        out: &mut dyn Output,
    ) -> Result<(), EncodeError> {
        self.failed.map_or(Ok(()), Err)?;
        if !matches!(self.input, EncodeInput::Planes(_)) {
            return Err(EncodeError::Input(self.input));
        }
        let taken = self.picture.rows();
        let result = planar::push_rows(&mut self.picture, planes, out);
        // Rows that are refused are not taken.
        if self.picture.rows() > taken {
            self.failed = result.err();
        }
        result
    }

    fn finish(self, out: &mut dyn Output) -> Result<(), EncodeError> {
        self.failed.map_or(Ok(()), Err)?;
        let rows = self.picture.rows() as u64;
        if rows != u64::from(self.height) {
            return Err(EncodeError::RowCount {
                expected: self.height,
                actual: rows,
            });
        }
        self.picture.finish(None, out)
    }

    fn debug(&self, name: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(name)
            .field("input", &self.input)
            .field("height", &self.height)
            .field("rows_taken", &self.picture.rows())
            .finish_non_exhaustive()
    }
}
