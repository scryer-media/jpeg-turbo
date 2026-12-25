//! The symbols of many scans, counted at once.
//!
//! The first scans of the AC coefficients of a component differ in where the
//! coefficients are divided in two. Most symbols are the same in all of them:
//! only the first coefficient behind the division has fewer zeros before it,
//! and the runs of blocks without coefficients are others. So one pass over the
//! blocks counts the symbols by where their coefficient is, and beside that
//! what each division changes.

use std::ops::Range;

use super::{
    Block,
    entropy::{MAX_RUN, Scan, category},
    huffman::Counts,
    masks::{Base, Symbols, Vectors},
};

/// Where the coefficients may be divided: the last one of the first scan.
pub(super) const DIVISIONS: [usize; 5] = [2, 5, 8, 12, 18];
/// The one of a file whose scans are not searched for, among the divisions.
pub(super) const USUAL: Range<usize> = 2..3;
/// The parts that all divisions together make.
const PARTS: usize = DIVISIONS.len() + 1;
/// The part each coefficient is in.
const PART: [u8; 64] = {
    let mut parts = [0; 64];
    let (mut at, mut part) = (0, 0);
    while at < 64 {
        if part < DIVISIONS.len() && at > DIVISIONS[part] {
            part += 1;
        }
        parts[at] = part as u8;
        at += 1;
    }
    parts
};

/// The scans there may be: those up to each division, the one of all
/// coefficients, and those behind each division.
const SCANS: usize = 2 * DIVISIONS.len() + 1;
const WHOLE: usize = DIVISIONS.len();
/// The first and the last coefficient of each.
const RANGES: [(usize, usize); SCANS] = {
    let mut ranges = [(1, 63); SCANS];
    let mut at = 0;
    while at < DIVISIONS.len() {
        ranges[at].1 = DIVISIONS[at];
        ranges[WHOLE + 1 + at].0 = DIVISIONS[at] + 1;
        at += 1;
    }
    ranges
};

/// The runs of blocks without coefficients, in one scan.
#[derive(Clone, Copy, Default)]
struct Runs {
    /// Blocks in the run that has not ended.
    open: u32,
    /// How often each category of length came.
    counts: [u32; 15],
}

impl Runs {
    #[inline]
    fn end(&mut self) {
        if self.open > 0 {
            self.counts[self.open.ilog2() as usize] += 1;
            self.open = 0;
        }
    }

    #[inline]
    fn add(&mut self, blocks: u32) {
        self.open += blocks;
        while self.open >= MAX_RUN {
            self.counts[MAX_RUN.ilog2() as usize] += 1;
            self.open -= MAX_RUN;
        }
    }
}

/// The symbols of the first scans of a component that leave out `low` bits.
pub(super) struct Tally {
    low: u32,
    /// The divisions that are counted.
    divisions: Range<usize>,
    /// The symbols of the coefficients in each part, in the scan of all.
    parts: Box<[[u32; 256]; PARTS]>,
    /// What is added to them behind each division. It wraps: the sum of both
    /// is a count.
    behind: Box<[[u32; 256]; DIVISIONS.len()]>,
    runs: [Runs; SCANS],
    /// Blocks without any coefficient that are not in `runs` yet.
    empty: u32,
    interval: u32,
    /// Blocks until the next restart.
    left: u32,
}

impl Tally {
    /// `interval` is the number of blocks between restarts, or 0. Of
    /// [`DIVISIONS`] only those that are named are counted.
    pub(super) fn new(low: u32, interval: u16, divisions: Range<usize>) -> Self {
        Self {
            low,
            divisions,
            parts: Box::new([[0; 256]; PARTS]),
            behind: Box::new([[0; 256]; DIVISIONS.len()]),
            runs: [Runs::default(); SCANS],
            empty: 0,
            interval: interval.into(),
            left: interval.into(),
        }
    }

