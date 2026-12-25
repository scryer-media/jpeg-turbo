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

Encoding, which `zune-jpeg` does not do:

- `encode_rgb8`, `encode_rgba8`, `encode_gray8` and `encode_ycbcr8_planes` write
  a JPEG file, and `RowEncoder` writes one from rows as they come.
- Parts of it are ported from libjpeg-turbo and mozjpeg, under the IJG licence
  in `README.ijg`.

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

- Writes progressive and baseline files in 4:4:4, 4:2:2 and 4:2:0 and in grey,
  with trellis quantization, a search for the best scans and Huffman tables made
  for the picture. All of these are on by default, as in mozjpeg.
- `EncodeOptions::with_effort` gives file size up for speed in four steps, from
  `Effort::Best`, the default, to `Effort::Fastest`.
- `EncodeOptions::with_scans` searches for the best scans or uses one of two
  scripts, `Scans::Refined` and `Scans::Simple`.
- Keeps all chroma from quality 80 and writes 4:2:0 below, unless a subsampling
  is chosen. 4:2:2 is written only when it is asked for.
- The quantization tables are those of jpegli by default; those of mozjpeg and
  of annex K can be chosen.
- Quantizes adaptively, as jpegli does, when the trellis is off and
  `with_adaptive_quantization` is set.
- Writes ICC profiles, Exif, XMP and restart markers.
- `EncodeOptions::with_threads` divides the choice of the levels and the coding
  of the scans among as many threads as it is given. The file is the same for
  any number, and for any processor.
- `EncodeOptions::memory_estimate` gives the most bytes an encode holds.
- The encoder uses NEON, SSE2 and, where the processor has them, AVX2 and the
  parts of AVX-512 that Ice Lake and Zen 4 brought.
