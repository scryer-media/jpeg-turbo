//! From rows of samples to a file.
//!
//! Samples are gathered until a row of minimum coded units is whole, and are
//! then transformed. In a file with one scan and the standard Huffman tables
//! the units are written at once. In any other the coefficients of the whole
//! picture are kept, in 16 bits each.

use std::{iter::repeat, ops::Range};

use super::{
    Block, EncodeError, EncodeInput, EncodeOptions, QuantTables, Scans, Subsampling,
    adaptive::Field,
    bits::{AC, Counter, DC, Sink, TABLES, Writer},
    deringing,
    entropy::{self, Coder, Scan},
    fdct,
    huffman::{Codes, Counts, Table},
    jpegli::{self, DeadZone},
    markers::{self, Sampling},
    masks::{Base, Vectors},
    parallel,
    quant::{IMAGE_MAGICK, Quantizer},
    samples,
    scans::{self, Candidate, Found, Make},
    tables::{ANNEX_K_CHROMA, ANNEX_K_LUMA, STANDARD_HUFFMAN, Standard},
    tally::{self, Tally},
    trellis::{self, Trellis},
};

#[cfg(test)]
mod speed;

/// The bytes of a pixel that comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pixels {
    Rgb,
    Rgba,
    Gray,
}

impl Pixels {
    /// Those of `input`, or `None` when it is planes.
    pub(super) const fn of(input: EncodeInput) -> Option<Self> {
        match input {
            EncodeInput::Rgb8 => Some(Self::Rgb),
            EncodeInput::Rgba8 => Some(Self::Rgba),
            EncodeInput::Gray8 => Some(Self::Gray),
            EncodeInput::Planes(_) => None,
        }
    }

    pub(super) const fn bytes(self) -> usize {
        match self {
            Self::Rgb => 3,
            Self::Rgba => 4,
            Self::Gray => 1,
        }
    }
}

/// What turns the coefficients of a component into levels.
struct Levels {
    quantizer: Quantizer,
    /// For adaptive quantization.
    zone: Option<DeadZone>,
    /// Blocks of luma to a block of this component, across and down.
    across: usize,
    down: usize,
}

impl Levels {
    /// The nearest levels, without those in the dead zone.
    fn plain(&self, coefficients: &Block, strength: f32) -> Block {
        let mut levels = self.quantizer.quantize(coefficients);
        if let Some(zone) = &self.zone {
            zone.clear(coefficients, strength, &mut levels);
        }
        levels
    }
}

/// The strengths of the luma blocks for adaptive quantization, from the first
/// row of blocks that a component holds, or none.
#[derive(Clone, Copy)]
struct Strengths<'a> {
    values: &'a [f32],
    /// Blocks in a row.
    stride: usize,
}

impl Strengths<'_> {
    /// Those for a row of a component's blocks. A block of chroma gets that of
    /// the first block of luma in its place.
    fn row(&self, levels: &Levels, row: usize) -> impl Iterator<Item = f32> {
        let start = row * levels.down * self.stride;
        let row = self.values.get(start..start + self.stride);
        let row = row.unwrap_or_default().iter().step_by(levels.across);
        row.copied().chain(repeat(0.0))
    }
}

/// One of the planes of the picture.
struct Component {
    /// Blocks in a minimum coded unit.
    horizontal: usize,
    vertical: usize,
    /// Samples there are, without those that fill the last units.
    width: usize,
    height: usize,
    /// Blocks that hold such samples: in a row, and rows of them in `blocks`.
    blocks_wide: usize,
    blocks_high: usize,
    /// Blocks in a row of whole units.
    stride: usize,
    /// The samples of one row of units.
    samples: Vec<u8>,
    /// How many rows of samples `samples` holds.
    filled: usize,
    /// How many rows of samples came before these.
    before: usize,
    /// The blocks of the picture, or of one row of units when they are written
    /// at once.
    blocks: Vec<Block>,
}

/// For [`Component::transform_with`].
const NO_TWO: Option<fn(&[u8], usize) -> [Option<Block>; 2]> = None;

/// What is kept of a block that [`fdct::forward_bytes`] transformed, or did not
/// as it has white samples. These are bent first.
#[inline(always)]
fn finished(
    block: Option<Block>,
    samples: &[u8],
    line: usize,
    quantizer: &Quantizer,
    plain: bool,
) -> Block {
    let block = block.unwrap_or_else(|| {
        let mut block = fdct::less_centre(samples, line);
        deringing::overshoot(&mut block, quantizer.table[0]);
        fdct::forward(&block)
    });
    if plain {
        quantizer.quantize(&block)
    } else {
        block
    }
}

impl Component {
    /// The next row of samples, for the caller to fill up to the width.
    fn next_row(&mut self) -> &mut [u8] {
        let stride = self.stride * 8;
        let start = self.filled * stride;
        self.filled += 1;
        &mut self.samples[start..start + stride]
    }

    /// Whether a row of units is whole, or the picture ends with it.
    fn is_ready(&self) -> bool {
        self.filled == self.vertical * 8 || self.before + self.filled == self.height
    }

