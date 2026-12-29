//! A decode divided among threads.
//!
//! Entropy decoding stays on the caller's thread: each code starts where the
//! one before it ends. What follows it, the inverse transform, upsampling and
//! colour conversion, is done by the MCU row, and here by jobs of a few MCU
//! rows that other threads take.
//!
//! A job owns the buffers it needs, its slot. There are a fixed number of
//! slots, so a decode holds a fixed number of MCU rows whatever the image's
//! height. The caller's thread fills slots, takes finished ones back in the
//! order of the image, and hands their rows out itself. When no slot is free it
//! does a job like the others, so the decode also ends when no thread could be
//! started.
//!
//! Upsampling downwards reads across the edge between two jobs. Each job
//! therefore transforms its lowest MCU row first and hands the samples that the
//! next job reads over, its seam, before it waits for the seam of the job above.
//!
//! All this covers the MCU rows that decode without anything unusual. From the
//! first one that does not, and for the last one of the image, the loop that
//! decodes without threads goes on, from the state that it would have had. So
//! damaged files give the same rows and the same errors.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use crate::JpegDecoder;
use crate::alloc_util::{try_resize_preserving, try_vec_filled, try_vec_with_capacity};
use crate::bitstream::BitStream;
use crate::bytestream::ZByteReaderTrait;
use crate::cancel::Debounced;
use crate::components::Components;
use crate::decoder::{MAX_COMPONENTS, ProgressiveCoefficients};
use crate::errors::DecodeErrors;
use crate::mcu::DCT_BLOCK;
use crate::mcu_prog_band::Bands;
use crate::plan::{Emit, PlanFrame};
use crate::rows::{McuRow, RowMaker, RowsOut, seam_len};
use crate::sink::{PlaneSink, RowSink, Sink, flow};
use crate::transform::{SmoothingSource, Transform};

const NO_ROOM: &str = "Could not allocate the buffers of a thread";
const STOPPED: DecodeErrors = DecodeErrors::FormatStatic("A decoding thread stopped");

/// Below this many pixels an image is decoded on the caller's thread alone:
/// starting threads would take longer than they save.
#[cfg(not(any(test, fuzzing)))]
const LEAST_PIXELS: usize = 1 << 17;
/// Each thread after the second needs this many more.
const THREAD_PIXELS: usize = 1 << 19;
/// A job has at least this many pixels, or handing it over would cost too much.
const JOB_PIXELS: usize = 12_000;
/// The entropy decoding of a baseline image keeps about this many threads
/// busy, its own included.
const MOST_BASELINE: usize = 3;
/// That of a progressive one leaves little for others to do.
const MOST_BANDS: usize = 2;
/// With the scans read, the rest takes a fifth of the time.
const MOST_WHOLE: usize = 4;

/// How a decode is divided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Division {
    /// Threads that make rows, with the caller's.
    pub(crate) threads: usize,
    /// Jobs in flight at the most.
    pub(crate) slots: usize,
    /// MCU rows in a job.
    pub(crate) rows: usize,
}

impl Division {
    /// For an image of `width` pixels across and `count` MCU rows of `height`
    /// pixels, on up to `threads` threads. `None` when more than one would not
    /// pay.
    pub(crate) fn new(
        threads: usize,
        width: usize,
        height: usize,
        count: usize,
        kind: Source,
    ) -> Option<Self> {
        let row = width.saturating_mul(height).max(1);
        let pixels = row.saturating_mul(count);
        if threads < 2 || pixels < least_pixels() {
            return None;
        }
        // The last MCU row is not in a job.
        let left = count.checked_sub(1)?;
        let rows = JOB_PIXELS.div_ceil(row).min(left.div_ceil(4)).max(1);
        let jobs = left.div_ceil(rows);
        let most = match kind {
            Source::Baseline => MOST_BASELINE,
            Source::Whole => MOST_WHOLE,
            Source::Bands => MOST_BANDS,
        };
        let paying = if cfg!(any(test, fuzzing)) {
            MOST_WHOLE
        } else {
            2 + pixels / THREAD_PIXELS
        };
        let threads = threads.min(most).min(paying).min(jobs);
        (threads > 1).then_some(Self {
            threads,
            slots: (threads + 1).max(4).min(jobs),
            rows,
        })
    }
}

