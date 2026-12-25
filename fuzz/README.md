# Fuzzing

The target runs with [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) on
the nightly compiler `rust-toolchain.toml` pins. Run the commands in this
directory, so that the pin applies. The images of the tests are the seeds; new
finds go to `corpus/decode`:

```sh
mkdir -p corpus/decode
cargo fuzz build
cargo fuzz run decode corpus/decode ../tests/images ../tests/truncation -- -max_total_time=60
```

`decode` hands any bytes to the decoder, for every colour space it can put
out. It fails on a panic, on a read out of bounds, and when `decode_rows` and
`decode_into`, or the two ways of decoding a progressive file, do not give the
same bytes.
