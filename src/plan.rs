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
    /// One MCU row of every component the output needs, and what upsampling
    /// it takes.
    pub samples: usize,
    /// Output rows not handed over yet.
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
    /// `None` before [`decode_headers`](Self::decode_headers), and where the
    /// whole output is held: at a reduced size, and for a file that states its
    /// height after its first scan.
    #[must_use]
    pub fn rows_plan(&self) -> Option<RowsPlan> {
        self.input_colorspace()?;
        let (width, height) = (usize::from(self.info.width), usize::from(self.info.height));
        let count = self.components.len();
        if width == 0
            || height == 0
            || count == 0
            || count > MAX_COMPONENTS
            || self.options.jpeg_get_scale().is_some()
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
        let (mut blocks, mut samples) = (0_usize, 0_usize);
        for index in 0..count {
            let (h, v) = sampling(index);
            let row = mcu_width.checked_mul(h)?.checked_mul(v)?;
            blocks = blocks.checked_add(row.checked_mul(mcu_height)?)?;
            if index >= channels && count != 4 && !luma_from_all {
                continue;
            }
            let row = row.checked_mul(DCT_BLOCK * size_of::<i16>())?;
            samples = samples.checked_add(row)?;
            if h_max * v_max > 1 {
                // The upsampled row, twice that for the sampling factors that
                // need it, its first line, and two lines of history.
                let up = h_max.div_ceil(h) * v_max.div_ceil(v);
                samples = samples.checked_add(row.checked_mul(up)?.checked_mul(2)?)?;
                samples = samples.checked_add(row.checked_mul(up + 2)? / 8)?;
            }
        }
        if h_max * v_max > 1 {
            samples = samples.checked_add(mcu_width * h_max * 8 * 8 * size_of::<i16>())?;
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

        // The rows one MCU row finishes, the ones vertical upsampling held
        // back before them, and with truncated files refused the same again.
        let mut rows = (8 + usize::from(v_max > 1)) * v_max;
        if count > 1 && channels == 1 && v_max == 2 && !luma_from_all {
            rows *= 2;
        }
        let rows = rows.min(height);
        let row_bytes = width.checked_mul(channels)?;
        let mut output = rows.checked_mul(row_bytes)?;
        if self.refuse_truncated() {
            output = output.checked_mul(2)?;
        }
        if !matches!(self.input_colorspace, ColorSpace::YCbCr) {
            // Some conversions go through RGB.
            output = output.checked_add(rows.checked_mul(width)?.checked_mul(3)?)?;
        }
        Some(RowsPlan {
            bands,
            coefficients,
            samples,
            output,
        })
    }
}
