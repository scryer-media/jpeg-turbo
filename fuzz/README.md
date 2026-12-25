# Fuzzing

The targets run with [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) on
the nightly compiler `rust-toolchain.toml` pins. Run the commands in this
directory, so that the pin applies. The images of the tests are the seeds; new
finds go to `corpus/<target>`:

```sh
mkdir -p corpus/decode corpus/read
cargo fuzz build
cargo fuzz run decode corpus/decode ../tests/images ../tests/truncation -- -max_total_time=60
cargo fuzz run read corpus/read ../tests/images ../tests/truncation -- -max_total_time=60
```

`decode` hands any bytes to the decoder, for every colour space it can put
out. It fails on a panic, on a read out of bounds, and when `decode_rows` and
`decode_into`, or the two ways of decoding a progressive file, do not give the
same bytes.

`read` opens any bytes under small `DecodeLimits` and decodes what is accepted
to every form of output at every size, with files that are cut short refused and
filled in.
It fails on a panic, on a read out of bounds, when a decode allocates more than
`memory_estimate` gave for it, and when the forms of output do not agree on the
pixels.

`encode` makes a small picture and options for it from any bytes. It fails on a
panic, when the file does not decode to the size of the picture, and when
`RowEncoder` writes another file for some groups of rows or some number of
threads. It has no seeds:

```sh
mkdir -p corpus/encode
cargo fuzz run encode corpus/encode -- -max_total_time=60
```

## Against libjpeg-turbo

`decode_vs_reference` decodes each input with libjpeg-turbo too, and fails when
this crate refuses an intact file that libjpeg-turbo reads, or gives samples
that differ. It is only built with the feature `reference`. The library is
opened when the target runs: it is built as `tools/oracle/README.md` describes,
and nothing of it is linked. Linux and macOS only.

```sh
export JPEG_TURBO_REFERENCE=/path/to/build/libjpeg-turbo
mkdir -p corpus/decode_vs_reference
cargo fuzz run --features reference decode_vs_reference corpus/decode_vs_reference \
    ../tests/images ../tests/truncation -- -max_total_time=60
```

`JPEG_TURBO_ORACLE_ALLOW` is the largest difference of a sample that passes, 0
when it is not set.
