//! What a decode by rows holds in memory, stated before it starts.

use crate::JpegDecoder;
use crate::bytestream::ZByteReaderTrait;
use crate::colorspace::ColorSpace;
use crate::decoder::MAX_COMPONENTS;
use crate::mcu::DCT_BLOCK;
use crate::mcu_prog_band::CoefficientMemory;
use crate::options::JpegScale;
use crate::scaled::scaled_block_size;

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

/// What the memory of a decode follows from: a frame and the first scan.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlanFrame {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) progressive: bool,
    /// The first scan has every component.
    pub(crate) one_scan: bool,
    /// The colour space the components are in.
    pub(crate) colorspace: ColorSpace,
    factors: [(usize, usize); MAX_COMPONENTS],
    components: usize,
}

/// The samples of a decode, in bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Samples {
    /// One MCU row of every component the output needs, and upsampling it.
    pub(crate) work: usize,
    /// The rows of pixels that one MCU row finishes.
    pub(crate) rows: usize,
    /// What those rows go through on their way to the output colour space.
    pub(crate) convert: usize,
}

impl PlanFrame {
    /// `None` for a frame without rows, columns or components, or with more
    /// components than the decoder takes. No factor may be 0.
    pub(crate) fn new(
        (width, height): (usize, usize),
        factors: impl ExactSizeIterator<Item = (usize, usize)>,
        (progressive, one_scan): (bool, bool),
        colorspace: ColorSpace,
    ) -> Option<Self> {
        let components = factors.len();
        if width == 0 || height == 0 || components == 0 || components > MAX_COMPONENTS {
            return None;
        }
        let mut frame = Self {
            width,
            height,
            progressive,
            one_scan,
            colorspace,
            factors: [(1, 1); MAX_COMPONENTS],
            components,
        };
        // The sampling factors of a single component have no effect.
        if components > 1 {
            for (to, from) in frame.factors.iter_mut().zip(factors) {
                *to = from;
            }
        }
        Some(frame)
    }

    /// The horizontal and vertical sampling factors of each component.
    pub(crate) fn factors(&self) -> &[(usize, usize)] {
        &self.factors[..self.components]
    }

    /// The largest factors.
    pub(crate) fn largest(&self) -> (usize, usize) {
        self.factors()
            .iter()
            .fold((1, 1), |most, one| (most.0.max(one.0), most.1.max(one.1)))
    }

    /// The MCUs from left to right and from top to bottom.
    pub(crate) fn mcus(&self) -> (usize, usize) {
        let (h_max, v_max) = self.largest();
        (
            self.width.div_ceil(8 * h_max),
            self.height.div_ceil(8 * v_max),
        )
    }

    /// The coefficients kept between scans when the whole frame's are, or
    /// `None` when the size overflows.
    pub(crate) fn coefficients(&self) -> Option<usize> {
        if !self.progressive && self.one_scan {
            return Some(0);
        }
        let (across, down) = self.mcus();
        let mut blocks = 0_usize;
        for &(h, v) in self.factors() {
            blocks = blocks.checked_add(across.checked_mul(h * v)?.checked_mul(down)?)?;
        }
        blocks.checked_mul(if self.progressive {
            DCT_BLOCK * size_of::<i16>() + size_of::<u64>()
        } else {
            DCT_BLOCK * size_of::<i32>()
        })
    }

    /// Luma output needs every component.
    fn luma_from_all(&self, output: ColorSpace) -> bool {
        self.components > 1
            && output == ColorSpace::Luma
            && (self.factors[0] != self.largest() || !matches!(self.colorspace, ColorSpace::YCbCr))
    }

    /// The samples of a decode to `output`, or of every component as they are
    /// stored for `None`. `None` when a size overflows.
    pub(crate) fn samples(&self, output: Option<ColorSpace>) -> Option<Samples> {
        let (h_max, v_max) = self.largest();
        let (across, _) = self.mcus();
        let channels = output.map_or(self.components, |output| output.num_components());
        let luma_from_all = output.is_some_and(|output| self.luma_from_all(output));
        let mut work = 0_usize;
        for (index, &(h, v)) in self.factors().iter().enumerate() {
            if index >= channels && self.components != 4 && !luma_from_all {
                continue;
            }
            let row = across
                .checked_mul(h * v)?
                .checked_mul(DCT_BLOCK * size_of::<i16>())?;
            work = work.checked_add(row)?;
            if h_max * v_max > 1 {
                // The upsampled row, twice that for the sampling factors that
                // need it, its first line, and two lines of history.
                let up = h_max.div_ceil(h) * v_max.div_ceil(v);
                work = work.checked_add(row.checked_mul(up)?.checked_mul(2)?)?;
                work = work.checked_add(row.checked_mul(up + 2)? / 8)?;
            }
        }
        if h_max * v_max > 1 {
            work = work.checked_add(across * h_max * 8 * 8 * size_of::<i16>())?;
        }

        // The rows one MCU row finishes, and the ones vertical upsampling held
        // back before them.
        let mut rows = (8 + usize::from(v_max > 1)) * v_max;
        if self.components > 1 && channels == 1 && v_max == 2 && !luma_from_all {
            rows *= 2;
        }
        let rows = rows.min(self.height);
        let convert = if matches!(self.colorspace, ColorSpace::YCbCr) {
            0
        } else {
            // Some conversions go through RGB.
            rows.checked_mul(self.width)?.checked_mul(3)?
        };
        Some(Samples {
            work,
            rows: rows.checked_mul(self.width.checked_mul(channels)?)?,
            convert,
        })
    }

