# jpeg-turbo

[![ci](https://github.com/scryer-media/jpeg-turbo/actions/workflows/ci.yml/badge.svg)](https://github.com/scryer-media/jpeg-turbo/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/jpeg-turbo.svg)](https://crates.io/crates/jpeg-turbo)
[![docs.rs](https://docs.rs/jpeg-turbo/badge.svg)](https://docs.rs/jpeg-turbo)

JPEG images for Rust: a decoder with no dependencies and no C in the build.

- Reads baseline and progressive JPEG files with 8 bits per sample.
- Decodes to RGBA, RGB or grey, a whole picture at once or a few rows at a
  time.
- Can decode at 1/2, 1/4 or 1/8 of the size, and to the component planes.
- Holds every file to limits before memory is taken for it, and refuses a
  picture whose data ends early unless asked to fill in what is missing.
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
use jpeg_turbo::{DecodeError, DecodeLimits, read};

/// The width, the height, and red, green, blue and alpha row by row.
fn open(file: &[u8]) -> Result<(u32, u32, Vec<u8>), DecodeError> {
    let still = read(file, DecodeLimits::default())?;
    Ok((still.width(), still.height(), still.to_rgba8()?))
}
```

`read` goes over the segments of the file and decodes nothing, so the size and
the metadata are there before any of that work is done.

A picture can also be taken a few rows at a time as it is decoded, for example
by a resize, so that its pixels are never in memory together:

```rust
use jpeg_turbo::{DecodeError, DecodeLimits, read};

fn each_row(file: &[u8], mut take: impl FnMut(&[u8])) -> Result<(), DecodeError> {
    let still = read(file, DecodeLimits::default())?;
    still.decode_rgb_rows(|rows| {
        take(rows.pixels());
        Ok(())
    })
}
```

## Which function to use

| To decode | Function |
| --- | --- |
| to a new buffer | `Still::to_rgba8`, `Still::to_rgb8`, `Still::to_gray8` |
| into your own buffer | `Still::write_rgba8`, `Still::write_rgb8`, `Still::write_gray8` |
| a few rows at a time | `Still::decode_pixel_rows` for RGBA8, `Still::decode_rgb_rows` for RGB8 |
| to YCbCr or the other components of the file | `Still::decode_coded_rows`, a few rows at a time |
| any of these at 1/2, 1/4 or 1/8 of the size | `Still::with_scale` before it |
| in one call | `decode` |

Rows take the least memory, at every size. A large progressive picture is then
decoded in bands, which takes more time; `Still::with_progressive_bands(false)`
turns that off. `Still::memory_estimate` gives the most memory each form of
output may take.

A resize to a much smaller picture can start from a reduced one.
`Still::scale_for` picks the size, here one with at least twice the pixels the
resize needs on each side, or else the full one:

```rust
use jpeg_turbo::{DecodeError, DecodeLimits, read};

/// The width, the height and the RGB pixels to resize from.
fn for_thumbnail(file: &[u8], width: u32, height: u32) -> Result<(u32, u32, Vec<u8>), DecodeError> {
    let still = read(file, DecodeLimits::default())?;
    let scale = still.scale_for(width, height, 2.0);
    let still = still.with_scale(scale);
    Ok((still.scaled_width(), still.scaled_height(), still.to_rgb8()?))
}
```

[docs/decoding.md](https://github.com/scryer-media/jpeg-turbo/blob/main/docs/decoding.md)
has the details.

## Untrusted files

A file of a few bytes can declare a picture of any size the format has.
`DecodeLimits` bounds the pixels, the width, the height, the number of scans and
the bytes of metadata, and `read` refuses a file that is over them. The default
allows 100 million pixels, 100 scans and 16 MiB of metadata.
`DecodeLimits::with_max_memory` also bounds the memory of a decode, by the
estimate made before anything is decoded:

```rust
use jpeg_turbo::DecodeLimits;

let limits = DecodeLimits::default()
    .with_max_width(4096)
    .with_max_height(4096)
    .with_max_scans(20)
    .with_max_memory(256 << 20);
```

A damaged file gives a `DecodeError`, and one whose data ends early gives
`DecodeError::Truncated`. With `Still::with_truncated(Truncated::Fill)` the
second kind decodes as far as it goes, if it has the headers.

[SECURITY.md](SECURITY.md) says how to report a vulnerability.
[docs/unsafe.md](https://github.com/scryer-media/jpeg-turbo/blob/main/docs/unsafe.md)
lists the `unsafe` code and what checks it.

## Processors

The portable Rust code is complete on its own. On x86 and x86-64 there are also
kernels for SSE2, SSE4.1 and AVX2, and on AArch64 for NEON. They are chosen
when the program runs and give the same pixels.

## Moving from zune-jpeg

The types of that crate are here too, beside `read`. They and their methods are
the same, and only the paths change:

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
