// How much each block hides, for adaptive quantization.
//
// Ported from jpegli, commit c7d342c25d35, `lib/jpegli/adaptive_quantization.cc`:
//
//   adaptive_quantization.cc:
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
// Changed here: written in Rust. Luma has 8 bits, so what
// depends on a single sample comes from a table, and all sums are made as the
// rows come, with no more than two of them held. Each step takes a whole row, and
// the four least of nine values are found by sorting threes.

//! The strength of a block says how much of its fine detail nobody misses: 0 in
//! a flat area, more in a busy one. It is made from the luma samples of the
//! block and of a few rows and columns around it.
//!
//! The strengths of a row of blocks are there once the fifth row of samples
//! below it is.
//!
//! No multiplication is fused with an addition, so that every processor finds
//! the same strengths.

/// What takes a sample to the range from 0 to 1.
const SCALE: f32 = 1.0 / 255.0;
/// The logarithm of 2.
const LN_2: f32 = 0.693_147_2;

const GAMMA_MUL: f32 = 226.048_045;
const GAMMA_MUL2: f32 = 1.0 / 73.377_13;
const GAMMA_RETURN: f32 = GAMMA_MUL2 * 18.658_093 * LN_2;
const GAMMA_OFFSET: f32 = 7.146_724_7;

/// The parts of the slope below, whose value is `(a * v² + b) / (c * v³ + d)`.
const SLOPE: [f32; 4] = {
    const EPSILON: f32 = 1e-2;
    [
        GAMMA_RETURN * 3.0 * GAMMA_MUL,
        EPSILON / SCALE / SCALE,
        LN_2 * GAMMA_MUL * SCALE * SCALE,
        (GAMMA_OFFSET * LN_2 + EPSILON) / SCALE,
    ]
};

/// The slope of a cube root against that of the eye's own response, at a
/// brightness from 0 to 255.
fn slope(brightness: f32) -> f32 {
    let [a, b, c, d] = SLOPE;
    let square = brightness * brightness;
    (a * square + b) / (c * brightness * square + d)
}

/// The base-2 logarithm of a positive number, to about 4e-6.
fn log2(x: f32) -> f32 {
    const P: [f32; 3] = [-1.850_383_3e-6, 1.428_716_05, 0.742_458_733];
    const Q: [f32; 3] = [0.990_328_14, 1.009_671_86, 0.174_093_43];
    let bits = x.to_bits() as i32;
    // The mantissa is brought to between 2/3 and 4/3.
    let exponent = (bits - 0x3F2A_AAAB) >> 23;
    let x = f32::from_bits((bits - (exponent << 23)) as u32) - 1.0;
    let above = (P[2] * x + P[1]) * x + P[0];
    let below = (Q[2] * x + Q[1]) * x + Q[0];
    above / below + exponent as f32
}

/// Two to the power of `x`, to about 3e-7 of it.
fn pow2(x: f32) -> f32 {
    // Far outside of what is asked for, and in the range of an exponent.
    let x = x.clamp(-126.0, 126.0);
    let whole = x.floor();
    let scale = f32::from_bits(((whole as i32 + 127) << 23) as u32);
    let x = x - whole;
    let above = ((x + 10.174_906_3) * x + 48.868_78) * x + 98.550_66;
    let below = ((x * 0.210_242_96 - 0.022_232_886) * x - 19.441_5) * x + 98.550_663;
    above * scale / below
}

/// How strongly the local contrast hides errors, as an exponent.
fn mask(erosion: f32) -> f32 {
    const OFFSET: f32 = 2.192_574;
    let v = (erosion * 0.747_604_222).max(1e-3);
    let v2 = 1.0 / (v + 305.040_357);
    let v3 = 1.0 / (v * v + OFFSET);
    let v4 = 1.0 / (v * v + 0.25 * OFFSET);
    -0.741_749_94 + (3.235_325_8 * v4 + (12.906_028_3 * v2 + 5.022_031_3 * v3))
}