    /// The samples across and down that the transform makes of a block of each
    /// component.
    pub(crate) fn block_sizes(&self, scale: Option<JpegScale>) -> impl Iterator<Item = usize> {
        let largest = self.largest();
        self.factors().iter().map(move |&factors| match scale {
            Some(scale) => scaled_block_size(
                8 * scale.numerator() / scale.denominator(),
                largest,
                factors,
            ),
            None => 8,
        })
    }

    /// The bytes of one MCU row of each component, a byte for each sample.
    pub(crate) fn plane_rows(&self, scale: Option<JpegScale>) -> impl Iterator<Item = usize> {
        let (h_max, v_max) = self.largest();
        let components = self.factors().iter().zip(self.block_sizes(scale));
        components.map(move |(&(h, v), size)| {
            let width = (self.width * h * size).div_ceil(h_max * 8);
            let height = (self.height * v * size).div_ceil(v_max * 8);
            width * height.min(v * size)
        })
    }

    /// The samples of all components at a reduced size, and what brings them
    /// to one size and to the output colour space row by row.
    pub(crate) fn scaled(&self, scale: JpegScale) -> Option<usize> {
        let (across, down) = self.mcus();
        let mut samples = 0_usize;
        for (&(h, v), size) in self.factors().iter().zip(self.block_sizes(Some(scale))) {
            let stride = across.checked_mul(h * size)?;
            samples = samples.checked_add(stride.checked_mul(down)?.checked_mul(v * size)?)?;
        }
        let width = (self.width * scale.numerator()).div_ceil(scale.denominator());
        let row = width.next_multiple_of(16);
        samples
            .checked_add(row * MAX_COMPONENTS)?
            .checked_mul(size_of::<i16>())?
            // The row that is handed out, and one of RGB.
            .checked_add(width * (MAX_COMPONENTS + 3))
    }

    /// What a decode to `output` by rows holds, with truncated files refused
    /// or not. `bands` is what a decode in bands holds of the coefficients,
    /// when it is done that way.
    pub(crate) fn rows(
        &self,
        output: ColorSpace,
        refuse: bool,
        bands: Option<usize>,
    ) -> Option<RowsPlan> {
        let samples = self.samples(Some(output))?;
        let coefficients = match bands {
            Some(bands) => bands,
            None => self.coefficients()?,
        };
        // With truncated files refused, as many rows again wait for the next.
        let output = samples
            .rows
            .checked_mul(1 + usize::from(refuse))?
            .checked_add(samples.convert)?;
        Some(RowsPlan {
            bands: bands.is_some(),
            coefficients,
            samples: samples.work,
            output,
        })
    }

    /// What a decode of this progressive frame holds of the coefficients, for
    /// a file of at most `max_scans` scans.
    pub(crate) fn coefficient_memory(&self, max_scans: usize) -> Option<CoefficientMemory> {
        CoefficientMemory::new(
            (self.width, self.height),
            self.factors(),
            self.mcus(),
            max_scans,
        )
    }
}

impl<T: ZByteReaderTrait> JpegDecoder<T> {
    /// What [`decode_rows`](Self::decode_rows) will hold for this file with
    /// the options and settings the decoder has now. No memory is allocated.
    ///
    /// `None` before [`decode_headers`](Self::decode_headers), at a reduced
    /// size, where the samples of the whole image are held, and for a file
    /// that states its height after its first scan, where the output is.
    #[must_use]
    pub fn rows_plan(&self) -> Option<RowsPlan> {
        self.input_colorspace()?;
        if self.options.jpeg_get_scale().is_some() || self.scan_starts_with_unknown_height() {
            return None;
        }
        let frame = PlanFrame::new(
            (usize::from(self.info.width), usize::from(self.info.height)),
            self.components
                .iter()
                .map(|c| (c.horizontal_sample, c.vertical_sample)),
            (
                self.is_progressive,
                usize::from(self.num_scans) == self.components.len(),
            ),
            self.input_colorspace,
        )?;
        let (across, down) = frame.mcus();
        let bands = if self.is_progressive && self.wants_bands(across, down) {
            Some(self.coefficient_memory(across, down)?.bands)
        } else {
            None
        };
        frame.rows(
            self.options.jpeg_get_out_colorspace(),
            self.refuse_truncated(),
            bands,
        )
    }
}
