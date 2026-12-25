//! From the samples of a decoded MCU row to rows of output: the edges are
//! extended, chroma is upsampled, and the colours are converted, a row or a
//! pair of rows at a time.
//!
//! Upsampling downwards reads the row above and the row below a row. The
//! lowest rows of an MCU row therefore wait for the next one: each component
//! keeps its last rows of samples in `Components::carry` until then.

use crate::JpegDecoder;
use crate::alloc_util::try_resize_preserving;
use crate::bytestream::ZByteReaderTrait;
use crate::color_convert::ColorConvertRowPtr;
#[cfg(any(target_arch = "aarch64", target_arch = "x86", target_arch = "x86_64"))]
use crate::color_convert::PairFn;
use crate::colorspace::ColorSpace;
use crate::components::{Components, SampleRatios};
use crate::decoder::{ColorConvert16Ptr, MAX_COMPONENTS};
use crate::errors::DecodeErrors;
use crate::options::DecoderOptions;
use crate::sink::RowSink;
use crate::worker::color_convert;

const MISSING: DecodeErrors = DecodeErrors::FormatStatic("Missing samples");

/// Which MCU row's samples are in the components' buffers.
#[derive(Clone, Copy)]
pub(crate) struct McuRow {
    /// Its index, from the top of the image.
    pub(crate) index: usize,
    /// How many the image has.
    pub(crate) count: usize,
}

/// The rows to make.
#[derive(Clone, Copy)]
enum Part {
    /// Those that an MCU row finishes.
    Row { first: bool, last: bool },
    /// Those that wait for the next MCU row, which will not come: the last
    /// row of samples is its own neighbour.
    Waiting,
}

/// The size of the rows to make.
#[derive(Clone, Copy)]
struct Shape {
    width: usize,
    /// Samples converted a row, of which the first `width` are output.
    padded_width: usize,
    row_bytes: usize,
}

/// Where rows are written.
pub(crate) enum RowsOut<'s, 'a> {
    /// Into a buffer, a row every `stride` bytes from byte `at` on.
    Buffer {
        pixels: &'s mut [u8],
        stride: usize,
        at: usize,
    },
    /// Into the sink's window, and from there at once to its callback.
    Sink(&'s mut RowSink<'a>),
}

impl RowsOut<'_, '_> {
    /// Has `write` fill the next row of `row_bytes` bytes, and the one after
    /// it as well if `pair` says so and there is room. Returns whether there
    /// was room for any.
    fn write(
        &mut self,
        pair: bool,
        row_bytes: usize,
        write: impl FnOnce(&mut [u8], Option<&mut [u8]>) -> Result<(), DecodeErrors>,
    ) -> Result<bool, DecodeErrors> {
        match self {
            RowsOut::Buffer { pixels, stride, at } => {
                let rest = pixels.get_mut(*at..).unwrap_or_default();
                if rest.len() < *stride {
                    return Ok(false);
                }
                let (row, rest) = rest.split_at_mut(*stride);
                let second = (pair && rest.len() >= *stride).then(|| &mut rest[..row_bytes]);
                *at += *stride * (1 + usize::from(second.is_some()));
                write(&mut row[..row_bytes], second)?;
            }
            RowsOut::Sink(sink) => {
                let rows = sink.rows_left.min(1 + usize::from(pair));
                if rows == 0 || row_bytes == 0 {
                    return Ok(false);
                }
                let (row, rest) = sink.window(rows)?.split_at_mut(row_bytes);
                write(row, (rows == 2).then_some(rest))?;
                sink.emit(rows)?;
            }
        }
        Ok(true)
    }
}

/// The rows of samples of one component that are at hand: those of the MCU
/// row, and with negative numbers those kept from the one before it.
#[derive(Clone, Copy)]
struct Source<'a> {
    samples: &'a [u8],
    carry: &'a [u8],
    stride: usize,
    /// Rows in `samples`.
    rows: isize,
    part: Part,
}

impl<'a> Source<'a> {
    fn new(component: &'a Components, part: Part) -> Source<'a> {
        let stride = component.width_stride.max(1);
        Source {
            samples: &component.raw_coeff,
            carry: &component.carry,
            stride,
            rows: (component.raw_coeff.len() / stride) as isize,
            part,
        }
    }

    fn row(&self, row: isize) -> Result<&'a [u8], DecodeErrors> {
        let (from, row) = if row < 0 {
            let rows = (self.carry.len() / self.stride) as isize;
            (self.carry, rows + row)
        } else {
            (self.samples, row)
        };
        usize::try_from(row)
            .ok()
            .and_then(|row| from.get(row * self.stride..(row + 1) * self.stride))
            .ok_or(MISSING)
    }

