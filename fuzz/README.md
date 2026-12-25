# Fuzzing

The targets run with [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) on
the nightly compiler `rust-toolchain.toml` pins. Run the commands in this
directory, so that the pin applies. The images of the tests are the seeds; new
finds go to `corpus/<target>`:

```sh
mkdir -p corpus/decode corpus/read corpus/transcode
cargo fuzz build
cargo fuzz run decode corpus/decode ../tests/images ../tests/truncation -- -max_total_time=60
cargo fuzz run read corpus/read ../tests/images ../tests/truncation -- -max_total_time=60
cargo fuzz run transcode corpus/transcode ../tests/images ../tests/truncation ../tests/generated \
    -- -max_total_time=60
```

`decode` hands any bytes to the decoder, for every colour space it can put
out. It fails on a panic, on a read out of bounds, and when `decode_rows` and
`decode_into`, or the two ways of decoding a progressive file, do not give the
same bytes.

`read` opens any bytes under small `DecodeLimits` and decodes what is accepted
to every form of output at every size, with files that are cut short refused and
filled in, in bands and not, on one thread and on two to four. It fails on a
panic, on a read out of bounds, when a decode allocates more than
`memory_estimate` gave for it, and when two ways of decoding do not agree on the
pixels, the components or the error.

`transcode` reads any bytes and passes the rows of the components on to a
`RowWriter`, with a size, options and threads that follow from the bytes. It
fails on a panic, when the encoder refuses rows of a layout that it writes, and
when the new file does not read again with the same size, layout and number of
rows.

`encode` makes a small picture, of pixels or of planes, and options for it from
any bytes. It encodes it whole, and again whole or in groups of rows, held or
written, on up to four threads and under a limit of what `memory_estimate` gives.
It fails on a panic, when the two files differ, when the second encode allocates
more than its limit or is not refused under a lower one, and when the file does
not decode to the size of the picture. It takes any files for seeds, or none:

```sh
mkdir -p corpus/encode
cargo fuzz run encode corpus/encode ../tests/truncation -- -max_total_time=60
```

The pin is only followed by the `cargo` of rustup. If `PATH` has another first,
put the folder that `rustup which cargo` names in front of it.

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

A damaged file can hold coefficients far beyond what 8-bit samples give.
libjpeg-turbo's arithmetic wraps there and this crate's sample is clamped. The
target passes over such a file when libjpeg-turbo differs from itself with and
without its SIMD code; where both wrap alike, the target still fails. Look at the
coefficients of the block before taking a difference for an error of the decoder.