    pub(super) fn blocks(&mut self, blocks: &[Block]) {
        #[cfg(target_arch = "x86_64")]
        if let Some(vectors) = super::kernels::Avx512::get() {
            // SAFETY: the CPU has these features.
            return unsafe { widest(self, vectors, blocks) };
        }
        #[cfg(target_arch = "x86_64")]
        if let Some(vectors) = super::kernels::Avx2::get() {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
            fn wide(this: &mut Tally, vectors: super::kernels::Avx2, blocks: &[Block]) {
                this.blocks_with(vectors, blocks);
            }
            // SAFETY: the CPU has these features.
            return unsafe { wide(self, vectors, blocks) };
        }
        self.blocks_with(Base, blocks);
    }

    #[inline(always)]
    fn blocks_with(&mut self, vectors: impl Vectors, blocks: &[Block]) {
        let mut symbols = Symbols::NONE;
        for block in blocks {
            if self.interval > 0 {
                if self.left == 0 {
                    self.end_runs();
                    self.left = self.interval;
                }
                self.left -= 1;
            }
            self.block(vectors, block, &mut symbols);
        }
    }

    fn add_empty(&mut self) {
        let empty = std::mem::take(&mut self.empty);
        if empty > 0 {
            self.runs.iter_mut().for_each(|runs| runs.add(empty));
        }
    }

    fn end_runs(&mut self) {
        self.add_empty();
        self.runs.iter_mut().for_each(Runs::end);
    }

    /// `symbols` is room for those of a block.
    #[inline(always)]
    fn block<V: Vectors>(&mut self, vectors: V, block: &Block, symbols: &mut Symbols) {
        let all = vectors.present(block, self.low) & !1;
        if all == 0 {
            self.empty += 1;
            return;
        }
        self.add_empty();

        // The symbols in the scan of all coefficients.
        let bits_of = |at: usize| category(i32::from(block[at].unsigned_abs() >> self.low));
        let number = all.count_ones();
        if number >= V::MANY {
            let mut long = vectors.symbols(block, all, self.low, &PART, symbols);
            let parts = self.parts.as_flattened_mut();
            for &index in &symbols.index[..number as usize] {
                parts[usize::from(index)] += 1;
            }
            while long != 0 {
                let at = long.trailing_zeros() as usize & 63;
                long &= long - 1;
                let index = symbols.index[at] | 0xFF;
                parts[usize::from(index) - 0x0F] += u32::from(symbols.zeros[at] / 16);
            }
        } else {
            let mut left = all;
            let mut next = 1;
            while left != 0 {
                let at = left.trailing_zeros() as usize & 63;
                left &= left - 1;
                let zeros = at - next;
                next = at + 1;
                let symbol = (zeros % 16 * 16) as u8 | bits_of(at) as u8;
                let part = &mut self.parts[usize::from(PART[at]) % PARTS];
                part[usize::from(symbol)] += 1;
                if zeros > 15 {
                    part[0xF0] += zeros as u32 / 16;
                }
            }
        }

        let last = 63 - all.leading_zeros() as usize;
        for number in self.divisions.clone() {
            let division = DIVISIONS[number];
            let before = &mut self.runs[number];
            let front = all & ((2 << division) - 1);
            if front != 0 {
                before.end();
            }
            if front >> division == 0 {
                before.add(1);
            }

            let after = &mut self.runs[WHOLE + 1 + number];
            if last > division {
                after.end();
                // The first coefficient has only the zeros behind the division
                // before it.
                let first = (all >> division >> 1).trailing_zeros() as usize + division + 1;
                // The DC coefficient stands for none before it.
                let previous = 63 - (front | 1).leading_zeros() as usize;
                if previous != division {
                    let bits = bits_of(first & 63) as u8;
                    let behind = &mut self.behind[number];
                    let mut change = |zeros: usize, by: u32| {
                        let symbol = (zeros % 16 * 16) as u8 | bits;
                        let count = &mut behind[usize::from(symbol)];
                        *count = count.wrapping_add(by);
                        let count = &mut behind[0xF0];
                        *count = count.wrapping_add(by.wrapping_mul(zeros as u32 / 16));
                    };
                    change(first - previous - 1, 1_u32.wrapping_neg());
                    change(first - division - 1, 1);
                }
            }
            if last < 63 {
                after.add(1);
            }
        }
        let whole = &mut self.runs[WHOLE];
        whole.end();
        if last < 63 {
            whole.add(1);
        }
    }

