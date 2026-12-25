//! Every mix of sampling factors that divide the largest ones decodes.
//!
//! The files are written here. The samples of the components are upsampled by
//! the rules of libjpeg-turbo, one sample at a time, and compared with what
//! the decoder makes of them.

use core::ops::ControlFlow;

use jpeg_turbo::{ColorSpace, DecoderOptions, JpegDecoder, ZCursor};

type Factors = [(usize, usize); 3];

/// The bits of a scan, most significant first.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    held: u32,
    count: u32,
}

impl Bits {
    fn put(&mut self, value: u32, count: u32) {
        for bit in (0..count).rev() {
            self.held = self.held << 1 | (value >> bit & 1);
            self.count += 1;
            if self.count == 8 {
                self.bytes.push(self.held as u8);
                if self.held == 0xff {
                    self.bytes.push(0);
                }
                (self.held, self.count) = (0, 0);
            }
        }
    }

    /// A block of three coefficients, with a code of four bits for each size.
    fn block(&mut self, dc: i32, ac: [i32; 2]) {
        for value in [dc, ac[0], ac[1]] {
            let size = 32 - value.unsigned_abs().leading_zeros();
            self.put(size, 4);
            let bits = if value < 0 { value - 1 } else { value };
            self.put(bits as u32 & ((1 << size) - 1), size);
        }
        // The end of the block.
        self.put(9, 4);
    }

    fn finish(mut self) -> Vec<u8> {
        while self.count != 0 {
            self.put(1, 1);
        }
        self.bytes
    }
}

/// A baseline file with these factors, and noise in it.
fn file(factors: Factors, width: usize, height: usize, interleaved: bool) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8, 0xff, 0xdb, 0, 67, 0];
    out.extend([8; 64]);
    out.extend([0xff, 0xc0, 0, 17, 8]);
    out.extend((height as u16).to_be_bytes());
    out.extend((width as u16).to_be_bytes());
    out.push(3);
    for (id, (h, v)) in (1..).zip(factors) {
        out.extend([id, (h << 4 | v) as u8, 0]);
    }
    // Codes of four bits: the sizes 0 to 8, and in the AC table 1 to 8 with
    // no zeros before them and the end of a block as the code 9. The code 0
    // is never used there.
    for class in [0, 0x10] {
        out.extend([0xff, 0xc4, 0, 29, class, 0, 0, 0, 10]);
        out.extend([0; 12]);
        let last = if class == 0 { 9 } else { 0 };
        let first = if class == 0 { 0 } else { 0xf0 };
        out.extend([first, 1, 2, 3, 4, 5, 6, 7, 8, last]);
    }

    let h_max = factors.iter().map(|f| f.0).max().unwrap();
    let v_max = factors.iter().map(|f| f.1).max().unwrap();
    let mcus = (width.div_ceil(8 * h_max), height.div_ceil(8 * v_max));
    let mut state = 0x9e37_79b9_u32;
    let mut noise = |range: i32| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        // No value is 0: the AC table has no code for it.
        let value = (state >> 8) as i32 % range + 1;
        if state & 1 == 0 { value } else { -value }
    };
    let mut before = [0; 3];
    let mut block = |bits: &mut Bits, component: usize| {
        let dc = noise(100);
        bits.block(dc - before[component], [noise(60), noise(60)]);
        before[component] = dc;
    };

    let scans: &[&[usize]] = if interleaved {
        &[&[0, 1, 2]]
    } else {
        &[&[0], &[1], &[2]]
    };
    for scan in scans {
        let count = scan.len();
        out.extend([0xff, 0xda, 0, 6 + 2 * count as u8, count as u8]);
        for component in *scan {
            out.extend([*component as u8 + 1, 0]);
        }
        out.extend([0, 63, 0]);
        let mut bits = Bits::default();
        if let [component] = **scan {
            let (h, v) = factors[component];
            let across = (width * h).div_ceil(h_max).div_ceil(8);
            let down = (height * v).div_ceil(v_max).div_ceil(8);
            for _ in 0..across * down {
                block(&mut bits, component);
            }
        } else {
            for _ in 0..mcus.0 * mcus.1 {
                for component in *scan {
                    let (h, v) = factors[*component];
                    for _ in 0..h * v {
                        block(&mut bits, *component);
                    }
                }
            }
        }
        out.extend(bits.finish());
    }
    out.extend([0xff, 0xd9]);
    out
}

/// Two samples for each one of a row, as `h2v1_fancy_upsample` makes them.
fn twice_across(row: &[i32]) -> Vec<i32> {
    let last = row.len() - 1;
    let mut out = Vec::new();
    for (x, &here) in row.iter().enumerate() {
        out.push(if x == 0 {
            here
        } else {
            (3 * here + row[x - 1] + 1) >> 2
        });
        out.push(if x == last {
            here
        } else {
            (3 * here + row[x + 1] + 2) >> 2
        });
    }
    out
}

