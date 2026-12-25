//! An opened file, and the ways to decode it.

use std::{borrow::Cow, fmt};

use super::{
    Color, DecodeError, DecodeLimits, Layout, PixelRows,
    adapter::{Mode, Pixels, Source, decoder_bytes},
    convert::{Convert, rgb_to_gray, rgb_to_rgba},
    walk::{Metadata, walk},
};

/// Opens a JPEG file and decodes nothing.
///
/// It goes over the segments of the file and its scans, so the size, the
/// metadata and the number of scans are known and held to `limits`, which may
/// also be a number of pixels alone. The [`Still`] borrows `bytes`.
///
/// # Errors
///
/// [`DecodeError`] when the headers are damaged, cut short or over a limit,
/// or when the file uses something this crate does not read. Damage after the
/// headers shows when the picture is decoded.
///
/// ```no_run
/// use jpeg_turbo::{DecodeLimits, read};
///
/// let file = std::fs::read("image.jpg")?;
/// let still = read(&file, DecodeLimits::default())?;
/// println!("{}x{}", still.width(), still.height());
/// let rgba = still.to_rgba8()?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn read(bytes: &[u8], limits: impl Into<DecodeLimits>) -> Result<Still<'_>, DecodeError> {
    let limits = limits.into();
    let (frame, metadata) = walk(bytes, &limits)?;
    let still = Still {
        source: Source::open(bytes, frame)?,
        metadata,
        limits,
        mode: Mode {
            truncated: Truncated::Refuse,
            bands: true,
        },
    };
    still.check_least_memory()?;
    Ok(still)
}

/// Decodes a JPEG file to RGBA8: [`read`] and [`Still::to_rgba8`] in one.
///
/// # Errors
///
/// Those of [`read`] and [`Still::to_rgba8`].
pub fn decode(bytes: &[u8], limits: impl Into<DecodeLimits>) -> Result<DecodedPixels, DecodeError> {
    let still = read(bytes, limits)?;
    Ok(DecodedPixels {
        width: still.width(),
        height: still.height(),
        pixels: still.to_rgba8()?,
    })
}

/// The pixels of a whole picture.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DecodedPixels {
    /// The width in pixels.
    pub width: u32,
    /// The height in pixels.
    pub height: u32,
    /// Red, green, blue and alpha of each pixel, row by row from the top. The
    /// alpha is 255.
    pub pixels: Vec<u8>,
}

/// What to do with a file that ends before its picture does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Truncated {
    /// Return [`DecodeError::Truncated`]. No row is handed out that the file
    /// does not have in full.
    #[default]
    Refuse,
    /// Decode what is there. What is missing of a file with one scan is mid
    /// grey, and of one with several the detail that was still to come. The
    /// headers have to be there in full, and the first scan of a progressive
    /// file: without them it is [`DecodeError::Truncated`] here too.
    Fill,
}

/// A form of output, for [`Still::memory_estimate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DecodeOutput {
    /// [`Still::write_rgba8`].
    WriteRgba8,
    /// [`Still::write_rgb8`].
    WriteRgb8,
    /// [`Still::write_gray8`].
    WriteGray8,
    /// [`Still::to_rgba8`].
    ToRgba8,
    /// [`Still::to_rgb8`].
    ToRgb8,
    /// [`Still::to_gray8`].
    ToGray8,
    /// [`Still::decode_pixel_rows`].
    PixelRows,
    /// [`Still::decode_rgb_rows`].
    RgbRows,
}

/// Where the pixels of a [`DecodeOutput`] go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Write,
    New,
    Rows,
}

impl DecodeOutput {
    const ALL: [Self; 8] = [
        Self::WriteRgba8,
        Self::WriteRgb8,
        Self::WriteGray8,
        Self::ToRgba8,
        Self::ToRgb8,
        Self::ToGray8,
        Self::PixelRows,
        Self::RgbRows,
    ];

    fn parts(self) -> (Pixels, Target) {
        match self {
            Self::WriteRgba8 => (Pixels::Rgba, Target::Write),
            Self::WriteRgb8 => (Pixels::Rgb, Target::Write),
            Self::WriteGray8 => (Pixels::Gray, Target::Write),
            Self::ToRgba8 => (Pixels::Rgba, Target::New),
            Self::ToRgb8 => (Pixels::Rgb, Target::New),
            Self::ToGray8 => (Pixels::Gray, Target::New),
            Self::PixelRows => (Pixels::Rgba, Target::Rows),
            Self::RgbRows => (Pixels::Rgb, Target::Rows),
        }
    }
}

