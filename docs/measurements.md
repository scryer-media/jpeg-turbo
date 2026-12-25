# Measurements

This crate beside libjpeg-turbo, mozjpeg and jpegli.

- Everything but the last section was measured on one state of the code, the Git
  tree `c719544cee7d`.
- libjpeg-turbo `a09e1684e478`, mozjpeg `08265790774c`, jpegli `c7d342c25d35`, built
  for release with their vector code and called through their libjpeg interface in
  the process that measures.
- Machine: Apple M5 Max, 18 cores, macOS 27.2.1, one thread unless it says
  otherwise. Other work gave it a load average of 14 to 25 meanwhile, so speed is
  in CPU cycles, the fewest of 9 or 11 rounds in which the programs take turns,
  with the instructions beside them. Cycles are of all threads together.
  Milliseconds are the shortest of the same rounds and only an indication.
- Pictures: 24 posters and 24 backdrops of films and series, JPEG files of 500x750
  to 3840x2160 as a media server gets them.
- Memory is the most heap memory at one time, in the bytes asked for. The file
  that is read and the caller's own pixels are not in it.

## Summary

| | This crate | Best of the others |
| --- | --- | --- |
| Decoding speed, one thread | 1.3 times as fast for baseline files, 1.4 to 1.5 for progressive ones | libjpeg-turbo |
| Decoding, two threads, elapsed time | 1.8 and 1.6 times as fast | libjpeg-turbo, which has one thread |
| Decoding baseline files at half size | **no faster**, and slower in 4:4:4 | libjpeg-turbo |
| Decoding memory, 3840x2160 | baseline 0.14 MiB, **0.25 by rows**; progressive 24.0 MiB | libjpeg-turbo: 0.14 and 23.9 MiB |
| The same, progressive in bands | 1.5 MiB, but **14 to 16 % more cycles** | libjpeg-turbo: 23.9 MiB |
| File size at equal quality, `Best` | the same to 8 % smaller | jpegli, progressive |
| Encoding speed, smallest files | `Best` takes **1.42 to 1.79 times** the cycles | jpegli, progressive |
| Encoding speed, fastest | `Fastest` takes 0.84 to 0.96 times the cycles, for files 1 to 19 % smaller | libjpeg-turbo, baseline |
| Encoding memory, progressive | 0.26 to 0.69 bytes per pixel | libjpeg-turbo: 3.2 to 3.4 |
| Encoding memory, baseline, written out | **0.03 to 0.05** bytes per pixel | libjpeg-turbo: 0.01 to 0.02 |

Two more limits: `EncodeOptions::memory_estimate` is 4 to 34 times what
a photograph takes when the file is held, and AVX-512 makes whole encodes at most
5 % faster than AVX2.

## Samples

`identical` is the same samples in the whole picture as libjpeg-turbo gives by
default, with the slow integer transform and smooth upsampling. Files
libjpeg-turbo warns of are left out.

| Files | Compared | Identical | Refused here |
| --- | --: | --: | --: |
| `tests/images` and `tests/truncation` | 40 | 40 | 0 |
| Generated: 9 sizes, 6 common samplings and rarer ones, 3 codings, restarts | 2070 | 2070 | 0 |
| zune-image's test images | 37 | 37 | 0 |
| The posters and backdrops | 48 | 48 | 0 |

The numbers are the same for decoding the whole picture, by rows, and by rows with
progressive files in bands. `tools/oracle` makes the comparison.

## Decoding speed

The files as they are, most baseline ones in 4:2:2 and most progressive ones in
4:2:0. The numbers are sums over the files of a row; `Instructions` is this crate's
number divided by libjpeg-turbo's. `whole` fills a buffer of the caller, `rows`
hands rows out as they are ready, and `in bands` also decodes a progressive file a
band at a time, which reads the file several times. libjpeg-turbo has no such mode
and is timed by rows there.

