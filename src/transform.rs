//! From the coefficients of an MCU row to samples, without the reader: a
//! progressive image's when all scans are read, and with threads a baseline
//! image's too.

use crate::components::Components;
use crate::decoder::{IDCTPtr, MAX_COMPONENTS, ProgressiveCoefficients};
use crate::errors::DecodeErrors;
use crate::mcu::DCT_BLOCK;
use crate::smoothing::ProgressiveSmoothing;

/// The DC coefficients of the whole image, and what else smoothing follows
/// from.
#[derive(Clone, Copy)]
pub(crate) struct SmoothingSource<'a> {
    pub(crate) blocks: &'a [ProgressiveCoefficients; MAX_COMPONENTS],
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) h_max: usize,
    pub(crate) v_max: usize,
    /// MCU rows of the image.
    pub(crate) mcu_rows: usize,
    /// The last one that the last scan reached.
    pub(crate) last_good_row: usize,
    /// The last scan is the first.
    pub(crate) first_scan: bool,
}

impl<'a> SmoothingSource<'a> {
    /// The smoothing of the blocks of component `index` in MCU row `row`.
    pub(crate) fn of(
        &self,
        component: &'a Components,
        index: usize,
        row: usize,
    ) -> ProgressiveSmoothing<'a> {
        ProgressiveSmoothing {
            blocks: &self.blocks[index],
            unit: self.blocks[index].unit(),
            stride: component.width_stride / 8,
            width: (self.width * component.horizontal_sample).div_ceil(self.h_max * 8),
            height: (self.height * component.vertical_sample).div_ceil(self.v_max * 8),
            vertical_sample: component.vertical_sample,
            imcu_rows: self.mcu_rows,
            bits: if row > self.last_good_row {
                if self.first_scan {
                    &[-1; 10]
                } else {
                    &component.progressive_previous_bits
                }
            } else {
                &component.progressive_bits[..10]
            },
            quantization: &component.quantization_table,
        }
    }
}

/// How coefficients become samples.
#[derive(Clone, Copy)]
pub(crate) struct Transform<'a> {
    pub(crate) idct: IDCTPtr,
    pub(crate) idct_4x4: IDCTPtr,
    pub(crate) idct_1x1: IDCTPtr,
    pub(crate) smoothing: Option<SmoothingSource<'a>>,
}

impl Transform<'_> {
    /// The coefficients of one MCU row of `component`, whose first is `first`,
    /// and the place of the last of each block that is not zero.
    pub(crate) fn blocks<'c>(
        component: &Components,
        coefficients: &'c ProgressiveCoefficients,
        first: usize,
    ) -> Result<(&'c [i16], &'c [u8]), DecodeErrors> {
        let count = component.width_stride / 8 * component.vertical_sample;
        let values = coefficients
            .values
            .get(first * DCT_BLOCK..(first + count) * DCT_BLOCK)
            .ok_or(DecodeErrors::FormatStatic("Component buffer too small"))?;
        Ok((values, coefficients.last.get(first..).unwrap_or_default()))
    }

    /// Fills `samples`, which holds MCU row `row` of `component`, the
    /// component at `index`.
    pub(crate) fn mcu_row(
        &self,
        component: &Components,
        index: usize,
        row: usize,
        (values, last): (&[i16], &[u8]),
        samples: &mut [u8],
    ) -> Result<(), DecodeErrors> {
        const SIZE: DecodeErrors = DecodeErrors::FormatStatic("Component buffer too small");
        let stride = component.width_stride;
        let table = &component.quantization_table;
        let across = stride / 8;
        let smoothing = self
            .smoothing
            .as_ref()
            .map(|source| source.of(component, index, row));
        let (blocks, _) = values.as_chunks::<DCT_BLOCK>();
        let mut block = [0_i32; DCT_BLOCK];
        if across == 0 {
            return Err(SIZE);
        }
        let lines = blocks.chunks_exact(across).enumerate();
        for (k, line) in lines.take(component.vertical_sample) {
            let samples = samples.get_mut(k * 8 * stride..).ok_or(SIZE)?;
            if samples.len() < 8 * stride {
                return Err(SIZE);
            }
            for (j, values) in line.iter().enumerate() {
                // With smoothing, zeros become others.
                let last = match &smoothing {
                    None => last.get(k * across + j).copied().unwrap_or(63),
                    Some(_) => 63,
                };
                let idct = if last == 0 {
                    block[0] = i32::from(values[0]) * table[0];
                    self.idct_1x1
                } else if last < 10 {
                    // They are in the first four rows.
                    for ((to, value), step) in block[..32].iter_mut().zip(values).zip(table) {
                        *to = i32::from(*value) * step;
                    }
                    block[32..].fill(0);
                    self.idct_4x4
                } else {
                    for ((to, value), step) in block.iter_mut().zip(values).zip(table) {
                        *to = i32::from(*value) * step;
                    }
                    if let Some(smoothing) = &smoothing {
                        smoothing.apply(j, row * component.vertical_sample + k, &mut block);
                    }
                    self.idct
                };
                idct(&mut block, &mut samples[j * 8..], stride);
            }
        }
        Ok(())
    }
}
