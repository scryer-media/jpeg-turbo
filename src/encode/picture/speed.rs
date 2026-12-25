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