| Pictures | Output | libjpeg-turbo, Mcycles | 1 thread, Mcycles | Times as fast | Instructions | libjpeg-turbo, ms | 1 thread, ms | 2 threads, ms |
| --- | --- | --: | --: | --: | --: | --: | --: | --: |
| 19 posters, baseline | whole, RGB | 697 | 528 | 1.32 | 0.98 | 168 | 128 | 92 |
| 19 posters, baseline | rows, RGB | 690 | 528 | 1.31 | 0.99 | 166 | 127 | 88 |
| 19 posters, baseline | whole, RGBA | 698 | 535 | 1.30 | 0.98 | 168 | 129 | 88 |
| 18 backdrops, baseline | whole, RGB | 760 | 584 | 1.30 | 0.98 | 192 | 147 | 108 |
| 18 backdrops, baseline | rows, RGB | 750 | 583 | 1.29 | 0.99 | 190 | 146 | 114 |
| 18 backdrops, baseline | whole, RGBA | 761 | 589 | 1.29 | 0.98 | 193 | 150 | 106 |
| 5 posters, progressive | whole, RGB | 267 | 185 | 1.45 | 0.80 | 64 | 44 | 40 |
| 5 posters, progressive | rows, RGB | 266 | 184 | 1.44 | 0.80 | 63 | 44 | 40 |
| 5 posters, progressive | whole, RGBA | 270 | 185 | 1.46 | 0.81 | 64 | 44 | 40 |
| 5 posters, progressive | rows, in bands | 266 | 303 | 0.88 | 1.22 | 63 | 72 | 64 |
| 6 backdrops, progressive | whole, RGB | 924 | 631 | 1.46 | 0.92 | 231 | 156 | 148 |
| 6 backdrops, progressive | rows, RGB | 922 | 629 | 1.47 | 0.92 | 229 | 154 | 147 |
| 6 backdrops, progressive | whole, RGBA | 926 | 635 | 1.46 | 0.92 | 229 | 157 | 145 |
| 6 backdrops, progressive | rows, in bands | 922 | 1072 | 0.86 | 1.43 | 229 | 263 | 242 |

## Decoding to a smaller size

With `Still::with_scale`, and `scale_denom` of libjpeg-turbo, on one thread into
a whole picture.

| Pictures | Size | libjpeg-turbo, Mcycles | This crate, Mcycles | Times as fast | Instructions |
| --- | --: | --: | --: | --: | --: |
| Posters, baseline | 1/2 | 553 | 557 | 0.99 | 1.58 |
| Posters, baseline | 1/4 | 501 | 446 | 1.12 | 1.31 |
| Posters, baseline | 1/8 | 463 | 348 | 1.33 | 1.25 |
| Backdrops, baseline | 1/2 | 592 | 606 | 0.98 | 1.65 |
| Backdrops, baseline | 1/4 | 524 | 475 | 1.10 | 1.34 |
| Backdrops, baseline | 1/8 | 483 | 354 | 1.37 | 1.23 |
| Posters, progressive | 1/2 | 244 | 171 | 1.43 | 0.87 |
| Posters, progressive | 1/4 | 236 | 163 | 1.45 | 0.88 |
| Posters, progressive | 1/8 | 231 | 151 | 1.53 | 0.80 |
| Backdrops, progressive | 1/2 | 874 | 596 | 1.47 | 0.98 |
| Backdrops, progressive | 1/4 | 852 | 573 | 1.49 | 0.99 |
| Backdrops, progressive | 1/8 | 849 | 547 | 1.55 | 0.93 |

At half size this crate runs about 1.6 times the instructions of libjpeg-turbo for
baseline files. The one baseline file in 4:4:4 takes 1.6 times the cycles of
libjpeg-turbo at 1/2, 1.2 times at 1/4 and 1.1 times at 1/8.

## Decoding memory

In KiB, for a poster and a backdrop written as 4:2:0 files at quality 80.
libjpeg-turbo takes the same by rows and whole.

