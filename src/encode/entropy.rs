// The symbols of a scan.
//
// Ported from libjpeg-turbo, commit a09e1684e478, `src/jchuff.c`
// (`htest_one_block` and the order of the blocks) and `src/jcphuff.c`:
//
//   jchuff.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1991-1997, Thomas G. Lane.
//     Lossless JPEG Modifications:
//     Copyright (C) 1999, Ken Murchison.
//     libjpeg-turbo Modifications:
//     Copyright (C) 2009-2011, 2014-2016, 2018-2026, D. R. Commander.
//     Copyright (C) 2015, Matthieu Darbois.
//     Copyright (C) 2018, Matthias Räncker.
//     Copyright (C) 2020, Arm Limited.
//     Copyright (C) 2022, Felix Hanau.
//
//   jcphuff.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1995-1997, Thomas G. Lane.
//     Lossless JPEG Modifications:
//     Copyright (C) 1999, Ken Murchison.
//     libjpeg-turbo Modifications:
//     Copyright (C) 2011, 2015, 2018, 2021-2022, 2024-2025, D. R. Commander.
//     Copyright (C) 2016, 2018, 2022, Matthieu Darbois.
//     Copyright (C) 2020, Arm Limited.
//     Copyright (C) 2021, Alex Richardson.
//
//   For conditions of distribution and use, see the accompanying README.ijg
//   file.
//
// Changed here: written in Rust, over a sink that counts symbols or writes
// them. Blocks are in zigzag order.

use super::{
    Block,
    bits::{AC, DC, Sink},
};

/// The longest run of blocks without coefficients that one symbol can say.
const MAX_RUN: u32 = 0x7FFF;
/// Correction bits held at most, as many as decoders are known to take.
const MAX_CORRECTIONS: usize = 1000;

/// What part of the coefficients a scan holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Scan {
    /// The components: the first, and how many from it on. Only a scan of DC
    /// coefficients or a sequential one has more than one.
    pub(super) first: usize,
    pub(super) components: usize,
    /// The coefficients, the last one included.
    pub(super) from: usize,
    pub(super) to: usize,
    /// For AC coefficients: how many low bits were left out by the scan before
    /// for the same ones, or 0 when this is the first; and how many this one
    /// leaves out. DC coefficients are always whole.
    pub(super) high: u32,
    pub(super) low: u32,
}

impl Scan {
    /// All of the coefficients of all components.
    pub(super) const fn sequential(components: usize) -> Self {
        Self {
            first: 0,
            components,
            from: 0,
            to: 63,
            high: 0,
            low: 0,
        }
    }

    /// Whether the scan has symbols for DC coefficients, and for AC ones.
    pub(super) const fn has_dc(&self) -> bool {
        self.from == 0
    }

    pub(super) const fn has_ac(&self) -> bool {
        self.to > 0
    }
}

/// Codes the blocks of one scan, one after the other.
pub(super) struct Coder {
    scan: Scan,
    /// The DC value of the block before, for each component.
    before: [i32; 3],
    /// Blocks in the run that is not written yet.
    run: u32,
    /// The correction bits that come after the run.
    corrections: Vec<u8>,
    /// The table of the AC symbols.
    ac_table: usize,
    interval: u32,
    /// Units until the next restart.
    left: u32,
}

impl Coder {
    /// `interval` is the number of units between restarts, or 0.
    pub(super) fn new(scan: Scan, interval: u16) -> Self {
        Self {
            scan,
            before: [0; 3],
            run: 0,
            corrections: Vec::new(),
            ac_table: AC + usize::from(scan.first > 0),
            interval: interval.into(),
            left: interval.into(),
        }
    }

    /// Comes before each minimum coded unit.
    #[inline]
    pub(super) fn unit(&mut self, sink: &mut impl Sink) {
        if self.interval == 0 {
            return;
        }
        if self.left == 0 {
            self.finish(sink);
            sink.restart();
            self.before = [0; 3];
            self.left = self.interval;
        }
        self.left -= 1;
    }

    /// The next block, which is of `component`.
    #[inline]
    pub(super) fn block(&mut self, component: usize, block: &Block, sink: &mut impl Sink) {
        let scan = self.scan;
        if scan.from == 0 {
            self.dc(component, block, sink);
            if scan.to > 0 {
                sequential_ac(AC + usize::from(component > 0), block, sink);
            }
        } else if scan.high == 0 {
            self.first_ac(block, sink);
        } else {
            self.refine_ac(block, sink);
        }
    }

    /// Writes what is held at the end of the scan.
    pub(super) fn finish(&mut self, sink: &mut impl Sink) {
        if self.run > 0 {
            let bits = self.run.ilog2();
            sink.symbol(self.ac_table, (bits << 4) as u8);
            sink.bits(self.run, bits);
            self.run = 0;
            for &bit in &self.corrections {
                sink.bits(bit.into(), 1);
            }
            self.corrections.clear();
        }
    }

