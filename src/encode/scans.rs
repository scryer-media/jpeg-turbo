// The scans of a progressive file.
//
// Ported from mozjpeg, commit 08265790774c, `jcparam.c`
// (`jpeg_simple_progression` and `jpeg_search_progression`) and `jcmaster.c`
// (`select_scans`):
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
//   jcmaster.c:
//     This file was part of the Independent JPEG Group's software:
//     Copyright (C) 1991-1997, Thomas G. Lane.
//     Modified 2003-2010 by Guido Vollbeding.
//     Lossless JPEG Modifications:
//     Copyright (C) 1999, Ken Murchison.
//     libjpeg-turbo Modifications:
//     Copyright (C) 2010, 2016, 2018, 2022-2024, D. R. Commander.
//     Copyright (C) 2014, Mozilla Corporation.
//
//   For conditions of distribution and use, see the accompanying README.ijg
//   file.
//
// Changed here: written in Rust. Luma and chroma are searched by one function,
// a scan is only coded when its symbols alone do not say that another way is
// smaller, and then only its size is kept. The scans of chroma DC coefficients
// that mozjpeg codes and never uses are not coded. There is a script without
// refinements.

//! DC coefficients are one scan of all components. For the AC coefficients of
//! luma, and for those of chroma, two things are searched: how many low bits
//! are left for later scans, and where the coefficients are divided in two.

use super::{entropy::Scan, huffman::Codes, output::Kept};

/// Where the coefficients may be divided: the last one of the first scan.
const SPLITS: [usize; 5] = [2, 8, 5, 12, 18];
/// The division while the low bits are searched.
const FIRST_SPLIT: usize = 8;

const fn dc(components: usize) -> Scan {
    Scan {
        to: 0,
        ..Scan::sequential(components)
    }
}

const fn ac(component: usize, from: usize, to: usize, high: u32, low: u32) -> Scan {
    Scan {
        first: component,
        components: 1,
        from,
        to,
        high,
        low,
    }
}

/// The scans of AC coefficients that are used without a search and have the low
/// bits of luma by themselves.
pub(super) fn refined(components: usize) -> Vec<Scan> {
    let luma = [
        ac(0, 1, 8, 0, 2),
        ac(0, 9, 63, 0, 2),
        ac(0, 1, 63, 2, 1),
        ac(0, 1, 63, 1, 0),
    ];
    if components == 1 {
        return luma.to_vec();
    }
    let [first, luma @ ..] = luma;
    let mut scans = vec![first, ac(1, 1, 8, 0, 0), ac(2, 1, 8, 0, 0)];
    scans.extend(luma);
    scans.extend([ac(1, 9, 63, 0, 0), ac(2, 9, 63, 0, 0)]);
    scans
}

/// The scans of AC coefficients that are used without a search and have all bits
/// at once.
pub(super) fn simple(components: usize) -> Vec<Scan> {
    let both = |component| [ac(component, 1, 8, 0, 0), ac(component, 9, 63, 0, 0)];
    (0..components).flat_map(both).collect()
}

/// The scan of DC coefficients, which comes first.
pub(super) const fn first(components: usize) -> Scan {
    dc(components)
}

/// A scan that may be used.
pub(super) struct Candidate {
    pub(super) scan: Scan,
    /// Its tables and its header, as they are in the file.
    pub(super) header: Vec<u8>,
    pub(super) codes: Codes,
    /// The bytes it takes with the header, as long as none is all ones. Each
    /// that is takes one more, and restarts take some.
    pub(super) least: usize,
    /// The bytes it takes with the header, once that is known.
    pub(super) size: Option<usize>,
    /// The scan itself with its header, if there was room for it when it was
    /// measured.
    pub(super) coded: Option<Kept>,
}

/// The scans found for the AC coefficients of some components.
#[derive(Default)]
pub(super) struct Found {
    /// The scans that leave out as many low bits as there are `refinements`.
    first: Vec<Candidate>,
    /// Those that add a bit each, the lowest first.
    refinements: Vec<Vec<Candidate>>,
}

