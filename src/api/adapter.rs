//! The one place where the API meets the decoder: every call into
//! [`JpegDecoder`], and everything the API knows about how it works.

mod memory;

use std::cell::Cell;

pub(super) use memory::{decoder_bytes, header_bytes};

use super::{Color, DecodeError, Malformed, Truncated, Unsupported, walk::Frame};
use crate::{
    bytestream::{ZByteIoError, ZByteReaderTrait, ZCursor, ZSeekFrom},
    colorspace::ColorSpace,
    decoder::JpegDecoder,
    errors::{DecodeErrors, UnsupportedSchemes},
    options::DecoderOptions,
};

/// The pixels that come out of the decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pixels {
    Gray,
    Rgb,
    Rgba,
}

impl Pixels {
    /// The bytes of a pixel.
    pub(super) fn channels(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }
}

/// How a decode goes about its work.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mode {
    pub(super) truncated: Truncated,
    /// Whether a progressive picture may be decoded in bands.
    pub(super) bands: bool,
}

/// A file that has been walked.
#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub(super) file: &'a [u8],
    pub(super) frame: Frame,
    pub(super) color: Color,
}

pub(super) fn uses_kernels() -> bool {
    let options = DecoderOptions::default();
    options.use_sse2() || options.use_sse41() || options.use_avx2() || options.use_neon()
}

impl<'a> Source<'a> {
    /// Has the decoder read the headers of `file`, and refuses a frame that
    /// it would not decode to the right pixels.
    ///
    /// The limits were held against what the walk saw. So the decoder gets no
    /// more of the file than that, and has to find the same frame and the
    /// same start of the first scan.
    pub(super) fn open(file: &'a [u8], frame: Frame) -> Result<Self, DecodeError> {
        check_sampling(&frame)?;
        let file = &file[..frame.end];
        let go_on = Cell::new(true);
        let mut decoder = JpegDecoder::new_with_options(
            Input::new(file, &go_on),
            options(&frame, ColorSpace::RGB),
        );
        decoder.set_refuse_truncated(true);
        decoder.decode_headers().map_err(error)?;
        let found = (
            u32::from(decoder.info.width),
            u32::from(decoder.info.height),
            usize::from(decoder.info.components),
            decoder.is_progressive,
            decoder.stream.position().ok(),
        );
        let walked = (
            frame.width,
            frame.height,
            frame.factors().len(),
            frame.progressive,
            Some(frame.data as u64),
        );
        if found != walked {
            return Err(Malformed::Segment.into());
        }
        let stored = decoder
            .input_colorspace()
            .ok_or(DecodeError::Malformed(Malformed::Frame))?;
        let color = match (frame.factors().len(), stored) {
            (1, ColorSpace::Luma) => Color::Gray,
            // The Adobe segment has one value for RGB and CMYK, and the
            // decoder names it CMYK until it sets up the components.
            (3, ColorSpace::RGB | ColorSpace::CMYK) => Color::Rgb,
            (3, ColorSpace::YCbCr | ColorSpace::YCCK) => Color::YCbCr,
            (4, ColorSpace::CMYK) => Color::Cmyk,
            (4, ColorSpace::YCCK) => Color::Ycck,
            _ => return Err(Unsupported::Color.into()),
        };
        Ok(Self { file, frame, color })
    }

    /// Whether the decoder converts to these pixels itself.
    pub(super) fn converts_to(&self, pixels: Pixels) -> bool {
        match pixels {
            Pixels::Rgb => true,
            Pixels::Rgba => self.color != Color::Rgb,
            Pixels::Gray => matches!(self.color, Color::Gray | Color::YCbCr),
        }
    }

    /// Decodes the whole picture into `out`, which has the size for it.
    pub(super) fn decode_into(
        &self,
        pixels: Pixels,
        mode: Mode,
        out: &mut [u8],
    ) -> Result<(), DecodeError> {
        let go_on = Cell::new(true);
        self.decoder(pixels, mode, &go_on)
            .decode_into(out)
            .map_err(|reason| self.error(reason))
    }

    /// Decodes the picture row by row, from the top down, until `take`
    /// answers false. What is returned then has no meaning.
    pub(super) fn decode_rows(
        &self,
        pixels: Pixels,
        mode: Mode,
        mut take: impl FnMut(&[u8]) -> bool,
    ) -> Result<(), DecodeError> {
        let go_on = Cell::new(true);
        self.decoder(pixels, mode, &go_on)
            .decode_rows(&mut |row| {
                if go_on.get() {
                    go_on.set(take(row));
                }
            })
            .map_err(|reason| self.error(reason))
    }

    /// Where the file ends for the decoder, it says that data or a marker is
    /// missing. The walk knows why it ends there.
    fn error(&self, reason: DecodeErrors) -> DecodeError {
        match error(reason) {
            missing @ (DecodeError::Truncated | DecodeError::Malformed(Malformed::Data)) => {
                self.frame.stop.unwrap_or(missing)
            }
            other => other,
        }
    }

    fn decoder<'s>(
        &self,
        pixels: Pixels,
        mode: Mode,
        go_on: &'s Cell<bool>,
    ) -> JpegDecoder<Input<'s>>
    where
        'a: 's,
    {
        let colorspace = match pixels {
            Pixels::Gray => ColorSpace::Luma,
            Pixels::Rgb => ColorSpace::RGB,
            Pixels::Rgba => ColorSpace::RGBA,
        };
        let mut decoder = JpegDecoder::new_with_options(
            Input::new(self.file, go_on),
            options(&self.frame, colorspace),
        );
        decoder.set_refuse_truncated(mode.truncated == Truncated::Refuse);
        decoder.set_progressive_bands(mode.bands);
        decoder
    }
}

