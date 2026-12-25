# Measurements

This crate beside libjpeg-turbo, mozjpeg and jpegli. The tools are in
`tools/oracle` and `tools/bench`.

- Machine: Apple M5 Max, 18 cores, macOS 27.2.1. Everything runs on one
  thread, but for the table of threads.
- libjpeg-turbo `a09e1684e478`, mozjpeg `08265790774c`, jpegli `c7d342c25d35`, all
  with their vector code.
- libjpeg-turbo decodes as it does by default: the slow integer transform and
  smooth upsampling.

## Samples

`identical` is the same samples in the whole picture. Files libjpeg-turbo warns
of are left out, and so are those it refuses.

| Files | Compared | Identical | Refused here |
| --- | --: | --: | --: |
| `tests/images` and `tests/truncation` | 40 | 40 | 0 |
| Generated: 9 sizes, 6 common samplings and rarer ones, 3 codings, restarts | 2070 | 2070 | 0 |
| zune-image's test images | 37 | 37 | 0 |

Decoding by rows gives the same samples as decoding the whole picture, and so
does decoding a progressive file in bands. All three were compared, on AArch64.

## Decoding speed and memory

Of the decoder as it was taken from zune-jpeg 0.5.15, before the changes to its
transforms, its upsampling and its entropy decoding.

`Best` is of 180 rounds, in three runs of 60 that take turns between the
decoders. The machine was busy with other work, so the medians, from the calmest
run, are far less certain than the best times: differences under 5% are noise.
`Allocated` is the most the decoder held at once. `Resident` is of a process that
decodes the file once: here it holds the whole file, while `djpeg`, which
stands for libjpeg-turbo, reads and writes piece by piece as `rows` does.

| Picture | Decoder | Best ms | libjpeg-turbo = 1 | Median ms | Allocated MiB | Resident MiB |
| --- | --- | --: | --: | --: | --: | --: |
| 3840x2160 4:2:0 baseline | whole | 30.11 | 1.01 | 33.41 | 23.86 | 30.25 |
| 3840x2160 4:2:0 baseline | rows | 29.92 | 1.01 | 33.43 | 0.14 | 6.47 |
| 3840x2160 4:2:0 baseline | banded | 30.65 | 1.03 | 35.51 | 0.34 | 6.69 |
| 3840x2160 4:2:0 baseline | libjpeg-turbo | 29.69 | 1.00 | 34.31 | - | 2.50 |
| 3840x2160 4:2:0 progressive | whole | 68.73 | 0.84 | 75.25 | 47.59 | 53.77 |
| 3840x2160 4:2:0 progressive | rows | 69.24 | 0.85 | 74.93 | 23.87 | 30.02 |
| 3840x2160 4:2:0 progressive | banded | 133.67 | 1.64 | 148.54 | 2.03 | 8.67 |
| 3840x2160 4:2:0 progressive | libjpeg-turbo | 81.39 | 1.00 | 84.65 | - | 26.30 |
| 3840x2160 4:2:2 baseline | whole | 17.38 | 0.97 | 19.99 | 23.79 | 27.56 |
| 3840x2160 4:2:2 baseline | rows | 16.93 | 0.95 | 20.15 | 0.07 | 3.80 |
| 3840x2160 4:2:2 baseline | banded | 18.00 | 1.01 | 20.17 | 0.16 | 3.91 |
| 3840x2160 4:2:2 baseline | libjpeg-turbo | 17.89 | 1.00 | 19.58 | - | 2.41 |
| 2000x3000 4:2:0 baseline | whole | 21.83 | 1.01 | 22.77 | 17.24 | 22.39 |
| 2000x3000 4:2:0 baseline | rows | 22.01 | 1.02 | 22.60 | 0.08 | 5.20 |
| 2000x3000 4:2:0 baseline | banded | 22.04 | 1.02 | 22.97 | 0.18 | 5.30 |
| 2000x3000 4:2:0 baseline | libjpeg-turbo | 21.68 | 1.00 | 22.21 | - | 2.47 |
| 2000x3000 4:2:0 progressive | whole | 52.69 | 0.91 | 90.32 | 34.45 | 39.52 |
| 2000x3000 4:2:0 progressive | rows | 54.24 | 0.94 | 93.83 | 17.29 | 22.30 |
| 2000x3000 4:2:0 progressive | banded | 106.62 | 1.84 | 203.06 | 1.47 | 6.78 |
| 2000x3000 4:2:0 progressive | libjpeg-turbo | 57.92 | 1.00 | 107.43 | - | 19.72 |
| 250x375 4:2:0 baseline | whole | 0.26 | 0.96 | 0.29 | 0.28 | 2.72 |
| 250x375 4:2:0 baseline | rows | 0.26 | 0.96 | 0.28 | 0.01 | 2.39 |
| 250x375 4:2:0 baseline | banded | 0.26 | 0.96 | 0.29 | 0.02 | 2.42 |
| 250x375 4:2:0 baseline | libjpeg-turbo | 0.27 | 1.00 | 0.31 | - | 2.33 |

