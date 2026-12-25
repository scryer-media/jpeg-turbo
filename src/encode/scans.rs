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
// a scan that was coded before is not coded again, and the scans of chroma DC
// coefficients that mozjpeg codes and never uses are not coded.

//! DC coefficients are one scan of all components. For the AC coefficients of
//! luma, and for those of chroma, two things are searched: how many low bits
//! are left for later scans, and where the coefficients are divided in two.

use super::entropy::Scan;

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

/// The scans found for the AC coefficients of some components, coded.
#[derive(Default)]
pub(super) struct Found {
    /// The scans that leave out as many low bits as there are `refinements`.
    first: Vec<Vec<u8>>,
    /// Those that add a bit each, the lowest first.
    refinements: Vec<Vec<Vec<u8>>>,
}

fn size(scans: &[Vec<u8>]) -> usize {
    scans.iter().map(Vec::len).sum()
}

/// Codes the AC coefficients of `components` in different ways and gives the
/// smallest. `most_low` is the largest number of low bits left for later.
pub(super) fn search(
    components: &[usize],
    most_low: u32,
    encode: impl Fn(&Scan) -> Vec<u8>,
) -> Found {
    let divided = |split, low| -> Vec<Vec<u8>> {
        components
            .iter()
            .flat_map(|&at| [ac(at, 1, split, 0, low), ac(at, split + 1, 63, 0, low)])
            .map(|scan| encode(&scan))
            .collect()
    };
    let whole = |high, low| -> Vec<Vec<u8>> {
        let scans = components.iter().map(|&at| ac(at, 1, 63, high, low));
        scans.map(|scan| encode(&scan)).collect()
    };

    let mut refinements = Vec::new();
    let mut at_first_split = divided(FIRST_SPLIT, 0);
    let mut best = size(&at_first_split);
    for low in 1..=most_low {
        refinements.push(whole(low, low - 1));
        let scans = divided(FIRST_SPLIT, low);
        let cost = size(&scans) + refinements.iter().map(|scans| size(scans)).sum::<usize>();
        if cost >= best {
            refinements.pop();
            break;
        }
        best = cost;
        at_first_split = scans;
    }
    let low = refinements.len() as u32;

    let mut first = whole(0, low);
    let mut best = size(&first);
    // The number of the best division, or 0 for none.
    let mut chosen = 0;
    for (number, split) in (1..).zip(SPLITS) {
        let scans = if split == FIRST_SPLIT {
            std::mem::take(&mut at_first_split)
        } else {
            divided(split, low)
        };
        let cost = size(&scans);
        if cost < best {
            (first, best, chosen) = (scans, cost, number);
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
pub(super) fn arrange(mut luma: Found, mut chroma: Found, out: &mut Vec<u8>) {
    let both = luma.refinements.len().min(chroma.refinements.len());
    let mut put = |scans: Vec<Vec<u8>>| scans.iter().for_each(|scan| out.extend_from_slice(scan));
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

    /// Searches with sizes made up by `cost`, and gives the scans asked for.
    fn sizes(cost: impl Fn(&Scan) -> usize) -> (Found, Vec<Scan>) {
        let asked = RefCell::new(Vec::new());
        let found = search(&[0], 3, |scan| {
            asked.borrow_mut().push(*scan);
            vec![0; cost(scan)]
        });
        (found, asked.into_inner())
    }

    #[test]
    fn stops_when_more_low_bits_or_divisions_do_not_pay() {
        let (found, asked) = sizes(|scan| 100 + (scan.high * 50) as usize);
        assert!(found.refinements.is_empty());
        assert_eq!(found.first.len(), 1);
        // Two at first, three for one low bit, one whole and one division.
        assert_eq!(asked.len(), 8);
    }

    #[test]
    fn finds_low_bits_and_a_division() {
        let (found, asked) = sizes(|scan| match (scan.high, scan.low, scan.from, scan.to) {
            (0, 2, 1, 63) => 200,
            (0, 2, 1, 5) => 10,
            (0, 2, 1, _) => 95,
            (0, 2, ..) => 90,
            (0, 0, ..) => 500,
            (0, 1, ..) => 300,
            (0, ..) => 400,
            _ => 10,
        });
        assert_eq!(found.refinements.len(), 2);
        assert_eq!(size(&found.first), 100);
        for (at, scan) in asked.iter().enumerate() {
            assert!(!asked[..at].contains(scan), "{scan:?} was coded twice");
        }
    }
}
