# oracle

Decodes JPEG files with this crate and with libjpeg-turbo and reports where
the two differ. libjpeg-turbo decodes as `djpeg` does without switches: the
slow integer transform and smooth ("fancy") upsampling.

The tool opens the TurboJPEG library when it runs, in its own process. It is
built without a C compiler and without the library, and nothing of it is linked
into the crate. It runs on Linux and macOS.

## Building the reference

```sh
cmake -S libjpeg-turbo -B build/libjpeg-turbo -G Ninja -DCMAKE_BUILD_TYPE=Release
ninja -C build/libjpeg-turbo
export JPEG_TURBO_REFERENCE=$PWD/build/libjpeg-turbo
```

`JPEG_TURBO_REFERENCE` is the build folder, which holds `libturbojpeg`,
`cjpeg` and `djpeg`. `.github/workflows/ci.yml` names the commit CI builds.

## Comparing

```sh
cargo run --release --locked -- compare [--mode whole|rows|banded]
    [--color auto|grey] [--allow N] [--tsv FILE] <file or folder>...
```

- `--mode` is how this crate decodes: into one buffer, row by row, or row by
  row with progressive files in bands. Files that end early are refused in the
  last one.
- `--color auto` compares RGB, grey for files with one component, and CMYK for
  files with four. `grey` compares only the brightness, which leaves out the
  upsampling and the colour conversion.
- `--allow N` makes the exit status 1 when a sample of an intact file differs
  by more than `N`, or when this crate refuses an intact file that
  libjpeg-turbo reads. `--allow 0` asks for equality. Without it, differences
  are only reported.
- `--tsv` writes one line for each file.

A file counts as damaged when libjpeg-turbo warns while it reads it. Damaged
files are compared and reported, and do not change the exit status. Pictures
over 64 million pixels are skipped.

## Making test files

```sh
cargo run --release --locked -- generate <empty folder> <JPEG file>...
```

encodes parts of the given pictures with the reference's `cjpeg` in every
combination of size, sampling, scan type, restart interval, Huffman tables and
quality listed in `src/generate.rs`, and CMYK and YCCK files through the
library, because `cjpeg` cannot write those.