`whole` fills one buffer, which its memory includes. `rows` hands rows out as
they are ready. `banded` also decodes a progressive file in bands, which reads it
several times.

## Decoding on several threads

48 posters and backdrops of films and series, decoded whole to RGB. The times are
milliseconds for all pictures of a row, each the best of 9 rounds, while the
machine was busy with other work. The second group is one 4:2:0 photograph, scaled
to these widths, for which 60 rounds were taken.

| Pictures | libjpeg-turbo | 1 thread | 2 threads | 4 threads |
| --- | --: | --: | --: | --: |
| Backdrops, baseline | 201.2 | 152.8 | 98.3 | 95.4 |
| Posters, baseline | 191.3 | 147.5 | 100.7 | 104.4 |
| Backdrops, progressive | 237.5 | 166.3 | 152.9 | 148.9 |
| Posters, progressive | 71.3 | 51.3 | 46.1 | 46.2 |
| Backdrops, progressive, in bands | 240.1 | 283.6 | 255.6 | 256.0 |
| Posters, progressive, in bands | 71.1 | 83.2 | 72.1 | 72.1 |
| 342 wide, baseline | 0.6 | 0.5 | 0.4 | 0.4 |
| 1000 wide, baseline | 4.8 | 3.6 | 2.8 | 2.9 |
| 1000 wide, progressive | 11.7 | 8.6 | 8.2 | 8.2 |

The most bytes a decode by rows holds, in KiB:

| Picture | 1 thread | 2 threads | 4 threads |
| --- | --: | --: | --: |
| 3840x2160 4:2:0 baseline | 161 | 1908 | 2030 |
| 2000x3000 4:2:0 baseline | 100 | 1014 | 1078 |
| 3840x2160 4:2:0 progressive | 24635 | 25656 | 26096 |
| 3840x2160 4:2:0 progressive, in bands | 1571 | 2105 | 2105 |

## Encoders

What an encoder of this crate has to match. 12 pictures: 4 posters of 780x1170
and 8 backdrops of 1280x720, each at 11 quality settings. The numbers are file
sizes at equal quality, `libjpeg-turbo progressive 4:2:0` being 100, as geometric
means. In brackets is how many pictures reach that quality with both encoders;
means of few pictures say little.

At equal SSIMULACRA 2:

