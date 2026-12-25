# jpeg-turbo

[![ci](https://github.com/scryer-media/jpeg-turbo/actions/workflows/ci.yml/badge.svg)](https://github.com/scryer-media/jpeg-turbo/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/jpeg-turbo.svg)](https://crates.io/crates/jpeg-turbo)
[![docs.rs](https://docs.rs/jpeg-turbo/badge.svg)](https://docs.rs/jpeg-turbo)

JPEG images for Rust: a decoder and an encoder with no dependencies and no C in
the build.

- Reads baseline and progressive JPEG files with 8 bits per sample.
- Decodes to RGBA, RGB or grey, a whole picture at once or a few rows at a
  time.
- Can decode at 1/2, 1/4 or 1/8 of the size, and to the component planes.
- Holds every file to limits before memory is taken for it, and refuses a
  picture whose data ends early unless asked to fill in what is missing.
- Reads ICC profiles, Exif, XMP and IPTC data.
- Writes progressive and baseline files as small as mozjpeg's, from RGB, RGBA,
  grey or YCbCr planes, a whole picture at once or some rows at a time.

Lossless and arithmetic-coded files are refused with an error that says so.

A complete file decodes to the samples libjpeg-turbo gives with its default
settings. The crate is a fork of `zune-jpeg`, and is not made by the
libjpeg-turbo project. Parts of the encoder are ported from libjpeg-turbo,
mozjpeg and jpegli.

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

A decode runs on the caller's thread. `Still::with_threads` lets it use more,
which pays for large baseline files; the pixels are the same.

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

`encode_planes` and `RowEncoder::planes` take YCbCr planes in 4:2:0, 4:2:2 or
4:4:4, or luma alone, and encode them as they are. They fit what
`Still::decode_coded_rows` gives, so a file can be encoded again a few rows at a
time:

```rust
use jpeg_turbo::{DecodeLimits, EncodeOptions, PlanarFormat, RowEncoder, read};

fn again(file: &[u8], quality: u8) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let still = read(file, DecodeLimits::default())?;
    let format = PlanarFormat::new(still.width(), still.height(), still.layout());
    let mut encoder = RowEncoder::planes(&format, &EncodeOptions::new(quality))?;
    still.decode_coded_rows(|rows| -> Result<(), Box<dyn std::error::Error>> {
        Ok(encoder.push_plane_rows(rows.planes())?)
    })?;
    Ok(encoder.finish()?)
}
```

`encode_rgb8_into` and the functions like it, and `RowWriter`, write the file to
any `std::io::Write` as it is made, and do not hold it. With `Effort::Fastest`
all that is held then is a few rows of the picture and some tables, whatever the
height.

The other efforts hold the quantized coefficients, packed: 0.2 to 0.6 bytes per
pixel of a photograph in 4:2:0 at quality 80. `Effort::Best` and
`Effort::Balanced` go over the picture twice, so `RowEncoder` and `RowWriter` keep
its samples for them: 1.5 bytes per pixel in 4:2:0, 2 in 4:2:2 and 3 in 4:4:4.
`EncodeOptions::memory_estimate` gives the most an encode may take, for a picture
of noise, and `EncodeOptions::with_max_memory` refuses one that may take more,
before memory is taken for it. `EncodeOptions::memory_estimate_into` is the
estimate for a file that is written out.

JPEG has no alpha. `encode_rgba8` ignores it.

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
kernels for SSE2, SSE4.1 and AVX2, and on AArch64 for NEON. The encoder also has
some for AVX-512, for processors from Ice Lake and Zen 4 on. They are chosen
when the program runs, and give the same pixels and the same files.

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
[Apache-2.0](LICENSE-APACHE), [Zlib](LICENSE-ZLIB). Some files are ported from
other projects and keep their terms, which apply as well;
[COPYRIGHT.md](COPYRIGHT.md) names them:

- From [libjpeg-turbo](https://github.com/libjpeg-turbo/libjpeg-turbo) and
  [mozjpeg](https://github.com/mozilla/mozjpeg), under the
  [IJG licence](LICENSE-IJG) and, for two files, the zlib licence. This software
  is based in part on the work of the Independent JPEG Group.
- From [jpegli](https://github.com/google/jpegli), the quantization tables and
  the adaptive quantization, under the
  [3-clause BSD licence](LICENSE-BSD-3-Clause).

The code comes from [zune-image](https://github.com/etemesi254/zune-image) by
Caleb Etemesi and contributors. [CONTRIBUTORS.md](CONTRIBUTORS.md) names the
people whose work this is.
