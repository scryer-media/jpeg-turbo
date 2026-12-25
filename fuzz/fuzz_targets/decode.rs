#![no_main]

//! Decodes any bytes to every colour space the crate can hand out, with
//! progressive images in bands and as whole planes. Nothing may panic, hang or
//! read out of bounds, and the rows of `decode_rows` have to be the bytes
//! `decode_into` writes.

use jpeg_turbo::{ColorSpace, DecodeErrors, DecoderOptions, JpegDecoder, ZCursor};
use libfuzzer_sys::fuzz_target;

const COLORS: [ColorSpace; 8] = [
    ColorSpace::RGB,
    ColorSpace::RGBA,
    ColorSpace::BGR,
    ColorSpace::BGRA,
    ColorSpace::Luma,
    ColorSpace::YCbCr,
    ColorSpace::CMYK,
    ColorSpace::YCCK,
];

/// Pictures larger than this either way are refused, so that a few bytes of
/// input do not cost seconds of decoding.
const LARGEST: usize = 512;

/// More scans are refused. An image goes in bands if that takes less memory,
/// which depends on this number: with the default one, none of the sizes above
/// would.
const MOST_SCANS: usize = 12;

#[derive(Clone, Copy, Debug)]
struct Mode {
    color: ColorSpace,
    /// Progressive images are only decoded in bands with this on.
    refuse_truncated: bool,
    in_bands: bool,
}

fn decoder(file: &[u8], mode: Mode) -> JpegDecoder<ZCursor<&[u8]>> {
    let options = DecoderOptions::default()
        .set_max_width(LARGEST)
        .set_max_height(LARGEST)
        .jpeg_set_max_scans(MOST_SCANS)
        .jpeg_set_out_colorspace(mode.color);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.set_refuse_truncated(mode.refuse_truncated);
    decoder.set_progressive_bands(mode.in_bands);
    decoder
}

fn whole(file: &[u8], mode: Mode) -> Result<Vec<u8>, DecodeErrors> {
    let mut decoder = decoder(file, mode);
    decoder.decode_headers()?;
    let size = decoder.output_buffer_size().expect("the headers are read");
    let mut pixels = vec![0; size];
    decoder.decode_into(&mut pixels)?;
    Ok(pixels)
}

fn by_rows(file: &[u8], mode: Mode) -> Result<Vec<u8>, DecodeErrors> {
    let mut pixels = Vec::new();
    decoder(file, mode).decode_rows(&mut |row| pixels.extend_from_slice(row))?;
    Ok(pixels)
}

fuzz_target!(|file: &[u8]| {
    for color in COLORS {
        for refuse_truncated in [false, true] {
            let mode = |in_bands| Mode {
                color,
                refuse_truncated,
                in_bands,
            };
            let pixels = whole(file, mode(false)).ok();
            for mode in [mode(false), mode(true)] {
                assert!(by_rows(file, mode).ok() == pixels, "{mode:?}");
            }
        }
    }
});