    /// The numbers of the rows above and below `row`. The first and the last
    /// row of the image are their own neighbours.
    fn neighbours(&self, row: isize) -> (isize, isize) {
        let (first, last) = match self.part {
            Part::Row { first, last } => (first && row == 0, last && row + 1 == self.rows),
            Part::Waiting => (false, row == -1),
        };
        (row - isize::from(!first), row + isize::from(!last))
    }
}

/// The buffers in which one component's samples are widened and upsampled.
struct Lane<'a> {
    /// The rows of output resolution that `made` gives.
    out: &'a mut [i16],
    /// Three rows of samples: row `n` in place `n` modulo three.
    input: &'a mut [i16],
    /// Which row each place of `input` has.
    held: [Option<isize>; 3],
    /// The row of samples that `out` was made from.
    made: Option<isize>,
}

fn widen(to: &mut [i16], from: &[u8]) {
    for (to, from) in to.iter_mut().zip(from) {
        *to = i16::from(*from);
    }
}

/// Rows of `width_stride` samples that upsampling works in, and rows it makes.
fn lane_rows(ratio: SampleRatios) -> (usize, usize) {
    match ratio {
        SampleRatios::None => (0, 1),
        SampleRatios::V => (3, 2),
        SampleRatios::HV => (3, 4),
        SampleRatios::H => (1, 2),
        SampleRatios::Generic(h, _) => (1, h),
    }
}

impl Lane<'_> {
    /// Row `line` of those that the row `row` of samples gives.
    fn row(
        &mut self,
        component: &Components,
        source: &Source<'_>,
        row: isize,
        line: usize,
        shared: &mut [i16],
        padded_width: usize,
    ) -> Result<&[i16], DecodeErrors> {
        let stride = source.stride;
        let interpolated = matches!(component.sample_ratio, SampleRatios::V | SampleRatios::HV);
        if self.made != Some(row) {
            self.made = Some(row);
            match component.sample_ratio {
                SampleRatios::None => widen(self.out, source.row(row)?),
                SampleRatios::H | SampleRatios::Generic(..) => {
                    widen(self.input, source.row(row)?);
                    (component.up_sampler)(self.input, &[], &[], &mut [], self.out);
                }
                SampleRatios::V | SampleRatios::HV => {
                    let (above, below) = source.neighbours(row);
                    let place = |row: isize| row.rem_euclid(3) as usize;
                    for wanted in [above, row, below] {
                        let place = place(wanted);
                        if self.held[place] != Some(wanted) {
                            widen(
                                &mut self.input[place * stride..][..stride],
                                source.row(wanted)?,
                            );
                            self.held[place] = Some(wanted);
                        }
                    }
                    let input = |row| &self.input[place(row) * stride..][..stride];
                    (component.up_sampler)(
                        input(row),
                        input(above),
                        input(below),
                        shared,
                        self.out,
                    );
                }
            }
        }
        let start = if interpolated { line * padded_width } else { 0 };
        self.out.get(start..start + padded_width).ok_or(MISSING)
    }
}

/// Makes `scratch` at least `len` long.
fn grow(scratch: &mut Vec<i16>, len: usize) -> Result<&mut [i16], DecodeErrors> {
    if scratch.len() < len {
        try_resize_preserving(scratch, len, 0, "Could not allocate the row buffers")?;
    }
    Ok(&mut scratch[..len])
}

/// The samples of a component that the next MCU row needs of an image that is
/// interpolated downwards: the last group of rows, and above it the row that
/// interpolation reads.
pub(crate) fn seam_len(component: &Components) -> usize {
    let above = usize::from(is_interpolated_down(core::slice::from_ref(component)));
    (component.vertical_sample + above) * component.width_stride
}

/// What the lanes of `components` take, and the sums of two rows, which only
/// upsampling both ways needs.
fn lanes_len(components: &[Components]) -> (usize, usize) {
    let shared = components
        .iter()
        .filter(|c| c.sample_ratio == SampleRatios::HV)
        .map(|c| 2 * c.width_stride)
        .max()
        .unwrap_or(0);
    let lanes = components.iter().map(|component| {
        let (input, out) = lane_rows(component.sample_ratio);
        (input + out) * component.width_stride
    });
    (lanes.sum(), shared)
}

