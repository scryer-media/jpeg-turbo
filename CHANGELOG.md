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
- The samples of an MCU row take a byte each, and are upsampled and converted
  one or two rows at a time. zune-jpeg holds two bytes for each, and the whole
  MCU row again after upsampling. With truncated images refused the MCU row
  that waits for the next one is held as samples too, not as pixels.
- The first pass of a decode in bands holds 8 bytes for each block of 64
  coefficients, and a decode that holds all coefficients 129.
- A decode to a reduced size holds one MCU row of it, in `decode_rows`,
  `decode_planes` and `decode_scaled_into`, and `decode_rows` and
  `decode_planes` decode a large progressive image in bands there too.
  zune-jpeg holds the whole reduced image, and all coefficients.
  `decode_planes` gives rows of the reduced size, and `rows_plan` covers it.
  If `decode_scaled_into` fails, part of the output may be written.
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
- All mixes of sampling factors that divide the largest ones are decoded, to
  the pixels libjpeg-turbo gives. Many were refused as damaged: vertical
  factors of 4 and 2 in one image, and most images where a component that has
  every row has fewer columns than another.
- A progressive image whose first scan has invalid parameters is refused, with
  and without strict mode. A later scan like that ends the image, as other
  damage does.
- `DecoderOptions::jpeg_set_max_scans` is held before a progressive scan is
  decoded, not after. zune-jpeg decodes the scan over the limit first, and
  returns a picture when that scan is damaged or cut off.
- Kernels for SSE2 and SSE4.1 in every stage that has one for AVX2, for x86
  CPUs without AVX2. zune-jpeg has none.
- The Huffman codes of an image that is in memory are read from a window of
  several bytes, up to two coefficients at a time in baseline images.
  `ZByteReaderTrait::take_window` hands the window out; a reader without one
  is read as before.
- `JpegDecoder::set_threads` lets a decode use more than one thread. zune-jpeg
  decodes on one, which is the default here.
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
- Kernels for NEON and AVX2 in all stages.
- Hierarchical files (SOF 5 and 6) are refused. They were decoded as if
  they were not hierarchical.
- Limits on the scans of baseline images and on the size of metadata, and
  allocations that fail with an error.

Encoding, which `zune-jpeg` does not do:

- `encode_rgb8`, `encode_rgba8`, `encode_gray8` and `encode_planes` write a JPEG
  file, and `RowEncoder` writes one from rows as they come.
- Parts of it are ported from libjpeg-turbo and mozjpeg, under the IJG licence,
  and from jpegli, under the 3-clause BSD licence. `COPYRIGHT.md` names the
  files.

Removed:

- The other crates of zune-image, their tests, images and bindings.
- From `zune-core`: the writer, the reader for `no_std`, the options of other
  formats, the switches for single instruction sets, the colour metadata, and
  the colour spaces no JPEG image is decoded from or to.
- The error variants of `ZByteIoError` that only the removed code returned.
- From the later work of zune-image: arithmetic-coded, lossless and 12-bit
  images.
- The upsampler for `portable_simd`, and the inverse transform that was public
  for fuzzing.
- Test images whose terms are not known, and the tests that read them.

## 0.1.1

Decoding:

- `read` holds `DecodeLimits::with_max_memory` against what the headers and
  the Huffman tables take before it builds the tables. The error is
  `DecodeError::TooMuchMemory` as before, and comes earlier.
- `Still::memory_estimate` and `JpegDecoder::rows_plan` count the RGB row that
  each thread has when the output is converted through RGB, and the one of a
  reduced size. Such an estimate is larger by three bytes for each pixel of a
  row, for each thread.
- Huffman tables ahead of a progressive frame header no longer take the memory
  of baseline ones.
- `DecoderOptions::jpeg_set_max_scans` refuses the progressive scan after the
  last one allowed before any of it is decoded, also when that scan is damaged
  or cut off, which used to give a picture. A limit of 0 refuses the first
  scan.

Encoding:

- The memory estimate of an encode is counted in 64 bits on every processor.
  On a 32-bit one a picture that needs more than it can address is refused
  with `EncodeError::OutOfMemory`; the estimate used to wrap there.
- The memory estimate of an encode with the trellis counts the list of the
  rows that `RowEncoder` and `RowWriter` keep, and is larger by up to 24 bytes
  for each plane and row of units.
- The encoder reserves the blocks of a row at their exact size, so that a wide
  picture stays within its memory estimate.

Tools:

- `oracle` and `bench` refuse a picture of more than 64 million pixels before
  they allocate for it.
