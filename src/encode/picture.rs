//! From rows of samples to levels.
//!
//! Samples are gathered until a row of minimum coded units is whole, and are
//! then transformed. In a file with one scan and the standard Huffman tables
//! the units are written at once. In any other the levels of the whole picture
//! are kept, in few bytes.
//!
//! The trellis needs to know how often each symbol comes before it chooses a
//! level. So the picture is gone over twice, and in between the samples are
//! kept, or read once more from the caller's own buffer.

use std::iter::repeat;

use super::{
    Block, EncodeError, EncodeInput, EncodeOptions, PlanarImage, QuantTables, Subsampling,
    adaptive::Field,
    bits::{AC, Counter, DC, TABLES, Writer},
    coding::{self, Blocks, codes_of, tables_of},
    deringing,
    entropy::{Coder, Scan},
    fdct,
    huffman::{Codes, Table},
    jpegli::{self, DeadZone},
    markers::{self, Sampling},
    output::{Output, PART, pass},
    parallel,
    quant::{IMAGE_MAGICK, Quantizer},
    samples,
    store::{Places, Plane, Shape},
    tables::{ANNEX_K_CHROMA, ANNEX_K_LUMA, STANDARD_HUFFMAN},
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

/// The samples of one row of units, for one of the planes, and then its blocks.
struct Component {
    shape: Shape,
    samples: Vec<u8>,
    /// How many rows of samples `samples` holds.
    filled: usize,
    /// How many rows of samples came before these.
    before: usize,
    /// With room for a row of units from the start, so that it never grows.
    blocks: Vec<Block>,
    /// The rows of them that hold samples of the picture.
    blocks_high: usize,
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
        let stride = self.shape.stride * 8;
        let start = self.filled * stride;
        self.filled += 1;
        &mut self.samples[start..start + stride]
    }

    /// The last of them.
    fn last_row(&self) -> &[u8] {
        let stride = self.shape.stride * 8;
        &self.samples[(self.filled - 1) * stride..][..stride]
    }

    /// Whether a row of units is whole, or the picture ends with it.
    fn is_ready(&self) -> bool {
        let Shape {
            vertical, height, ..
        } = self.shape;
        self.filled == vertical * 8 || self.before + self.filled == height
    }

    /// Transforms the samples of a row of units. The blocks hold levels when
    /// `plain`, and coefficients otherwise. Those without samples of the picture
    /// stay empty.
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
        let Shape {
            stride, vertical, ..
        } = self.shape;
        let blocks_wide = self.shape.blocks_wide();
        // Below the picture its last row goes on.
        let line = stride * 8;
        let last = (self.filled - 1) * line;
        for row in self.filled..vertical * 8 {
            self.samples.copy_within(last..last + line, row * line);
        }
        let rows = self.filled.div_ceil(8);
        self.blocks_high = rows;
        self.blocks.clear();
        self.before += self.filled;
        self.filled = 0;

        for row in 0..vertical {
            if row >= rows {
                self.blocks.extend((0..stride).map(|_| [0; 64]));
                continue;
            }
            let samples = &self.samples[row * 8 * line..];
            let mut done = 0;
            if let Some(two) = &two {
                while done + 2 <= blocks_wide {
                    let samples = &samples[done * 8..];
                    let [left, right] = two(samples, line);
                    let right = finished(right, &samples[8..], line, quantizer, plain);
                    let left = finished(left, samples, line, quantizer, plain);
                    self.blocks.extend([left, right]);
                    done += 2;
                }
            }
            for column in done..blocks_wide {
                let samples = &samples[column * 8..];
                let block = fdct::forward_bytes(samples, line, deringing);
                self.blocks
                    .push(finished(block, samples, line, quantizer, plain));
            }
            let empty = stride - blocks_wide;
            self.blocks.extend((0..empty).map(|_| [0; 64]));
        }
    }

    /// The rows of blocks that hold samples, without those that fill up units.
    fn rows(&mut self) -> impl Iterator<Item = &mut [Block]> {
        let wide = self.shape.blocks_wide();
        let rows = self.blocks.chunks_exact_mut(self.shape.stride);
        rows.take(self.blocks_high).map(move |row| &mut row[..wide])
    }

    /// Turns coefficients into levels, with the strengths.
    fn quantize(&mut self, levels: &Levels, strengths: Strengths<'_>) {
        for (number, row) in self.rows().enumerate() {
            let strengths = strengths.row(levels, number);
            for (block, strength) in row.iter_mut().zip(strengths) {
                *block = levels.plain(block, strength);
            }
        }
    }

    /// Turns coefficients into levels, by what they cost.
    fn weigh(&mut self, trellis: &mut Trellis<'_>) {
        let mut before = 0;
        for row in self.rows() {
            trellis.row(row, &mut before);
        }
    }

    /// Gives the blocks that only fill up units the DC level of the block
    /// before, so that they take the fewest bits.
    fn fill_units(&mut self) {
        let Shape {
            stride, horizontal, ..
        } = self.shape;
        for row in 0..self.shape.vertical {
            let start = row * stride;
            if row < self.blocks_high {
                for at in start + self.shape.blocks_wide()..start + stride {
                    self.blocks[at][0] = self.blocks[at - 1][0];
                }
            } else {
                for at in start..start + stride {
                    // The last block of the same unit in the row above.
                    let last = at - at % horizontal + horizontal - 1;
                    self.blocks[at][0] = self.blocks[last - stride][0];
                }
            }
        }
    }
}

