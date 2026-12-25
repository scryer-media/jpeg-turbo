// Quantization tables and the plain quantizer.
//
// Ported from mozjpeg, commit 08265790774c, `jcparam.c` (the scaling by quality
// and the default table) and `jcdctmgr.c` (the rounding):
//
//   jcparam.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1991-1998, Thomas G. Lane.
//     Modified 2003-2008 by Guido Vollbeding.
//     Lossless JPEG Modifications:
//     Copyright (C) 1999, Ken Murchison.
//     libjpeg-turbo Modifications:
//     Copyright (C) 2009-2011, 2018, 2023-2024, D. R. Commander.
//     Copyright (C) 2014, Mozilla Corporation.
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
// Changed here: written in Rust. Tables are in zigzag order, entries are always
// limited to 255, and the division by a table entry has its own multiplier,
// which for NEON is split in two of 15 bits.

use super::{Block, kernels, tables::ZIGZAG};

/// mozjpeg's table 3, its default, which it has from ImageMagick; for luma and
/// for chroma.
#[rustfmt::skip]
pub(super) const IMAGE_MAGICK: [u16; 64] = [
    16, 16, 16, 18, 25, 37, 56, 85,
    16, 17, 20, 27, 34, 40, 53, 75,
    16, 20, 24, 31, 43, 62, 91, 135,
    18, 27, 31, 40, 53, 74, 106, 156,
    25, 34, 43, 53, 69, 94, 131, 189,
    37, 40, 62, 74, 94, 124, 169, 238,
    56, 53, 91, 106, 131, 169, 226, 311,
    85, 75, 135, 156, 189, 238, 311, 418,
];

/// The largest magnitude an AC coefficient has a code for.
pub(super) const MAX_COEFFICIENT: i32 = 1023;

/// What follows a multiplication in [`Quantizer`]: NEON has an instruction for
/// this with 15 bits, and SSE2 one with 16.
#[inline(always)]
fn shift() -> u32 {
    if cfg!(target_arch = "aarch64") && kernels::has_base() {
        15
    } else {
        16
    }
}

/// A quantization table in zigzag order, with what divides by it.
#[derive(Clone)]
pub(super) struct Quantizer {
    pub(super) table: [u8; 64],
    /// For each entry half the divisor and two factors, each of which is
    /// followed by a shift of [`shift`] bits. The divisor is eight times the
    /// entry, as the transform's output is scaled by eight.
    half: [u16; 64],
    factor: [u16; 64],
    scale: [u16; 64],
}

impl Quantizer {
    /// A table that is given row by row, scaled for a quality from 1 to 100.
    pub(super) fn scaled(basic: &[u16; 64], quality: u8) -> Self {
        let quality = u32::from(quality);
        let percent = if quality < 50 {
            5000 / quality
        } else {
            200 - quality * 2
        };
        Self::of(std::array::from_fn(|at| {
            let entry = u32::from(basic[usize::from(ZIGZAG[at])]);
            ((entry * percent + 50) / 100).clamp(1, 255) as u8
        }))
    }

    pub(super) fn of(table: [u8; 64]) -> Self {
        let divisor = table.map(|entry| u32::from(entry) * 8);
        // With `more` such that the divisor is above 2^more and at most
        // 2^(more + 1), and a shift of 15 + more bits, the factor has 15 bits.
        // n * (factor * divisor - 2^shift) is below 2^shift for an n below
        // 2^14, so the quotient is exact. The divisor is 8 to 2040, so `more` is
        // 2 to 10.
        let more = divisor.map(|divisor| (divisor - 1).ilog2());
        let whole = |shift: u32, divisor: u32| (1 << shift) / divisor + 1;
        Self {
            table,
            half: divisor.map(|divisor| (divisor / 2) as u16),
            factor: std::array::from_fn(|at| {
                (whole(15 + more[at], divisor[at]) << (shift() - 15)) as u16
            }),
            scale: more.map(|more| 1 << (shift() - more)),
        }
    }

    /// Divides by the table and rounds to the nearest, halves away from zero.
    /// The coefficients are below 2^14 - 2^10.
    #[inline]
    pub(super) fn quantize(&self, coefficients: &Block) -> Block {
        let (half, factor, scale) = (&self.half, &self.factor, &self.scale);
        #[cfg(target_arch = "aarch64")]
        let mut out = if kernels::has_base() {
            // SAFETY: every CPU that Rust's AArch64 targets are for has NEON.
            unsafe { kernels::neon::quantize(coefficients, half, factor, scale) }
        } else {
            portable(coefficients, half, factor, scale)
        };
        #[cfg(not(target_arch = "aarch64"))]
        let mut out = portable(coefficients, half, factor, scale);
        // The DC coefficient of a black block goes one further down, where the
        // divisor is 8.
        if self.table[0] == 1 && coefficients[0] <= -8 * MAX_COEFFICIENT as i16 - 4 {
            out[0] = -MAX_COEFFICIENT as i16 - 1;
        }
        out
    }
}

#[inline(always)]
fn portable(
    coefficients: &Block,
    half: &[u16; 64],
    factor: &[u16; 64],
    scale: &[u16; 64],
) -> Block {
    const MAX: u16 = MAX_COEFFICIENT as u16;
    let shifted =
        |value: u16, factor: u16| ((u32::from(value) * u32::from(factor)) >> shift()) as u16;
    let mut out = [0; 64];
    for at in 0..64 {
        let value = coefficients[at];
        let sign = value >> 15;
        let magnitude = value.unsigned_abs() + half[at];
        let level = shifted(shifted(magnitude, factor[at]), scale[at]);
        out[at] = (level.min(MAX) as i16 ^ sign) - sign;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{super::tables::ANNEX_K_LUMA, *};

    #[test]
    fn division_is_exact() {
        for entry in 1..=255_u8 {
            let quantizer = Quantizer::of([entry; 64]);
            let divisor = i32::from(entry) * 8;
            for value in (-10_240..=10_240_i16).step_by(3) {
                let found = quantizer.quantize(&[value; 64]);
                let (half, factor) = (&quantizer.half, &quantizer.factor);
                let plain = portable(&[value; 64], half, factor, &quantizer.scale);
                assert_eq!(found[1..], plain[1..]);
                let level = (i32::from(value).abs() + divisor / 2) / divisor;
                let level = level * i32::from(value.signum());
                assert_eq!(i32::from(found[1]), level.clamp(-1023, 1023));
                assert_eq!(i32::from(found[0]), level.clamp(-1024, 1023));
            }
        }
    }

    #[test]
    fn tables_scale_with_quality() {
        let table = |quality| Quantizer::scaled(&ANNEX_K_LUMA, quality).table;
        assert_eq!(table(50)[..4], [16, 11, 12, 14]);
        assert_eq!(table(75)[..4], [8, 6, 6, 7]);
        assert_eq!(table(100), [1; 64]);
        assert_eq!(table(1), [255; 64]);
    }
}