| Encoder | 50 | 60 | 70 | 80 | 85 |
| --- | --: | --: | --: | --: | --: |
| libjpeg-turbo baseline 4:2:0 | 108.9 (11) | 106.8 (11) | 104.8 (11) | 106.4 (12) | 107.3 (11) |
| libjpeg-turbo progressive 4:2:0 | 100.0 (11) | 100.0 (11) | 100.0 (11) | 100.0 (12) | 100.0 (11) |
| libjpeg-turbo progressive 4:4:4 | 119.0 (5) | 109.9 (11) | 107.7 (11) | 100.8 (12) | 98.3 (11) |
| mozjpeg 4:2:0 | 82.3 (11) | 89.4 (11) | 85.8 (11) | 92.9 (12) | 95.8 (10) |
| mozjpeg 4:4:4 | 99.6 (11) | 101.6 (11) | 103.0 (11) | 103.3 (12) | 103.9 (11) |
| jpegli 4:2:0 | 93.4 (3) | 85.3 (11) | 84.9 (11) | 89.5 (12) | 88.0 (10) |
| jpegli 4:4:4 | 104.1 (1) | 91.6 (10) | 87.6 (11) | 88.9 (12) | 85.6 (11) |

At equal PSNR, over red, green and blue:

| Encoder | 34 | 36 | 38 | 40 |
| --- | --: | --: | --: | --: |
| libjpeg-turbo baseline 4:2:0 | 104.0 (6) | 108.2 (10) | 106.7 (9) | 107.7 (6) |
| libjpeg-turbo progressive 4:2:0 | 100.0 (6) | 100.0 (10) | 100.0 (9) | 100.0 (6) |
| libjpeg-turbo progressive 4:4:4 | 93.8 (5) | 98.7 (10) | 96.6 (9) | 100.6 (6) |
| mozjpeg 4:2:0 | 89.1 (6) | 88.1 (10) | 90.0 (9) | 88.0 (6) |
| mozjpeg 4:4:4 | 94.5 (6) | 93.0 (10) | 92.6 (9) | 95.8 (6) |
| jpegli 4:2:0 | 87.4 (6) | 86.8 (10) | 84.9 (9) | 79.6 (6) |
| jpegli 4:4:4 | 90.6 (6) | 90.5 (10) | 86.5 (9) | 84.0 (6) |

At equal SSIM, of luma alone, which gives 4:4:4 no credit for its chroma:

| Encoder | 0.93 | 0.95 | 0.97 | 0.98 |
| --- | --: | --: | --: | --: |
| libjpeg-turbo baseline 4:2:0 | 108.4 (10) | 106.9 (12) | 105.9 (12) | 106.7 (12) |
| libjpeg-turbo progressive 4:2:0 | 100.0 (10) | 100.0 (12) | 100.0 (12) | 100.0 (12) |
| libjpeg-turbo progressive 4:4:4 | 127.1 (10) | 127.0 (12) | 128.0 (12) | 128.2 (12) |
| mozjpeg 4:2:0 | 91.5 (10) | 96.5 (12) | 97.9 (12) | 100.8 (12) |
| mozjpeg 4:4:4 | 122.4 (10) | 129.9 (12) | 135.4 (12) | 140.5 (12) |
| jpegli 4:2:0 | 98.1 (9) | 95.7 (12) | 91.5 (12) | 89.0 (12) |
| jpegli 4:4:4 | 101.8 (7) | 99.1 (12) | 94.6 (12) | 91.7 (12) |

## Encoder speed

Film and series artwork at the sizes a media server shows: 12 posters 500 pixels
wide, the same 250 wide, and 8 backdrops of 1280x720, scaled down with a Lanczos
filter. Quality 80, one thread, on an Apple M5 Max that was busy with other
work. The numbers are milliseconds, the best of 7 or 9 rounds averaged over the
pictures; differences below a tenth say little. libjpeg-turbo is timed in the
process, mozjpeg and jpegli as programs, less the time they take to start and to
read the file, which leaves the most doubt about the smallest pictures.

