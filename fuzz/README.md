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
