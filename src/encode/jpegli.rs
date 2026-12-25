// jpegli's quantization tables, and its quantizer for blocks that hide errors.
//
// Ported from jpegli, commit c7d342c25d35, `lib/jpegli/quant.cc` (the tables,
// their scaling and the dead zone), `lib/jpegli/dct-inl.h` (the quantizer) and
// `lib/jpegli/encode.cc` (the scale of the quality):
//
//   quant.cc:
//     Copyright (c) the JPEG XL Project Authors.
//
//     Use of this source code is governed by a BSD-style
//     license that can be found in the LICENSE file or at
//     https://developers.google.com/open-source/licenses/bsd
//
//   dct-inl.h:
//     Copyright (c) the JPEG XL Project Authors.
//
//     Use of this source code is governed by a BSD-style
//     license that can be found in the LICENSE file or at
//     https://developers.google.com/open-source/licenses/bsd
//
//   encode.cc:
//     Copyright (c) the JPEG XL Project Authors.
//
//     Use of this source code is governed by a BSD-style
//     license that can be found in the LICENSE file or at
//     https://developers.google.com/open-source/licenses/bsd
//
//   That licence is in LICENSE-BSD-3-Clause.
//
// SPDX-License-Identifier: BSD-3-Clause
//
// Changed here: written in Rust, for YCbCr and grey with entries of at most 255.
// The tables come out in zigzag order. Powers are computed without the C
// library, once for each exponent. The dead zone is applied to levels that are
// rounded already.

//! jpegli has one table for each component, and scales it by a distance: how far
//! the picture may be from the original, where 1 is about the least that shows.

use super::{Block, tables::ZIGZAG};

/// Up to this distance an entry grows in proportion to it.
const LINEAR_TO: f32 = 1.5;
const GLOBAL_SCALE: f32 = 1.739_660_1;
/// What all entries are multiplied by in 4:2:0.
const HALVED_SCALE: f32 = 1.22;

/// How coarse each frequency is at distance 1, for each component; row by row,
/// like the tables below.
#[rustfmt::skip]
const BASE: [[f32; 64]; 3] = [
    [
        1.239741, 1.72271151, 2.9212167, 2.8127374, 3.3398197, 3.4636038, 3.8409152, 3.86956,
        1.72271151, 2.09288944, 2.8456761, 2.7045068, 3.4407674, 3.1662324, 4.025209, 4.0353245,
        2.9212167, 2.8456761, 2.95874035, 3.3862949, 3.6195238, 3.904628, 3.7578358, 4.23744752,
        2.8127374, 2.7045068, 3.3862949, 3.3800588, 4.167987, 4.8055106, 4.784259, 4.605934,
        3.3398197, 3.4407674, 3.6195238, 4.167987, 4.579851, 4.923237, 5.574107, 5.4853334,
        3.4636038, 3.1662324, 3.904628, 4.8055106, 4.923237, 5.43936, 5.093896, 6.0872254,
        3.8409152, 4.025209, 3.7578358, 4.784259, 5.574107, 5.093896, 5.438461, 5.403736,
        3.86956, 4.0353245, 4.23744752, 4.605934, 5.4853334, 6.0872254, 5.403736, 4.377871,
    ],
    [
        2.8236198, 6.4956394, 9.31049, 10.647479, 11.074191, 17.14639, 18.463982, 29.087002,
        6.4956394, 8.890104, 8.9768958, 13.66627, 16.547072, 16.638714, 26.778397, 21.330343,
        9.31049, 8.9768958, 11.087377, 18.205482, 19.752482, 23.98566, 102.64574, 24.450989,
        10.647479, 13.66627, 18.205482, 18.628012, 16.04251, 25.049183, 25.01714, 35.79789,
        11.074191, 16.547072, 19.752482, 16.04251, 19.373483, 14.67753, 19.94696, 51.094112,
        17.14639, 16.638714, 23.98566, 25.049183, 14.67753, 31.320412, 46.357234, 67.481115,
        18.463982, 26.778397, 102.64574, 25.01714, 19.94696, 46.357234, 61.315765, 88.34665,
        29.087002, 21.330343, 24.450989, 35.79789, 51.094112, 67.481115, 88.34665, 112.16099,
    ],
    [
        2.9217255, 4.497681, 7.3563445, 6.5838915, 8.5356087, 8.7994344, 9.1883415, 9.4827,
        4.497681, 6.309549, 7.024609, 7.1564453, 8.049059, 7.012429, 6.711923, 8.380308,
        7.3563445, 7.024609, 6.8921012, 6.88282, 8.7822261, 6.877475, 7.8858176, 8.67909,
        6.5838915, 7.1564453, 6.88282, 7.0030729, 7.7223465, 7.9554257, 7.473411, 8.362933,
        8.5356087, 8.049059, 8.7822261, 7.7223465, 6.778006, 9.4849227, 9.043703, 8.053178,
        8.7994344, 7.012429, 6.877475, 7.9554257, 9.4849227, 8.607607, 9.922697, 64.25135,
        9.1883415, 6.711923, 7.8858176, 7.473411, 9.043703, 9.922697, 63.184937, 83.35294,
        9.4827, 8.380308, 8.67909, 8.362933, 8.053178, 64.25135, 83.35294, 114.89202,
    ],
];

