/*
 * Copyright (c) 2023.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! A JPEG decoder and encoder with no dependencies and no C in the build.
//!
//! The decoder reads baseline and progressive Huffman-coded JPEG files with 8 bits
//! per sample. [`read`] opens one:
//!
//! ```no_run
//! use jpeg_turbo::{DecodeLimits, read};
//!
//! let file = std::fs::read("image.jpg")?;
//! let still = read(&file, DecodeLimits::default())?;
//! println!("{}x{}", still.width(), still.height());
//! let rgba = still.to_rgba8()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Decoding
//!
//! [`read`] goes over the segments of the file and decodes nothing. The
//! [`Still`] it returns has the size, the [`Color`] and [`Layout`] the picture
//! is stored in, the ICC profile, Exif and XMP. Its methods then decode:
//!
//! - [`Still::to_rgba8`], [`Still::to_rgb8`] and [`Still::to_gray8`] into a new
//!   buffer, and [`Still::write_rgba8`], [`Still::write_rgb8`] and
//!   [`Still::write_gray8`] into the caller's.
//! - [`Still::decode_pixel_rows`] and [`Still::decode_rgb_rows`] hand out the
//!   same pixels as RGBA8 and RGB8 a few rows at a time. The picture is not
//!   held whole, and neither are the coefficients of a large progressive one.
//! - [`Still::decode_coded_rows`] hands out the components as they are stored,
//!   before they are brought to one size and converted.
//! - [`decode`] is [`read`] and [`Still::to_rgba8`] in one.
//!
//! [`Still::with_scale`] has all of them give the picture at a half, a quarter
//! or an eighth of its size, without decoding it in full. [`Still::scale_for`]
//! picks one for a size the picture is resized to.
//!
//! Every form of output is there for every file that is read. JPEG has no
//! alpha, so it is always 255.
//!
//! # Encoding
//!
//! ```no_run
//! use jpeg_turbo::{EncodeOptions, encode_rgb8};
//!
//! let pixels = vec![128; 640 * 480 * 3];
//! let file = encode_rgb8(&pixels, 640, 480, &EncodeOptions::new(80))?;
//! std::fs::write("image.jpg", file)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`encode_rgba8`], [`encode_gray8`] and [`encode_planes`] take other
//! input, and [`RowEncoder`] takes the rows as they come, those of
//! [`Still::decode_coded_rows`] among them. [`EncodeOptions`] sets
//! the quality, how much work goes into a small file ([`Effort`]), the
//! chroma subsampling and the metadata. [`EncodeOptions::memory_estimate`] gives
//! the most memory an encode may take, and [`EncodeOptions::with_max_memory`]
//! refuses one that may take more.
//!
//! [`encode_rgb8_into`] and the functions like it, and [`RowWriter`], write the
//! file to an [`std::io::Write`] as it is made instead of holding it. With
//! [`Effort::Fastest`] the memory then depends on the width alone.
//!
//! # Untrusted files
//!
//! [`DecodeLimits`] bound the pixels, the width, the height, the scans and the
//! metadata of a file, and [`read`] refuses one that is over them before
//! memory is taken for it. [`DecodeLimits::with_max_memory`] bounds the memory
//! of a decode, by the estimate that [`Still::memory_estimate`] gives.
//!
//! A file that ends before its picture does is refused, unless
//! [`Still::with_truncated`] asks for what is there.
//!
//! # Vector code
//!
//! It is picked when the program runs, for the CPU it runs on: AVX2, SSE4.1 or
//! SSE2 on x86, NEON on AArch64, and in the encoder AVX-512 on CPUs from Ice Lake
//! and Zen 4 on. The pixels and the files are the same with each.
//! [`uses_assembly`] tells whether both sides have some, and
//! [`DecoderOptions::set_use_unsafe`] turns it off for a [`JpegDecoder`].
//!
//! # The types of zune-jpeg
//!
//! The crate is a fork of `zune-jpeg`. A program that used that crate finds
//! the types it knows, those of `zune-core` included, at the root of this one:
//! [`JpegDecoder`], [`DecoderOptions`], [`DecodeErrors`] and what goes with
//! them.
//!
//! ```no_run
//! use jpeg_turbo::{ColorSpace, DecoderOptions, JpegDecoder, ZCursor};
//!
//! let file = std::fs::read("image.jpg").unwrap();
//! let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
//! let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
//! let pixels = decoder.decode().unwrap();
//! ```
//!
//! By default this decoder makes the best of a file that breaks the standard,
//! and a picture whose data ends early has its missing part filled.
//! [`DecoderOptions::set_strict_mode`] refuses the first kind and
//! [`JpegDecoder::set_refuse_truncated`] the second.

pub use api::{
    Channel, CodedRows, Color, DecodeError, DecodeLimits, DecodeOutput, DecodedPixels, Layout,
    Limit, MAX_DIMENSION, MAX_PIXELS, Malformed, PixelRows, PlaneRows, Scale, Still, Truncated,
    Unsupported, decode, read, uses_assembly,
};
pub use bytestream::{ZByteIoError, ZByteReaderTrait, ZCursor, ZSeekFrom};
pub use cancel::{CancelCheck, NeverCancel};
pub use colorspace::ColorSpace;
pub use components::{ComponentID, SampleRatios};
pub use decoder::{
    GainMapInfo, ImageInfo, JpegDecoder, PlaneInfo, QuantizationTable, RawDecodeSession,
    RawImcuRowStatus, ScanlineDecodeSession, ScanlineReadStatus, ScanlineStatus,
};
pub use encode::{
    Effort, EncodeError, EncodeInput, EncodeOptions, InputPlane, MetadataKind, PlanarFormat,
    PlanarImage, QuantTables, RowEncoder, RowWriter, Scans, encode_gray8, encode_gray8_into,
    encode_planes, encode_planes_into, encode_rgb8, encode_rgb8_into, encode_rgba8,
    encode_rgba8_into,
};
pub use errors::{DecodeErrors, UnsupportedSchemes};
pub use marker::Marker;
pub use options::{DecoderOptions, JpegScale};
pub use plan::RowsPlan;
pub use sink::PlaneRows as ComponentRows;

mod alloc_util;
mod api;
mod bit_window;
mod bitstream;
mod bytestream;
mod cancel;
mod color_convert;
mod colorspace;
mod components;
mod cpu;
mod decoder;
mod encode;
pub mod errors;
mod headers;
mod huffman;
#[cfg(test)]
mod huffman_recovery_tests;
mod idct;
mod log;
mod marker;
mod mcu;
mod mcu_prog;
mod mcu_prog_band;
mod misc;
mod nonzero;
mod options;
mod plan;
#[cfg(test)]
mod recovery_tests;
mod rows;
#[cfg(test)]
mod rows_tests;
mod scaled;
mod sink;
mod smoothing;
mod threads;
#[cfg(test)]
mod threads_tests;
mod transform;
#[cfg(test)]
mod truncation_tests;
mod unsafe_utils;
mod unsafe_utils_avx2;
mod unsafe_utils_neon;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod unsafe_utils_sse2;
mod upsampler;
mod worker;

/// The examples of the README, compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