/// What is known of a row of blocks once its own rows of samples have come: for
/// each column of samples the sums over eight rows.
struct Sums {
    /// Differences to the sample on the left, and to that above, of which there
    /// are at most eight and seven.
    across: Vec<u16>,
    down: Vec<u16>,
    /// The slopes at each sample.
    slopes: Vec<f32>,
}

/// Makes the strengths of a component's blocks from its rows of samples.
pub(super) struct Field {
    /// Blocks in a row.
    blocks: usize,
    /// Rows of samples taken so far.
    rows: usize,
    /// The last two of them.
    above: Vec<u8>,
    row: Vec<u8>,
    /// For each value of a sample, what its difference to its neighbours is
    /// multiplied by, and its part of [`Sums::slopes`].
    parts: Box<[[f32; 2]; 256]>,
    /// The first of these for the last row.
    weights: Vec<f32>,
    /// The sums of the rows of a cell that have come, for each sample.
    differences: Vec<f32>,
    /// The means of cells of 4 by 4 samples: the last four rows of cells, with
    /// one more on either side. A row's place is its number modulo 4.
    cells: [Vec<f32>; 4],
    /// How many rows of cells are there.
    cell_rows: usize,
    /// For each cell of two rows, the least around it.
    eroded: [Vec<f32>; 2],
    /// For the last two rows of blocks, which take turns.
    sums: [Sums; 2],
    kernels: Kernels,
    /// What takes a block's exponent to its strength.
    factor: f32,
    offset: f32,
    strengths: Vec<f32>,
}

impl Field {
    /// For rows of `blocks` blocks. `entry` is the second one of the luma
    /// quantization table; the coarser that is, the less the strengths differ.
    pub(super) fn new(blocks: usize, entry: u8) -> Self {
        const QUANT: f32 = 0.841;
        const BASE: f32 = 0.48 * QUANT;
        const RAMP: [f32; 2] = [9.0, 65.0];
        let entry = f32::from(entry);
        let damp = (1.0 - (entry - RAMP[0]) / (RAMP[1] - RAMP[0])).clamp(0.0, 1.0);

        let parts = |sample: usize| {
            let at = |offset: f32| slope(sample as f32 + offset);
            [1.0 / at(0.019 / SCALE), at(0.16 / SCALE)]
        };
        let width = blocks * 8;
        Self {
            blocks,
            rows: 0,
            above: vec![0; width],
            row: vec![0; width],
            parts: Box::new(std::array::from_fn(parts)),
            weights: vec![0.0; width],
            differences: vec![0.0; width],
            cells: std::array::from_fn(|_| vec![0.0; blocks * 2 + 2]),
            cell_rows: 0,
            eroded: std::array::from_fn(|_| vec![0.0; blocks * 2]),
            sums: std::array::from_fn(|_| Sums {
                across: vec![0; width],
                down: vec![0; width],
                slopes: vec![0.0; width],
            }),
            kernels: Kernels::best(),
            factor: QUANT * damp,
            offset: (1.0 - damp) * BASE,
            strengths: Vec::new(),
        }
    }

    /// The bytes it holds for rows of `blocks` blocks, when the strengths of
    /// `rows` rows of them are kept.
    pub(super) const fn memory(blocks: usize, rows: usize) -> usize {
        // For each sample two rows of them, a weight, a sum, and twice the three
        // sums of a block; for each cell four rows, and one eroded.
        let row = blocks * 8 * (2 + 4 + 4 + 2 * 8) + blocks * 2 * 4 * 6 + 4 * 2 * 4;
        row + 2 * 256 * 4 + blocks * rows * 4
    }

    /// The strengths that are there, row by row.
    pub(super) fn strengths(&self) -> &[f32] {
        &self.strengths
    }

    /// Forgets the first `rows` rows of strengths.
    pub(super) fn forget(&mut self, rows: usize) {
        let end = (rows * self.blocks).min(self.strengths.len());
        self.strengths.drain(..end);
    }