#[cfg(not(any(test, fuzzing)))]
const fn least_pixels() -> usize {
    LEAST_PIXELS
}

/// The images of the unit tests and of the fuzz targets are small.
#[cfg(any(test, fuzzing))]
const fn least_pixels() -> usize {
    0
}

/// The kinds of [`Feed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Baseline,
    Whole,
    Bands,
}

/// The bytes that the threads of a decode hold beside those of a decode
/// without them. `None` when a size overflows.
pub(crate) fn thread_bytes(
    frame: &PlanFrame,
    emit: Emit,
    source: Source,
    threads: usize,
) -> Option<usize> {
    let (_, v_max) = frame.largest();
    let (_, count) = frame.mcus();
    let Some(division) = Division::new(threads, frame.width, 8 * v_max, count, source) else {
        return Some(0);
    };
    let buffers = frame.row_buffers(emit)?;
    let Division {
        threads,
        slots,
        rows,
    } = division;
    let planes = emit == Emit::Planes;
    // The components of each thread, with the samples of an MCU row.
    let mut each = frame.factors().len() * size_of::<Components>();
    if !planes {
        each = each.checked_add(buffers.row)?.checked_add(buffers.work)?;
        each = each.checked_add(frame.rgb_row(emit.colorspace(), frame.width)?)?;
        if buffers.kept > 0 {
            // The samples of the lowest MCU row, and a seam to hand over.
            let lowest = if rows > 1 { buffers.row } else { 0 };
            each = each.checked_add(lowest)?.checked_add(buffers.kept)?;
        }
    }
    let coefficients = match source {
        Source::Baseline => buffers.row,
        Source::Whole => 0,
        Source::Bands => buffers.every,
    };
    // Two bytes a coefficient, and one a block.
    let coefficients = coefficients
        .checked_mul(2)?
        .checked_add(coefficients / 64)?;
    let made = match emit {
        Emit::Buffer(_) => 0,
        Emit::Rows { output, .. } => {
            (frame.width * output.num_components()).checked_mul(8 * v_max)?
        }
        Emit::Planes => buffers.row,
    };
    let slot = coefficients.checked_add(made)?.checked_mul(rows)?;
    let slot = slot.checked_add(size_of::<Slot>() + 2 * size_of::<Option<Job<'_>>>())?;
    let seams = buffers
        .kept
        .checked_add(size_of::<(usize, PerComponent)>())?;
    each.checked_mul(threads)?
        .checked_add(slot.checked_mul(slots)?)?
        .checked_add(seams.checked_mul(slots + 1)?)
}

/// Where the coefficients come from.
pub(crate) enum Feed<'f> {
    /// The one scan of a baseline image.
    Baseline(&'f mut BitStream),
    /// All scans of a progressive image are read.
    Whole(&'f [ProgressiveCoefficients; MAX_COMPONENTS]),
    /// The scans of a progressive image, an MCU row at a time.
    Bands(&'f mut Bands),
}

/// What a feed did for an MCU row.
enum Fed {
    Row,
    /// The row is for the loop without threads. Nothing of it was read.
    Unusual,
}

/// The MCU rows of an image and the size of its rows.
#[derive(Clone, Copy)]
pub(crate) struct Extent {
    pub(crate) mcu_rows: usize,
    pub(crate) width: usize,
    pub(crate) padded_width: usize,
}

type PerComponent = [Vec<u8>; MAX_COMPONENTS];

/// The buffers of a job.
#[derive(Default)]
struct Slot {
    /// Empty when the coefficients are the whole image's.
    coefficients: [ProgressiveCoefficients; MAX_COMPONENTS],
    /// For an output that is handed out in rows.
    pixels: Vec<u8>,
    /// For an output that is handed out in planes.
    samples: PerComponent,
}

struct Job<'a> {
    index: usize,
    /// The first MCU row.
    first: usize,
    rows: usize,
    slot: Box<Slot>,
    /// Its part of the caller's buffer.
    out: Option<&'a mut [u8]>,
    error: Option<DecodeErrors>,
}

struct State<'a> {
    ready: VecDeque<Job<'a>>,
    /// Finished jobs; job `n` is at `n` modulo the length.
    done: Vec<Option<Job<'a>>>,
    /// Seams, with the number of the job after each; that of job `n` is at `n`
    /// modulo the length.
    seams: Vec<(usize, PerComponent)>,
    /// No job will follow.
    ended: bool,
    /// The decode is given up, or a thread panicked.
    broken: bool,
}

/// What all threads of a decode see.
struct Shared<'a> {
    state: Mutex<State<'a>>,
    /// A job is ready, or none will be.
    ready: Condvar,
    /// A job is finished.
    done: Condvar,
    /// A seam is there.
    seam: Condvar,
    maker: RowMaker,
    transform: Transform<'a>,
    whole: Option<&'a [ProgressiveCoefficients; MAX_COMPONENTS]>,
    extent: Extent,
    row_bytes: usize,
    /// The output is samples, not rows.
    planes: bool,
    /// The lowest rows of an MCU row wait for the next.
    waits: bool,
}

