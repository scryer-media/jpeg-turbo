Copyright (c) zune-image developers

Licensed under the Apache License, Version 2.0
<LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0>, the MIT license
<LICENSE-MIT or http://opensource.org/licenses/MIT>, or the Zlib license
<LICENSE-ZLIB or http://opensource.org/licenses/Zlib>, at your option.

All files in the project carrying such notice may not be copied, modified, or
distributed except according to those terms.

These files are ported from other projects and keep their terms. Each carries
the notice it came with and lists what was changed. This software is based in
part on the work of the Independent JPEG Group.

From libjpeg-turbo, commit `a09e1684e478`, by way of zune-jpeg:

- `src/smoothing.rs`, under the IJG licence, [LICENSE-IJG](LICENSE-IJG).
- `src/idct/neon_islow.rs` and `src/color_convert/neon_ycc.rs`, under the zlib
  licence.

From libjpeg-turbo, commit `a09e1684e478`, or mozjpeg, commit `08265790774c`,
under the IJG licence, [README.ijg](README.ijg):

- In `src/encode/`: `deringing.rs`, `entropy.rs`, `fdct.rs`, `huffman.rs`,
  `quant.rs`, `samples.rs`, `scans.rs`, `trellis.rs`, `kernels/neon.rs` and
  `kernels/x86.rs`.

From jpegli, commit `c7d342c25d35`, under the 3-clause BSD licence,
[LICENSE-BSD-3-Clause](LICENSE-BSD-3-Clause):

- In `src/encode/`: `adaptive.rs` and `jpegli.rs`.
