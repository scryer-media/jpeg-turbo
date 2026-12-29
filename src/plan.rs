//! What a decode by rows holds in memory, stated before it starts.

use crate::JpegDecoder;
use crate::bytestream::ZByteReaderTrait;
use crate::colorspace::ColorSpace;
use crate::decoder::MAX_COMPONENTS;
use crate::mcu::DCT_BLOCK;
use crate::mcu_prog_band::CoefficientMemory;
use crate::options::JpegScale;
use crate::scaled::{scaled_block_size, scaled_bytes};
use crate::threads::{Source, thread_bytes};
use crate::worker::goes_through_rgb;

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
    /// What the threads of [`JpegDecoder::set_threads`] hold beside that: a few
    /// MCU rows each. 0 for a decode on one thread, and for one in bands whose
    /// first pass holds more than its second does with them.
    pub threads: usize,
}

impl RowsPlan {
    /// The sum of the buffers.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.coefficients
            .saturating_add(self.samples)
            .saturating_add(self.output)
            .saturating_add(self.threads)
    }
}

/// Where the output of a decode goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Emit {
    /// Into the caller's buffer.
    Buffer(ColorSpace),
    /// Handed out in rows. An MCU row waits for the next one when truncated
    /// files are refused.
    Rows { output: ColorSpace, waiting: bool },
    /// Handed out as rows of every component as they are stored.
    Planes,
}

impl Emit {
    pub(crate) const fn colorspace(self) -> Option<ColorSpace> {
        match self {
            Self::Buffer(output) | Self::Rows { output, .. } => Some(output),
            Self::Planes => None,
        }
    }

    const fn waits(self) -> bool {
        matches!(self, Self::Rows { waiting: true, .. })
    }
}