    /// Transforms the samples of a row of units and appends the blocks, which
    /// hold levels when `plain`, and coefficients otherwise. Those without
    /// samples of the picture stay empty.
    fn transform(&mut self, quantizer: &Quantizer, plain: bool, deringing: bool) {
        #[cfg(target_arch = "x86_64")]
        if super::kernels::has_avx2() {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
            fn wide(this: &mut Component, quantizer: &Quantizer, plain: bool, deringing: bool) {
                let two = |samples: &[u8], line| {
                    super::kernels::x86::forward_two(samples, line, deringing)
                };
                this.transform_with(quantizer, plain, deringing, Some(two));
            }
            // SAFETY: the CPU has these features.
            return unsafe { wide(self, quantizer, plain, deringing) };
        }
        self.transform_with(quantizer, plain, deringing, NO_TWO);
    }

    /// `two` is [`fdct::forward_bytes`] for two blocks beside each other, where
    /// that is faster.
    #[inline(always)]
    fn transform_with(
        &mut self,
        quantizer: &Quantizer,
        plain: bool,
        deringing: bool,
        two: Option<impl Fn(&[u8], usize) -> [Option<Block>; 2]>,
    ) {
        // Below the picture its last row goes on.
        let line = self.stride * 8;
        let last = (self.filled - 1) * line;
        for row in self.filled..self.vertical * 8 {
            self.samples.copy_within(last..last + line, row * line);
        }
        let rows = self.filled.div_ceil(8);
        self.blocks_high += rows;
        self.before += self.filled;
        self.filled = 0;

        for row in 0..self.vertical {
            if row >= rows {
                self.blocks.extend((0..self.stride).map(|_| [0; 64]));
                continue;
            }
            let samples = &self.samples[row * 8 * line..];
            let mut done = 0;
            if let Some(two) = &two {
                while done + 2 <= self.blocks_wide {
                    let samples = &samples[done * 8..];
                    let [left, right] = two(samples, line);
                    let right = finished(right, &samples[8..], line, quantizer, plain);
                    let left = finished(left, samples, line, quantizer, plain);
                    self.blocks.extend([left, right]);
                    done += 2;
                }
            }
            for column in done..self.blocks_wide {
                let samples = &samples[column * 8..];
                let block = fdct::forward_bytes(samples, line, deringing);
                self.blocks
                    .push(finished(block, samples, line, quantizer, plain));
            }
            let empty = self.stride - self.blocks_wide;
            self.blocks.extend((0..empty).map(|_| [0; 64]));
        }
    }

    /// Turns coefficients into levels: with the trellis when it is given the DC
    /// and AC codes, and otherwise with the strengths.
    fn quantize(&mut self, levels: &Levels, strengths: Strengths, codes: Option<[&Codes; 2]>) {
        let mut trellis = codes.map(|[dc, ac]| Trellis::new(&levels.quantizer, dc, ac));
        for band in self.bands(1) {
            band.quantize(levels, strengths, trellis.as_mut());
        }
    }

    /// The blocks of the picture in bands of up to `units` rows of units.
    fn bands(&mut self, units: usize) -> impl Iterator<Item = Band<'_>> {
        let (stride, wide, vertical) = (self.stride, self.blocks_wide, self.vertical);
        let blocks = &mut self.blocks[..self.blocks_high * stride];
        let bands = blocks.chunks_mut(stride * vertical * units).enumerate();
        bands.map(move |(number, blocks)| Band {
            blocks,
            first: number * vertical * units,
            stride,
            wide,
            vertical,
        })
    }

    /// Gives the blocks that only fill up units the DC level of the block
    /// before, so that they take the fewest bits.
    fn fill_units(&mut self) {
        let high = self.blocks.len() / self.stride;
        for row in 0..high {
            let start = row * self.stride;
            if row < self.blocks_high {
                for at in start + self.blocks_wide..start + self.stride {
                    self.blocks[at][0] = self.blocks[at - 1][0];
                }
            } else {
                for at in start..start + self.stride {
                    // The last block of the same unit in the row above.
                    let last = at - at % self.horizontal + self.horizontal - 1;
                    self.blocks[at][0] = self.blocks[last - self.stride][0];
                }
            }
        }
    }
}

/// Some rows of units of a component, from which those without samples of the
/// picture are left out.
struct Band<'a> {
    blocks: &'a mut [Block],
    /// The number of its first row of blocks.
    first: usize,
    stride: usize,
    /// Blocks in a row that hold samples of the picture.
    wide: usize,
    /// Rows of blocks in a row of units.
    vertical: usize,
}

impl Band<'_> {
    fn quantize(self, levels: &Levels, strengths: Strengths, trellis: Option<&mut Trellis<'_>>) {
        let rows = self.blocks.chunks_exact_mut(self.stride);
        let rows = rows.map(|row| &mut row[..self.wide]).enumerate();
        let Some(trellis) = trellis else {
            for (at, row) in rows {
                let strengths = strengths.row(levels, self.first + at);
                for (block, strength) in row.iter_mut().zip(strengths) {
                    *block = levels.plain(block, strength);
                }
            }
            return;
        };
        let mut before = 0;
        for (at, row) in rows {
            if at % self.vertical == 0 {
                before = 0;
            }
            trellis.row(row, &mut before);
        }
    }
}

