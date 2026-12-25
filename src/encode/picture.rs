//! From rows of samples to a file.
//!
//! Samples are gathered until a row of minimum coded units is whole, and are
//! then transformed. In a file with one scan and the standard Huffman tables
//! the units are written at once. In any other the coefficients of the whole
//! picture are kept, in 16 bits each.

use std::{
    iter::repeat,
    panic::resume_unwind,
    sync::{Mutex, PoisonError},
    thread,
};

use super::{
    Block, EncodeError, EncodeOptions, QuantTables, Subsampling,
    adaptive::Field,
    bits::{AC, Counter, DC, Sink, TABLES, Writer},
    deringing,
    entropy::{Coder, Scan},
    fdct,
    huffman::{Codes, Table},
    jpegli::{self, DeadZone},
    markers::{self, Sampling},
    quant::{IMAGE_MAGICK, Quantizer},
    samples,
    scans::{self, Found},
    tables::{ANNEX_K_CHROMA, ANNEX_K_LUMA, STANDARD_HUFFMAN, Standard},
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
                    let at = start + y * line;
                    for (out, &sample) in values.iter_mut().zip(&self.samples[at..at + 8]) {
                        *out = i16::from(sample) - 128;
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

    /// Turns coefficients into levels: with the trellis when it is given the DC
    /// and AC codes, and otherwise with the strengths.
    fn quantize(&mut self, levels: &Levels, strengths: Strengths, codes: Option<[&Codes; 2]>) {
        let mut trellis = codes.map(|[dc, ac]| Trellis::new(&levels.quantizer, dc, ac));
        let rows = self.blocks.chunks_exact_mut(self.stride);
        let mut before = 0;
        for (at, row) in rows.take(self.blocks_high).enumerate() {
            let row = &mut row[..self.blocks_wide];
            let Some(trellis) = &mut trellis else {
                for (block, strength) in row.iter_mut().zip(strengths.row(levels, at)) {
                    *block = levels.plain(block, strength);
                }
                continue;
            };
            if at % self.vertical == 0 {
                before = 0;
            }
            trellis.row(row, &mut before);
        }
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

/// Codes a scan of `components`, the first of which is the first of the scan.
fn code(scan: &Scan, components: &[Component], coder: &mut Coder, sink: &mut impl Sink) {
    let components = &components[..scan.components];
    if let [component] = components {
        let rows = component.blocks.chunks_exact(component.stride);
        for row in rows.take(component.blocks_high) {
            for block in &row[..component.blocks_wide] {
                coder.unit(sink);
                coder.block(scan.first, block, sink);
            }
        }
        return;
    }
    let Some(first) = components.first() else {
        return;
    };
    let units_wide = first.stride / first.horizontal;
    let units_high = first.blocks.len() / first.stride / first.vertical;
    for y in 0..units_high {
        for x in 0..units_wide {
            coder.unit(sink);
            for (number, component) in components.iter().enumerate() {
                for row in y * component.vertical..(y + 1) * component.vertical {
                    let at = row * component.stride + x * component.horizontal;
                    for block in &component.blocks[at..at + component.horizontal] {
                        coder.block(scan.first + number, block, sink);
                    }
                }
            }
        }
    }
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

fn codes_of(tables: &[Option<Table>; TABLES]) -> Box<[Codes; TABLES]> {
    const NONE: Codes = Codes {
        code: [0; 256],
        length: [0; 256],
    };
    let mut codes = Box::new([NONE; TABLES]);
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
    let mut counter = Counter::new();
    let mut coder = Coder::new(*scan, interval);
    code(scan, components, &mut coder, &mut counter);
    coder.finish(&mut counter);

    let tables = tables_of(scan, |number, _| Table::optimal(&counter.counts[number]));
    markers::scan(out, scan, &tables);
    let mut writer = Writer::new(codes_of(&tables), std::mem::take(out));
    let mut coder = Coder::new(*scan, interval);
    code(scan, components, &mut coder, &mut writer);
    coder.finish(&mut writer);
    *out = writer.finish();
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
        .map_err(|_| EncodeError::TooLarge)?;
    samples.resize(length, 0);
    Ok(samples)
}

/// Copies the last sample up to the end.
fn fill_right(row: &mut [u8], width: usize) {
    let last = row[width - 1];
    row[width..].fill(last);
}

/// Bytes a picture takes while it is encoded, without the file and what is
/// searched, or `None` when that is more than there can be.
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
        let quantizers: Vec<Quantizer> = (0..factors.len())
            .map(|number| {
                let basic = match (options.quant_tables, number) {
                    (QuantTables::AnnexK, 0) => &ANNEX_K_LUMA,
                    (QuantTables::AnnexK, _) => &ANNEX_K_CHROMA,
                    (QuantTables::ImageMagick, _) => &IMAGE_MAGICK,
                    (QuantTables::Jpegli, _) => {
                        let halved = subsampling == Some(Subsampling::S420);
                        return Quantizer::of(jpegli::table(number, options.quality, halved));
                    }
                };
                Quantizer::scaled(basic, options.quality)
            })
            .collect();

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
                codes: codes.clone(),
                coder: Coder::new(scan, options.restart_interval),
                writer: Writer::new(codes, std::mem::take(&mut header)),
            }
        });

        let (width, height) = (usize::from(width), usize::from(height));
        if memory(options, width, height, subsampling).is_none() {
            return Err(EncodeError::TooLarge);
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
            direct.coder.finish(&mut direct.writer);
            let mut out = direct.writer.finish();
            out.extend(markers::END);
            return out;
        }

        let options = &self.options;
        let interval = options.restart_interval;
        let strengths = strengths(self.field.as_ref(), &self.components);
        let levels = &self.levels;
        // Quantizes luma, or chroma, and finds the scans of its AC
        // coefficients.
        let work = |group: &mut [Component], first: usize| {
            for (number, component) in (first..).zip(&mut *group) {
                let levels = &levels[number];
                if options.trellis {
                    let [dc, ac] = lengths(options, component, number, &levels.quantizer);
                    component.quantize(levels, strengths, Some([&dc, &ac]));
                } else if options.is_adaptive() {
                    component.quantize(levels, strengths, None);
                }
                component.fill_units();
            }
            if !options.progressive || !options.scan_search {
                return Found::default();
            }
            let numbers: Vec<usize> = (first..first + group.len()).collect();
            let most_low = if first == 0 { 3 } else { 2 };
            scans::search(&numbers, most_low, |scan| {
                let mut out = Vec::new();
                write_scan(scan, &group[scan.first - first..], interval, &mut out);
                out
            })
        };

        let (luma, chroma) = self.components.split_at_mut(1);
        let [luma, chroma] = if chroma.is_empty() {
            [work(luma, 0), Found::default()]
        } else if options.threads < 2 {
            [work(luma, 0), work(chroma, 1)]
        } else {
            let luma = Mutex::new(luma);
            let job = || work(&mut luma.lock().unwrap_or_else(PoisonError::into_inner), 0);
            thread::scope(|scope| {
                let started = thread::Builder::new().spawn_scoped(scope, &job);
                let chroma = work(chroma, 1);
                let luma = match started {
                    Ok(thread) => thread.join().unwrap_or_else(|panic| resume_unwind(panic)),
                    // No thread to be had, so this one does it.
                    Err(_) => job(),
                };
                [luma, chroma]
            })
        };

        let mut out = self.header;
        let count = self.components.len();
        let write = |scan: &Scan, out: &mut Vec<u8>| {
            write_scan(scan, &self.components[scan.first..], interval, out);
        };
        if !options.progressive {
            write(&Scan::sequential(count), &mut out);
        } else if options.scan_search {
            write(&scans::first(count), &mut out);
            scans::arrange(luma, chroma, &mut out);
        } else {
            for scan in scans::fixed(count) {
                write(&scan, &mut out);
            }
        }
        out.extend(markers::END);
        out
    }
}

fn strengths<'a>(field: Option<&'a Field>, components: &[Component]) -> Strengths<'a> {
    Strengths {
        values: field.map_or(&[], Field::strengths),
        stride: components[0].blocks_wide,
    }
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
    let rows = component.blocks.chunks_exact(component.stride);
    for row in rows.take(component.blocks_high) {
        for block in &row[..component.blocks_wide] {
            coder.unit(&mut counter);
            coder.block(number, &quantizer.quantize(block), &mut counter);
        }
    }
    coder.finish(&mut counter);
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
