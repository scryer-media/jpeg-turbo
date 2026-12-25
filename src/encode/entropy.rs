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
// them. Blocks are in zigzag order. Which coefficients matter is found with
// masks, and the correction bits of a block are held as one number. A scan that
// refines goes from one new coefficient to the next. Each kind of scan is compiled
// by itself. Scans that do not refine take the coefficients that are not zero, and
// a mask of where they are, so that levels can be coded as they are held.

use super::{
    Block,
    bits::{AC, DC, Sink},
    masks::{Refined, Vectors},
    store::Sparse,
};

/// The longest run of blocks without coefficients that one symbol can say.
pub(super) const MAX_RUN: u32 = 0x7FFF;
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

    pub(super) const fn kind(&self) -> u8 {
        match (self.has_dc(), self.has_ac()) {
            (true, true) => SEQUENTIAL,
            (true, false) => DC_ALONE,
            (false, _) if self.high == 0 => FIRST_AC,
            (false, _) => REFINED_AC,
        }
    }
}

/// What a scan does with its blocks. These are numbers to be parameters of the
/// functions that are compiled for each.
pub(super) const SEQUENTIAL: u8 = 0;
pub(super) const DC_ALONE: u8 = 1;
pub(super) const FIRST_AC: u8 = 2;
pub(super) const REFINED_AC: u8 = 3;

/// Bits that are written later, a block's together.
#[derive(Default)]
struct Corrections {
    blocks: Vec<(u64, u32)>,
    count: usize,
}

