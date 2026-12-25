//! The one place where the API meets the decoder: every call into
//! [`JpegDecoder`], and everything the API knows about how it works.

mod memory;

use std::ops::ControlFlow;

pub(super) use memory::{Form, decoder_bytes, header_bytes};

use super::{Color, DecodeError, Layout, Malformed, Scale, Truncated, Unsupported, walk::Frame};
use crate::{
    bytestream::{ZByteIoError, ZCursor},
    colorspace::ColorSpace,
    decoder::JpegDecoder,
    errors::{DecodeErrors, UnsupportedSchemes},
    options::{DecoderOptions, JpegScale},
    plan::PlanFrame,
    sink::PlaneRows as ComponentRows,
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

    fn colorspace(self) -> ColorSpace {
        match self {
            Self::Gray => ColorSpace::Luma,
            Self::Rgb => ColorSpace::RGB,
            Self::Rgba => ColorSpace::RGBA,
        }
    }
}

impl Color {
    fn colorspace(self) -> ColorSpace {
        match self {
            Self::Gray => ColorSpace::Luma,
            Self::YCbCr => ColorSpace::YCbCr,
            Self::Rgb => ColorSpace::RGB,
            Self::Cmyk => ColorSpace::CMYK,
            Self::Ycck => ColorSpace::YCCK,
        }
    }
}

impl Scale {
    fn of_decoder(self) -> Option<JpegScale> {
        match self {
            Self::Full => None,
            Self::Half => Some(JpegScale::Half),
            Self::Quarter => Some(JpegScale::Quarter),
            Self::Eighth => Some(JpegScale::Eighth),
        }
    }
}

/// How a decode goes about its work.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mode {
    pub(super) truncated: Truncated,
    /// Whether a progressive picture may be decoded in bands.
    pub(super) bands: bool,
    pub(super) scale: Scale,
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
    options.use_avx2() || options.use_neon()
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
        let mut decoder =
            JpegDecoder::new_with_options(ZCursor::new(file), options(&frame, ColorSpace::RGB));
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
            (3, ColorSpace::RGB) => Color::Rgb,
            (3, ColorSpace::YCbCr) => Color::YCbCr,
            (4, ColorSpace::CMYK) => Color::Cmyk,
            (4, ColorSpace::YCCK) => Color::Ycck,
            _ => return Err(Unsupported::Color.into()),
        };
        Ok(Self { file, frame, color })
    }

    /// Decodes the whole picture into `out`, which has the size for it.
    pub(super) fn decode_into(
        &self,
        pixels: Pixels,
        mode: Mode,
        out: &mut [u8],
    ) -> Result<(), DecodeError> {
        self.decoder(pixels, mode)
            .decode_into(out)
            .map_err(|reason| self.error(reason))
    }

    /// Decodes the picture row by row, from the top down. What is returned
    /// after `take` stops it has no meaning.
    pub(super) fn decode_rows(
        &self,
        pixels: Pixels,
        mode: Mode,
        mut take: impl FnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<(), DecodeError> {
        self.decoder(pixels, mode)
            .try_decode_rows(&mut take)
            .map_err(|reason| self.error(reason))
    }

    /// Decodes the components, a row of MCUs of each in turn, from the top
    /// down. What is returned after `take` stops it has no meaning.
    pub(super) fn decode_components(
        &self,
        mode: Mode,
        mut take: impl FnMut(ComponentRows<'_>) -> ControlFlow<()>,
    ) -> Result<(), DecodeError> {
        let mut decoder = self.decoder(Pixels::Rgb, mode);
        match mode.scale.of_decoder() {
            Some(scale) => decoder.decode_scaled_planes(scale, &mut take),
            None => decoder.decode_planes(&mut take),
        }
        .map_err(|reason| self.error(reason))
    }

    /// The rows of the picture in a row of MCUs at this size, and the layout
    /// of the components.
    pub(super) fn mcu(&self, scale: Scale) -> (u32, Layout) {
        let Some(frame) = self.plan() else {
            return (0, Layout::Other);
        };
        let mut samples = [(0, 0); 4];
        let sizes = frame.block_sizes(scale.of_decoder());
        for ((to, &(h, v)), size) in samples.iter_mut().zip(frame.factors()).zip(sizes) {
            // Four times eight at the most.
            *to = ((h * size) as u8, (v * size) as u8);
        }
        let rows = 8 * frame.largest().1 as u32 / scale.divisor();
        (rows, Layout::of(&samples[..frame.factors().len()]))
    }

    fn plan(&self) -> Option<PlanFrame> {
        let frame = &self.frame;
        let factors = frame.factors();
        PlanFrame::new(
            (frame.width as usize, frame.height as usize),
            factors
                .iter()
                .map(|&(h, v)| (usize::from(h), usize::from(v))),
            (frame.progressive, frame.first_scan == factors.len()),
            self.color.colorspace(),
        )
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

    fn decoder(&self, pixels: Pixels, mode: Mode) -> JpegDecoder<ZCursor<&'a [u8]>> {
        let options =
            options(&self.frame, pixels.colorspace()).jpeg_set_scale(mode.scale.of_decoder());
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(self.file), options);
        decoder.set_refuse_truncated(mode.truncated == Truncated::Refuse);
        decoder.set_progressive_bands(mode.bands);
        decoder
    }
}

