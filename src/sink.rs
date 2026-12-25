//! Where decoded pixels go: one whole-image buffer, a callback that receives
//! each output row as soon as it is colour converted, or a callback that
//! receives each component's samples before upsampling and conversion.

use core::ops::ControlFlow;

use crate::JpegDecoder;
use crate::alloc_util::try_resize_preserving;
use crate::bytestream::ZByteReaderTrait;
use crate::colorspace::ColorSpace;
use crate::decoder::{MAX_COMPONENTS, PlaneInfo};
use crate::errors::DecodeErrors;
use crate::rows::{McuRow, RowsOut};

pub(crate) enum Sink<'a> {
    Whole(WholeSink<'a>),
    Rows(RowSink<'a>),
    Planes(PlaneSink<'a>),
}

/// The callback of the row decodes. `Break` stops the decode.
pub(crate) type RowFn<'a> = dyn FnMut(&[u8]) -> ControlFlow<()> + 'a;

/// The callback of the plane decode. `Break` stops the decode.
pub(crate) type PlaneFn<'a> = dyn FnMut(PlaneRows<'_>) -> ControlFlow<()> + 'a;

/// Some rows of one component, as [`JpegDecoder::decode_planes`] hands them
/// over: 8-bit samples after the inverse transform, before upsampling and
/// colour conversion.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct PlaneRows<'a> {
    /// The component's position in the frame header.
    pub component: usize,
    /// Samples in a row: `ceil(image_width * h / h_max)`.
    pub width: usize,
    /// The component's row that `samples` starts at.
    pub first_row: usize,
    /// How many rows there are.
    pub rows: usize,
    /// Bytes from the start of one row to the start of the next.
    pub stride: usize,
    /// `rows * stride` bytes.
    pub samples: &'a [u8],
}

pub(crate) fn flow(f: ControlFlow<()>) -> Result<(), DecodeErrors> {
    match f {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(DecodeErrors::Cancelled),
    }
}

/// The pixel written where the stream gave no data: mid grey, with an
/// opaque alpha byte when the output has one.
#[derive(Clone, Copy)]
pub(crate) struct Fill {
    px: [u8; 4],
    n: usize,
}

impl Fill {
    pub(crate) fn new(colorspace: ColorSpace) -> Fill {
        let n = colorspace.num_components().clamp(1, 4);
        let mut px = [128_u8; 4];
        if let Some(a) = colorspace.alpha_position()
            && a < n
        {
            px[a] = 255;
        }
        Fill { px, n }
    }

    /// Fill `out`, whose first byte is byte `offset` of the image.
    fn paint(&self, out: &mut [u8], offset: usize) {
        for (k, b) in out.iter_mut().enumerate() {
            *b = self.px[(offset + k) % self.n];
        }
    }
}

pub(crate) struct WholeSink<'a> {
    pub(crate) buf: &'a mut [u8],
    /// Bytes from the start of `buf` that hold decoded (or filled) output.
    pub(crate) done: usize,
    pub(crate) fill: Fill,
}

pub(crate) struct RowSink<'a> {
    /// The rows being written, two at the most, allocated on first use.
    pub(crate) window: Vec<u8>,
    pub(crate) row_bytes: usize,
    pub(crate) rows_left: usize,
    /// Bytes of the whole image.
    pub(crate) len: usize,
    pub(crate) fill: Fill,
    pub(crate) f: &'a mut RowFn<'a>,
    /// Truncated images are refused: an MCU row waits, as samples, until the
    /// next one decodes without running out of data (or the whole decode
    /// succeeds). Otherwise its rows go out as soon as it is decoded.
    pub(crate) hold: bool,
    /// The MCU row that waits. Its samples are in `Components::held`, or in
    /// `Components::raw_coeff` while no later MCU row is decoded.
    pub(crate) waiting: Option<Waiting>,
}

/// An MCU row that waits for the next one, and the size of its rows.
#[derive(Clone, Copy)]
pub(crate) struct Waiting {
    at: McuRow,
    width: usize,
    padded_width: usize,
}