/// What the entries for chroma are multiplied by in 4:2:0.
#[rustfmt::skip]
const HALVED_CHROMA: [f32; 64] = [
    0.4093, 0.3209, 0.3477, 0.3333, 0.3144, 0.2823, 0.3214, 0.3354,
    0.3209, 0.3111, 0.3489, 0.2801, 0.3059, 0.3119, 0.4135, 0.3445,
    0.3477, 0.3489, 0.3586, 0.3257, 0.2727, 0.3754, 0.3369, 0.3484,
    0.3333, 0.2801, 0.3257, 0.302, 0.3515, 0.341, 0.3971, 0.3839,
    0.3144, 0.3059, 0.2727, 0.3515, 0.3105, 0.3397, 0.2716, 0.3836,
    0.2823, 0.3119, 0.3754, 0.341, 0.3397, 0.3212, 0.3203, 0.0726,
    0.3214, 0.4135, 0.3369, 0.3971, 0.2716, 0.3203, 0.0798, 0.0553,
    0.3354, 0.3445, 0.3484, 0.3839, 0.3836, 0.0726, 0.0553, 0.3368,
];

/// How fast an entry grows with the distance beyond [`LINEAR_TO`].
#[rustfmt::skip]
const EXPONENT: [f32; 64] = [
    1.0, 0.51, 0.67, 0.74, 1.0, 1.0, 1.0, 1.0,
    0.51, 0.66, 0.69, 0.87, 1.0, 1.0, 1.0, 1.0,
    0.67, 0.69, 0.84, 0.83, 0.96, 1.0, 1.0, 1.0,
    0.74, 0.87, 0.83, 1.0, 1.0, 0.91, 0.91, 1.0,
    1.0, 1.0, 0.96, 1.0, 1.0, 1.0, 1.0, 1.0,
    1.0, 1.0, 1.0, 0.91, 1.0, 1.0, 1.0, 1.0,
    1.0, 1.0, 1.0, 0.91, 1.0, 1.0, 1.0, 1.0,
    1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
];

