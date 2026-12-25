# Unsafe code

What kinds of `unsafe` code there are, where, how many, and what checks each.

## How many

Counted in the source text of `src/`, comments left out, tests and the code of
every architecture included. "Blocks" are `unsafe {` and "functions" are
`unsafe fn`. There is no `unsafe impl`.

| Where | Blocks | Functions |
| --- | --: | --: |
| x86 kernels (`idct/{sse2,avx2}.rs`, `color_convert/{x86,avx}.rs`, `upsampler/avx2.rs`, `unsafe_utils_avx2.rs`) | 35 | 44 |
| AArch64 kernels (`idct/neon.rs`, `color_convert/neon64.rs`, `upsampler/neon.rs`, `unsafe_utils_neon.rs`) | 33 | 21 |
| Loads and stores of samples (`sample.rs`) | 8 | 12 |
| Choice of a kernel (`idct.rs`, `upsampler.rs`) | 21 | 1 |
| Adaptive quantization (`encode/adaptive.rs`) | 3 | 0 |
| Entropy decoding (`bitstream.rs`, `mcu.rs`, `mcu_prog.rs`) | 8 | 0 |
| Encoder kernels (`encode/kernels/{neon,x86,avx2,avx512}.rs`, `encode/masks.rs`) | 43 | 0 |
| Choice of an encoder kernel (`encode/{fdct,picture,quant,samples,tally,trellis}.rs`, `encode/picture/speed.rs`) | 15 | 0 |
| **All** | **166** | **78** |

## What kinds, and what checks each

**Vector kernels.** Intrinsics from `core::arch`. A kernel may run only on a CPU
that has its features, and loads and stores through pointers. A kernel is
reached through `DecoderOptions::use_sse2`, `use_sse41`, `use_avx2` and
`use_neon`, which ask the CPU. Those in `bitstream.rs` use NEON on AArch64 and SSE2 on x86-64,
which every such CPU has.

- Tests give the kernels and the portable code the same input and compare.
- `tests/pixels.rs` decodes every test image with and without vector code and
  compares both with recorded values.
- AddressSanitizer sees every load and store.

**Vector kernels of the encoder.** Those with NEON and SSE2 run on every CPU of
their architectures, those with AVX2 or AVX-512 after asking the CPU for every
feature they are compiled for. `Avx2::get` and `Avx512::get` in
`encode/kernels/` ask, and give a value without which their kernels cannot be
called. Loads and stores go
through pointers of arrays or of slices whose length has just been checked; the
transform reads the eight rows of a block from the samples of a row of blocks,
whose length is checked for the last of them. The
trellis, the entropy coder and the walk over the blocks have no intrinsics for
AVX2 but are compiled a second time with it and with BMI, which needs the same
question. The entropy coder and the walk over the blocks are compiled a third time
for AVX-512.

- Tests give the kernels and the portable code the same input, noise and the
  extremes, and compare. A kernel the CPU has no features for is left out.
- `cargo xtask ci test-levels` runs the encoder's tests once for each level the
  CPU has.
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
them in those two instead of making one for each constant. `avx512.rs` does it
with the rows of a block, so that the compiler does not join their shuffles to
slower ones.

- It says that it touches no memory, stack or flags, and there is nothing in it
  that could.

**Pack instructions as assembly.** `encode/kernels/x86.rs` has four AVX2
instructions, `vpackssdw`, `vpackusdw`, `vpacksswb` and `vpackuswb`, as `asm!`
of one line each. The compiler takes the intrinsics for them apart.

- Each reads two registers and writes a third, and says that it touches no
  memory, stack or flags.
- The tests of the kernels that use them.

**Direct reads of the input.** `bitstream.rs` takes the bytes of the input that
are in memory as a slice, by its pointer and length, while the reader is not
otherwise used.

- Tests decode every image with and without it, and cut short at many places.
- Miri and AddressSanitizer.

**A block of coefficients read as `u64`.** `class_from_coeffs` in `mcu_prog.rs`
reads the 128 bytes of a block as 16 unaligned numbers.

- The size of the block is part of its type.

**Arrays taken as registers.** Two `transmute` calls in a test of
`unsafe_utils_neon.rs`, and one for a constant in `encode/kernels/avx512.rs`. The compiler checks that the sizes are equal.

## The lanes

| Command | What runs | What it does not see |
| --- | --- | --- |
| `cargo xtask ci miri` | tests of the reader and the options, and three small pictures decoded without vector code | vector kernels, direct reads of the input |
| `cargo xtask ci asan` | all tests, on x86-64 and on AArch64 | |
| `cargo xtask ci fuzz` | builds the fuzz target, which runs with AddressSanitizer | |

They use the nightly compiler that `fuzz/rust-toolchain.toml` names.
