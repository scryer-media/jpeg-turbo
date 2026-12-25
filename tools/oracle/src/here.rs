//! This crate's decoder. Everything the tools use of its public API is in this
//! file.

use std::panic::{AssertUnwindSafe, catch_unwind};

use jpeg_turbo::{ColorSpace, DecodeErrors, DecoderOptions, JpegDecoder, ZCursor};

use crate::{Color, Picture};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Into one buffer.
    Whole,
    /// Row by row; a progressive file is held as coefficients first.
    Rows,
    /// Row by row, a progressive file in bands. The decoder does that only
    /// when it refuses files that end early.
    Banded,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Whole, Self::Rows, Self::Banded];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Whole => "whole",
            Self::Rows => "rows",
            Self::Banded => "banded",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }
}

fn decoder(file: &[u8], color: Color, banded: bool) -> JpegDecoder<ZCursor<&[u8]>> {
    let color = match color {
        Color::Rgb => ColorSpace::RGB,
        Color::Grey => ColorSpace::Luma,
        Color::Cmyk => ColorSpace::CMYK,
    };
    // The largest size the format has.
    let options = DecoderOptions::default()
        .set_max_width(65535)
        .set_max_height(65535)
        .jpeg_set_out_colorspace(color);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.set_refuse_truncated(banded);
    decoder.set_progressive_bands(banded);
    decoder
}

/// The error with its message, or that the decoder panicked.
fn guard<T>(decode: impl FnOnce() -> Result<T, DecodeErrors>) -> Result<T, String> {
    match catch_unwind(AssertUnwindSafe(decode)) {
        Ok(result) => result.map_err(|error| format!("{error:?}")),
        Err(_) => Err("panicked".into()),
    }
}

/// Decodes into a buffer that is there already, whose size has to fit.
pub fn decode_into(file: &[u8], color: Color, samples: &mut [u8]) -> Result<(), String> {
    guard(|| decoder(file, color, false).decode_into(samples))
}

/// Decodes and hands out each row.
pub fn decode_rows(
    file: &[u8],
    color: Color,
    banded: bool,
    each_row: &mut dyn FnMut(&[u8]),
) -> Result<(), String> {
    guard(|| decoder(file, color, banded).decode_rows(each_row))
}

pub fn decode(file: &[u8], color: Color, mode: Mode) -> Result<Picture, String> {
    let (width, height) = guard(|| {
        let mut decoder = decoder(file, color, mode == Mode::Banded);
        decoder.decode_headers()?;
        let info = decoder.info().expect("the headers are read");
        Ok((usize::from(info.width), usize::from(info.height)))
    })?;
    let size = width * height * color.channels();
    let samples = if mode == Mode::Whole {
        let mut samples = vec![0; size];
        decode_into(file, color, &mut samples)?;
        samples
    } else {
        let mut samples = Vec::with_capacity(size);
        decode_rows(file, color, mode == Mode::Banded, &mut |row| {
            samples.extend_from_slice(row);
        })?;
        samples
    };
    Ok(Picture {
        width,
        height,
        color,
        samples,
    })
}