| Picture | Size | libjpeg-turbo | whole | rows | rows, in bands |
| --- | --: | --: | --: | --: | --: |
| 2000x3000 baseline | full | 88 | 88 | 147 | - |
| 2000x3000 baseline | 1/2 | 44 | 66 | 93 | - |
| 2000x3000 baseline | 1/4 | 26 | 44 | 52 | - |
| 2000x3000 baseline | 1/8 | 21 | 38 | 40 | - |
| 3840x2160 baseline | full | 147 | 139 | 251 | - |
| 3840x2160 baseline | 1/2 | 65 | 96 | 147 | - |
| 3840x2160 baseline | 1/4 | 31 | 54 | 68 | - |
| 3840x2160 baseline | 1/8 | 23 | 41 | 45 | - |
| 2000x3000 progressive | full | 17 718 | 17 835 | 17 894 | 1 153 |
| 2000x3000 progressive | 1/2 | 17 668 | 17 813 | 17 839 | 1 154 |
| 2000x3000 progressive | 1/4 | 17 650 | 17 791 | 17 798 | 1 154 |
| 2000x3000 progressive | 1/8 | 17 645 | 17 787 | 17 787 | 1 154 |
| 3840x2160 progressive | full | 24 446 | 24 612 | 24 725 | 1 571 |
| 3840x2160 progressive | 1/2 | 24 364 | 24 570 | 24 620 | 1 571 |
| 3840x2160 progressive | 1/4 | 24 330 | 24 527 | 24 542 | 1 571 |
| 3840x2160 progressive | 1/8 | 24 322 | 24 515 | 24 519 | 1 571 |

A progressive file takes no less at a smaller size, because all of its coefficients
are held either way; only bands save them. With two threads, at full size:

| Picture, 2 threads | whole | rows | rows, in bands |
| --- | --: | --: | --: |
| 2000x3000 baseline | 639 | 1 014 | - |
| 3840x2160 baseline | 1 189 | 1 908 | - |
| 2000x3000 progressive | 18 008 | 18 383 | 1 153 |
| 3840x2160 progressive | 24 936 | 25 656 | 2 105 |

## File size

At equal SSIMULACRA 2, libjpeg-turbo progressive in 4:2:0 being 100: the geometric
mean over the pictures that reach the value with every encoder, whose number is in
brackets. The pictures were decoded, and scaled down with a Lanczos filter where a
size is given. The qualities next to the value are at most 4 apart, and the size
between them is interpolated.

The encoders have their defaults, but for the subsampling. libjpeg-turbo's baseline
files have the standard Huffman tables, and `optimized` ones their own. mozjpeg is
as `cjpeg` runs it, progressive with a trellis and a scan search, and jpegli as
`cjpegli` runs it.

Posters, 500 wide:

| Encoder | 60 (22) | 70 (24) | 80 (23) | 85 (20) |
| --- | --: | --: | --: | --: |
| `Best`, 4:2:0 | **83.7** | **83.9** | **86.8** | **89.4** |
| `Balanced`, 4:2:0 | 84.8 | 84.7 | 88.0 | 91.0 |
| `Fast`, 4:2:0 | 89.5 | 88.5 | 90.1 | 92.4 |
| `Fastest`, 4:2:0 | 95.8 | 95.3 | 95.4 | 97.2 |
| libjpeg-turbo baseline, 4:2:0 | 104.7 | 105.7 | 107.0 | 108.6 |
| libjpeg-turbo baseline, optimized, 4:2:0 | 100.9 | 102.4 | 104.4 | 105.6 |
| libjpeg-turbo progressive, 4:2:0 | 100.0 | 100.0 | 100.0 | 100.0 |
| mozjpeg, 4:2:0 | 87.5 | 89.3 | 95.5 | 101.9 |
| jpegli baseline, 4:2:0 | 91.2 | 92.8 | 97.1 | 101.2 |
| jpegli progressive, 4:2:0 | 89.6 | 90.0 | 93.6 | 97.0 |
| `Best`, 4:4:4 | **90.9** | **87.4** | **85.3** | **84.7** |
| `Balanced`, 4:4:4 | 92.0 | 88.2 | 86.3 | 86.1 |
| `Fast`, 4:4:4 | 99.6 | 93.6 | 90.5 | 89.1 |
| `Fastest`, 4:4:4 | 111.9 | 104.5 | 97.4 | 94.6 |
| libjpeg-turbo baseline, 4:4:4 | 113.1 | 110.4 | 106.1 | 105.3 |
| libjpeg-turbo baseline, optimized, 4:4:4 | 105.0 | 104.4 | 102.7 | 102.2 |
| libjpeg-turbo progressive, 4:4:4 | 106.0 | 103.8 | 100.2 | 98.7 |
| mozjpeg, 4:4:4 | 100.9 | 101.6 | 104.4 | 106.9 |
| jpegli baseline, 4:4:4 | 97.8 | 96.8 | 95.1 | 95.9 |
| jpegli progressive, 4:4:4 | 94.9 | 93.3 | 91.8 | 92.3 |