/// Ends the decode for all threads when one of them leaves early.
struct Leave<'s, 'a>(&'s Shared<'a>, bool);

impl Drop for Leave<'_, '_> {
    fn drop(&mut self) {
        let Self(shared, always) = self;
        if *always || thread::panicking() {
            let mut state = shared.lock();
            state.ended = true;
            // The caller's thread leaves with jobs left only when it gives up.
            state.broken |= thread::panicking() || !state.ready.is_empty();
            drop(state);
            shared.ready.notify_all();
            shared.done.notify_all();
            shared.seam.notify_all();
        }
    }
}

impl<'a> Shared<'a> {
    fn lock(&self) -> MutexGuard<'_, State<'a>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next job, once there is one.
    fn next(&self) -> Option<Job<'a>> {
        let mut state = self.lock();
        loop {
            if state.broken {
                return None;
            }
            if let Some(job) = state.ready.pop_front() {
                return Some(job);
            }
            if state.ended {
                return None;
            }
            state = wait(&self.ready, state);
        }
    }

    fn push(&self, job: Job<'a>) {
        self.lock().ready.push_back(job);
        self.ready.notify_one();
    }

    /// Hands over the seam below job `index`, for another buffer.
    fn put_seam(&self, index: usize, seam: &mut PerComponent) {
        let mut state = self.lock();
        let place = index % state.seams.len();
        let (after, there) = &mut state.seams[place];
        *after = index + 1;
        core::mem::swap(there, seam);
        drop(state);
        self.seam.notify_all();
    }

    /// Waits for the seam below job `index` and takes it.
    fn take_seam(&self, index: usize, components: &mut [Components]) -> Result<(), DecodeErrors> {
        let mut state = self.lock();
        let place = index % state.seams.len();
        while state.seams[place].0 != index + 1 {
            if state.broken {
                return Err(STOPPED);
            }
            state = wait(&self.seam, state);
        }
        for (component, seam) in components.iter_mut().zip(&mut state.seams[place].1) {
            core::mem::swap(&mut component.carry, seam);
        }
        Ok(())
    }

    /// Waits for job `index`, and does others meanwhile.
    fn finished(&self, index: usize, maker: &mut Renderer) -> Result<Job<'a>, DecodeErrors> {
        let mut state = self.lock();
        let place = index % state.done.len();
        loop {
            if let Some(job) = state.done[place].take() {
                return Ok(job);
            }
            if state.broken {
                return Err(STOPPED);
            }
            if let Some(job) = state.ready.pop_front() {
                drop(state);
                self.run(job, maker);
                state = self.lock();
            } else {
                state = wait(&self.done, state);
            }
        }
    }

    fn run(&self, mut job: Job<'a>, renderer: &mut Renderer) {
        if let Err(error) = renderer.render(self, &mut job) {
            job.error = Some(error);
            if self.waits {
                // The next job does not wait for ever. The error is met first.
                self.put_seam(job.index, &mut renderer.seam);
            }
        }
        let mut state = self.lock();
        let place = job.index % state.done.len();
        state.done[place] = Some(job);
        drop(state);
        self.done.notify_all();
    }

    fn work(&self, mut renderer: Renderer) {
        let _leave = Leave(self, false);
        while let Some(job) = self.next() {
            self.run(job, &mut renderer);
        }
    }

    /// The coefficients of component `index` in MCU row `row`, of a job whose
    /// first is `first`.
    fn blocks<'c>(
        &self,
        component: &Components,
        index: usize,
        slot: &'c Slot,
        (first, row): (usize, usize),
    ) -> Result<(&'c [i16], &'c [u8]), DecodeErrors>
    where
        'a: 'c,
    {
        let each = component.width_stride / 8 * component.vertical_sample;
        match self.whole {
            Some(whole) => Transform::blocks(component, &whole[index], row * each),
            None => Transform::blocks(component, &slot.coefficients[index], (row - first) * each),
        }
    }

    /// Fills the components' buffers with the samples of MCU row `row`.
    fn samples(
        &self,
        components: &mut [Components],
        slot: &Slot,
        (first, row): (usize, usize),
    ) -> Result<(), DecodeErrors> {
        for (index, component) in components.iter_mut().enumerate() {
            if component.needed {
                let mut samples = core::mem::take(&mut component.raw_coeff);
                let result = self
                    .blocks(component, index, slot, (first, row))
                    .and_then(|blocks| {
                        self.transform
                            .mcu_row(component, index, row, blocks, &mut samples)
                    });
                component.raw_coeff = samples;
                result?;
            }
        }
        Ok(())
    }
}