/// The buffers that making the rows of an MCU row takes, in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RowBuffers {
    /// The samples of the components that the output needs.
    pub(crate) row: usize,
    /// Those of all components.
    pub(crate) every: usize,
    /// The samples kept for the MCU row after it.
    pub(crate) kept: usize,
    /// What upsampling works in.
    pub(crate) work: usize,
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
        if self.progressive
            && let Some(memory) = self.coefficient_memory(0)
        {
            return Some(memory.planes);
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
    pub(crate) fn luma_from_all(&self, output: ColorSpace) -> bool {
        self.components > 1
            && output == ColorSpace::Luma
            && (self.factors[0] != self.largest() || !matches!(self.colorspace, ColorSpace::YCbCr))
    }

    /// The RGB that converting a row of `width` pixels to `output` goes
    /// through, in bytes. Everything that converts rows at the same time has
    /// one of its own.
    pub(crate) fn rgb_row(&self, output: Option<ColorSpace>, width: usize) -> Option<usize> {
        match output {
            Some(output) if goes_through_rgb(self.colorspace, output) => width.checked_mul(3),
            _ => Some(0),
        }
    }

    /// The samples of a decode: one MCU row of every component that is needed,
    /// another one if it waits for the next, and what upsampling takes.
    /// `None` when a size overflows.
    fn samples(&self, emit: Emit) -> Option<usize> {
        let buffers = self.row_buffers(emit)?;
        let held = 1 + usize::from(emit.waits());
        let rows = buffers.row.checked_mul(held)?;
        rows.checked_add(buffers.kept)?.checked_add(buffers.work)
    }

    /// The buffers that making the rows of an MCU row takes.
    pub(crate) fn row_buffers(&self, emit: Emit) -> Option<RowBuffers> {
        let (h_max, v_max) = self.largest();
        let (across, _) = self.mcus();
        let output = emit.colorspace();
        let luma_alone = output == Some(ColorSpace::Luma) && !self.luma_from_all(ColorSpace::Luma);
        // Each row of samples gives one of output, as it is.
        let same_size = h_max * v_max == 1 || luma_alone;
        // Vertical interpolation, by a factor of two, reads the rows around.
        let down = self.factors().iter().any(|&(_, v)| v * 2 == v_max);
        let mut buffers = RowBuffers::default();
        // The sums of two rows, for interpolation both ways.
        let mut sums = 0_usize;
        for (index, &(h, v)) in self.factors().iter().enumerate() {
            let stride = across.checked_mul(8 * h)?;
            let needed = output.is_none_or(|output| {
                index < output.num_components()
                    || self.components == 4
                    || self.luma_from_all(output)
            });
            let row = stride.checked_mul(8 * v)?;
            buffers.every = buffers.every.checked_add(row)?;
            if needed {
                buffers.row = buffers.row.checked_add(row)?;
            }
            if output.is_none() {
                continue;
            }
            if same_size {
                if needed {
                    let line = stride.checked_mul(size_of::<i16>())?;
                    buffers.work = buffers.work.checked_add(line)?;
                }
                continue;
            }
            let (right, below) = (h_max.div_ceil(h), v_max.div_ceil(v));
            if down && needed {
                // The rows kept for the next MCU row, of a byte a sample.
                let kept = v + usize::from(below == 2);
                buffers.kept = buffers.kept.checked_add(stride.checked_mul(kept)?)?;
            }
            // The rows that are read, and those that are made of them.
            let rows = match (right, below) {
                (1 | 2, 2) => 3 + right * below,
                (1, _) => 2,
                _ => 1 + right,
            };
            let lanes = stride.checked_mul(rows * size_of::<i16>())?;
            buffers.work = buffers.work.checked_add(lanes)?;
            if (right, below) == (2, 2) {
                sums = sums.max(stride.checked_mul(2 * size_of::<i16>())?);
            }
        }
        buffers.work = buffers.work.checked_add(sums)?;
        Some(buffers)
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

    /// What a decode holds. `bands` is there when it is done in bands. `threads` is what the decoder
    /// may use.
    pub(crate) fn plan(
        &self,
        emit: Emit,
        scale: Option<JpegScale>,
        bands: Option<CoefficientMemory>,
        threads: usize,
    ) -> Option<RowsPlan> {
        let coefficients = match bands {
            Some(memory) => memory.bands,
            None => self.coefficients()?,
        };
        let (samples, output) = if let Some(scale) = scale {
            scaled_bytes(self, emit, scale)?
        } else {
            let output = match emit {
                Emit::Buffer(_) | Emit::Planes => 0,
                // Two rows being converted, or one of a colour that repeats.
                Emit::Rows { output, .. } => self.width.checked_mul(output.num_components() * 3)?,
            };
            // Some conversions go through RGB.
            let rgb = match emit.colorspace() {
                Some(_) if self.colorspace != ColorSpace::YCbCr => self.width.checked_mul(3)?,
                _ => 0,
            };
            (self.samples(emit)?, output.checked_add(rgb)?)
        };
        let source = match (self.progressive, bands) {
            (true, None) => Some(Source::Whole),
            (true, Some(_)) => Some(Source::Bands),
            (false, _) => self.one_scan.then_some(Source::Baseline),
        };
        let threads = match source {
            Some(source) if scale.is_none() => thread_bytes(self, emit, source, threads)?,
            _ => 0,
        };
        // In bands the threads start with the second pass.
        let spare = bands.map_or(0, |memory| memory.spare);
        Some(RowsPlan {
            bands: bands.is_some(),
            threads: threads.saturating_sub(spare),
            coefficients,
            samples,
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
    /// What the memory of this decode follows from, once the headers are
    /// decoded.
    pub(crate) fn plan_frame(&self) -> Option<PlanFrame> {
        PlanFrame::new(
            (usize::from(self.info.width), usize::from(self.info.height)),
            self.components
                .iter()
                .map(|c| (c.horizontal_sample, c.vertical_sample)),
            (
                self.is_progressive,
                usize::from(self.num_scans) == self.components.len(),
            ),
            self.input_colorspace,
        )
    }

    /// What [`decode_rows`](Self::decode_rows) will hold for this file with
    /// the options and settings the decoder has now. No memory is allocated.
    ///
    /// `None` before [`decode_headers`](Self::decode_headers), and for a file
    /// that states its height after its first scan, whose whole output is held.
    #[must_use]
    pub fn rows_plan(&self) -> Option<RowsPlan> {
        self.input_colorspace()?;
        if self.scan_starts_with_unknown_height() {
            return None;
        }
        let frame = self.plan_frame()?;
        let (across, down) = frame.mcus();
        let bands = if self.is_progressive && self.wants_bands(across, down) {
            Some(self.coefficient_memory(across, down)?)
        } else {
            None
        };
        frame.plan(
            Emit::Rows {
                output: self.options.jpeg_get_out_colorspace(),
                waiting: self.refuse_truncated(),
            },
            self.options.jpeg_get_scale(),
            bands,
            self.threads,
        )
    }
}