/// Codes a scan of `components`, the first of which is the first of the scan.
fn code<S: Sink>(scan: &Scan, components: &[Component], coder: &mut Coder, sink: &mut S) {
    /// Compiled for each kind by itself, as what each keeps in registers is very
    /// different.
    #[inline(never)]
    fn of<const KIND: u8, S: Sink>(
        scan: &Scan,
        components: &[Component],
        coder: &mut Coder,
        sink: &mut S,
    ) {
        #[cfg(target_arch = "x86_64")]
        if KIND != entropy::DC_ALONE
            && let Some(vectors) = super::kernels::Avx512::get()
        {
            #[target_feature(
                enable = "avx2,bmi1,bmi2,lzcnt,popcnt,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2"
            )]
            fn widest<const KIND: u8, S: Sink>(
                vectors: super::kernels::Avx512,
                scan: &Scan,
                components: &[Component],
                coder: &mut Coder,
                sink: &mut S,
            ) {
                code_with::<KIND, S>(vectors, scan, components, coder, sink);
            }
            // SAFETY: the CPU has these features.
            return unsafe { widest::<KIND, S>(vectors, scan, components, coder, sink) };
        }
        #[cfg(target_arch = "x86_64")]
        if let Some(vectors) = super::kernels::Avx2::get() {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
            fn wide<const KIND: u8, S: Sink>(
                vectors: super::kernels::Avx2,
                scan: &Scan,
                components: &[Component],
                coder: &mut Coder,
                sink: &mut S,
            ) {
                code_with::<KIND, S>(vectors, scan, components, coder, sink);
            }
            // SAFETY: the CPU has these features.
            return unsafe { wide::<KIND, S>(vectors, scan, components, coder, sink) };
        }
        code_with::<KIND, S>(Base, scan, components, coder, sink);
    }
    match scan.kind() {
        entropy::SEQUENTIAL => of::<{ entropy::SEQUENTIAL }, S>(scan, components, coder, sink),
        entropy::DC_ALONE => of::<{ entropy::DC_ALONE }, S>(scan, components, coder, sink),
        entropy::FIRST_AC => of::<{ entropy::FIRST_AC }, S>(scan, components, coder, sink),
        _ => of::<{ entropy::REFINED_AC }, S>(scan, components, coder, sink),
    }
}

/// `KIND` is that of the scan.
#[inline(always)]
fn code_with<const KIND: u8, S: Sink>(
    vectors: impl Vectors,
    scan: &Scan,
    components: &[Component],
    coder: &mut Coder,
    sink: &mut S,
) {
    let mut state = sink.take();
    let components = &components[..scan.components];
    if let [component] = components {
        let rows = component.blocks.chunks_exact(component.stride);
        for row in rows.take(component.blocks_high) {
            for block in &row[..component.blocks_wide] {
                coder.unit(sink, &mut state);
                coder.block::<KIND, S>(vectors, scan.first, block, sink, &mut state);
            }
        }
        sink.put_back(state);
        return;
    }
    let Some(first) = components.first() else {
        sink.put_back(state);
        return;
    };
    let units_wide = first.stride / first.horizontal;
    let units_high = first.blocks.len() / first.stride / first.vertical;
    for y in 0..units_high {
        for x in 0..units_wide {
            coder.unit(sink, &mut state);
            for (number, component) in components.iter().enumerate() {
                for row in y * component.vertical..(y + 1) * component.vertical {
                    let at = row * component.stride + x * component.horizontal;
                    for block in &component.blocks[at..at + component.horizontal] {
                        coder.block::<KIND, S>(
                            vectors,
                            scan.first + number,
                            block,
                            sink,
                            &mut state,
                        );
                    }
                }
            }
        }
    }
    sink.put_back(state);
}

/// Codes a scan from its first block to its last.
fn code_all<S: Sink>(scan: &Scan, components: &[Component], interval: u16, mut sink: S) -> S {
    let mut coder = Coder::new(*scan, interval);
    code(scan, components, &mut coder, &mut sink);
    coder.end(&mut sink);
    sink
}

