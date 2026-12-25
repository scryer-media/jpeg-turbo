# Contributing

Thanks for looking. A few things before you open a pull request:

- Read [AGENTS.md](../AGENTS.md); the fork rules there apply to humans too.
- This is a hard **fork** of `zune-jpeg`, from
  [zune-image](https://github.com/etemesi254/zune-image). It is not rebased
  onto it and nothing is sent back, so a fix lands here on its own terms.
- Code comes from the projects named in "Licence and provenance" in
  [AGENTS.md](../AGENTS.md), or from you. Never from a copyleft,
  weak-copyleft or commercially licensed implementation. By contributing you
  license your work as `MIT OR Apache-2.0 OR Zlib`.
- Run the checks listed under "Repository hygiene" in
  [AGENTS.md](../AGENTS.md) locally. The build needs Rust and nothing else.
- Record every divergence from `zune-jpeg` in the "Fork" section of
  [CHANGELOG.md](../CHANGELOG.md), in the same change.
- Enable the hooks once per clone: `git config core.hooksPath .githooks`.

Install the test runner with `cargo install cargo-nextest --locked --version 0.9.143`.
Nextest runs unit and integration tests; Cargo runs doctests.
