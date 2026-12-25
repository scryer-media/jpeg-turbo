// Quantization that weighs the error against the bits.
//
// Ported from mozjpeg, commit 08265790774c, `jcdctmgr.c` (`quantize_trellis`),
// with the parameters `jcparam.c` sets by default, and the counts
// `jcphuff.c` starts from:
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
//   jcphuff.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1995-1997, Thomas G. Lane.
//     Lossless JPEG Modifications:
//     Copyright (C) 1999, Ken Murchison.
//     libjpeg-turbo Modifications:
//     Copyright (C) 2011, 2015, 2018, 2021-2022, 2024, D. R. Commander.
//     Copyright (C) 2016, 2018, 2022, Matthieu Darbois.
//     Copyright (C) 2020, Arm Limited.
//     Copyright (C) 2021, Alex Richardson.
//     Copyright (C) 2014, Mozilla Corporation.
//
//   For conditions of distribution and use, see the accompanying README.ijg
//   file.
//
// Changed here: written in Rust, on blocks in zigzag order that are quantized in
// place. What mozjpeg leaves off by default is not there: runs of blocks
// without coefficients, the weight of vertical gradients, new quantization
// tables and arithmetic coding. Costs are looked up in tables made once, ways
// that cannot be the best are passed over, for DC as well, and the first of
// equal ones is still the one taken.

//! For each block the levels are chosen that have the least sum of squared
//! error, weighted by the quantization table and the block's activity, and
//! bits, with the code lengths of a Huffman table that is given.
//!
//! No multiplication is fused with an addition, so that every processor chooses
//! the same levels. A mozjpeg compiled with fused ones differs now and then by
//! a level.

use super::{
    Block,
    bits::{Counter, TABLES},
    entropy::category,
    huffman::Codes,
    masks::nonzero,
    quant::{MAX_COEFFICIENT, Quantizer},
    tables::ZIGZAG,
};

/// What scales the error: two to the power of `lambda_log_scale1`, 14.75.
const LAMBDA_SCALE: f64 = 27_554.493_735_033_717;
/// What is added to a block's activity: two to the power of
/// `lambda_log_scale2`, 16.5.
const ACTIVITY_SCALE: f64 = 92_681.900_023_683_16;

/// Levels tried for a DC coefficient, at most.
const MAX_DC_LEVELS: usize = 9;
/// Lanes that hold them, a multiple of four.
const DC_LANES: usize = 12;
/// The largest difference of two DC levels.
const MAX_DC_DIFFERENCE: usize = 2 * MAX_COEFFICIENT as usize;

/// Where in the zigzag order each coefficient of a block, row by row, is.
const PLACE: [u8; 64] = {
    let mut place = [0; 64];
    let mut at = 0;
    while at < 64 {
        place[ZIGZAG[at] as usize] = at as u8;
        at += 1;
    }
    place
};

/// Counts to start from, so that every symbol that may be weighed gets a code.
pub(super) fn counter() -> Counter {
    let mut counter = Counter::new();
    for table in 0..TABLES {
        for run in 0..16 {
            counter.counts[table][run * 16..][..12].fill(1);
        }
    }
    counter
}

/// The levels a DC coefficient may get, for one block.
#[derive(Clone, Copy)]
struct DcStep {
    level: [i16; DC_LANES],
    /// The least cost of the row up to this block, when it gets this level.
    cost: [f32; DC_LANES],
    /// The level of the block before in that row.
    before: [i32; DC_LANES],
}

/// The coefficients that may be the ones before the next. The first entry is
/// the start of the block.
struct Stops {
    at: [u8; 64],
    level: [i16; 64],
    /// The least cost up to each, when it is not zero.
    cost: [f32; 64],
    /// What it costs that all up to it are zero.
    zeros: [f32; 64],
    /// The stop before in that way.
    before: [u8; 64],
    /// The least that any stop up to each costs more than zeros up to it.
    least: [f32; 64],
}

/// The bytes that quantizing rows of this many blocks takes.
pub(super) const fn memory(blocks: usize) -> usize {
    size_of::<Trellis<'_>>() + blocks * size_of::<DcStep>()
}

/// Quantizes the blocks of a component with one table.
pub(super) struct Trellis<'a> {
    quantizer: &'a Quantizer,
    /// The bits of each difference of DC levels, from the lowest on. A
    /// difference and its opposite take the same.
    dc_bits: [u8; 2 * MAX_DC_DIFFERENCE + DC_LANES],
    /// How many bits more the dearest of these takes than the cheapest.
    dc_spread: f32,
    /// The bits of a level by the zeros before it, up to 15, and its category,
    /// less one. Infinite where there is no code.
    ac_bits: [[f32; 10]; 16],
    /// The least and the most of each category.
    ac_least: [f32; 10],
    ac_most: [f32; 10],
    /// The bits of 16 zeros before a level, or 0 when there is no code for them.
    long_run: u32,
    /// The bits of the end of a block.
    end: f32,
    /// What an error of one is worth, for each coefficient.
    weights: [f32; 64],
    dc_levels: usize,
    steps: Vec<DcStep>,
    stops: Stops,
}