fn wait<'g, 'a>(on: &Condvar, state: MutexGuard<'g, State<'a>>) -> MutexGuard<'g, State<'a>> {
    on.wait(state).unwrap_or_else(PoisonError::into_inner)
}

/// What a thread needs to turn coefficients into rows.
struct Renderer {
    /// The decoder's, with buffers for one MCU row of samples.
    components: Vec<Components>,
    /// The job's lowest MCU row, which is transformed first.
    lowest: PerComponent,
    seam: PerComponent,
    scratch: Vec<i16>,
}

impl Renderer {
    fn new(from: &[Components], maker: &RowMaker, kind: Kind) -> Result<Self, DecodeErrors> {
        let mut components = try_vec_with_capacity(from.len(), NO_ROOM)?;
        let mut lowest = PerComponent::default();
        let mut seam = PerComponent::default();
        for (index, component) in from.iter().enumerate() {
            let mut own = component.without_samples();
            let len = component.raw_coeff.len();
            if own.needed && !kind.planes {
                own.raw_coeff = try_vec_filled(len, 0, NO_ROOM)?;
                if kind.waits {
                    let seam_len = seam_len(component);
                    own.carry = try_vec_filled(seam_len, 128, NO_ROOM)?;
                    seam[index] = try_vec_filled(seam_len, 128, NO_ROOM)?;
                    if kind.rows > 1 {
                        lowest[index] = try_vec_filled(len, 0, NO_ROOM)?;
                    }
                }
            }
            components.push(own);
        }
        let scratch = if kind.planes {
            Vec::new()
        } else {
            try_vec_filled(
                maker.scratch_len(from, (kind.width, kind.padded_width)),
                0,
                NO_ROOM,
            )?
        };
        Ok(Self {
            components,
            lowest,
            seam,
            scratch,
        })
    }

