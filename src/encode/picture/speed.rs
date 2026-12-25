//! How long the encoder takes with each level of vector instructions this CPU
//! has. Nothing is checked, so these tests run only when they are asked for:
//!
//! ```text
//! cargo test --release --locked --lib -- --ignored --nocapture --test-threads=1 speed
//! ```
//!
//! The levels take turns, and the shortest time of each counts. Behind the time is
//! how many times as fast it is as the level before.

use std::{hint::black_box, time::Instant};

use super::{
    super::{
        bits::Sink,
        coding::{code_all, write_with},
        kernels::each_level,
        output::Held,
        store::{Packed, packed},
        tally::{self, Tally},
    },
    *,
};
use crate::Effort;

/// Times `run`, which goes over `units` of something, with each level.
fn time(what: &str, unit: &str, units: usize, rounds: usize, mut run: impl FnMut()) {
    let mut least: Vec<(&str, f64)> = Vec::new();
    for _ in 0..rounds {
        let mut number = 0;
        each_level(|level| {
            let start = Instant::now();
            run();
            let time = start.elapsed().as_secs_f64() * 1e9 / units as f64;
            match least.get_mut(number) {
                Some((_, least)) => *least = least.min(time),
                None => least.push((level, time)),
            }
            number += 1;
        });
    }
    print!("{what:44}");
    let mut before = None;
    for (level, time) in least {
        print!(" {level} {time:9.3}");
        match before.replace(time) {
            Some(before) => print!(" x{:4.2}", before / time),
            None => print!("      "),
        }
    }
    println!(" ns/{unit}");
}

/// A picture of soft shapes of many sizes, with more small ones the larger
/// `detail` is, up to 1.
fn picture(width: usize, height: usize, detail: f32) -> Vec<u8> {
    fn corner(x: usize, y: usize, seed: usize) -> f32 {
        let mut mixed = (x * 0x9E37 + y * 0x5_8F35 + seed * 0x1_3C6F) as u32;
        for _ in 0..2 {
            mixed = (mixed ^ mixed >> 15).wrapping_mul(0x2C1B_3C6D);
        }
        (mixed >> 16) as f32 / 65535.0 - 0.5
    }
    let mut out = vec![0; width * height * 3];
    for (y, row) in out.chunks_exact_mut(width * 3).enumerate() {
        let mut sums = vec![[0.0_f32; 3]; width];
        for shift in 0..8 {
            let size = 1 << shift;
            let height_of = 170.0 * (size as f32 / 128.0).powf(1.3 - detail);
            let down = (y % size) as f32 / size as f32;
            for (channel, part) in [(0, 1.0), (1, 0.3), (2, 0.3)] {
                let seed = shift * 3 + channel;
                let at = |x| {
                    let (top, bottom) = (corner(x, y / size, seed), corner(x, y / size + 1, seed));
                    top + (bottom - top) * down
                };
                let (mut left, mut right) = (at(0), at(1));
                for (x, sums) in sums.iter_mut().enumerate() {
                    if x % size == 0 && x > 0 {
                        (left, right) = (right, at(x / size + 1));
                    }
                    let across = (x % size) as f32 / size as f32;
                    sums[channel] += (left + (right - left) * across) * height_of * part;
                }
            }
        }
        for (pixel, [grey, red, blue]) in row.as_chunks_mut::<3>().0.iter_mut().zip(sums) {
            *pixel = [grey + red, grey - red / 2.0 - blue / 2.0, grey + blue]
                .map(|value| (value + 128.0) as u8);
        }
    }
    out
}

/// The picture before its levels are coded.
fn transformed<'a>(options: &EncodeOptions<'a>, pixels: &[u8], width: usize) -> Picture<'a> {
    let height = pixels.len() / width / 3;
    let subsampling = Some(Subsampling::I444);
    let size = [width, height].map(|side| u16::try_from(side).expect("a small picture"));
    let picture = Picture::new(options, size[0], size[1], subsampling, false);
    let mut picture = picture.expect("it fits");
    for row in pixels.chunks_exact(width * 3) {
        let result = picture.push_pixels(row, Pixels::Rgb, &mut Held::new());
        result.expect("it fits");
    }
    picture
}

/// Codes a scan into nothing.
fn run<S: Sink>(scan: &Scan, planes: &[Plane], mut sink: S) -> S {
    let result = code_all(scan, planes, 0, &mut sink, |_| Ok::<_, ()>(()));
    result.expect("nothing fails");
    sink
}

