# jpeg-turbo

[![ci](https://github.com/scryer-media/jpeg-turbo/actions/workflows/ci.yml/badge.svg)](https://github.com/scryer-media/jpeg-turbo/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/jpeg-turbo.svg)](https://crates.io/crates/jpeg-turbo)
[![docs.rs](https://docs.rs/jpeg-turbo/badge.svg)](https://docs.rs/jpeg-turbo)

JPEG images for Rust: a decoder with no dependencies and no C in the build.

- Reads baseline and progressive JPEG files with 8 bits per sample.
- Decodes to RGB, RGBA, BGR, BGRA or grey, a whole picture at once or a row at
  a time.
- Can refuse a picture whose data ends early, instead of filling the part that
  is missing.
- Can decode at 1/2, 1/4 or 1/8 of the size, and to the component planes.
- Reads ICC profiles, Exif, XMP and IPTC data.

It does not write JPEG files. Lossless and arithmetic-coded files are refused
with an error that says so.

A complete file decodes to the samples libjpeg-turbo gives with its default
settings. The crate is a fork of `zune-jpeg`, and is not made by the
libjpeg-turbo project.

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
kernels for SSE2, SSE4.1 and AVX2, and on AArch64 for NEON. They are chosen
when the program runs.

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
[Apache-2.0](LICENSE-APACHE), [Zlib](LICENSE-ZLIB). Three files come from
libjpeg-turbo and keep its terms, the IJG licence and the zlib licence;
[COPYRIGHT.md](COPYRIGHT.md) names them. This software is based in part on the
work of the Independent JPEG Group.

The code comes from [zune-image](https://github.com/etemesi254/zune-image) by
Caleb Etemesi and contributors. [CONTRIBUTORS.md](CONTRIBUTORS.md) names the
people whose work this is.