/// A picture that is there as a whole.
#[derive(Clone, Copy)]
pub(super) enum Whole<'a> {
    Pixels(&'a [u8], Pixels),
    Planes(&'a PlanarImage<'a>),
}

/// The samples of one row of units, in all planes.
struct Units {
    subsampling: Subsampling,
    width: usize,
    height: usize,
    /// Rows of pixels taken so far, with those before the first that came.
    rows: usize,
    components: Vec<Component>,
    /// Chroma of one row, or of two, before it is halved.
    wide: [Vec<u8>; 4],
}

impl Units {
    /// Starts at the row of units `unit`. Without `is_filled` there is no room
    /// for samples yet.
    fn new(
        shapes: &[Shape],
        subsampling: Subsampling,
        unit: usize,
        is_filled: bool,
    ) -> Result<Self, EncodeError> {
        let (h, v) = subsampling.factors();
        let luma = shapes[0];
        let mut components = Vec::with_capacity(shapes.len());
        for &shape in shapes {
            let samples = if is_filled { shape.unit_row() * 64 } else { 0 };
            components.push(Component {
                shape,
                samples: zeroed(samples)?,
                filled: 0,
                before: unit * shape.vertical * 8,
                blocks: room(shape.unit_row())?,
                blocks_high: 0,
            });
        }
        let is_halved = is_filled && shapes.len() > 1 && h > 1;
        let halved = if is_halved { luma.stride * 8 } else { 0 };
        let second = if v > 1 { halved } else { 0 };
        Ok(Self {
            subsampling,
            width: luma.width,
            height: luma.height,
            rows: (unit * luma.vertical * 8).min(luma.height),
            components,
            wide: [
                zeroed(halved)?,
                zeroed(halved)?,
                zeroed(second)?,
                zeroed(second)?,
            ],
        })
    }

    fn is_ready(&self) -> bool {
        self.components.iter().all(Component::is_ready)
    }