/// How much the strength adds to the dead zone, from distance 3 on.
#[rustfmt::skip]
const BIAS_FAR: [[f32; 64]; 3] = [
    [
        0.0, 0.0568, 0.388, 0.619, 0.619, 0.449, 0.449, 0.6187,
        0.0568, 0.5829, 0.6189, 0.619, 0.619, 0.719, 0.619, 0.6189,
        0.388, 0.6189, 0.619, 0.619, 0.619, 0.619, 0.6187, 0.61,
        0.619, 0.619, 0.619, 0.619, 0.589, 0.3839, 0.716, 0.619,
        0.619, 0.619, 0.619, 0.589, 0.619, 0.388, 0.586, 0.479,
        0.449, 0.719, 0.619, 0.3839, 0.388, 0.619, 0.619, 0.619,
        0.449, 0.619, 0.6187, 0.716, 0.586, 0.619, 0.6204, 0.619,
        0.6187, 0.6189, 0.61, 0.619, 0.479, 0.619, 0.619, 0.348,
    ],
    [
        0.0, 1.164, 0.9373, 1.1319, 0.8016, 0.9136, 1.153, 0.943,
        1.164, 0.9188, 0.916, 1.198, 1.183, 0.9758, 0.943, 0.943,
        0.9373, 0.916, 0.843, 1.172, 0.7083, 0.943, 0.943, 0.943,
        1.1319, 1.198, 1.172, 1.149, 0.8547, 0.943, 0.943, 0.943,
        0.8016, 1.183, 0.7083, 0.8547, 0.943, 0.943, 0.943, 0.943,
        0.9136, 0.9758, 0.943, 0.943, 0.943, 0.943, 0.943, 0.943,
        1.153, 0.943, 0.943, 0.943, 0.943, 0.943, 0.943, 0.948,
        0.943, 0.943, 0.943, 0.943, 0.943, 0.943, 0.948, 0.943,
    ],
    [
        0.0, 1.319, 0.4308, 0.446, 0.0661, 0.066, 0.266, 0.296,
        1.319, 0.328, 0.3093, 0.075, 0.0505, 0.1594, 0.306, 0.2113,
        0.4308, 0.3093, 0.306, 0.1182, 0.05, 0.306, 0.3915, 0.2426,
        0.446, 0.075, 0.1182, 0.0512, 0.05, 0.213, 0.393, 0.159,
        0.0661, 0.0505, 0.05, 0.05, 0.3055, 0.336, 0.5148, 0.5403,
        0.066, 0.1594, 0.306, 0.213, 0.336, 0.506, 0.5874, 0.306,
        0.266, 0.306, 0.3915, 0.393, 0.5148, 0.5874, 0.306, 0.306,
        0.296, 0.2113, 0.2426, 0.159, 0.5403, 0.306, 0.306, 0.306,
    ],
];

/// How much the strength adds to the dead zone, up to distance 1.
#[rustfmt::skip]
const BIAS_NEAR: [[f32; 64]; 3] = [
    [
        0.0, 0.0044, 0.2521, 0.6547, 0.8161, 0.613, 0.8841, 0.8155,
        0.0044, 0.6831, 0.6553, 0.6295, 0.7848, 0.7843, 0.8474, 0.7836,
        0.2521, 0.6553, 0.7834, 0.7829, 0.8161, 0.8072, 0.7743, 0.9242,
        0.6547, 0.6295, 0.7829, 0.8654, 0.7829, 0.6986, 0.7818, 0.7726,
        0.8161, 0.7848, 0.8161, 0.7829, 0.7471, 0.7827, 0.7843, 0.7653,
        0.613, 0.7843, 0.8072, 0.6986, 0.7827, 0.7848, 0.9508, 0.7653,
        0.8841, 0.8474, 0.7743, 0.7818, 0.7843, 0.9508, 0.7839, 0.8437,
        0.8155, 0.7836, 0.9242, 0.7726, 0.7653, 0.7653, 0.8437, 0.7819,
    ],
    [
        0.0, 1.0816, 1.0556, 1.2876, 1.1554, 1.1567, 1.8851, 0.5488,
        1.0816, 1.1537, 1.185, 1.0712, 1.1671, 2.0719, 1.0544, 1.4764,
        1.0556, 1.185, 1.287, 1.1981, 1.8181, 1.2618, 1.0564, 1.1191,
        1.2876, 1.0712, 1.1981, 1.4753, 2.0609, 1.0564, 1.2645, 1.0564,
        1.1554, 1.1671, 1.8181, 2.0609, 0.7324, 1.1163, 0.8464, 1.0564,
        1.1567, 2.0719, 1.2618, 1.0564, 1.1163, 1.004, 1.0564, 1.0564,
        1.8851, 1.0544, 1.0564, 1.2645, 0.8464, 1.0564, 1.0564, 1.0564,
        0.5488, 1.4764, 1.1191, 1.0564, 1.0564, 1.0564, 1.0564, 1.0564,
    ],
    [
        0.0, 0.5392, 0.6659, 0.8968, 0.6829, 0.6328, 0.5802, 0.4836,
        0.5392, 0.6746, 0.676, 0.6102, 0.6015, 0.6958, 0.7327, 0.4897,
        0.6659, 0.676, 0.6957, 0.6543, 0.4396, 0.633, 0.7081, 0.2583,
        0.8968, 0.6102, 0.6543, 0.5913, 0.6457, 0.5828, 0.5139, 0.3565,
        0.6829, 0.6015, 0.4396, 0.6457, 0.5633, 0.4263, 0.6371, 0.5949,
        0.6328, 0.6958, 0.633, 0.5828, 0.4263, 0.2847, 0.2909, 0.6629,
        0.5802, 0.7327, 0.7081, 0.5139, 0.6371, 0.2909, 0.6644, 0.6644,
        0.4836, 0.4897, 0.2583, 0.3565, 0.5949, 0.6629, 0.6644, 0.6644,
    ],
];

