# Measurements

The first comparison of this crate with libjpeg-turbo, at version 0.1.0, with the
decoder as it was imported. The tools are in `tools/oracle` and `tools/bench`.

- Machine: Apple M5 Max, 18 cores, macOS 27.2.1. Everything runs on one thread.
- libjpeg-turbo `a09e1684e478`, mozjpeg `08265790774c`, jpegli `c7d342c25d35`, all
  with their vector code.
- libjpeg-turbo decodes as it does by default: the slow integer transform and
  smooth upsampling.

## Samples

`identical` is the same samples in the whole picture. Files libjpeg-turbo warns
of are left out, and so are those it refuses.

| Files | Compared | Identical | Differ | Refused here | Largest difference | Samples that differ |
| --- | --: | --: | --: | --: | --: | --: |
| `tests/images` and `tests/truncation` | 22 | 2 | 20 | 0 | 11 | 14.6% |
| Generated: 9 sizes, 6 common samplings and rarer ones, 3 codings, restarts | 2070 | 662 | 1291 | 117 | 53 | 7.0% |
| zune-image's test images | 37 | 1 | 34 | 2 | 4 | 0.43% |
| zune-image's fuzz corpus, intact files | 4 | 0 | 4 | 0 | 47 | 24.8% |
| Artwork, 3840x2160 | 3 | 0 | 3 | 0 | 4 | 4.0% |

Decoding by rows gives the same samples as decoding the whole picture, and so
does decoding a progressive file in bands.

What differs, the most frequent first:

1. The inverse transform rounds differently: 1 off in 0.1% to 0.8% of luma
   samples, in files of every kind.
2. Chroma upsampling rounds differently: up to 4 off, most often in 4:2:0, then
   4:4:0 and 4:2:2.
3. The last row and column of subsampled chroma, when the picture ends inside a
   block: libjpeg-turbo repeats the last sample, this crate reads the padding
   after it. Up to 30 off.
4. Colour conversion: green is 1 off in 0.16% of colours.
5. Progressive files with scans missing: libjpeg-turbo smooths across blocks,
   this crate does not. Up to 53 off.

Refused here and not by libjpeg-turbo: YCCK to CMYK, and horizontal sampling
factors of 3.

## Decoding speed and memory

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
| this crate, defaults, 4:2:0 | 2.20 | 6.56 | 12.98 |
| this crate, defaults, 4:4:4 | 3.16 | 9.98 | 20.79 |
| this crate, without the scan search, 4:2:0 | 1.69 | 5.21 | 10.42 |
| this crate, baseline, 4:2:0 | 1.16 | 3.82 | 7.88 |
| this crate, progressive without trellis or search, 4:2:0 | 0.73 | 2.37 | 4.88 |
| this crate, baseline without trellis, 4:2:0 | 0.36 | 1.24 | 2.65 |
| this crate, standard tables without trellis, 4:2:0 | 0.28 | 0.97 | 2.17 |
| mozjpeg, defaults, 4:2:0 | 9.16 | 26.50 | 52.37 |
| mozjpeg, defaults, 4:4:4 | 12.93 | 45.83 | 81.23 |
| mozjpeg, baseline, 4:2:0 | 5.22 | 16.04 | 29.56 |
| jpegli, progressive, 4:2:0 | 2.22 | 5.13 | 9.23 |
| jpegli, baseline, 4:2:0 | 0.82 | 3.06 | 4.73 |
| libjpeg-turbo, progressive, 4:2:0 | 1.31 | 4.30 | 9.19 |
| libjpeg-turbo, standard tables, 4:2:0 | 0.23 | 0.80 | 1.77 |

An encode of a 1280x720 picture with the defaults holds 3.3 bytes for each pixel
in 4:2:0 and 6.4 in 4:4:4, of which 3 and 6 are the coefficients. With the
standard tables it holds 0.5. `EncodeOptions::memory_estimate` allows for a
picture of noise, and is twice the first two and 13 times or more the last.