/// A JPEG file opened by [`read`], whose picture is not decoded yet. It can
/// be decoded more than once.
#[derive(Clone)]
pub struct Still<'a> {
    source: Source<'a>,
    metadata: Metadata<'a>,
    limits: DecodeLimits,
    mode: Mode,
}

impl<'a> Still<'a> {
    /// The most threads a decode may use. Decoding works on the thread it is
    /// called on and no other, so any number gives the same as one.
    #[must_use]
    pub fn with_threads(self, _threads: u16) -> Self {
        self
    }

    /// What to do when the file ends before the picture does. It is
    /// [`Truncated::Refuse`] unless set.
    #[must_use]
    pub fn with_truncated(mut self, truncated: Truncated) -> Self {
        self.mode.truncated = truncated;
        self
    }

    /// Whether a progressive picture may be decoded in bands when it is
    /// handed out in rows. It may unless this is set to false.
    ///
    /// The coefficients of a progressive picture are complete only after the
    /// last scan. In bands they are never held whole: the scans are gone over
    /// twice, first for a small map of them and then for a few rows at a
    /// time. That is slower, takes a fraction of the memory and gives the
    /// same pixels. It is done when the most it can take, worked out from the
    /// size and the number of scans, is less than the whole coefficients, and
    /// only under [`Truncated::Refuse`]. [`Self::memory_estimate`] is for the
    /// way that is taken.
    #[must_use]
    pub fn with_progressive_bands(mut self, bands: bool) -> Self {
        self.mode.bands = bands;
        self
    }

