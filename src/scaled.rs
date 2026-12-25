/*
 * Copyright (c) 2026.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! Reduced-IDCT decoding with coded and decoded geometry kept separate.

use crate::bytestream::ZByteReaderTrait;

use core::ops::ControlFlow;

use crate::JpegDecoder;
use crate::alloc_util::{check_array_layout, try_push, try_vec_filled, try_vec_with_capacity};
use crate::decoder::{IDCTPtr, MAX_COMPONENTS, McuDecodeOutput};
use crate::errors::DecodeErrors;
use crate::idct::scalar::{
    idct_scaled_1x1, idct_scaled_2x2, idct_scaled_2x2_sparse, idct_scaled_3x3, idct_scaled_4x4,
    idct_scaled_4x4_sparse, idct_scaled_5x5, idct_scaled_6x6, idct_scaled_7x7, idct_scaled_10x10,
    idct_scaled_12x12, idct_scaled_14x14, idct_scaled_dc,
};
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
    /// [`Self::scaled_output_buffer_size`] are untouched. Enable
    /// [`Self::set_incremental_mode`] for growing input and retry with the same
    /// scale: reduced planes and entropy checkpoints survive recoverable scan
    /// EOF, without publishing partial pixels. Successful calls with the same
    /// scale copy the cached frame without decoding the input again.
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
        let mut state = match self.scaled_output.take() {
            Some(state) if state.scale == scale => state,
            _ => {
                self.clear_scan_checkpoints();
                Box::new(ScaledDecodeState {
                    scale,
                    output: ScaledOutput::new(self, scale, false)?,
                    complete: false,
                })
            }
        };
        let result = (|| {
            if !state.complete {
                self.prepare_for_scan_decode()?;
                self.decode_mcu_output_with_success_cleanup(&mut McuDecodeOutput::Scaled(
                    &mut state.output,
                ))?;
                state.complete = true;
            }
            state.output.pack(self, &mut output[..length])
        })();
        self.pixels_decoded = 0;
        self.progressive_displayed_scans = 0;
        self.scaled_output = Some(state);
        result
    }

    /// The rows of a decode at a reduced size, one at a time.
    pub(crate) fn decode_scaled_rows(
        &mut self,
        scale: JpegScale,
        each_row: &mut RowFn<'_>,
    ) -> Result<(), DecodeErrors> {
        let size = self
            .scaled_output_buffer_size(scale)
            .ok_or(Self::SCALED_OUTPUT_SIZE_ERROR)?;
        let output = self.decode_scaled_output(scale, false)?;
        output.each_row(self, each_row)?;
        self.pixels_decoded = size;
        Ok(())
    }

    /// [`decode_planes`](Self::decode_planes) at a reduced size.
    ///
    /// The transform reduces each component by as much as brings it closest to
    /// the output size, so that a subsampled one may have the size of the
    /// others. The rows are handed over once all scans are decoded. The
    /// samples of all components are held at that size until then.
    pub(crate) fn decode_scaled_planes(
        &mut self,
        scale: JpegScale,
        each: &mut PlaneFn<'_>,
    ) -> Result<(), DecodeErrors> {
        self.guarded(|decoder| {
            decoder.prepare_streamed()?;
            let output = decoder.decode_scaled_output(scale, true)?;
            output.each_plane(decoder, each)
        })
    }

    fn decode_scaled_output(
        &mut self,
        scale: JpegScale,
        planes: bool,
    ) -> Result<ScaledOutput, DecodeErrors> {
        if self.scaled_dimensions(scale).is_none() {
            return Err(Self::SCALED_OUTPUT_SIZE_ERROR);
        }
        self.prepare_for_scan_decode()?;
        let mut output = ScaledOutput::new(self, scale, planes)?;
        self.decode_mcu_output_with_success_cleanup(&mut McuDecodeOutput::Scaled(&mut output))?;
        Ok(output)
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

pub(crate) struct ScaledOutput {
    width: usize,
    height: usize,
    planes: Vec<ScaledPlane>,
    /// Every component is wanted, whatever the output colour space.
    wants_planes: bool,
}

/// One row of each component at the output size.
type ScaledRows = [Vec<i16>; MAX_COMPONENTS];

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
    width: usize,
    height: usize,
    stride: usize,
    /// Rows in one MCU row.
    mcu_rows: usize,
    block_size: usize,
    horizontal_expand: usize,
    vertical_expand: usize,
    fancy: bool,
    transform: ScaledTransform,
    samples: Vec<i16>,
}

fn scaled_plane_sample_count(stride: usize, rows: usize) -> Result<usize, DecodeErrors> {
    let length = stride
        .checked_mul(rows)
        .ok_or(DecodeErrors::FormatStatic("scaled component size overflow"))?;
    check_array_layout::<i16>(length, "scaled component size overflow")?;
    Ok(length)
}

impl ScaledOutput {
    fn new<T: ZByteReaderTrait>(
        decoder: &JpegDecoder<T>,
        scale: JpegScale,
        wants_planes: bool,
    ) -> Result<Self, DecodeErrors> {
        let width = usize::from(decoder.info.width);
        let height = usize::from(decoder.info.height);
        if width == 0 || height == 0 {
            return Err(DecodeErrors::FormatStatic(
                "scaled decoding requires known image dimensions",
            ));
        }
        let minimum = 8 * scale.numerator() / scale.denominator();
        // The sampling factors of a single component have no effect.
        let single = decoder.components.len() == 1;
        let factors = decoder.components.iter().map(|c| {
            if single {
                (1, 1)
            } else {
                (c.horizontal_sample, c.vertical_sample)
            }
        });
        let h_max = factors
            .clone()
            .map(|factor| factor.0)
            .max()
            .ok_or(DecodeErrors::FormatStatic("scaled image has no components"))?;
        let v_max = factors
            .clone()
            .map(|factor| factor.1)
            .max()
            .ok_or(DecodeErrors::FormatStatic("scaled image has no components"))?;
        let mut planes = try_vec_with_capacity(
            decoder.components.len(),
            "Could not allocate scaled component list",
        )?;
        for (h, v) in factors {
            let block_size = scaled_block_size(minimum, (h_max, v_max), (h, v));
            let transform = match block_size {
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
            let stride = width
                .div_ceil(h_max * 8)
                .checked_mul(h)
                .and_then(|v| v.checked_mul(block_size))
                .ok_or(DecodeErrors::FormatStatic("scaled component size overflow"))?;
            let rows = height
                .div_ceil(v_max * 8)
                .checked_mul(v)
                .and_then(|v| v.checked_mul(block_size))
                .ok_or(DecodeErrors::FormatStatic("scaled component size overflow"))?;
            let length = scaled_plane_sample_count(stride, rows)?;
            let samples =
                try_vec_filled(length, 128, "Could not allocate scaled component buffer")?;
            try_push(
                &mut planes,
                ScaledPlane {
                    width: (width * h * block_size).div_ceil(h_max * 8),
                    height: (height * v * block_size).div_ceil(v_max * 8),
                    stride,
                    mcu_rows: v * block_size,
                    block_size,
                    horizontal_expand: h_max * minimum / (h * block_size),
                    vertical_expand: v_max * minimum / (v * block_size),
                    fancy: minimum > 1,
                    transform,
                    samples,
                },
                "Could not allocate scaled component list",
            )?;
        }
        Ok(Self {
            width: (width * scale.numerator()).div_ceil(scale.denominator()),
            height: (height * scale.numerator()).div_ceil(scale.denominator()),
            planes,
            wants_planes,
        })
    }

    pub(crate) const fn wants_planes(&self) -> bool {
        self.wants_planes
    }

    pub(crate) fn write_block(
        &mut self,
        component: usize,
        x: usize,
        y: usize,
        coefficients: &mut [i32; 64],
        coefficient_count: u16,
    ) -> Result<(), DecodeErrors> {
        let plane = self
            .planes
            .get_mut(component)
            .ok_or(DecodeErrors::FormatStatic(
                "invalid scaled output component",
            ))?;
        let side = plane.block_size;
        if x >= plane.stride / side || y >= plane.samples.len() / plane.stride / side {
            return Err(DecodeErrors::FormatStatic("scaled block outside component"));
        }
        let offset = y * side * plane.stride + x * side;
        let output = &mut plane.samples[offset..];
        match plane.transform {
            ScaledTransform::Dc1x1 => idct_scaled_1x1(coefficients, output, plane.stride),
            ScaledTransform::Quarter => match coefficient_count {
                0 | 1 => idct_scaled_dc(coefficients, output, plane.stride, 2, 32768, 13, 20),
                2..=10 => idct_scaled_2x2_sparse(coefficients, output, plane.stride),
                _ => idct_scaled_2x2(coefficients, output, plane.stride),
            },
            ScaledTransform::Half => match coefficient_count {
                0 | 1 => idct_scaled_dc(coefficients, output, plane.stride, 4, 16384, 12, 19),
                2..=10 => idct_scaled_4x4_sparse(coefficients, output, plane.stride),
                _ => idct_scaled_4x4(coefficients, output, plane.stride),
            },
            ScaledTransform::Basis(full) => {
                if coefficient_count <= 1 {
                    idct_scaled_dc(coefficients, output, plane.stride, side, 8192, 11, 18);
                } else {
                    full(coefficients, output, plane.stride);
                }
            }
            ScaledTransform::Full8x8 { dc, sparse, full } => {
                if coefficient_count <= 1 {
                    dc(coefficients, output, plane.stride);
                } else {
                    // Full-size chroma IDCTs may mutate their input. Keep the entropy
                    // decoder's sparse scratch coefficients intact on every backend.
                    let mut copy = *coefficients;
                    let transform = if coefficient_count <= 10 {
                        sparse
                    } else {
                        full
                    };
                    transform(&mut copy, output, plane.stride);
                }
            }
        }
        Ok(())
    }

    fn pack<T: ZByteReaderTrait>(
        &self,
        decoder: &JpegDecoder<T>,
        output: &mut [u8],
    ) -> Result<(), DecodeErrors> {
        let mut rows = self.rows()?;
        let row_bytes = self.row_bytes(decoder);
        let mut cancel = decoder.cancel_debounced(self.width.div_ceil(8));
        for (y, row) in output.chunks_exact_mut(row_bytes).enumerate() {
            if cancel.is_cancelled() {
                return Err(DecodeErrors::Cancelled);
            }
            self.pack_row(decoder, &mut rows, y, row)?;
        }
        Ok(())
    }

    fn row_bytes<T: ZByteReaderTrait>(&self, decoder: &JpegDecoder<T>) -> usize {
        self.width * decoder.options.jpeg_get_out_colorspace().num_components()
    }

    fn rows(&self) -> Result<ScaledRows, DecodeErrors> {
        let padded_width = self
            .width
            .checked_next_multiple_of(16)
            .ok_or(DecodeErrors::FormatStatic("scaled row width overflow"))?;
        let mut rows: ScaledRows = core::array::from_fn(|_| Vec::new());
        for row in &mut rows {
            *row = try_vec_filled(padded_width, 0, "Could not allocate scaled row buffer")?;
        }
        Ok(rows)
    }

    /// Bring row `y` of every component to the output size, and convert it.
    fn pack_row<T: ZByteReaderTrait>(
        &self,
        decoder: &JpegDecoder<T>,
        rows: &mut ScaledRows,
        y: usize,
        output: &mut [u8],
    ) -> Result<(), DecodeErrors> {
        for (plane, samples) in self.planes.iter().zip(rows.iter_mut()) {
            plane.fill_row(y, &mut samples[..self.width]);
            let edge = samples[self.width - 1];
            samples[self.width..].fill(edge);
        }
        color_convert(
            &core::array::from_fn(|index| rows[index].as_slice()),
            decoder.color_convert_16,
            decoder.color_convert_row,
            decoder.input_colorspace,
            decoder.options.jpeg_get_out_colorspace(),
            output,
            self.width,
            rows[0].len(),
        )
    }

    /// Hand over the packed rows from the top down.
    fn each_row<T: ZByteReaderTrait>(
        &self,
        decoder: &JpegDecoder<T>,
        each_row: &mut dyn FnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<(), DecodeErrors> {
        let mut rows = self.rows()?;
        let mut row = try_vec_filled(
            self.row_bytes(decoder),
            0,
            "Could not allocate the output row",
        )?;
        let mut cancel = decoder.cancel_debounced(self.width.div_ceil(8));
        for y in 0..self.height {
            if cancel.is_cancelled() {
                return Err(DecodeErrors::Cancelled);
            }
            self.pack_row(decoder, &mut rows, y, &mut row)?;
            flow(each_row(&row))?;
        }
        Ok(())
    }

    /// Hand over the samples of every component, an MCU row at a time.
    fn each_plane<T: ZByteReaderTrait>(
        &self,
        decoder: &JpegDecoder<T>,
        each: &mut PlaneFn<'_>,
    ) -> Result<(), DecodeErrors> {
        let largest = self.planes.iter().map(|plane| {
            let rows = plane.mcu_rows.min(plane.height);
            rows * plane.width
        });
        let mut window = try_vec_filled(
            largest.max().unwrap_or(0),
            0_u8,
            "Could not allocate the plane window",
        )?;
        let mcu_rows = self.planes.iter().map(|p| p.height.div_ceil(p.mcu_rows));
        let mut cancel = decoder.cancel_debounced(self.width.div_ceil(8));
        for mcu_row in 0..mcu_rows.max().unwrap_or(0) {
            if cancel.is_cancelled() {
                return Err(DecodeErrors::Cancelled);
            }
            for (component, plane) in self.planes.iter().enumerate() {
                let first_row = mcu_row * plane.mcu_rows;
                let rows = plane.height.saturating_sub(first_row).min(plane.mcu_rows);
                if rows == 0 {
                    continue;
                }
                let samples = &mut window[..rows * plane.width];
                let source = plane.samples[first_row * plane.stride..].chunks_exact(plane.stride);
                for (to, from) in samples.chunks_exact_mut(plane.width).zip(source) {
                    for (to, from) in to.iter_mut().zip(from) {
                        *to = (*from).clamp(0, 255) as u8;
                    }
                }
                flow(each(PlaneRows {
                    component,
                    width: plane.width,
                    first_row,
                    rows,
                    stride: plane.width,
                    samples,
                }))?;
            }
        }
        Ok(())
    }
}

impl ScaledPlane {
    fn fill_row(&self, y: usize, dst: &mut [i16]) {
        let dst_width = dst.len();
        let sy = (y / self.vertical_expand).min(self.height - 1);
        let src_row = &self.samples[sy * self.stride..][..self.width];

        match (self.horizontal_expand, self.vertical_expand) {
            (1, 2) if self.fancy => {
                let source_y = y / 2;
                let ay = (if y.is_multiple_of(2) {
                    source_y.saturating_sub(1)
                } else {
                    source_y + 1
                })
                .min(self.height - 1);
                let adj_row = &self.samples[ay * self.stride..][..self.width];
                let bias = if y.is_multiple_of(2) { 1 } else { 2 };
                let width = dst_width.min(self.width);
                for x in 0..width {
                    dst[x] = (3 * src_row[x] + adj_row[x] + bias) >> 2;
                }
                if width < dst_width {
                    let edge = dst[width - 1];
                    dst[width..].fill(edge);
                }
            }
            (1, 1 | 2) => {
                let width = dst_width.min(self.width);
                dst[..width].copy_from_slice(&src_row[..width]);
                let edge = dst[width - 1];
                dst[width..].fill(edge);
            }
            (2, 1) if self.fancy && self.width > 2 => {
                if dst_width >= 2 {
                    dst[0] = (3 * src_row[0] + src_row[0] + 1) >> 2;
                    dst[1] = (3 * src_row[0] + src_row[1] + 2) >> 2;
                    let max_sx = (dst_width / 2).min(self.width - 1);
                    for sx in 1..max_sx {
                        let curr = 3 * src_row[sx];
                        dst[sx * 2] = (curr + src_row[sx - 1] + 1) >> 2;
                        dst[sx * 2 + 1] = (curr + src_row[sx + 1] + 2) >> 2;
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
            (2, 2) if self.fancy && self.width > 2 => {
                let source_y = y / 2;
                let ay = (if y.is_multiple_of(2) {
                    source_y.saturating_sub(1)
                } else {
                    source_y + 1
                })
                .min(self.height - 1);
                let adj_row = &self.samples[ay * self.stride..][..self.width];
                if dst_width >= 2 {
                    let c0 = 3 * src_row[0] + adj_row[0];
                    let c1 = 3 * src_row[1] + adj_row[1];
                    dst[0] = (3 * c0 + c0 + 8) >> 4;
                    dst[1] = (3 * c0 + c1 + 7) >> 4;
                    let max_sx = (dst_width / 2).min(self.width - 1);
                    for sx in 1..max_sx {
                        let near = 3 * src_row[sx] + adj_row[sx];
                        let prev = 3 * src_row[sx - 1] + adj_row[sx - 1];
                        let next = 3 * src_row[sx + 1] + adj_row[sx + 1];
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
                let max_sx = (dst_width / 2).min(self.width);
                for sx in 0..max_sx {
                    let v = src_row[sx];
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
        self.samples[y.min(self.height - 1) * self.stride + x.min(self.width - 1)]
    }

    fn sample(&self, x: usize, y: usize) -> i16 {
        let source_x = x / self.horizontal_expand;
        let source_y = y / self.vertical_expand;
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
        match (self.horizontal_expand, self.vertical_expand) {
            (2, 1) if self.fancy && self.width > 2 => {
                (3 * current
                    + self.at(adjacent_x, source_y)
                    + if x.is_multiple_of(2) { 1 } else { 2 })
                    >> 2
            }
            (1, 2) if self.fancy => {
                (3 * current
                    + self.at(source_x, adjacent_y)
                    + if y.is_multiple_of(2) { 1 } else { 2 })
                    >> 2
            }
            (2, 2) if self.fancy && self.width > 2 => {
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
    use core::mem::size_of;

    use super::{ScaledPlane, ScaledTransform, scaled_plane_sample_count};

    #[test]
    fn scaled_plane_sample_count_checks_overflow_and_isize_limit() {
        assert_eq!(scaled_plane_sample_count(16, 8).unwrap(), 128);
        assert!(scaled_plane_sample_count(usize::MAX, 2).is_err());

        let max_samples = (isize::MAX as usize) / size_of::<i16>();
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
                        let mut samples = vec![0_i16; src_h * stride];
                        for y in 0..src_h {
                            for x in 0..src_w {
                                samples[y * stride + x] = ((y * 37 + x * 53 + 11) % 256) as i16;
                            }
                        }
                        let plane = ScaledPlane {
                            width: src_w,
                            height: src_h,
                            stride,
                            mcu_rows: 1,
                            block_size: 1,
                            horizontal_expand: he,
                            vertical_expand: ve,
                            fancy,
                            transform: ScaledTransform::Dc1x1,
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
