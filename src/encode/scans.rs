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
// smaller, and the scans of chroma DC coefficients that mozjpeg codes and never
// uses are not coded.

//! DC coefficients are one scan of all components. For the AC coefficients of
//! luma, and for those of chroma, two things are searched: how many low bits
//! are left for later scans, and where the coefficients are divided in two.

use super::{entropy::Scan, huffman::Codes};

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

/// The scans that are used without a search.
pub(super) fn fixed(components: usize) -> Vec<Scan> {
    if components == 1 {
        vec![
            dc(1),
            ac(0, 1, 8, 0, 2),
            ac(0, 9, 63, 0, 2),
            ac(0, 1, 63, 2, 1),
            ac(0, 1, 63, 1, 0),
        ]
    } else {
        vec![
            dc(components),
            ac(0, 1, 8, 0, 2),
            ac(1, 1, 8, 0, 0),
            ac(2, 1, 8, 0, 0),
            ac(0, 9, 63, 0, 2),
            ac(0, 1, 63, 2, 1),
            ac(0, 1, 63, 1, 0),
            ac(1, 9, 63, 0, 0),
            ac(2, 9, 63, 0, 0),
        ]
    }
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
    /// With the header, once it was coded.
    pub(super) coded: Option<Vec<u8>>,
}

/// The scans found for the AC coefficients of some components, coded.
#[derive(Default)]
pub(super) struct Found {
    /// The scans that leave out as many low bits as there are `refinements`.
    first: Vec<Candidate>,
    /// Those that add a bit each, the lowest first.
    refinements: Vec<Vec<Candidate>>,
}

/// Whether the scans `new` are smaller than the scans `old`. Codes as few of
/// them as it takes to know.
fn smaller(
    new: &mut [Candidate],
    old: &mut [Candidate],
    code: &impl Fn(&Candidate) -> Vec<u8>,
) -> bool {
    // The least size, and the first scan that is not coded.
    let state = |scans: &[Candidate]| {
        let size = |scan: &Candidate| scan.coded.as_ref().map_or(scan.least, Vec::len);
        let size: usize = scans.iter().map(size).sum();
        (size, scans.iter().position(|scan| scan.coded.is_none()))
    };
    loop {
        let (new_size, new_left) = state(new);
        let (old_size, old_left) = state(old);
        // The one that seems smaller is coded first.
        let scan = match (new_left, old_left) {
            (None, _) if new_size < old_size => return true,
            (_, None) if new_size >= old_size => return false,
            (Some(at), _) if new_size < old_size => &mut new[at],
            (_, Some(at)) => &mut old[at],
            (Some(at), None) => &mut new[at],
            (None, None) => return new_size < old_size,
        };
        scan.coded = Some(code(scan));
    }
}

/// Codes the AC coefficients of `components` in different ways and gives the
/// smallest. `most_low` is the largest number of low bits left for later.
/// `count` makes a candidate of a scan, and `code` gives its bytes.
pub(super) fn search(
    components: &[usize],
    most_low: u32,
    count: impl Fn(&Scan) -> Candidate,
    code: impl Fn(&Candidate) -> Vec<u8>,
) -> Found {
    let divided = |split, low| -> Vec<Candidate> {
        components
            .iter()
            .flat_map(|&at| [ac(at, 1, split, 0, low), ac(at, split + 1, 63, 0, low)])
            .map(|scan| count(&scan))
            .collect()
    };
    let whole = |high, low| -> Vec<Candidate> {
        let scans = components.iter().map(|&at| ac(at, 1, 63, high, low));
        scans.map(|scan| count(&scan)).collect()
    };

    let mut refinements: Vec<Vec<Candidate>> = Vec::new();
    let mut at_first_split = divided(FIRST_SPLIT, 0);
    for low in 1..=most_low {
        // The refinements so far are in the file either way.
        let mut scans = divided(FIRST_SPLIT, low);
        let count = scans.len();
        scans.append(&mut whole(low, low - 1));
        if !smaller(&mut scans, &mut at_first_split, &code) {
            break;
        }
        refinements.push(scans.split_off(count));
        at_first_split = scans;
    }
    let low = refinements.len() as u32;

    let mut first = whole(0, low);
    // The number of the best division, or 0 for none.
    let mut chosen = 0;
    for (number, split) in (1..).zip(SPLITS) {
        let mut scans = if split == FIRST_SPLIT {
            std::mem::take(&mut at_first_split)
        } else {
            divided(split, low)
        };
        if smaller(&mut scans, &mut first, &code) {
            (first, chosen) = (scans, number);
        }
        // Not divided is best after two, or the third or fourth is no better
        // than the one it is next to.
        if matches!((number, chosen), (2, 0) | (3, 0 | 1 | 3) | (4, 0..=3)) {
            break;
        }
    }
    for scan in refinements.iter_mut().flatten().chain(&mut first) {
        if scan.coded.is_none() {
            scan.coded = Some(code(scan));
        }
    }
    Found { first, refinements }
}

