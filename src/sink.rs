//! Where decoded pixels go: one whole-image buffer, a callback that receives
//! each output row as soon as it is colour converted, or a callback that
//! receives each component's samples before upsampling and conversion.

use core::ops::ControlFlow;

use crate::JpegDecoder;
use crate::alloc_util::try_resize_preserving;
use crate::bytestream::ZByteReaderTrait;
use crate::colorspace::ColorSpace;
use crate::components::SampleRatios;
use crate::decoder::{MAX_COMPONENTS, PlaneInfo};
use crate::errors::DecodeErrors;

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

fn flow(f: ControlFlow<()>) -> Result<(), DecodeErrors> {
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
    /// One MCU row of output, allocated on first use (row count is only
    /// known once the component parameters are set up).
    pub(crate) window: Vec<u8>,
    pub(crate) row_bytes: usize,
    pub(crate) rows_left: usize,
    /// Bytes of the whole image.
    pub(crate) len: usize,
    pub(crate) fill: Fill,
    pub(crate) f: &'a mut RowFn<'a>,
    /// With truncated images refused: the rows of the last MCU row
    /// processed, held until the next MCU row decodes without running out
    /// of data (or the whole decode succeeds), since the upsampling of an
    /// MCU row's lower rows reads the next MCU row. `None` hands rows over
    /// as soon as they are written.
    pub(crate) held: Option<HeldRows>,
}

/// Rows that wait for the next MCU row.
#[derive(Default)]
pub(crate) struct HeldRows {
    /// Trades places with the window, so that no row is copied.
    buf: Vec<u8>,
    /// Bytes of `buf` that are rows.
    len: usize,
}

pub(crate) struct PlaneSink<'a> {
    pub(crate) f: &'a mut PlaneFn<'a>,
    pub(crate) layout: [PlaneInfo; MAX_COMPONENTS],
    pub(crate) components: usize,
    /// One MCU row of one component.
    pub(crate) window: Vec<u8>,
    /// Rows handed over of each component.
    pub(crate) done: [usize; MAX_COMPONENTS],
}

impl PlaneSink<'_> {
    /// Hand over `rows` rows of `component` from the start of the window.
    fn emit(&mut self, component: usize, rows: usize) -> Result<(), DecodeErrors> {
        let width = self.layout[component].width;
        let first_row = self.done[component];
        self.done[component] += rows;
        flow((self.f)(PlaneRows {
            component,
            width,
            first_row,
            rows,
            stride: width,
            samples: &self.window[..rows * width],
        }))
    }

    fn rows_left(&self, component: usize) -> usize {
        self.layout[component].height - self.done[component].min(self.layout[component].height)
    }

    /// Mid grey for every row the data did not reach.
    fn fill_rest(&mut self) -> Result<(), DecodeErrors> {
        for component in 0..self.components {
            let step = 8 * self.layout[component].vertical_sampling_factor;
            while self.rows_left(component) > 0 {
                let rows = self.rows_left(component).min(step);
                let len = rows * self.layout[component].width;
                self.window.clear();
                try_resize_preserving(
                    &mut self.window,
                    len,
                    128,
                    "Could not allocate the plane window",
                )?;
                self.emit(component, rows)?;
            }
        }
        Ok(())
    }
}

const NO_ROOM_FOR_HELD: DecodeErrors =
    DecodeErrors::FormatStatic("Could not allocate the held rows");

