//! An opened file, and the ways to decode it.

use std::{borrow::Cow, fmt, ops::ControlFlow};

use super::{
    Channel, CodedRows, Color, DecodeError, DecodeLimits, Layout, PixelRows, PlaneRows, Scale,
    adapter::{Form, Mode, Pixels, Source, decoder_bytes},
    coded::Waiting,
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
        source: Source::open(bytes, frame, &limits)?,
        metadata,
        limits,
        mode: Mode {
            truncated: Truncated::Refuse,
            bands: true,
            threads: 1,
            scale: Scale::Full,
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
    /// headers have to be there in full, and so has some of each component
    /// where the file stores one after the other: without them it is
    /// [`DecodeError::Truncated`] here too.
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
    /// [`Still::decode_coded_rows`].
    CodedRows,
}

impl DecodeOutput {
    const ALL: [Self; 9] = [
        Self::WriteRgba8,
        Self::WriteRgb8,
        Self::WriteGray8,
        Self::ToRgba8,
        Self::ToRgb8,
        Self::ToGray8,
        Self::PixelRows,
        Self::RgbRows,
        Self::CodedRows,
    ];

    /// What the decoder is asked for, and whether it goes to a new buffer.
    fn form(self) -> (Form, bool) {
        match self {
            Self::WriteRgba8 => (Form::Whole(Pixels::Rgba), false),
            Self::WriteRgb8 => (Form::Whole(Pixels::Rgb), false),
            Self::WriteGray8 => (Form::Whole(Pixels::Gray), false),
            Self::ToRgba8 => (Form::Whole(Pixels::Rgba), true),
            Self::ToRgb8 => (Form::Whole(Pixels::Rgb), true),
            Self::ToGray8 => (Form::Whole(Pixels::Gray), true),
            Self::PixelRows => (Form::Rows(Pixels::Rgba), false),
            Self::RgbRows => (Form::Rows(Pixels::Rgb), false),
            Self::CodedRows => (Form::Planes, false),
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
    /// The most threads a decode may use, the one it is called on included. It
    /// is 1 unless set, and 0 means 1. The threads end with the decode.
    ///
    /// The pixels and the errors are the same for any number, and closures
    /// are called on the caller's thread, in the same order. Decoding the
    /// entropy data stays on one thread: a baseline picture gains from up to
    /// three and takes 0.6 to 0.8 of the time, a progressive one gains little.
    ///
    /// A decode uses fewer than it may where more would not pay: one for a
    /// picture of fewer than 131,072 pixels, at a reduced
    /// [size](Self::with_scale), and for a baseline file that stores one
    /// component after the other. The threads hold a few rows of MCUs, which
    /// [`Self::memory_estimate`] counts; their stacks it does not.
    #[must_use]
    pub fn with_threads(mut self, threads: u16) -> Self {
        self.mode.threads = threads;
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

    /// The size to decode the picture at. It is [`Scale::Full`] unless set.
    ///
    /// A smaller one is not a resize of the pixels. Each block of 8 by 8
    /// samples is transformed to one of 4 by 4, 2 by 2 or 1, which leaves out
    /// the detail that does not fit. It holds for every form of output, and all
    /// sizes given for those are for the reduced picture. [`Self::width`] and
    /// [`Self::height`] stay those of the file.
    ///
    /// A picture that is handed out in rows is not held whole at a reduced
    /// size either, and [`Self::with_progressive_bands`] goes for all sizes.
    #[must_use]
    pub fn with_scale(mut self, scale: Scale) -> Self {
        self.mode.scale = scale;
        self
    }

    /// The smallest [`Scale`] at which the picture is still `keep_at_least`
    /// times as wide as `target_w` and as high as `target_h`, or
    /// [`Scale::Full`] when none is.
    ///
    /// It is for a picture that is resized to a smaller one. The resize can
    /// start from what [`Self::with_scale`] gives when that is not smaller
    /// than its target, so with a `keep_at_least` of 1. A larger one leaves
    /// more of the work to the filter of the resize: with 2 it gets at least
    /// twice the pixels it needs on each side, or the full size.
    ///
    /// ```no_run
    /// use jpeg_turbo::{DecodeLimits, read};
    ///
    /// # let file = Vec::new();
    /// let still = read(&file, DecodeLimits::default())?;
    /// let scale = still.scale_for(320, 200, 2.0);
    /// let still = still.with_scale(scale);
    /// let rgb = still.to_rgb8()?;
    /// let (width, height) = (still.scaled_width(), still.scaled_height());
    /// assert_eq!(rgb.len(), width as usize * height as usize * 3);
    /// # Ok::<(), jpeg_turbo::DecodeError>(())
    /// ```
    #[must_use]
    pub fn scale_for(&self, target_w: u32, target_h: u32, keep_at_least: f32) -> Scale {
        let is_enough = |scale: &Scale| {
            [(self.width(), target_w), (self.height(), target_h)]
                .into_iter()
                .all(|(side, target)| {
                    let needed = f64::from(target) * f64::from(keep_at_least);
                    f64::from(scale.of_side(side)) >= needed
                })
        };
        [Scale::Eighth, Scale::Quarter, Scale::Half]
            .into_iter()
            .find(is_enough)
            .unwrap_or(Scale::Full)
    }

    /// The width of the picture in the file, in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.source.frame.width
    }

    /// The height of the picture in the file, in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.source.frame.height
    }

    /// The width the picture is decoded at: [`Self::width`], or a part of it,
    /// rounded up, after [`Self::with_scale`].
    #[must_use]
    pub fn scaled_width(&self) -> u32 {
        self.mode.scale.of_side(self.width())
    }

    /// The height the picture is decoded at, as [`Self::scaled_width`].
    #[must_use]
    pub fn scaled_height(&self) -> u32 {
        self.mode.scale.of_side(self.height())
    }

    /// The sizes that [`Self::decode_coded_rows`] gives the planes beside each
    /// other: [`Self::layout`], or after [`Self::with_scale`] what
    /// [`CodedRows::layout`] has.
    #[must_use]
    pub fn scaled_layout(&self) -> Layout {
        self.source.mcu(self.mode.scale).1
    }

    /// The bytes of the picture as RGBA8: [`Self::scaled_width`] times
    /// [`Self::scaled_height`] times 4.
    #[must_use]
    pub fn rgba_len(&self) -> usize {
        self.len(Pixels::Rgba)
    }

    /// The bytes of the picture as RGB8: [`Self::scaled_width`] times
    /// [`Self::scaled_height`] times 3.
    #[must_use]
    pub fn rgb_len(&self) -> usize {
        self.len(Pixels::Rgb)
    }

    /// The bytes of the picture in grey: [`Self::scaled_width`] times
    /// [`Self::scaled_height`].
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

    /// The sizes of the stored components beside each other, at full size.
    #[must_use]
    pub fn layout(&self) -> Layout {
        self.source.mcu(Scale::Full).1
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
    /// time, worked out from the segments of the file.
    ///
    /// It counts what this crate allocates, and with that the pixels that are
    /// returned. It leaves out the caller's own buffers, the bytes of the
    /// file, what this [`Still`] holds, and the stack.
    ///
    /// A decode takes no more than that. For files with the usual tables and
    /// little metadata it takes at least two thirds of it, less about 160 KiB
    /// and, in bands, 16 KiB for each scan.
    ///
    /// # Errors
    ///
    /// None at present.
    pub fn memory_estimate(&self, output: DecodeOutput) -> Result<u64, DecodeError> {
        Ok(self.estimate(output))
    }

    fn estimate(&self, output: DecodeOutput) -> u64 {
        let (form, is_new) = output.form();
        let own = match form {
            Form::Whole(pixels) if is_new => self.len(pixels),
            _ => 0,
        };
        decoder_bytes(&self.source, form, self.mode).saturating_add(own as u64)
    }

    /// Decodes to RGBA8 in a new buffer. The alpha is 255.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when the picture data is damaged or cut short, or when
    /// the decode may take more memory than the limits allow.
    pub fn to_rgba8(&self) -> Result<Vec<u8>, DecodeError> {
        self.to_new(DecodeOutput::ToRgba8, Pixels::Rgba)
    }

    /// Decodes to RGB8 in a new buffer.
    ///
    /// # Errors
    ///
    /// As [`Self::to_rgba8`].
    pub fn to_rgb8(&self) -> Result<Vec<u8>, DecodeError> {
        self.to_new(DecodeOutput::ToRgb8, Pixels::Rgb)
    }

    /// Decodes to a byte of grey a pixel in a new buffer: the luma of the
    /// file where it has one, and otherwise the BT.601 luma of the colours.
    ///
    /// # Errors
    ///
    /// As [`Self::to_rgba8`].
    pub fn to_gray8(&self) -> Result<Vec<u8>, DecodeError> {
        self.to_new(DecodeOutput::ToGray8, Pixels::Gray)
    }

    /// Decodes to RGBA8 in `out`, which has to have [`Self::rgba_len`] bytes.
    /// The alpha is 255. After an error the contents of `out` have no meaning.
    ///
    /// # Errors
    ///
    /// [`DecodeError::BufferLength`] when `out` has another size, and those of
    /// [`Self::to_rgba8`].
    pub fn write_rgba8(&self, out: &mut [u8]) -> Result<(), DecodeError> {
        self.write(DecodeOutput::WriteRgba8, Pixels::Rgba, out)
    }

    /// Decodes to RGB8 in `out`, which has to have [`Self::rgb_len`] bytes.
    /// After an error the contents of `out` have no meaning.
    ///
    /// # Errors
    ///
    /// As [`Self::write_rgba8`].
    pub fn write_rgb8(&self, out: &mut [u8]) -> Result<(), DecodeError> {
        self.write(DecodeOutput::WriteRgb8, Pixels::Rgb, out)
    }

    /// Decodes to grey as [`Self::to_gray8`] does, in `out`, which has to have
    /// [`Self::gray_len`] bytes. After an error the contents of `out` have no
    /// meaning.
    ///
    /// # Errors
    ///
    /// As [`Self::write_rgba8`].
    pub fn write_gray8(&self, out: &mut [u8]) -> Result<(), DecodeError> {
        self.write(DecodeOutput::WriteGray8, Pixels::Gray, out)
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
        self.hand_out(DecodeOutput::PixelRows, Pixels::Rgba, take)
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
        self.hand_out(DecodeOutput::RgbRows, Pixels::Rgb, take)
    }

    /// Decodes the components as the file stores them, before the smaller ones
    /// are brought to the size of the picture and before colours are
    /// converted, and hands them to `take` as they are decoded. It is for a
    /// caller that works in YCbCr, such as a video encoder, or that resizes
    /// and converts itself.
    ///
    /// A call gives the same part of the picture in every component: 8 rows,
    /// or 16 or more where some have fewer rows than others. They come from
    /// the top down and each once.
    ///
    /// An error from `take` stops the decode and is returned.
    ///
    /// # Errors
    ///
    /// Those of `take` and of [`Self::to_rgba8`].
    ///
    /// ```no_run
    /// use jpeg_turbo::{Channel, DecodeError, DecodeLimits, read};
    ///
    /// # let file = Vec::new();
    /// let still = read(&file, DecodeLimits::default())?;
    /// let mut luma = Vec::new();
    /// still.decode_coded_rows(|coded| {
    ///     if let Some(plane) = coded.plane(Channel::Luma) {
    ///         for y in plane.rows() {
    ///             luma.extend_from_slice(plane.row(y).unwrap_or_default());
    ///         }
    ///     }
    ///     Ok::<(), DecodeError>(())
    /// })?;
    /// # Ok::<(), DecodeError>(())
    /// ```
    pub fn decode_coded_rows<E: From<DecodeError>>(
        &self,
        mut take: impl FnMut(&CodedRows<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.check_memory(DecodeOutput::CodedRows)?;
        let color = self.color();
        let channels = Channel::all(color);
        let last = channels.len() - 1;
        let (width, height) = (self.scaled_width(), self.scaled_height());
        let (mcu_rows, layout) = self.source.mcu(self.mode.scale);
        let mut waiting: [Waiting; 3] = Default::default();
        let mut y = 0;
        let mut reason = None;
        let result = self.source.decode_components(self.mode, |component| {
            if component.component < last {
                if waiting[component.component].keep(&component) {
                    return ControlFlow::Continue(());
                }
                reason = Some(DecodeError::OutOfMemory.into());
                return ControlFlow::Break(());
            }
            let planes: [_; 4] = std::array::from_fn(|i| match waiting.get(i) {
                Some(waiting) if i < last => waiting.plane(channels[i]),
                _ => PlaneRows::of_decoder(channels[last], &component),
            });
            let rows = y..height.min(y + mcu_rows);
            y = rows.end;
            let coded = CodedRows {
                width,
                height,
                rows,
                color,
                layout,
                planes: &planes[..=last],
            };
            match take(&coded) {
                Ok(()) => ControlFlow::Continue(()),
                Err(error) => {
                    reason = Some(error);
                    ControlFlow::Break(())
                }
            }
        });
        match reason {
            Some(error) => Err(error),
            None => Ok(result?),
        }
    }

    /// The bytes of a row. [`DecodeLimits::allow`] made sure that they, and
    /// those of the picture, fit.
    fn row_len(&self, pixels: Pixels) -> usize {
        self.scaled_width() as usize * pixels.channels()
    }

    fn len(&self, pixels: Pixels) -> usize {
        self.row_len(pixels) * self.scaled_height() as usize
    }

    fn to_new(&self, output: DecodeOutput, pixels: Pixels) -> Result<Vec<u8>, DecodeError> {
        self.check_memory(output)?;
        let len = self.len(pixels);
        let mut out = Vec::new();
        out.try_reserve_exact(len)
            .map_err(|_| DecodeError::OutOfMemory)?;
        out.resize(len, 0);
        self.source.decode_into(pixels, self.mode, &mut out)?;
        Ok(out)
    }

    fn write(
        &self,
        output: DecodeOutput,
        pixels: Pixels,
        out: &mut [u8],
    ) -> Result<(), DecodeError> {
        let expected = self.len(pixels);
        if out.len() != expected {
            return Err(DecodeError::BufferLength {
                expected,
                actual: out.len(),
            });
        }
        self.check_memory(output)?;
        self.source.decode_into(pixels, self.mode, out)
    }

    fn hand_out<E: From<DecodeError>>(
        &self,
        output: DecodeOutput,
        pixels: Pixels,
        mut take: impl FnMut(&PixelRows<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.check_memory(output)?;
        let mut y = 0;
        let mut reason = None;
        let result = self.source.decode_rows(pixels, self.mode, |row| {
            let rows = PixelRows {
                width: self.scaled_width(),
                height: self.scaled_height(),
                channels: pixels.channels(),
                rows: y..y + 1,
                pixels: row,
            };
            y += 1;
            match take(&rows) {
                Ok(()) => ControlFlow::Continue(()),
                Err(error) => {
                    reason = Some(error);
                    ControlFlow::Break(())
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
        self.limits.check_memory(self.estimate(output))
    }

    /// Refuses a picture that no form of output is within the limits for, at
    /// any size.
    fn check_least_memory(&self) -> Result<(), DecodeError> {
        if self.limits.max_memory() == u64::MAX {
            return Ok(());
        }
        let mut least = u64::MAX;
        for scale in [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth] {
            for truncated in [Truncated::Refuse, Truncated::Fill] {
                let still = Self {
                    mode: Mode {
                        truncated,
                        scale,
                        ..self.mode
                    },
                    ..self.clone()
                };
                for output in DecodeOutput::ALL {
                    least = least.min(still.estimate(output));
                }
            }
        }
        self.limits.check_memory(least)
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