fn is_interpolated_down(components: &[Components]) -> bool {
    components
        .iter()
        .any(|c| matches!(c.sample_ratio, SampleRatios::HV | SampleRatios::V))
}

/// What of the frame and the options making rows takes, without the reader:
/// threads share it.
#[derive(Clone, Copy)]
pub(crate) struct RowMaker {
    options: DecoderOptions,
    h_max: usize,
    v_max: usize,
    height: usize,
    /// A DNL segment is still to state the height.
    expects_dnl: bool,
    coeff: usize,
    sample_ratio: SampleRatios,
    is_interleaved: bool,
    luma_from_all: bool,
    input_colorspace: ColorSpace,
    color_convert_16: ColorConvert16Ptr,
    color_convert_row: Option<ColorConvertRowPtr>,
}

impl<T: ZByteReaderTrait> JpegDecoder<T> {
    pub(crate) fn row_maker(&self) -> RowMaker {
        RowMaker {
            options: self.options,
            h_max: self.h_max,
            v_max: self.v_max,
            height: usize::from(self.info.height),
            expects_dnl: self.expects_dnl,
            coeff: self.coeff,
            sample_ratio: self.info.sample_ratio,
            is_interleaved: self.is_interleaved,
            luma_from_all: self.luma_from_all(),
            input_colorspace: self.input_colorspace,
            color_convert_16: self.color_convert_16,
            color_convert_row: self.color_convert_row,
        }
    }

    /// Writes the rows that the MCU row `at`, whose samples are in the
    /// components' buffers, finishes: into `pixels` from byte
    /// `pixels_written` on, a row every `output_stride` bytes, as far as
    /// there is room.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn post_process(
        &mut self,
        pixels: &mut [u8],
        output_stride: usize,
        at: McuRow,
        width: usize,
        padded_width: usize,
        pixels_written: &mut usize,
    ) -> Result<(), DecodeErrors> {
        self.extend_edges(at.index, width)?;
        let mut out = RowsOut::Buffer {
            pixels,
            stride: output_stride,
            at: *pixels_written,
        };
        self.finish_rows(&mut out, at, width, padded_width)?;
        if let RowsOut::Buffer { at, .. } = out {
            *pixels_written = at;
        }
        Ok(())
    }

    /// [`RowMaker::extend_edges`] on the components' buffers.
    pub(crate) fn extend_edges(&mut self, index: usize, width: usize) -> Result<(), DecodeErrors> {
        self.row_maker()
            .extend_edges(&mut self.components, index, width)
    }

    /// [`RowMaker::finish_rows`] on the components' buffers.
    pub(crate) fn finish_rows(
        &mut self,
        out: &mut RowsOut<'_, '_>,
        at: McuRow,
        width: usize,
        padded_width: usize,
    ) -> Result<(), DecodeErrors> {
        self.row_maker().finish_rows(
            &mut self.components,
            &mut self.upsampler_scratch,
            out,
            at,
            (width, padded_width),
        )
    }

    /// Hands `out` the rows that wait for an MCU row that will not come.
    #[cold]
    pub(crate) fn flush_delayed_rows(
        &mut self,
        out: &mut RowsOut<'_, '_>,
        width: usize,
        padded_width: usize,
    ) -> Result<(), DecodeErrors> {
        let maker = self.row_maker();
        if maker.rows_are_samples() || !is_interpolated_down(&self.components) {
            return Ok(());
        }
        let shape = maker.shape(out, width, padded_width)?;
        maker.convert_rows(
            &mut self.components,
            out,
            Part::Waiting,
            shape,
            &mut self.upsampler_scratch,
        )
    }
}

impl RowMaker {
    /// Whether the lowest rows of an MCU row wait for the next one.
    pub(crate) fn rows_wait(&self, components: &[Components]) -> bool {
        !self.rows_are_samples() && is_interpolated_down(components)
    }

    /// The rows of output that an MCU row gives.
    pub(crate) fn rows_per_mcu_row(&self) -> usize {
        if self.rows_are_samples() {
            self.sample_rows()
        } else {
            8 * self.v_max
        }
    }