| Encoder | 250 wide | 500 wide | 1280x720 |
| --- | --: | --: | --: |
| this crate, defaults, 4:2:0 | 2.11 | 5.81 | 11.27 |
| this crate, defaults, 4:4:4 | 2.59 | 7.55 | 14.80 |
| this crate, without the scan search, 4:2:0 | 1.65 | 4.70 | 8.99 |
| this crate, baseline, 4:2:0 | 1.09 | 3.43 | 6.68 |
| this crate, progressive without trellis or search, 4:2:0 | 0.69 | 2.19 | 4.21 |
| this crate, progressive without trellis or search, 4:4:4 | 0.88 | 2.86 | 5.70 |
| this crate, the same, adaptive, 4:2:0 | 0.75 | 2.40 | 4.94 |
| this crate, baseline without trellis, 4:2:0 | 0.31 | 1.03 | 2.06 |
| this crate, the same, adaptive, 4:2:0 | 0.40 | 1.36 | 2.95 |
| this crate, standard tables without trellis, 4:2:0 | 0.22 | 0.77 | 1.68 |
| this crate, standard tables without trellis, 4:4:4 | 0.30 | 1.11 | 2.40 |
| mozjpeg, defaults, 4:2:0 | 7.56 | 25.01 | 46.87 |
| mozjpeg, defaults, 4:4:4 | 10.63 | 38.42 | 72.72 |
| mozjpeg, baseline, 4:2:0 | 5.38 | 14.82 | 28.53 |
| jpegli, progressive, 4:2:0 | 0.72 | 4.03 | 9.29 |
| jpegli, progressive, 4:4:4 | 2.15 | 5.72 | 13.28 |
| jpegli, baseline, 4:2:0 | 0.26 | 2.62 | 5.40 |
| libjpeg-turbo, progressive, 4:2:0 | 1.26 | 4.18 | 8.87 |
| libjpeg-turbo, standard tables, 4:2:0 | 0.22 | 0.77 | 1.70 |
| libjpeg-turbo, standard tables, 4:4:4 | 0.34 | 1.24 | 2.72 |

## Encoding memory

The most heap memory while encoding RGB at quality 80 on one thread, in bytes for
each pixel, without the caller's pixels: the range over three posters or
backdrops. `held` is `encode_rgb8`, `written` is `encode_rgb8_into`, and `rows`
is `RowWriter`.

| 4:2:0 | 500x750 | 2000x3000 | 3840x2160 |
| --- | --: | --: | --: |
| `Best`, held | 0.53 to 0.94 | 0.35 to 0.57 | 0.26 to 0.69 |
| `Best`, written | 0.53 to 0.93 | 0.29 to 0.52 | 0.22 to 0.62 |
| `Best`, rows | 1.8 | 1.6 | 1.6 |
| `Balanced`, held | 0.42 to 0.76 | 0.29 to 0.45 | 0.22 to 0.53 |
| `Balanced`, written | 0.42 to 0.66 | 0.24 to 0.35 | 0.22 to 0.41 |
| `Balanced`, rows | 1.8 | 1.6 | 1.6 |
| `Fast`, held | 0.41 to 0.86 | 0.33 to 0.51 | 0.24 to 0.58 |
| `Fast`, written, rows | 0.34 to 0.63 | 0.26 to 0.38 | 0.21 to 0.43 |
| `Fastest`, held | 0.32 to 0.51 | 0.20 to 0.34 | 0.14 to 0.39 |
| `Fastest`, written, rows | 0.24 | 0.04 | 0.05 |

`EncodeOptions::memory_estimate` is for the picture that takes the most. Black and
white noise, and blocks in which no coefficient is zero, come near it at
qualities 50 to 95: apart from 256 KiB, `memory_estimate_into` is at most 1.3
times what the worst of these take, and `memory_estimate`, which adds the longest
file to the most coefficients, at most 1.7 times.

## Effort

The four levels of `Effort` at two sizes each of posters and backdrops: 12 of 500
pixels, 12 of 1280x720, 12 of 2000x3000 and 12 of 3840x2160. The size is that at
equal SSIMULACRA 2, as the geometric mean over the values 50, 60, 70, 80 and 88
where a picture reaches them, and the time is in cycles at quality 80, on one
thread of an Apple M5 Max. Both are next to those of `Best`.