    fn render(&mut self, shared: &Shared<'_>, job: &mut Job<'_>) -> Result<(), DecodeErrors> {
        if shared.planes {
            return self.render_planes(shared, job);
        }
        let Extent {
            mcu_rows,
            width,
            padded_width,
        } = shared.extent;
        let end = job.first + job.rows;
        if shared.waits {
            let row = end - 1;
            shared.samples(&mut self.components, &job.slot, (job.first, row))?;
            shared
                .maker
                .extend_edges(&mut self.components, row, width)?;
            for (component, seam) in self.components.iter().zip(&mut self.seam) {
                let samples = &component.raw_coeff;
                let start = samples.len().checked_sub(seam.len()).ok_or(STOPPED)?;
                seam.copy_from_slice(&samples[start..]);
            }
            shared.put_seam(job.index, &mut self.seam);
            if job.index > 0 {
                shared.take_seam(job.index - 1, &mut self.components)?;
            }
            if job.rows > 1 {
                self.swap_lowest();
            }
        }
        let mut pixels = core::mem::take(&mut job.slot.pixels);
        let result = (|| {
            let mut out = RowsOut::Buffer {
                pixels: job.out.as_deref_mut().unwrap_or(&mut pixels),
                stride: shared.row_bytes,
                at: 0,
            };
            for row in job.first..end {
                if !shared.waits || row + 1 < end {
                    shared.samples(&mut self.components, &job.slot, (job.first, row))?;
                    shared
                        .maker
                        .extend_edges(&mut self.components, row, width)?;
                } else if job.rows > 1 {
                    self.swap_lowest();
                }
                shared.maker.finish_rows(
                    &mut self.components,
                    &mut self.scratch,
                    &mut out,
                    McuRow {
                        index: row,
                        count: mcu_rows,
                    },
                    (width, padded_width),
                )?;
            }
            Ok(())
        })();
        job.slot.pixels = pixels;
        result
    }

    fn swap_lowest(&mut self) {
        for (component, lowest) in self.components.iter_mut().zip(&mut self.lowest) {
            core::mem::swap(&mut component.raw_coeff, lowest);
        }
    }

    /// The samples of each component, MCU row after MCU row.
    fn render_planes(&self, shared: &Shared<'_>, job: &mut Job<'_>) -> Result<(), DecodeErrors> {
        for (index, component) in self.components.iter().enumerate() {
            let mut samples = core::mem::take(&mut job.slot.samples[index]);
            let each = plane_len(component);
            let mut result = Ok(());
            for (row, samples) in (job.first..job.first + job.rows).zip(samples.chunks_mut(each)) {
                result = shared
                    .blocks(component, index, &job.slot, (job.first, row))
                    .and_then(|blocks| {
                        shared
                            .transform
                            .mcu_row(component, index, row, blocks, samples)
                    });
                if result.is_err() {
                    break;
                }
            }
            job.slot.samples[index] = samples;
            result?;
        }
        Ok(())
    }
}

/// The samples of one MCU row.
fn plane_len(component: &Components) -> usize {
    (component.width_stride * component.vertical_sample * 8).max(1)
}

/// What a decode makes, and how much at a time.
#[derive(Clone, Copy)]
struct Kind {
    planes: bool,
    waits: bool,
    /// MCU rows in a job.
    rows: usize,
    width: usize,
    padded_width: usize,
}

/// Where finished jobs go, on the caller's thread.
enum Out<'a, 's> {
    /// The part of the buffer that no job has.
    Buffer(&'a mut [u8]),
    Rows(&'a mut RowSink<'s>),
    Planes(&'a mut PlaneSink<'s>),
}

/// The caller's side of a decode.
struct Caller<'t, 'a, 's> {
    shared: &'t Shared<'a>,
    renderer: Renderer,
    /// Slots go to the workers and come back boxed, so they stay boxed here.
    #[allow(clippy::vec_box)]
    free: Vec<Box<Slot>>,
    /// Jobs that were begun, and taken back.
    begun: usize,
    taken: usize,
    out: Out<'a, 's>,
    /// Rows of output that the jobs begun make.
    rows_begun: usize,
    /// Bytes of the output that are final.
    written: &'t mut usize,
}

impl<'a> Caller<'_, 'a, '_> {
    /// Rows of output that the MCU rows before `row` make.
    fn rows_before(&self, row: usize) -> usize {
        let held = if self.shared.waits && row > 0 {
            self.shared.maker.v_max()
        } else {
            0
        };
        row * self.shared.maker.rows_per_mcu_row() - held
    }

