/*
 * Copyright (c) 2023.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! This file contains a single struct `HuffmanTable` that
//! stores Huffman tables needed during `BitStream` decoding.
#![allow(clippy::similar_names, clippy::module_name_repetitions)]

use crate::errors::DecodeErrors;

/// Determines how many bits of lookahead we have for our bitstream decoder.
pub const HUFF_LOOKAHEAD: u8 = 10;

/// A struct which contains necessary tables for decoding a JPEG
/// huffman encoded bitstream
#[derive(Clone)]
pub struct HuffmanTable {
    // element `[0]` of each array is unused
    /// largest code of length k
    pub(crate) maxcode: [i32; 18],
    /// offset for codes of length k
    /// Answers the question, where do code-lengths of length k end
    /// Element 0 is unused
    pub(crate) offset: [i32; 18],
    /// lookup table for fast decoding
    ///
    /// top  bits above HUFF_LOOKAHEAD contain the code length.
    ///
    /// Lower (8) bits contain the symbol in order of increasing code length.
    pub(crate) lookup: [u16; 1 << HUFF_LOOKAHEAD],

    /// What the next `STEP_LOOKAHEAD` bits of AC coefficients hold. A
    /// progressive image does without: one table a scan is kept to decode it
    /// in bands. A table ahead of the frame header gets them once that says
    /// that the image is baseline.
    pub(crate) steps: Option<Box<[Steps; 1 << STEP_LOOKAHEAD]>>,

    /// A table which can be used to decode small AC coefficients and
    /// do an equivalent of receive_extend. A table for DC coefficients has none.
    pub(crate) ac_lookup: Option<Box<[i16; 1 << HUFF_LOOKAHEAD]>>,

    /// Directly represent contents of a JPEG DHT marker
    ///
    /// \# number of symbols with codes of length `k` bits
    // bits[0] is unused
    /// Symbols in order of increasing code length
    pub(crate) values: [u8; 256],
}

/// How many bits index [`HuffmanTable::steps`].
pub const STEP_LOOKAHEAD: u8 = 11;

/// A code and the length of the value after it.
///
/// Bits 0 to 4 hold the length of both, 8 to 11 the number of zeros before the
/// coefficient, 16 to 19 the length of the value, and 24 to 28 the length of
/// the code, which is zero if the bits start with no code that is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Step(u32);

impl Step {
    const UNKNOWN: Self = Self(0);

    const fn new(code_length: u8, symbol: u8) -> Self {
        let (run, size) = (symbol >> 4, symbol & 15);
        Self(
            (code_length + size) as u32
                | (run as u32) << 8
                | (size as u32) << 16
                | (code_length as u32) << 24,
        )
    }

    #[inline(always)]
    pub(crate) const fn is_known(self) -> bool {
        self.0 != 0
    }

    /// The bits that the code and the value take.
    #[inline(always)]
    pub(crate) const fn length(self) -> u32 {
        self.0 & 31
    }

    #[inline(always)]
    pub(crate) const fn run(self) -> usize {
        (self.0 >> 8 & 15) as usize
    }

    /// The bits that the value takes.
    #[inline(always)]
    pub(crate) const fn size(self) -> u32 {
        self.0 >> 16 & 15
    }

    /// The value, from the bits that start with the code (EXTEND in F.2.2.1).
    #[inline(always)]
    pub(crate) const fn value(self, bits: u64) -> i32 {
        let size = self.size();
        let after_code = bits << (self.0 >> 24 & 31);
        let magnitude = (after_code >> 1 >> (63 - size)) as i32;
        let is_negative = !(after_code.cast_signed() >> 63) as i32;
        magnitude + (is_negative & ((-1 << size) + 1))
    }
}

/// What the next `STEP_LOOKAHEAD` bits of a block's AC coefficients hold: as
/// many as fit of one coefficient, another one, and the end of the block.
///
/// Where not even one symbol with its value fits, or the first has a run and no
/// value, [`single`](Self::single) gives the step to take alone.
/// Otherwise the fields are, from the lowest bit up: 4 bits for the length of
/// all; a flag for the end of the block; a flag that is clear; 6 bits for the
/// number of places taken, of which the last is that of the second
/// coefficient; 4 for the place of the first coefficient; 8 for the value of
/// the second and 8 for that of the first. With one coefficient both are that
/// one, and with none both are a zero in the next place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Steps(u32);

impl Steps {
    const END: u32 = 1 << 4;
    /// A bit that no [`Step`] has set.
    const SINGLE: u32 = 1 << 5;
    const UNKNOWN: Self = Self::alone(Step::UNKNOWN);

    const fn alone(step: Step) -> Self {
        Self(step.0 | Self::SINGLE)
    }

    /// The step to take where the others do not hold.
    #[inline(always)]
    pub(crate) const fn single(self) -> Step {
        Step(self.0 & !Self::SINGLE)
    }

    #[inline(always)]
    pub(crate) const fn is_single(self) -> bool {
        self.0 & Self::SINGLE != 0
    }

    #[inline(always)]
    pub(crate) const fn length(self) -> u32 {
        self.0 & 15
    }

    #[inline(always)]
    pub(crate) const fn ends_block(self) -> bool {
        self.0 & Self::END != 0
    }

    #[inline(always)]
    pub(crate) const fn places(self) -> usize {
        (self.0 >> 6 & 63) as usize
    }

    #[inline(always)]
    pub(crate) const fn first(self) -> (usize, i32) {
        ((self.0 >> 12 & 15) as usize, self.0.cast_signed() >> 24)
    }

    #[inline(always)]
    pub(crate) const fn second(self) -> (usize, i32) {
        (self.places().saturating_sub(1), (self.0 >> 16) as i8 as i32)
    }

    /// The steps that `index`, the next bits, holds.
    fn from_bits(index: usize, table: &HuffmanTable) -> Self {
        let lookahead = u32::from(STEP_LOOKAHEAD);
        let bits = (index as u64) << (64 - lookahead);
        // The step after `length` bits, if its code lies in the index.
        let step_after = |length: u32| {
            let step = table.step(bits << length);
            (step.is_known() && length + step.length() - step.size() <= lookahead).then_some(step)
        };
        let Some(step) = step_after(0) else {
            return Self::UNKNOWN;
        };
        if step.length() > lookahead || (step.size() == 0 && step.run() != 0) {
            // The value reaches past the index; or it is sixteen zeros, or a
            // symbol that ends the block without a meaning.
            return Self::alone(step);
        }
        if step.size() == 0 {
            return Self(step.length() | Self::END);
        }
        let mut length = step.length();
        let first = (step.run() as u32, step.value(bits));
        if i8::try_from(first.1).is_err() {
            // It may have to stand in for the second as well.
            return Self::alone(step);
        }
        let mut second = first.1;
        let mut places = first.0 + 1;
        if let Some(step) = step_after(length)
            && length + step.length() <= lookahead
            && step.size() != 0
            && let value = step.value(bits << length)
            && i8::try_from(value).is_ok()
        {
            second = value;
            places += step.run() as u32 + 1;
            length += step.length();
        }
        let mut end = 0;
        if let Some(step) = step_after(length)
            && step.size() == 0
            && step.run() == 0
        {
            end = Self::END;
            length += step.length();
        }
        Self(
            length
                | end
                | places << 6
                | first.0 << 12
                | u32::from(second as u8) << 16
                | u32::from(first.1 as u8) << 24,
        )
    }
}

impl HuffmanTable {
    /// The most a table of a progressive image takes.
    pub(crate) const PROGRESSIVE_BYTES: usize =
        size_of::<Self>() + size_of::<[i16; 1 << HUFF_LOOKAHEAD]>();

    /// The most a table of any image takes.
    pub(crate) const MOST_BYTES: usize =
        Self::PROGRESSIVE_BYTES + size_of::<[Steps; 1 << STEP_LOOKAHEAD]>();

    pub fn new(
        codes: &[u8; 17],
        values: [u8; 256],
        is_dc: bool,
        is_progressive: bool,
    ) -> Result<HuffmanTable, DecodeErrors> {
        Self::new_with_dc_symbol_limit(codes, values, is_dc, is_progressive, 15)
    }

    fn new_with_dc_symbol_limit(
        codes: &[u8; 17],
        values: [u8; 256],
        is_dc: bool,
        is_progressive: bool,
        dc_symbol_limit: u8,
    ) -> Result<HuffmanTable, DecodeErrors> {
        let too_long_code = (u16::from(HUFF_LOOKAHEAD) + 1) << HUFF_LOOKAHEAD;
        let mut p = HuffmanTable {
            maxcode: [0; 18],
            offset: [0; 18],
            lookup: [too_long_code; 1 << HUFF_LOOKAHEAD],
            values,
            ac_lookup: None,
            steps: None,
        };

        p.make_derived_table(is_dc, is_progressive, codes, dc_symbol_limit)?;

        Ok(p)
    }

    /// Create a new huffman tables with values that aren't fixed
    /// used by fill_mjpeg_tables
    pub fn new_unfilled(
        codes: &[u8; 17],
        values: &[u8],
        is_dc: bool,
        is_progressive: bool,
    ) -> Result<HuffmanTable, DecodeErrors> {
        let mut buf = [0; 256];
        buf[..values.len()].copy_from_slice(values);
        HuffmanTable::new(codes, buf, is_dc, is_progressive)
    }

    /// Makes [`steps`](Self::steps), which baseline scans use for AC
    /// coefficients.
    pub(crate) fn make_steps(&mut self) {
        let mut steps = Box::new([Steps::UNKNOWN; 1 << STEP_LOOKAHEAD]);
        for (index, steps) in steps.iter_mut().enumerate() {
            *steps = Steps::from_bits(index, self);
        }
        self.steps = Some(steps);
    }

    /// The step that `bits` start with.
    #[inline(always)]
    pub(crate) fn step(&self, bits: u64) -> Step {
        let entry = self.lookup[(bits >> (64 - HUFF_LOOKAHEAD)) as usize];
        let length = (entry >> HUFF_LOOKAHEAD) as u8;
        if length > HUFF_LOOKAHEAD {
            return self.first_step(bits);
        }
        Step::new(length, entry as u8)
    }

    /// The step that `bits` start with, found by its canonical code.
    #[cold]
    #[inline(never)]
    pub(crate) fn first_step(&self, bits: u64) -> Step {
        let next = (bits >> 48) as i32;
        for length in 1..=16 {
            let place = usize::from(length);
            if next < self.maxcode[place] {
                let index = (next >> (16 - length)) + self.offset[place];
                return Step::new(length, self.values[(index & 0xFF) as usize]);
            }
        }
        Step::UNKNOWN
    }

    /// Compute derived values for a Huffman table
    ///
    /// This routine performs some validation checks on the table
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss,
        clippy::too_many_lines,
        clippy::needless_range_loop,
        clippy::explicit_counter_loop
    )]
    fn make_derived_table(
        &mut self,
        is_dc: bool,
        is_progressive: bool,
        bits: &[u8; 17],
        dc_symbol_limit: u8,
    ) -> Result<(), DecodeErrors> {
        // build a list of code size
        let mut huff_size = [0; 257];
        // Huffman code lengths
        let mut huff_code: [u32; 257] = [0; 257];
        // figure C.1 make table of Huffman code length for each symbol
        let mut p = 0;

        for l in 1..=16 {
            let mut i = i32::from(bits[l]);
            // table overrun is checked before ,so we dont need to check
            while i != 0 {
                huff_size[p] = l as u8;
                p += 1;
                i -= 1;
            }
        }

        huff_size[p] = 0;

        let num_symbols = p;
        // Generate the codes themselves
        // We also validate that the counts represent a legal Huffman code tree
        let mut code = 0;
        let mut si = i32::from(huff_size[0]);

        p = 0;

        while huff_size[p] != 0 {
            while i32::from(huff_size[p]) == si {
                huff_code[p] = code;
                code += 1;
                p += 1;
            }
            // maximum code of length si, pre-shifted by 16-k bits
            self.maxcode[si as usize] = (code << (16 - si)) as i32;
            // code is now 1 more than the last code used for code-length si; but
            // it must still fit in si bits, since no code is allowed to be all ones.
            if (code as i32) >= (1 << si) {
                return Err(DecodeErrors::HuffmanDecode("Bad Huffman Table".to_string()));
            }

            code <<= 1;
            si += 1;
        }

        // Figure F.15 generate decoding tables for bit-sequential decoding
        p = 0;

        for l in 0..=16 {
            if bits[l] == 0 {
                // -1 if no codes of this length
                self.maxcode[l] = -1;
            } else {
                // offset[l]=codes[index of 1st symbol of code length l
                // minus minimum code of length l]
                self.offset[l] = (p as i32) - (huff_code[p]) as i32;
                p += usize::from(bits[l]);
            }
        }

        self.offset[17] = 0;
        // we ensure that decode terminates
        self.maxcode[17] = 0x000F_FFFF;

        /*
         * Compute lookahead tables to speed up decoding.
         * First we set all the table entries to 0(left justified), indicating "too long";
         * (Note too long was set during initialization)
         * then we iterate through the Huffman codes that are short enough and
         * fill in all the entries that correspond to bit sequences starting
         * with that code.
         */

        p = 0;

        for l in 1..=HUFF_LOOKAHEAD {
            for _ in 1..=i32::from(bits[usize::from(l)]) {
                // l -> Current code length,
                // p => Its index in self.code and self.values
                // Generate left justified code followed by all possible bit sequences
                let mut look_bits = (huff_code[p] as usize) << (HUFF_LOOKAHEAD - l);

                for _ in 0..1 << (HUFF_LOOKAHEAD - l) {
                    self.lookup[look_bits] =
                        (u16::from(l) << HUFF_LOOKAHEAD) | u16::from(self.values[p]);
                    look_bits += 1;
                }

                p += 1;
            }
        }
        if !is_progressive && !is_dc {
            self.make_steps();
        }
        // build an ac table that does an equivalent of decode and receive_extend
        if !is_dc {
            let mut fast = [255; 1 << HUFF_LOOKAHEAD];
            // Iterate over number of symbols
            for i in 0..num_symbols {
                // get code size for an item
                let s = huff_size[i];

                if s <= HUFF_LOOKAHEAD {
                    // if it's lower than what we need for our lookup table create the table
                    let c = (huff_code[i] << (HUFF_LOOKAHEAD - s)) as usize;
                    let m = (1 << (HUFF_LOOKAHEAD - s)) as usize;

                    for j in 0..m {
                        fast[c + j] = i as i16;
                    }
                }
            }

            // build a table that decodes both magnitude and value of small ACs in
            // one go.
            let mut fast_ac = Box::new([0; 1 << HUFF_LOOKAHEAD]);

            for i in 0..(1 << HUFF_LOOKAHEAD) {
                let fast_v = fast[i];

                if fast_v < 255 {
                    // get symbol value from AC table
                    let rs = self.values[fast_v as usize];
                    // shift by 4 to get run length
                    let run = i16::from((rs >> 4) & 15);
                    // get magnitude bits stored at the lower 3 bits
                    let mag_bits = i16::from(rs & 15);
                    // length of the bit we've read
                    let len = i16::from(huff_size[fast_v as usize]);

                    if mag_bits != 0 && (len + mag_bits) <= i16::from(HUFF_LOOKAHEAD) {
                        // magnitude code followed by receive_extend code
                        let mut k = ((((i as u16) << (len as u8))
                            & ((1_u16 << HUFF_LOOKAHEAD) - 1))
                            >> (HUFF_LOOKAHEAD - (mag_bits as u8)))
                            as i16;
                        let m = 1 << (mag_bits - 1);

                        if k < m {
                            k += (!0_i16 << mag_bits) + 1;
                        }

                        // if result is small enough fit into fast ac table
                        if (-128..=127).contains(&k) {
                            fast_ac[i] = (k << 8) + (run << 4) + (len + mag_bits);
                        }
                    }
                }
            }
            self.ac_lookup = Some(fast_ac);
        }

        // Validate symbols as being reasonable
        // For AC tables, we make no check, but accept all byte values 0..255
        // For DC tables, we require symbols to be in range 0..15
        if is_dc {
            for i in 0..num_symbols {
                let sym = self.values[i];

                if sym > dc_symbol_limit {
                    return Err(DecodeErrors::HuffmanDecode("Bad Huffman Table".to_string()));
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Codes of one bit up to 16, for symbols of every size, with runs or
    /// without, and each both early and late.
    #[test]
    fn steps_match_the_symbols_one_by_one() {
        for turn in 0..64 {
            let mut values = [0; 256];
            for (index, value) in values.iter_mut().enumerate().take(40) {
                let mixed = (index * 37 + turn * 11) % 64;
                *value = ((mixed >> 4) as u8) << 4 | (mixed & 15).min(10) as u8;
            }
            let mut codes = [1; 17];
            codes[0] = 0;
            codes[5] = 0;
            codes[turn % 3 + 9] = 6;
            let table = HuffmanTable::new(&codes, values, false, false).unwrap();
            for index in 0..1 << STEP_LOOKAHEAD {
                let steps = table.steps.as_ref().unwrap()[index];
                if steps.is_single() {
                    continue;
                }
                let bits = (index as u64) << (64 - STEP_LOOKAHEAD);
                let mut expected = Vec::new();
                let (mut length, mut places, mut ended) = (0, 0, false);
                while length < steps.length() {
                    let step = table.first_step(bits << length);
                    assert!(step.is_known() && !ended);
                    if step.size() == 0 {
                        assert_eq!(step.run(), 0);
                        ended = true;
                    } else {
                        expected.push((places + step.run(), step.value(bits << length)));
                        places += step.run() + 1;
                    }
                    length += step.length();
                }
                assert_eq!(length, steps.length());
                assert_eq!(ended, steps.ends_block());
                assert_eq!(places, steps.places());
                if let (Some(first), Some(last)) = (expected.first(), expected.last()) {
                    assert_eq!((steps.first(), steps.second()), (*first, *last));
                }
            }
        }
    }
}