    /// Takes the next row of samples, which fills the blocks.
    pub(super) fn push(&mut self, row: &[u8]) {
        let row = &row[..self.blocks * 8];
        if self.rows > 0 {
            self.contrasts(row);
        }
        std::mem::swap(&mut self.above, &mut self.row);
        self.row.copy_from_slice(row);
        if self.rows == 0 {
            // Above the picture its first row goes on.
            self.above.copy_from_slice(row);
        }
        self.add();
        self.rows += 1;
    }

    /// Ends the picture, whose last row goes on until there are `height` rows,
    /// a multiple of 8.
    pub(super) fn finish(&mut self, height: usize) {
        let last = self.row.clone();
        while self.rows < height {
            self.push(&last);
        }
        self.contrasts(&last);
        // Below the last row of cells it goes on.
        let [from, to] = [self.cell_rows - 1, self.cell_rows].map(|row| row % 4);
        self.cells[to] = self.cells[from].clone();
        self.cell_rows += 1;
        self.erode();
    }

    /// Adds the last row to the sums of its blocks.
    fn add(&mut self) {
        let y = self.rows % 8;
        let sums = &mut self.sums[self.rows / 8 % 2];
        if y == 0 {
            sums.across.fill(0);
            sums.down.fill(0);
            sums.slopes.fill(0.0);
        }
        // The difference across the edge of a block is left out later.
        (self.kernels.differ)(&mut sums.across[1..], &self.row[1..], &self.row);
        if y > 0 {
            (self.kernels.differ)(&mut sums.down, &self.row, &self.above);
        }
        let weights = self.weights.as_chunks_mut::<4>().0.iter_mut();
        let weights = weights.zip(sums.slopes.as_chunks_mut::<4>().0);
        for (samples, (weights, sums)) in self.row.as_chunks::<4>().0.iter().zip(weights) {
            let parts = samples.map(|sample| self.parts[usize::from(sample)]);
            *weights = parts.map(|[weight, _]| weight);
            for (sum, [_, slope]) in sums.iter_mut().zip(parts) {
                *sum += slope;
            }
        }
    }

    /// Weighs how far each sample of the last row is from the mean of the four
    /// around it, now that the row below is there.
    fn contrasts(&mut self, below: &[u8]) {
        let y = self.rows - 1;
        if y.is_multiple_of(4) {
            self.differences.fill(0.0);
        }
        let rows = [&self.above[..], &self.row, below];
        (self.kernels.contrast)(&mut self.differences, &self.weights, rows);

        if y % 4 == 3 {
            let cells = &mut self.cells[self.cell_rows % 4];
            let count = cells.len() - 2;
            let sums = self.differences.as_chunks::<4>().0;
            for (cell, sums) in cells[1..].iter_mut().zip(sums) {
                *cell = (sums[0] + sums[1] + sums[2] + sums[3]) * 0.25;
            }
            cells[0] = cells[1];
            cells[count + 1] = cells[count];
            self.cell_rows += 1;
            if self.cell_rows >= 3 && self.cell_rows % 2 == 1 {
                self.erode();
            }
        }
    }

    /// Makes a row of strengths, when the row of cells below it is there.
    fn erode(&mut self) {
        let block_row = (self.cell_rows - 3) / 2;
        let row = |number: usize| &self.cells[number % 4][..];
        let first = block_row * 2;
        // Above the first row of cells it goes on.
        let above = row(first.saturating_sub(1));
        let [cells, next, below] = [first, first + 1, first + 2].map(row);
        let [upper, lower] = &mut self.eroded;
        (self.kernels.erode)(upper, [above, cells, next]);
        (self.kernels.erode)(lower, [cells, next, below]);

        let sums = &self.sums[block_row % 2];
        let blocks = sums.across.as_chunks::<8>().0.iter();
        let blocks = blocks.zip(sums.down.as_chunks::<8>().0);
        let blocks = blocks.zip(sums.slopes.as_chunks::<8>().0);
        let eroded = upper.as_chunks::<2>().0.iter();
        let eroded = eroded.zip(lower.as_chunks::<2>().0);
        for (((across, down), slopes), (upper, lower)) in blocks.zip(eroded) {
            let across: u32 = across[1..].iter().map(|&sum| u32::from(sum)).sum();
            let down: u32 = down.iter().map(|&sum| u32::from(sum)).sum();
            let level = level(
                lower[0] + lower[1] + upper[0] + upper[1],
                across + down,
                slopes.iter().sum(),
            );
            let level = level * self.factor + self.offset;
            self.strengths.push((0.6 / level - 1.0).max(0.0));
        }
    }
}

