# jpeg-turbo

[![ci](https://github.com/scryer-media/jpeg-turbo/actions/workflows/ci.yml/badge.svg)](https://github.com/scryer-media/jpeg-turbo/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/jpeg-turbo.svg)](https://crates.io/crates/jpeg-turbo)
[![docs.rs](https://docs.rs/jpeg-turbo/badge.svg)](https://docs.rs/jpeg-turbo)

JPEG images for Rust: a decoder and an encoder with no dependencies and no C in
the build.

- Reads baseline and progressive JPEG files with 8 bits per sample.
- Decodes to RGB, RGBA, BGR, BGRA or grey, a whole picture at once or a row at
  a time.
- Can refuse a picture whose data ends early, instead of filling the part that
  is missing.
- Reads ICC profiles, Exif, XMP and IPTC data.
- Writes progressive and baseline files as small as mozjpeg's, from RGB, RGBA,
  grey or YCbCr planes, a whole picture at once or some rows at a time.

Lossless and arithmetic-coded files are refused
with an error that says so.

The crate is a fork of `zune-jpeg` and is not related to libjpeg-turbo.
Parts of the encoder are ported from libjpeg-turbo and mozjpeg.

## Use

```toml
[dependencies]
jpeg-turbo = "0.1"
```

The build needs Rust 1.94 or newer and nothing else. There are no feature flags.

```rust
use jpeg_turbo::{ColorSpace, DecodeErrors, DecoderOptions, JpegDecoder, ZCursor};

/// The width, the height, and red, green, blue and alpha row by row.
fn open(file: &[u8]) -> Result<(usize, usize, Vec<u8>), DecodeErrors> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    let pixels = decoder.decode()?;
    let (width, height) = decoder.dimensions().expect("the headers were read");
    Ok((width, height, pixels))
}
```

`decode_headers` reads the size and the metadata alone, and `decode_into` writes
to a buffer of the caller's. A file does not have to be in memory: anything that
is `BufRead` and `Seek` can take the place of `ZCursor`.

`decode_rows` hands out each row as soon as it is decoded, for example to a
resize, so that the pixels are never in memory together:

```rust
use jpeg_turbo::{DecodeErrors, JpegDecoder, ZCursor};

fn each_row(file: &[u8], mut take: impl FnMut(&[u8])) -> Result<(), DecodeErrors> {
    let mut decoder = JpegDecoder::new(ZCursor::new(file));
    decoder.set_refuse_truncated(true);
    decoder.decode_rows(&mut |row| take(row))
}
```

With `set_refuse_truncated` a file whose data ends early gives
`DecodeErrors::Truncated`. Without it, the rows that are missing are grey. With
it, `decode_rows` also decodes a large progressive picture in bands, which takes
less memory and more time; `set_progressive_bands(false)` turns that off.

## Encoding

```rust
use jpeg_turbo::{EncodeError, EncodeOptions, encode_rgb8};

fn save(pixels: &[u8], width: u32, height: u32, icc: &[u8]) -> Result<Vec<u8>, EncodeError> {
    let options = EncodeOptions::new(80).with_icc_profile(icc);
    encode_rgb8(pixels, width, height, &options)
}
```

The quality goes from 1 to 100, on the scale of jpegli, whose quantization
tables are the default; `with_quant_tables` chooses those of mozjpeg or of the
standard, on the scale of libjpeg. The defaults make the smallest file:
progressive, with the scans, the Huffman tables and the levels of each block
chosen for the picture. `with_effort` gives some of that up for speed:

| `Effort` | Time | File size at equal quality |
| --- | --: | --: |
| `Best`, the default | 1 | 100 % |
| `Balanced` | 0.63 to 0.74 | 101 to 102 % |
| `Fast` | 0.23 to 0.30 | 103 to 109 % |
| `Fastest` | 0.12 to 0.17 | 110 to 121 % |

`Balanced` tries one way to split the scans, `Fast` also leaves out the trellis,
and `Fastest` writes a baseline file with the standard Huffman tables. Other
options of `EncodeOptions` set each part by itself: `with_trellis`,
`with_progressive`, `with_scans` and `with_optimized_huffman`. Chroma is 4:2:0
below quality 80 and 4:4:4 from 80, unless `with_subsampling` says otherwise.

Without the trellis, `with_adaptive_quantization(true)` drops fine detail where
the picture is busy, which pays at low qualities.

`RowEncoder` takes a picture some rows at a time and gives the same file:

```rust
use jpeg_turbo::{EncodeError, EncodeOptions, RowEncoder};

fn save_rows<'a>(
    rows: impl Iterator<Item = &'a [u8]>,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, EncodeError> {
    let mut encoder = RowEncoder::rgb8(width, height, &EncodeOptions::new(80))?;
    for row in rows {
        encoder.push_rows(row)?;
    }
    encoder.finish()
}
```

It does not keep the pixels, but the coefficients: 3 bytes per pixel in 4:2:0, 4
in 4:2:2 and 6 in 4:4:4. With `Effort::Fastest` it holds a few rows and the file,
whatever the height.

JPEG has no alpha. `encode_rgba8` ignores it.

## Untrusted files

A file of a few bytes can declare a picture of any size the format has. A
picture wider or taller than 16384 is refused, and `DecoderOptions` takes other
limits, for the number of scans of a progressive file too:

```rust
use jpeg_turbo::DecoderOptions;

let options = DecoderOptions::default()
    .set_max_width(4096)
    .set_max_height(4096)
    .jpeg_set_max_scans(20);
```

[SECURITY.md](SECURITY.md) says how to report a vulnerability.
[docs/unsafe.md](https://github.com/scryer-media/jpeg-turbo/blob/main/docs/unsafe.md)
lists the `unsafe` code and what checks it.

## Processors

The portable Rust code is complete on its own. On x86 and x86-64 there are also
kernels for SSE2, SSE4.1 and AVX2, and on AArch64 for NEON. The encoder
also has some for AVX-512, for processors from Ice Lake and Zen 4 on. They are
chosen when the program runs.

## Moving from zune-jpeg

The types and their methods are the same. Only the paths change:

| zune-jpeg and zune-core | jpeg-turbo |
| --- | --- |
| `zune_jpeg::JpegDecoder` | `jpeg_turbo::JpegDecoder` |
| `zune_jpeg::errors::DecodeErrors` | `jpeg_turbo::errors::DecodeErrors`, or `jpeg_turbo::DecodeErrors` |
| `zune_core::bytestream::ZCursor` | `jpeg_turbo::ZCursor` |
| `zune_core::colorspace::ColorSpace` | `jpeg_turbo::ColorSpace` |
| `zune_core::options::DecoderOptions` | `jpeg_turbo::DecoderOptions` |

The [changelog](CHANGELOG.md) lists what is different.

## Licence

`MIT OR Apache-2.0 OR Zlib`, at your option: [MIT](LICENSE-MIT),
[Apache-2.0](LICENSE-APACHE), [Zlib](LICENSE-ZLIB).

The code comes from [zune-image](https://github.com/etemesi254/zune-image) by
Caleb Etemesi and contributors. [CONTRIBUTORS.md](CONTRIBUTORS.md) names the
people whose work this is.

Parts of the encoder come from
[libjpeg-turbo](https://github.com/libjpeg-turbo/libjpeg-turbo) and
[mozjpeg](https://github.com/mozilla/mozjpeg), under the licence of the
Independent JPEG Group, which is in [README.ijg](README.ijg) and applies along
with one of the three above. Each file with such code says what it is and what
was changed. This software is based in part on the work of the Independent JPEG
Group.

The quantization tables and the adaptive quantization come from
[jpegli](https://github.com/google/jpegli), under the 3-clause BSD licence in
[LICENSE-BSD-3-Clause](LICENSE-BSD-3-Clause), which applies as well.
