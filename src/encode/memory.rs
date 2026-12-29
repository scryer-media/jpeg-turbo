//! How much memory an encode takes.
//!
//! What is held for each sample is known, but not how few bytes the levels fit
//! in, nor how long the file is. Both are bounded by what a block can hold: its
//! coefficients have the energy of its samples, and that is limited.

use super::{
    EncodeOptions, Scans, Subsampling,
    adaptive::Field,
    output,
    picture::{self, quantizers},
    store::{self, Plane, Shape},
    tables::STANDARD_HUFFMAN,
    trellis,
};

/// The most scans that are coded at the same time.
const MOST_SCANS: usize = 9;
const PART: u64 = output::PART as u64;
/// What a thread holds while it codes a scan: tables, counts and bytes that are
/// not passed on yet.
const SCAN: u64 = 24 * 1024 + PART;
/// The counts of a search, and the tables of the scans it compares.
const SEARCH: u64 = 160 * 1024;
/// The tables of a file and what is smaller still.
const REST: u64 = 32 * 1024;
/// What the list of the kept samples has for each part of them.
const LIST_ENTRY: u64 = size_of::<Vec<u8>>() as u64;

/// The most that the squares of a block's AC coefficients add up to, half of its
/// samples being black and half white, and a little more for rounding.
const ENERGY: f64 = 64.0 * 127.5 * 127.5 * 1.02;
/// The same when white can be made brighter, by [`super::deringing`].
const ENERGY_BENT: f64 = 64.0 * 143.0 * 143.0 * 1.02;

/// The categories of AC levels.
const CATEGORIES: usize = 10;

/// The bits that symbols take, at most: of an AC level by the zeros before it, up
/// to 15, and its category, less one; and of what else there is in a block. The
/// bits behind the code are among them.
struct Costs {
    levels: [[f64; CATEGORIES]; 16],
    long_run: f64,
    end: f64,
    /// By category.
    dc: [f64; 12],
}

impl Costs {
    /// Those of the standard tables. A code that begins with eight ones or more
    /// can give a byte that takes one more, if the byte begins at the right one.
    fn standard(chroma: usize) -> Self {
        let [dc, ac] = &STANDARD_HUFFMAN[chroma];
        let mut costs = Self {
            levels: [[0.0; CATEGORIES]; 16],
            long_run: 0.0,
            end: 0.0,
            dc: [0.0; 12],
        };
        let mut each = |table: &super::tables::Standard, is_dc: bool| {
            let mut symbols = table.symbols.iter();
            let mut code = 0_u16;
            for (length, &count) in (1..).zip(&table.counts) {
                code <<= 1;
                for &symbol in symbols.by_ref().take(usize::from(count)) {
                    let ones = (code << (16 - length)).leading_ones();
                    code = code.wrapping_add(1);
                    let (run, bits) = (usize::from(symbol >> 4), usize::from(symbol & 15));
                    let more = f64::from(ones.max(7) - 7);
                    let all = f64::from(length) + more + bits as f64;
                    match (is_dc, bits) {
                        (true, _) => costs.dc[bits.min(11)] = all,
                        (false, 0) if run == 15 => costs.long_run = all,
                        (false, 0) => costs.end = all,
                        _ => costs.levels[run][(bits - 1).min(CATEGORIES - 1)] = all,
                    }
                }
            }
        };
        each(dc, true);
        each(ac, false);
        costs
    }

    /// Those of one table that suits any picture well enough. One that is made
    /// for the picture does not take more. In it the codes of four categories,
    /// from `first` on, have 3 bits, and those of the other six have 4. Behind
    /// zeros it is 11, and 9 for the end of a block and the rest.
    fn made(first: usize) -> Self {
        let level = |run: usize, bits: usize| {
            let code = match run {
                0 if (first..first + 4).contains(&bits) => 3,
                0 => 4,
                _ => 11,
            };
            (code + bits + 1) as f64
        };
        Self {
            levels: std::array::from_fn(|run| std::array::from_fn(|bits| level(run, bits))),
            long_run: 9.0,
            end: 9.0,
            dc: std::array::from_fn(|bits| (4 + bits) as f64),
        }
    }
}