/// What makes candidates of scans, and finds their sizes.
pub(super) trait Make {
    fn count(&mut self, scans: &[Scan]) -> Vec<Candidate>;

    /// How many scans are best measured at once.
    fn at_once(&self) -> usize;

    /// Finds the sizes that are not known yet, by coding the scans.
    fn measure(&self, candidates: &mut [Candidate]);
}

/// Whether the scans `new` are smaller than the scans `old`. Measures none of them
/// that it does not take to know.
fn smaller(new: &mut [Candidate], old: &mut [Candidate], make: &impl Make) -> bool {
    // The least size, and whether it is the size.
    let state = |scans: &[Candidate]| {
        let size = |scan: &Candidate| scan.size.unwrap_or(scan.least);
        let size: usize = scans.iter().map(size).sum();
        (size, scans.iter().all(|scan| scan.size.is_some()))
    };
    loop {
        let (new_size, new_is_known) = state(new);
        let (old_size, old_is_known) = state(old);
        let smaller = new_size < old_size;
        // The one that seems smaller is measured first.
        match (new_is_known, old_is_known) {
            (true, _) if smaller => return true,
            (_, true) if !smaller => return false,
            _ => {
                let scans = if smaller { &mut *new } else { &mut *old };
                let is_left = |scan: &Candidate| scan.size.is_none();
                let from = scans.iter().position(is_left).unwrap_or(0);
                let to = scans.len().min(from + make.at_once());
                make.measure(&mut scans[from..to]);
            }
        }
    }
}

/// Tries different ways to code the AC coefficients of `components` and gives the
/// smallest. `most_low` is the largest number of low bits left for later.
pub(super) fn search(components: &[usize], most_low: u32, make: &mut impl Make) -> Found {
    let divided = |split, low| -> Vec<Scan> {
        let scans = |&at| [ac(at, 1, split, 0, low), ac(at, split + 1, 63, 0, low)];
        components.iter().flat_map(scans).collect()
    };
    let whole = |high, low| -> Vec<Scan> {
        let scans = components.iter().map(|&at| ac(at, 1, 63, high, low));
        scans.collect()
    };

    let mut refinements: Vec<Vec<Candidate>> = Vec::new();
    let mut at_first_split = make.count(&divided(FIRST_SPLIT, 0));
    for low in 1..=most_low {
        // The refinements so far are in the file either way.
        let mut scans = divided(FIRST_SPLIT, low);
        let count = scans.len();
        scans.append(&mut whole(low, low - 1));
        let mut scans = make.count(&scans);
        if !smaller(&mut scans, &mut at_first_split, make) {
            break;
        }
        refinements.push(scans.split_off(count));
        at_first_split = scans;
    }
    let low = refinements.len() as u32;

    let mut first = make.count(&whole(0, low));
    // The number of the best division, or 0 for none.
    let mut chosen = 0;
    for (number, split) in (1..).zip(SPLITS) {
        let mut scans = if split == FIRST_SPLIT {
            std::mem::take(&mut at_first_split)
        } else {
            make.count(&divided(split, low))
        };
        if smaller(&mut scans, &mut first, make) {
            (first, chosen) = (scans, number);
        }
        // Not divided is best after two, or the third or fourth is no better
        // than the one it is next to.
        if matches!((number, chosen), (2, 0) | (3, 0 | 1 | 3) | (4, 0..=3)) {
            break;
        }
    }
    Found { first, refinements }
}

