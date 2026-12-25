# Unsafe code

What kinds of `unsafe` code there are, where, how many, and what checks each.

## How many

Counted in the source text of `src/`, comments left out, tests and the code of
every architecture included. "Blocks" are `unsafe {` and "functions" are
`unsafe fn`. There is no `unsafe impl`.

| Where | Blocks | Functions |
| --- | --: | --: |
| AVX2 kernels (`idct/avx2.rs`, `color_convert/avx.rs`, `upsampler/avx2.rs`, `unsafe_utils_avx2.rs`) | 60 | 24 |
| SSE2 and SSE4.1 kernels (`idct/sse2.rs`, `color_convert/sse.rs`, `upsampler/sse2.rs`, `unsafe_utils_sse2.rs`, `nonzero.rs`) | 16 | 0 |
| AArch64 kernels (`idct/{neon,neon_islow}.rs`, `color_convert/{neon64,neon_ycc}.rs`, `upsampler/neon.rs`, `unsafe_utils_neon.rs`, `nonzero.rs`) | 59 | 41 |
| Choice of a kernel (`idct.rs`, `color_convert.rs`, `upsampler.rs`, `mcu.rs`) | 76 | 0 |
| **All** | **211** | **65** |

## What kinds, and what checks each

**Vector kernels.** Intrinsics from `core::arch`. A kernel may run only on a CPU
that has its features, and loads and stores through pointers. A kernel is
reached through `DecoderOptions::use_avx2`, `use_sse41`, `use_sse2` and
`use_neon`, which ask the CPU, and checks the lengths of its slices before it
makes a pointer from them. The SSE kernels load and store through arrays of the
size of a register, so the compiler checks the lengths, and only the six
functions in `unsafe_utils_sse2.rs` make a pointer. The two in `nonzero.rs` need
no more than SSE2 on x86-64 and NEON on AArch64, which every CPU of these has,
so nothing chooses them, and the type of the block gives its length.

- Tests give the kernels and the portable code the same input and compare.
- `tests/pixels.rs` decodes every test image with and without vector code and
  compares both with recorded values.
- `cargo xtask ci test-levels` runs all tests with the decoder held to each CPU
  level: none, SSE2, SSE4.1 and AVX2, or none and NEON.
- AddressSanitizer sees every load and store.

**Arrays taken as registers.** Two `transmute` calls, in a test of
`unsafe_utils_neon.rs`. The compiler checks that the sizes are equal.

Reading the input, entropy decoding and everything else is safe code.

## The lanes

| Command | What runs | What it does not see |
| --- | --- | --- |
| `cargo xtask ci miri` | tests of the reader and the options, and three small pictures decoded without vector code | vector kernels |
| `cargo xtask ci asan` | all tests, on x86-64 and on AArch64 | |
| `cargo xtask ci fuzz` | builds the fuzz target, which runs with AddressSanitizer | |

They use the nightly compiler that `fuzz/rust-toolchain.toml` names.