/// The most bits the AC levels of a block take whose coefficients have at most
/// this energy.
///
/// Each level takes the more bits the larger it is, and the more of the energy.
/// For any price of the energy, the block that has the most bits after its price
/// is paid gives a limit: no block has more bits than that and the price of all
/// energy together. Of several prices the lowest limit counts.
fn most_bits(table: &[u8; 64], energy: f64, costs: &Costs) -> f64 {
    let mut limit = f64::INFINITY;
    for price in [0.35, 0.5, 0.72, 1.0, 1.5] {
        let price = price * 63.0 / energy;
        // The most up to each coefficient, when that is the last so far that is
        // not zero.
        let mut best = [0.0_f64; 64];
        let mut most = costs.end;
        for at in 1..64 {
            // The most that a level gives here, by the zeros before it.
            let mut levels = [f64::NEG_INFINITY; 16];
            for bits in 0..CATEGORIES {
                // The least that is rounded to a level of so many bits.
                let least = (f64::from(1_u32 << bits) - 0.5) * f64::from(table[at]);
                let paid = least * least;
                if paid > energy {
                    break;
                }
                for (level, cost) in levels.iter_mut().zip(&costs.levels) {
                    *level = level.max(cost[bits] - paid * price);
                }
            }
            let gives = |before: usize| {
                let zeros = at - before - 1;
                best[before] + (zeros / 16) as f64 * costs.long_run + levels[zeros % 16]
            };
            best[at] = (0..at).map(gives).fold(f64::NEG_INFINITY, f64::max);
            let end = if at < 63 { costs.end } else { 0.0 };
            most = most.max(best[at] + end);
        }
        limit = limit.min(most + price * energy);
    }
    limit
}

/// The most AC levels of a block that take more than a byte.
fn most_large(table: &[u8; 64], energy: f64) -> usize {
    let mut entries = [0_u8; 256];
    for &entry in &table[1..] {
        entries[usize::from(entry)] += 1;
    }
    // The finest have the most energy left for others.
    let (mut left, mut large) = (energy, 0);
    for (entry, &count) in entries.iter().enumerate().skip(1) {
        let least = (f64::from(store::LARGE) - 0.5) * entry as f64;
        for _ in 0..count {
            left -= least * least;
            if left < 0.0 {
                return large;
            }
            large += 1;
        }
    }
    large
}

/// The most bits of a block of a component, by its table.
fn block_bits(options: &EncodeOptions<'_>, chroma: usize, table: &[u8; 64], energy: f64) -> f64 {
    // The largest difference of two DC levels.
    let largest = 2 * 1024 / u32::from(table[0]).max(1);
    let dc = |costs: &Costs| {
        let categories = 1 + largest.checked_ilog2().map_or(0, |bits| bits as usize + 1);
        let costs = costs.dc.iter().take(categories);
        costs.fold(0.0_f64, |most, &cost| most.max(cost))
    };
    let of = |costs: &Costs| most_bits(table, energy, costs) + dc(costs);

    let standard = of(&Costs::standard(chroma));
    if options.is_direct() {
        return standard;
    }
    // Around the category that noise has with an entry from the middle.
    let mean = (energy / 63.0) as u32;
    let entry = u32::from(table[21]);
    let usual = (mean / (entry * entry)).checked_ilog2().unwrap_or(0) as usize / 2;
    let made = of(&Costs::made(usual.saturating_sub(2).min(CATEGORIES - 4)));
    // A second scan of the block has an end of its own.
    let scans = if options.progressive { 9.0 } else { 0.0 };
    standard.min(made) + scans
}

/// What an encode takes at most.
pub(super) struct Estimate {
    /// Bytes that are there at any time.
    pub(super) most: u64,
    /// Bytes of the file.
    pub(super) file: usize,
}

/// What an encode takes at most, whether or not there are so many addresses.
struct Need {
    most: u64,
    file: u64,
}

impl Need {
    /// The estimate where a `usize` goes up to `largest`, or `None` when the
    /// bytes, or those of the file twice, are more than that.
    fn within(self, largest: u64) -> Option<Estimate> {
        let Self { most, file } = self;
        if most > largest || file.checked_mul(2)? > largest {
            return None;
        }
        let file = usize::try_from(file).ok()?;
        Some(Estimate { most, file })
    }
}