impl<'a> Trellis<'a> {
    pub(super) fn new(quantizer: &'a Quantizer, dc: &Codes, ac: &Codes) -> Self {
        // The finer the table, the more error the DC coefficient can bear.
        let dc_levels = (2 + 60 / usize::from(quantizer.table[0])) | 1;
        let mut dc_bits = [0; 2 * MAX_DC_DIFFERENCE + DC_LANES];
        let (mut from, mut bits) = (0, 0);
        let (mut fewest, mut most) = (u8::MAX, 0);
        while from <= MAX_DC_DIFFERENCE {
            let to = ((1 << bits) - 1).min(MAX_DC_DIFFERENCE);
            let all = bits as u8 + dc.length[bits];
            dc_bits[MAX_DC_DIFFERENCE + from..=MAX_DC_DIFFERENCE + to].fill(all);
            dc_bits[MAX_DC_DIFFERENCE - to..=MAX_DC_DIFFERENCE - from].fill(all);
            (fewest, most) = (all.min(fewest), all.max(most));
            (from, bits) = (to + 1, bits + 1);
        }
        let ac_bits: [[f32; 10]; 16] = std::array::from_fn(|run| {
            std::array::from_fn(|k| match ac.length[run * 16 + k + 1] {
                0 => f32::INFINITY,
                length => f32::from(length + k as u8 + 1),
            })
        });
        let over_runs = |pick: fn(f32, f32) -> f32| {
            std::array::from_fn(|k| {
                let bits = ac_bits.iter().map(|bits| bits[k]);
                bits.reduce(pick).unwrap_or(f32::INFINITY)
            })
        };
        Self {
            quantizer,
            dc_bits,
            dc_spread: f32::from(most - fewest),
            ac_bits,
            ac_least: over_runs(f32::min),
            ac_most: over_runs(f32::max),
            long_run: ac.length[0xF0].into(),
            end: ac.length[0].into(),
            weights: quantizer.table.map(|entry| {
                let entry = f64::from(entry);
                (1.0 / (entry * entry)) as f32
            }),
            dc_levels: dc_levels.min(MAX_DC_LEVELS),
            steps: Vec::new(),
            stops: Stops {
                at: [0; 64],
                level: [0; 64],
                cost: [0.0; 64],
                zeros: [0.0; 64],
                before: [0; 64],
                least: [0.0; 64],
            },
        }
    }

    /// Quantizes the next row of blocks, which hold the output of the
    /// transform. `before` is the DC level of the block before the first, and
    /// becomes that of the last.
    pub(super) fn row(&mut self, blocks: &mut [Block], before: &mut i32) {
        #[cfg(target_arch = "x86_64")]
        if super::kernels::has_avx2() {
            // Without fused operations, which would round otherwise.
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
            fn wide(this: &mut Trellis<'_>, blocks: &mut [Block], before: &mut i32) {
                this.row_with(blocks, before);
            }
            // SAFETY: the CPU has these features.
            return unsafe { wide(self, blocks, before) };
        }
        self.row_with(blocks, before);
    }

    #[inline(always)]
    fn row_with(&mut self, blocks: &mut [Block], before: &mut i32) {
        self.steps.clear();
        self.steps.reserve_exact(blocks.len());
        for block in blocks.iter_mut() {
            let norm = (f64::from(energy(block)) / 63.0) as f32;
            let lambda = (LAMBDA_SCALE / (ACTIVITY_SCALE + f64::from(norm))) as f32;
            let step = match self.dc_levels {
                0..=4 => self.dc_step::<4>(block[0].into(), lambda, *before),
                5..=8 => self.dc_step::<8>(block[0].into(), lambda, *before),
                _ => self.dc_step::<DC_LANES>(block[0].into(), lambda, *before),
            };
            self.steps.push(step);
            self.ac_levels(block, lambda);
        }

        let Some(last) = self.steps.last() else {
            return;
        };
        let mut best = 0;
        for at in 1..self.dc_levels {
            if last.cost[at] < last.cost[best] {
                best = at;
            }
        }
        *before = last.level[best].into();
        for (block, step) in blocks.iter_mut().zip(&self.steps).rev() {
            block[0] = step.level[best];
            best = step.before[best] as usize;
        }
    }

