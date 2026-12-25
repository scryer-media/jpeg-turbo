/*
 * Ported from src/jdcoefct.c of libjpeg-turbo (decompress_smooth_data and
 * smoothing_ok), by way of zune-jpeg at zune-image commit 4863e620. The notice
 * of that file:
 *
 * This file was part of the Independent JPEG Group's software:
 * Copyright (C) 1994-1997, Thomas G. Lane.
 * libjpeg-turbo Modifications:
 * Copyright 2009 Pierre Ossman <ossman@cendio.se> for Cendio AB
 * Copyright (C) 2010, 2015-2016, 2019-2020, 2022-2026, D. R. Commander.
 * Copyright (C) 2015, 2020, Google, Inc.
 * For conditions of distribution and use, see the accompanying README.ijg
 * file.
 *
 * README.ijg is LICENSE-IJG in this repository.
 *
 * Changes:
 * - written in Rust, for one block at a time instead of one row of blocks;
 * - the neighbouring DC values are read from the decoder's own coefficient
 *   buffer, or from a buffer that holds DC values alone;
 * - the estimates are computed in one expression each, with 64-bit products,
 *   and the ten coefficients share one loop.
 */

//! Block smoothing for progressive images whose scans did not carry every
//! low-frequency coefficient.

use core::cmp::min;

/// The coefficients the smoothing estimates, in natural order.
pub(crate) const SMOOTHING_COEFFICIENTS: [usize; 10] = [0, 1, 8, 16, 9, 2, 3, 10, 17, 24];

/// Libjpeg's progressive block smoothing, applied only to the IDCT workspace.
/// Estimated coefficients must never enter the scan buffers used by refinement
/// or retry. Precision is in zigzag order; quantization is in natural order.
pub(crate) struct ProgressiveSmoothing<'a> {
    /// The DC coefficient of block `n` is element `n * unit`.
    pub(crate) blocks: &'a [i16],
    pub(crate) unit: usize,
    pub(crate) stride: usize,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) vertical_sample: usize,
    pub(crate) imcu_rows: usize,
    pub(crate) bits: &'a [i8],
    pub(crate) quantization: &'a [i32; 64],
}