pub(crate) struct PlaneSink<'a> {
    pub(crate) f: &'a mut PlaneFn<'a>,
    pub(crate) layout: [PlaneInfo; MAX_COMPONENTS],
    pub(crate) components: usize,
    /// Mid grey rows, for those that the data did not reach.
    pub(crate) window: Vec<u8>,
    /// Rows handed over of each component.
    pub(crate) done: [usize; MAX_COMPONENTS],
}

impl PlaneSink<'_> {
    fn rows_left(&self, component: usize) -> usize {
        self.layout[component].height - self.done[component].min(self.layout[component].height)
    }

    /// Mid grey for every row the data did not reach, an MCU row of every
    /// component at a time as the rows before them.
    fn fill_rest(&mut self) -> Result<(), DecodeErrors> {
        while !(0..self.components).all(|component| self.rows_left(component) == 0) {
            for component in 0..self.components {
                let step = match self.components {
                    // Its MCU is one block, whatever its factors.
                    1 => 8,
                    _ => 8 * self.layout[component].vertical_sampling_factor,
                };
                let rows = self.rows_left(component).min(step);
                if rows == 0 {
                    continue;
                }
                let len = rows * self.layout[component].width;
                self.window.clear();
                try_resize_preserving(
                    &mut self.window,
                    len,
                    128,
                    "Could not allocate the plane window",
                )?;
                let plane = &self.layout[component];
                flow((self.f)(PlaneRows {
                    component,
                    width: plane.width,
                    first_row: self.done[component],
                    rows,
                    stride: plane.width,
                    samples: &self.window,
                }))?;
                self.done[component] += rows;
            }
        }
        Ok(())
    }
}

impl RowSink<'_> {
    /// Room for `rows` rows, to be handed over with [`emit`](Self::emit).
    pub(crate) fn window(&mut self, rows: usize) -> Result<&mut [u8], DecodeErrors> {
        let len = rows * self.row_bytes;
        if self.window.len() < len {
            try_resize_preserving(
                &mut self.window,
                len,
                0,
                "Could not allocate the row window",
            )?;
        }
        Ok(&mut self.window[..len])
    }

    /// Hand over the first `rows` rows of the window.
    pub(crate) fn emit(&mut self, rows: usize) -> Result<(), DecodeErrors> {
        for row in self.window.chunks_exact(self.row_bytes).take(rows) {
            self.rows_left -= 1;
            flow((self.f)(row))?;
        }
        Ok(())
    }
}

