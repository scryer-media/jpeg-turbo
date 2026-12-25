Copyright (c) zune-image developers

Licensed under the Apache License, Version 2.0
<LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0>, the MIT license
<LICENSE-MIT or http://opensource.org/licenses/MIT>, or the Zlib license
<LICENSE-ZLIB or http://opensource.org/licenses/Zlib>, at your option.

All files in the project carrying such notice may not be copied, modified, or
distributed except according to those terms.

Three files are altered from libjpeg-turbo, commit `a09e1684e478`, by way of
zune-jpeg, and keep its terms. Each carries the notice it came with and lists
what was changed:

- `src/smoothing.rs`, under the IJG licence, [LICENSE-IJG](LICENSE-IJG). This
  software is based in part on the work of the Independent JPEG Group.
- `src/idct/neon_islow.rs` and `src/color_convert/neon_ycc.rs`, under the zlib
  licence.