    /// Takes the next row of pixels, which is as long as it must be.
    fn push_pixels(&mut self, row: &[u8], pixels: Pixels) {
        let convert = match pixels {
            Pixels::Gray => {
                self.push_plane_row(0, row);
                self.rows += 1;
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
        self.rows += 1;
    }

    /// Takes the next row of one plane.
    fn push_plane_row(&mut self, plane: usize, row: &[u8]) {
        let component = &mut self.components[plane];
        let width = component.shape.width;
        let out = component.next_row();
        out[..width].copy_from_slice(&row[..width]);
        fill_right(out, width);
    }

    /// Takes the next rows of all planes that belong together: `row` gives the
    /// row of a plane.
    fn push_planes<'p>(&mut self, row: impl Fn(usize, usize) -> &'p [u8]) {
        let (_, vertical) = self.subsampling.factors();
        let rows = vertical.min(self.height - self.rows);
        for y in self.rows..self.rows + rows {
            self.push_plane_row(0, row(0, y));
        }
        for plane in 1..self.components.len() {
            self.push_plane_row(plane, row(plane, self.rows / vertical));
        }
        self.rows += rows;
    }

    /// Takes the next row of units out of a picture.
    fn read(&mut self, picture: Whole<'_>) {
        while !self.is_ready() {
            match picture {
                Whole::Pixels(bytes, pixels) => {
                    let row = self.width * pixels.bytes();
                    self.push_pixels(&bytes[self.rows * row..][..row], pixels);
                }
                Whole::Planes(image) => self.push_planes(|plane, y| image.row(plane, y)),
            }
        }
    }
}

/// An empty list with room for `length` items and no more.
fn room<T>(length: usize) -> Result<Vec<T>, EncodeError> {
    let mut items = Vec::new();
    items
        .try_reserve_exact(length)
        .map_err(|_| EncodeError::OutOfMemory)?;
    Ok(items)
}

fn zeroed(length: usize) -> Result<Vec<u8>, EncodeError> {
    let mut samples = room(length)?;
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

/// How the planes of a picture lie, without `subsampling` those of a grey one.
pub(super) fn shapes(
    width: usize,
    height: usize,
    subsampling: Option<Subsampling>,
) -> ([Shape; 3], usize) {
    let (h, v) = subsampling.map_or((1, 1), Subsampling::factors);
    let shape = |(horizontal, vertical)| Shape {
        horizontal,
        vertical,
        width: (width * horizontal).div_ceil(h),
        height: (height * vertical).div_ceil(v),
        stride: width.div_ceil(8 * h) * horizontal,
        units_high: height.div_ceil(8 * v),
    };
    let count = if subsampling.is_some() { 3 } else { 1 };
    ([(h, v), (1, 1), (1, 1)].map(shape), count)
}

/// What writes the units of a file with one scan as they come.
struct Direct {
    scan: Scan,
    codes: Box<[Codes; TABLES]>,
    coder: Coder,
    writer: Writer,
}

/// What counts the symbols of a component whose coefficients go through the
/// plain quantizer.
struct Count {
    scan: Scan,
    coder: Coder,
    counter: Counter,
}

/// Where the units go once they are transformed.
enum Stage {
    Direct(Box<Direct>),
    /// The levels are final and are kept.
    Kept(Vec<Plane>),
    /// They are counted for the trellis. The samples of all planes, one row of
    /// units after the other, are kept unless they can be read again. The list
    /// has room for all [`kept_rows`] from the start.
    Counted {
        counts: Vec<Count>,
        samples: Option<Vec<Vec<u8>>>,
    },
}

pub(super) struct Picture<'a> {
    options: EncodeOptions<'a>,
    units: Units,
    /// For each component.
    levels: Vec<Levels>,
    /// For adaptive quantization.
    field: Option<Field>,
    /// Until it is written.
    header: Vec<u8>,
    stage: Stage,
    /// Rows of units that went on.
    done: usize,
    /// Room for the levels of a row of blocks.
    packed: Vec<u8>,
}

/// The planes of a picture, without levels yet.
fn planes(components: &[Component]) -> Result<Vec<Plane>, EncodeError> {
    let shapes = components.iter().map(|component| component.shape);
    shapes.map(Plane::new).collect()
}

impl<'a> Picture<'a> {
    /// The options and the size have been checked. Without `subsampling` the
    /// picture is grey. `is_whole` says that [`Self::finish`] will be given the
    /// picture.
    pub(super) fn new(
        options: &EncodeOptions<'a>,
        width: u16,
        height: u16,
        subsampling: Option<Subsampling>,
        is_whole: bool,
    ) -> Result<Self, EncodeError> {
        let quantizers = quantizers(options, subsampling);
        let (shapes, count) = shapes(width.into(), height.into(), subsampling);
        let shapes = &shapes[..count];

        // Each table is written once.
        let mut tables: Vec<[u8; 64]> = Vec::with_capacity(count);
        let sampling: Vec<Sampling> = shapes
            .iter()
            .zip(&quantizers)
            .map(|(shape, quantizer)| {
                let known = tables.iter().position(|table| *table == quantizer.table);
                let table = known.unwrap_or(tables.len());
                if known.is_none() {
                    tables.push(quantizer.table);
                }
                Sampling {
                    horizontal: shape.horizontal as u8,
                    vertical: shape.vertical as u8,
                    table: table as u8,
                }
            })
            .collect();
        let mut header = markers::header(options, width, height, &sampling, &tables);

        let zones = options.is_adaptive().then(|| {
            let tables: Vec<_> = quantizers.iter().map(|quantizer| quantizer.table).collect();
            DeadZone::of(&tables)
        });
        let field = options
            .is_adaptive()
            .then(|| Field::new(shapes[0].blocks_wide(), quantizers[0].table[1]));
        let luma = shapes[0];
        let levels = quantizers
            .into_iter()
            .zip(shapes)
            .enumerate()
            .map(|(number, (quantizer, shape))| Levels {
                quantizer,
                zone: zones.as_ref().map(|zones| zones[number].clone()),
                across: luma.horizontal / shape.horizontal,
                down: luma.vertical / shape.vertical,
            })
            .collect();

        let units = Units::new(shapes, subsampling.unwrap_or(Subsampling::I444), 0, true)?;
        let stage = if options.is_direct() {
            let scan = Scan::sequential(count);
            let tables = tables_of(&scan, |_, standard| Table::from(standard));
            markers::scan(&mut header, &scan, &tables);
            let codes = codes_of(&tables);
            Stage::Direct(Box::new(Direct {
                scan,
                coder: Coder::new(scan, options.restart_interval),
                writer: Writer::new(&codes, scan.low, Vec::with_capacity(PART)),
                codes,
            }))
        } else if options.trellis {
            Stage::Counted {
                counts: (0..count)
                    .map(|number| Count::new(options, number))
                    .collect(),
                samples: if is_whole {
                    None
                } else {
                    Some(room(kept_rows(shapes))?)
                },
            }
        } else {
            Stage::Kept(planes(&units.components)?)
        };
        Ok(Self {
            options: *options,
            units,
            levels,
            field,
            header,
            stage,
            done: 0,
            packed: Vec::new(),
        })
    }