    /// The levels near a DC coefficient, each with the best way to it. `N` is
    /// at least the number of levels that are tried; what is computed for the
    /// lanes above that number is not used.
    #[inline(always)]
    fn dc_step<const N: usize>(&self, value: i32, lambda: f32, before: i32) -> DcStep {
        let lambda = lambda * self.weights[0];
        let magnitude = value.abs();
        let divisor = 8 * i32::from(self.quantizer.table[0]);
        let nearest = (magnitude + divisor / 2) / divisor;
        let lowest = nearest - (self.dc_levels / 2) as i32;

        // Magnitudes, or their opposites for a negative value.
        let level: [i32; N] =
            std::array::from_fn(|at| (lowest + at as i32).clamp(-MAX_COEFFICIENT, MAX_COEFFICIENT));
        let distortion: [f32; N] = std::array::from_fn(|at| {
            let error = level[at] * divisor - magnitude;
            (error * error) as f32 * lambda
        });
        let sign = if value < 0 { -1 } else { 1 };
        // Without a clamp the levels follow one another, and so do their bits
        // in the table.
        let in_order = lowest + N as i32 - 1 <= MAX_COEFFICIENT;
        let bits = |before: i32| -> [u8; N] {
            let place = |level: i32| (level - sign * before + MAX_DC_DIFFERENCE as i32) as usize;
            if in_order {
                let bits = &self.dc_bits[place(level[0])..][..N];
                std::array::from_fn(|at| bits[at])
            } else {
                std::array::from_fn(|at| self.dc_bits[place(level[at])])
            }
        };

        let mut cost = [f32::INFINITY; N];
        let mut from_which = [0_i32; N];
        if let Some(previous) = self.steps.last() {
            // A way that is behind the best one by more than the bits can make up
            // for is never taken. The one is for rounding, which takes less than
            // a half from sums this small.
            let ways = &previous.cost[..self.dc_levels];
            let least = ways
                .iter()
                .fold(f32::INFINITY, |least, &way| least.min(way));
            let limit = if least < 1e6 {
                least + self.dc_spread + 1.0
            } else {
                f32::INFINITY
            };
            for from in 0..self.dc_levels {
                let way = previous.cost[from];
                if way > limit {
                    continue;
                }
                let bits = bits(previous.level[from].into());
                for at in 0..N {
                    let new = f32::from(bits[at]) + distortion[at] + way;
                    let better = new < cost[at];
                    cost[at] = if better { new } else { cost[at] };
                    from_which[at] = if better { from as i32 } else { from_which[at] };
                }
            }
        } else {
            let bits = bits(before);
            cost = std::array::from_fn(|at| f32::from(bits[at]) + distortion[at]);
        }
        let mut step = DcStep {
            level: [0; DC_LANES],
            cost: [0.0; DC_LANES],
            before: [0; DC_LANES],
        };
        for at in 0..N {
            step.level[at] = (sign * level[at]) as i16;
        }
        step.cost[..N].copy_from_slice(&cost);
        step.before[..N].copy_from_slice(&from_which);
        step
    }