Backdrops, 1280x720:

| Encoder | 60 (24) | 70 (24) | 80 (24) | 85 (22) |
| --- | --: | --: | --: | --: |
| `Best`, 4:2:0 | **81.3** | **80.9** | **84.6** | **86.5** |
| `Balanced`, 4:2:0 | 82.7 | 82.2 | 86.1 | 88.6 |
| `Fast`, 4:2:0 | 88.9 | 86.8 | 89.5 | 91.7 |
| `Fastest`, 4:2:0 | 97.2 | 92.6 | 93.8 | 96.1 |
| libjpeg-turbo baseline, 4:2:0 | 107.0 | 105.3 | 105.9 | 106.9 |
| libjpeg-turbo baseline, optimized, 4:2:0 | 100.4 | 101.7 | 103.9 | 105.1 |
| libjpeg-turbo progressive, 4:2:0 | 100.0 | 100.0 | 100.0 | 100.0 |
| mozjpeg, 4:2:0 | 85.2 | 87.2 | 92.4 | 95.9 |
| jpegli baseline, 4:2:0 | 86.7 | 87.5 | 92.9 | 96.6 |
| jpegli progressive, 4:2:0 | 84.8 | 85.3 | 90.0 | 92.8 |
| `Best`, 4:4:4 | **91.4** | **86.9** | **84.5** | **85.3** |
| `Balanced`, 4:4:4 | 93.0 | 88.2 | 85.9 | 87.3 |
| `Fast`, 4:4:4 | 101.1 | 94.5 | 91.7 | 92.3 |
| `Fastest`, 4:4:4 | 119.3 | 106.4 | 98.4 | 97.9 |
| libjpeg-turbo baseline, 4:4:4 | 123.0 | 115.6 | 107.3 | 105.6 |
| libjpeg-turbo baseline, optimized, 4:4:4 | 109.8 | 108.0 | 104.0 | 103.5 |
| libjpeg-turbo progressive, 4:4:4 | 111.1 | 107.9 | 102.0 | 100.2 |
| mozjpeg, 4:4:4 | 100.7 | 103.0 | 104.8 | 106.5 |
| jpegli baseline, 4:4:4 | 97.2 | 94.0 | 93.0 | 94.9 |
| jpegli progressive, 4:4:4 | 92.2 | 90.3 | 90.0 | 91.5 |

Six posters of 2000x3000 and six backdrops of 3840x2160, not scaled:

| Encoder | 60 (11) | 70 (12) | 80 (12) | 85 (12) |
| --- | --: | --: | --: | --: |
| `Best`, 4:2:0 | **72.9** | **70.3** | **82.5** | **92.2** |
| `Balanced`, 4:2:0 | 73.8 | 71.3 | 83.7 | 94.5 |
| `Fast`, 4:2:0 | 81.1 | 78.2 | 85.6 | 96.2 |
| `Fastest`, 4:2:0 | 93.7 | 91.6 | 96.3 | 105.9 |
| libjpeg-turbo baseline, 4:2:0 | 110.3 | 113.5 | 111.9 | 109.9 |
| libjpeg-turbo baseline, optimized, 4:2:0 | 101.5 | 102.6 | 103.8 | 104.0 |
| libjpeg-turbo progressive, 4:2:0 | 100.0 | 100.0 | 100.0 | 100.0 |
| mozjpeg, 4:2:0 | 78.9 | 80.9 | 94.3 | 105.9 |
| jpegli baseline, 4:2:0 | 76.9 | 76.6 | 89.6 | 99.6 |
| jpegli progressive, 4:2:0 | 74.4 | 73.1 | 85.8 | 94.9 |
| `Best`, 4:4:4 | **83.7** | **80.3** | **91.0** | **99.7** |
| `Balanced`, 4:4:4 | 84.9 | 81.5 | 92.5 | 102.3 |
| `Fast`, 4:4:4 | 93.9 | 89.2 | 96.7 | 105.2 |
| `Fastest`, 4:4:4 | 117.4 | 111.9 | 113.9 | 120.7 |
| libjpeg-turbo baseline, 4:4:4 | 124.4 | 130.6 | 130.9 | 128.7 |
| libjpeg-turbo baseline, optimized, 4:4:4 | 109.5 | 114.1 | 117.9 | 118.2 |
| libjpeg-turbo progressive, 4:4:4 | 109.7 | 113.2 | 115.2 | 115.3 |
| mozjpeg, 4:4:4 | 92.6 | 94.8 | 109.2 | 122.3 |
| jpegli baseline, 4:4:4 | 90.0 | 88.1 | 99.3 | 110.0 |
| jpegli progressive, 4:4:4 | 83.7 | 81.2 | 93.2 | 103.2 |