/// The most bytes an encode holds, or `None` when an address cannot tell so many
/// apart. Without `subsampling` the picture is grey. `is_held` says whether the
/// file is.
pub(super) fn estimate(
    options: &EncodeOptions<'_>,
    width: usize,
    height: usize,
    subsampling: Option<Subsampling>,
    is_held: bool,
) -> Option<Estimate> {
    need(options, width, height, subsampling, is_held).within(usize::MAX as u64)
}

/// Neither side is over 65535. So the blocks of a component, and the bytes that a
/// row of them takes, can be counted in 32 bits. What the whole picture takes
/// cannot, and is counted in 64 on every processor, far from the end of them.
fn need(
    options: &EncodeOptions<'_>,
    width: usize,
    height: usize,
    subsampling: Option<Subsampling>,
    is_held: bool,
) -> Need {
    let (shapes, count) = picture::shapes(width, height, subsampling);
    let shapes = &shapes[..count];
    let luma = &shapes[0];
    let quantizers = quantizers(options, subsampling);
    let energy = if options.deringing {
        ENERGY_BENT
    } else {
        ENERGY
    };
    let sum =
        |of: &dyn Fn(&Shape) -> usize| -> u64 { shapes.iter().map(|shape| of(shape) as u64).sum() };

    // Two components with one table have the same bits.
    let mut bits = [0.0; 3];
    for number in 0..count {
        let table = &quantizers[number].table;
        bits[number] = if number == 2 && *table == quantizers[1].table {
            bits[1]
        } else {
            block_bits(options, number.min(1), table, energy)
        };
    }
    let coded = |blocks: &dyn Fn(&Shape) -> usize| {
        let bits = shapes.iter().zip(bits).map(|(shape, bits)| {
            // Blocks to fill up units take little, but are few.
            blocks(shape) as f64 * bits
        });
        let bytes = bits.sum::<f64>() / 8.0;
        (bytes * (1.0 + 1.0 / 128.0)) as u64
    };
    let blocks = sum(&Shape::blocks);
    let restarts = if options.restart_interval > 0 {
        let scans = match options.scans {
            _ if !options.progressive => 0,
            Scans::Refined => 4,
            Scans::Search | Scans::Simple => 2,
        };
        let units = luma.blocks() as u64 + blocks * scans;
        units.div_ceil(options.restart_interval.into()) * 4
    } else {
        0
    };
    let metadata = [options.icc_profile, options.exif, options.xmp];
    let metadata = metadata.iter().flatten().map(|data| data.len() as u64);
    let metadata: u64 = metadata.sum();
    let metadata = metadata + metadata / 1024;
    let file = coded(&Shape::blocks) + restarts + metadata + 2048;

    // The samples of a row of units, its blocks, and chroma before it is halved.
    let stride = luma.stride as u64;
    let halved = if subsampling.is_some() && luma.horizontal > 1 {
        stride * 8 * 4
    } else {
        0
    };
    let row = sum(&Shape::unit_row);
    let units = row * 64 * 3 + halved;
    let field = if options.is_adaptive() {
        Field::memory(luma.blocks_wide(), 2 * luma.vertical) as u64
    } else {
        0
    };
    let trellises = if options.trellis {
        (count * trellis::memory(luma.stride)) as u64
    } else {
        0
    };
    let held = |bytes: u64| if is_held { bytes } else { 0 };

    let most = if options.is_direct() {
        // The bytes of a row are passed on together, and move as they grow.
        let row = coded(&Shape::unit_row);
        let passed = if row > PART / 2 { 3 * row } else { 0 };
        let encoding = units + field + trellises + SCAN + passed + metadata;
        // Its length is only known in the end, when it is made one piece.
        (encoding + held(file + PART)).max(held(file * 2))
    } else {
        let threads = usize::from(options.threads.max(1));
        let base = sum(&Plane::memory);
        let of_levels = |shape: &Shape, table| {
            let most = store::most(most_large(table, energy));
            (shape.blocks_wide() * shape.blocks_high()) as u64 * most as u64
        };
        let levels = shapes.iter().zip(&quantizers);
        let levels = levels.map(|(shape, quantizer)| of_levels(shape, &quantizer.table));
        let levels: u64 = levels.sum();
        // The levels of a row of blocks, before they are kept.
        let packed = 2 * stride * store::most(63) as u64;

        // While the levels are made. Where the samples are kept first, those of a
        // row go when its levels come, but the list of them stays.
        let mut making = levels;
        let mut each = units + packed;
        if options.trellis {
            making = making.max(blocks * 64) + picture::kept_rows(shapes) as u64 * LIST_ENTRY;
            let band = picture::band(shapes, threads);
            let at_once = threads.min(luma.units_high.div_ceil(band));
            each = at_once as u64 * (each + trellises);
        }
        let making = making + each + field + metadata;

        // While they are coded.
        let mut scans = 1;
        let mut coding = metadata + held(file + PART);
        if options.progressive {
            coding += if options.scans == Scans::Search {
                SEARCH
            } else {
                SEARCH / 4
            };
            if threads > 1 {
                scans = threads.min(MOST_SCANS) as u64;
                // Scans that are coded at once are held.
                coding += file;
            }
        } else {
            coding += row * 128;
        }
        let coding = levels + coding + scans * SCAN;
        // A file that is longer than was thought is made one piece in the end.
        let whole = held(file * 2);
        (making.max(coding) + base).max(whole)
    };
    Need {
        most: most + REST,
        file,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effort, QuantTables};

    const LARGEST: usize = 65_535;
    const NARROW: u64 = u32::MAX as u64;

    /// The coarsest tables, with which a block takes the fewest bytes.
    fn coarse() -> EncodeOptions<'static> {
        EncodeOptions::new(1)
            .with_quant_tables(QuantTables::AnnexK)
            .with_deringing(false)
    }

    /// The tests are compiled with checks for overflow.
    #[test]
    fn no_sum_of_the_largest_picture_overflows() {
        let metadata = vec![7; 65_000];
        for subsampling in [None, Some(Subsampling::I444), Some(Subsampling::I420)] {
            for effort in [
                Effort::Best,
                Effort::Balanced,
                Effort::Fast,
                Effort::Fastest,
            ] {
                for (trellis, adaptive) in [(true, false), (false, true), (false, false)] {
                    for options in [coarse(), EncodeOptions::new(100)] {
                        let options = options
                            .with_effort(effort)
                            .with_trellis(trellis)
                            .with_adaptive_quantization(adaptive)
                            .with_threads(u16::MAX)
                            .with_restart_interval(1)
                            .with_exif(&metadata);
                        let need = need(&options, LARGEST, LARGEST, subsampling, true);
                        let least = if options.is_direct() {
                            2 * need.file
                        } else {
                            // A mask and a byte for each level.
                            8192 * 8192 * 72 + need.file
                        };
                        assert!(need.most > least, "{options:?}: {}", need.most);
                    }
                }
            }
        }
    }

    #[test]
    fn a_picture_that_32_bits_cannot_hold_has_no_estimate_there() {
        let fast = coarse().with_effort(Effort::Fast);
        let trellis = fast.with_trellis(true).with_progressive(false);
        for options in [fast, trellis] {
            let of = |side| need(&options, side, side, None, false);
            // The levels alone are 8192 by 8192 blocks of 72 bytes.
            assert!(of(LARGEST).most > 4_831_838_208);
            assert!(of(LARGEST).within(NARROW).is_none());

            let most = of(1000).most;
            let narrow = of(1000).within(NARROW).map(|estimate| estimate.most);
            assert_eq!(narrow, Some(most));
            let here = estimate(&options, 1000, 1000, None, false);
            assert_eq!(here.map(|estimate| estimate.most), Some(most));
        }
    }

    #[test]
    fn an_estimate_ends_where_addresses_do() {
        let within = |most, file| Need { most, file }.within(NARROW).is_some();
        assert!(within(NARROW, NARROW / 2));
        assert!(!within(NARROW + 1, 0));
        assert!(!within(0, NARROW / 2 + 1));
        assert!(!within(0, u64::MAX));
    }
}