    /// The width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.source.frame.width
    }

    /// The height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.source.frame.height
    }

    /// The bytes of the picture as RGBA8: the width times the height times 4.
    #[must_use]
    pub fn rgba_len(&self) -> usize {
        self.len(Pixels::Rgba)
    }

    /// The bytes of the picture as RGB8: the width times the height times 3.
    #[must_use]
    pub fn rgb_len(&self) -> usize {
        self.len(Pixels::Rgb)
    }

    /// The bytes of the picture in grey: the width times the height.
    #[must_use]
    pub fn gray_len(&self) -> usize {
        self.len(Pixels::Gray)
    }

    /// The bits of a stored sample. It is 8 for every file that is read.
    #[must_use]
    pub fn bit_depth(&self) -> u8 {
        8
    }

    /// The colours the file stores.
    #[must_use]
    pub fn color(&self) -> Color {
        self.source.color
    }

    /// The sizes of the stored components beside each other.
    #[must_use]
    pub fn layout(&self) -> Layout {
        Layout::of(self.source.frame.factors())
    }

    /// Whether the file stores grey alone.
    #[must_use]
    pub fn is_monochrome(&self) -> bool {
        self.source.color == Color::Gray
    }

    /// Whether the file is progressive: coded in several scans that each add
    /// detail to the whole picture.
    #[must_use]
    pub fn is_progressive(&self) -> bool {
        self.source.frame.progressive
    }

    /// The ICC profile. A file may cut it into parts, which are put together
    /// here; `None` when there is none or a part is missing.
    #[must_use]
    pub fn icc_profile(&self) -> Option<&[u8]> {
        self.metadata.icc.as_ref().map(Cow::as_ref)
    }

    /// The Exif block, from its TIFF header on. The orientation it may give is
    /// not applied to the pixels.
    #[must_use]
    pub fn exif(&self) -> Option<&'a [u8]> {
        self.metadata.exif
    }

    /// The XMP packet, without the extended part that some files add.
    #[must_use]
    pub fn xmp(&self) -> Option<&'a [u8]> {
        self.metadata.xmp
    }

    /// The most bytes that a decode to `output` may have allocated at one
    /// time, worked out from the headers.
    ///
    /// It counts what this crate allocates, and with that the pixels that are
    /// returned. It leaves out the caller's own buffers, the bytes of the
    /// file, what this [`Still`] holds, and the stack. It is at most twice
    /// what the decode takes, and 1 MiB.
    ///
    /// # Errors
    ///
    /// None at present.
    pub fn memory_estimate(&self, output: DecodeOutput) -> Result<u64, DecodeError> {
        let (pixels, target) = output.parts();
        let (from, convert) = self.route(pixels);
        let by_rows = target == Target::Rows || convert.is_some();
        let decoder = decoder_bytes(&self.source, from, self.mode, by_rows);
        let own = match target {
            Target::Write => 0,
            Target::New => self.len(pixels),
            Target::Rows if convert.is_some() => self.row_len(pixels),
            Target::Rows => 0,
        };
        Ok(decoder.saturating_add(own as u64))
    }

    /// Decodes to RGBA8 in a new buffer. The alpha is 255.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when the picture data is damaged or cut short, or when
    /// the decode may take more memory than the limits allow.
    pub fn to_rgba8(&self) -> Result<Vec<u8>, DecodeError> {
        self.to_new(DecodeOutput::ToRgba8)
    }

    /// Decodes to RGB8 in a new buffer.
    ///
    /// # Errors
    ///
    /// As [`Self::to_rgba8`].
    pub fn to_rgb8(&self) -> Result<Vec<u8>, DecodeError> {
        self.to_new(DecodeOutput::ToRgb8)
    }

    /// Decodes to a byte of grey a pixel in a new buffer: the luma of the
    /// file where it has one, and otherwise the BT.601 luma of the colours.
    ///
    /// # Errors
    ///
    /// As [`Self::to_rgba8`].
    pub fn to_gray8(&self) -> Result<Vec<u8>, DecodeError> {
        self.to_new(DecodeOutput::ToGray8)
    }

    /// Decodes to RGBA8 in `out`, which has to have [`Self::rgba_len`] bytes.
    /// The alpha is 255. After an error the contents of `out` have no meaning.
    ///
    /// # Errors
    ///
    /// [`DecodeError::BufferLength`] when `out` has another size, and those of
    /// [`Self::to_rgba8`].
    pub fn write_rgba8(&self, out: &mut [u8]) -> Result<(), DecodeError> {
        self.write(DecodeOutput::WriteRgba8, out)
    }

    /// Decodes to RGB8 in `out`, which has to have [`Self::rgb_len`] bytes.
    /// After an error the contents of `out` have no meaning.
    ///
    /// # Errors
    ///
    /// As [`Self::write_rgba8`].
    pub fn write_rgb8(&self, out: &mut [u8]) -> Result<(), DecodeError> {
        self.write(DecodeOutput::WriteRgb8, out)
    }

    /// Decodes to grey as [`Self::to_gray8`] does, in `out`, which has to have
    /// [`Self::gray_len`] bytes. After an error the contents of `out` have no
    /// meaning.
    ///
    /// # Errors
    ///
    /// As [`Self::write_rgba8`].
    pub fn write_gray8(&self, out: &mut [u8]) -> Result<(), DecodeError> {
        self.write(DecodeOutput::WriteGray8, out)
    }

    /// Decodes to RGBA8 and hands the rows to `take` as they are decoded, so
    /// that the picture is never held whole. They come from the top down and
    /// each once, one or more at a time.
    ///
    /// An error from `take` stops the decode and is returned. When the
    /// picture data is damaged, the rows ahead of the damage may have been
    /// handed out before the error is returned.
    ///
    /// # Errors
    ///
    /// Those of `take` and of [`Self::to_rgba8`].
    ///
    /// ```no_run
    /// use jpeg_turbo::{DecodeError, DecodeLimits, read};
    ///
    /// # let file = Vec::new();
    /// let still = read(&file, DecodeLimits::default())?;
    /// still.decode_pixel_rows(|rows| {
    ///     for y in rows.rows() {
    ///         let _row: Option<&[u8]> = rows.row(y);
    ///     }
    ///     Ok::<(), DecodeError>(())
    /// })?;
    /// # Ok::<(), DecodeError>(())
    /// ```
    pub fn decode_pixel_rows<E: From<DecodeError>>(
        &self,
        take: impl FnMut(&PixelRows<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.hand_out(DecodeOutput::PixelRows, take)
    }

    /// [`Self::decode_pixel_rows`] in RGB8, for a caller that has no use for
    /// an alpha that is always 255.
    ///
    /// # Errors
    ///
    /// As [`Self::decode_pixel_rows`].
    pub fn decode_rgb_rows<E: From<DecodeError>>(
        &self,
        take: impl FnMut(&PixelRows<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.hand_out(DecodeOutput::RgbRows, take)
    }

    /// The bytes of a row. [`DecodeLimits::allow`] made sure that they, and
    /// those of the picture, fit.
    fn row_len(&self, pixels: Pixels) -> usize {
        self.width() as usize * pixels.channels()
    }

    fn len(&self, pixels: Pixels) -> usize {
        self.row_len(pixels) * self.height() as usize
    }

    /// The pixels to ask the decoder for, and how to go on from them to
    /// `pixels` where it does not convert to those.
    fn route(&self, pixels: Pixels) -> (Pixels, Option<Convert>) {
        match pixels {
            _ if self.source.converts_to(pixels) => (pixels, None),
            Pixels::Gray => (Pixels::Rgb, Some(rgb_to_gray)),
            Pixels::Rgb | Pixels::Rgba => (Pixels::Rgb, Some(rgb_to_rgba)),
        }
    }

    fn to_new(&self, output: DecodeOutput) -> Result<Vec<u8>, DecodeError> {
        self.check_memory(output)?;
        let (pixels, _) = output.parts();
        let len = self.len(pixels);
        let mut out = Vec::new();
        out.try_reserve_exact(len)
            .map_err(|_| DecodeError::OutOfMemory)?;
        out.resize(len, 0);
        self.fill(pixels, &mut out)?;
        Ok(out)
    }

    fn write(&self, output: DecodeOutput, out: &mut [u8]) -> Result<(), DecodeError> {
        let (pixels, _) = output.parts();
        let expected = self.len(pixels);
        if out.len() != expected {
            return Err(DecodeError::BufferLength {
                expected,
                actual: out.len(),
            });
        }
        self.check_memory(output)?;
        self.fill(pixels, out)
    }

    /// Decodes into `out`, which has the size for it.
    fn fill(&self, pixels: Pixels, out: &mut [u8]) -> Result<(), DecodeError> {
        let (from, convert) = self.route(pixels);
        let Some(convert) = convert else {
            return self.source.decode_into(from, self.mode, out);
        };
        let mut to = out.chunks_exact_mut(self.row_len(pixels));
        self.source.decode_rows(from, self.mode, |row| {
            if let Some(to) = to.next() {
                convert(row, to);
            }
            true
        })
    }

    fn hand_out<E: From<DecodeError>>(
        &self,
        output: DecodeOutput,
        mut take: impl FnMut(&PixelRows<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.check_memory(output)?;
        let (pixels, _) = output.parts();
        let (from, convert) = self.route(pixels);
        let mut converted = match convert {
            Some(_) => vec![0; self.row_len(pixels)],
            None => Vec::new(),
        };
        let mut y = 0;
        let mut reason = None;
        let result = self.source.decode_rows(from, self.mode, |row| {
            let row = match convert {
                Some(convert) => {
                    convert(row, &mut converted);
                    &converted
                }
                None => row,
            };
            let rows = PixelRows {
                width: self.width(),
                height: self.height(),
                channels: pixels.channels(),
                rows: y..y + 1,
                pixels: row,
            };
            y += 1;
            match take(&rows) {
                Ok(()) => true,
                Err(error) => {
                    reason = Some(error);
                    false
                }
            }
        });
        match reason {
            Some(error) => Err(error),
            None => Ok(result?),
        }
    }

    /// Refuses a decode to `output` that may take more than the limits allow.
    fn check_memory(&self, output: DecodeOutput) -> Result<(), DecodeError> {
        if self.limits.max_memory() == u64::MAX {
            return Ok(());
        }
        self.within_memory(self.memory_estimate(output)?)
    }

    /// Refuses a picture that no form of output is within the limits for.
    fn check_least_memory(&self) -> Result<(), DecodeError> {
        if self.limits.max_memory() == u64::MAX {
            return Ok(());
        }
        let mut least = u64::MAX;
        for truncated in [Truncated::Refuse, Truncated::Fill] {
            let still = self.clone().with_truncated(truncated);
            for output in DecodeOutput::ALL {
                least = least.min(still.memory_estimate(output)?);
            }
        }
        self.within_memory(least)
    }

    fn within_memory(&self, estimate: u64) -> Result<(), DecodeError> {
        if estimate > self.limits.max_memory() {
            return Err(DecodeError::TooMuchMemory {
                estimate,
                limits: self.limits,
            });
        }
        Ok(())
    }
}

impl fmt::Debug for Still<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Still")
            .field("width", &self.width())
            .field("height", &self.height())
            .field("color", &self.color())
            .field("layout", &self.layout())
            .field("is_progressive", &self.is_progressive())
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}