    #[inline]
    fn dc(&mut self, component: usize, block: &Block, sink: &mut impl Sink) {
        let value = i32::from(block[0]);
        let difference = value - self.before[component];
        self.before[component] = value;
        let bits = category(difference);
        sink.symbol(DC + usize::from(component > 0), bits as u8);
        sink.bits(suffix(difference), bits);
    }

    /// A first scan of AC coefficients.
    fn first_ac(&mut self, block: &Block, sink: &mut impl Sink) {
        let Scan { from, to, low, .. } = self.scan;
        // Towards zero, unlike the DC coefficient.
        let mut present = 0_u64;
        for (at, &value) in block[from..=to].iter().enumerate() {
            present |= u64::from(value.unsigned_abs() >> low != 0) << at;
        }
        if present != 0 {
            self.finish(sink);
        }
        let mut next = 0;
        while present != 0 {
            let at = present.trailing_zeros();
            present &= present - 1;
            let mut zeros = at - next;
            while zeros > 15 {
                sink.symbol(self.ac_table, 0xF0);
                zeros -= 16;
            }
            let value = i32::from(block[from + at as usize]);
            let value = value.signum() * (value.abs() >> low);
            let bits = category(value);
            sink.symbol(self.ac_table, (zeros << 4 | bits) as u8);
            sink.bits(suffix(value), bits);
            next = at + 1;
        }
        if next as usize <= to - from {
            self.run += 1;
            if self.run == MAX_RUN {
                self.finish(sink);
            }
        }
    }

    /// A scan that adds one bit to AC coefficients.
    fn refine_ac(&mut self, block: &Block, sink: &mut impl Sink) {
        let Scan { from, to, low, .. } = self.scan;
        let mut present = 0_u64;
        // The last coefficient that was zero until now.
        let mut last_new = 0;
        for (at, &value) in block[from..=to].iter().enumerate() {
            let value = value.unsigned_abs() >> low;
            present |= u64::from(value != 0) << at;
            if value == 1 {
                last_new = at;
            }
        }

        // The correction bits since the last symbol of this block.
        let mut fresh = [0_u8; 64];
        let mut fresh_count = 0;
        let mut zeros = 0;
        let mut next = 0;
        while present != 0 {
            let at = present.trailing_zeros() as usize;
            present &= present - 1;
            zeros += at - next;
            next = at + 1;
            // Runs of zeros behind the last new coefficient go into the end of
            // the block.
            while zeros > 15 && at <= last_new {
                self.finish(sink);
                sink.symbol(self.ac_table, 0xF0);
                zeros -= 16;
                for &bit in &fresh[..fresh_count] {
                    sink.bits(bit.into(), 1);
                }
                fresh_count = 0;
            }

            let value = block[from + at];
            let magnitude = value.unsigned_abs() >> low;
            if magnitude > 1 {
                fresh[fresh_count] = (magnitude & 1) as u8;
                fresh_count += 1;
                continue;
            }
            self.finish(sink);
            sink.symbol(self.ac_table, (zeros << 4 | 1) as u8);
            sink.bits(u32::from(value > 0), 1);
            for &bit in &fresh[..fresh_count] {
                sink.bits(bit.into(), 1);
            }
            fresh_count = 0;
            zeros = 0;
        }

        if zeros > 0 || next <= to - from || fresh_count > 0 {
            self.run += 1;
            self.corrections.extend_from_slice(&fresh[..fresh_count]);
            if self.run == MAX_RUN || self.corrections.len() > MAX_CORRECTIONS - 63 {
                self.finish(sink);
            }
        }
    }
}

/// The AC coefficients of a block in a sequential scan.
#[inline]
fn sequential_ac(table: usize, block: &Block, sink: &mut impl Sink) {
    let mut present = 0_u64;
    for (at, &value) in block.iter().enumerate() {
        present |= u64::from(value != 0) << at;
    }
    present &= !1;
    let mut next = 1;
    while present != 0 {
        let at = present.trailing_zeros();
        present &= present - 1;
        let mut zeros = at - next;
        while zeros > 15 {
            sink.symbol(table, 0xF0);
            zeros -= 16;
        }
        let value = i32::from(block[at as usize]);
        let bits = category(value);
        sink.symbol(table, (zeros << 4 | bits) as u8);
        sink.bits(suffix(value), bits);
        next = at + 1;
    }
    if next < 64 {
        sink.symbol(table, 0);
    }
}

/// How many bits the magnitude of a value has.
#[inline]
pub(super) const fn category(value: i32) -> u32 {
    32 - value.unsigned_abs().leading_zeros()
}

/// The bits after the category: the value, or for a negative one the
/// complement of its magnitude.
#[inline]
const fn suffix(value: i32) -> u32 {
    (value + (value >> 31)) as u32
}
