// Less ringing around hard edges on white.
//
// Ported from mozjpeg, commit 08265790774c, `jcdctmgr.c`
// (`preprocess_deringing` and `catmull_rom`):
//
//   jcdctmgr.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1994-1996, Thomas G. Lane.
//     libjpeg-turbo Modifications:
//     Copyright (C) 1999-2006, MIYASAKA Masaru.
//     Copyright 2009 Pierre Ossman <ossman@cendio.se> for Cendio AB
//     Copyright (C) 2011, 2014-2015, 2022, 2024, D. R. Commander.
//     Copyright (C) 2014, Mozilla Corporation.
//
//   For conditions of distribution and use, see the accompanying README.ijg
//   file.
//
// Changed here: written in Rust.

//! A decoder clamps samples to 255, so a sample that is white may be coded as
//! anything above it. Runs of white next to something darker are bent upwards
//! here, which turns the hard edge of a square wave into a softer one that
//! takes fewer bits and rings less.

use super::tables::ZIGZAG;

/// White, less 128.
const MAX: i32 = 127;

/// Changes the samples of a block, less 128 and row by row. `dc_quant` is the
/// first entry of the quantization table.
pub(super) fn overshoot(samples: &mut [i16; 64], dc_quant: u8) {
    let is_white = |&sample: &i16| i16::from(sample >= MAX as i16);
    let white: i16 = samples.iter().map(is_white).sum();
    if white == 0 || white == 64 {
        return;
    }
    let sum: i32 = samples.iter().map(|&sample| i32::from(sample)).sum();
    // A larger amplitude costs bits, the more the finer the quantization, and
    // the block's mean must stay in range.
    let most = MAX
        + 31.min(2 * i32::from(dc_quant))
            .min((MAX * 64 - sum) / i32::from(white));

    // The samples are taken in zigzag order, as one line.
    let at = |samples: &[i16; 64], n: usize| i32::from(samples[usize::from(ZIGZAG[n])]);
    let mut n = 0;
    while n < 64 {
        if at(samples, n) < MAX {
            n += 1;
            continue;
        }
        let start = n;
        while n < 64 && at(samples, n) >= MAX {
            n += 1;
        }
        let end = n;

        // How steeply the line comes in and goes out. One sample may have been
        // flattened by the clamp to white, so the steeper of two is taken.
        let before = at(samples, start.saturating_sub(1));
        let before2 = at(samples, if start >= 2 { start - 2 } else { 0 });
        let after = at(samples, end.min(63));
        let after2 = at(samples, if end < 62 { end + 1 } else { 63 });
        let mut rise = (before - before2).max(MAX - before);
        let mut fall = (after - after2).max(MAX - after);
        if start == 0 {
            rise = fall;
        }
        if end == 64 {
            fall = rise;
        }

        let length = (end - start) as i32;
        let step = 1.0 / (length + 1) as f32;
        let mut position = step;
        for place in &ZIGZAG[start..end] {
            let bent = curve(MAX - rise, MAX - fall, position, length).ceil() as i32;
            samples[usize::from(*place)] = bent.min(most) as i16;
            position += step;
        }
        n += 1;
    }
}

/// A Catmull-Rom curve from white to white, `t` of the way, with the points
/// before and after it.
fn curve(before: i32, after: i32, t: f32, size: i32) -> f32 {
    let tan1 = ((MAX - before) * size) as f32;
    let tan2 = ((after - MAX) * size) as f32;
    let white = MAX as f32;
    let t2 = t * t;
    let t3 = t2 * t;
    let f1 = 2.0 * t3 - 3.0 * t2 + 1.0;
    let f2 = -2.0 * t3 + 3.0 * t2;
    let f3 = t3 - 2.0 * t2 + t;
    let f4 = t3 - t2;
    white * f1 + tan1 * f3 + white * f2 + tan2 * f4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_white_next_to_something_else_changes() {
        for flat in [[127; 64], [-128; 64], [126; 64]] {
            let mut samples = flat;
            overshoot(&mut samples, 16);
            assert_eq!(samples, flat);
        }
        let edge: [i16; 64] = std::array::from_fn(|at| if at % 8 < 4 { -128 } else { 127 });
        let mut samples = edge;
        overshoot(&mut samples, 16);
        assert_ne!(samples, edge);
        for (&new, &old) in samples.iter().zip(&edge) {
            assert!(new == old || old == 127 && (127..=158).contains(&new));
        }
    }
}