## Encoding speed

The same pictures at quality 80, as means of one picture. The qualities of the
encoders are not the same scale, so files of one row and another differ in size
and in quality.

| Encoder | 500 wide, Mcycles | Minstructions | 1280x720, Mcycles | Minstructions | full size, Mcycles | Minstructions | ms |
| --- | --: | --: | --: | --: | --: | --: | --: |
| `Best`, 4:2:0 | 23.1 | 88.6 | 49.6 | 185.0 | 305 | 1198 | 75 |
| `Balanced`, 4:2:0 | 14.4 | 59.5 | 30.6 | 122.7 | 200 | 840 | 49 |
| `Fast`, 4:2:0 | 4.2 | 19.9 | 9.1 | 42.0 | 65 | 294 | 16 |
| `Fastest`, 4:2:0 | 2.5 | 11.1 | 5.6 | 23.8 | 41 | 172 | 10 |
| libjpeg-turbo baseline, 4:2:0 | 2.6 | 9.9 | 6.0 | 22.8 | 45 | 174 | 11 |
| libjpeg-turbo baseline, optimized, 4:2:0 | 6.6 | 16.6 | 14.9 | 38.2 | 109 | 290 | 26 |
| libjpeg-turbo progressive, 4:2:0 | 15.3 | 55.6 | 34.4 | 126.9 | 239 | 948 | 59 |
| mozjpeg, 4:2:0 | 80.1 | 311.1 | 171.7 | 667.2 | 1166 | 4715 | 285 |
| jpegli baseline, 4:2:0 | 6.1 | 24.2 | 13.8 | 55.4 | 104 | 417 | 25 |
| jpegli progressive, 4:2:0 | 12.9 | 42.9 | 28.1 | 99.1 | 206 | 744 | 50 |
| `Best`, 4:4:4 | 30.3 | 118.5 | 65.4 | 253.6 | 428 | 1744 | 104 |
| `Balanced`, 4:4:4 | 19.7 | 82.3 | 42.3 | 176.1 | 276 | 1220 | 67 |
| `Fast`, 4:4:4 | 6.1 | 28.5 | 13.3 | 62.0 | 93 | 437 | 23 |
| `Fastest`, 4:4:4 | 3.6 | 16.4 | 8.2 | 36.7 | 59 | 269 | 15 |
| libjpeg-turbo baseline, 4:4:4 | 4.1 | 16.3 | 9.6 | 37.9 | 71 | 286 | 17 |
| libjpeg-turbo baseline, optimized, 4:4:4 | 10.1 | 28.2 | 23.3 | 65.6 | 168 | 496 | 41 |
| libjpeg-turbo progressive, 4:4:4 | 21.6 | 82.5 | 48.5 | 189.3 | 333 | 1397 | 82 |
| mozjpeg, 4:4:4 | 120.8 | 495.5 | 258.9 | 1079.8 | 1722 | 7650 | 424 |
| jpegli baseline, 4:4:4 | 7.5 | 32.1 | 17.4 | 74.7 | 131 | 565 | 32 |
| jpegli progressive, 4:4:4 | 17.8 | 67.6 | 40.4 | 159.3 | 302 | 1210 | 73 |

