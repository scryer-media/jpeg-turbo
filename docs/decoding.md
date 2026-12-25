# What is read, and what it takes

`read` opens a JPEG file under `DecodeLimits` and gives a `Still`, which
decodes it. This page says which files are read, how the others are refused, and
what bounds the memory. `JpegDecoder`, the interface that comes from
`zune-jpeg`, has options of its own and is not covered here.

## Files

| Read | |
| --- | --- |
| Coding | baseline, extended sequential and progressive, with Huffman codes |
| Samples | 8 bits |
| Colours | grey; YCbCr and RGB; CMYK and YCCK, as `Still::color` tells |
| Scans | one for all components or several, with restart intervals or without |
| Sampling | the layouts below, as `Still::layout` tells |

Every file that is read decodes to RGBA8, RGB8 and grey. The alpha is always 255.

The sampling factors give the size of each component beside the others:

- `I444`, `I422`, `I440`, `I420` and `I411` are the usual layouts, and `I400` is
  grey alone.
- `Other` is any other whose factors all divide the largest one, such as two
  chroma components of different sizes, or chroma of a third of the width.
- A frame with a factor that does not divide the largest one in its direction,
  such as 2 beside 3, is refused. All others are read.

## Files that are refused

`DecodeError` tells why, and its `source` names the part of the file:

| Error | Files |
| --- | --- |
| `NotJpeg` | that do not start as a JPEG file |
| `Truncated` | that end before the picture does |
| `Unsupported(Lossless)`, `Unsupported(Arithmetic)`, `Unsupported(Hierarchical)` | with these kinds of coding |
| `Unsupported(Precision(bits))` | with samples that do not have 8 bits |
| `Unsupported(Components(count))` | that do not have 1, 3 or 4 components |
| `Unsupported(Sampling)` | with a sampling factor that does not divide the largest one |
| `Unsupported(Color)` | whose components are in no known colour space |
| `Unsupported(LateHeight)` | that give their height after the picture data |
| `Malformed(part)` | that break the format |
| `TooLarge`, `TooMany(limit)`, `TooMuchMemory` | over a limit |

What the headers show, `read` refuses. Damage in or after the first scan shows
when the picture is decoded.

A file ends at its end marker. What comes behind it is not looked at, so of two
pictures in one file the first is read.

## Limits

| `DecodeLimits` | Default |
| --- | --- |
| `with_max_pixels` | 100,000,000 (`MAX_PIXELS`) |
| `with_max_width`, `with_max_height` | none; the format ends at 65,535 (`MAX_DIMENSION`) |
| `with_max_scans` | 100 |
| `with_max_metadata_bytes` | 16 MiB of application and comment segments |
| `with_max_memory` | none |

`read` goes over the whole file before anything is decoded or copied, and holds
it to all of them. The decode then gets no more of the file than was held to
them.

Each scan of a progressive file, and of a baseline file with several, may go
over the whole picture again, however few bytes it has. The time of a decode is
bounded by the pixels times the scans, so set both for files that are not
trusted.

## Reduced sizes

`Still::with_scale` has every form of output give the picture at a half, a
quarter or an eighth of its width and height, rounded up. `scaled_width` and
`scaled_height` are what it comes to.

Each block of 8 by 8 samples is transformed to one of 4 by 4, 2 by 2 or 1,
without the detail that does not fit. The transform reduces a subsampled
component by less, so at a half the chroma of a 4:2:0 file has the size of the
luma and nothing is left to upsample.

Rows are made of a row of blocks at a time, as at the full size. The memory of a
decode by rows gets smaller with the picture, down to that of the coefficients of
a progressive file.

For a resize, `scale_for(width, height, keep_at_least)` picks the smallest size
that is still `keep_at_least` times the target on both sides. With 1 the resize
never has to enlarge. A larger number leaves more of the reduction to the filter
of the resize: with 2 it starts from at least twice the pixels on each side, or
from the full size.

## Components

`Still::decode_coded_rows` hands out what the file stores: grey, YCbCr, RGB, CMYK
or YCCK, before a smaller component is brought to the size of the picture and
before colours are converted. Each call has the same part of the picture in every
component, as `CodedRows::planes`.

