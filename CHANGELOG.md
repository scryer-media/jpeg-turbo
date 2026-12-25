# Changelog

## Fork

How this crate differs from `zune-jpeg` and `zune-core`, of
[zune-image](https://github.com/etemesi254/zune-image), at the commits it was
taken from: `31d81fed` (`zune-jpeg` 0.5.15) and `e9eb0002` (`zune-core` 0.5.4).

One crate:

- The crate is named `jpeg-turbo` and its library `jpeg_turbo`. It has no
  dependencies.
- The parts of `zune-core` that the decoder uses are private modules. Their
  public types are at the crate root: `ZCursor`, `ZByteReaderTrait`,
  `ZByteIoError`, `ZSeekFrom`, `ColorSpace` and `DecoderOptions`. There is no
  `zune_core` re-export.
- There are no cargo features. `std`, `x86` and `neon` were on by default and
  are always on. `log` and `portable_simd` are gone.
- The minimum Rust version is 1.94 and the edition is 2024.

Decoding:

- `JpegDecoder::decode_rows` hands out each row as it is decoded, with the
  bytes `decode_into` writes.
- `JpegDecoder::set_refuse_truncated` makes an image whose data ends early an
  error, `DecodeErrors::Truncated`. `decode_rows` then only hands out rows
  that are final.
- `JpegDecoder::set_progressive_bands`, on by default, has `decode_rows`
  decode a large progressive image in bands when truncated images are
  refused, without holding all its coefficients.
- After `Ok` every byte of the output is written. What the data did not reach
  is mid grey with opaque alpha.
- Sizes and DC values that overflowed are computed without overflow.
- `DecoderOptions::set_use_unsafe(false)` also turns off the entropy
  decoder's direct reads of the input.
- `read` and `Still` are a second way to decode, beside `JpegDecoder`. They
  hold a file to `DecodeLimits` before anything is decoded, and refuse a file
  whose data ends early and sampling factors that `JpegDecoder` would decode
  to wrong pixels.

Removed:

- The other crates of zune-image, their tests, images and bindings.
- From `zune-core`: the writer, the reader for `no_std`, the options of other
  formats, the switches for single instruction sets, the colour metadata, and
  the colour spaces no JPEG image is decoded from or to.
- The error variants of `ZByteIoError` that only the removed code returned.
- The upsampler for `portable_simd`, and the inverse transform that was public
  for fuzzing.
- Test images whose terms are not known, and the tests that read them.

## 0.1.0 (unreleased)

The first version of the fork. An image decodes to the pixels `zune-jpeg`
0.5.15 gives.

- `read` opens a file and gives a `Still`, with its size, colours, sampling,
  ICC profile, Exif and XMP. `Still` decodes to RGBA8, RGB8 or grey, into a new
  buffer (`to_rgba8`, `to_rgb8`, `to_gray8`), into the caller's
  (`write_rgba8`, `write_rgb8`, `write_gray8`), or a few rows at a time
  (`decode_pixel_rows`, `decode_rgb_rows`). `decode` does both in one call.
- `DecodeLimits` bounds the pixels, width, height, scans and metadata of a
  file, and the memory of a decode. `Still::memory_estimate` gives the most
  memory a form of output may take.
- `Still` decodes no more of a file than `read` held to the limits, and `read`
  refuses a file in which it and the decoder find different headers.
- `DecodeError` tells a file that is cut short, malformed, unsupported or over
  a limit apart.
- `uses_assembly` tells whether decoding uses vector kernels.