impl ProgressiveSmoothing<'_> {
    #[inline(never)]
    pub(crate) fn apply(&self, x: usize, y: usize, output: &mut [i32; 64]) {
        if x >= self.width || y >= self.height {
            return;
        }
        let change_dc = self.bits[1..10].iter().all(|&bits| bits == -1);
        if !change_dc && self.bits[1..6].iter().all(|&bits| bits == 0) {
            return;
        }

        // Match jdcoefct.c's edge extension, including encoded dummy rows
        // below the final complete iMCU row.
        let imcu_row = y / self.vertical_sample;
        let block_rows = min(
            self.vertical_sample,
            self.height - imcu_row * self.vertical_sample,
        );
        let image_row = imcu_row * block_rows + y % self.vertical_sample;
        let image_rows = block_rows * self.imcu_rows;
        let previous = if image_row > 0 { y - 1 } else { y };
        let previous_previous = if image_row > 1 { y - 2 } else { previous };
        let next = if image_row + 1 < image_rows { y + 1 } else { y };
        let next_next = if image_row + 2 < image_rows {
            y + 2
        } else {
            next
        };
        let rows = [previous_previous, previous, y, next, next_next];
        let columns = [
            x.saturating_sub(2),
            x.saturating_sub(1),
            x,
            min(x + 1, self.width - 1),
            min(x + 2, self.width - 1),
        ];
        let mut dc = [0; 25];
        for (row_index, row) in rows.into_iter().enumerate() {
            for (column_index, column) in columns.into_iter().enumerate() {
                dc[row_index * 5 + column_index] = i32::from(
                    self.blocks
                        .get((row * self.stride + column) * self.unit)
                        .copied()
                        .unwrap_or(0),
                );
            }
        }
        let [
            dc01,
            dc02,
            dc03,
            dc04,
            dc05,
            dc06,
            dc07,
            dc08,
            dc09,
            dc10,
            dc11,
            dc12,
            dc13,
            dc14,
            dc15,
            dc16,
            dc17,
            dc18,
            dc19,
            dc20,
            dc21,
            dc22,
            dc23,
            dc24,
            dc25,
        ] = dc;

        // The 5x5 estimation kernels are the same as libjpeg's
        // decompress_smooth_data. DC-only scans also interpolate DC and
        // estimate four additional AC coefficients.
        let estimates = if change_dc {
            [
                -2 * dc01 - 6 * dc02 - 8 * dc03 - 6 * dc04 - 2 * dc05 - 6 * dc06
                    + 6 * dc07
                    + 42 * dc08
                    + 6 * dc09
                    - 6 * dc10
                    - 8 * dc11
                    + 42 * dc12
                    + 152 * dc13
                    + 42 * dc14
                    - 8 * dc15
                    - 6 * dc16
                    + 6 * dc17
                    + 42 * dc18
                    + 6 * dc19
                    - 6 * dc20
                    - 2 * dc21
                    - 6 * dc22
                    - 8 * dc23
                    - 6 * dc24
                    - 2 * dc25,
                -dc01 - dc02 + dc04 + dc05 - 3 * dc06 + 13 * dc07 - 13 * dc09 + 3 * dc10 - 3 * dc11
                    + 38 * dc12
                    - 38 * dc14
                    + 3 * dc15
                    - 3 * dc16
                    + 13 * dc17
                    - 13 * dc19
                    + 3 * dc20
                    - dc21
                    - dc22
                    + dc24
                    + dc25,
                -dc01 - 3 * dc02 - 3 * dc03 - 3 * dc04 - dc05 - dc06
                    + 13 * dc07
                    + 38 * dc08
                    + 13 * dc09
                    - dc10
                    + dc16
                    - 13 * dc17
                    - 38 * dc18
                    - 13 * dc19
                    + dc20
                    + dc21
                    + 3 * dc22
                    + 3 * dc23
                    + 3 * dc24
                    + dc25,
                dc03 + 2 * dc07 + 7 * dc08 + 2 * dc09 - 5 * dc12 - 14 * dc13 - 5 * dc14
                    + 2 * dc17
                    + 7 * dc18
                    + 2 * dc19
                    + dc23,
                -dc01 + dc05 + 9 * dc07 - 9 * dc09 - 9 * dc17 + 9 * dc19 + dc21 - dc25,
                2 * dc07 - 5 * dc08 + 2 * dc09 + dc11 + 7 * dc12 - 14 * dc13
                    + 7 * dc14
                    + dc15
                    + 2 * dc17
                    - 5 * dc18
                    + 2 * dc19,
                dc07 - dc09 + 2 * dc12 - 2 * dc14 + dc17 - dc19,
                dc07 - 3 * dc08 + dc09 - dc17 + 3 * dc18 - dc19,
                dc07 - dc09 - 3 * dc12 + 3 * dc14 + dc17 - dc19,
                dc07 + 2 * dc08 + dc09 - dc17 - 2 * dc18 - dc19,
            ]
        } else {
            [
                0,
                -7 * dc11 + 50 * dc12 - 50 * dc14 + 7 * dc15,
                -7 * dc03 + 50 * dc08 - 50 * dc18 + 7 * dc23,
                -dc03 + 13 * dc08 - 24 * dc13 + 13 * dc18 - dc23,
                dc10 + dc16 - 10 * dc17 + 10 * dc19 - dc02 - dc20 + dc22 - dc24 + dc04 - dc06
                    + 10 * dc07
                    - 10 * dc09,
                -dc11 + 13 * dc12 - 24 * dc13 + 13 * dc14 - dc15,
                0,
                0,
                0,
                0,
            ]
        };
        for (index, &position) in SMOOTHING_COEFFICIENTS.iter().enumerate() {
            if index == 0 {
                if !change_dc {
                    continue;
                }
            } else if self.bits[index] == 0 || output[position] != 0 || (!change_dc && index > 5) {
                continue;
            }
            let quantization = i64::from(self.quantization[position]);
            let numerator = i64::from(self.quantization[0]) * i64::from(estimates[index]);
            let mut prediction = (numerator.abs() + (quantization << 7)) / (quantization << 8);
            if index != 0 && self.bits[index] > 0 {
                prediction = prediction.min((1_i64 << self.bits[index]) - 1);
            }
            if numerator < 0 {
                prediction = -prediction;
            }
            output[position] = i32::from(prediction as i16) * self.quantization[position];
        }
    }
}