- The rows of a component are `PlaneRows::stride` bytes apart, which may be more
  than its width.
- The samples have 8 bits and the full range, and 128 is no colour in Cb and Cr.
- The width and the height of a component are those of the picture times its
  sampling factor over the largest one, rounded up. `CodedRows::layout` names
  the usual cases.
- A sample of a halved component lies in the middle of the two pixels it is
  for, as JFIF has it, not on the first of them.
- CMYK is as it is stored. Files with an Adobe segment store the ink inverted,
  with 255 for none.
- Where all components have the size of the picture, the pixels of the other
  forms are these samples put through the equations of JFIF.

## Memory

`Still::memory_estimate` gives the most bytes a `DecodeOutput` may have
allocated at one time, from the segments that `read` went over. With
`with_max_memory`, `read` refuses a file that no output is within the limit for,
and each decode is refused before it starts when its own estimate is over it.

The estimate counts what the crate allocates and what it returns. It leaves out
the caller's buffers, the bytes of the file, what the `Still` holds and the
stack. It has these parts:

| Part | When |
| --- | --- |
| the pixels: 4, 3 or 1 bytes each | `to_rgba8`, `to_rgb8`, `to_gray8` |
| up to three rows of pixels | `decode_pixel_rows`, `decode_rgb_rows` |
| a row of RGB | a file whose colours are not YCbCr |
| a row of blocks of every component, 1 byte for each sample at the size decoded to | always |
| another one that waits for the next | rows of pixels under `Truncated::Refuse`, and all but the last component in `decode_coded_rows` |
| a few rows of 2 bytes for each sample, which bring the components to one size | every form but `decode_coded_rows` |
| the coefficients of the whole picture, 2 bytes for each stored sample and 1 for each block of 64 | a progressive file |
| the same at 4 bytes for each stored sample | a baseline file whose first scan does not have every component |
| with `with_threads`, a few rows of blocks more: their coefficients, their samples and the pixels made of them | a picture that is decoded on more than one thread |
| the metadata, about twice, the longest segment, the Huffman tables, and 20 KiB | always |

`write_rgba8`, `write_rgb8` and `write_gray8` put the pixels in the caller's
buffer.

A large progressive file that is taken in rows is decoded in bands when that
takes less than its coefficients would. The scans are then gone over twice, for
a map of 8 bytes for each block of 64 samples and then for a row of blocks at a
time. This goes for every size, needs `Truncated::Refuse`, and is turned off by
`with_progressive_bands(false)`. The estimate is for the way that is taken.

## Threads

A decode runs on the caller's thread. `Still::with_threads` lets it use more,
which it starts and ends itself. The pixels, the errors and the order of the
rows stay the same, and closures are called on the caller's thread.

The caller's thread decodes the entropy data and the others make pixels of it,
so there is a limit to what threads bring:

- A baseline file uses up to three.
- A progressive file uses up to four, or two when it is decoded in bands. Most
  of its time goes into the entropy data, so it gains much less.
- One thread does it all for a picture of fewer than 131,072 pixels, at a
  reduced size, and for a baseline file that stores one component after the
  other.

The rows of blocks that are under way at one time are bounded, whatever the
height of the picture. `Still::memory_estimate` counts them. It leaves out the
stacks of the threads.

## Files that are cut short

`Still::with_truncated` says what to do with one:

- `Truncated::Refuse`, the default, gives `DecodeError::Truncated`. Rows are
  only handed out when the file has them in full.
- `Truncated::Fill` decodes what is there. What is missing of a file with one
  scan is mid grey, and of one with several the detail that was still to come.

The headers have to be there in full either way, and so has some of each
component where the file stores one after the other.

## Metadata

`Still` has the metadata that is ahead of the first scan:

- `icc_profile` puts a profile together that is cut into parts. It is `None` when
  a part is missing or is there twice.
- `exif` is the Exif block from its TIFF header on. The orientation in it is not
  applied to the pixels.
- `xmp` is the XMP packet, without the extended part.

Of two Exif or XMP segments the second one counts. The metadata is handed out as
it is in the file, and its contents are not checked.
