/*
 * Copyright (c) 2026.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! Reduced-IDCT decoding with coded and decoded geometry kept separate.

use crate::bytestream::ZByteReaderTrait;

use crate::JpegDecoder;
use crate::alloc_util::{check_array_layout, try_push, try_vec_filled, try_vec_with_capacity};
use crate::colorspace::ColorSpace;
use crate::decoder::{IDCTPtr, MAX_COMPONENTS, McuDecodeOutput};
use crate::errors::DecodeErrors;
use crate::idct::scalar::{
    idct_scaled_1x1, idct_scaled_2x2, idct_scaled_2x2_sparse, idct_scaled_3x3, idct_scaled_4x4,
    idct_scaled_4x4_sparse, idct_scaled_5x5, idct_scaled_6x6, idct_scaled_7x7, idct_scaled_10x10,
    idct_scaled_12x12, idct_scaled_14x14, idct_scaled_dc,
};
use crate::plan::{Emit, PlanFrame};
use crate::sink::{PlaneFn, PlaneRows, RowFn, flow};
use crate::worker::color_convert;

use crate::JpegScale;

pub(crate) struct ScaledDecodeState {
    scale: JpegScale,
    output: ScaledOutput,
    complete: bool,
}

impl<T: ZByteReaderTrait> JpegDecoder<T> {
    /// Reduced width and height, each rounded up from the coded dimensions.
    ///
    /// Returns `None` if headers or nonzero dimensions are unavailable at
    /// scan start, including images whose height is declared after SOS.
    /// This does not select an output mode or change coded metadata.
    #[must_use]
    pub fn scaled_dimensions(&self, scale: JpegScale) -> Option<(usize, usize)> {
        if !self.headers_decoded
            || self.info.width == 0
            || self.info.height == 0
            || self.scan_starts_with_unknown_height()
        {
            return None;
        }
        Some((
            (usize::from(self.info.width) * scale.numerator()).div_ceil(scale.denominator()),
            (usize::from(self.info.height) * scale.numerator()).div_ceil(scale.denominator()),
        ))
    }

    /// Required packed reduced-output bytes for the current output colorspace.
    ///
    /// Returns `None` until dimensions are known, or if the size overflows.
    #[must_use]
    pub fn scaled_output_buffer_size(&self, scale: JpegScale) -> Option<usize> {
        let (width, height) = self.scaled_dimensions(scale)?;
        width
            .checked_mul(height)?
            .checked_mul(self.options.jpeg_get_out_colorspace().num_components())
    }

    /// Decode a complete reduced frame into packed pixels.
    ///
    /// A short buffer is rejected before decoding. Bytes beyond
    /// [`Self::scaled_output_buffer_size`] are untouched. The rows are written
    /// as they are decoded, and about two MCU rows of reduced samples are held.
    ///
    /// For input that grows, enable [`Self::set_incremental_mode`] and retry
    /// with the same scale: reduced planes and entropy checkpoints survive
    /// recoverable scan EOF, without publishing partial pixels. The samples of
    /// the whole reduced image are held then, and successful calls with the
    /// same scale copy them without decoding the input again.
    ///
    /// Changing scale, changing options, or switching between scaled and
    /// full-size/raw/scanline output discards the previous output sequence and
    /// replays from scan start. The explicit ratio takes precedence over the
    /// scale in `DecoderOptions` for this call only. Coded metadata is unchanged.
    /// This API does not publish packed progress or progressive previews.
    pub fn decode_scaled_into(
        &mut self,
        scale: JpegScale,
        output: &mut [u8],
    ) -> Result<(), DecodeErrors> {
        self.pixels_decoded = 0;
        self.progressive_displayed_scans = 0;
        self.decode_headers()?;
        let length = self
            .scaled_output_buffer_size(scale)
            .ok_or(Self::SCALED_OUTPUT_SIZE_ERROR)?;
        if output.len() < length {
            return Err(DecodeErrors::TooSmallOutput(length, output.len()));
        }
        self.abort_raw_pull_sequence();
        self.abort_scanline_sequence();
        if !self.incremental_mode() {
            self.scaled_output = None;
            self.clear_scan_checkpoints();
            let result = self.decode_scaled_output(
                scale,
                Held::Rows { waiting: false },
                ScaledSink::Buffer(&mut output[..length]),
            );
            self.pixels_decoded = 0;
            self.progressive_displayed_scans = 0;
            return result;
        }
        let mut state = match self.scaled_output.take() {
            Some(state) if state.scale == scale => state,
            _ => {
                self.clear_scan_checkpoints();
                Box::new(ScaledDecodeState {
                    scale,
                    output: ScaledOutput::new(self, scale, Held::Image)?,
                    complete: false,
                })
            }
        };
        let result = (|| {
            if !state.complete {
                self.prepare_for_scan_decode()?;
                self.decode_mcu_output_with_success_cleanup(&mut McuDecodeOutput::Scaled(
                    &mut state.output,
                    None,
                ))?;
                state.complete = true;
            }
            state.output.next_row = 0;
            let height = state.output.shape.height;
            let mut sink = ScaledSink::Buffer(&mut output[..length]);
            state.output.output_rows(self, &mut sink, height)
        })();
        self.pixels_decoded = 0;
        self.progressive_displayed_scans = 0;
        self.scaled_output = Some(state);
        result
    }

    /// The rows of a decode at a reduced size, as they are decoded.
    pub(crate) fn decode_scaled_rows(
        &mut self,
        scale: JpegScale,
        each_row: &mut RowFn<'_>,
    ) -> Result<(), DecodeErrors> {
        let size = self
            .scaled_output_buffer_size(scale)
            .ok_or(Self::SCALED_OUTPUT_SIZE_ERROR)?;
        let held = Held::Rows {
            waiting: self.refusing,
        };
        let mut each_row = |row: &[u8]| each_row(row);
        self.decode_scaled_output(scale, held, ScaledSink::Rows(&mut each_row))?;
        self.pixels_decoded = size;
        Ok(())
    }

    /// [`decode_planes`](Self::decode_planes) at a reduced size.
    pub(crate) fn decode_scaled_planes(
        &mut self,
        scale: JpegScale,
        each: &mut PlaneFn<'_>,
    ) -> Result<(), DecodeErrors> {
        self.guarded(|decoder| {
            decoder.prepare_streamed()?;
            let mut each = |rows: PlaneRows<'_>| each(rows);
            decoder.decode_scaled_output(scale, Held::Planes, ScaledSink::Planes(&mut each))
        })
    }

    fn decode_scaled_output(
        &mut self,
        scale: JpegScale,
        held: Held,
        sink: ScaledSink<'_>,
    ) -> Result<(), DecodeErrors> {
        if self.scaled_dimensions(scale).is_none() {
            return Err(Self::SCALED_OUTPUT_SIZE_ERROR);
        }
        self.prepare_for_scan_decode()?;
        let mut output = ScaledOutput::new(self, scale, held)?;
        self.decode_mcu_output_with_success_cleanup(&mut McuDecodeOutput::Scaled(
            &mut output,
            Some(sink),
        ))
    }

    pub(crate) const SCALED_OUTPUT_SIZE_ERROR: DecodeErrors =
        DecodeErrors::FormatStatic("scaled output size overflow or unknown image dimensions");

    pub(crate) fn abort_scaled_sequence(&mut self) {
        if self.scaled_output.take().is_some() {
            self.clear_scan_checkpoints();
        }
    }
}

/// The samples across and down that the transform makes of a block with these
/// sampling factors, where it makes `minimum` of one with the largest factors.
///
/// It is the choice of libjpeg-turbo: at half size the chroma of a 4:2:0 image
/// is transformed at full size and its luma at half, and nothing is left to
/// upsample.
pub(crate) const fn scaled_block_size(
    minimum: usize,
    (h_max, v_max): (usize, usize),
    (h, v): (usize, usize),
) -> usize {
    let mut size = minimum;
    while size < 8
        && (h_max * minimum).is_multiple_of(h * size * 2)
        && (v_max * minimum).is_multiple_of(v * size * 2)
    {
        size *= 2;
    }
    size
}

/// The bytes that a decode at a reduced size holds of samples, and of rows
/// being made.
pub(crate) fn scaled_bytes(
    frame: &PlanFrame,
    emit: Emit,
    scale: JpegScale,
) -> Option<(usize, usize)> {
    let output = emit.colorspace();
    let shape = ScaledShape::new(frame, output.unwrap_or(ColorSpace::RGB), scale)?;
    let held = match emit {
        Emit::Buffer(_) => Held::Rows { waiting: false },
        Emit::Rows { waiting, .. } => Held::Rows { waiting },
        Emit::Planes => Held::Planes,
    };
    let mut samples = 0_usize;
    let mut wide = 0_usize;
    for plane in shape.planes.iter().flatten() {
        if plane.wanted || held == Held::Planes {
            let len = plane.stride.checked_mul(plane.held_rows(&shape, held)?)?;
            samples = samples.checked_add(len)?;
            wide += 1;
        }
    }
    let rows = match output {
        Some(output) => shape
            .width
            .checked_mul(output.num_components())?
            .checked_add(shape.padded_width().checked_mul(wide * size_of::<i16>())?)?
            .checked_add(frame.rgb_row(Some(output), shape.width)?)?,
        None => 0,
    };
    Some((samples, rows))
}

/// Where the output goes as it is decoded.
pub(crate) enum ScaledSink<'a> {
    /// Into a buffer for the whole image.
    Buffer(&'a mut [u8]),
    Rows(&'a mut RowFn<'a>),
    Planes(&'a mut PlaneFn<'a>),
}

/// How much of the samples to hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    /// All, for a decode that is taken up again.
    Image,
    /// An MCU row, and the row above it, which upsampling reads. With
    /// `waiting` the MCU row before as well: truncated images are refused, and
    /// its rows go out once the next one has decoded.
    Rows { waiting: bool },
    /// An MCU row of every component, whatever the output colour space.
    Planes,
}

/// The sizes of a reduced image.
#[derive(Clone, Copy)]
struct ScaledShape {
    width: usize,
    height: usize,
    /// MCU rows in the image.
    mcu_rows: usize,
    /// Rows of output that an MCU row gives.
    rows_each: usize,
    /// Upsampling reads the rows of samples above and below.
    interpolated_down: bool,
    planes: [Option<PlaneShape>; MAX_COMPONENTS],
}

/// The sizes of a component of a reduced image.
#[derive(Clone, Copy)]
struct PlaneShape {
    width: usize,
    height: usize,
    stride: usize,
    /// Rows of samples in an MCU row.
    rows_each: usize,
    block_size: usize,
    horizontal_expand: usize,
    vertical_expand: usize,
    fancy: bool,
    /// The output colour space needs it.
    wanted: bool,
}

impl ScaledShape {
    /// `None` for sizes that overflow.
    fn new(frame: &PlanFrame, output: ColorSpace, scale: JpegScale) -> Option<Self> {
        let reduced = |side: usize| (side * scale.numerator()).div_ceil(scale.denominator());
        let (coded_width, coded_height) = (frame.width, frame.height);
        let (width, height) = (reduced(coded_width), reduced(coded_height));
        let minimum = 8 * scale.numerator() / scale.denominator();
        let factors = frame.factors().iter().copied();
        let (h_max, v_max) = frame.largest();
        let (_, mcu_rows) = frame.mcus();
        // As `JpegDecoder::luma_from_all`, before the decode is set up.
        let first_alone = output == ColorSpace::Luma
            && frame.factors().len() != 4
            && !frame.luma_from_all(output);
        let mut planes = [None; MAX_COMPONENTS];
        for (index, ((h, v), shape)) in factors.zip(&mut planes).enumerate() {
            let block_size = scaled_block_size(minimum, (h_max, v_max), (h, v));
            *shape = Some(PlaneShape {
                width: (coded_width * h * block_size).div_ceil(h_max * 8),
                height: (coded_height * v * block_size).div_ceil(v_max * 8),
                stride: coded_width
                    .div_ceil(h_max * 8)
                    .checked_mul(h)?
                    .checked_mul(block_size)?,
                rows_each: v * block_size,
                block_size,
                horizontal_expand: h_max * minimum / (h * block_size),
                vertical_expand: v_max * minimum / (v * block_size),
                fancy: minimum > 1,
                wanted: index == 0 || !first_alone,
            });
        }
        Some(Self {
            width,
            height,
            mcu_rows,
            rows_each: v_max * minimum,
            interpolated_down: planes
                .iter()
                .flatten()
                .any(|plane| plane.fancy && plane.vertical_expand == 2),
            planes,
        })
    }

    fn padded_width(&self) -> usize {
        self.width.div_ceil(16) * 16
    }

    /// The rows of output that the first `mcu_rows` MCU rows finish.
    fn finished_rows(&self, mcu_rows: usize) -> usize {
        if mcu_rows >= self.mcu_rows {
            self.height
        } else {
            // The last row of an MCU row is made with the next one.
            (mcu_rows * self.rows_each)
                .saturating_sub(usize::from(self.interpolated_down))
                .min(self.height)
        }
    }
}

impl PlaneShape {
    /// Rows of samples to hold.
    fn held_rows(&self, shape: &ScaledShape, held: Held) -> Option<usize> {
        match held {
            Held::Image => shape.mcu_rows.checked_mul(self.rows_each),
            Held::Rows { waiting } => Some(1 + self.rows_each * (1 + usize::from(waiting))),
            Held::Planes => Some(self.rows_each),
        }
    }
}

pub(crate) struct ScaledOutput {
    shape: ScaledShape,
    held: Held,
    planes: Vec<ScaledPlane>,
    /// MCU rows decoded, of an output that leaves as it is decoded.
    decoded: usize,
    /// Rows of output made.
    next_row: usize,
    /// A row of each component at the output size.
    wide: [Vec<i16>; MAX_COMPONENTS],
    /// A row of output.
    window: Vec<u8>,
}

enum ScaledTransform {
    Dc1x1,
    Quarter,
    Half,
    Basis(IDCTPtr),
    Full8x8 {
        dc: IDCTPtr,
        sparse: IDCTPtr,
        full: IDCTPtr,
    },
}

struct ScaledPlane {
    shape: PlaneShape,
    transform: ScaledTransform,
    /// The row of the component that `samples` starts with. In front of the
    /// first one there may be room that is not used.
    first: isize,
    /// Samples to hold, or 0 for a component that the output does not need.
    len: usize,
    samples: Vec<u8>,
}

fn scaled_plane_sample_count(stride: usize, rows: usize) -> Result<usize, DecodeErrors> {
    let length = stride
        .checked_mul(rows)
        .ok_or(DecodeErrors::FormatStatic("scaled component size overflow"))?;
    check_array_layout::<u8>(length, "scaled component size overflow")?;
    Ok(length)
}

impl ScaledOutput {
    fn new<T: ZByteReaderTrait>(
        decoder: &JpegDecoder<T>,
        scale: JpegScale,
        held: Held,
    ) -> Result<Self, DecodeErrors> {
        const TOO_LARGE: DecodeErrors =
            DecodeErrors::FormatStatic("scaled component size overflow");
        let shape = decoder
            .scaled_dimensions(scale)
            .and_then(|_| decoder.plan_frame())
            .and_then(|frame| {
                ScaledShape::new(&frame, decoder.options.jpeg_get_out_colorspace(), scale)
            })
            .ok_or(DecodeErrors::FormatStatic(
                "scaled decoding requires known image dimensions",
            ))?;
        let mut planes = try_vec_with_capacity(
            decoder.components.len(),
            "Could not allocate scaled component list",
        )?;
        for plane in shape.planes.iter().flatten() {
            let transform = match plane.block_size {
                1 => ScaledTransform::Dc1x1,
                2 => ScaledTransform::Quarter,
                3 => ScaledTransform::Basis(idct_scaled_3x3),
                4 => ScaledTransform::Half,
                5 => ScaledTransform::Basis(idct_scaled_5x5),
                6 => ScaledTransform::Basis(idct_scaled_6x6),
                7 => ScaledTransform::Basis(idct_scaled_7x7),
                8 => ScaledTransform::Full8x8 {
                    dc: decoder.idct_1x1_func,
                    sparse: decoder.idct_4x4_func,
                    full: decoder.idct_func,
                },
                10 => ScaledTransform::Basis(idct_scaled_10x10),
                12 => ScaledTransform::Basis(idct_scaled_12x12),
                14 => ScaledTransform::Basis(idct_scaled_14x14),
                _ => unreachable!(),
            };
            let rows = if plane.wanted || held == Held::Planes {
                plane.held_rows(&shape, held).ok_or(TOO_LARGE)?
            } else {
                0
            };
            try_push(
                &mut planes,
                ScaledPlane {
                    shape: *plane,
                    transform,
                    first: match held {
                        Held::Image | Held::Planes => 0,
                        Held::Rows { .. } => plane.rows_each as isize - rows as isize,
                    },
                    len: scaled_plane_sample_count(plane.stride, rows)?,
                    samples: Vec::new(),
                },
                "Could not allocate scaled component list",
            )?;
        }
        Ok(Self {
            shape,
            held,
            planes,
            decoded: 0,
            next_row: 0,
            wide: core::array::from_fn(|_| Vec::new()),
            window: Vec::new(),
        })
    }

    /// Every component is wanted, whatever the output colour space.
    pub(crate) fn wants_planes(&self) -> bool {
        self.held == Held::Planes
    }

    /// Make room for the samples, once blocks are about to be transformed:
    /// before that a decode may need its memory for other things.
    pub(crate) fn make_room(&mut self) -> Result<(), DecodeErrors> {
        for plane in &mut self.planes {
            if plane.samples.len() != plane.len {
                plane.samples =
                    try_vec_filled(plane.len, 128, "Could not allocate scaled component buffer")?;
            }
        }
        Ok(())
    }

    /// An MCU row was decoded: output the rows that are ready, and make room
    /// for the next one.
    pub(crate) fn mcu_row_decoded<T: ZByteReaderTrait>(
        &mut self,
        decoder: &JpegDecoder<T>,
        sink: Option<&mut ScaledSink<'_>>,
    ) -> Result<(), DecodeErrors> {
        let Some(sink) = sink else { return Ok(()) };
        if self.held == Held::Image || self.decoded >= self.shape.mcu_rows {
            return Ok(());
        }
        self.decoded += 1;
        let ready = self.decoded - usize::from(self.held == Held::Rows { waiting: true });
        self.output_rows(decoder, sink, self.shape.finished_rows(ready))?;
        for plane in &mut self.planes {
            let stride = plane.shape.stride;
            let rows = plane.shape.rows_each;
            let Some(kept) = plane.samples.len().checked_sub(rows * stride) else {
                continue;
            };
            plane.samples.copy_within(rows * stride.., 0);
            // What the data leaves out is mid grey.
            plane.samples[kept..].fill(128);
            plane.first += rows as isize;
        }
        Ok(())
    }

    /// The decode has succeeded: output the rest. What the data did not reach
    /// is mid grey.
    pub(crate) fn finish<T: ZByteReaderTrait>(
        &mut self,
        decoder: &JpegDecoder<T>,
        mut sink: Option<&mut ScaledSink<'_>>,
    ) -> Result<(), DecodeErrors> {
        if self.held == Held::Image {
            return Ok(());
        }
        self.make_room()?;
        while self.decoded < self.shape.mcu_rows {
            self.mcu_row_decoded(decoder, sink.as_deref_mut())?;
        }
        match sink {
            Some(sink) if self.held != Held::Planes => {
                self.output_rows(decoder, sink, self.shape.height)
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn write_block(
        &mut self,
        component: usize,
        x: usize,
        y: usize,
        coefficients: &mut [i32; 64],
        coefficient_count: u16,
    ) -> Result<(), DecodeErrors> {
        let Some(plane) = self.planes.get_mut(component) else {
            return Err(DecodeErrors::FormatStatic(
                "invalid scaled output component",
            ));
        };
        let (side, stride) = (plane.shape.block_size, plane.shape.stride);
        let held = plane.samples.len() / stride;
        // One above the first row that is held wraps to a row past all of them.
        let row = (y * side).wrapping_add_signed(plane.first.wrapping_neg());
        if x >= stride / side || row >= held || side > held - row {
            return Err(DecodeErrors::FormatStatic("scaled block outside component"));
        }
        let output = &mut plane.samples[row * stride + x * side..];
        match plane.transform {
            ScaledTransform::Dc1x1 => idct_scaled_1x1(coefficients, output, stride),
            ScaledTransform::Quarter => match coefficient_count {
                0 | 1 => idct_scaled_dc(coefficients, output, stride, 2, 32768, 13, 20),
                2..=10 => idct_scaled_2x2_sparse(coefficients, output, stride),
                _ => idct_scaled_2x2(coefficients, output, stride),
            },
            ScaledTransform::Half => match coefficient_count {
                0 | 1 => idct_scaled_dc(coefficients, output, stride, 4, 16384, 12, 19),
                2..=10 => idct_scaled_4x4_sparse(coefficients, output, stride),
                _ => idct_scaled_4x4(coefficients, output, stride),
            },
            ScaledTransform::Basis(full) => {
                if coefficient_count <= 1 {
                    idct_scaled_dc(coefficients, output, stride, side, 8192, 11, 18);
                } else {
                    full(coefficients, output, stride);
                }
            }
            ScaledTransform::Full8x8 { dc, sparse, full } => {
                if coefficient_count <= 1 {
                    dc(coefficients, output, stride);
                } else {
                    // Full-size chroma IDCTs may mutate their input. Keep the entropy
                    // decoder's sparse scratch coefficients intact on every backend.
                    let mut copy = *coefficients;
                    let transform = if coefficient_count <= 10 {
                        sparse
                    } else {
                        full
                    };
                    transform(&mut copy, output, stride);
                }
            }
        }
        Ok(())
    }

    /// Output the rows up to `end`, or the MCU row of samples if planes are
    /// wanted.
    fn output_rows<T: ZByteReaderTrait>(
        &mut self,
        decoder: &JpegDecoder<T>,
        sink: &mut ScaledSink<'_>,
        end: usize,
    ) -> Result<(), DecodeErrors> {
        if let ScaledSink::Planes(each) = sink {
            for (component, plane) in self.planes.iter().enumerate() {
                let (shape, first_row) = (&plane.shape, plane.first as usize);
                let rows = shape.rows_each.min(shape.height.saturating_sub(first_row));
                if rows > 0 {
                    flow(each(PlaneRows {
                        component,
                        width: shape.width,
                        first_row,
                        rows,
                        stride: shape.stride,
                        samples: &plane.samples[..rows * shape.stride],
                    }))?;
                }
            }
            return Ok(());
        }
        let output_colorspace = decoder.options.jpeg_get_out_colorspace();
        let width = self.shape.width;
        let row_bytes = width * output_colorspace.num_components();
        let padded_width = self.shape.padded_width();
        for (plane, wide) in self.planes.iter().zip(&mut self.wide) {
            if !plane.samples.is_empty() && wide.len() < padded_width {
                *wide = try_vec_filled(padded_width, 0, "Could not allocate scaled row buffer")?;
            }
        }
        if matches!(sink, ScaledSink::Rows(_)) && self.window.len() < row_bytes {
            self.window = try_vec_filled(row_bytes, 0, "Could not allocate the row window")?;
        }
        let mut cancel = decoder.cancel_debounced(width.div_ceil(8));
        while self.next_row < end {
            if cancel.is_cancelled() {
                return Err(DecodeErrors::Cancelled);
            }
            let y = self.next_row;
            for (plane, wide) in self.planes.iter().zip(&mut self.wide) {
                if !plane.samples.is_empty() {
                    plane.fill_row(y, &mut wide[..width]);
                    let edge = wide[width - 1];
                    wide[width..].fill(edge);
                }
            }
            let row = match sink {
                ScaledSink::Buffer(pixels) => pixels
                    .get_mut(y * row_bytes..(y + 1) * row_bytes)
                    .ok_or(DecodeErrors::FormatStatic("scaled row outside output"))?,
                _ => &mut self.window[..row_bytes],
            };
            color_convert(
                &core::array::from_fn(|index| self.wide[index].as_slice()),
                decoder.color_convert_16,
                decoder.color_convert_row,
                decoder.input_colorspace,
                output_colorspace,
                row,
                width,
                padded_width,
            )?;
            self.next_row += 1;
            if let ScaledSink::Rows(each_row) = sink {
                flow(each_row(&self.window[..row_bytes]))?;
            }
        }
        Ok(())
    }
}

impl ScaledPlane {
    /// The samples of row `y` of the component.
    fn row(&self, y: usize) -> &[u8] {
        let last = (self.samples.len() / self.shape.stride).saturating_sub(1);
        let row = y as isize - self.first;
        debug_assert!((0..=last as isize).contains(&row), "row {y} is not held");
        let row = row.clamp(0, last as isize) as usize;
        &self.samples[row * self.shape.stride..][..self.shape.width]
    }

    fn fill_row(&self, y: usize, dst: &mut [i16]) {
        let dst_width = dst.len();
        let sy = (y / self.shape.vertical_expand).min(self.shape.height - 1);
        let src_row = self.row(sy);
        let src = |x: usize| i16::from(src_row[x]);

        match (self.shape.horizontal_expand, self.shape.vertical_expand) {
            (1, 2) if self.shape.fancy => {
                let source_y = y / 2;
                let ay = (if y.is_multiple_of(2) {
                    source_y.saturating_sub(1)
                } else {
                    source_y + 1
                })
                .min(self.shape.height - 1);
                let adj_row = self.row(ay);
                let adj = |x: usize| i16::from(adj_row[x]);
                let bias = if y.is_multiple_of(2) { 1 } else { 2 };
                let width = dst_width.min(self.shape.width);
                for x in 0..width {
                    dst[x] = (3 * src(x) + adj(x) + bias) >> 2;
                }
                if width < dst_width {
                    let edge = dst[width - 1];
                    dst[width..].fill(edge);
                }
            }
            (1, 1 | 2) => {
                let width = dst_width.min(self.shape.width);
                for (to, from) in dst.iter_mut().zip(&src_row[..width]) {
                    *to = i16::from(*from);
                }
                let edge = dst[width - 1];
                dst[width..].fill(edge);
            }
            (2, 1) if self.shape.fancy && self.shape.width > 2 => {
                if dst_width >= 2 {
                    dst[0] = (3 * src(0) + src(0) + 1) >> 2;
                    dst[1] = (3 * src(0) + src(1) + 2) >> 2;
                    let max_sx = (dst_width / 2).min(self.shape.width - 1);
                    for sx in 1..max_sx {
                        let curr = 3 * src(sx);
                        dst[sx * 2] = (curr + src(sx - 1) + 1) >> 2;
                        dst[sx * 2 + 1] = (curr + src(sx + 1) + 2) >> 2;
                    }
                    for (x, sample) in dst.iter_mut().enumerate().skip(max_sx * 2) {
                        *sample = self.sample(x, y);
                    }
                } else {
                    for (x, sample) in dst.iter_mut().enumerate() {
                        *sample = self.sample(x, y);
                    }
                }
            }
            (2, 2) if self.shape.fancy && self.shape.width > 2 => {
                let source_y = y / 2;
                let ay = (if y.is_multiple_of(2) {
                    source_y.saturating_sub(1)
                } else {
                    source_y + 1
                })
                .min(self.shape.height - 1);
                let adj_row = self.row(ay);
                let adj = |x: usize| i16::from(adj_row[x]);
                if dst_width >= 2 {
                    let c0 = 3 * src(0) + adj(0);
                    let c1 = 3 * src(1) + adj(1);
                    dst[0] = (3 * c0 + c0 + 8) >> 4;
                    dst[1] = (3 * c0 + c1 + 7) >> 4;
                    let max_sx = (dst_width / 2).min(self.shape.width - 1);
                    for sx in 1..max_sx {
                        let near = 3 * src(sx) + adj(sx);
                        let prev = 3 * src(sx - 1) + adj(sx - 1);
                        let next = 3 * src(sx + 1) + adj(sx + 1);
                        dst[sx * 2] = (3 * near + prev + 8) >> 4;
                        dst[sx * 2 + 1] = (3 * near + next + 7) >> 4;
                    }
                    for (x, sample) in dst.iter_mut().enumerate().skip(max_sx * 2) {
                        *sample = self.sample(x, y);
                    }
                } else {
                    for (x, sample) in dst.iter_mut().enumerate() {
                        *sample = self.sample(x, y);
                    }
                }
            }
            (2, 1 | 2) => {
                let max_sx = (dst_width / 2).min(self.shape.width);
                for sx in 0..max_sx {
                    let v = src(sx);
                    dst[sx * 2] = v;
                    dst[sx * 2 + 1] = v;
                }
                for (x, sample) in dst.iter_mut().enumerate().skip(max_sx * 2) {
                    *sample = self.sample(x, y);
                }
            }
            _ => {
                for (x, sample) in dst.iter_mut().enumerate() {
                    *sample = self.sample(x, y);
                }
            }
        }
    }

    fn at(&self, x: usize, y: usize) -> i16 {
        i16::from(self.row(y.min(self.shape.height - 1))[x.min(self.shape.width - 1)])
    }

    fn sample(&self, x: usize, y: usize) -> i16 {
        let source_x = x / self.shape.horizontal_expand;
        let source_y = y / self.shape.vertical_expand;
        let current = self.at(source_x, source_y);
        let adjacent_x = if x.is_multiple_of(2) {
            source_x.saturating_sub(1)
        } else {
            source_x + 1
        };
        let adjacent_y = if y.is_multiple_of(2) {
            source_y.saturating_sub(1)
        } else {
            source_y + 1
        };
        match (self.shape.horizontal_expand, self.shape.vertical_expand) {
            (2, 1) if self.shape.fancy && self.shape.width > 2 => {
                (3 * current
                    + self.at(adjacent_x, source_y)
                    + if x.is_multiple_of(2) { 1 } else { 2 })
                    >> 2
            }
            (1, 2) if self.shape.fancy => {
                (3 * current
                    + self.at(source_x, adjacent_y)
                    + if y.is_multiple_of(2) { 1 } else { 2 })
                    >> 2
            }
            (2, 2) if self.shape.fancy && self.shape.width > 2 => {
                let near = 3 * current + self.at(source_x, adjacent_y);
                let far = 3 * self.at(adjacent_x, source_y) + self.at(adjacent_x, adjacent_y);
                (3 * near + far + if x.is_multiple_of(2) { 8 } else { 7 }) >> 4
            }
            _ => current,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PlaneShape, ScaledPlane, ScaledTransform, scaled_plane_sample_count};

    #[test]
    fn scaled_plane_sample_count_checks_overflow_and_isize_limit() {
        assert_eq!(scaled_plane_sample_count(16, 8).unwrap(), 128);
        assert!(scaled_plane_sample_count(usize::MAX, 2).is_err());

        let max_samples = isize::MAX as usize;
        assert_eq!(
            scaled_plane_sample_count(max_samples, 1).unwrap(),
            max_samples
        );
        assert!(scaled_plane_sample_count(max_samples + 1, 1).is_err());
    }

    #[test]
    fn fill_row_matches_per_pixel_sample_across_expand_modes() {
        for &(he, ve) in &[(1, 1), (1, 2), (2, 1), (2, 2), (4, 2)] {
            for fancy in [false, true] {
                for src_w in [1, 2, 3, 4, 7] {
                    for src_h in [1, 2, 3, 5] {
                        let stride = src_w + 2;
                        let mut samples = vec![0_u8; src_h * stride];
                        for y in 0..src_h {
                            for x in 0..src_w {
                                samples[y * stride + x] = ((y * 37 + x * 53 + 11) % 256) as u8;
                            }
                        }
                        let plane = ScaledPlane {
                            shape: PlaneShape {
                                width: src_w,
                                height: src_h,
                                stride,
                                rows_each: 1,
                                block_size: 1,
                                horizontal_expand: he,
                                vertical_expand: ve,
                                fancy,
                                wanted: true,
                            },
                            transform: ScaledTransform::Dc1x1,
                            first: 0,
                            len: samples.len(),
                            samples,
                        };
                        for dst_w in [1, 2, src_w * he, src_w * he + 1] {
                            for y in 0..=(src_h * ve) {
                                let expected: Vec<i16> =
                                    (0..dst_w).map(|x| plane.sample(x, y)).collect();
                                let mut actual = vec![-1_i16; dst_w];
                                plane.fill_row(y, &mut actual);
                                assert_eq!(
                                    actual, expected,
                                    "mismatch for expand=({he},{ve}) fancy={fancy} src=({src_w},{src_h}) dst_w={dst_w} y={y}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