    fn begin(&mut self, first: usize, rows: usize, slot: Box<Slot>) {
        let end = self.rows_before(first + rows);
        let bytes = (end - self.rows_begun) * self.shared.row_bytes;
        self.rows_begun = end;
        let out = match &mut self.out {
            Out::Buffer(rest) => {
                let (part, after) = core::mem::take(rest).split_at_mut(bytes);
                *rest = after;
                Some(part)
            }
            _ => None,
        };
        self.shared.push(Job {
            index: self.begun,
            first,
            rows,
            slot,
            out,
            error: None,
        });
        self.begun += 1;
    }

    /// Waits for the next job in the order of the image and outputs it.
    fn take(&mut self) -> Result<(), DecodeErrors> {
        let job = self.shared.finished(self.taken, &mut self.renderer)?;
        self.taken += 1;
        if let Some(error) = job.error {
            return Err(error);
        }
        let end = self.rows_before(job.first + job.rows);
        let bytes = end * self.shared.row_bytes;
        match &mut self.out {
            Out::Buffer(_) => *self.written = bytes,
            Out::Rows(sink) => {
                let rows = &job.slot.pixels[..bytes - *self.written];
                for row in rows.chunks_exact(self.shared.row_bytes) {
                    sink.rows_left = sink.rows_left.saturating_sub(1);
                    flow((sink.f)(row))?;
                }
                *self.written = bytes;
            }
            Out::Planes(sink) => {
                for row in 0..job.rows {
                    for (index, component) in self.renderer.components.iter().enumerate() {
                        let len = plane_len(component);
                        let samples = job.slot.samples[index].get(row * len..(row + 1) * len);
                        sink.emit(index, component.width_stride, samples.ok_or(STOPPED)?)?;
                    }
                }
            }
        }
        self.free.push(job.slot);
        Ok(())
    }

    fn slot(&mut self) -> Result<Box<Slot>, DecodeErrors> {
        loop {
            if let Some(slot) = self.free.pop() {
                return Ok(slot);
            }
            self.take()?;
        }
    }
}

/// The MCU rows of a job that is being filled.
struct Filling {
    first: usize,
    rows: usize,
    slot: Box<Slot>,
}

impl<T: ZByteReaderTrait> JpegDecoder<T> {
    /// How this decode is divided among threads, if it is.
    fn division(&self, sink: &Sink<'_>, feed: &Feed<'_>, extent: Extent) -> Option<Division> {
        if self.threads < 2 || self.incremental_mode() || self.mcu_checkpoints_enabled {
            return None;
        }
        let maker = self.row_maker();
        let across = extent.padded_width.div_ceil(8 * self.h_max);
        if self.components.is_empty()
            || self.components.len() > MAX_COMPONENTS
            || (!sink.is_planes() && maker.rows_per_mcu_row() != 8 * self.v_max)
            || self.components.iter().any(|c| {
                c.width_stride == 0
                    || !c.width_stride.is_multiple_of(8 * c.horizontal_sample)
                    || c.width_stride / (8 * c.horizontal_sample) != across
                    || (c.needed && c.raw_coeff.len() != plane_len(c))
            })
        {
            return None;
        }
        Division::new(
            self.threads,
            extent.width,
            8 * self.v_max,
            extent.mcu_rows,
            match feed {
                Feed::Baseline(_) => Source::Baseline,
                Feed::Whole(_) => Source::Whole,
                Feed::Bands(_) => Source::Bands,
            },
        )
    }