/// Puts the scans found in the order they have in the file. Refinements that
/// luma and chroma both have come last, so that both get better together.
pub(super) fn arrange(mut luma: Found, mut chroma: Found) -> Vec<Candidate> {
    let both = luma.refinements.len().min(chroma.refinements.len());
    let mut scans = Vec::new();
    for found in [&mut luma, &mut chroma] {
        scans.append(&mut found.first);
        scans.extend(found.refinements.drain(both..).rev().flatten());
    }
    for (luma, chroma) in luma.refinements.into_iter().zip(chroma.refinements).rev() {
        scans.extend(luma);
        scans.extend(chroma);
    }
    scans
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes scans of the sizes that `cost` says, all of which are `more`
    /// larger than what is known before a scan is measured.
    struct Sizes<F> {
        cost: F,
        more: usize,
        counted: Vec<Scan>,
    }

    impl<F: Fn(&Scan) -> usize> Make for Sizes<F> {
        fn count(&mut self, scans: &[Scan]) -> Vec<Candidate> {
            self.counted.extend(scans);
            let candidate = |scan| Candidate {
                scan,
                header: Vec::new(),
                codes: Codes {
                    code: [0; 256],
                    length: [0; 256],
                },
                least: (self.cost)(&scan) - self.more,
                size: None,
                coded: None,
            };
            scans.iter().copied().map(candidate).collect()
        }

        fn at_once(&self) -> usize {
            1
        }

        fn measure(&self, candidates: &mut [Candidate]) {
            for candidate in candidates {
                candidate.size = Some((self.cost)(&candidate.scan));
            }
        }
    }

    /// Searches, and gives the scans that were counted. Those found first are
    /// measured.
    fn sizes(cost: impl Fn(&Scan) -> usize, more: usize) -> (Found, Vec<Scan>) {
        let mut make = Sizes {
            cost,
            more,
            counted: Vec::new(),
        };
        let mut found = search(&[0], 3, &mut make);
        make.measure(&mut found.first);
        (found, make.counted)
    }

    fn size(scans: &[Candidate]) -> usize {
        scans
            .iter()
            .map(|scan| scan.size.unwrap_or(scan.least))
            .sum()
    }

    #[test]
    fn stops_when_more_low_bits_or_divisions_do_not_pay() {
        let (found, counted) = sizes(|scan| 100 + (scan.high * 50) as usize, 1);
        assert!(found.refinements.is_empty());
        assert_eq!(found.first.len(), 1);
        // Two at first, three for one low bit, one whole and one division.
        assert_eq!(counted.len(), 8);
    }

    #[test]
    fn measures_only_what_may_be_smaller() {
        let mut make = Sizes {
            cost: |scan: &Scan| 100 * scan.to,
            more: 5,
            counted: Vec::new(),
        };
        let mut few = make.count(&[ac(0, 1, 2, 0, 0)]);
        let mut many = make.count(&[ac(0, 1, 3, 0, 0)]);
        assert!(!smaller(&mut many, &mut few, &make));
        assert!(smaller(&mut few, &mut many, &make));
        assert!(few[0].size.is_some() && many[0].size.is_none());
        // The same size is not smaller, and takes both to know.
        let mut same = make.count(&[ac(0, 1, 2, 0, 0)]);
        assert!(!smaller(&mut same, &mut few, &make));
        assert!(same[0].size.is_some());
    }

    #[test]
    fn finds_low_bits_and_a_division() {
        let cost = |scan: &Scan| match (scan.high, scan.low, scan.from, scan.to) {
            (0, 2, 1, 63) => 200,
            (0, 2, 1, 5) => 10,
            (0, 2, 1, _) => 95,
            (0, 2, ..) => 90,
            (0, 0, ..) => 500,
            (0, 1, ..) => 300,
            (0, ..) => 400,
            _ => 10,
        };
        // However little is known before.
        for more in [0, 1, 10] {
            let (found, counted) = sizes(cost, more);
            assert_eq!(found.refinements.len(), 2);
            assert_eq!(size(&found.first), 100);
            for (at, scan) in counted.iter().enumerate() {
                assert!(!counted[..at].contains(scan), "{scan:?} came twice");
            }
        }
    }
}