/// Codes the blocks of one scan, one after the other.
pub(super) struct Coder {
    scan: Scan,
    /// The DC value of the block before, for each component.
    before: [i32; 3],
    /// Blocks in the run that is not written yet.
    run: u32,
    /// The correction bits that come after the run.
    corrections: Corrections,
    /// The coefficients of the scan, a bit for each.
    range: u64,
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
            corrections: Corrections::default(),
            range: !0 << scan.from & !0 >> (63 - scan.to),
            ac_table: AC + usize::from(scan.first > 0),
            interval: interval.into(),
            left: interval.into(),
        }
    }

    /// Comes before each minimum coded unit.
    #[inline(always)]
    pub(super) fn unit<S: Sink>(&mut self, sink: &mut S, state: &mut S::State) {
        if self.interval == 0 {
            return;
        }
        if self.left == 0 {
            self.finish(sink, state);
            sink.restart(state);
            self.before = [0; 3];
            self.left = self.interval;
        }
        self.left -= 1;
    }

    /// The next block, which is of `component`. `KIND` is that of the scan.
    /// `vectors` finds the coefficients that matter.
    #[inline(always)]
    pub(super) fn block<const KIND: u8, S: Sink>(
        &mut self,
        vectors: impl Vectors,
        component: usize,
        block: &Block,
        sink: &mut S,
        state: &mut S::State,
    ) {
        match KIND {
            DC_ALONE => self.dc(component, block[0], sink, state),
            SEQUENTIAL => {
                self.dc(component, block[0], sink, state);
                let present = vectors.nonzero(block) & !1;
                let level = |at: u32| block[at as usize & 63];
                sequential_ac(present, component, level, sink, state);
            }
            FIRST_AC => {
                let present = vectors.present(block, self.scan.low) & self.range;
                self.first_ac(present, |at| block[at as usize & 63], sink, state);
            }
            _ => self.refine_ac(vectors, block, sink, state),
        }
    }

    /// The next block, whose AC levels are held in few bytes, for any scan but
    /// one of DC coefficients alone.
    #[inline(always)]
    pub(super) fn sparse<const KIND: u8, S: Sink>(
        &mut self,
        vectors: impl Vectors,
        component: usize,
        dc: i16,
        sparse: &Sparse<'_>,
        sink: &mut S,
        state: &mut S::State,
    ) {
        if (KIND == SEQUENTIAL || KIND == FIRST_AC)
            && let Some((present, levels)) = sparse.narrow(self.scan.low, &mut [0; 64])
        {
            let before = present & !(!0 << self.scan.from);
            let mut levels = levels[before.count_ones() as usize..].iter();
            let level = |_| levels.next().map_or(0, |&level| i16::from(level as i8));
            if KIND == SEQUENTIAL {
                self.dc(component, dc, sink, state);
                sequential_ac(present, component, level, sink, state);
            } else {
                self.first_ac(present & self.range, level, sink, state);
            }
            return;
        }
        let mut block = sparse.block();
        block[0] = dc;
        self.block::<KIND, S>(vectors, component, &block, sink, state);
    }

    /// Ends the scan.
    pub(super) fn end<S: Sink>(&mut self, sink: &mut S) {
        let mut state = sink.take();
        self.finish(sink, &mut state);
        sink.put_back(state);
    }

    /// Writes what is held at the end of the scan.
    #[inline(always)]
    pub(super) fn finish<S: Sink>(&mut self, sink: &mut S, state: &mut S::State) {
        if self.run > 0 {
            let bits = self.run.ilog2();
            sink.symbol(state, self.ac_table, (bits << 4) as u8, self.run, bits);
            self.run = 0;
            for (bits, count) in self.corrections.blocks.drain(..) {
                sink.bits(state, bits, count);
            }
            self.corrections.count = 0;
        }
    }

    /// The DC level of a block.
    #[inline(always)]
    pub(super) fn dc<S: Sink>(
        &mut self,
        component: usize,
        level: i16,
        sink: &mut S,
        state: &mut S::State,
    ) {
        let value = i32::from(level);
        let difference = value - self.before[component];
        self.before[component] = value;
        let bits = category(difference);
        let table = DC + usize::from(component > 0);
        sink.symbol(state, table, bits as u8, suffix(difference), bits);
    }

    /// A first scan of AC coefficients. `present` are those that matter, and
    /// `level` gives them one after the other.
    #[inline(always)]
    fn first_ac<S: Sink>(
        &mut self,
        mut present: u64,
        mut level: impl FnMut(u32) -> i16,
        sink: &mut S,
        state: &mut S::State,
    ) {
        let Scan { from, to, low, .. } = self.scan;
        if present != 0 {
            self.finish(sink, state);
        }
        let mut next = from as u32;
        while present != 0 {
            let at = present.trailing_zeros() & 63;
            present &= present - 1;
            // The low bits are cut off towards zero, unlike those of DC
            // coefficients.
            let value = i32::from(level(at));
            sink.coefficient(state, self.ac_table, at - next, value, low);
            next = at + 1;
        }
        if next as usize <= to {
            self.run += 1;
            if self.run == MAX_RUN {
                self.finish(sink, state);
            }
        }
    }

    /// A scan that adds one bit to AC coefficients.
    #[inline(always)]
    fn refine_ac<S: Sink>(
        &mut self,
        vectors: impl Vectors,
        block: &Block,
        sink: &mut S,
        state: &mut S::State,
    ) {
        let low = self.scan.low;
        let refined = vectors.refined(block, low);
        let old = refined.old & self.range;
        let zero = self.range & !refined.present;
        let mut new = refined.present & self.range & !old;
        // The coefficients after the last symbol.
        let mut rest = self.range;

        while new != 0 {
            let at = new.trailing_zeros() & 63;
            let mut before = rest & !(!0 << at);
            rest &= !1 << at;
            new &= new - 1;
            self.finish(sink, state);
            // The correction bits of what a symbol passes over come after it.
            // Runs of zeros behind the last new coefficient go into the end of
            // the block.
            let mut zeros = zero & before;
            while zeros.count_ones() > 15 {
                let sixteenth = (0..15).fold(zeros, |zeros, _| zeros & (zeros - 1));
                let after = !1 << sixteenth.trailing_zeros();
                let (bits, count) = corrections::<S>(vectors, &refined, old & before & !after);
                sink.symbol(state, self.ac_table, 0xF0, 0, 0);
                sink.bits(state, bits, count);
                before &= after;
                zeros &= after;
            }
            let (bits, count) = corrections::<S>(vectors, &refined, old & before);
            let symbol = (zeros.count_ones() << 4 | 1) as u8;
            let positive = (refined.positive >> at & 1) as u32;
            sink.symbol(state, self.ac_table, symbol, positive, 1);
            sink.bits(state, bits, count);
        }

        if rest != 0 {
            self.run += 1;
            let (bits, count) = corrections::<S>(vectors, &refined, old & rest);
            if count > 0 {
                self.corrections.blocks.push((bits, count));
                self.corrections.count += count as usize;
            }
            if self.run == MAX_RUN || self.corrections.count > MAX_CORRECTIONS - 63 {
                self.finish(sink, state);
            }
        }
    }
}

/// The correction bits of the coefficients in `of`, the first of them highest,
/// and how many they are. A sink that only counts gets no bits.
#[inline(always)]
fn corrections<S: Sink>(vectors: impl Vectors, refined: &Refined, of: u64) -> (u64, u32) {
    let bits = if S::WRITES {
        vectors.gathered(refined.odd, of)
    } else {
        0
    };
    (bits, of.count_ones())
}

/// The AC coefficients of a block in a sequential scan. `level` gives those that
/// are `present` one after the other.
#[inline(always)]
fn sequential_ac<S: Sink>(
    mut present: u64,
    component: usize,
    mut level: impl FnMut(u32) -> i16,
    sink: &mut S,
    state: &mut S::State,
) {
    let table = AC + usize::from(component > 0);
    let mut next = 1;
    while present != 0 {
        let at = present.trailing_zeros() & 63;
        present &= present - 1;
        sink.coefficient(state, table, at - next, i32::from(level(at)), 0);
        next = at + 1;
    }
    if next < 64 {
        sink.symbol(state, table, 0, 0, 0);
    }
}

/// How many bits the magnitude of a value has.
#[inline(always)]
pub(super) const fn category(value: i32) -> u32 {
    32 - value.unsigned_abs().leading_zeros()
}

/// The bits after the category: the value, or for a negative one the
/// complement of its magnitude.
#[inline(always)]
const fn suffix(value: i32) -> u32 {
    (value + (value >> 31)) as u32
}