    /// Decodes and outputs MCU rows from the first on, on several threads if
    /// that is asked for and pays. Returns at which one the caller has to go
    /// on, as if it had done those before it itself; the last MCU row is always
    /// left. `written` counts the bytes output, also when there is an error.
    pub(crate) fn rows_on_threads(
        &mut self,
        sink: &mut Sink<'_>,
        mut feed: Feed<'_>,
        smoothing: Option<SmoothingSource<'_>>,
        extent: Extent,
        cancel: &mut Debounced,
        written: &mut usize,
    ) -> Result<usize, DecodeErrors> {
        let Some(division) = self.division(sink, &feed, extent) else {
            return Ok(0);
        };
        let maker = self.row_maker();
        let planes = sink.is_planes();
        let kind = Kind {
            planes,
            waits: !planes && maker.rows_wait(&self.components),
            rows: division.rows,
            width: extent.width,
            padded_width: extent.padded_width,
        };
        let row_bytes = extent.width * self.options.jpeg_get_out_colorspace().num_components();
        let slot_pixels = if matches!(sink, Sink::Rows(_)) {
            division.rows * maker.rows_per_mcu_row() * row_bytes
        } else {
            0
        };
        let whole = match &feed {
            Feed::Whole(whole) => Some(*whole),
            _ => None,
        };
        // Scans of a progressive image are decoded for the others too.
        let coefficients = |component: &Components| match &feed {
            Feed::Baseline(_) => component.needed,
            Feed::Whole(_) => false,
            Feed::Bands(_) => true,
        };
        let Ok((renderer, renderers, slots, state)) =
            self.thread_buffers(&maker, kind, division, slot_pixels, coefficients)
        else {
            // There is less to hold without threads.
            return Ok(0);
        };
        let shared = Shared {
            state: Mutex::new(state),
            ready: Condvar::new(),
            done: Condvar::new(),
            seam: Condvar::new(),
            maker,
            transform: self.transform(smoothing),
            whole,
            extent,
            row_bytes,
            planes,
            waits: kind.waits,
        };
        let limit = extent.mcu_rows - 1;
        let mut done = *written;
        let out = match sink {
            Sink::Whole(whole) => Out::Buffer(&mut *whole.buf),
            Sink::Rows(rows) => Out::Rows(rows),
            Sink::Planes(planes) => Out::Planes(planes),
        };
        let ended = thread::scope(|scope| {
            let shared = &shared;
            let _leave = Leave(shared, true);
            for renderer in renderers {
                let work = move || shared.work(renderer);
                if thread::Builder::new().spawn_scoped(scope, work).is_err() {
                    break;
                }
            }
            let mut caller = Caller {
                shared,
                renderer,
                free: slots,
                begun: 0,
                taken: 0,
                out,
                rows_begun: 0,
                written: &mut done,
            };
            self.feed_threads(&mut caller, &mut feed, division.rows, limit, cancel)
        });
        *written = done;
        if let Sink::Whole(whole) = sink {
            whole.done = whole.done.max(done);
        }
        let (stop, result) = ended?;
        if stop > 0 {
            // The samples of this row are in the components' buffers.
            self.post_process_into(
                sink,
                McuRow {
                    index: stop - 1,
                    count: extent.mcu_rows,
                },
                extent.width,
                extent.padded_width,
                written,
            )?;
        }
        result.map(|()| stop)
    }

    /// Runs the caller's side. An error in the inner result is one that a
    /// decode without threads would have met after the rows that were output.
    fn feed_threads(
        &mut self,
        caller: &mut Caller<'_, '_, '_>,
        feed: &mut Feed<'_>,
        rows: usize,
        limit: usize,
        cancel: &mut Debounced,
    ) -> Result<(usize, Result<(), DecodeErrors>), DecodeErrors> {
        let mut result = Ok(());
        let mut stop = limit;
        // A job begins once the row after it is decoded: until then its last
        // row may have to be handed back.
        let mut full: Option<Filling> = None;
        let mut filling: Option<Filling> = None;
        for row in 0..limit {
            // The loop without threads asks twice for a row of a baseline scan.
            let twice = matches!(feed, Feed::Baseline(_));
            if cancel.is_cancelled() || (twice && cancel.is_cancelled()) {
                result = Err(DecodeErrors::Cancelled);
                stop = row;
                break;
            }
            let mut job = match filling.take() {
                Some(job) => job,
                None => Filling {
                    first: row,
                    rows: 0,
                    slot: caller.slot()?,
                },
            };
            match self.feed_row(feed, &mut job.slot, job.first, row) {
                Ok(Fed::Row) => job.rows += 1,
                Ok(Fed::Unusual) => stop = row,
                Err(error) => {
                    result = Err(error);
                    stop = row;
                }
            }
            if stop == row {
                if job.rows > 0 {
                    filling = Some(job);
                }
                break;
            }
            if let Some(full) = full.take() {
                caller.begin(full.first, full.rows, full.slot);
            }
            if job.rows == rows {
                full = Some(job);
            } else {
                filling = Some(job);
            }
        }
        if let Some(job) = filling.or(full) {
            let shared = caller.shared;
            let row = job.first + job.rows - 1;
            shared.samples(&mut self.components, &job.slot, (job.first, row))?;
            if job.rows > 1 {
                caller.begin(job.first, job.rows - 1, job.slot);
            }
            while caller.taken < caller.begun {
                caller.take()?;
            }
            if shared.waits && caller.begun > 0 {
                for component in self.components.iter_mut().filter(|c| c.needed) {
                    let len = seam_len(component);
                    if component.carry.len() != len {
                        try_resize_preserving(&mut component.carry, len, 128, NO_ROOM)?;
                    }
                }
                shared.take_seam(caller.begun - 1, &mut self.components)?;
            }
        }
        Ok((stop, result))
    }