/// The steps that take a whole row at a time. All of them give the same values.
#[derive(Clone, Copy)]
struct Kernels {
    /// Adds the differences of two rows to the sums.
    differ: fn(&mut [u16], &[u8], &[u8]),
    /// Adds the contrasts of the middle one of three rows, whose weights are
    /// given, to the sums.
    contrast: fn(&mut [f32], &[f32], [&[u8]; 3]),
    /// Makes for each cell of the middle one of three rows a mean of the four
    /// least of the nine around it. The rows have one cell more on either side.
    erode: fn(&mut [f32], [&[f32]; 3]),
}

impl Kernels {
    /// With the vectors that every processor of the architecture has.
    const PORTABLE: Self = Self {
        differ,
        contrast,
        erode,
    };

    fn best() -> Self {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            return avx2::KERNELS;
        }
        Self::PORTABLE
    }
}

#[inline(always)]
fn differ(sums: &mut [u16], one: &[u8], other: &[u8]) {
    for ((sum, one), other) in sums.iter_mut().zip(one).zip(other) {
        *sum += u16::from(one.abs_diff(*other));
    }
}

#[inline(always)]
fn contrast(sums: &mut [f32], weights: &[f32], [above, row, below]: [&[u8]; 3]) {
    const LIMIT: f32 = 0.2;
    const OFFSET: f32 = 28.0;
    /// The square root of 211.50759899638012e8.
    const FACTOR: f32 = 145_433.01;

    let of = |weight: f32, [sample, left, right, above, below]: [u8; 5]| {
        let [sample, left, right, above, below] =
            [sample, left, right, above, below].map(i16::from);
        // Exact, as the difference to the mean is a multiple of a quarter.
        let difference = f32::from(sample * 4 - (left + right + above + below)) * 0.25;
        let weighed = weight * difference;
        let square = weighed * weighed;
        let square = if square < LIMIT { square } else { LIMIT };
        0.25 * (square * FACTOR + OFFSET).sqrt()
    };
    let length = sums.len();
    let last = length - 1;
    let (weights, above) = (&weights[..length], &above[..length]);
    let (row, below) = (&row[..length], &below[..length]);
    sums[0] += of(weights[0], [row[0], row[0], row[1], above[0], below[0]]);
    let inner = sums[1..last].iter_mut().zip(&weights[1..last]);
    let inner = inner.zip(&row[1..last]).zip(&row[..last - 1]);
    let inner = inner.zip(&row[2..]).zip(&above[1..last]);
    for (((((sum, weight), sample), left), right), (above, below)) in inner
        .zip(&below[1..last])
        .map(|((rest, above), below)| (rest, (above, below)))
    {
        *sum += of(*weight, [*sample, *left, *right, *above, *below]);
    }
    let around = [
        row[last],
        row[last - 1],
        row[last],
        above[last],
        below[last],
    ];
    sums[last] += of(weights[last], around);
}

