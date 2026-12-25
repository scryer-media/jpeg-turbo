//! From rows of samples to a file.
//!
//! Samples are gathered until a row of minimum coded units is whole, and are
//! then transformed. In a file with one scan and the standard Huffman tables
//! the units are written at once. In any other the coefficients of the whole
//! picture are kept, in 16 bits each.

use std::ops::Range;

use super::{
    Block, EncodeError, EncodeOptions, Subsampling,
    bits::{AC, Counter, DC, Sink, TABLES, Writer},
    deringing,
    entropy::{Coder, Scan},
    fdct,
    huffman::{Codes, Counts, Table},
    markers::{self, Sampling},
    parallel,
    quant::Quantizer,
    samples,
    scans::{self, Candidate, Found, Make},
    tables::{STANDARD_HUFFMAN, Standard},
    tally::Tally,
    trellis::{self, Trellis},
};

/// The bytes of a pixel that comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pixels {
    Rgb,
    Rgba,
    Gray,
}

impl Pixels {
    pub(super) const fn bytes(self) -> usize {
        match self {
            Self::Rgb => 3,
            Self::Rgba => 4,
            Self::Gray => 1,
        }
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

    /// Transforms the samples of a row of units and appends the blocks. Those
    /// without samples of the picture stay empty.
    fn transform(&mut self, quantizer: &Quantizer, plain: bool, deringing: bool) {
        #[cfg(target_arch = "x86_64")]
        if super::kernels::has_avx2() {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
            fn wide(this: &mut Component, quantizer: &Quantizer, plain: bool, deringing: bool) {
                this.transform_with(quantizer, plain, deringing);
            }
            // SAFETY: the CPU has these features.
            return unsafe { wide(self, quantizer, plain, deringing) };
        }
        self.transform_with(quantizer, plain, deringing);
    }

    #[inline(always)]
    fn transform_with(&mut self, quantizer: &Quantizer, plain: bool, deringing: bool) {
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
            for column in 0..self.stride {
                if column >= self.blocks_wide {
                    self.blocks.push([0; 64]);
                    continue;
                }
                let start = row * 8 * line + column * 8;
                let mut block = [0_i16; 64];
                for (y, values) in block.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                    let samples = &self.samples[start + y * line..];
                    if let Some(samples) = samples.first_chunk::<8>() {
                        *values = samples.map(|sample| i16::from(sample) - 128);
                    }
                }
                if deringing {
                    deringing::overshoot(&mut block, quantizer.table[0]);
                }
                let block = fdct::forward(&block);
                self.blocks.push(if plain {
                    quantizer.quantize(&block)
                } else {
                    block
                });
            }
        }
    }

    /// Chooses levels with the code lengths given, a row of units at a time.
    fn quantize(&mut self, quantizer: &Quantizer, dc: &Codes, ac: &Codes) {
        let mut trellis = Trellis::new(quantizer, dc, ac);
        for band in self.bands(1) {
            band.quantize(&mut trellis);
        }
    }

    /// The blocks of the picture in bands of up to `units` rows of units.
    fn bands(&mut self, units: usize) -> impl Iterator<Item = Band<'_>> {
        let (stride, wide, vertical) = (self.stride, self.blocks_wide, self.vertical);
        let blocks = &mut self.blocks[..self.blocks_high * stride];
        let bands = blocks.chunks_mut(stride * vertical * units);
        bands.map(move |blocks| Band {
            blocks,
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
    stride: usize,
    /// Blocks in a row that hold samples of the picture.
    wide: usize,
    /// Rows of blocks in a row of units.
    vertical: usize,
}

impl Band<'_> {
    fn quantize(self, trellis: &mut Trellis<'_>) {
        let mut before = 0;
        for (at, row) in self.blocks.chunks_exact_mut(self.stride).enumerate() {
            if at % self.vertical == 0 {
                before = 0;
            }
            trellis.row(&mut row[..self.wide], &mut before);
        }
    }
}