    pub(super) const fn rows(&self) -> usize {
        self.units.rows
    }

    /// The width and the height.
    pub(super) const fn size(&self) -> (usize, usize) {
        (self.units.width, self.units.height)
    }

    /// The subsampling, or `None` when the picture is grey.
    pub(super) fn subsampling(&self) -> Option<Subsampling> {
        (self.units.components.len() > 1).then_some(self.units.subsampling)
    }

    /// Takes the next row of pixels, which is as long as it must be.
    pub(super) fn push_pixels(
        &mut self,
        row: &[u8],
        pixels: Pixels,
        out: &mut dyn Output,
    ) -> Result<(), EncodeError> {
        self.units.push_pixels(row, pixels);
        if let Some(field) = &mut self.field {
            field.push(self.units.components[0].last_row());
        }
        self.advance(out)
    }

    /// Takes the next rows of all planes, up to row `end` of the picture: `row`
    /// gives the row of a plane. A row of chroma belongs to as many rows of the
    /// picture as there are, so `end` is a multiple of them or the last row.
    pub(super) fn push_planes<'p>(
        &mut self,
        end: usize,
        row: impl Fn(usize, usize) -> &'p [u8],
        out: &mut dyn Output,
    ) -> Result<(), EncodeError> {
        while self.units.rows < end {
            let first = self.units.components[0].filled;
            self.units.push_planes(&row);
            if let Some(field) = &mut self.field {
                let luma = &self.units.components[0];
                let rows = luma.samples.chunks_exact(luma.shape.stride * 8);
                rows.take(luma.filled)
                    .skip(first)
                    .for_each(|row| field.push(row));
            }
            self.advance(out)?;
        }
        Ok(())
    }

    /// Takes the whole picture.
    pub(super) fn push_whole(
        &mut self,
        picture: Whole<'_>,
        out: &mut dyn Output,
    ) -> Result<(), EncodeError> {
        match picture {
            Whole::Pixels(bytes, pixels) => {
                let rows = bytes.chunks_exact(self.units.width * pixels.bytes());
                for row in rows {
                    self.push_pixels(row, pixels, out)?;
                }
                Ok(())
            }
            Whole::Planes(image) => {
                self.push_planes(self.units.height, |plane, y| image.row(plane, y), out)
            }
        }
    }

    /// Transforms a row of units once it is whole.
    fn advance(&mut self, out: &mut dyn Output) -> Result<(), EncodeError> {
        if !self.units.is_ready() {
            return Ok(());
        }
        if let Some(field) = &mut self.field {
            let (rows, height) = (self.units.rows, self.units.height);
            if rows == height {
                let unit = 8 * self.units.components[0].shape.vertical;
                field.finish(height.next_multiple_of(unit));
            }
            // The strengths of the units before these are there now.
            self.pass_units(out)?;
        }
        // What is not quantized yet waits for the strengths, or for the codes.
        let is_counted = matches!(self.stage, Stage::Counted { .. });
        let plain = is_counted || !self.options.trellis && !self.options.is_adaptive();
        let deringing = self.options.deringing;
        for (component, levels) in self.units.components.iter_mut().zip(&self.levels) {
            component.transform(&levels.quantizer, plain, deringing);
        }
        if self.field.is_none() {
            self.pass_units(out)?;
        }
        Ok(())
    }

