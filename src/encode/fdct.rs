// The forward cosine transform.
//
// Ported from libjpeg-turbo, commit a09e1684e478, `src/jfdctint.c`:
//
//   jfdctint.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1991-1996, Thomas G. Lane.
//     libjpeg-turbo Modifications:
//     Copyright (C) 2015, 2020, 2022, D. R. Commander.
//
//   For conditions of distribution and use, see the accompanying README.ijg
//   file.
//
// Changed here: written in Rust, for 8-bit samples only. The two passes share
// one function, and the coefficients come out in zigzag order.

//! The accurate integer forward transform, "islow", after Loeffler, Ligtenberg
//! and Moschytz.

use super::tables::ZIGZAG;

const CONST_BITS: u32 = 13;
/// Bits of fraction the values have between the two passes.
const PASS1_BITS: u32 = 2;

const ROWS: bool = true;
const COLUMNS: bool = false;

/// Transforms samples, less 128 and row by row, into coefficients in zigzag
/// order, each eight times what the standard defines.
pub(super) fn forward(samples: &[i16; 64]) -> [i16; 64] {
    let mut data = [0_i32; 64];
    for (out, &sample) in data.iter_mut().zip(samples) {
        *out = i32::from(sample);
    }
    for row in data.as_chunks_mut::<8>().0 {
        *row = pass::<ROWS>(*row);
    }
    let mut columns = [[0_i32; 8]; 8];
    for x in 0..8 {
        columns[x] = pass::<COLUMNS>(std::array::from_fn(|y| data[y * 8 + x]));
    }
    std::array::from_fn(|at| {
        let place = usize::from(ZIGZAG[at]);
        // At most 8 * 8 * (127 + 31), which fits.
        columns[place % 8][place / 8] as i16
    })
}

/// Eight points, scaled up by the square root of 8. In the first pass also by
/// `1 << PASS1_BITS`, which the second takes off.
#[inline(always)]
fn pass<const FIRST: bool>(d: [i32; 8]) -> [i32; 8] {
    // Rounds away the fraction of the constants.
    let descale = |x: i32| {
        let bits = if FIRST {
            CONST_BITS - PASS1_BITS
        } else {
            CONST_BITS + PASS1_BITS
        };
        (x + (1 << (bits - 1))) >> bits
    };
    let whole = |x: i32| {
        if FIRST {
            x << PASS1_BITS
        } else {
            (x + (1 << (PASS1_BITS - 1))) >> PASS1_BITS
        }
    };

    let (tmp0, tmp7) = (d[0] + d[7], d[0] - d[7]);
    let (tmp1, tmp6) = (d[1] + d[6], d[1] - d[6]);
    let (tmp2, tmp5) = (d[2] + d[5], d[2] - d[5]);
    let (tmp3, tmp4) = (d[3] + d[4], d[3] - d[4]);

    // The even part.
    let (tmp10, tmp13) = (tmp0 + tmp3, tmp0 - tmp3);
    let (tmp11, tmp12) = (tmp1 + tmp2, tmp1 - tmp2);
    let z1 = (tmp12 + tmp13) * 4433; // 0.541196100

    let out0 = whole(tmp10 + tmp11);
    let out4 = whole(tmp10 - tmp11);
    let out2 = descale(z1 + tmp13 * 6270); // 0.765366865
    let out6 = descale(z1 - tmp12 * 15137); // 1.847759065

    // The odd part.
    let z5 = (tmp4 + tmp6 + tmp5 + tmp7) * 9633; // 1.175875602
    let z1 = (tmp4 + tmp7) * -7373; // 0.899976223
    let z2 = (tmp5 + tmp6) * -20995; // 2.562915447
    let z3 = (tmp4 + tmp6) * -16069 + z5; // 1.961570560
    let z4 = (tmp5 + tmp7) * -3196 + z5; // 0.390180644
    let tmp4 = tmp4 * 2446; // 0.298631336
    let tmp5 = tmp5 * 16819; // 2.053119869
    let tmp6 = tmp6 * 25172; // 3.072711026
    let tmp7 = tmp7 * 12299; // 1.501321110

    [
        out0,
        descale(tmp7 + z1 + z4),
        out2,
        descale(tmp6 + z2 + z3),
        out4,
        descale(tmp5 + z2 + z4),
        out6,
        descale(tmp4 + z1 + z3),
    ]
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    #[test]
    fn agrees_with_the_definition() {
        let mut state = 1_u32;
        for round in 0..200 {
            let samples: [i16; 64] = std::array::from_fn(|at| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                match round % 3 {
                    0 => ((state >> 16) % 256) as i16 - 128,
                    1 => [-128, 127][(state >> 20) as usize & 1],
                    _ => (at / 8 * 9 + at % 8 * 7) as i16 - 60,
                }
            });
            let found = forward(&samples);
            for (at, &place) in ZIGZAG.iter().enumerate() {
                let (u, v) = (f64::from(place % 8), f64::from(place / 8));
                let mut sum = 0.0;
                for (i, &sample) in samples.iter().enumerate() {
                    let (x, y) = ((i % 8) as f64, (i / 8) as f64);
                    sum += f64::from(sample)
                        * ((2.0 * x + 1.0) * u * PI / 16.0).cos()
                        * ((2.0 * y + 1.0) * v * PI / 16.0).cos();
                }
                let scale = |k: f64| if k == 0.0 { 0.5_f64.sqrt() } else { 1.0 };
                let expected = 8.0 * 0.25 * scale(u) * scale(v) * sum;
                let error = (f64::from(found[at]) - expected).abs();
                assert!(error < 2.0, "{at}: {} for {expected}", found[at]);
            }
        }
    }
}