- `bench` keeps its scratch files in a new folder that only the user can open.

Testing and releasing:

- CI runs the tests on an Intel Mac for `main` and for a run started by hand,
  not for a pull request, and checks that the crate compiles for iOS on Linux.
- `cargo xtask ci` has `test-level-<level>`, the tests at one CPU level, and
  CI runs each level in a job of its own.
- A release is one run of the `release` workflow, started from the Actions
  tab on `main`. It takes its version from `Cargo.toml`, is refused when that
  is below the newest version on crates.io, waits for the reviewer of the
  `crates-io` environment, and creates the tag itself. A pushed tag starts
  nothing. Only the release owner can run it.
- `cargo xtask release` only checks, with `--dry-run`. It does not tag, push
  or publish.

## 0.1.0

The first release.

- `read` opens a file and gives a `Still`, with its size, colours, sampling,
  ICC profile, Exif and XMP. `Still` decodes to RGBA8, RGB8 or grey, into a new
  buffer (`to_rgba8`, `to_rgb8`, `to_gray8`), into the caller's
  (`write_rgba8`, `write_rgb8`, `write_gray8`), or a few rows at a time
  (`decode_pixel_rows`, `decode_rgb_rows`). `decode` does both in one call.
- `DecodeLimits` bounds the pixels, width, height, scans and metadata of a
  file, and the memory of a decode. `Still::memory_estimate` gives the most
  memory a form of output may take, with the Huffman tables and the segments
  the file has.
- `Still::with_scale` decodes at 1/2, 1/4 or 1/8 of the size, in every form of
  output, and `Still::scale_for` picks the size for a resize. Rows are handed
  out as they are decoded there too.
- `Still::with_threads` lets a decode use more threads than the caller's. The
  pixels are the same for any number.
- `Still::decode_coded_rows` hands out the components as the file stores them, a
  few rows at a time, before upsampling and colour conversion.
- `Still` decodes no more of a file than `read` held to the limits, and `read`
  refuses a file in which it and the decoder find different headers.
- `DecodeError` tells a file that is cut short, malformed, unsupported or over
  a limit apart.
- `uses_assembly` tells whether both decoding and encoding use vector kernels.
- Writes progressive and baseline files in 4:4:4, 4:2:2 and 4:2:0 and in grey,
  with trellis quantization, a search for the best scans and Huffman tables made
  for the picture. All but the search are on by default.
- `EncodeOptions::with_effort` trades file size for speed in four steps, from
  `Effort::Best` to `Effort::Fastest`; `Effort::Balanced` is the default.
- `EncodeOptions::with_scans` searches for the best scans or uses one of two
  scripts, `Scans::Refined` and `Scans::Simple`.
- Keeps all chroma from quality 80 and writes 4:2:0 below, unless a subsampling
  is chosen. 4:2:2 is written only when it is asked for. A `Layout` names the
  subsampling, as it does in `Still::layout`; a layout that is not written gives
  `EncodeError::Layout`.
- The quantization tables are those of jpegli by default; those of mozjpeg and
  of annex K can be chosen.
- Quantizes adaptively, as jpegli does, when the trellis is off and
  `with_adaptive_quantization` is set.
- `encode_planes` encodes a `PlanarImage`, whose planes go into the file as they
  are, in 4:2:0, 4:2:2, 4:4:4 or luma alone. `RowEncoder::planes` takes them a few
  rows at a time, as `Still::decode_coded_rows` hands them out, and
  `Still::scaled_layout` is their layout at a reduced size.
- Writes ICC profiles, Exif, XMP and restart markers.
- `EncodeOptions::with_threads` divides the choice of the levels and the coding
  of the scans among as many threads as it is given. The file is the same for
  any number, and for any processor.
- `EncodeOptions::memory_estimate` gives the most bytes an encode from RGB, RGBA,
  grey or planes holds, and `EncodeOptions::with_max_memory` refuses one that may
  take more before memory is taken for it.
- `encode_rgb8_into`, `encode_rgba8_into`, `encode_gray8_into`,
  `encode_planes_into` and `RowWriter` write the file to a `std::io::Write` as it
  is made instead of holding it. `EncodeOptions::memory_estimate_into` is the
  estimate for these, and an error of the writer is `EncodeError::Write`.
- The encoder holds quantized coefficients in as few bytes as they fit in: 0.2 to
  0.9 per pixel of a photograph at quality 80 in 4:2:0. The trellis reads a picture that is given whole a second time, and
  `RowEncoder` keeps the samples for it.
- The encoder uses NEON, SSE2 and, where the processor has it, AVX2.