    /// The samples of two bytes that making rows works in.
    pub(crate) fn scratch_len(
        &self,
        components: &[Components],
        (width, padded_width): (usize, usize),
    ) -> usize {
        if self.rows_are_samples() {
            return match self.samples_used(components) {
                (_, true) => 0,
                (used, false) => used * padded_width,
            };
        }
        #[cfg(any(target_arch = "aarch64", target_arch = "x86", target_arch = "x86_64"))]
        if self
            .pair_kernel(components, (width, padded_width))
            .is_some()
        {
            return 0;
        }
        let used = components.len().min(MAX_COMPONENTS);
        let (lanes, shared) = lanes_len(&components[..used]);
        lanes + shared
    }

    pub(crate) const fn v_max(&self) -> usize {
        self.v_max
    }

    fn sample_rows(&self) -> usize {
        match self.sample_ratio {
            SampleRatios::Generic(_, v) => 8 * v * self.coeff,
            _ => 8 * self.coeff,
        }
    }

    /// Repeats the last column and the last row of the image in the samples
    /// past them.
    pub(crate) fn extend_edges(
        &self,
        components: &mut [Components],
        index: usize,
        width: usize,
    ) -> Result<(), DecodeErrors> {
        if self.h_max == 0 || self.v_max == 0 {
            return Err(DecodeErrors::FormatStatic("Invalid component sampling"));
        }
        for component in components {
            if component.raw_coeff.is_empty() {
                continue;
            }
            let visible_width = (width * component.horizontal_sample).div_ceil(self.h_max);
            let visible_height = (self.height * component.vertical_sample).div_ceil(self.v_max);
            let stride = component.width_stride;
            if visible_width == 0
                || visible_width > stride
                || component.raw_coeff.len() % stride != 0
            {
                return Err(DecodeErrors::FormatStatic(
                    "Invalid component reconstruction dimensions",
                ));
            }
            let rows = component.raw_coeff.len() / stride;
            // DNL leaves the height unknown, but horizontal edges are already known.
            let valid_rows = if self.expects_dnl {
                rows
            } else {
                visible_height.saturating_sub(index * rows).min(rows)
            };
            if valid_rows == 0 {
                continue;
            }
            if visible_width < stride {
                for row in component
                    .raw_coeff
                    .chunks_exact_mut(stride)
                    .take(valid_rows)
                {
                    let edge = row[visible_width - 1];
                    row[visible_width..].fill(edge);
                }
            }
            for row in valid_rows..rows {
                component
                    .raw_coeff
                    .copy_within((valid_rows - 1) * stride..valid_rows * stride, row * stride);
            }
        }
        Ok(())
    }

    /// Hands `out` the rows that the MCU row `at` finishes, and keeps the
    /// samples that the next one needs. The samples have their edges.
    pub(crate) fn finish_rows(
        &self,
        components: &mut [Components],
        scratch: &mut Vec<i16>,
        out: &mut RowsOut<'_, '_>,
        at: McuRow,
        (width, padded_width): (usize, usize),
    ) -> Result<(), DecodeErrors> {
        let last = at.index + 1 >= at.count;
        let shape = self.shape(out, width, padded_width)?;
        if self.rows_are_samples() {
            self.convert_samples(components, out, shape, scratch)?;
        } else {
            let part = Part::Row {
                first: at.index == 0,
                last,
            };
            self.convert_rows(components, out, part, shape, scratch)?;
        }
        if !last && self.rows_wait(components) {
            for component in components.iter_mut().filter(|c| c.needed) {
                let Components {
                    raw_coeff, carry, ..
                } = component;
                let start = raw_coeff.len().checked_sub(carry.len()).ok_or(MISSING)?;
                carry.copy_from_slice(&raw_coeff[start..]);
            }
        }
        Ok(())
    }

    fn shape(
        &self,
        out: &RowsOut<'_, '_>,
        width: usize,
        padded_width: usize,
    ) -> Result<Shape, DecodeErrors> {
        let row_bytes = width
            .checked_mul(self.options.jpeg_get_out_colorspace().num_components())
            .ok_or(DecodeErrors::FormatStatic("output row size overflow"))?;
        let stride = match out {
            RowsOut::Buffer { stride, .. } => *stride,
            RowsOut::Sink(sink) => sink.row_bytes,
        };
        if stride < row_bytes || padded_width < width {
            return Err(DecodeErrors::FormatStatic(
                "output stride is smaller than the converted row width",
            ));
        }
        Ok(Shape {
            width,
            padded_width,
            row_bytes,
        })
    }

