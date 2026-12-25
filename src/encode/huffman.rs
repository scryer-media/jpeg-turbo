// Huffman tables made for a scan.
//
// Ported from libjpeg-turbo, commit a09e1684e478, `src/jchuff.c`
// (`jpeg_make_c_derived_tbl` and `jpeg_gen_optimal_table`):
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
//   For conditions of distribution and use, see the accompanying README.ijg
//   file.
//
// Changed here: written in Rust. Counts are 64 bits wide, and a code of any
// length is shortened to 16 bits, where the original gives up above 32.

use super::tables::Standard;

/// How often each symbol comes.
pub(super) type Counts = [u64; 256];

/// A Huffman table as a file holds it.
#[derive(Clone)]
pub(super) struct Table {
    /// How many codes there are of each length from 1 to 16.
    pub(super) counts: [u8; 16],
    /// What they stand for, the shortest first.
    pub(super) symbols: Vec<u8>,
}

/// The code of every symbol, and its length: 0 for a symbol without one.
#[derive(Clone, Copy)]
pub(super) struct Codes {
    pub(super) code: [u16; 256],
    pub(super) length: [u8; 256],
}

impl From<&Standard> for Table {
    fn from(standard: &Standard) -> Self {
        Self {
            counts: standard.counts,
            symbols: standard.symbols.to_vec(),
        }
    }
}

impl Table {
    /// The table that codes symbols which come this often in the fewest bits,
    /// by the procedure of section K.2 of the standard.
    pub(super) fn optimal(counts: &Counts) -> Self {
        /// Stands for a tree that is part of another one.
        const MERGED: u64 = u64::MAX;

        // One more symbol, which comes once, gets the last of the longest
        // codes and is then taken out: no code may be all ones.
        let present: Vec<usize> = (0..256).filter(|&symbol| counts[symbol] > 0).collect();
        let count = present.len() + 1;
        let mut weights: Vec<u64> = present.iter().map(|&symbol| counts[symbol]).collect();
        weights.push(1);

        let mut lengths = vec![0_usize; count];
        // The next symbol of the same tree.
        let mut next = vec![None; count];
        loop {
            // The two lightest trees; of equal ones the last.
            let (mut first, mut second) = (None, None);
            let (mut least, mut less) = (MERGED - 1, MERGED - 1);
            for (at, &weight) in weights.iter().enumerate() {
                if weight <= less {
                    if weight <= least {
                        (second, less) = (first, least);
                        (first, least) = (Some(at), weight);
                    } else {
                        (second, less) = (Some(at), weight);
                    }
                }
            }
            let (Some(first), Some(second)) = (first, second) else {
                break;
            };
            weights[first] += weights[second];
            weights[second] = MERGED;

            let mut deepen = |mut at: usize| {
                lengths[at] += 1;
                while let Some(following) = next[at] {
                    at = following;
                    lengths[at] += 1;
                }
                at
            };
            let last = deepen(first);
            deepen(second);
            next[last] = Some(second);
        }

        let mut by_length = [0_u16; 257];
        for &length in &lengths {
            by_length[length] += 1;
        }
        // Symbols keep the order of their first lengths.
        let mut order: Vec<usize> = (0..present.len()).collect();
        order.sort_by_key(|&at| lengths[at]);
        let symbols = order.iter().map(|&at| present[at] as u8).collect();

        // Codes of more than 16 bits go in pairs: the prefix of a pair becomes
        // the code of one, and a shorter code becomes the prefix of itself and
        // the other.
        for length in (17..by_length.len()).rev() {
            while by_length[length] > 0 {
                let mut shorter = length - 2;
                while by_length[shorter] == 0 {
                    shorter -= 1;
                }
                by_length[length] -= 2;
                by_length[length - 1] += 1;
                by_length[shorter + 1] += 2;
                by_length[shorter] -= 1;
            }
        }
        // The symbol that was added.
        if let Some(longest) = by_length.iter().rposition(|&codes| codes > 0) {
            by_length[longest] -= 1;
        }
        Self {
            counts: std::array::from_fn(|at| by_length[at + 1] as u8),
            symbols,
        }
    }

    pub(super) fn codes(&self) -> Codes {
        let mut codes = Codes {
            code: [0; 256],
            length: [0; 256],
        };
        let mut symbols = self.symbols.iter();
        let mut code = 0_u32;
        for (length, &count) in (1..).zip(&self.counts) {
            for &symbol in symbols.by_ref().take(usize::from(count)) {
                codes.code[usize::from(symbol)] = code as u16;
                codes.length[usize::from(symbol)] = length;
                code += 1;
            }
            code <<= 1;
        }
        codes
    }
}

#[cfg(test)]
mod tests {
    use super::{super::tables::STANDARD_HUFFMAN, *};

    /// Every symbol that comes has a code of at most 16 bits, no code is all
    /// ones and none is the start of another.
    fn check(counts: &Counts) -> Table {
        let table = Table::optimal(counts);
        let total: usize = table.counts.iter().map(|&count| usize::from(count)).sum();
        assert_eq!(total, table.symbols.len());
        assert_eq!(total, counts.iter().filter(|&&count| count > 0).count());
        let codes = table.codes();
        let mut space = 0_u32;
        for symbol in 0..256 {
            let length = codes.length[symbol];
            assert_eq!(length > 0, counts[symbol] > 0);
            if length > 0 {
                space += 1 << (16 - length);
                assert_ne!(u32::from(codes.code[symbol]), (1 << length) - 1);
            }
        }
        assert!(space < 1 << 16);
        table
    }

    #[test]
    fn codes_are_legal_for_any_counts() {
        check(&[0; 256]);
        check(&[1; 256]);
        let mut one = [0; 256];
        one[7] = 5;
        assert_eq!(check(&one).counts[0], 1);
        // Each count the sum of those before it, which gives the longest
        // codes there are.
        for symbols in [10, 18, 40, 60] {
            let mut counts = [0; 256];
            let (mut a, mut b) = (1, 1);
            for count in &mut counts[..symbols] {
                *count = a;
                (a, b) = (b, a + b);
            }
            check(&counts);
        }
        let mut state = 1_u64;
        for _ in 0..200 {
            check(&std::array::from_fn(|_| {
                state = state.wrapping_mul(6_364_136_223_846_793_005) + 1;
                (state >> 40) >> (state >> 59)
            }));
        }
    }

    #[test]
    fn frequent_symbols_have_short_codes() {
        let mut counts = [0; 256];
        counts[..4].copy_from_slice(&[1000, 500, 20, 10]);
        let codes = check(&counts).codes();
        assert_eq!(codes.length[..4], [1, 2, 3, 4]);
    }

    #[test]
    fn standard_tables_are_complete() {
        for table in STANDARD_HUFFMAN.iter().flatten() {
            let total: usize = table.counts.iter().map(|&count| usize::from(count)).sum();
            assert_eq!(total, table.symbols.len());
        }
        let codes = Table::from(&STANDARD_HUFFMAN[0][1]).codes();
        // Table K.5: the end of a block, and a one after no zero.
        assert_eq!((codes.length[0], codes.code[0]), (4, 0b1010));
        assert_eq!((codes.length[1], codes.code[1]), (2, 0b00));
    }
}
