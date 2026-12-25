// Colour conversion and chroma downsampling.
//
// Ported from libjpeg-turbo, commit a09e1684e478, `src/jccolor.c`,
// `src/jccolext.c` and `src/jcsample.c`:
//
//   jccolor.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1991-1996, Thomas G. Lane.
//     libjpeg-turbo Modifications:
//     Copyright 2009 Pierre Ossman <ossman@cendio.se> for Cendio AB
//     Copyright (C) 2009-2012, 2015, 2022, 2024-2025, D. R. Commander.
//
//   jccolext.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1991-1996, Thomas G. Lane.
//     libjpeg-turbo Modifications:
//     Copyright (C) 2009-2012, 2015, 2022, 2025, D. R. Commander.
//
//   jcsample.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1991-1996, Thomas G. Lane.
//     Lossless JPEG Modifications:
//     Copyright (C) 1999, Ken Murchison.
//     libjpeg-turbo Modifications:
//     Copyright 2009 Pierre Ossman <ossman@cendio.se> for Cendio AB
//     Copyright (C) 2015, 2019, 2022, 2024-2026, D. R. Commander.
//
//   For conditions of distribution and use, see the accompanying README.ijg
//   file.
//
// Changed here: written in Rust, a row at a time, with multiplications in place
// of the tables.

/// A constant of JFIF's conversion, with 16 bits of fraction.
const fn fix(x: f64) -> i32 {
    (x * 65536.0 + 0.5) as i32
}

const HALF: i32 = 1 << 15;
/// The middle of the chroma range, rounded so that it never reaches 256.
const CENTRE: i32 = (128 << 16) + HALF - 1;

/// One row of pixels of `N` bytes, red, green and blue first, as full-range
/// BT.601 YCbCr. The planes may be longer than the row.
pub(super) fn ycbcr_row<const N: usize>(
    pixels: &[u8],
    luma: &mut [u8],
    cb: &mut [u8],
    cr: &mut [u8],
) {
    let pixels = pixels.as_chunks::<N>().0;
    for (((pixel, y), cb), cr) in pixels.iter().zip(luma).zip(cb).zip(cr) {
        let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(i32::from);
        *y = ((fix(0.299) * r + fix(0.587) * g + fix(0.114) * b + HALF) >> 16) as u8;
        *cb = ((-fix(0.16874) * r - fix(0.33126) * g + fix(0.5) * b + CENTRE) >> 16) as u8;
        *cr = ((fix(0.5) * r - fix(0.41869) * g - fix(0.08131) * b + CENTRE) >> 16) as u8;
    }
}

/// The means of pairs. Halves go down and up in turns, so that they do not
/// brighten the plane.
pub(super) fn halve_width(row: &[u8], out: &mut [u8]) {
    let pairs = row.as_chunks::<2>().0;
    for (at, (out, pair)) in out.iter_mut().zip(pairs).enumerate() {
        let bias = at as u16 & 1;
        *out = ((u16::from(pair[0]) + u16::from(pair[1]) + bias) >> 1) as u8;
    }
}

/// The means of squares of four samples, with the rounding of
/// [`halve_width`].
pub(super) fn halve_both(top: &[u8], bottom: &[u8], out: &mut [u8]) {
    let squares = top.as_chunks::<2>().0.iter().zip(bottom.as_chunks::<2>().0);
    for (at, (out, (top, bottom))) in out.iter_mut().zip(squares).enumerate() {
        let bias = 1 + (at as u16 & 1);
        let sum = u16::from(top[0]) + u16::from(top[1]);
        let sum = sum + u16::from(bottom[0]) + u16::from(bottom[1]);
        *out = ((sum + bias) >> 2) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_with_known_values() {
        let pixels = [
            0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128,
        ];
        let [mut y, mut cb, mut cr] = [[0; 6]; 3];
        ycbcr_row::<3>(&pixels, &mut y, &mut cb, &mut cr);
        assert_eq!(y, [0, 255, 76, 150, 29, 128]);
        assert_eq!(cb, [128, 128, 85, 44, 255, 128]);
        assert_eq!(cr, [128, 128, 255, 21, 107, 128]);
    }

    #[test]
    fn halves_take_turns() {
        let mut out = [0; 2];
        halve_width(&[1, 2, 1, 2], &mut out);
        assert_eq!(out, [1, 2]);
        halve_both(&[1, 1, 1, 1], &[2, 2, 2, 2], &mut out);
        assert_eq!(out, [1, 2]);
    }
}