/// The tables a scan uses: made from counts, or the standard ones.
fn tables_of(
    scan: &Scan,
    make: impl Fn(usize, &'static Standard) -> Table,
) -> [Option<Table>; TABLES] {
    std::array::from_fn(|number| {
        let (ac, chroma) = (number >= AC, number % AC == 1);
        let used = if ac { scan.has_ac() } else { scan.has_dc() }
            && if chroma {
                scan.first + scan.components > 1
            } else {
                scan.first == 0
            };
        used.then(|| {
            make(
                number,
                &STANDARD_HUFFMAN[usize::from(chroma)][usize::from(ac)],
            )
        })
    })
}

const NO_CODES: Codes = Codes {
    code: [0; 256],
    length: [0; 256],
};

fn codes_of(tables: &[Option<Table>; TABLES]) -> Box<[Codes; TABLES]> {
    let mut codes = Box::new([NO_CODES; TABLES]);
    for (codes, table) in codes.iter_mut().zip(tables) {
        if let Some(table) = table {
            *codes = table.codes();
        }
    }
    codes
}

/// Appends a whole scan with tables made for it. `components` starts with the
/// first of the scan.
fn write_scan(scan: &Scan, components: &[Component], interval: u16, out: &mut Vec<u8>) {
    let counter = code_all(scan, components, interval, Counter::new());

    let tables = tables_of(scan, |number, _| Table::optimal(&counter.counts[number]));
    markers::scan(out, scan, &tables);
    let codes = codes_of(&tables);
    let coded = counter.counts.iter().zip(codes.iter());
    let coded: u64 = coded.map(|(counts, codes)| bits_of(codes, counts)).sum();
    reserve(out, (coded + counter.plain).div_ceil(8) as usize);
    write_with(scan, components, interval, &codes, out);
}

/// The bits of all the codes when the symbols come this often.
fn bits_of(codes: &Codes, counts: &Counts) -> u64 {
    let lengths = codes.length.iter().map(|&length| u64::from(length));
    lengths
        .zip(counts)
        .map(|(length, count)| length * count)
        .sum()
}

/// Makes room for the data of a scan that has this many bytes, of which one in
/// 256 is all ones when all are as likely.
fn reserve(out: &mut Vec<u8>, bytes: usize) {
    out.reserve_exact(bytes + bytes / 128 + 16);
}

/// Appends the data of a scan.
fn write_with(
    scan: &Scan,
    components: &[Component],
    interval: u16,
    codes: &[Codes; TABLES],
    out: &mut Vec<u8>,
) {
    let writer = Writer::new(codes, scan.low, std::mem::take(out));
    *out = code_all(scan, components, interval, writer).finish();
}

/// The scans of the AC coefficients of some components.
struct AcScans<'a> {
    components: &'a [Component],
    /// The number of the first of them.
    first: usize,
    interval: u16,
    threads: usize,
    /// Those of [`tally::DIVISIONS`] that may be asked for.
    divisions: Range<usize>,
    /// The symbols of the scans that come first for their coefficients, by the
    /// component and the low bits they leave out.
    tallies: Vec<(usize, u32, Tally)>,
}

impl AcScans<'_> {
    fn component(&self, number: usize) -> &Component {
        &self.components[number - self.first]
    }

    /// Counts what is in several scans at once, where it is not there yet.
    fn tally(&mut self, scans: &[Scan]) {
        let from = self.tallies.len();
        for scan in scans.iter().filter(|scan| scan.high == 0) {
            let is_there =
                |tally: &(usize, u32, Tally)| (tally.0, tally.1) == (scan.first, scan.low);
            if !self.tallies.iter().any(is_there) {
                let tally = Tally::new(scan.low, self.interval, self.divisions.clone());
                self.tallies.push((scan.first, scan.low, tally));
            }
        }
        let components = &self.components;
        let new = self.tallies[from..].iter_mut().collect();
        parallel::each(self.threads, new, |(number, _, tally)| {
            let component = &components[*number - self.first];
            let rows = component.blocks.chunks_exact(component.stride);
            for row in rows.take(component.blocks_high) {
                tally.blocks(&row[..component.blocks_wide]);
            }
            tally.finish();
        });
    }

    /// Makes the tables for a scan.
    fn candidate(&self, scan: &Scan) -> Candidate {
        let table = AC + usize::from(scan.first > 0);
        let tallied = self.tallies.iter().find_map(|(first, _, tally)| {
            let counts = (*first == scan.first).then(|| tally.counts(scan));
            counts.flatten()
        });
        let (counts, plain) = if let Some(counts) = tallied {
            // The bits of the coefficients, or of the length of a run.
            let bits = |(symbol, count): (u64, &u64)| match (symbol >> 4, symbol & 15) {
                (15, 0) => 0,
                (run, 0) => run * count,
                (_, bits) => bits * count,
            };
            let plain = (0..).zip(&counts).map(bits).sum();
            (counts, plain)
        } else {
            let component = std::slice::from_ref(self.component(scan.first));
            let counter = code_all(scan, component, self.interval, Counter::new());
            (counter.counts[table], counter.plain)
        };

        let tables = tables_of(scan, |_, _| Table::optimal(&counts));
        let mut header = Vec::new();
        markers::scan(&mut header, scan, &tables);
        let codes = codes_of(&tables)[table];
        Candidate {
            scan: *scan,
            least: header.len() + (bits_of(&codes, &counts) + plain).div_ceil(8) as usize,
            header,
            codes,
            coded: None,
        }
    }

    fn write(&self, candidate: &Candidate, out: &mut Vec<u8>) {
        let scan = &candidate.scan;
        out.extend_from_slice(&candidate.header);
        let mut codes = Box::new([NO_CODES; TABLES]);
        codes[AC + usize::from(scan.first > 0)] = candidate.codes;
        let component = std::slice::from_ref(self.component(scan.first));
        write_with(scan, component, self.interval, &codes, out);
    }
}

impl Make for AcScans<'_> {
    fn count(&mut self, scans: &[Scan]) -> Vec<Candidate> {
        self.tally(scans);
        let mut candidates: Vec<Option<Candidate>> = scans.iter().map(|_| None).collect();
        let work = scans.iter().zip(&mut candidates).collect();
        parallel::each(self.threads, work, |(scan, candidate)| {
            *candidate = Some(self.candidate(scan));
        });
        candidates.into_iter().flatten().collect()
    }

    fn at_once(&self) -> usize {
        self.threads.max(1)
    }

    fn code(&self, candidates: &mut [Candidate]) {
        let left = candidates
            .iter_mut()
            .filter(|candidate| candidate.coded.is_none());
        parallel::each(self.threads, left.collect(), |candidate| {
            let mut out = Vec::new();
            reserve(&mut out, candidate.least);
            self.write(candidate, &mut out);
            candidate.coded = Some(out);
        });
    }
}

