//! What a decode by rows holds in memory, stated before it starts.

use crate::JpegDecoder;
use crate::bytestream::ZByteReaderTrait;
use crate::colorspace::ColorSpace;
use crate::decoder::MAX_COMPONENTS;
use crate::mcu::DCT_BLOCK;

/// The buffers [`JpegDecoder::decode_rows`] allocates for a file, in bytes.
///
/// Each number is an upper bound. The decoder's own tables, of a fixed few
/// tens of kilobytes, and the metadata it keeps are not counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RowsPlan {
    /// The file is progressive and decodes in bands, as
    /// [`JpegDecoder::set_progressive_bands`] describes.
    pub bands: bool,
    /// Coefficients kept between scans: 0 for a baseline file with one scan.
    pub coefficients: usize,
    /// One MCU row of every component the output needs, another one that waits
    /// if truncated files are refused, and what upsampling takes.
    pub samples: usize,
    /// The output rows being made.
    pub output: usize,
}

impl RowsPlan {
    /// The sum of the buffers.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.coefficients
            .saturating_add(self.samples)
            .saturating_add(self.output)
    }
}

impl<T: ZByteReaderTrait> JpegDecoder<T> {
    /// What [`decode_rows`](Self::decode_rows) will hold for this file with
    /// the options and settings the decoder has now. No memory is allocated.
    ///
    /// `None` before [`decode_headers`](Self::decode_headers), and for a file
    /// that states its height after its first scan, whose whole output is held.
    #[must_use]
    pub fn rows_plan(&self) -> Option<RowsPlan> {
        self.input_colorspace()?;
        let (width, height) = (usize::from(self.info.width), usize::from(self.info.height));
        let count = self.components.len();
        if width == 0
            || height == 0
            || count == 0
            || count > MAX_COMPONENTS
            || self.scan_starts_with_unknown_height()
        {
            return None;
        }
        // The sampling factors of a single component have no effect.
        let sampling = |index: usize| match self.components.get(index) {
            Some(c) if count > 1 => (c.horizontal_sample, c.vertical_sample),
            _ => (1, 1),
        };
        let h_max = (0..count).map(|index| sampling(index).0).max()?;
        let v_max = (0..count).map(|index| sampling(index).1).max()?;
        let mcu_width = width.div_ceil(8 * h_max);
        let mcu_height = height.div_ceil(8 * v_max);

        let channels = self.options.jpeg_get_out_colorspace().num_components();
        let luma_from_all = count > 1
            && self.options.jpeg_get_out_colorspace() == ColorSpace::Luma
            && (sampling(0) != (h_max, v_max)
                || !matches!(self.input_colorspace, ColorSpace::YCbCr));
        // With truncated files refused, an MCU row waits for the next.
        let held = 1 + usize::from(self.refuse_truncated());
        // Vertical interpolation, by a factor of two, reads the rows around.
        let down = (0..count).any(|index| sampling(index).1 * 2 == v_max);
        let (mut blocks, mut samples) = (0_usize, 0_usize);
        for index in 0..count {
            let (h, v) = sampling(index);
            let row = mcu_width.checked_mul(h)?.checked_mul(v)?;
            blocks = blocks.checked_add(row.checked_mul(mcu_height)?)?;
            if index >= channels && count != 4 && !luma_from_all {
                continue;
            }
            samples = samples.checked_add(row.checked_mul(DCT_BLOCK)?.checked_mul(held)?)?;
            let stride = mcu_width.checked_mul(8 * h)?;
            let mut rows = size_of::<i16>();
            if h_max * v_max > 1 {
                let (across, below) = (h_max.div_ceil(h), v_max.div_ceil(v));
                // The rows kept for the next MCU row, of a byte a sample.
                let kept = if down { v + 1 } else { 0 };
                // Upsampling reads up to three rows and makes the others; both
                // ways it sums two more between.
                rows = kept + size_of::<i16>() * (3 + across * below + 2);
            }
            samples = samples.checked_add(stride.checked_mul(rows)?)?;
        }

        let bands = self.is_progressive && self.wants_bands(mcu_width, mcu_height);
        let coefficients = if self.is_progressive {
            let memory = self.coefficient_memory(mcu_width, mcu_height);
            match memory {
                Some(memory) if bands => memory.bands,
                Some(memory) => memory.planes,
                None => blocks.checked_mul(DCT_BLOCK * size_of::<i16>() + size_of::<u64>())?,
            }
        } else if usize::from(self.num_scans) == count {
            0
        } else {
            blocks.checked_mul(DCT_BLOCK * size_of::<i32>())?
        };

        if let Some(scale) = self.options.jpeg_get_scale() {
            let (samples, output) = self.scaled_rows_bytes(scale)?;
            return Some(RowsPlan {
                bands,
                coefficients,
                samples,
                output,
            });
        }

        // Two rows being converted, or one of a colour that repeats.
        let mut output = width.checked_mul(channels)?.checked_mul(3)?;
        if !matches!(self.input_colorspace, ColorSpace::YCbCr) {
            // Some conversions go through RGB.
            output = output.checked_add(width.checked_mul(3)?)?;
        }
        Some(RowsPlan {
            bands,
            coefficients,
            samples,
            output,
        })
    }
}