/// The size was held to the caller's limits when the file was walked. The
/// scans and the metadata the walk counted are all the decoder is to find,
/// and it weighs decoding in bands by the number of scans.
fn options(frame: &Frame, colorspace: ColorSpace) -> DecoderOptions {
    DecoderOptions::default()
        .jpeg_set_out_colorspace(colorspace)
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        .jpeg_set_max_scans(frame.scans as usize)
        .jpeg_set_max_metadata_size(usize::try_from(frame.metadata_bytes).unwrap_or(usize::MAX))
}

/// Refuses sampling factors that do not divide the largest ones, which the
/// decoder refuses too, but only once it gets to the data.
///
/// The other factors refused here are ones for which the decoder does not
/// bring all components to the same number of rows, and gives an error as if
/// the data were damaged. They have two rows of blocks beside four, or a
/// component of all rows that is repeated across, except where every one has
/// two rows of blocks and the first is not among the repeated ones.
fn check_sampling(frame: &Frame) -> Result<(), DecodeError> {
    let factors = frame.factors();
    let across = factors.iter().map(|factor| factor.0).max().unwrap_or(1);
    let down = factors.iter().map(|factor| factor.1).max().unwrap_or(1);
    let all_rows = factors.iter().all(|factor| factor.1 == down);
    for (i, &(h, v)) in factors.iter().enumerate() {
        if !across.is_multiple_of(h) || !down.is_multiple_of(v) {
            return Err(Unsupported::Sampling.into());
        }
        // Two samples for each one are interpolated, where there are more
        // than two in a row, and all else is repeated.
        let samples = (frame.width * u32::from(h)).div_ceil(u32::from(across));
        let repeated = across / h > 2 || (across / h == 2 && samples <= 2);
        let uneven = down > 1 && v == down && (down > 2 || !all_rows || i == 0);
        if (down == 4 && v == 2) || (repeated && uneven) {
            return Err(Unsupported::Sampling.into());
        }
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
            UnsupportedSchemes::FractionalSampling => Unsupported::Sampling.into(),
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
        DecodeErrors::FormatStatic(what) if what.starts_with("Could not allocate") => {
            DecodeError::OutOfMemory
        }
        DecodeErrors::Cancelled
        | DecodeErrors::Format(_)
        | DecodeErrors::FormatStatic(_)
        | DecodeErrors::MCUError(_)
        | DecodeErrors::IoErrors(_) => Malformed::Data.into(),
    }
}