| 4:2:0 | 500 wide | 1280x720 | 2000x3000 | 3840x2160 |
| --- | --: | --: | --: | --: |
| `Balanced` | 101.0 %, 0.66 | 101.5 %, 0.69 | 101.9 %, 0.74 | 102.1 %, 0.65 |
| `Fast` | 103.4 %, 0.28 | 106.2 %, 0.27 | 106.7 %, 0.30 | 107.7 %, 0.25 |
| `Fastest` | 109.6 %, 0.12 | 112.9 %, 0.13 | 116.5 %, 0.17 | 114.6 %, 0.15 |

| 4:4:4 | 500 wide | 1280x720 | 2000x3000 | 3840x2160 |
| --- | --: | --: | --: | --: |
| `Balanced` | 101.3 %, 0.65 | 101.7 %, 0.69 | 102.1 %, 0.67 | 102.3 %, 0.63 |
| `Fast` | 105.2 %, 0.27 | 107.1 %, 0.26 | 107.7 %, 0.25 | 108.5 %, 0.23 |
| `Fastest` | 112.6 %, 0.14 | 116.5 %, 0.14 | 121.4 %, 0.16 | 120.7 %, 0.15 |

`Scans::Simple` makes smaller files than `Scans::Refined` at low qualities and
larger ones at high qualities: at quality 90 the large pictures take 3 % more, at
60 about the same.

## File size for the time it takes

The same posters 500 pixels wide, and 12 backdrops of 1280x720. The numbers are
file sizes at equal SSIMULACRA 2, `libjpeg-turbo progressive 4:2:0` being 100, as
geometric means of the 10 to 12 pictures that reach the value. The last column is
the time for a backdrop from the table above.

| Encoder | 500 wide, 70 | 500 wide, 80 | 1280x720, 70 | 1280x720, 80 | ms |
| --- | --: | --: | --: | --: | --: |
| this crate, defaults, 4:2:0 | 85.7 | 88.6 | 81.1 | 84.6 | 11.27 |
| this crate, defaults, 4:4:4 | 87.1 | 86.7 | 85.6 | 83.1 | 14.80 |
| this crate, without the scan search, 4:2:0 | 86.9 | 89.3 | 82.6 | 85.4 | 8.99 |
| this crate, baseline, 4:2:0 | 88.0 | 91.8 | 83.0 | 86.9 | 6.68 |
| this crate, progressive without trellis or search, 4:2:0 | 89.2 | 90.5 | 85.6 | 86.9 | 4.21 |
| this crate, progressive without trellis or search, 4:4:4 | 91.9 | 90.4 | 92.0 | 87.4 | 5.70 |
| this crate, the same, adaptive, 4:2:0 | 92.8 | 95.6 | 87.3 | 91.8 | 4.94 |
| this crate, baseline without trellis, 4:2:0 | 91.2 | 94.2 | 86.8 | 89.1 | 2.06 |
| this crate, the same, adaptive, 4:2:0 | 94.6 | 98.6 | 88.0 | 93.7 | 2.95 |
| this crate, standard tables without trellis, 4:2:0 | 94.0 | 97.6 | 91.4 | 92.3 | 1.68 |
| this crate, standard tables without trellis, 4:4:4 | 98.7 | 99.6 | 103.9 | 95.0 | 2.40 |
| mozjpeg, defaults, 4:2:0 | 89.8 | 95.4 | 86.1 | 92.6 | 46.87 |
| mozjpeg, defaults, 4:4:4 | 101.2 | 105.4 | 102.1 | 102.3 | 72.72 |
| jpegli, progressive, 4:2:0 | 91.8 | 94.7 | 85.9 | 91.1 | 9.29 |
| jpegli, progressive, 4:4:4 | 93.2 | 92.6 | 89.5 | 89.4 | 13.28 |
| libjpeg-turbo, progressive, 4:2:0 | 100.0 | 100.0 | 100.0 | 100.0 | 8.87 |