## Encoding memory

In bytes for each pixel, at quality 80, over three posters or backdrops of each
size. `held` returns the file, and `written` hands it out as it is made:
`encode_rgb8_into` here, a destination manager with the others. `rows` is
`RowWriter`. libjpeg-turbo, mozjpeg and jpegli take rows in every case.

| 4:2:0 | 500x750 | 2000x3000 | 3840x2160 |
| --- | --: | --: | --: |
| `Best`, held | 0.53 to 0.94 | 0.35 to 0.57 | 0.26 to 0.69 |
| `Best`, written | 0.53 to 0.93 | 0.29 to 0.52 | 0.22 to 0.62 |
| `Best`, rows | 1.8 | 1.6 | 1.6 |
| `Balanced`, held | 0.42 to 0.76 | 0.28 to 0.45 | 0.22 to 0.53 |
| `Balanced`, written | 0.42 to 0.66 | 0.24 to 0.35 | 0.22 to 0.41 |
| `Balanced`, rows | 1.8 | 1.6 | 1.6 |
| `Fast`, held | 0.41 to 0.86 | 0.33 to 0.51 | 0.24 to 0.58 |
| `Fast`, written | 0.33 to 0.62 | 0.26 to 0.38 | 0.21 to 0.42 |
| `Fast`, rows | 0.33 to 0.62 | 0.26 to 0.38 | 0.21 to 0.42 |
| `Fastest`, held | 0.32 to 0.51 | 0.20 to 0.34 | 0.14 to 0.39 |
| `Fastest`, written | 0.24 | 0.03 | 0.04 to 0.05 |
| `Fastest`, rows | 0.24 | 0.03 | 0.04 to 0.05 |
| libjpeg-turbo baseline, held | 0.36 to 0.62 | 0.28 to 0.54 | 0.21 to 0.40 |
| libjpeg-turbo baseline, written | 0.10 | 0.01 | 0.02 |
| libjpeg-turbo baseline, optimized, held | 3.3 to 3.7 | 3.3 | 3.2 to 3.4 |
| libjpeg-turbo baseline, optimized, written | 3.2 | 3.0 | 3.0 |
| libjpeg-turbo progressive, held | 3.3 to 3.7 | 3.3 | 3.2 to 3.4 |
| libjpeg-turbo progressive, written | 3.2 | 3.0 | 3.0 |
| mozjpeg, held | 7.1 to 8.3 | 6.5 to 6.9 | 6.4 to 7.8 |
| mozjpeg, written | 7.0 to 7.8 | 6.4 to 6.7 | 6.3 to 7.4 |
| jpegli baseline, held | 4.1 to 4.5 | 1.3 to 1.7 | 1.3 to 2.2 |
| jpegli baseline, written | 4.0 | 1.2 to 1.4 | 1.2 to 1.8 |
| jpegli progressive, held | 6.4 to 7.0 | 4.3 to 4.6 | 4.3 to 5.2 |
| jpegli progressive, written | 6.2 to 6.5 | 4.2 to 4.3 | 4.3 to 4.8 |