    /// Ends the scans.
    pub(super) fn finish(&mut self) {
        self.end_runs();
    }

    /// The counts of the symbols of `scan`, or `None` when it was not counted.
    pub(super) fn counts(&self, scan: &Scan) -> Option<Counts> {
        if (scan.high, scan.low) != (0, self.low) {
            return None;
        }
        let number = RANGES
            .iter()
            .position(|&range| range == (scan.from, scan.to))?;
        if number != WHOLE && !self.divisions.contains(&(number % (WHOLE + 1))) {
            return None;
        }
        let parts = if number > WHOLE {
            number - WHOLE..PARTS
        } else {
            0..number + 1
        };
        let mut counts = [0_u32; 256];
        for part in &self.parts[parts] {
            for (count, part) in counts.iter_mut().zip(part) {
                *count += part;
            }
        }
        if number > WHOLE {
            let behind = &self.behind[number - WHOLE - 1];
            for (count, behind) in counts.iter_mut().zip(behind) {
                *count = count.wrapping_add(*behind);
            }
        }
        for (bits, count) in self.runs[number].counts.iter().enumerate() {
            counts[bits << 4] += count;
        }
        Some(counts.map(u64::from))
    }
}

/// [`Tally::blocks`] for a CPU with AVX-512.
#[cfg(target_arch = "x86_64")]
#[target_feature(
    enable = "avx2,bmi1,bmi2,lzcnt,popcnt,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2"
)]
pub(super) fn widest(tally: &mut Tally, vectors: impl Vectors, blocks: &[Block]) {
    tally.blocks_with(vectors, blocks);
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            bits::{AC, Counter, Sink},
            entropy::Coder,
        },
        *,
    };

    #[test]
    fn counts_what_each_scan_has() {
        let mut state = 1_u32;
        let mut random = |below: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 12) % below
        };
        // Blocks with few and with many coefficients, and long runs of blocks
        // with none.
        let mut blocks: Vec<Block> = Vec::new();
        for round in 0..3000 {
            let every = [2, 6, 20, 70, 400][round % 5];
            blocks.push(std::array::from_fn(|_| {
                if random(every) == 0 {
                    random(40) as i16 - 20
                } else {
                    0
                }
            }));
        }
        blocks.resize(blocks.len() + 40_000, [0; 64]);
        blocks.extend_from_within(..500);
        blocks.resize(blocks.len() + 2 * MAX_RUN as usize - 7, [0; 64]);
        let all = 0..DIVISIONS.len();
        for (interval, divisions) in [
            (0, all.clone()),
            (1, all.clone()),
            (7, all.clone()),
            (40_000, all),
            (0, USUAL),
        ] {
            for low in 0..4 {
                let mut tally = Tally::new(low, interval, divisions.clone());
                tally.blocks(&blocks);
                tally.finish();
                for (from, to) in RANGES {
                    let scan = Scan {
                        first: 0,
                        components: 1,
                        from,
                        to,
                        high: 0,
                        low,
                    };
                    if divisions == USUAL && !matches!((from, to), (1, 8 | 63) | (9, 63)) {
                        assert_eq!(tally.counts(&scan), None);
                        continue;
                    }
                    let mut counter = Counter::new();
                    let mut coder = Coder::new(scan, interval);
                    let mut state = counter.take();
                    for block in &blocks {
                        coder.unit(&mut counter, &mut state);
                        coder.block::<{ super::super::entropy::FIRST_AC }, _>(
                            Base,
                            0,
                            block,
                            &mut counter,
                            &mut state,
                        );
                    }
                    coder.finish(&mut counter, &mut state);
                    assert_eq!(tally.counts(&scan), Some(counter.counts[AC]), "{scan:?}");
                }
            }
        }
    }
}
