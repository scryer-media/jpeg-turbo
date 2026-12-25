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
// of the tables, or by a kernel.

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use super::kernels;

/// A constant of JFIF's conversion, with 16 bits of fraction.
pub(super) const fn fix(x: f64) -> i32 {
    (x * 65536.0 + 0.5) as i32
}

pub(super) const HALF: i32 = 1 << 15;
/// The middle of the chroma range, rounded so that it never reaches 256.
pub(super) const CENTRE: i32 = (128 << 16) + HALF - 1;

/// One row of pixels of `N` bytes, red, green and blue first, as full-range
/// BT.601 YCbCr. The planes may be longer than the row.
pub(super) fn ycbcr_row<const N: usize>(
    pixels: &[u8],
    luma: &mut [u8],
    cb: &mut [u8],
    cr: &mut [u8],
) {
    #[cfg(target_arch = "aarch64")]
    let done = if kernels::has_base() {
        // SAFETY: every CPU that Rust's AArch64 targets are for has NEON.
        unsafe { kernels::neon::ycbcr_row::<N>(pixels, luma, cb, cr) }
    } else {
        0
    };
    #[cfg(target_arch = "x86_64")]
    let done = if kernels::has_avx2() {
        // SAFETY: the CPU has AVX2.
        unsafe { kernels::x86::ycbcr_row::<N>(pixels, luma, cb, cr) }
    } else {
        0
    };
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    let done = 0;
    let (luma, cb, cr) = (&mut luma[done..], &mut cb[done..], &mut cr[done..]);
    portable_row::<N>(&pixels[done * N..], luma, cb, cr);
}

fn portable_row<const N: usize>(pixels: &[u8], luma: &mut [u8], cb: &mut [u8], cr: &mut [u8]) {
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

    /// Every length up to a few vectors, with extreme and with random colours.
    #[test]
    fn vectors_give_what_the_portable_code_gives() {
        fn check<const N: usize>(pixels: &[u8]) {
            let width = pixels.len() / N;
            let run = |convert: fn(&[u8], &mut [u8], &mut [u8], &mut [u8])| {
                let mut planes = [(); 3].map(|()| vec![7; width + 5]);
                let [y, cb, cr] = &mut planes;
                convert(pixels, y, cb, cr);
                planes
            };
            kernels::each_level(|level| {
                let (found, expected) = (run(ycbcr_row::<N>), run(portable_row::<N>));
                assert_eq!(found, expected, "{width} {level}");
            });
        }
        let mut state = 1_u32;
        for width in (0..150).chain([4096, 4097]) {
            for round in 0..4 {
                let bytes: Vec<u8> = (0..width * 4)
                    .map(|_| {
                        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                        let byte = (state >> 16) as u8;
                        if round % 2 == 0 { byte } else { byte % 2 * 255 }
                    })
                    .collect();
                check::<3>(&bytes[..width * 3]);
                check::<4>(&bytes);
            }
        }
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