/// The same after `h2v2_fancy_upsample` has added two rows up.
fn twice_across_sums(row: &[i32]) -> Vec<i32> {
    let last = row.len() - 1;
    let mut out = Vec::new();
    for (x, &here) in row.iter().enumerate() {
        let left = if x == 0 { here } else { row[x - 1] };
        let right = if x == last { here } else { row[x + 1] };
        out.push((3 * here + left + 8) >> 4);
        out.push((3 * here + right + 7) >> 4);
    }
    out
}

/// The row `y` of a picture that has `across` and `down` samples for each one
/// of these rows.
fn upsampled(rows: &[Vec<i32>], across: usize, down: usize, y: usize) -> Vec<i32> {
    let here = &rows[y / down];
    // The nearest row beside this one, and at the edges the row itself.
    let beside = if y.is_multiple_of(2) {
        &rows[(y / down).saturating_sub(1)]
    } else {
        &rows[(y / down + 1).min(rows.len() - 1)]
    };
    let both = here.iter().zip(beside).map(|(&a, &b)| 3 * a + b);
    let interpolates = here.len() > 2;
    match (across, down) {
        (2, 1) if interpolates => twice_across(here),
        (1, 2) => both.map(|sum| (sum + 1 + y as i32 % 2) >> 2).collect(),
        (2, 2) if interpolates => twice_across_sums(&both.collect::<Vec<_>>()),
        _ => here
            .iter()
            .flat_map(|&sample| core::iter::repeat_n(sample, across))
            .collect(),
    }
}

fn check(factors: Factors, width: usize, height: usize, interleaved: bool) {
    let name = format!("{factors:?} {width}x{height} interleaved {interleaved}");
    let file = file(factors, width, height, interleaved);
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::YCbCr)
        .set_strict_mode(true);
    let decoder = || JpegDecoder::new_with_options(ZCursor::new(&file[..]), options);

    let mut planes = [const { Vec::new() }; 3];
    decoder()
        .decode_planes(&mut |rows| {
            for row in rows.samples.chunks(rows.stride) {
                let row = row[..rows.width].iter().map(|&s| i32::from(s)).collect();
                planes[rows.component].push(row);
            }
            ControlFlow::Continue(())
        })
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));

    let h_max = factors.iter().map(|f| f.0).max().unwrap();
    let v_max = factors.iter().map(|f| f.1).max().unwrap();
    let mut expected = vec![0; width * height * 3];
    for (component, (h, v)) in factors.into_iter().enumerate() {
        for (y, row) in expected.chunks_exact_mut(width * 3).enumerate() {
            let samples = upsampled(&planes[component], h_max / h, v_max / v, y);
            for (pixel, sample) in row.chunks_exact_mut(3).zip(samples) {
                pixel[component] = sample as u8;
            }
        }
    }

    let whole = decoder().decode();
    let whole = whole.unwrap_or_else(|error| panic!("{name}: {error:?}"));
    assert!(whole == expected, "{name}");
    let mut by_rows = Vec::new();
    let rows = decoder().decode_rows(&mut |row| by_rows.extend_from_slice(row));
    rows.unwrap_or_else(|error| panic!("{name}: {error:?}"));
    assert!(by_rows == expected, "{name} by rows");
}

/// Every mix of factors from 1 to 4 that divide the largest ones.
fn mixes() -> impl Iterator<Item = Factors> {
    let factors = |n: usize| (n % 4 + 1, n / 4 % 4 + 1);
    (0..1 << 12)
        .map(move |n| [factors(n), factors(n >> 4), factors(n >> 8)])
        .filter(|mix| {
            let h_max = mix.iter().map(|f| f.0).max().unwrap();
            let v_max = mix.iter().map(|f| f.1).max().unwrap();
            mix.iter().all(|(h, v)| h_max % h == 0 && v_max % v == 0)
        })
}

#[test]
fn all_dividing_factors_decode_in_one_scan_for_each_component() {
    assert_eq!(mixes().count(), 1156);
    for mix in mixes() {
        check(mix, 37, 70, false);
    }
}

#[test]
fn all_dividing_factors_decode_where_rows_are_repeated_for_being_narrow() {
    for mix in mixes() {
        check(mix, 3, 35, false);
    }
}

#[test]
fn all_dividing_factors_decode_in_one_scan() {
    // An MCU has at most ten blocks.
    let small = |mix: &Factors| mix.iter().map(|(h, v)| h * v).sum::<usize>() <= 10;
    for mix in mixes().filter(small) {
        check(mix, 37, 70, true);
    }
}