    /// Writes, keeps or counts the row of units that is held, if there is one.
    fn pass_units(&mut self, out: &mut dyn Output) -> Result<(), EncodeError> {
        let components = &mut self.units.components;
        if components[0].blocks.is_empty() {
            return Ok(());
        }
        if let Some(field) = &mut self.field {
            let strengths = Strengths {
                values: field.strengths(),
                stride: components[0].shape.blocks_wide(),
            };
            for (component, levels) in components.iter_mut().zip(&self.levels) {
                component.quantize(levels, strengths);
            }
            field.forget(components[0].shape.vertical);
        }
        match &mut self.stage {
            Stage::Direct(direct) => {
                if !self.header.is_empty() {
                    out.take(&mut self.header)?;
                    self.header = Vec::new();
                }
                for (number, (component, levels)) in
                    components.iter_mut().zip(&self.levels).enumerate()
                {
                    if self.options.trellis {
                        let chroma = usize::from(number > 0);
                        let [dc, ac] = [DC, AC].map(|table| &direct.codes[table + chroma]);
                        component.weigh(&mut Trellis::new(&levels.quantizer, dc, ac));
                    }
                    component.fill_units();
                }
                let mut units = [(components[0].shape, &[][..]); 3];
                for (units, component) in units.iter_mut().zip(&*components) {
                    *units = (component.shape, &component.blocks);
                }
                coding::code(
                    &direct.scan,
                    Blocks::Units(&units[..components.len()]),
                    &mut direct.coder,
                    &mut direct.writer,
                );
                pass(direct.writer.out(), out)?;
            }
            Stage::Kept(planes) => {
                for (component, plane) in components.iter_mut().zip(planes) {
                    component.fill_units();
                    let mut place = plane.place(self.done);
                    place.put(0, &component.blocks, &mut self.packed)?;
                }
            }
            Stage::Counted { counts, samples } => {
                for (component, count) in components.iter_mut().zip(counts) {
                    count.add(component);
                }
                if let Some(kept) = samples {
                    for component in components.iter_mut() {
                        let next = zeroed(component.samples.len())?;
                        kept.push(std::mem::replace(&mut component.samples, next));
                    }
                }
            }
        }
        for component in components {
            component.blocks.clear();
        }
        self.done += 1;
        Ok(())
    }

    /// Ends the file. All rows have been taken. `picture` is all of it, when
    /// [`Self::new`] was told so.
    pub(super) fn finish(
        mut self,
        picture: Option<Whole<'_>>,
        out: &mut dyn Output,
    ) -> Result<(), EncodeError> {
        // With adaptive quantization the last units are still there.
        self.pass_units(out)?;
        let Self {
            options,
            units,
            levels,
            field,
            header,
            stage,
            packed,
            ..
        } = self;
        let subsampling = units.subsampling;
        let mut planes = Vec::new();
        if let Stage::Counted { .. } = stage {
            planes = self::planes(&units.components)?;
        }
        // The samples and blocks of a row are not needed any more.
        drop((units, field, packed));
        let planes = match stage {
            Stage::Direct(mut direct) => {
                direct.coder.end(&mut direct.writer);
                let mut last = direct.writer.finish();
                last.extend(markers::END);
                return out.take(&mut last);
            }
            Stage::Kept(planes) => planes,
            Stage::Counted { counts, samples } => {
                let shapes: Vec<Shape> = planes.iter().map(Plane::shape).collect();
                let weighing = Weighing {
                    deringing: options.deringing,
                    codes: counts
                        .into_iter()
                        .map(|count| count.codes(&options))
                        .collect(),
                    levels: &levels,
                    subsampling,
                    shapes,
                };
                weighing.run(options.threads.into(), &mut planes, picture, samples)?;
                planes
            }
        };
        drop(levels);
        coding::write(&options, &planes, header, out)
    }
}

impl Count {
    fn new(options: &EncodeOptions<'_>, number: usize) -> Self {
        let scan = Scan {
            first: number,
            components: 1,
            from: usize::from(options.progressive),
            ..Scan::sequential(1)
        };
        Self {
            scan,
            coder: Coder::new(scan, options.restart_interval),
            counter: if options.progressive {
                trellis::counter()
            } else {
                Counter::new()
            },
        }
    }