/// What writes the units of a file with one scan as they come.
struct Direct {
    scan: Scan,
    codes: Box<[Codes; TABLES]>,
    coder: Coder,
    writer: Writer,
}

pub(super) struct Picture<'a> {
    options: EncodeOptions<'a>,
    width: usize,
    height: usize,
    /// Rows of pixels taken so far.
    rows: usize,
    subsampling: Subsampling,
    components: Vec<Component>,
    /// For each component.
    levels: Vec<Levels>,
    /// For adaptive quantization.
    field: Option<Field>,
    /// Chroma of one row, or of two, before it is halved.
    wide: [Vec<u8>; 4],
    header: Vec<u8>,
    direct: Option<Direct>,
}

fn zeroed(length: usize) -> Result<Vec<u8>, EncodeError> {
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(length)
        .map_err(|_| EncodeError::OutOfMemory)?;
    samples.resize(length, 0);
    Ok(samples)
}

/// Copies the last sample up to the end.
fn fill_right(row: &mut [u8], width: usize) {
    let last = row[width - 1];
    row[width..].fill(last);
}

/// The quantizer of each component. Without `subsampling` the picture is grey.
pub(super) fn quantizers(
    options: &EncodeOptions<'_>,
    subsampling: Option<Subsampling>,
) -> Vec<Quantizer> {
    let quality = options.quality;
    let count = if subsampling.is_some() { 3 } else { 1 };
    let [luma, chroma] = match options.quant_tables {
        QuantTables::AnnexK => [&ANNEX_K_LUMA, &ANNEX_K_CHROMA],
        QuantTables::ImageMagick => [&IMAGE_MAGICK; 2],
        QuantTables::Jpegli => {
            let halved = subsampling == Some(Subsampling::I420);
            let tables = jpegli::tables(count, quality, halved);
            return tables.map(Quantizer::of).collect();
        }
    };
    let quantizer = |number| Quantizer::scaled(if number == 0 { luma } else { chroma }, quality);
    (0..count).map(quantizer).collect()
}

/// Bytes of the samples and the coefficients that are kept while a picture is
/// encoded, or `None` when that is more than there can be.
pub(super) fn memory(
    options: &EncodeOptions<'_>,
    width: usize,
    height: usize,
    subsampling: Option<Subsampling>,
) -> Option<usize> {
    let (h, v) = subsampling.map_or((1, 1), Subsampling::factors);
    let chroma = if subsampling.is_some() { 2 } else { 0 };
    let units_wide = width.div_ceil(8 * h);
    let units_high = height.div_ceil(8 * v);
    let row = units_wide * (h * v + chroma) * 64;
    let kept = if options.is_direct() { 1 } else { units_high };
    let halved = if h > 1 { units_wide * h * 8 * 4 } else { 0 };
    let field = if options.is_adaptive() {
        let wide = width.div_ceil(8);
        let kept = if options.is_direct() {
            2 * v
        } else {
            height.div_ceil(8)
        };
        Field::memory(wide, kept)
    } else {
        0
    };
    row.checked_mul(2)?
        .checked_mul(kept)?
        .checked_add(row + halved + field)
}