    /// Quantizes the AC coefficients of a block.
    #[inline(always)]
    fn ac_levels(&mut self, block: &mut Block, lambda: f32) {
        let nearest = self.quantizer.quantize(block);
        let mut present = nonzero(&nearest) & !1;
        if present == 0 {
            block[1..].fill(0);
            return;
        }

        // What it costs that a coefficient is zero, and that all before one are.
        let mut zero = [0.0_f32; 64];
        for at in 0..64 {
            let value = i32::from(block[at]);
            zero[at] = (value * value) as f32 * lambda * self.weights[at];
        }
        zero[0] = 0.0;
        let mut zeros_before = [0.0_f32; 64];
        let mut zeros = 0.0_f32;
        for (before, zero) in zeros_before.iter_mut().zip(&zero) {
            *before = zeros;
            zeros += zero;
        }

        // Whether every sum is so small that rounding takes less than a half
        // from it.
        let exact = zeros < 1e6;

        // The first stop is the start.
        let stops = &mut self.stops;
        let mut count = 1;
        while present != 0 {
            let at = present.trailing_zeros() as usize & 63;
            present &= present - 1;
            let magnitude = i32::from(block[at]).abs();
            let divisor = 8 * i32::from(self.quantizer.table[at]);
            let nearest = i32::from(nearest[at]).abs();
            let weight = self.weights[at];

            // The nearest level, and the largest of each category below it.
            let last = (category(nearest) as usize - 1).min(9);
            let distortion = |level: i32| {
                let error = level * divisor - magnitude;
                (error * error) as f32 * lambda * weight
            };
            let mut distortions = [0.0_f32; 10];
            distortions[last] = distortion(nearest);
            // The least any way to this coefficient adds to what was before.
            let mut least = self.ac_least[last] + distortions[last];
            // The more a level is below the nearest, the larger the error. Once
            // the error alone is over a bit more than the last category costs at
            // most, that category and those below it are never chosen.
            let mut first = last;
            let most = self.ac_most[last] + distortions[last] + 1.0;
            while first > 0 {
                let k = first - 1;
                distortions[k] = distortion((2 << k) - 1);
                if exact && most < 1e6 && distortions[k] > most {
                    break;
                }
                least = least.min(self.ac_least[k] + distortions[k]);
                first = k;
            }

            // The last stops are the most likely ones, so they come first. Of
            // equal costs the one with the earliest stop counts, and with the
            // lowest level.
            let before = zeros_before[at];
            let (mut best_cost, mut best_k, mut best_from) = (f32::MAX, usize::MAX, 0);
            for from in (0..count).rev() {
                // No stop up to this one can do it. The one is for rounding.
                if exact && before + stops.least[from] + least > best_cost + 1.0 {
                    break;
                }
                let way = before - stops.zeros[from] + stops.cost[from];
                if least + way > best_cost {
                    continue;
                }
                let run = at - 1 - usize::from(stops.at[from]);
                if run >= 16 && self.long_run == 0 {
                    continue;
                }
                let run_bits = ((run / 16) as u32 * self.long_run) as f32;
                let bits = &self.ac_bits[run % 16];
                let (mut cost, mut chosen) = (f32::INFINITY, 0);
                for k in first..=last {
                    let new = bits[k] + run_bits + distortions[k] + way;
                    if new < cost {
                        (cost, chosen) = (new, k);
                    }
                }
                if cost <= best_cost {
                    (best_cost, best_k, best_from) = (cost, chosen, from);
                }
            }
            if best_k != usize::MAX {
                let level = if best_k == last {
                    nearest
                } else {
                    (2 << best_k) - 1
                };
                stops.at[count] = at as u8;
                stops.level[count] = (if block[at] < 0 { -level } else { level }) as i16;
                stops.cost[count] = best_cost;
                stops.zeros[count] = before + zero[at];
                stops.before[count] = best_from as u8;
                let more = stops.cost[count] - stops.zeros[count];
                stops.least[count] = stops.least[count - 1].min(more);
                count += 1;
            }
        }

        let mut last = 0;
        let mut least = zeros + self.end;
        for at in 1..count {
            let mut cost = stops.cost[at] + zeros - stops.zeros[at];
            if stops.at[at] < 63 {
                cost += self.end;
            }
            if cost < least {
                least = cost;
                last = at;
            }
        }
        block[1..].fill(0);
        while last != 0 {
            block[usize::from(stops.at[last]) & 63] = stops.level[last];
            last = usize::from(stops.before[last]);
        }
    }
}

/// The sum of the squares of the AC coefficients, added up row by row and
/// rounded at each step.
fn energy(block: &Block) -> f32 {
    let mut sum = 0_u64;
    for &value in block {
        sum += (i32::from(value) * i32::from(value)) as u64;
    }
    let dc = i64::from(block[0]);
    sum -= (dc * dc) as u64;
    // Up to here every number is a float, so nothing is rounded in any order.
    if sum <= 1 << 24 {
        return sum as f32;
    }
    let mut norm = 0.0_f32;
    for &place in &PLACE[1..] {
        let value = i32::from(block[usize::from(place)]);
        norm += (value * value) as f32;
    }
    norm
}

#[cfg(test)]
mod tests {
    use super::{
        super::{huffman::Table, quant::IMAGE_MAGICK, tables::STANDARD_HUFFMAN},
        *,
    };

    #[test]
    fn levels_are_near_the_plain_ones_and_cost_no_more_bits() {
        let quantizer = Quantizer::scaled(&IMAGE_MAGICK, 75);
        let [dc, ac] = STANDARD_HUFFMAN[0]
            .each_ref()
            .map(|t| Table::from(t).codes());
        let mut trellis = Trellis::new(&quantizer, &dc, &ac);
        let mut state = 7_u32;
        let mut blocks: Vec<Block> = (0..100)
            .map(|_| {
                std::array::from_fn(|at| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let range = 4000 / (at as i32 + 1);
                    ((state >> 8) as i32 % (range + 1) - range / 2) as i16
                })
            })
            .collect();
        let plain: Vec<Block> = blocks.iter().map(|b| quantizer.quantize(b)).collect();
        trellis.row(&mut blocks, &mut 0);
        let (mut fewer, mut same) = (0, 0);
        for (found, plain) in blocks.iter().zip(&plain) {
            assert!((found[0] - plain[0]).abs() <= 4);
            for (&found, &plain) in found.iter().zip(plain).skip(1) {
                assert!(found.abs() <= plain.abs() && found * plain >= 0);
                fewer += usize::from(found != plain);
                same += usize::from(found == plain);
            }
        }
        assert!(fewer > 0 && same > fewer);
    }
}
