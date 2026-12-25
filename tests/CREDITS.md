# Test images

Every image in this directory, where it comes from, and the terms it is under.
An image whose terms are not known is not added.

## `images/`

From the test images of [zune-image](https://github.com/etemesi254/zune-image),
under that project's `MIT OR Apache-2.0 OR Zlib`. Each is a generated pattern.

| File | Added by | Commit |
| --- | --- | --- |
| `non_interleaved_420_64x64.jpg` | Lilith River | `a4a518b4` |
| `non_interleaved_422_64x64.jpg` | Lilith River | `a4a518b4` |
| `non_interleaved_440_64x64.jpg` | Lilith River | `a4a518b4` |
| `non_interleaved_444_64x64.jpg` | Lilith River | `a4a518b4` |
| `tiny_non_interleaved_444.jpg` | Lilith River | `a4a518b4` |
| `non_interleaved_422_65x65.jpg` | Patrick Barron | `9fd97ddb` |
| `fancy_narrow_420_2x3.jpg` | Sergio Gonzalez Martin | `b077e9ba` |
| `fancy_narrow_420_4x67.jpg`, `fancy_narrow_420_4x67.rgb` | Sergio Gonzalez Martin | `b077e9ba` |
| `fancy_narrow_422_4x3.jpg` | Sergio Gonzalez Martin | `b077e9ba` |
| `progressive_422_65x67.jpg` | Sergio Gonzalez Martin | `fb9fc04f` |
| `progressive_444_65x67.jpg` | Sergio Gonzalez Martin | `fb9fc04f` |
| `progressive_440_65x65.jpg` | yuxi-liu-wired | `393425a6` |
| `progressive_restart_420.jpg` | Sergio Gonzalez Martin | `a61dae59` |
| `restart_cross_row_128x128.jpg` | Sergio Gonzalez Martin | `d133c8e4` |
| `noninterleaved-dc-table-1-17x19.jpg` | Yonghye Kwon | `50974519` |
| `noninterleaved-dc-table-2-83x59.jpg` | Yonghye Kwon | `50974519` |
| `noninterleaved-dc-table-3-160x120.jpg` | Yonghye Kwon | `50974519` |
| `non_interleaved_luma_last_88x88.jpg` | Sergio Gonzalez Martin | `88f5b1d2` |
| `non_interleaved_marker_read_ahead_88x88.jpg` | Sergio Gonzalez Martin | `90b6bbca` |
| `restart_non_interleaved_422_333x257.jpg` | 1ttyb1tty | `ab211bb1` |
| `scan_after_complete_scan.jpg` | yuxi-liu-wired | `590214e4` |
| `h_sampled_unused_component.jpg` | yuxi-liu-wired | `24a891ae` |
| `issue_482_mixed_sampling.jpg`, `issue_482_mixed_sampling.rgb` | Sergio Gonzalez Martin | `d94b25ad` |
| `baseline_non_interleaved.jpg` | Josh Nohle | `0346b875` |
| `early_eoi_444.jpg` | Sergio Gonzalez Martin | `eb2ffebd` |
| `dnl_read_ahead.jpg` | Sergio Gonzalez Martin | `bfb334d8` |

## `truncation/`

Made for this crate by `truncation/make.bash`: a generated pattern, encoded
with libjpeg-turbo's `cjpeg` in each layout. Under the licence of the crate.

## `generated/`

Made for this crate by `generated/make.bash`: a generated pattern, encoded with
libjpeg-turbo's `cjpeg`, and ImageMagick for the files with four components.
Under the licence of the crate.

The tests that need metadata put it into one of these images themselves.