    /// Fills `slot` with the coefficients of MCU row `row`, the job's first
    /// being `first`.
    fn feed_row(
        &mut self,
        feed: &mut Feed<'_>,
        slot: &mut Slot,
        first: usize,
        row: usize,
    ) -> Result<Fed, DecodeErrors> {
        for (component, to) in self.components.iter().zip(&mut slot.coefficients) {
            to.first = first * component.vertical_sample * (component.width_stride / 8);
        }
        match feed {
            Feed::Whole(_) => Ok(Fed::Row),
            Feed::Bands(bands) => {
                self.decode_band(&mut bands.scans, &mut slot.coefficients, row)?;
                Ok(Fed::Row)
            }
            Feed::Baseline(stream) => Ok(
                if self.baseline_row_coefficients(stream, &mut slot.coefficients, row)? {
                    Fed::Row
                } else {
                    Fed::Unusual
                },
            ),
        }
    }

    /// Everything the threads hold, allocated before the first starts.
    #[allow(clippy::type_complexity)]
    fn thread_buffers<'a>(
        &self,
        maker: &RowMaker,
        kind: Kind,
        division: Division,
        slot_pixels: usize,
        coefficients: impl Fn(&Components) -> bool,
    ) -> Result<(Renderer, Vec<Renderer>, Vec<Box<Slot>>, State<'a>), DecodeErrors> {
        let renderer = || Renderer::new(&self.components, maker, kind);
        let mut renderers = try_vec_with_capacity(division.threads - 1, NO_ROOM)?;
        for _ in 1..division.threads {
            renderers.push(renderer()?);
        }
        let mut slots = try_vec_with_capacity(division.slots, NO_ROOM)?;
        let mut done = try_vec_with_capacity(division.slots, NO_ROOM)?;
        for _ in 0..division.slots {
            let mut slot = Box::<Slot>::default();
            slot.pixels = try_vec_filled(slot_pixels, 0, NO_ROOM)?;
            for (index, component) in self.components.iter().enumerate() {
                let len = plane_len(component) * division.rows;
                if coefficients(component) {
                    let to = &mut slot.coefficients[index];
                    to.values = try_vec_filled(len, 0, NO_ROOM)?;
                    to.last = try_vec_filled(len / DCT_BLOCK, 0, NO_ROOM)?;
                }
                if kind.planes {
                    slot.samples[index] = try_vec_filled(len, 0, NO_ROOM)?;
                }
            }
            slots.push(slot);
            done.push(None);
        }
        // The seam above the oldest job is still wanted while the newest puts
        // its own.
        let mut seams = try_vec_with_capacity(division.slots + 1, NO_ROOM)?;
        for _ in 0..=division.slots {
            let mut seam = PerComponent::default();
            if kind.waits {
                for (component, seam) in self.components.iter().zip(&mut seam) {
                    if component.needed {
                        *seam = try_vec_filled(seam_len(component), 128, NO_ROOM)?;
                    }
                }
            }
            seams.push((0, seam));
        }
        let mut ready = VecDeque::new();
        ready
            .try_reserve_exact(division.slots)
            .map_err(|_| DecodeErrors::FormatStatic(NO_ROOM))?;
        Ok((
            renderer()?,
            renderers,
            slots,
            State {
                ready,
                done,
                seams,
                ended: false,
                broken: false,
            },
        ))
    }
}
