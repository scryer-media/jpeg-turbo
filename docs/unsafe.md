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
| Encoder kernels (`encode/kernels/{neon,x86,avx2,avx512}.rs`, `encode/masks.rs`) | 41 | 0 |
| Choice of an encoder kernel (`encode/{coding,fdct,picture,quant,samples,tally,trellis}.rs`, `encode/picture/speed.rs`) | 20 | 0 |
| Adaptive quantization (`encode/adaptive.rs`) | 3 | 0 |
| **All** | **275** | **65** |

## What kinds, and what checks each

**Vector kernels of the decoder.** Intrinsics from `core::arch`. A kernel may run only on a CPU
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
- `cargo xtask ci test-levels` runs all tests with the crate held to each CPU
  level: portable, SSE2, SSE4.1, AVX2 and AVX-512, or portable and NEON.
- AddressSanitizer sees every load and store.

**Vector kernels of the encoder.** Those with NEON and SSE2 run on every CPU of
their architectures, unless a build that tests a level is held to the portable
one, and those with AVX2 or AVX-512 after asking the CPU for every
feature they are compiled for. `Avx2::get` and `Avx512::get` in
`encode/kernels/` ask `cpu.rs`, as the decoder does, and give a value without
which their kernels cannot be called. Loads and stores go through pointers of
arrays or of slices whose length has just been checked; the transform reads the
eight rows of a block from the samples of a row of blocks, whose length is
checked for the last of them. The trellis, the entropy coder and the walk over
the blocks have no intrinsics for AVX2 but are compiled a second time with it and
with BMI, which needs the same question. The entropy coder and the walk over the
blocks are compiled a third time for AVX-512. What that level brings is in
[measurements.md](measurements.md#avx-512).

- Tests give the kernels and the portable code the same input, noise and the
  extremes, and compare. A kernel the CPU has no features for is left out.
- `cargo xtask ci test-levels` runs the encoder's tests at each level too. At
  the levels between the portable one and AVX2 they use SSE2.
- `tests/encode_pinned.rs` holds the bytes of the files to recorded hashes, on
  every architecture.
- AddressSanitizer sees every load and store.

**Portable code compiled for AVX2.** `encode/adaptive.rs` compiles three of its
functions a second time with the feature. The only `unsafe` is the call, which
needs a CPU that has AVX2. They hold no intrinsics and no pointers.

- `Kernels::best` asks the CPU before it hands them out.
- A test gives both versions the same rows and compares every bit.

**An empty line of assembly.** `encode/kernels/neon.rs` passes two registers of
constants through an `asm!` with no instructions, so that the compiler keeps
them in those two instead of making one for each constant.

- It says that it touches no memory, stack or flags, and there is nothing in it
  that could.

**Pack instructions as assembly.** `encode/kernels/x86.rs` has four AVX2
instructions, `vpackssdw`, `vpackusdw`, `vpacksswb` and `vpackuswb`, as `asm!`
of one line each. The compiler takes the intrinsics for them apart.

- Each reads two registers and writes a third, and says that it touches no
  memory, stack or flags.
- The tests of the kernels that use them.

**Arrays taken as registers.** Two `transmute` calls in a test of
`unsafe_utils_neon.rs`, and one for a constant in `encode/kernels/avx512.rs`. The
compiler checks that the sizes are equal.

Reading the input, entropy decoding and everything else is safe code.

## The lanes

| Command | What runs | What it does not see |
| --- | --- | --- |
| `cargo xtask ci miri` | tests of the reader and the options, the decoder's threads, and small pictures decoded, encoded and passed on by rows, all held to the portable level | vector kernels |
| `cargo xtask ci asan` | all tests, on x86-64 and on AArch64 | |
| `cargo xtask ci fuzz` | builds the fuzz targets, which run with AddressSanitizer | |

They use the nightly compiler that `fuzz/rust-toolchain.toml` names, which rustup
has to have. In the fuzz targets, as in the unit tests, the smallest picture is
divided among threads when several are asked for.