#[inline(always)]
fn erode(out: &mut [f32], rows: [&[f32]; 3]) {
    let length = out.len();
    let from = |row: usize, column: usize| &rows[row][column..][..length];
    let (a, b, c) = (from(0, 0), from(0, 1), from(0, 2));
    let (d, e, f) = (from(1, 0), from(1, 1), from(1, 2));
    let (g, h, i) = (from(2, 0), from(2, 1), from(2, 2));
    for (at, out) in out.iter_mut().enumerate() {
        // Sorted from top to bottom, and then from left to right, which leaves
        // each column sorted.
        let [a, d, g] = sorted([a[at], d[at], g[at]]);
        let [b, e, h] = sorted([b[at], e[at], h[at]]);
        let [c, f, i] = sorted([c[at], f[at], i[at]]);
        let ([a, b, c], [d, e, _]) = (sorted([a, b, c]), sorted([d, e, f]));
        let g = less(less(g, h), i);
        // `a` is the least. The next is `b` or `d`, and the two after that are
        // the other one of these, `c`, `e` or `g`, and `e` is never before it.
        let (second, other) = (less(b, d), more(b, d));
        let (corner, far) = (less(c, g), more(c, g));
        let third = less(other, corner);
        let fourth = less(more(other, corner), less(e, far));
        *out = 0.125 * a + 0.075 * second + (0.06 * third + 0.05 * fourth);
    }
}

#[inline(always)]
fn sorted([a, b, c]: [f32; 3]) -> [f32; 3] {
    let (a, b) = (less(a, b), more(a, b));
    let (b, c) = (less(b, c), more(b, c));
    [less(a, b), more(a, b), c]
}

/// The lesser of two numbers, none of which is a NaN or a zero below zero.
#[inline(always)]
fn less(a: f32, b: f32) -> f32 {
    // Each processor has one instruction for one of these.
    if cfg!(target_arch = "aarch64") {
        a.min(b)
    } else if a < b {
        a
    } else {
        b
    }
}

/// The greater one.
#[inline(always)]
fn more(a: f32, b: f32) -> f32 {
    if cfg!(target_arch = "aarch64") {
        a.max(b)
    } else if a > b {
        a
    } else {
        b
    }
}

/// The same steps with wider vectors.
#[cfg(target_arch = "x86_64")]
mod avx2 {
    use super::Kernels;

    /// Only for a processor that has AVX2.
    pub(super) const KERNELS: Kernels = Kernels {
        // SAFETY: `Kernels::best` hands these out once the processor is known to
        // have AVX2, which is all that the functions ask for.
        differ: |sums, one, other| unsafe { differ(sums, one, other) },
        // SAFETY: as above.
        contrast: |sums, weights, rows| unsafe { contrast(sums, weights, rows) },
        // SAFETY: as above.
        erode: |out, rows| unsafe { erode(out, rows) },
    };

    #[target_feature(enable = "avx2")]
    fn differ(sums: &mut [u16], one: &[u8], other: &[u8]) {
        super::differ(sums, one, other);
    }

    #[target_feature(enable = "avx2")]
    fn contrast(sums: &mut [f32], weights: &[f32], rows: [&[u8]; 3]) {
        super::contrast(sums, weights, rows);
    }

    #[target_feature(enable = "avx2")]
    fn erode(out: &mut [f32], rows: [&[f32]; 3]) {
        super::erode(out, rows);
    }
}