    /// Each row of samples gives a row of output: no component is
    /// subsampled, or only the first one is output.
    fn rows_are_samples(&self) -> bool {
        !self.is_interleaved
            || (self.options.jpeg_get_out_colorspace() == ColorSpace::Luma && !self.luma_from_all)
    }

    /// The components that [`convert_samples`](Self::convert_samples) reads,
    /// and whether their samples are the output.
    fn samples_used(&self, components: &[Components]) -> (usize, bool) {
        let output = self.options.jpeg_get_out_colorspace();
        let used = if output == ColorSpace::Luma && !self.luma_from_all {
            1
        } else {
            components.len().min(MAX_COMPONENTS)
        };
        let plain = used == 1
            && output == ColorSpace::Luma
            && matches!(self.input_colorspace, ColorSpace::YCbCr | ColorSpace::Luma);
        (used, plain)
    }

    /// The rows of an image without subsampling, or of its first component.
    fn convert_samples(
        &self,
        components: &[Components],
        out: &mut RowsOut<'_, '_>,
        shape: Shape,
        scratch: &mut Vec<i16>,
    ) -> Result<(), DecodeErrors> {
        let count = self.sample_rows();
        let (used, plain) = self.samples_used(components);
        let padded_width = shape.padded_width;
        let samples = |component: usize, row: usize| {
            components[component]
                .raw_coeff
                .get(row * padded_width..(row + 1) * padded_width)
                .ok_or(MISSING)
        };
        let wide = grow(scratch, if plain { 0 } else { used * padded_width })?;
        for row in 0..count {
            let room = out.write(false, shape.row_bytes, |to, _| {
                if plain {
                    to.copy_from_slice(&samples(0, row)?[..shape.width]);
                    return Ok(());
                }
                let mut rows: [&[i16]; MAX_COMPONENTS] = [&[]; MAX_COMPONENTS];
                for ((component, to), wide) in rows
                    .iter_mut()
                    .take(used)
                    .enumerate()
                    .zip(wide.chunks_exact_mut(padded_width))
                {
                    widen(wide, samples(component, row)?);
                    *to = wide;
                }
                self.convert(&rows, to, shape)
            })?;
            if !room {
                break;
            }
        }
        Ok(())
    }

    fn convert(
        &self,
        rows: &[&[i16]; MAX_COMPONENTS],
        to: &mut [u8],
        shape: Shape,
    ) -> Result<(), DecodeErrors> {
        color_convert(
            rows,
            self.color_convert_16,
            self.color_convert_row,
            self.input_colorspace,
            self.options.jpeg_get_out_colorspace(),
            to,
            shape.width,
            shape.padded_width,
        )
    }

