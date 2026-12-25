# Changelog

## Fork

How this crate differs from `zune-jpeg` and `zune-core`, of
[zune-image](https://github.com/etemesi254/zune-image), at the commits it was
taken from: `31d81fed` (`zune-jpeg` 0.5.15) and `e9eb0002` (`zune-core` 0.5.4).
The later work of zune-image up to `4863e620` is merged.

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
- `JpegDecoder::rows_plan` says how much memory `decode_rows` will take, and
  whether it decodes in bands.
- `JpegDecoder::try_decode_rows` has a row callback that can stop the decode,
  and `JpegDecoder::decode_planes` hands out rows of the components as they are
  stored.
- After `Ok` every byte of the output is written. What the data did not reach
  is mid grey with opaque alpha, or in a scan that ends at a marker what zero
  bits decode to.
- Images with RGB, CMYK or YCCK components decode to RGB, RGBA, BGR, BGRA and
  grey, and YCCK to CMYK.
- Horizontal sampling factors of 3 are decoded. Factors that do not divide the
  largest one are refused with `UnsupportedSchemes::FractionalSampling`; they
  decoded to wrong pixels.
- A progressive image whose first scan has invalid parameters is refused, with
  and without strict mode. A later scan like that ends the image, as other
  damage does.
- `read` and `Still` are a second way to decode, beside `JpegDecoder`. They
  hold a file to `DecodeLimits` before anything is decoded, and refuse a file
  whose data ends early.

From the later work of zune-image:

- A complete file decodes to the samples libjpeg-turbo gives with its default
  settings. Before, samples differed by a little in most files, and by more at
  the right and lower edges of subsampled images and in progressive images
  whose scans leave coefficients out.
- Decoding at 1/2, 1/4 and 1/8 of the size, decoding to component planes, rows
  on demand, input that arrives in parts, and cancelling.
- Kernels for NEON and AVX2 in all stages. Those for SSE2 and SSE4.1 are gone:
  an x86 CPU without AVX2 runs the portable code.
- Hierarchical files (SOF 5 and 6) are refused. They were decoded as if
  they were not hierarchical.
- Limits on the scans of baseline images and on the size of metadata, and
  allocations that fail with an error.

Removed:

- The other crates of zune-image, their tests, images and bindings.
- From `zune-core`: the writer, the reader for `no_std`, the options of other
  formats, the switches for single instruction sets, the colour metadata, and
  the colour spaces no JPEG image is decoded from or to.
- The error variants of `ZByteIoError` that only the removed code returned.
- `DecoderOptions::use_sse2` and `use_sse41`.
- From the later work of zune-image: arithmetic-coded, lossless and 12-bit
  images.
- The upsampler for `portable_simd`, and the inverse transform that was public
  for fuzzing.
- Test images whose terms are not known, and the tests that read them.

## 0.1.0 (unreleased)

The first version of the fork.

- `read` opens a file and gives a `Still`, with its size, colours, sampling,
  ICC profile, Exif and XMP. `Still` decodes to RGBA8, RGB8 or grey, into a new
  buffer (`to_rgba8`, `to_rgb8`, `to_gray8`), into the caller's
  (`write_rgba8`, `write_rgb8`, `write_gray8`), or a few rows at a time
  (`decode_pixel_rows`, `decode_rgb_rows`). `decode` does both in one call.
- `DecodeLimits` bounds the pixels, width, height, scans and metadata of a
  file, and the memory of a decode. `Still::memory_estimate` gives the most
  memory a form of output may take.
- `Still::with_scale` decodes at 1/2, 1/4 or 1/8 of the size, in every form of
  output, and `Still::scale_for` picks the size for a resize.
- `Still::decode_coded_rows` hands out the components as the file stores them, a
  few rows at a time, before upsampling and colour conversion.
- `Still` decodes no more of a file than `read` held to the limits, and `read`
  refuses a file in which it and the decoder find different headers.
- `DecodeError` tells a file that is cut short, malformed, unsupported or over
  a limit apart.
- `uses_assembly` tells whether decoding uses vector kernels.