impl<'a> Picture<'a> {
    /// The options and the size have been checked. Without `subsampling` the
    /// picture is grey.
    pub(super) fn new(
        options: &EncodeOptions<'a>,
        width: u16,
        height: u16,
        subsampling: Option<Subsampling>,
    ) -> Result<Self, EncodeError> {
        let (h, v) = subsampling.map_or((1, 1), Subsampling::factors);
        let factors: &[(usize, usize)] = match subsampling {
            None => &[(1, 1)],
            Some(_) => &[(h, v), (1, 1), (1, 1)],
        };
        let quantizers = quantizers(options, subsampling);

        // Each table is written once.
        let mut tables: Vec<[u8; 64]> = Vec::with_capacity(factors.len());
        let sampling: Vec<Sampling> = factors
            .iter()
            .zip(&quantizers)
            .map(|(&(horizontal, vertical), quantizer)| {
                let known = tables.iter().position(|table| *table == quantizer.table);
                let table = known.unwrap_or(tables.len());
                if known.is_none() {
                    tables.push(quantizer.table);
                }
                Sampling {
                    horizontal: horizontal as u8,
                    vertical: vertical as u8,
                    table: table as u8,
                }
            })
            .collect();
        let mut header = markers::header(options, width, height, &sampling, &tables);

        let direct = options.is_direct().then(|| {
            let scan = Scan::sequential(factors.len());
            let tables = tables_of(&scan, |_, standard| Table::from(standard));
            markers::scan(&mut header, &scan, &tables);
            let codes = codes_of(&tables);
            Direct {
                scan,
                coder: Coder::new(scan, options.restart_interval),
                writer: Writer::new(&codes, scan.low, std::mem::take(&mut header)),
                codes,
            }
        });

        let (width, height) = (usize::from(width), usize::from(height));
        if memory(options, width, height, subsampling).is_none() {
            return Err(EncodeError::OutOfMemory);
        }
        let zones = options.is_adaptive().then(|| {
            let tables: Vec<_> = quantizers.iter().map(|quantizer| quantizer.table).collect();
            DeadZone::of(&tables)
        });
        let field = options
            .is_adaptive()
            .then(|| Field::new(width.div_ceil(8), quantizers[0].table[1]));
        let levels = quantizers
            .into_iter()
            .zip(factors)
            .enumerate()
            .map(|(number, (quantizer, &(horizontal, vertical)))| Levels {
                quantizer,
                zone: zones.as_ref().map(|zones| zones[number].clone()),
                across: h / horizontal,
                down: v / vertical,
            })
            .collect();

        let units_wide = width.div_ceil(8 * h);
        let units_high = height.div_ceil(8 * v);
        let kept = if direct.is_some() { 1 } else { units_high };
        let mut components = Vec::with_capacity(factors.len());
        for &(horizontal, vertical) in factors {
            let own_width = (width * horizontal).div_ceil(h);
            let own_height = (height * vertical).div_ceil(v);
            let stride = units_wide * horizontal;
            let mut blocks = Vec::new();
            blocks
                .try_reserve_exact(stride * vertical * kept)
                .map_err(|_| EncodeError::OutOfMemory)?;
            components.push(Component {
                horizontal,
                vertical,
                width: own_width,
                height: own_height,
                blocks_wide: own_width.div_ceil(8),
                blocks_high: 0,
                stride,
                samples: zeroed(stride * vertical * 64)?,
                filled: 0,
                before: 0,
                blocks,
            });
        }
        let halved = if h > 1 { units_wide * h * 8 } else { 0 };
        Ok(Self {
            options: *options,
            width,
            height,
            rows: 0,
            subsampling: subsampling.unwrap_or(Subsampling::I444),
            components,
            levels,
            field,
            wide: [
                zeroed(halved)?,
                zeroed(halved)?,
                zeroed(if v > 1 { halved } else { 0 })?,
                zeroed(if v > 1 { halved } else { 0 })?,
            ],
            header,
            direct,
        })
    }

    pub(super) const fn rows(&self) -> usize {
        self.rows
    }

    /// Takes the next row of pixels, which is as long as it must be.
    pub(super) fn push_pixels(&mut self, row: &[u8], pixels: Pixels) {
        let convert = match pixels {
            Pixels::Gray => {
                self.push_plane_row(0, row);
                self.rows += 1;
                self.advance();
                return;
            }
            Pixels::Rgb => samples::ycbcr_row::<3>,
            Pixels::Rgba => samples::ycbcr_row::<4>,
        };
        let width = self.width;
        let [luma, cb, cr] = &mut self.components[..] else {
            unreachable!("a picture in colour has three planes");
        };
        let luma = luma.next_row();
        let odd = self.rows % 2 == 1;
        let last = self.rows + 1 == self.height;
        let [cb0, cr0, cb1, cr1] = &mut self.wide;
        match self.subsampling {
            Subsampling::I444 => {
                let (cb, cr) = (cb.next_row(), cr.next_row());
                convert(row, luma, cb, cr);
                fill_right(cb, width);
                fill_right(cr, width);
            }
            Subsampling::I422 => {
                convert(row, luma, cb0, cr0);
                fill_right(cb0, width);
                fill_right(cr0, width);
                samples::halve_width(cb0, cb.next_row());
                samples::halve_width(cr0, cr.next_row());
            }
            Subsampling::I420 => {
                let (wide_cb, wide_cr) = if odd {
                    (&mut *cb1, &mut *cr1)
                } else {
                    (&mut *cb0, &mut *cr0)
                };
                convert(row, luma, wide_cb, wide_cr);
                fill_right(wide_cb, width);
                fill_right(wide_cr, width);
                if odd {
                    samples::halve_both(cb0, cb1, cb.next_row());
                    samples::halve_both(cr0, cr1, cr.next_row());
                } else if last {
                    samples::halve_both(cb0, cb0, cb.next_row());
                    samples::halve_both(cr0, cr0, cr.next_row());
                }
            }
        }
        fill_right(luma, width);
        if let Some(field) = &mut self.field {
            field.push(luma);
        }
        self.rows += 1;
        self.advance();
    }

    /// Takes the next row of one plane. [`Self::advance`] comes after the rows
    /// of all planes that belong together.
    fn push_plane_row(&mut self, plane: usize, row: &[u8]) {
        let component = &mut self.components[plane];
        let width = component.width;
        let out = component.next_row();
        out[..width].copy_from_slice(&row[..width]);
        fill_right(out, width);
        if let (0, Some(field)) = (plane, &mut self.field) {
            field.push(out);
        }
    }

    /// The width and the height.
    pub(super) const fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// The subsampling, or `None` when the picture is grey.
    pub(super) fn subsampling(&self) -> Option<Subsampling> {
        (self.components.len() > 1).then_some(self.subsampling)
    }

