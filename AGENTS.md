# Agent and contributor rules for jpeg-turbo

These rules apply to every automated agent and every human contributor.

## What this repository is

`jpeg-turbo` decodes and encodes JPEG still pictures. It is a fork of
`zune-jpeg`, from [zune-image](https://github.com/etemesi254/zune-image) by
Caleb Etemesi and contributors, `MIT OR Apache-2.0 OR Zlib`:

- `zune-jpeg` is taken at `31d81fed`, the commit version 0.5.15 was published
  from.
- The parts of `zune-core` it needs are taken at `e9eb0002`, the commit
  version 0.5.4 was published from.
- The work on both up to `4863e620` is merged.

It is a hard fork: it is not rebased onto zune-image, nothing is sent back,
and the code diverges for good. The history is kept, so `git log --follow` and
`git blame` still name the original authors.

The project is not made by the
[libjpeg-turbo](https://github.com/libjpeg-turbo/libjpeg-turbo) project. Three
files of the decoder hold code from it, and parts of the encoder are ported from
it, from mozjpeg and from jpegli. `COPYRIGHT.md` names the files.

## Layout

- `src/` is the crate. `src/bytestream/`, `src/colorspace.rs`,
  `src/options.rs` and `src/log.rs` come from `zune-core`.
- `src/mcu.rs` decodes baseline images, `src/mcu_prog.rs` progressive ones,
  and `src/mcu_prog_band.rs` progressive ones in bands. `src/sink.rs` takes
  the rows. `src/transform.rs` and `src/rows.rs` make samples and rows of
  coefficients, and `src/threads.rs` divides that among threads.
  `src/scaled.rs` decodes at a reduced size, and `src/plan.rs` says what memory
  a decode by rows takes.
- `src/idct/`, `src/color_convert/` and `src/upsampler/` hold the portable code
  and the vector kernels. `src/cpu.rs` asks which of them, and of the encoder's,
  the CPU can run.
- `src/encode.rs` is the public side of the encoder, and `src/encode/` the rest.
  `picture.rs` there takes rows to a file.
- `fuzz/` holds the fuzz targets, `tools/same-pixels/` compares two versions of
  the decoder, `tools/oracle/` compares it with libjpeg-turbo, and
  `tools/bench/` measures both. Each is a workspace of its own.
- `xtask/` holds the repository tasks. `docs/` holds written summaries.

## Divergence rules

1. **Every change is ours to make.** There is no upstream to confine a diff
   for. Change what the work needs, where it lives.
2. **Bugs are fixed here.** A bug inherited from zune-jpeg is a bug in this
   crate; it is fixed and released here.
3. **Keep the `## Fork` section of `CHANGELOG.md` honest.** It records how
   this crate differs from the commits it was taken at. A change that adds to
   that difference is noted there in the same commit.
4. **A removal is complete.** Code goes with its tests, tables, kernels and
   options. No stub, no dead flag, no commented-out block.

## Licence and provenance

The crate is `MIT OR Apache-2.0 OR Zlib`, like the code it was taken from, and
so is what is written here. The ported files that `COPYRIGHT.md` names are under
the IJG, zlib and 3-clause BSD licences.

- **Named sources only.** Code comes from zune-image at the commits above,
  from a later commit of it that the change names, or is written here. The
  JPEG, JFIF and Exif specifications may be read freely.
- **Never from a copyleft, weak-copyleft or commercial implementation.** No
  code, table or structure is taken from an MPL, LGPL, GPL, AGPL or
  commercially licensed JPEG implementation, and none is opened as a reference
  while writing code here. A change that cannot show where its code came from
  is not merged.
- **Ported encoder code.** In `src/encode/`, `deringing.rs`, `entropy.rs`,
  `fdct.rs`, `huffman.rs`, `quant.rs`, `samples.rs`, `scans.rs` and
  `trellis.rs` are ported from libjpeg-turbo at `a09e1684e478` or mozjpeg at
  `08265790774c`, under the IJG licence in `README.ijg`. So is the transform
  in `kernels/neon.rs` and `kernels/x86.rs`. Each names the files
  it comes from, keeps their copyright lines, and lists what was changed. Code
  written here for other purposes does not go into them, and theirs does not
  leave them. Do not edit `README.ijg`.
- **Code from jpegli.** In `src/encode/`, `adaptive.rs` and `jpegli.rs` are
  ported from [jpegli](https://github.com/google/jpegli) at `c7d342c25d35`,
  under the 3-clause BSD licence in `LICENSE-BSD-3-Clause`. The same rules hold
  for them, and no code under the IJG licence goes into them.
  `LICENSE-BSD-3-Clause` is jpegli's own file; do not edit it.
- **Another source is a decision about the licence.** Other code from
  libjpeg-turbo, mozjpeg or libjpeg is under other terms than this crate. It is
  not added without the maintainer's decision, a licence file and a header that
  names the file and the commit, keeps the notice and lists the changes. It
  stays in files of its own.
- New dependencies must be MIT, Apache-2.0, BSD, ISC, Zlib or Unicode
  licensed. Anything else is refused. The crate has none now.

## Codec rules

- **Reducing or moving code does not change the result.** Such a change leaves
  every pixel and every error as it was. `tools/same-pixels` checks that on a
  folder of files. A change that is meant to alter output is made separately,
  and says what it alters.
- **A complete file decodes to what libjpeg-turbo gives by default**, sample
  for sample: accurate integer inverse transform, smooth upsampling.
- `decode_rows` hands out the bytes `decode_into` writes, for every image,
  colour space and option.
- `RowEncoder` gives the file the one-shot functions give, for any grouping of
  the rows and any number of threads.
- The encoder's choices do not depend on the processor: no fused multiply-add
  and no `libm` function decides a level.
- The portable Rust path is complete on its own. Vector code is selected at
  run time and checked against the portable path on the same inputs.
- The published crate links no C.
- Thread counts default to one. The consumer asks for more.
- A claim about speed or memory comes with a measurement on a named corpus.
  Raw results stay outside the repository; summaries go in `docs/`.

## Reading hostile images

- **No allocation and no unit of work is sized by a header field without a
  limit check first.** Every number in a JPEG file is attacker-chosen: the
  picture size, sampling factors, segment lengths, Huffman code counts,
  restart intervals, the number of scans. Before anything is reserved, walked
  or decoded from one, it is bounded by the bytes the file actually has and by
  the decoder's limits.
- No input panics, hangs or reads out of bounds. A crafted file that does is
  a security bug; it gets a regression test and, where it fits, a fuzz seed.
- Limits never change what a well-formed image decodes to.

## Unsafe code

`unsafe` is for vector kernels, which [docs/unsafe.md](docs/unsafe.md) counts.
Each
`unsafe` block written or changed here carries a written safety argument. A change that adds or removes
a block updates the counts in that file. `cargo xtask ci miri` runs in CI on
every push, and `cargo xtask ci asan` every night and on request, in its own
workflow. Do not suppress a failure in one of those lanes.

## Repository hygiene

- Commits are SSH-signed. Never pass `--no-gpg-sign`.
- Never run destructive git working-tree operations (`checkout --`,
  `restore`, `reset --hard`, `clean`, `stash`) in a shared checkout.
- Branch names use gitflow prefixes: `feature/…`, `bugfix/…`, `hotfix/…`.
- Do not push. The maintainer pushes. Never push a tag fetched from
  zune-image: this repository's tags are its own releases.
- The pre-commit hook (`.githooks/pre-commit`) rejects home paths, the local
  username and secrets. Keep it enabled: `git config core.hooksPath .githooks`.
- Images are tracked only under `tests/`, and `tests/CREDITS.md` records
  where each came from and that it may be redistributed.
- `cargo xtask ci fmt clippy docs msrv test` must pass before a commit is
  proposed; `cargo xtask ci` lists every check CI runs, and CI runs them
  through the same command.
- Any change to the `jpeg-turbo` crate's code bumps its version, `Cargo.lock`
  and `CHANGELOG.md` in the same change, once 0.1.0 is released.
- Use `cargo nextest run --no-fail-fast` for test sweeps. Install
  `cargo-nextest` 0.9.143 as in CI. Run doctests separately with
  `cargo test --doc`.
- Keep raw benchmark data, machine-readable reports and profiling bundles
  outside the repository. Commit Markdown summaries and source identities.