| 4:4:4 | 500x750 | 2000x3000 | 3840x2160 |
| --- | --: | --: | --: |
| `Best`, held | 0.62 to 1.1 | 0.48 to 0.73 | 0.37 to 0.84 |
| `Best`, written | 0.62 to 1.1 | 0.40 to 0.61 | 0.33 to 0.76 |
| `Best`, rows | 3.4 | 3.1 | 3.2 |
| `Balanced`, held | 0.52 to 0.92 | 0.41 to 0.59 | 0.32 to 0.66 |
| `Balanced`, written | 0.52 to 0.79 | 0.35 to 0.46 | 0.30 to 0.52 |
| `Balanced`, rows | 3.4 | 3.1 | 3.2 |
| `Fast`, held | 0.51 to 1.0 | 0.44 to 0.63 | 0.32 to 0.71 |
| `Fast`, written | 0.42 to 0.75 | 0.35 to 0.48 | 0.28 to 0.52 |
| `Fast`, rows | 0.42 to 0.75 | 0.35 to 0.48 | 0.28 to 0.52 |
| `Fastest`, held | 0.40 to 0.63 | 0.24 to 0.39 | 0.17 to 0.46 |
| `Fastest`, written | 0.23 | 0.03 | 0.04 |
| `Fastest`, rows | 0.23 | 0.03 | 0.04 |
| libjpeg-turbo baseline, held | 0.36 to 0.62 | 0.27 to 0.54 | 0.20 to 0.77 |
| libjpeg-turbo baseline, written | 0.09 | 0.01 | 0.01 |
| libjpeg-turbo baseline, optimized, held | 6.4 to 6.7 | 6.3 to 6.5 | 6.2 to 6.8 |
| libjpeg-turbo baseline, optimized, written | 6.2 | 6.0 | 6.0 |
| libjpeg-turbo progressive, held | 6.4 to 6.7 | 6.3 to 6.5 | 6.2 to 6.4 |
| libjpeg-turbo progressive, written | 6.2 | 6.0 | 6.0 |
| mozjpeg, held | 13.1 to 14.8 | 12.9 to 13.1 | 12.6 to 14.1 |
| mozjpeg, written | 13.0 to 14.3 | 12.7 to 12.8 | 12.4 to 13.7 |
| jpegli baseline, held | 3.5 to 3.8 | 1.6 to 1.8 | 1.2 to 2.3 |
| jpegli baseline, written | 3.3 | 1.3 to 1.6 | 1.0 to 1.9 |
| jpegli progressive, held | 9.2 to 9.8 | 8.1 to 8.2 | 7.7 to 8.6 |
| jpegli progressive, written | 9.0 to 9.3 | 7.8 to 7.9 | 7.6 to 8.2 |

`EncodeOptions::memory_estimate` is for the picture that takes the most, so it is
far above these: 4 to 34 times. On noise of two levels, at 2000x3000 and
qualities 50 to 95, it is 1.32 to 2.02 times what is taken. For
a file that is written out, `memory_estimate_into` is 1.03 to 1.45 times what is
taken, and 1.73 to 2.01 times for `Fastest`, which takes the least.

## Effort

The size of a file at equal SSIMULACRA 2, as the geometric mean over the four
values above, and the cycles at quality 80. Both are next to those of `Best`.

| | 500 wide | 1280x720 | full size |
| --- | --: | --: | --: |
| `Balanced`, 4:2:0 | 101.3 %, 0.62 | 101.9 %, 0.62 | 101.7 %, 0.66 |
| `Fast`, 4:2:0 | 104.9 %, 0.18 | 107.1 %, 0.18 | 107.6 %, 0.21 |
| `Fastest`, 4:2:0 | 111.6 %, 0.11 | 113.9 %, 0.11 | 122.4 %, 0.13 |
| `Balanced`, 4:4:4 | 101.3 %, 0.65 | 101.8 %, 0.65 | 101.8 %, 0.64 |
| `Fast`, 4:4:4 | 107.0 %, 0.20 | 109.0 %, 0.20 | 108.7 %, 0.22 |
| `Fastest`, 4:4:4 | 117.1 %, 0.12 | 120.9 %, 0.13 | 131.2 %, 0.14 |

## AVX-512

Measured apart from the rest, on a server CPU of the Sapphire Rapids generation, on
an earlier state of the code with the same kernels. The numbers are how many times
as fast the encoder is with AVX-512 as with AVX2. The pictures are generated, one
smooth and one detailed.

| Part | Smooth | Detailed |
| --- | --: | --: |
| Counting the symbols for all ways to split the scans | 0.94 | 1.25 |
| Counting them for one way | 0.89 | 1.35 |
| Writing a refining scan | 1.07 | 1.17 |
| Writing the other scans | 1.00 to 1.01 | 1.00 |
| Colours, transform, quantizer | 1.00 to 1.01 | 1.00 to 1.01 |
| Whole pictures, 24 of each | 0.98 to 1.05 | 1.00 to 1.05 |

Blocks with 3 to 8 coefficients are counted more slowly, at 0.58 to 0.85, for one
way to split the scans, and those with 40 coefficients at 1.4.
