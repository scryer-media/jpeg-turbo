/*
 * Copyright (c) 2023.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! A JPEG decoder and encoder with no dependencies and no C in the build.
//!
//! The decoder reads baseline and progressive Huffman-coded JPEG files with 8 bits per
//! sample and hands out the pixels as RGB, RGBA, BGR, BGRA, grey, or the
//! file's own colour space: a whole picture at once, or a few rows at a time
//! through [`JpegDecoder::decode_rows`].
//!
//! Vector code is picked when the program runs, for the CPU it runs on: AVX2,
//! SSE4.1 and SSE2 on x86, NEON on AArch64.
//! [`DecoderOptions::set_use_unsafe`] turns it off.
//!
//! The crate is a fork of `zune-jpeg`. A program that used that crate finds
//! the types it knows, those of `zune-core` included, at the root of this one.
//!
//! # Examples
//!
//! ## Decode a file held in memory
//!
//! ```no_run
//! use jpeg_turbo::{JpegDecoder, ZCursor};
//!
//! let file = std::fs::read("image.jpg").unwrap();
//! let mut decoder = JpegDecoder::new(ZCursor::new(file));
//! let pixels = decoder.decode().unwrap();
//! ```
//!
//! ## Decode from a file
//!
//! Anything that is [`std::io::BufRead`] and [`std::io::Seek`] can be read
//! from.
//!
//! ```no_run
//! use std::{fs::File, io::BufReader};
//!
//! use jpeg_turbo::JpegDecoder;
//!
//! let file = BufReader::new(File::open("image.jpg").unwrap());
//! let mut decoder = JpegDecoder::new(file);
//! let pixels = decoder.decode().unwrap();
//! ```
//!
//! ## Choose the output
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
//! ## Read the size alone
//!
//! ```no_run
//! use jpeg_turbo::{JpegDecoder, ZCursor};
//!
//! let file = std::fs::read("image.jpg").unwrap();
//! let mut decoder = JpegDecoder::new(ZCursor::new(file));
//! decoder.decode_headers().unwrap();
//! let info = decoder.info().unwrap();
//! println!("{} x {}", info.width, info.height);
//! ```
//!
//! ## Encode
//!
//! ```no_run
//! use jpeg_turbo::{EncodeOptions, encode_rgb8};
//!
//! let pixels = vec![128; 640 * 480 * 3];
//! let file = encode_rgb8(&pixels, 640, 480, &EncodeOptions::new(80)).unwrap();
//! std::fs::write("image.jpg", file).unwrap();
//! ```
//!
//! [`RowEncoder`] takes the rows as they come.
//!
//! # Damaged and unusual files
//!
//! By default the decoder makes the best of a file that breaks the standard,
//! and a picture whose data ends early has its missing part filled.
//! [`DecoderOptions::set_strict_mode`] refuses the first kind and
//! [`JpegDecoder::set_refuse_truncated`] the second.

pub use bytestream::{ZByteIoError, ZByteReaderTrait, ZCursor, ZSeekFrom};
pub use colorspace::ColorSpace;
pub use components::SampleRatios;
pub use decoder::{GainMapInfo, ImageInfo, JpegDecoder};
pub use encode::{
    Effort, EncodeError, EncodeOptions, InputPlane, InputPlanes, Metadata, QuantTables, RowEncoder,
    Scans, Subsampling, encode_gray8, encode_rgb8, encode_rgba8, encode_ycbcr8_planes,
};
pub use errors::{DecodeErrors, UnsupportedSchemes};
pub use marker::Marker;
pub use options::DecoderOptions;

mod bitstream;
mod bytestream;
mod color_convert;
mod colorspace;
mod components;
mod decoder;
mod encode;
pub mod errors;
mod headers;
mod huffman;
mod idct;
mod log;
mod marker;
mod mcu;
mod mcu_prog;
mod mcu_prog_band;
mod misc;
mod options;
#[cfg(test)]
mod rows_tests;
mod sample;
mod sink;
#[cfg(test)]
mod truncation_tests;
mod unsafe_utils;
mod unsafe_utils_avx2;
mod unsafe_utils_neon;
mod upsampler;
mod worker;

/// The examples of the README, compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