/// Blocks of which each has `count` coefficients with small values, the most of
/// them at the front.
fn blocks_with(count: usize) -> Vec<Block> {
    let mut state = 1_u32;
    let mut random = |below: usize| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 12) as usize % below
    };
    let spread = (4 * count).min(63);
    let mut block = || {
        let mut block = [0; 64];
        for _ in 0..count {
            let mut at = 1 + random(spread).min(random(spread));
            while block[at] != 0 {
                at = at % 63 + 1;
            }
            block[at] = [1, -1, 1, -1, 2, -2, 3, -5][random(8)];
        }
        block
    };
    (0..2048).map(|_| block()).collect()
}

#[test]
#[ignore = "measures"]
fn speed_of_kernels() {
    println!();
    let width = 1280;
    let pixels = picture(width, 64, 0.5);
    let rgba: Vec<u8> = pixels
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [r, g, b, 255])
        .collect();
    let mut planes = [(); 3].map(|()| vec![0; width]);
    let [y, cb, cr] = &mut planes;
    time("colours of RGB", "pixel", width * 64, 300, || {
        for row in black_box(&pixels).chunks_exact(width * 3) {
            samples::ycbcr_row::<3>(row, y, cb, cr);
        }
    });
    time("colours of RGBA", "pixel", width * 64, 300, || {
        for row in black_box(&rgba).chunks_exact(width * 4) {
            samples::ycbcr_row::<4>(row, y, cb, cr);
        }
    });

    let options = EncodeOptions::new(80).with_trellis(false);
    let mut held = transformed(&options, &pixels, width);
    let quantizer = &held.levels[0].quantizer;
    let luma = &mut held.units.components[0];
    for (what, plain, deringing) in [
        ("transform", false, false),
        ("transform, looking for white", false, true),
        ("transform and quantizer", true, true),
    ] {
        time(what, "block", width / 8, 3000, || {
            luma.filled = 8;
            luma.transform(quantizer, plain, deringing);
            black_box(&luma.blocks);
        });
    }

    #[cfg(target_arch = "x86_64")]
    tried::transforms(luma, quantizer, width / 8);

    for count in [1, 2, 3, 5, 8, 16, 40] {
        let blocks = blocks_with(count);
        let bytes = packed(&blocks);
        for (what, divisions) in [
            ("all divisions", 0..tally::DIVISIONS.len()),
            ("one division", tally::USUAL),
        ] {
            let mut tally = Tally::new(0, 0, divisions);
            let what = format!("tally, {count} coefficients, {what}");
            time(&what, "block", blocks.len(), 300, || {
                tally.blocks(black_box(Packed::of(&bytes)));
            });
        }
        #[cfg(target_arch = "x86_64")]
        tried::tallies(Packed::of(&bytes));
    }
}

/// Other ways to do what [`Level::Avx512`](super::super::kernels::Level) does, to
/// tell which is the fastest. The first of each is what the encoder uses.
#[cfg(target_arch = "x86_64")]
mod tried {
    use super::{
        super::super::{
            kernels::{Avx2, Avx512, x86},
            masks::{Refined, Symbols, Vectors},
        },
        *,
    };

    /// The masks with 512 bits if `WIDE` and with 256 otherwise, the correction
    /// bits all at once if `GATHER`, and the symbols from `MANY` on.
    #[derive(Clone, Copy)]
    struct Tried<const MANY: u32, const GATHER: bool, const WIDE: bool>(Avx512, Avx2);

    impl<const MANY: u32, const GATHER: bool, const WIDE: bool> Vectors for Tried<MANY, GATHER, WIDE> {
        const MANY: u32 = MANY;

        #[inline(always)]
        fn nonzero(self, block: &Block) -> u64 {
            if WIDE {
                self.0.nonzero(block)
            } else {
                self.1.nonzero(block)
            }
        }
        #[inline(always)]
        fn present(self, block: &Block, low: u32) -> u64 {
            if WIDE {
                self.0.present(block, low)
            } else {
                self.1.present(block, low)
            }
        }
        #[inline(always)]
        fn refined(self, block: &Block, low: u32) -> Refined {
            if WIDE {
                self.0.refined(block, low)
            } else {
                self.1.refined(block, low)
            }
        }
        #[inline(always)]
        fn gathered(self, bits: u64, of: u64) -> u64 {
            if GATHER {
                self.0.gathered(bits, of)
            } else {
                self.1.gathered(bits, of)
            }
        }
        #[inline(always)]
        fn symbols(
            self,
            block: &Block,
            all: u64,
            low: u32,
            parts: &[u8; 64],
            out: &mut Symbols,
        ) -> u64 {
            self.0.symbols(block, all, low, parts, out)
        }
    }