/// `x` to the power of `y`, for a positive `x`. Only operations that round the
/// same everywhere are used.
fn power(x: f64, y: f64) -> f64 {
    use std::f64::consts::{LN_2, SQRT_2};
    // x is 2^exponent times a mantissa near 1.
    let bits = x.to_bits();
    let mut exponent = f64::from((bits >> 52) as i32 - 1023);
    let mut mantissa = f64::from_bits(bits & ((1 << 52) - 1) | 1023 << 52);
    if mantissa > SQRT_2 {
        mantissa /= 2.0;
        exponent += 1.0;
    }
    let part = (mantissa - 1.0) / (mantissa + 1.0);
    let square = part * part;
    let series = (0..12)
        .rev()
        .fold(0.0, |sum, n| sum * square + 1.0 / f64::from(2 * n + 1));
    let log = (exponent + 2.0 * part * series / LN_2) * y;

    let whole = log.floor();
    let rest = (log - whole) * LN_2;
    let series = (1..20)
        .rev()
        .fold(1.0, |sum, n| 1.0 + sum * rest / f64::from(n));
    series * f64::from_bits(((whole as i64 + 1023) as u64) << 52)
}

/// The distance for a quality from 1 to 100.
fn distance(quality: u8) -> f32 {
    let quality = f32::from(quality);
    if quality >= 100.0 {
        0.01
    } else if quality >= 30.0 {
        0.1 + (100.0 - quality) * 0.09
    } else {
        53.0 / 3000.0 * quality * quality - 23.0 / 20.0 * quality + 25.0
    }
}

/// How much an entry grows at a distance.
fn scale(distance: f32, exponent: f32) -> f32 {
    if distance < LINEAR_TO {
        return distance;
    }
    let factor = power(LINEAR_TO.into(), 1.0 - f64::from(exponent)) as f32;
    let grown = factor * power(distance.into(), exponent.into()) as f32;
    grown.max(0.5 * distance)
}

/// The distance at which an entry has grown by `scale`.
fn distance_at(scale: f32, exponent: f32) -> f32 {
    if scale < LINEAR_TO {
        return scale;
    }
    let exponent = (1.0 / f64::from(exponent)) as f32;
    let factor = power(LINEAR_TO.into(), 1.0 - f64::from(exponent)) as f32;
    let distance = factor * power(scale.into(), exponent.into()) as f32;
    distance.min(2.0 * scale)
}

/// The tables of the first components, up to three, each in zigzag order.
/// `halved` says that the picture is in 4:2:0.
pub(super) fn tables(
    components: usize,
    quality: u8,
    halved: bool,
) -> impl Iterator<Item = [u8; 64]> {
    let distance = distance(quality);
    // Many places have the exponent of one before them.
    let mut scales = [0.0; 64];
    for (at, &exponent) in EXPONENT.iter().enumerate() {
        let same = EXPONENT[..at].iter().position(|&before| before == exponent);
        scales[at] = same.map_or_else(|| scale(distance, exponent), |same| scales[same]);
    }
    let table = move |component: usize| {
        ZIGZAG.map(|place| {
            let place = usize::from(place);
            let mut factor = GLOBAL_SCALE;
            if halved {
                factor *= HALVED_SCALE;
            }
            factor *= scales[place];
            if halved && component > 0 {
                factor *= HALVED_CHROMA[place];
            }
            (factor * BASE[component][place]).round().clamp(1.0, 255.0) as u8
        })
    };
    (0..components).map(table)
}