    /// Takes the next rows of all planes, up to row `end` of the picture: `row`
    /// gives the row of a plane. A row of chroma belongs to as many rows of the
    /// picture as there are, so `end` is a multiple of them or the last row.
    pub(super) fn push_planes<'p>(&mut self, end: usize, row: impl Fn(usize, usize) -> &'p [u8]) {
        let (_, vertical) = self.subsampling.factors();
        while self.rows < end {
            let rows = vertical.min(end - self.rows);
            for y in self.rows..self.rows + rows {
                self.push_plane_row(0, row(0, y));
            }
            for plane in 1..self.components.len() {
                self.push_plane_row(plane, row(plane, self.rows / vertical));
            }
            self.rows += rows;
            self.advance();
        }
    }

    /// Transforms a row of units once it is whole.
    fn advance(&mut self) {
        if !self.components.iter().all(Component::is_ready) {
            return;
        }
        let options = self.options;
        if let Some(field) = &mut self.field {
            if self.rows == self.height {
                let unit = 8 * self.components[0].vertical;
                field.finish(self.height.next_multiple_of(unit));
            }
            // The strengths of the units before these are there now.
            if self.direct.is_some() {
                self.write_units();
            }
        }
        // What is not quantized yet waits for the strengths, or for the codes.
        let plain = !options.trellis && !options.is_adaptive();
        for (component, levels) in self.components.iter_mut().zip(&self.levels) {
            component.transform(&levels.quantizer, plain, options.deringing);
        }
        if self.direct.is_some() && self.field.is_none() {
            self.write_units();
        }
    }

    /// Writes the row of units that is held, if there is one, to a file with
    /// one scan.
    fn write_units(&mut self) {
        let Some(direct) = &mut self.direct else {
            return;
        };
        if self.components[0].blocks.is_empty() {
            return;
        }
        let options = &self.options;
        let strengths = strengths(self.field.as_ref(), &self.components);
        let levels = self.components.iter_mut().zip(&self.levels);
        for (number, (component, levels)) in levels.enumerate() {
            let chroma = usize::from(number > 0);
            let codes = [DC, AC].map(|table| &direct.codes[table + chroma]);
            let codes = options.trellis.then_some(codes);
            if options.trellis || options.is_adaptive() {
                component.quantize(levels, strengths, codes);
            }
            component.fill_units();
        }
        code(
            &direct.scan,
            &self.components,
            &mut direct.coder,
            &mut direct.writer,
        );
        if let Some(field) = &mut self.field {
            field.forget(self.components[0].vertical);
        }
        for component in &mut self.components {
            component.blocks.clear();
            component.blocks_high = 0;
        }
    }

    /// Ends the file. All rows have been taken.
    pub(super) fn finish(mut self) -> Vec<u8> {
        // With adaptive quantization the last units are still there.
        self.write_units();
        if let Some(mut direct) = self.direct {
            direct.coder.end(&mut direct.writer);
            let mut out = direct.writer.finish();
            out.extend(markers::END);
            return out;
        }

        let options = &self.options;
        let interval = options.restart_interval;
        let threads = usize::from(options.threads);
        if options.trellis || options.is_adaptive() {
            let strengths = strengths(self.field.as_ref(), &self.components);
            choose_levels(
                options,
                &mut self.components,
                &self.levels,
                strengths,
                threads,
            );
        }
        self.components.iter_mut().for_each(Component::fill_units);

        let components = &self.components[..];
        let count = components.len();
        let mut out = self.header;
        if !options.progressive {
            write_scan(&Scan::sequential(count), components, interval, &mut out);
            out.extend(markers::END);
            return out;
        }
        let ac_scans = |numbers: Range<usize>, threads| AcScans {
            components: &components[numbers.clone()],
            first: numbers.start,
            interval,
            threads,
            divisions: match options.scans {
                Scans::Search => 0..tally::DIVISIONS.len(),
                Scans::Refined | Scans::Simple => tally::USUAL,
            },
            tallies: Vec::new(),
        };
        let script = match options.scans {
            Scans::Search => None,
            Scans::Refined => Some(scans::refined(count)),
            Scans::Simple => Some(scans::simple(count)),
        };
        if let Some(scans) = script {
            write_scan(&scans[0], components, interval, &mut out);
            let mut make = ac_scans(0..count, threads);
            let mut candidates = make.count(&scans[1..]);
            if threads < 2 {
                reserve(&mut out, candidates.iter().map(|scan| scan.least).sum());
                for candidate in &candidates {
                    make.write(candidate, &mut out);
                }
            } else {
                make.code(&mut candidates);
                drop(self.components);
                let coded = candidates.into_iter().filter_map(|scan| scan.coded);
                let coded: Vec<Vec<u8>> = coded.collect();
                out.reserve_exact(coded.iter().map(Vec::len).sum::<usize>() + markers::END.len());
                for coded in coded {
                    out.extend_from_slice(&coded);
                }
            }
        } else {
            write_scan(&scans::first(count), components, interval, &mut out);
            let search = |numbers: Range<usize>, most_low, threads| {
                let mut make = ac_scans(numbers.clone(), threads);
                let numbers: Vec<usize> = numbers.collect();
                scans::search(&numbers, most_low, &mut make)
            };
            // Luma and chroma are searched at once, each with its share of the
            // threads.
            let (mut luma, mut chroma) = (Found::default(), Found::default());
            let mut work = vec![(&mut luma, 0..1, 3)];
            if count > 1 {
                work.push((&mut chroma, 1..count, 2));
            }
            let each = threads.div_ceil(work.len());
            parallel::each(threads, work, |(found, numbers, most_low)| {
                *found = search(numbers, most_low, each);
            });
            // The file takes less than this did.
            drop(self.components);
            scans::arrange(luma, chroma, &mut out);
        }
        out.extend(markers::END);
        out
    }
}