/// Codes a scan of `components`, the first of which is the first of the scan.
fn code<S: Sink>(scan: &Scan, components: &[Component], coder: &mut Coder, sink: &mut S) {
    #[cfg(target_arch = "x86_64")]
    if super::kernels::has_avx2() {
        #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
        fn wide<S: Sink>(scan: &Scan, components: &[Component], coder: &mut Coder, sink: &mut S) {
            code_with(scan, components, coder, sink);
        }
        // SAFETY: the CPU has these features.
        return unsafe { wide(scan, components, coder, sink) };
    }
    code_with(scan, components, coder, sink);
}

#[inline(always)]
fn code_with<S: Sink>(scan: &Scan, components: &[Component], coder: &mut Coder, sink: &mut S) {
    let mut state = sink.take();
    let components = &components[..scan.components];
    if let [component] = components {
        let rows = component.blocks.chunks_exact(component.stride);
        for row in rows.take(component.blocks_high) {
            for block in &row[..component.blocks_wide] {
                coder.unit(sink, &mut state);
                coder.block(scan.first, block, sink, &mut state);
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
                        coder.block(scan.first + number, block, sink, &mut state);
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
    let writer = Writer::new(codes, std::mem::take(out));
    *out = code_all(scan, components, interval, writer).finish();
}

/// The scans of the AC coefficients of some components.
struct AcScans<'a> {
    components: &'a [Component],
    /// The number of the first of them.
    first: usize,
    interval: u16,
    threads: usize,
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
                let tally = Tally::new(scan.low, self.interval);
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
    /// For luma and for chroma.
    quantizers: [Quantizer; 2],
    /// Chroma of one row, or of two, before it is halved.
    wide: [Vec<u8>; 4],
    header: Vec<u8>,
    direct: Option<Direct>,
}

fn zeroed(length: usize) -> Result<Vec<u8>, EncodeError> {
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(length)
        .map_err(|_| EncodeError::TooLarge)?;
    samples.resize(length, 0);
    Ok(samples)
}

/// Copies the last sample up to the end.
fn fill_right(row: &mut [u8], width: usize) {
    let last = row[width - 1];
    row[width..].fill(last);
}

/// The quantizers for luma and for chroma.
pub(super) fn quantizers(options: &EncodeOptions<'_>) -> [Quantizer; 2] {
    // The estimate of the memory is asked for before the quality is checked.
    let quality = options.quality.clamp(1, 100);
    [false, true].map(|chroma| Quantizer::new(options.quant_tables, chroma, quality))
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
    row.checked_mul(2)?
        .checked_mul(kept)?
        .checked_add(row + halved)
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
        let quantizers = quantizers(options);
        // One table is enough when both are the same.
        let same = quantizers[0].table == quantizers[1].table;
        let tables = quantizers.each_ref().map(|quantizer| quantizer.table);
        let used = if same || subsampling.is_none() { 1 } else { 2 };

        let (h, v) = subsampling.map_or((1, 1), Subsampling::factors);
        let factors: &[(usize, usize)] = match subsampling {
            None => &[(1, 1)],
            Some(_) => &[(h, v), (1, 1), (1, 1)],
        };
        let sampling: Vec<Sampling> = factors
            .iter()
            .enumerate()
            .map(|(number, &(horizontal, vertical))| Sampling {
                horizontal: horizontal as u8,
                vertical: vertical as u8,
                table: u8::from(number > 0 && !same),
            })
            .collect();
        let mut header = markers::header(options, width, height, &sampling, &tables[..used]);

        let direct = options.is_direct().then(|| {
            let scan = Scan::sequential(factors.len());
            let tables = tables_of(&scan, |_, standard| Table::from(standard));
            markers::scan(&mut header, &scan, &tables);
            let codes = codes_of(&tables);
            Direct {
                scan,
                coder: Coder::new(scan, options.restart_interval),
                writer: Writer::new(&codes, std::mem::take(&mut header)),
                codes,
            }
        });

        let (width, height) = (usize::from(width), usize::from(height));
        if memory(options, width, height, subsampling).is_none() {
            return Err(EncodeError::TooLarge);
        }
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
                .map_err(|_| EncodeError::TooLarge)?;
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
            subsampling: subsampling.unwrap_or(Subsampling::S444),
            components,
            quantizers,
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
            Subsampling::S444 => {
                let (cb, cr) = (cb.next_row(), cr.next_row());
                convert(row, luma, cb, cr);
                fill_right(cb, width);
                fill_right(cr, width);
            }
            Subsampling::S422 => {
                convert(row, luma, cb0, cr0);
                fill_right(cb0, width);
                fill_right(cr0, width);
                samples::halve_width(cb0, cb.next_row());
                samples::halve_width(cr0, cr.next_row());
            }
            Subsampling::S420 => {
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
    }

    /// Takes all planes at once: `row` gives the row of a plane.
    pub(super) fn push_planes<'p>(&mut self, row: impl Fn(usize, usize) -> &'p [u8]) {
        let (_, vertical) = self.subsampling.factors();
        while self.rows < self.height {
            let rows = vertical.min(self.height - self.rows);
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
        let trellis = self.options.trellis;
        for (number, component) in self.components.iter_mut().enumerate() {
            let quantizer = &self.quantizers[usize::from(number > 0)];
            component.transform(quantizer, !trellis, self.options.deringing);
        }
        let Some(direct) = &mut self.direct else {
            return;
        };
        for (number, component) in self.components.iter_mut().enumerate() {
            if trellis {
                let chroma = usize::from(number > 0);
                let [dc, ac] = [DC, AC].map(|table| &direct.codes[table + chroma]);
                component.quantize(&self.quantizers[chroma], dc, ac);
            }
            component.fill_units();
        }
        code(
            &direct.scan,
            &self.components,
            &mut direct.coder,
            &mut direct.writer,
        );
        for component in &mut self.components {
            component.blocks.clear();
            component.blocks_high = 0;
        }
    }

    /// Ends the file. All rows have been taken.
    pub(super) fn finish(mut self) -> Vec<u8> {
        if let Some(mut direct) = self.direct {
            direct.coder.end(&mut direct.writer);
            let mut out = direct.writer.finish();
            out.extend(markers::END);
            return out;
        }

        let options = &self.options;
        let interval = options.restart_interval;
        let threads = usize::from(options.threads);
        if options.trellis {
            choose_levels(options, &mut self.components, &self.quantizers, threads);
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
            tallies: Vec::new(),
        };
        if options.scan_search {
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
        } else {
            let scans = scans::fixed(count);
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
    quantizers: &[Quantizer; 2],
    threads: usize,
) {
    let quantizer = |number: usize| &quantizers[usize::from(number > 0)];
    let mut codes: Vec<Option<[Codes; 2]>> = components.iter().map(|_| None).collect();
    let work = components.iter().zip(&mut codes).enumerate().collect();
    parallel::each(threads, work, |(number, (component, codes))| {
        *codes = Some(lengths(options, component, number, quantizer(number)));
    });

    if threads < 2 {
        for (number, (component, codes)) in components.iter_mut().zip(&codes).enumerate() {
            if let Some([dc, ac]) = codes {
                component.quantize(quantizer(number), dc, ac);
            }
        }
        return;
    }
    let mut bands = Vec::new();
    for (number, (component, codes)) in components.iter_mut().zip(&codes).enumerate() {
        let units = BAND_BLOCKS.div_ceil(component.stride * component.vertical);
        let Some(codes) = codes else { continue };
        bands.extend(component.bands(units).map(|band| (number, codes, band)));
    }
    parallel::each(threads, bands, |(number, [dc, ac], band)| {
        band.quantize(&mut Trellis::new(quantizer(number), dc, ac));
    });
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
    let mut coder = Coder::new(scan, options.restart_interval);
    let mut state = counter.take();
    let rows = component.blocks.chunks_exact(component.stride);
    for row in rows.take(component.blocks_high) {
        for block in &row[..component.blocks_wide] {
            coder.unit(&mut counter, &mut state);
            coder.block(number, &quantizer.quantize(block), &mut counter, &mut state);
        }
    }
    coder.finish(&mut counter, &mut state);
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