impl RowSink<'_> {
    /// Hand over the held rows: the data after them decoded.
    pub(crate) fn release(&mut self) -> Result<(), DecodeErrors> {
        if let Some(held) = &mut self.held {
            if self.row_bytes > 0 {
                for row in held.buf[..held.len].chunks_exact(self.row_bytes) {
                    flow((self.f)(row))?;
                }
            }
            held.len = 0;
        }
        Ok(())
    }

    /// Hand over the first `written` bytes of the window, or hold them.
    fn emit_window(&mut self, written: usize) -> Result<(), DecodeErrors> {
        if self.row_bytes == 0 {
            return Ok(());
        }
        match &mut self.held {
            Some(held) if held.len == 0 => {
                core::mem::swap(&mut held.buf, &mut self.window);
                held.len = written;
            }
            Some(held) => {
                held.buf.truncate(held.len);
                held.buf
                    .try_reserve_exact(written)
                    .map_err(|_| NO_ROOM_FOR_HELD)?;
                held.buf.extend_from_slice(&self.window[..written]);
                held.len += written;
            }
            None => {
                for row in self.window[..written].chunks_exact(self.row_bytes) {
                    flow((self.f)(row))?;
                }
            }
        }
        self.rows_left -= written / self.row_bytes;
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
                r.release()?;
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
                r.release()?;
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
    /// `post_process` into the sink: straight into the whole buffer, or into
    /// the one-MCU-row window, whose rows then go to the callback.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn post_process_into(
        &mut self,
        sink: &mut Sink<'_>,
        i: usize,
        mcu_height: usize,
        width: usize,
        padded_width: usize,
        pixels_written: &mut usize,
        upsampler_scratch: &mut [i16],
    ) -> Result<(), DecodeErrors> {
        let row_bytes = width * self.options.jpeg_get_out_colorspace().num_components();
        match sink {
            Sink::Whole(w) => {
                self.post_process(
                    w.buf,
                    row_bytes,
                    i,
                    mcu_height,
                    width,
                    padded_width,
                    pixels_written,
                    upsampler_scratch,
                )?;
                w.done = w.done.max(*pixels_written).min(w.buf.len());
                Ok(())
            }
            Sink::Rows(r) => {
                // This MCU row decoded, so the rows of the one before it are
                // final.
                r.release()?;
                let n = self.window_rows(r)?;
                let mut written = 0;
                self.post_process(
                    &mut r.window[..n * r.row_bytes],
                    row_bytes,
                    i,
                    mcu_height,
                    width,
                    padded_width,
                    &mut written,
                    upsampler_scratch,
                )?;
                r.emit_window(written)?;
                *pixels_written += written;
                Ok(())
            }
            Sink::Planes(p) => {
                for component in 0..p.components {
                    self.plane_rows_into(p, component)?;
                }
                Ok(())
            }
        }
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
        try_resize_preserving(
            &mut sink.window,
            rows * width,
            0,
            "Could not allocate the plane window",
        )?;
        for (to, from) in sink
            .window
            .chunks_exact_mut(width)
            .zip(source.raw_coeff.chunks_exact(stride))
        {
            for (to, from) in to.iter_mut().zip(from) {
                // The inverse transform clamps its samples to 0..=255.
                *to = *from as u8;
            }
        }
        sink.emit(component, rows)
    }

    /// Size the window for the most rows one MCU row of input can finish,
    /// and return how many of them the image still has.
    fn window_rows(&self, r: &mut RowSink<'_>) -> Result<usize, DecodeErrors> {
        let v = match self.info.sample_ratio {
            SampleRatios::Generic(_, v) => v.max(self.v_max),
            _ => self.v_max,
        };
        // One MCU row, plus the row(s) a vertically upsampled image holds
        // back from the previous MCU row and emits with the last one.
        let held_back = self
            .components
            .iter()
            .any(|c| matches!(c.sample_ratio, SampleRatios::HV | SampleRatios::V));
        let rows = (8 + usize::from(held_back)) * self.coeff.max(1) * v.max(1);
        let n = rows.min(r.rows_left);
        let len = n * r.row_bytes;
        if r.window.len() < len {
            try_resize_preserving(&mut r.window, len, 0, "Could not allocate the row window")?;
        }
        Ok(n)
    }

    /// The scan ended early: output the rows a vertically upsampled image
    /// holds back from its last whole MCU row (`delayed`).
    pub(crate) fn flush_into(
        &mut self,
        sink: &mut Sink<'_>,
        delayed: bool,
        width: usize,
        padded_width: usize,
        pixels_written: &mut usize,
        upsampler_scratch: &mut [i16],
    ) -> Result<(), DecodeErrors> {
        if !delayed {
            return Ok(());
        }
        let row_bytes = width * self.options.jpeg_get_out_colorspace().num_components();
        match sink {
            Sink::Whole(w) => {
                self.flush_delayed_rows(
                    w.buf,
                    row_bytes,
                    width,
                    padded_width,
                    pixels_written,
                    upsampler_scratch,
                )?;
                w.done = w.done.max(*pixels_written).min(w.buf.len());
            }
            Sink::Rows(r) => {
                r.release()?;
                let n = self.window_rows(r)?;
                let mut written = 0;
                self.flush_delayed_rows(
                    &mut r.window[..n * r.row_bytes],
                    row_bytes,
                    width,
                    padded_width,
                    &mut written,
                    upsampler_scratch,
                )?;
                r.emit_window(written)?;
                *pixels_written += written;
            }
            // Planes hold no row back.
            Sink::Planes(_) => {}
        }
        self.pixels_decoded = *pixels_written;
        Ok(())
    }
}