/// The size was held to the caller's limits when the file was walked. The
/// scans the walk counted are all the decoder is to find, and it weighs
/// decoding in bands by their number.
fn options(frame: &Frame, colorspace: ColorSpace) -> DecoderOptions {
    DecoderOptions::default()
        .jpeg_set_out_colorspace(colorspace)
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        .jpeg_set_max_scans(frame.scans as usize)
}

/// Refuses the sampling factors that the decoder refuses or cannot bring to
/// one size: a horizontal factor of 3, a height that is not a whole multiple
/// of each component's, and repeated rows beside interpolated ones.
fn check_sampling(frame: &Frame) -> Result<(), DecodeError> {
    let factors = frame.factors();
    let single = factors.len() == 1;
    let across = factors.iter().map(|factor| factor.0).max().unwrap_or(1);
    let down = factors.iter().map(|factor| factor.1).max().unwrap_or(1);
    let mut interpolated = false;
    let mut repeated = false;
    for &(h, v) in factors {
        if h == 3 || down % v != 0 {
            return Err(Unsupported::Sampling.into());
        }
        match (across / h, down / v) {
            (1 | 2, 2) => interpolated = true,
            (1, 1) | (2, 1) => {}
            _ => repeated = true,
        }
    }
    if !single && interpolated && repeated {
        return Err(Unsupported::Sampling.into());
    }
    Ok(())
}

fn error(error: DecodeErrors) -> DecodeError {
    match error {
        DecodeErrors::Truncated
        | DecodeErrors::ExhaustedData
        | DecodeErrors::IoErrors(ZByteIoError::NotEnoughBytes(..)) => DecodeError::Truncated,
        DecodeErrors::IllegalMagicBytes(_) => DecodeError::NotJpeg,
        DecodeErrors::HuffmanDecode(_) => Malformed::Huffman.into(),
        DecodeErrors::DqtError(_) => Malformed::QuantizationTable.into(),
        DecodeErrors::SosError(_) => Malformed::Scan.into(),
        DecodeErrors::SofError(_) | DecodeErrors::ZeroError | DecodeErrors::LargeDimensions(_) => {
            Malformed::Frame.into()
        }
        DecodeErrors::Unsupported(scheme) => match scheme {
            UnsupportedSchemes::LosslessHuffman => Unsupported::Lossless.into(),
            UnsupportedSchemes::ExtendedSequentialDctArithmetic
            | UnsupportedSchemes::ProgressiveDctArithmetic
            | UnsupportedSchemes::LosslessArithmetic => Unsupported::Arithmetic.into(),
            // The decoder reads this process, so a second frame is meant.
            UnsupportedSchemes::ExtendedSequentialHuffman => Malformed::Frame.into(),
        },
        DecodeErrors::TooSmallOutput(expected, actual) => {
            DecodeError::BufferLength { expected, actual }
        }
        DecodeErrors::Format(_)
        | DecodeErrors::FormatStatic(_)
        | DecodeErrors::MCUError(_)
        | DecodeErrors::IoErrors(_) => Malformed::Data.into(),
    }
}

/// The file as the decoder reads it. It ends early once the caller wants no
/// more rows, which is what makes the decoder stop.
struct Input<'s> {
    file: ZCursor<&'s [u8]>,
    go_on: &'s Cell<bool>,
}

impl<'s> Input<'s> {
    fn new(file: &'s [u8], go_on: &'s Cell<bool>) -> Self {
        Self {
            file: ZCursor::new(file),
            go_on,
        }
    }

    #[inline(always)]
    fn check(&self, len: usize) -> Result<(), ZByteIoError> {
        if self.go_on.get() {
            Ok(())
        } else {
            Err(ZByteIoError::NotEnoughBytes(0, len))
        }
    }
}

impl ZByteReaderTrait for Input<'_> {
    #[inline(always)]
    fn read_byte_no_error(&mut self) -> u8 {
        if self.go_on.get() {
            self.file.read_byte_no_error()
        } else {
            0
        }
    }

    #[inline(always)]
    fn read_exact_bytes(&mut self, buf: &mut [u8]) -> Result<(), ZByteIoError> {
        self.check(buf.len())?;
        self.file.read_exact_bytes(buf)
    }

    #[inline(always)]
    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<usize, ZByteIoError> {
        if self.go_on.get() {
            self.file.read_bytes(buf)
        } else {
            Ok(0)
        }
    }

    #[inline(always)]
    fn peek_exact_bytes(&mut self, buf: &mut [u8]) -> Result<(), ZByteIoError> {
        self.check(buf.len())?;
        self.file.peek_exact_bytes(buf)
    }

    #[inline(always)]
    fn z_seek(&mut self, from: ZSeekFrom) -> Result<u64, ZByteIoError> {
        self.file.z_seek(from)
    }

    #[inline(always)]
    fn is_eof(&mut self) -> Result<bool, ZByteIoError> {
        if self.go_on.get() {
            self.file.is_eof()
        } else {
            Ok(true)
        }
    }

    #[inline(always)]
    fn z_position(&mut self) -> Result<u64, ZByteIoError> {
        self.file.z_position()
    }

    #[inline(always)]
    fn peek_window(&mut self) -> &[u8] {
        if self.go_on.get() {
            self.file.peek_window()
        } else {
            &[]
        }
    }
}
