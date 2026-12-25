# bench

Measures this crate's decoder against libjpeg-turbo's, and the encoders this
crate is held to. It needs the reference build that `tools/oracle` describes,
in `JPEG_TURBO_REFERENCE`.

## Decoding

```sh
cargo run --release --locked -- decode [--rounds N] [--tsv FILE] <file or folder>...
```

Times each decode of a file in memory on one thread: this crate into a buffer,
by rows and by rows in bands, and libjpeg-turbo into a buffer. The decoders take
turns, so that what else the machine does falls on all of them. The table gives
the best and the median time, and how far the ninth decile is above the median.

Memory is measured twice, outside of the timing. "Allocated" is the most this
crate had allocated at one time, without the file; whole pictures include the
picture. "Resident" is the most memory a process had that reads the file and
decodes it once, from `/usr/bin/time`: this tool started again for this crate,
and `djpeg` writing to `/dev/null` for libjpeg-turbo.

## Encoding

```sh
cargo run --release --locked -- encode [--ssimulacra2 PROGRAM] [--tsv FILE] <PPM file>...
```

Encodes each picture at several qualities with every encoder there is, decodes
the result with libjpeg-turbo, and measures it. Then it gives the size each
encoder needs for the same measured quality, against libjpeg-turbo's
progressive files, interpolated between the qualities and averaged over the
pictures as ratios.

| Encoder | Found through |
| --- | --- |
| libjpeg-turbo's `cjpeg` | `JPEG_TURBO_REFERENCE` |
| mozjpeg's `cjpeg` | `JPEG_TURBO_MOZJPEG`, its build folder |
| jpegli's `cjpegli` | `JPEG_TURBO_JPEGLI`, its build folder |

PSNR is over the RGB samples. SSIM is over the brightness, with the Gaussian
window of 11 by 11 pixels of the original paper. SSIMULACRA 2 is measured when
its program is named. This
crate's own encoder is measured in several modes.

## Timing the encoders

```sh
cargo run --release --locked -- time [--rounds N] [--threads N] [--quality N] [--only TEXT] [--tsv FILE] <PPM file>...
```

Times every encoder on each picture in memory, at quality 80 unless another is
named, with the encoders taking turns. The table gives the best and the median
time. For this crate's modes it also gives the most memory that was allocated,
and `EncodeOptions::memory_estimate` as a multiple of that. An encoder that is a
program is timed as a process, less the time it takes for a picture of 16 by 16
pixels and the time to read the file. `--only` leaves out the encoders whose
name does not have the text, and can be given more than once. `--threads` is for
this crate alone.