/// The distance that the tables of a picture's components are for.
fn distance_of(tables: &[[u8; 64]]) -> f32 {
    const MOST: f32 = 10_000.0;
    let (mut low, mut high) = (0.0_f32, MOST);
    for (table, base) in tables.iter().zip(&BASE) {
        // In zigzag order the bounds would be narrowed in another order, which
        // matters when they contradict each other.
        let mut entries = [0; 64];
        for (&entry, &place) in table.iter().zip(&ZIGZAG) {
            entries[usize::from(place)] = entry;
        }
        for ((&entry, &base), &exponent) in entries.iter().zip(base).zip(&EXPONENT) {
            let at = |entry: f32| distance_at(entry * (1.0 / base / GLOBAL_SCALE), exponent);
            let least = if entry > 1 {
                at(f32::from(entry) - 0.5)
            } else {
                0.0
            };
            let most = if entry < 255 {
                at(f32::from(entry) + 0.5)
            } else {
                MOST
            };
            if least <= high {
                low = low.max(least);
            }
            if most >= low {
                high = high.min(most);
            }
        }
    }
    if low == 0.0 {
        high
    } else if high == MOST {
        low
    } else {
        0.5 * (low + high)
    }
}

/// Which coefficients of a component's blocks become zero: those below a limit
/// that grows with the strength of the block.
#[derive(Clone)]
pub(super) struct DeadZone {
    /// The limits for a strength of 0, on the scale of the transform's output.
    limit: [f32; 64],
    /// What a strength of 1 adds.
    growth: [f32; 64],
}

impl DeadZone {
    /// For each component of a picture with these tables, in zigzag order.
    pub(super) fn of(tables: &[[u8; 64]]) -> Vec<Self> {
        const NEAR: f32 = 1.0;
        const FAR: f32 = 3.0;
        const OFFSET: [f32; 3] = [0.59082, 0.58146, 0.57988];

        let far = ((distance_of(tables) - NEAR) / (FAR - NEAR)).clamp(0.0, 1.0);
        let gray = tables.len() == 1;
        let of = |(component, table): (usize, &[u8; 64])| {
            let mut zone = Self {
                limit: [0.0; 64],
                growth: [0.0; 64],
            };
            for at in 1..64 {
                let place = usize::from(ZIGZAG[at]);
                let (offset, growth) = if gray {
                    (0.5, 0.5)
                } else {
                    let [far_growth, near_growth] =
                        [&BIAS_FAR, &BIAS_NEAR].map(|bias| bias[component][place]);
                    let growth = far * far_growth + (1.0 - far) * near_growth;
                    (OFFSET[component], growth)
                };
                // The output of the transform is scaled by eight.
                let divisor = f32::from(table[at]) * 8.0;
                zone.limit[at] = offset * divisor;
                zone.growth[at] = growth * divisor;
            }
            zone
        };
        tables.iter().enumerate().map(of).collect()
    }

    /// Clears the levels of the coefficients in the dead zone.
    pub(super) fn clear(&self, coefficients: &Block, strength: f32, levels: &mut Block) {
        // The limit of the DC coefficient is 0.
        let limits = self.limit.iter().zip(&self.growth);
        let limits = limits.map(|(limit, growth)| limit + growth * strength);
        for ((level, coefficient), limit) in levels.iter_mut().zip(coefficients).zip(limits) {
            let keep = f32::from(coefficient.unsigned_abs()) >= limit;
            *level = if keep { *level } else { 0 };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powers_are_near() {
        for base in [0.01, 0.5, 1.5, 7.3, 25.0] {
            for exponent in [-0.4, 0.33, 0.51, 1.0, 3.0] {
                let expected = f64::powf(base, exponent);
                let found = power(base, exponent);
                assert!((found / expected - 1.0).abs() < 1e-12, "{base}^{exponent}");
            }
        }
    }

    /// The tables tell the distance they were made for, as long as they are
    /// not all at the ends.
    #[test]
    fn tables_tell_their_distance() {
        for quality in 20..=95 {
            let tables = tables(3, quality, false).collect::<Vec<_>>();
            let (found, expected) = (distance_of(&tables), distance(quality));
            assert!((found / expected - 1.0).abs() < 0.05, "{quality}: {found}");
        }
    }

    #[test]
    fn strength_clears_more() {
        let tables = tables(3, 75, false).collect::<Vec<_>>();
        let zones = DeadZone::of(&tables);
        for (zone, table) in zones.iter().zip(&tables) {
            let block = table.map(|entry| i16::from(entry) * 6);
            let [mut few, mut many] = [[1; 64]; 2];
            zone.clear(&block, 0.0, &mut few);
            zone.clear(&block, 2.0, &mut many);
            assert_eq!(few, [1; 64]);
            assert!(many[1..].contains(&0) && many[0] == 1);
        }
    }
}