/// How little a block hides: from its cells, the differences between its
/// samples and their slopes.
fn level(erosion: f32, differences: u32, slopes: f32) -> f32 {
    const DIFFERENCES: f32 = -2.005_219_2 * SCALE / 112.0;
    const SLOPES: f32 = -0.155_268_78 * LN_2;
    const SLOPE_SCALE: f32 = SCALE / 64.0;
    let mut exponent = mask(erosion);
    exponent += differences as f32 * DIFFERENCES;
    exponent += SLOPES * log2(slopes * SLOPE_SCALE);
    pow2(exponent * (1.0 / LN_2))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The strengths of a picture whose samples `of` gives.
    fn field(blocks: usize, height: usize, entry: u8, of: impl Fn(usize, usize) -> u8) -> Field {
        let mut field = Field::new(blocks, entry);
        for y in 0..height {
            let row: Vec<u8> = (0..blocks * 8).map(|x| of(x, y)).collect();
            field.push(&row);
        }
        field.finish(height.next_multiple_of(8));
        field
    }

    fn noise(x: usize, y: usize) -> u8 {
        let mixed = (x * 7919 + y * 104_729 + 13) as u32;
        (mixed.wrapping_mul(2_654_435_761) >> 24) as u8
    }

    #[test]
    fn only_detail_hides_something() {
        for (blocks, height) in [(1, 1_usize), (1, 8), (5, 8), (6, 50)] {
            let count = blocks * height.div_ceil(8);
            for sample in [0, 1, 128, 255] {
                let flat = field(blocks, height, 9, |_, _| sample);
                assert_eq!(flat.strengths().len(), count);
                let near_zero = flat.strengths().iter().all(|&strength| strength < 0.05);
                assert!(near_zero, "{sample}: {:?}", flat.strengths());
            }
            let busy = field(blocks, height.max(8), 9, noise);
            assert_eq!(busy.strengths().len(), count);
            assert!(busy.strengths().iter().all(|&strength| strength > 0.1));
        }
    }

    /// On rows of many lengths, with the values that come up and the extremes.
    #[test]
    fn all_kernels_agree() {
        let [portable, best] = [Kernels::PORTABLE, Kernels::best()];
        for length in (8..200).step_by(8) {
            for shift in 0..4 {
                let row = |y: usize| -> Vec<u8> {
                    let values = (0..length).map(|x| noise(x, y + shift * 7));
                    let steep = values.map(|v| {
                        if shift == 3 {
                            v / 128 * 255
                        } else {
                            v >> shift
                        }
                    });
                    steep.collect()
                };
                let rows = [row(0), row(1), row(2)];
                let rows = rows.each_ref().map(Vec::as_slice);
                let weights: Vec<f32> = (0..length).map(|x| 0.001 * x as f32).collect();
                let cells: Vec<f32> = rows[0].iter().map(|&v| f32::from(v) / 7.0).collect();

                let found = [portable, best].map(|kernels| {
                    let mut sums = vec![3; length];
                    (kernels.differ)(&mut sums, rows[0], rows[1]);
                    let mut contrasts = vec![0.5; length];
                    (kernels.contrast)(&mut contrasts, &weights, rows);
                    let mut least = vec![0.0; length / 2 - 2];
                    let starts = [0, length / 4, length / 2];
                    (kernels.erode)(
                        &mut least,
                        starts.map(|start| &cells[start..][..length / 2]),
                    );
                    let bits = |values: Vec<f32>| -> Vec<u32> {
                        values.into_iter().map(f32::to_bits).collect()
                    };
                    (sums, bits(contrasts), bits(least))
                });
                assert!(found[0] == found[1], "{length}, {shift}");
            }
        }
    }

    /// Against the four least of nine values that are sorted, with many that are
    /// the same.
    #[test]
    fn erosion_weighs_the_four_least() {
        let mut state = 1_u32;
        for round in 0..5000 {
            let values: [f32; 9] = std::array::from_fn(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as f32 % [3.0, 10.0, 1e4][round % 3]
            });
            let mut out = [0.0];
            erode(&mut out, [&values[..3], &values[3..6], &values[6..]]);
            let mut least = values;
            least.sort_by(f32::total_cmp);
            let expected =
                0.125 * least[0] + 0.075 * least[1] + (0.06 * least[2] + 0.05 * least[3]);
            assert_eq!(out[0].to_bits(), expected.to_bits(), "{values:?}");
        }
    }

    /// What is far away changes nothing, so rows may come in any groups.
    #[test]
    fn a_row_of_strengths_needs_five_rows_below() {
        let whole = field(4, 40, 20, noise);
        let mut rows = Field::new(4, 20);
        for y in 0..40 {
            let row: Vec<u8> = (0..32).map(|x| noise(x, y)).collect();
            rows.push(&row);
            let there = (y + 1).saturating_sub(5) / 8;
            assert_eq!(rows.strengths(), &whole.strengths()[..there * 4], "{y}");
        }
    }
}