    /// The rows of an image with subsampled components.
    ///
    /// They come in groups of `v_max`, eight an MCU row, that no row of
    /// samples crosses.
    fn convert_rows(
        &self,
        components: &mut [Components],
        out: &mut RowsOut<'_, '_>,
        part: Part,
        shape: Shape,
        scratch: &mut Vec<i16>,
    ) -> Result<(), DecodeErrors> {
        let down = is_interpolated_down(components);
        if down {
            for component in components.iter_mut().filter(|c| c.needed) {
                let len = seam_len(component);
                if component.carry.len() != len {
                    try_resize_preserving(
                        &mut component.carry,
                        len,
                        128,
                        "Could not allocate the rows kept for upsampling",
                    )?;
                }
            }
        }
        // The last group of an MCU row waits for the next one.
        let groups = match part {
            Part::Row { first, last } if down => -isize::from(!first)..if last { 8 } else { 7 },
            Part::Row { .. } => 0..8,
            Part::Waiting => -1..0,
        };

        #[cfg(any(target_arch = "aarch64", target_arch = "x86", target_arch = "x86_64"))]
        if let Some(convert) = self.pair_kernel(components, (shape.width, shape.padded_width)) {
            let [luma, cb, cr] = core::array::from_fn(|c| Source::new(&components[c], part));
            for group in groups {
                let room = out.write(true, shape.row_bytes, |top, bottom| {
                    let (above, below) = cb.neighbours(group);
                    convert(
                        luma.row(group * 2)?,
                        luma.row(group * 2 + 1)?,
                        [cb.row(group)?, cb.row(above)?, cb.row(below)?],
                        [cr.row(group)?, cr.row(above)?, cr.row(below)?],
                        top,
                        bottom,
                        shape.width,
                    );
                    Ok(())
                })?;
                if !room {
                    break;
                }
            }
            return Ok(());
        }

        let padded_width = shape.padded_width;
        let used = components.len().min(MAX_COMPONENTS);
        let components = &components[..used];
        let (lanes_len, shared_len) = lanes_len(components);
        let (shared, mut rest) = grow(scratch, shared_len + lanes_len)?.split_at_mut(shared_len);
        let mut lanes: [Lane<'_>; MAX_COMPONENTS] = core::array::from_fn(|index| {
            let (input, out) = components.get(index).map_or((0, 0), |component| {
                let (input, out) = lane_rows(component.sample_ratio);
                (input * component.width_stride, out * component.width_stride)
            });
            let (input, after) = core::mem::take(&mut rest).split_at_mut(input);
            let (out, after) = after.split_at_mut(out);
            rest = after;
            Lane {
                out,
                input,
                held: [None; 3],
                made: None,
            }
        });
        'groups: for group in groups {
            for line in 0..self.v_max {
                let room = out.write(false, shape.row_bytes, |to, _| {
                    let mut rows: [&[i16]; MAX_COMPONENTS] = [&[]; MAX_COMPONENTS];
                    for ((component, lane), to) in
                        components.iter().zip(&mut lanes).zip(rows.iter_mut())
                    {
                        // How many rows of output each row of samples gives.
                        let each = (self.v_max / component.vertical_sample).max(1);
                        let row =
                            group * component.vertical_sample as isize + (line / each) as isize;
                        *to = lane.row(
                            component,
                            &Source::new(component, part),
                            row,
                            line % each,
                            shared,
                            padded_width,
                        )?;
                    }
                    self.convert(&rows, to, shape)
                })?;
                if !room {
                    break 'groups;
                }
            }
        }
        Ok(())
    }

    /// The kernel that upsamples and converts two rows of this image at once.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86", target_arch = "x86_64"))]
    fn pair_kernel(
        &self,
        components: &[Components],
        (width, padded_width): (usize, usize),
    ) -> Option<PairFn> {
        use crate::color_convert::ycbcr_h1v2_pair;

        #[cfg(target_arch = "aarch64")]
        let vector = self.options.use_neon();
        #[cfg(not(target_arch = "aarch64"))]
        let vector = self.options.use_sse2();
        let [luma, cb, cr] = components else {
            return None;
        };
        let ratios = [luma, cb, cr].map(|c| c.sample_ratio);
        if !vector
            || self.input_colorspace != ColorSpace::YCbCr
            || self.v_max != 2
            || luma.width_stride != padded_width
        {
            return None;
        }
        let output = self.options.jpeg_get_out_colorspace();
        if ratios == [SampleRatios::None, SampleRatios::V, SampleRatios::V]
            && width >= 16
            && self.h_max == 1
            && cb.width_stride == padded_width
            && cr.width_stride == padded_width
        {
            return match output {
                ColorSpace::RGB => Some(ycbcr_h1v2_pair::<3, false>),
                ColorSpace::BGR => Some(ycbcr_h1v2_pair::<3, true>),
                ColorSpace::RGBA => Some(ycbcr_h1v2_pair::<4, false>),
                ColorSpace::BGRA => Some(ycbcr_h1v2_pair::<4, true>),
                _ => None,
            };
        }
        #[cfg(target_arch = "aarch64")]
        if ratios == [SampleRatios::None, SampleRatios::HV, SampleRatios::HV]
            && width >= 32
            && width == padded_width
            && width.is_multiple_of(16)
            && self.h_max == 2
            && cb.width_stride == padded_width / 2
            && cr.width_stride == padded_width / 2
        {
            use crate::color_convert::ycbcr_h2v2_pair;
            return match output {
                ColorSpace::RGB => Some(ycbcr_h2v2_pair::<3, false>),
                ColorSpace::BGR => Some(ycbcr_h2v2_pair::<3, true>),
                ColorSpace::RGBA => Some(ycbcr_h2v2_pair::<4, false>),
                ColorSpace::BGRA => Some(ycbcr_h2v2_pair::<4, true>),
                _ => None,
            };
        }
        None
    }
}