impl Sink<'_> {
    /// The output leaves as it is decoded, instead of filling one buffer.
    pub(crate) fn is_streamed(&self) -> bool {
        !matches!(self, Sink::Whole(_))
    }

    /// Every component's samples are wanted, whatever the output colour space.
    pub(crate) fn is_planes(&self) -> bool {
        matches!(self, Sink::Planes(_))
    }

    /// The first `written` bytes were output by an earlier call that this
    /// one continues.
    pub(crate) fn resume_at(&mut self, written: usize) {
        if let Sink::Whole(w) = self {
            w.done = written.min(w.buf.len());
        }
    }

    /// Bytes this sink takes in all.
    pub(crate) fn len(&self) -> usize {
        match self {
            Sink::Whole(w) => w.buf.len(),
            Sink::Rows(r) => r.len,
            Sink::Planes(p) => p.layout[..p.components]
                .iter()
                .map(|plane| plane.width * plane.height)
                .sum(),
        }
    }

    /// The image has fewer bytes than the buffer was sized for: its height
    /// was only declared after the scan.
    pub(crate) fn shrink(&mut self, len: usize) {
        if let Sink::Whole(w) = self
            && len < w.buf.len()
        {
            let buf = core::mem::take(&mut w.buf);
            w.buf = &mut buf[..len];
            w.done = w.done.min(len);
        }
    }

    /// Output the rest of the image as the single pixel `px`, an MCU row at
    /// a time.
    pub(crate) fn repeat_pixel(
        &mut self,
        px: &[u8],
        pixels_written: &mut usize,
        stripe_bytes: usize,
        mut poll: impl FnMut(usize) -> Result<(), DecodeErrors>,
    ) -> Result<(), DecodeErrors> {
        let uniform = px.iter().all(|&sample| sample == px[0]);
        let paint = |out: &mut [u8]| {
            if uniform {
                out.fill(px[0]);
            } else {
                for destination in out.chunks_exact_mut(px.len()) {
                    destination.copy_from_slice(px);
                }
            }
        };
        match self {
            Sink::Whole(w) => {
                if let Some(rest) = w.buf.get_mut(*pixels_written..) {
                    for stripe in rest.chunks_mut(stripe_bytes.max(1)) {
                        poll(*pixels_written)?;
                        paint(stripe);
                        *pixels_written += stripe.len();
                        w.done = *pixels_written;
                    }
                }
            }
            Sink::Rows(r) => {
                debug_assert!(r.waiting.is_none());
                let mut row = vec![0; r.row_bytes];
                paint(&mut row);
                for k in 0..r.rows_left {
                    if k % 8 == 0 {
                        poll(*pixels_written)?;
                    }
                    flow((r.f)(&row))?;
                    *pixels_written += row.len();
                }
                r.rows_left = 0;
            }
            Sink::Planes(p) => p.fill_rest()?,
        }
        Ok(())
    }

    /// Fill everything not yet output with the `Fill` pixel: the whole
    /// buffer from byte `written` (or from what was already output, if
    /// further), or every row not yet handed over.
    pub(crate) fn fill_rest(&mut self, written: usize) -> Result<(), DecodeErrors> {
        match self {
            Sink::Whole(w) => {
                let from = written.max(w.done);
                if let Some(v) = w.buf.get_mut(from..) {
                    w.fill.paint(v, from);
                }
                w.done = w.buf.len();
            }
            Sink::Rows(r) => {
                debug_assert!(r.waiting.is_none());
                if r.rows_left == 0 {
                    return Ok(());
                }
                let mut row = vec![0_u8; r.row_bytes];
                r.fill.paint(&mut row, 0);
                for _ in 0..r.rows_left {
                    flow((r.f)(&row))?;
                }
                r.rows_left = 0;
            }
            Sink::Planes(p) => p.fill_rest()?,
        }
        Ok(())
    }

    /// Every byte (or every row) has been output.
    pub(crate) fn complete(&self) -> bool {
        match self {
            Sink::Whole(w) => w.done >= w.buf.len(),
            Sink::Rows(r) => r.rows_left == 0,
            Sink::Planes(p) => (0..p.components).all(|component| p.rows_left(component) == 0),
        }
    }

    /// End of a successful decode: whatever the stream did not reach is
    /// filled, so the whole image (or every row) has been output.
    pub(crate) fn finish(&mut self) -> Result<(), DecodeErrors> {
        match self {
            Sink::Whole(w) => {
                let done = w.done;
                self.fill_rest(done)
            }
            Sink::Rows(_) | Sink::Planes(_) => self.fill_rest(0),
        }
    }
}

impl<T: ZByteReaderTrait> JpegDecoder<T> {
    /// Hand the MCU row `at`, whose samples are in the components' buffers,
    /// to the sink. With truncated images refused, a row sink gets the one
    /// before it instead, whose samples trade places with these.
    pub(crate) fn post_process_into(
        &mut self,
        sink: &mut Sink<'_>,
        at: McuRow,
        width: usize,
        padded_width: usize,
        pixels_written: &mut usize,
    ) -> Result<(), DecodeErrors> {
        match sink {
            Sink::Whole(w) => {
                let row_bytes = width * self.options.jpeg_get_out_colorspace().num_components();
                self.post_process(w.buf, row_bytes, at, width, padded_width, pixels_written)?;
                w.done = w.done.max(*pixels_written).min(w.buf.len());
            }
            Sink::Rows(r) => {
                self.extend_edges(at.index, width)?;
                let row = Waiting {
                    at,
                    width,
                    padded_width,
                };
                let ready = if r.hold {
                    for component in &mut self.components {
                        core::mem::swap(&mut component.raw_coeff, &mut component.held);
                    }
                    r.waiting.replace(row)
                } else {
                    Some(row)
                };
                self.output_rows(r, ready, pixels_written)?;
                for component in self.components.iter_mut().filter(|_| r.hold) {
                    let len = component.held.len();
                    if component.raw_coeff.len() != len {
                        try_resize_preserving(
                            &mut component.raw_coeff,
                            len,
                            0,
                            "Could not allocate MCU raw coefficient buffer",
                        )?;
                    }
                }
            }
            Sink::Planes(p) => {
                for component in 0..p.components {
                    self.plane_rows_into(p, component)?;
                }
            }
        }
        Ok(())
    }