    /// Prints the least time of each, which take turns.
    fn turns<const N: usize>(units: usize, rounds: usize, mut ways: [(&str, &mut dyn FnMut()); N]) {
        let mut least = [f64::MAX; N];
        for _ in 0..rounds {
            for ((_, way), least) in ways.iter_mut().zip(&mut least) {
                let start = Instant::now();
                way();
                *least = least.min(start.elapsed().as_secs_f64() * 1e9 / units as f64);
            }
        }
        for ((what, _), least) in ways.iter().zip(least) {
            println!("    {what:40} {least:9.3}");
        }
    }

    fn both() -> Option<(Avx512, Avx2)> {
        Avx512::get().zip(Avx2::get())
    }

    /// From how many coefficients on all symbols of a block are found at once.
    pub(super) fn tallies(blocks: Packed<'_>) {
        fn run<const MANY: u32>((widest, wide): (Avx512, Avx2), blocks: Packed<'_>) {
            let mut tally = Tally::new(0, 0, tally::USUAL);
            let vectors = Tried::<MANY, true, true>(widest, wide);
            // SAFETY: the CPU has the features, or there were no `widest`.
            unsafe { tally::widest(&mut tally, vectors, black_box(blocks)) };
            black_box(&tally);
        }
        let Some(has) = both() else {
            return;
        };
        turns(
            blocks.count(),
            300,
            [
                ("at once from 3 on", &mut || run::<3>(has, blocks)),
                ("at once from 1 on", &mut || run::<1>(has, blocks)),
                ("at once from 2 on", &mut || run::<2>(has, blocks)),
                ("at once from 5 on", &mut || run::<5>(has, blocks)),
                ("one by one", &mut || run::<65>(has, blocks)),
            ],
        );
    }

    /// The masks and the correction bits of a scan.
    pub(super) fn scans<const KIND: u8, S: Sink>(
        scan: &Scan,
        blocks: &[Block],
        sink: impl Fn() -> S,
    ) {
        #[target_feature(
            enable = "avx2,bmi1,bmi2,lzcnt,popcnt,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2"
        )]
        fn widest<const KIND: u8, S: Sink>(
            vectors: impl Vectors,
            scan: &Scan,
            blocks: &[Block],
            sink: &mut S,
        ) {
            let blocks = Blocks::Alone(blocks);
            coding::code_with::<KIND, S>(vectors, scan, blocks, &mut Coder::new(*scan, 0), sink);
        }
        let Some((a, b)) = both() else {
            return;
        };
        let mut sinks = [sink(), sink(), sink()];
        let [first, second, third] = &mut sinks;
        turns(
            blocks.len(),
            15,
            [
                ("masks of 512 bits, pext", &mut || {
                    *first = sink();
                    let vectors = Tried::<3, true, true>(a, b);
                    // SAFETY: the CPU has the features, or there were no `a`.
                    unsafe { widest::<KIND, S>(vectors, scan, blocks, first) };
                }),
                ("masks of 256 bits, pext", &mut || {
                    *second = sink();
                    let vectors = Tried::<3, true, false>(a, b);
                    // SAFETY: as above.
                    unsafe { widest::<KIND, S>(vectors, scan, blocks, second) };
                }),
                ("masks of 512 bits, no pext", &mut || {
                    *third = sink();
                    let vectors = Tried::<3, false, true>(a, b);
                    // SAFETY: as above.
                    unsafe { widest::<KIND, S>(vectors, scan, blocks, third) };
                }),
            ],
        );
    }

    /// The transform of a row of blocks and the quantizer.
    pub(super) fn transforms(luma: &mut Component, quantizer: &Quantizer, blocks: usize) {
        #[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
        fn two(samples: &[u8], line: usize) -> [Option<Block>; 2] {
            x86::forward_two(samples, line, true)
        }
        #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
        fn registers(this: &mut Component, quantizer: &Quantizer) {
            // SAFETY: `transforms` has asked for the features.
            let two = |samples: &[u8], line| unsafe { two(samples, line) };
            this.transform_with(quantizer, true, true, Some(two));
        }
        #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt,avx512f,avx512bw,avx512vl")]
        fn all(this: &mut Component, quantizer: &Quantizer) {
            let two = |samples: &[u8], line| x86::forward_two(samples, line, true);
            this.transform_with(quantizer, true, true, Some(two));
        }
        if both().is_none() {
            return;
        }
        let luma = std::cell::RefCell::new(luma);
        let run = |way: &dyn Fn(&mut Component)| {
            let luma = &mut **luma.borrow_mut();
            luma.filled = 8;
            way(luma);
            black_box(&luma.blocks);
        };
        turns(
            blocks,
            3000,
            [
                ("AVX2", &mut || {
                    run(&|luma| luma.transform(quantizer, true, true));
                }),
                ("transform with 32 registers of 256 bits", &mut || {
                    // SAFETY: the CPU has the features, as `both` gave some.
                    run(&|luma| unsafe { registers(luma, quantizer) });
                }),
                ("that, and the quantizer with 512 bits", &mut || {
                    // SAFETY: as above.
                    run(&|luma| unsafe { all(luma, quantizer) });
                }),
            ],
        );
    }
}

