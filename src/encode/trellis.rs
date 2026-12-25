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
// tables and arithmetic coding.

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
#[derive(Clone, Copy, Default)]
struct DcStep {
    level: [i16; MAX_DC_LEVELS],
    /// The least cost of the row up to this block, when it gets this level.
    cost: [f32; MAX_DC_LEVELS],
    /// The level of the block before in that row.
    before: [u8; MAX_DC_LEVELS],
}

/// Quantizes the blocks of a component with one table.
pub(super) struct Trellis<'a> {
    quantizer: &'a Quantizer,
    dc: &'a Codes,
    ac: &'a Codes,
    /// What an error of one is worth, for each coefficient.
    weights: [f32; 64],
    dc_levels: usize,
    steps: Vec<DcStep>,
}

impl<'a> Trellis<'a> {
    pub(super) fn new(quantizer: &'a Quantizer, dc: &'a Codes, ac: &'a Codes) -> Self {
        // The finer the table, the more error the DC coefficient can bear.
        let dc_levels = (2 + 60 / usize::from(quantizer.table[0])) | 1;
        Self {
            quantizer,
            dc,
            ac,
            weights: quantizer.table.map(|entry| {
                let entry = f64::from(entry);
                (1.0 / (entry * entry)) as f32
            }),
            dc_levels: dc_levels.min(MAX_DC_LEVELS),
            steps: Vec::new(),
        }
    }

    /// Quantizes the next row of blocks, which hold the output of the
    /// transform. `before` is the DC level of the block before the first, and
    /// becomes that of the last.
    pub(super) fn row(&mut self, blocks: &mut [Block], before: &mut i32) {
        self.steps.clear();
        for block in blocks.iter_mut() {
            let mut norm = 0.0_f32;
            for &place in &PLACE[1..] {
                let value = i32::from(block[usize::from(place)]);
                norm += (value * value) as f32;
            }
            let norm = (f64::from(norm) / 63.0) as f32;
            let lambda = (LAMBDA_SCALE / (ACTIVITY_SCALE + f64::from(norm))) as f32;
            let step = self.dc_step(block[0].into(), lambda, *before);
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
            best = usize::from(step.before[best]);
        }
    }

    /// The levels near a DC coefficient, each with the best way to it.
    fn dc_step(&self, value: i32, lambda: f32, before: i32) -> DcStep {
        let lambda = lambda * self.weights[0];
        let magnitude = value.abs();
        let divisor = 8 * i32::from(self.quantizer.table[0]);
        let nearest = (magnitude + divisor / 2) / divisor;
        let previous = self.steps.last();

        let mut step = DcStep::default();
        for at in 0..self.dc_levels {
            let level = nearest - (self.dc_levels / 2) as i32 + at as i32;
            let level = level.clamp(-MAX_COEFFICIENT, MAX_COEFFICIENT);
            let error = level * divisor - magnitude;
            let distortion = (error * error) as f32 * lambda;
            let level = if value < 0 { -level } else { level };
            step.level[at] = level as i16;

            let cost = |before: i32| {
                let bits = category(level - before);
                let rate = bits + u32::from(self.dc.length[bits as usize]);
                rate as f32 + distortion
            };
            match previous {
                None => step.cost[at] = cost(before),
                Some(previous) => {
                    step.cost[at] = f32::INFINITY;
                    for from in 0..self.dc_levels {
                        let cost = cost(previous.level[from].into()) + previous.cost[from];
                        if cost < step.cost[at] {
                            step.cost[at] = cost;
                            step.before[at] = from as u8;
                        }
                    }
                }
            }
        }
        step
    }

    /// Quantizes the AC coefficients of a block.
    fn ac_levels(&self, block: &mut Block, lambda: f32) {
        /// A coefficient that may be the one before the next.
        #[derive(Clone, Copy, Default)]
        struct Stop {
            at: usize,
            level: i16,
            /// The least cost up to here, when this one is not zero.
            cost: f32,
            /// What it costs that all up to here are zero.
            zeros: f32,
            /// The stop before in that way.
            before: usize,
        }

        let lengths = &self.ac.length;
        let long_run = u32::from(lengths[0xF0]);
        // The first stop is the start.
        let mut stops = [Stop::default(); 64];
        let mut count = 1;
        let mut zeros = 0.0_f32;
        for at in 1..64 {
            let value = i32::from(block[at]);
            let magnitude = value.abs();
            let divisor = 8 * i32::from(self.quantizer.table[at]);
            let zeros_before = zeros;
            zeros += (magnitude * magnitude) as f32 * lambda * self.weights[at];
            let nearest = ((magnitude + divisor / 2) / divisor).min(MAX_COEFFICIENT);
            if nearest == 0 {
                continue;
            }

            // The nearest level, and the largest of each category below it.
            let levels = category(nearest) as usize;
            let mut tried = [(0_i32, 0.0_f32); 10];
            for (k, tried) in tried[..levels].iter_mut().enumerate() {
                let level = if k + 1 < levels {
                    (2 << k) - 1
                } else {
                    nearest
                };
                let error = level * divisor - magnitude;
                *tried = (level, (error * error) as f32 * lambda * self.weights[at]);
            }

            let mut best = Stop {
                at,
                level: 0,
                cost: f32::INFINITY,
                zeros,
                before: 0,
            };
            for (from, stop) in stops[..count].iter().enumerate() {
                let run = at - 1 - stop.at;
                if run >= 16 && long_run == 0 {
                    continue;
                }
                let run_bits = (run / 16) as u32 * long_run;
                let way = zeros_before - stop.zeros + stop.cost;
                let lengths = &lengths[run % 16 * 16..][..16];
                for (k, &(level, distortion)) in tried[..levels].iter().enumerate() {
                    let length = u32::from(lengths[k + 1]);
                    if length == 0 {
                        continue;
                    }
                    let rate = length + k as u32 + 1 + run_bits;
                    let cost = rate as f32 + distortion + way;
                    if cost < best.cost {
                        best.cost = cost;
                        best.level = (if value < 0 { -level } else { level }) as i16;
                        best.before = from;
                    }
                }
            }
            if best.level != 0 {
                stops[count] = best;
                count += 1;
            }
        }

        let end = f32::from(lengths[0]);
        let mut last = 0;
        let mut least = zeros + end;
        for (at, stop) in stops[..count].iter().enumerate().skip(1) {
            let mut cost = stop.cost + zeros - stop.zeros;
            if stop.at < 63 {
                cost += end;
            }
            if cost < least {
                least = cost;
                last = at;
            }
        }
        block[1..].fill(0);
        while last != 0 {
            let stop = &stops[last];
            block[stop.at] = stop.level;
            last = stop.before;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{QuantTables, huffman::Table, tables::STANDARD_HUFFMAN},
        *,
    };

    #[test]
    fn levels_are_near_the_plain_ones_and_cost_no_more_bits() {
        let quantizer = Quantizer::new(QuantTables::ImageMagick, false, 75);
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