    /// Convert and hand over the rows of `row`, whose samples are in the
    /// components' buffers with their edges.
    fn output_rows(
        &mut self,
        sink: &mut RowSink<'_>,
        row: Option<Waiting>,
        pixels_written: &mut usize,
    ) -> Result<(), DecodeErrors> {
        let Some(row) = row else { return Ok(()) };
        let rows_left = sink.rows_left;
        self.finish_rows(
            &mut RowsOut::Sink(sink),
            row.at,
            row.width,
            row.padded_width,
        )?;
        *pixels_written += (rows_left - sink.rows_left) * sink.row_bytes;
        Ok(())
    }

    /// Hand over the MCU row that waits, if one does: the data after it
    /// decoded, or the whole image did. Its samples are then in the
    /// components' buffers again.
    pub(crate) fn release_rows(
        &mut self,
        sink: &mut Sink<'_>,
        pixels_written: &mut usize,
    ) -> Result<(), DecodeErrors> {
        if let Sink::Rows(r) = sink
            && let Some(row) = r.waiting.take()
        {
            for component in &mut self.components {
                core::mem::swap(&mut component.raw_coeff, &mut component.held);
            }
            self.output_rows(r, Some(row), pixels_written)?;
        }
        Ok(())
    }

    /// Hand over the MCU row of `component` that is in its sample buffer.
    fn plane_rows_into(
        &self,
        sink: &mut PlaneSink<'_>,
        component: usize,
    ) -> Result<(), DecodeErrors> {
        const MISSING: DecodeErrors = DecodeErrors::FormatStatic("Missing component samples");
        let source = self.components.get(component).ok_or(MISSING)?;
        let width = sink.layout[component].width;
        let stride = source.width_stride;
        if stride < width || width == 0 {
            return Err(MISSING);
        }
        let rows = (source.raw_coeff.len() / stride).min(sink.rows_left(component));
        if rows == 0 {
            return Ok(());
        }
        let first_row = sink.done[component];
        sink.done[component] += rows;
        flow((sink.f)(PlaneRows {
            component,
            width,
            first_row,
            rows,
            stride,
            samples: &source.raw_coeff[..rows * stride],
        }))
    }

    /// The scan ended early: output the MCU row that waits, and the rows a
    /// vertically upsampled image holds back from its last whole MCU row
    /// (`delayed`).
    pub(crate) fn flush_into(
        &mut self,
        sink: &mut Sink<'_>,
        delayed: bool,
        width: usize,
        padded_width: usize,
        pixels_written: &mut usize,
    ) -> Result<(), DecodeErrors> {
        self.release_rows(sink, pixels_written)?;
        if !delayed {
            return Ok(());
        }
        match sink {
            Sink::Whole(w) => {
                let stride = width * self.options.jpeg_get_out_colorspace().num_components();
                let mut out = RowsOut::Buffer {
                    pixels: w.buf,
                    stride,
                    at: *pixels_written,
                };
                self.flush_delayed_rows(&mut out, width, padded_width)?;
                if let RowsOut::Buffer { at, .. } = out {
                    *pixels_written = at;
                }
                w.done = w.done.max(*pixels_written).min(w.buf.len());
            }
            Sink::Rows(r) => {
                let rows_left = r.rows_left;
                self.flush_delayed_rows(&mut RowsOut::Sink(r), width, padded_width)?;
                *pixels_written += (rows_left - r.rows_left) * r.row_bytes;
            }
            // Planes hold no row back.
            Sink::Planes(_) => {}
        }
        self.pixels_decoded = *pixels_written;
        Ok(())
    }
}