#[test]
#[ignore = "measures"]
fn speed_of_scans() {
    println!();
    let (width, height) = (1280, 720);
    for (kind, detail) in [("smooth", 0.0), ("detailed", 0.9)] {
        let pixels = picture(width, height, detail);
        let options = EncodeOptions::new(80).with_trellis(false);
        let held = transformed(&options, &pixels, width);
        let Stage::Kept(planes) = &held.stage else {
            panic!("the levels are kept");
        };
        let blocks = planes[0].rows().flatten().map(|sparse| sparse.block());
        let luma = &blocks.collect::<Vec<Block>>()[..];
        let bytes = packed(luma);
        for (what, divisions) in [
            ("all divisions", 0..tally::DIVISIONS.len()),
            ("one division", tally::USUAL),
        ] {
            let mut tally = Tally::new(0, 0, divisions);
            let what = format!("tally, {what}, {kind}");
            time(&what, "block", luma.len(), 30, || {
                tally.blocks(black_box(Packed::of(&bytes)));
            });
        }
        #[cfg(target_arch = "x86_64")]
        tried::tallies(Packed::of(&bytes));
        let first = Scan {
            first: 0,
            components: 1,
            from: 1,
            to: 63,
            high: 0,
            low: 1,
        };
        let refining = Scan {
            high: 1,
            low: 0,
            ..first
        };
        for (what, scan) in [
            ("sequential", Scan::sequential(3)),
            ("first", first),
            ("refining", refining),
        ] {
            let blocks = planes[..scan.components]
                .iter()
                .map(|plane| plane.shape().blocks())
                .sum();
            let mut counts = run(&scan, planes, Counter::new()).counts;
            time(
                &format!("count, {what}, {kind}"),
                "block",
                blocks,
                15,
                || {
                    counts = run(&scan, planes, Counter::new()).counts;
                },
            );
            let tables = tables_of(&scan, |number, _| Table::optimal(&counts[number]));
            let codes = codes_of(&tables);
            let mut out: Vec<u8> = Vec::new();
            time(
                &format!("write, {what}, {kind}"),
                "block",
                blocks,
                15,
                || {
                    out.clear();
                    write_with(&scan, planes, 0, &codes, &mut out).expect("it fits");
                },
            );
            #[cfg(target_arch = "x86_64")]
            if scan.kind() == super::super::entropy::REFINED_AC {
                const KIND: u8 = super::super::entropy::REFINED_AC;
                println!("  count");
                tried::scans::<KIND, _>(&scan, luma, Counter::new);
                println!("  write");
                let writer = || Writer::new(&codes, scan.low, Vec::new());
                tried::scans::<KIND, _>(&scan, luma, writer);
            }
        }
    }
}

#[test]
#[ignore = "measures"]
fn speed_of_pictures() {
    println!();
    for (width, height, rounds) in [(500, 750, 25), (1280, 720, 15), (3840, 2160, 7)] {
        for (kind, detail) in [("smooth", 0.0), ("detailed", 0.9)] {
            let pixels = picture(width, height, detail);
            for subsampling in [crate::Layout::I420, crate::Layout::I444] {
                for effort in [
                    Effort::Best,
                    Effort::Balanced,
                    Effort::Fast,
                    Effort::Fastest,
                ] {
                    let options = EncodeOptions::new(80)
                        .with_effort(effort)
                        .with_subsampling(subsampling);
                    let encode = || {
                        let size = [width as u32, height as u32];
                        crate::encode_rgb8(&pixels, size[0], size[1], &options).expect("it encodes")
                    };
                    let bits = encode().len() as f64 * 8.0 / (width * height) as f64;
                    let what = format!("{width} {kind} {subsampling:?} {effort:?} {bits:.2} bits");
                    time(&what, "pixel", width * height, rounds, || {
                        black_box(encode());
                    });
                }
            }
        }
    }
}