/// Puts the scans found in the order they have in the file. Refinements that
/// luma and chroma both have come last, so that both get better together.
pub(super) fn arrange(mut luma: Found, mut chroma: Found, out: &mut Vec<u8>) {
    let both = luma.refinements.len().min(chroma.refinements.len());
    let mut put = |scans: Vec<Candidate>| {
        for coded in scans.into_iter().filter_map(|scan| scan.coded) {
            out.extend_from_slice(&coded);
        }
    };
    for found in [&mut luma, &mut chroma] {
        put(std::mem::take(&mut found.first));
        for scans in found.refinements.drain(both..).rev() {
            put(scans);
        }
    }
    for (luma, chroma) in luma.refinements.into_iter().zip(chroma.refinements).rev() {
        put(luma);
        put(chroma);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// Searches with sizes made up by `cost`, all of which are `more` larger
    /// than what is known before a scan is coded. Gives the scans that were
    /// counted, and those that were coded.
    fn sizes(cost: impl Fn(&Scan) -> usize, more: usize) -> (Found, Vec<Scan>, Vec<Scan>) {
        let counted = RefCell::new(Vec::new());
        let coded = RefCell::new(Vec::new());
        let count = |scan: &Scan| {
            counted.borrow_mut().push(*scan);
            Candidate {
                scan: *scan,
                header: Vec::new(),
                codes: Codes {
                    code: [0; 256],
                    length: [0; 256],
                },
                least: cost(scan) - more,
                coded: None,
            }
        };
        let code = |candidate: &Candidate| {
            coded.borrow_mut().push(candidate.scan);
            vec![0; cost(&candidate.scan)]
        };
        let found = search(&[0], 3, count, code);
        (found, counted.into_inner(), coded.into_inner())
    }

    fn size(scans: &[Candidate]) -> usize {
        scans
            .iter()
            .flat_map(|scan| &scan.coded)
            .map(Vec::len)
            .sum()
    }

    #[test]
    fn stops_when_more_low_bits_or_divisions_do_not_pay() {
        let (found, counted, coded) = sizes(|scan| 100 + (scan.high * 50) as usize, 1);
        assert!(found.refinements.is_empty());
        assert_eq!(found.first.len(), 1);
        // Two at first, three for one low bit, one whole and one division.
        assert_eq!(counted.len(), 8);
        // The two at first and the whole one.
        assert_eq!(coded.len(), 3);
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
            let (found, counted, coded) = sizes(cost, more);
            assert_eq!(found.refinements.len(), 2);
            assert_eq!(size(&found.first), 100);
            for scans in [counted, coded] {
                for (at, scan) in scans.iter().enumerate() {
                    assert!(!scans[..at].contains(scan), "{scan:?} came twice");
                }
            }
        }
    }
}