    fn add(&mut self, component: &mut Component) {
        for row in component.rows() {
            coding::code(
                &self.scan,
                Blocks::Alone(row),
                &mut self.coder,
                &mut self.counter,
            );
        }
    }

    /// The codes whose lengths the trellis weighs: those that would suit the
    /// levels of the plain quantizer.
    fn codes(mut self, options: &EncodeOptions<'_>) -> [Codes; 2] {
        self.coder.end(&mut self.counter);
        let chroma = usize::from(self.scan.first > 0);
        let made = |table: usize| Table::optimal(&self.counter.counts[table + chroma]).codes();
        let dc = if options.progressive {
            // This scan has no DC coefficients.
            Table::from(&STANDARD_HUFFMAN[chroma][0]).codes()
        } else {
            made(DC)
        };
        [dc, made(AC)]
    }
}

/// The blocks whose levels are chosen by one thread at a time. They are so many
/// that making the tables for them is a small part of it, and so few that no
/// thread waits long for the last one.
const BAND_BLOCKS: usize = 2048;

/// The parts in which the samples of a picture are kept: a row of units of each
/// plane.
pub(super) const fn kept_rows(shapes: &[Shape]) -> usize {
    shapes[0].units_high * shapes.len()
}

/// The rows of units that one thread takes at a time, on up to `threads` of
/// them.
pub(super) fn band(shapes: &[Shape], threads: usize) -> usize {
    if threads < 2 {
        return shapes[0].units_high;
    }
    let blocks = shapes.iter().map(Shape::unit_row).sum();
    BAND_BLOCKS.div_ceil(blocks)
}

/// Chooses the levels of a picture that has been counted.
struct Weighing<'a> {
    deringing: bool,
    /// For each component.
    codes: Vec<[Codes; 2]>,
    levels: &'a [Levels],
    shapes: Vec<Shape>,
    subsampling: Subsampling,
}

impl Weighing<'_> {
    /// `samples` are those that were kept, if `picture` is not there.
    fn run(
        &self,
        threads: usize,
        planes: &mut [Plane],
        picture: Option<Whole<'_>>,
        samples: Option<Vec<Vec<u8>>>,
    ) -> Result<(), EncodeError> {
        let band = band(&self.shapes, threads);
        let mut samples = samples.unwrap_or_default();
        let mut kept = samples.chunks_mut(band * self.shapes.len());
        let mut places: Vec<_> = planes.iter_mut().map(|plane| plane.places(band)).collect();
        let units_high = self.shapes[0].units_high;
        let mut results: Vec<_> = (0..units_high.div_ceil(band)).map(|_| Ok(())).collect();
        let mut work = Vec::with_capacity(results.len());
        for (number, result) in results.iter_mut().enumerate() {
            let places: Vec<Places<'_>> = places.iter_mut().filter_map(Iterator::next).collect();
            work.push((number * band, places, kept.next(), result));
        }
        parallel::each(threads, work, |(first, places, kept, result)| {
            *result = self.band(first, places, picture, kept);
        });
        results.into_iter().collect()
    }

    /// The rows of units from `first` on, as many as there are places for.
    fn band(
        &self,
        first: usize,
        mut places: Vec<Places<'_>>,
        picture: Option<Whole<'_>>,
        mut kept: Option<&mut [Vec<u8>]>,
    ) -> Result<(), EncodeError> {
        let mut units = Units::new(&self.shapes, self.subsampling, first, picture.is_some())?;
        let mut trellises: Vec<_> = self
            .levels
            .iter()
            .zip(&self.codes)
            .map(|(levels, [dc, ac])| Trellis::new(&levels.quantizer, dc, ac))
            .collect();
        let mut packed = Vec::new();
        for unit in 0..places[0].units() {
            if let Some(picture) = picture {
                units.read(picture);
            }
            for (number, component) in units.components.iter_mut().enumerate() {
                let kept = kept.as_deref_mut().unwrap_or_default();
                if let Some(samples) = kept.get_mut(unit * self.shapes.len() + number) {
                    component.samples = std::mem::take(samples);
                    component.filled = component.shape.rows_in(first + unit);
                }
                let quantizer = &self.levels[number].quantizer;
                component.transform(quantizer, false, self.deringing);
                component.weigh(&mut trellises[number]);
                component.fill_units();
                places[number].put(unit, &component.blocks, &mut packed)?;
            }
        }
        Ok(())
    }
}