/// The blocks whose levels are chosen by one thread at a time. They are so many
/// that making the tables for them is a small part of it, and so few that no
/// thread waits long for the last one.
pub(super) const BAND_BLOCKS: usize = 2048;

/// Chooses the levels of the whole picture.
fn choose_levels(
    options: &EncodeOptions<'_>,
    components: &mut [Component],
    levels: &[Levels],
    strengths: Strengths<'_>,
    threads: usize,
) {
    let mut codes: Vec<Option<[Codes; 2]>> = components.iter().map(|_| None).collect();
    if options.trellis {
        let work = components.iter().zip(&mut codes).enumerate().collect();
        parallel::each(threads, work, |(number, (component, codes))| {
            let quantizer = &levels[number].quantizer;
            *codes = Some(lengths(options, component, number, quantizer));
        });
    }
    let codes = codes
        .iter()
        .map(|codes| codes.as_ref().map(<[Codes; 2]>::each_ref));
    let work = components.iter_mut().zip(levels).zip(codes);

    if threads < 2 {
        for ((component, levels), codes) in work {
            component.quantize(levels, strengths, codes);
        }
        return;
    }
    let mut bands = Vec::new();
    for ((component, levels), codes) in work {
        let units = BAND_BLOCKS.div_ceil(component.stride * component.vertical);
        bands.extend(component.bands(units).map(|band| (levels, codes, band)));
    }
    parallel::each(threads, bands, |(levels, codes, band)| {
        let mut trellis = codes.map(|[dc, ac]| Trellis::new(&levels.quantizer, dc, ac));
        band.quantize(levels, strengths, trellis.as_mut());
    });
}

fn strengths<'a>(field: Option<&'a Field>, components: &[Component]) -> Strengths<'a> {
    Strengths {
        values: field.map_or(&[], Field::strengths),
        stride: components[0].blocks_wide,
    }
}

/// Counts the symbols of a scan of one component when its coefficients go
/// through the plain quantizer. `KIND` is that of the scan.
fn count_plain<const KIND: u8>(
    options: &EncodeOptions<'_>,
    scan: &Scan,
    component: &Component,
    quantizer: &Quantizer,
    counter: &mut Counter,
) {
    #[cfg(target_arch = "x86_64")]
    if let Some(vectors) = super::kernels::Avx2::get() {
        #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt,popcnt")]
        fn wide<const KIND: u8>(
            vectors: super::kernels::Avx2,
            options: &EncodeOptions<'_>,
            scan: &Scan,
            component: &Component,
            quantizer: &Quantizer,
            counter: &mut Counter,
        ) {
            count_plain_with::<KIND>(vectors, options, scan, component, quantizer, counter);
        }
        // SAFETY: the CPU has these features.
        return unsafe { wide::<KIND>(vectors, options, scan, component, quantizer, counter) };
    }
    count_plain_with::<KIND>(Base, options, scan, component, quantizer, counter);
}

#[inline(always)]
fn count_plain_with<const KIND: u8>(
    vectors: impl Vectors,
    options: &EncodeOptions<'_>,
    scan: &Scan,
    component: &Component,
    quantizer: &Quantizer,
    counter: &mut Counter,
) {
    let mut coder = Coder::new(*scan, options.restart_interval);
    let mut state = counter.take();
    let rows = component.blocks.chunks_exact(component.stride);
    for row in rows.take(component.blocks_high) {
        for block in &row[..component.blocks_wide] {
            coder.unit(counter, &mut state);
            let levels = quantizer.quantize(block);
            coder.block::<KIND, _>(vectors, scan.first, &levels, counter, &mut state);
        }
    }
    coder.finish(counter, &mut state);
    counter.put_back(state);
}

/// The codes whose lengths the trellis weighs: those that would suit the levels
/// of the plain quantizer.
fn lengths(
    options: &EncodeOptions<'_>,
    component: &Component,
    number: usize,
    quantizer: &Quantizer,
) -> [Codes; 2] {
    let scan = Scan {
        first: number,
        components: 1,
        from: usize::from(options.progressive),
        ..Scan::sequential(1)
    };
    let mut counter = if options.progressive {
        trellis::counter()
    } else {
        Counter::new()
    };
    if options.progressive {
        count_plain::<{ entropy::FIRST_AC }>(options, &scan, component, quantizer, &mut counter);
    } else {
        count_plain::<{ entropy::SEQUENTIAL }>(options, &scan, component, quantizer, &mut counter);
    }
    let chroma = usize::from(number > 0);
    let made = |table: usize| Table::optimal(&counter.counts[table + chroma]).codes();
    let dc = if options.progressive {
        // This scan has no DC coefficients.
        Table::from(&STANDARD_HUFFMAN[chroma][0]).codes()
    } else {
        made(DC)
    };
    [dc, made(AC)]
}
