//! `EncodeOptions::memory_estimate` against what an encode takes from the
//! allocator.

use std::{
    alloc::{GlobalAlloc, Layout as Block, System},
    io,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

use jpeg_turbo::{
    Channel, CodedRows, DecodeError, DecodeLimits, Effort, EncodeError, EncodeInput, EncodeOptions,
    InputPlane, Layout, MetadataKind, PlanarFormat, PlanarImage, PlaneRows, QuantTables,
    RowEncoder, RowWriter, Scans, Still, encode_gray8, encode_gray8_into, encode_planes,
    encode_planes_into, encode_rgb8, encode_rgb8_into, encode_rgba8, encode_rgba8_into, read,
};

/// The system's allocator, and how much of it is in use.
struct Counted;

static USED: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);
/// The tests measure one at a time.
static ALONE: Mutex<()> = Mutex::new(());

fn add(bytes: usize) {
    let used = USED.fetch_add(bytes, SeqCst) + bytes;
    MOST.fetch_max(used, SeqCst);
}

// SAFETY: every call goes on to the system's allocator as it is.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, block: Block) -> *mut u8 {
        add(block.size());
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.alloc(block) }
    }

    unsafe fn alloc_zeroed(&self, block: Block) -> *mut u8 {
        add(block.size());
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.alloc_zeroed(block) }
    }

    unsafe fn realloc(&self, old: *mut u8, block: Block, size: usize) -> *mut u8 {
        // Both are there while the contents move.
        add(size);
        // SAFETY: the caller keeps the rules of this same call.
        let new = unsafe { System.realloc(old, block, size) };
        USED.fetch_sub(block.size(), SeqCst);
        new
    }

    unsafe fn dealloc(&self, old: *mut u8, block: Block) {
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.dealloc(old, block) };
        USED.fetch_sub(block.size(), SeqCst);
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// What `run` gives, and the most bytes that were allocated.
fn most<T>(run: impl FnOnce() -> T) -> (T, u64) {
    let before = USED.load(SeqCst);
    MOST.store(before, SeqCst);
    let result = run();
    (result, (MOST.load(SeqCst) - before) as u64)
}

/// A smooth picture, one of noise, and one of noise that is black or white.
fn pictures(w: u32, h: u32) -> [Vec<u8>; 3] {
    let mut state = 1_u32;
    [0, 1, 2].map(|kind| {
        let samples = (0..w * h * 3).map(|at| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let noise = state >> 16;
            let smooth = at / 3 % w / 8 + at / 3 / w / 8;
            match kind {
                0 => smooth as u8,
                1 => noise as u8,
                _ => (noise % 2 * 255) as u8,
            }
        });
        samples.collect()
    })
}

/// Calls `check` with options.
fn each_mode(mut check: impl FnMut(&EncodeOptions<'_>)) {
    // Each is with trellis, adaptive or neither.
    let quantizers = [(true, false), (false, true), (false, false)];
    for quality in [1, 80, 100] {
        for subsampling in [Layout::I420, Layout::I444] {
            for effort in EFFORTS {
                let options = EncodeOptions::new(quality).with_subsampling(subsampling);
                for threads in [1, 8] {
                    check(&options.with_effort(effort).with_threads(threads));
                }
            }
            for mode in 0..5 {
                for (trellis, adaptive) in quantizers {
                    for threads in [1, 8] {
                        check(
                            &EncodeOptions::new(quality)
                                .with_subsampling(subsampling)
                                .with_threads(threads)
                                .with_scans(
                                    [Scans::Search, Scans::Refined, Scans::Simple][mode.min(2)],
                                )
                                .with_progressive(mode < 3)
                                .with_optimized_huffman(mode < 4)
                                .with_trellis(trellis)
                                .with_adaptive_quantization(adaptive),
                        );
                    }
                }
            }
        }
    }
}

const EFFORTS: [Effort; 4] = [
    Effort::Best,
    Effort::Balanced,
    Effort::Fast,
    Effort::Fastest,
];

/// The ways to encode a picture, by what is held besides the picture's levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    /// Whole, the file held or written.
    Whole,
    WholeInto,
    /// In rows.
    Rows,
    RowsInto,
}

const WAYS: [Way; 4] = [Way::Whole, Way::WholeInto, Way::Rows, Way::RowsInto];

/// The most bytes that an encode allocated, and its estimate.
fn measure(
    samples: &[u8],
    size: (u32, u32),
    input: EncodeInput,
    options: &EncodeOptions<'_>,
    way: Way,
) -> (u64, u64) {
    let (w, h) = size;
    let estimate = match way {
        Way::Whole | Way::Rows => options.memory_estimate(w, h, input),
        Way::WholeInto | Way::RowsInto => options.memory_estimate_into(w, h, input),
    };
    let (result, taken) = most(|| match way {
        Way::Whole => encode(samples, size, input, options).map(|_| ()),
        Way::WholeInto => encode_into(samples, size, input, options, io::sink()),
        Way::Rows | Way::RowsInto => encode_rows(samples, size, input, options, way),
    });
    result.unwrap();
    (taken, estimate.unwrap())
}

#[test]
fn an_encode_takes_at_most_the_estimate() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let (w, h) = (300, 200);
    for (number, pixels) in pictures(w, h).iter().enumerate() {
        each_mode(|options| {
            for way in WAYS {
                let input = EncodeInput::Rgb8;
                let (taken, estimate) = measure(pixels, (w, h), input, options, way);
                assert!(
                    taken <= estimate,
                    "picture {number}, {options:?}, {way:?}: took {taken}, estimated {estimate}"
                );
            }
        });
    }
}

#[test]
fn a_small_picture_takes_at_most_the_estimate() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    for (w, h) in [(1, 1), (17, 9), (200, 3), (3, 200)] {
        let metadata = vec![7; 30_000];
        for pixels in pictures(w, h) {
            each_mode(|options| {
                let options = options.with_icc_profile(&metadata).with_exif(&metadata);
                for way in WAYS {
                    let input = EncodeInput::Rgb8;
                    let (taken, estimate) = measure(&pixels, (w, h), input, &options, way);
                    assert!(
                        taken <= estimate,
                        "{w}x{h}, {options:?}, {way:?}: took {taken}, estimated {estimate}"
                    );
                }
            });
        }
    }
}

/// The quantization table of luma, zigzag.
fn table(file: &[u8]) -> [f64; 64] {
    let at = file.windows(2).position(|bytes| bytes == [0xff, 0xdb]);
    std::array::from_fn(|entry| file[at.unwrap() + 5 + entry].into())
}

/// Planes of blocks in which every coefficient has a level that is not zero, as
/// near to `level` as the range of samples lets it. The signs are random.
fn full_blocks(table: &[f64; 64], level: f64, w: usize, h: usize) -> Vec<u8> {
    let mut zigzag: Vec<usize> = (0..64).collect();
    zigzag.sort_by_key(|at| {
        let (y, x) = (at / 8, at % 8);
        (x + y, if (x + y) % 2 == 0 { x } else { y })
    });
    let wave = |frequency: usize, at: usize| {
        let scale = if frequency == 0 {
            0.125_f64.sqrt()
        } else {
            0.5
        };
        scale * (((2 * at + 1) * frequency) as f64 * std::f64::consts::PI / 16.0).cos()
    };
    let mut state = 1_u32;
    let blocks: Vec<[u8; 64]> = (0..61)
        .map(|_| {
            let mut samples = [128.0; 64];
            for (&place, entry) in zigzag.iter().zip(table).skip(1) {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let sign = if state & 1024 == 0 { 1.0 } else { -1.0 };
                for (at, sample) in samples.iter_mut().enumerate() {
                    let waves = wave(place / 8, at / 8) * wave(place % 8, at % 8);
                    *sample += sign * level * entry * waves;
                }
            }
            samples.map(|sample| sample.round() as u8)
        })
        .collect();
    let mut samples = Vec::with_capacity(w * h);
    for at in 0..w * h {
        let (y, x) = (at / w, at % w);
        let block = &blocks[(y / 8 * w.div_ceil(8) + x / 8) % blocks.len()];
        samples.push(block[y % 8 * 8 + x % 8]);
    }
    samples
}

/// The estimate is for the picture that takes the most, and these are near it:
/// noise of black and white, and blocks in which no level is zero. All planes
/// are the same.
#[test]
fn an_estimate_is_near_what_noise_takes() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    for (w, h) in [(70, 100), (500, 750), (1920, 80)] {
        let [.., strong] = pictures(w, h);
        for layout in [Layout::I400, Layout::I420, Layout::I444] {
            for quality in [50, 80, 95] {
                let input = EncodeInput::Planes(layout);
                let file = encode(&strong, (w, h), input, &EncodeOptions::new(quality)).unwrap();
                let table = table(&file);
                let full =
                    [1.0, 3.0].map(|level| full_blocks(&table, level, w as usize, h as usize));
                for effort in EFFORTS {
                    let options = EncodeOptions::new(quality).with_effort(effort);
                    let taken = |way| {
                        let samples = full.iter().chain([&strong]);
                        let all =
                            samples.map(|samples| measure(samples, (w, h), input, &options, way));
                        all.max().unwrap()
                    };
                    for (held, rows) in [(Way::Whole, Way::Rows), (Way::WholeInto, Way::RowsInto)] {
                        let ((whole, estimate), (rows, _)) = (taken(held), taken(rows));
                        let taken = whole.max(rows);
                        // A small constant for tables and rows. The levels and the
                        // file of a block are each the most there can be, so what
                        // holds both is thought to take more than any block does.
                        let tenths = if held == Way::Whole { 17 } else { 13 };
                        let near = taken * tenths / 10 + (1 << 18);
                        assert!(
                            taken <= estimate && estimate <= near,
                            "{w}x{h} {layout:?}, {options:?}, {held:?}: \
                             took {taken}, estimated {estimate}"
                        );
                    }
                }
            }
        }
    }
}

/// What a photograph takes has little to do with the estimate: nothing of it is
/// taken before it is needed.
#[test]
fn a_smooth_picture_takes_few_bytes_a_pixel() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let (w, h) = (1000, 1500);
    let pixels = &pictures(w, h)[0];
    for effort in EFFORTS {
        let options = EncodeOptions::new(80)
            .with_effort(effort)
            .with_subsampling(Layout::I420);
        let input = EncodeInput::Rgb8;
        let ways: &[Way] = if matches!(effort, Effort::Fast | Effort::Fastest) {
            &WAYS
        } else {
            // In rows the trellis needs the samples kept.
            &[Way::Whole, Way::WholeInto]
        };
        for &way in ways {
            let (taken, _) = measure(pixels, (w, h), input, &options, way);
            assert!(taken < u64::from(w * h / 4), "{effort:?}, {way:?}: {taken}");
        }
    }
}

#[test]
fn only_a_row_of_units_is_held_of_a_file_that_is_written_at_once() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let options = EncodeOptions::new(80)
        .with_progressive(false)
        .with_optimized_huffman(false);
    let adaptive = options.with_trellis(false).with_adaptive_quantization(true);
    let input = EncodeInput::Rgb8;
    for options in [options, adaptive] {
        for way in [Way::WholeInto, Way::RowsInto] {
            let taken = |h| measure(&pictures(640, h)[1], (640, h), input, &options, way);
            let (short, tall) = (taken(200), taken(2000));
            assert_eq!(short, tall, "{way:?}");
            assert!(tall.0 <= 250_000 && tall.1 <= 500_000, "{tall:?}");
        }
    }
}

/// The ways a picture can come in, planes in each subsampling.
const INPUTS: [EncodeInput; 7] = [
    EncodeInput::Rgb8,
    EncodeInput::Rgba8,
    EncodeInput::Gray8,
    EncodeInput::Planes(Layout::I400),
    EncodeInput::Planes(Layout::I420),
    EncodeInput::Planes(Layout::I422),
    EncodeInput::Planes(Layout::I444),
];

/// Encodes the first of `samples` as `input`.
fn encode(
    samples: &[u8],
    (w, h): (u32, u32),
    input: EncodeInput,
    options: &EncodeOptions<'_>,
) -> Result<Vec<u8>, EncodeError> {
    let size = (w * h) as usize;
    match input {
        EncodeInput::Rgb8 => encode_rgb8(&samples[..size * 3], w, h, options),
        EncodeInput::Rgba8 => encode_rgba8(&samples[..size * 4], w, h, options),
        EncodeInput::Gray8 => encode_gray8(&samples[..size], w, h, options),
        EncodeInput::Planes(layout) => {
            let plane = InputPlane::new(samples, w as usize);
            let planes = [plane; 3];
            let count = if layout == Layout::I400 { 1 } else { 3 };
            encode_planes(&PlanarImage::new(w, h, layout, &planes[..count]), options)
        }
        other => panic!("{other:?} is not measured"),
    }
}

/// The same, written to `out`.
fn encode_into(
    samples: &[u8],
    (w, h): (u32, u32),
    input: EncodeInput,
    options: &EncodeOptions<'_>,
    out: impl io::Write,
) -> Result<(), EncodeError> {
    let size = (w * h) as usize;
    match input {
        EncodeInput::Rgb8 => encode_rgb8_into(&samples[..size * 3], w, h, options, out),
        EncodeInput::Rgba8 => encode_rgba8_into(&samples[..size * 4], w, h, options, out),
        EncodeInput::Gray8 => encode_gray8_into(&samples[..size], w, h, options, out),
        EncodeInput::Planes(layout) => {
            let planes = [InputPlane::new(samples, w as usize); 3];
            let count = if layout == Layout::I400 { 1 } else { 3 };
            let image = PlanarImage::new(w, h, layout, &planes[..count]);
            encode_planes_into(&image, options, out)
        }
        other => panic!("{other:?} is not measured"),
    }
}

/// The same, 16 rows at a time.
fn encode_rows(
    samples: &[u8],
    (w, h): (u32, u32),
    input: EncodeInput,
    options: &EncodeOptions<'_>,
    way: Way,
) -> Result<(), EncodeError> {
    enum Encoder<'a> {
        Held(RowEncoder<'a>),
        Written(RowWriter<'a, io::Sink>),
    }
    let mut encoder = if way == Way::RowsInto {
        Encoder::Written(RowWriter::new(w, h, input, options, io::sink())?)
    } else {
        Encoder::Held(match input {
            EncodeInput::Rgb8 => RowEncoder::rgb8(w, h, options)?,
            EncodeInput::Rgba8 => RowEncoder::rgba8(w, h, options)?,
            EncodeInput::Gray8 => RowEncoder::gray8(w, h, options)?,
            EncodeInput::Planes(layout) => {
                RowEncoder::planes(&PlanarFormat::new(w, h, layout), options)?
            }
            other => panic!("{other:?} is not measured"),
        })
    };
    for y in (0..h).step_by(16) {
        let end = h.min(y + 16);
        let EncodeInput::Planes(layout) = input else {
            let samples_in = match input {
                EncodeInput::Rgb8 => 3,
                EncodeInput::Rgba8 => 4,
                _ => 1,
            };
            let row = samples_in * w as usize;
            let rows = &samples[y as usize * row..end as usize * row];
            match &mut encoder {
                Encoder::Held(encoder) => encoder.push_rows(rows)?,
                Encoder::Written(encoder) => encoder.push_rows(rows)?,
            }
            continue;
        };
        let (across, down) = match layout {
            Layout::I420 => (2, 2),
            Layout::I422 => (2, 1),
            _ => (1, 1),
        };
        let row = |(channel, across, down): (Channel, u32, u32)| {
            let rows = y / down..end.div_ceil(down);
            let samples = &samples[(rows.start * w) as usize..];
            PlaneRows::new(channel, w.div_ceil(across), rows, w as usize, samples)
        };
        let rows = [
            (Channel::Luma, 1, 1),
            (Channel::Cb, across, down),
            (Channel::Cr, across, down),
        ]
        .map(row);
        let rows = &rows[..if layout == Layout::I400 { 1 } else { 3 }];
        match &mut encoder {
            Encoder::Held(encoder) => encoder.push_plane_rows(rows)?,
            Encoder::Written(encoder) => encoder.push_plane_rows(rows)?,
        }
    }
    match encoder {
        Encoder::Held(encoder) => encoder.finish().map(|_| ()),
        Encoder::Written(encoder) => encoder.finish().map(|_| ()),
    }
}

/// Noise for each of [`INPUTS`].
fn noise(w: u32, h: u32) -> Vec<u8> {
    let [_, noise, _] = pictures(w, h.div_ceil(3) * 4);
    noise
}

#[test]
fn every_input_takes_at_most_its_estimate() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    for (w, h) in [(120, 90), (17, 9)] {
        let samples = noise(w, h);
        for input in INPUTS {
            each_mode(|options| {
                for way in WAYS {
                    let (taken, estimate) = measure(&samples, (w, h), input, options, way);
                    assert!(
                        taken <= estimate,
                        "{input:?}, {options:?}, {way:?}: took {taken}, estimated {estimate}"
                    );
                }
            });
        }
    }
}

/// What an encode may allocate before it is refused: the tables it is estimated
/// with.
const REFUSED: u64 = 4096;

#[test]
fn an_encode_over_the_limit_is_refused_before_it_takes_memory() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let (w, h) = (300, 200);
    let samples = noise(w, h);
    for input in INPUTS {
        for effort in [Effort::Best, Effort::Fastest] {
            let options = EncodeOptions::new(80).with_effort(effort);
            let whole = encode(&samples, (w, h), input, &options);
            let estimate = options.memory_estimate(w, h, input).unwrap();
            let enough = options.with_max_memory(estimate);
            assert!(encode(&samples, (w, h), input, &enough) == whole);

            let limit = estimate - 1;
            let too_little = options.with_max_memory(limit);
            let refused = EncodeError::TooMuchMemory { estimate, limit };
            // The limit is not part of the estimate.
            assert_eq!(too_little.memory_estimate(w, h, input), Ok(estimate));
            let (file, taken) = most(|| encode(&samples, (w, h), input, &too_little));
            assert_eq!(file, Err(refused));
            assert!(taken <= REFUSED, "{input:?}: took {taken}");

            let rows = || match input {
                EncodeInput::Rgb8 => RowEncoder::rgb8(w, h, &too_little).err(),
                EncodeInput::Rgba8 => RowEncoder::rgba8(w, h, &too_little).err(),
                EncodeInput::Gray8 => RowEncoder::gray8(w, h, &too_little).err(),
                EncodeInput::Planes(layout) => {
                    RowEncoder::planes(&PlanarFormat::new(w, h, layout), &too_little).err()
                }
                other => panic!("{other:?} is not measured"),
            };
            let (encoder, taken) = most(rows);
            assert_eq!(encoder, Some(refused));
            assert!(taken <= REFUSED, "rows of {input:?}: took {taken}");
        }
    }
}

#[test]
fn there_is_no_estimate_for_what_cannot_be_encoded() {
    let input = EncodeInput::Rgb8;
    let options = EncodeOptions::new(80);
    for (width, height) in [(0, 1), (1, 0), (65_536, 1), (1, u32::MAX)] {
        assert_eq!(
            options.memory_estimate(width, height, input),
            Err(EncodeError::Dimensions { width, height })
        );
    }
    let largest = options.memory_estimate(65_535, 65_535, input);
    if cfg!(target_pointer_width = "32") {
        assert_eq!(largest, Err(EncodeError::OutOfMemory));
    } else {
        assert!(largest.is_ok());
    }
    assert_eq!(
        EncodeOptions::new(0).memory_estimate(1, 1, input),
        Err(EncodeError::Quality(0))
    );
    let long = vec![7; 70_000];
    assert!(matches!(
        options.with_exif(&long).memory_estimate(1, 1, input),
        Err(EncodeError::MetadataLength {
            metadata: MetadataKind::Exif,
            ..
        })
    ));
}

/// Tables of nothing but 255. A block takes the fewest bytes with them, so that
/// what is held besides counts for the most.
fn coarse() -> EncodeOptions<'static> {
    EncodeOptions::new(1)
        .with_quant_tables(QuantTables::AnnexK)
        .with_deringing(false)
}

/// Encodes noise and one flat colour in every way, with the estimate as the
/// limit.
fn check_at_the_limit((w, h): (u32, u32), input: EncodeInput, options: &EncodeOptions<'_>) {
    let noise = noise(w, h);
    let flat = vec![90; noise.len()];
    for way in WAYS {
        let limit = match way {
            Way::Whole | Way::Rows => options.memory_estimate(w, h, input),
            Way::WholeInto | Way::RowsInto => options.memory_estimate_into(w, h, input),
        };
        let options = options.with_max_memory(limit.unwrap());
        for samples in [&noise, &flat] {
            let (taken, estimate) = measure(samples, (w, h), input, &options, way);
            assert!(
                taken <= estimate,
                "{w}x{h}, {input:?}, {options:?}, {way:?}: took {taken}, estimated {estimate}"
            );
        }
    }
}

/// Where the trellis has the samples of rows kept, each row of units is a part of
/// its own, and there are many of them in a tall picture.
#[test]
fn a_tall_picture_in_rows_takes_at_most_its_estimate() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let options = coarse()
        .with_subsampling(Layout::I444)
        .with_trellis(true)
        .with_progressive(false)
        .with_optimized_huffman(true);
    // The largest, and one row of units more than a power of two.
    for h in [65_535, 8 * 4096 + 1, 8 * 1024 + 1] {
        for input in [EncodeInput::Rgb8, EncodeInput::Gray8] {
            for options in [
                options,
                options.with_threads(8),
                options.with_progressive(true),
                options.with_subsampling(Layout::I420),
            ] {
                check_at_the_limit((1, h), input, &options);
            }
        }
    }
}

/// One block more than a power of two in a row, where a list that doubles as it
/// grows has the most room to spare.
#[test]
fn a_wide_picture_takes_at_most_its_estimate() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    for (size, input) in [
        ((32_769, 1), EncodeInput::Gray8),
        ((32_769, 17), EncodeInput::Gray8),
        ((8_193, 17), EncodeInput::Rgb8),
        ((16_385, 17), EncodeInput::Planes(Layout::I420)),
    ] {
        for layout in [Layout::I444, Layout::I420] {
            let options = coarse().with_subsampling(layout);
            for effort in EFFORTS {
                check_at_the_limit(size, input, &options.with_effort(effort));
            }
            let direct = options.with_effort(Effort::Fastest);
            check_at_the_limit(size, input, &direct.with_trellis(true));
            check_at_the_limit(size, input, &direct.with_adaptive_quantization(true));
        }
    }
}

/// The blocks of the largest picture take more than 32 bits can count.
#[cfg(target_pointer_width = "32")]
#[test]
fn the_largest_picture_is_refused_with_32_bits() {
    let input = EncodeInput::Gray8;
    let (w, h) = (65_535, 65_535);
    let fast = coarse().with_effort(Effort::Fast);
    let trellis = coarse().with_trellis(true).with_progressive(false);
    for options in [fast, trellis] {
        let refused = EncodeError::OutOfMemory;
        assert_eq!(options.memory_estimate(w, h, input), Err(refused));
        assert_eq!(options.memory_estimate_into(w, h, input), Err(refused));
        let options = options.with_max_memory(1 << 30);
        let writer = RowWriter::new(w, h, input, &options, io::sink());
        assert_eq!(writer.err(), Some(refused));
    }
}

fn format_of(still: &Still<'_>) -> PlanarFormat {
    PlanarFormat::new(still.width(), still.height(), still.layout())
}

/// Encodes `still` again from its planes, a few rows at a time.
fn again(still: &Still<'_>, options: &EncodeOptions<'_>) -> Vec<u8> {
    let mut encoder = RowEncoder::planes(&format_of(still), options).unwrap();
    still
        .decode_coded_rows(|rows| {
            encoder.push_plane_rows(rows.planes()).unwrap();
            Ok::<_, DecodeError>(())
        })
        .unwrap();
    encoder.finish().unwrap()
}

/// Neither the pixels nor the planes of the picture are ever there as a whole.
#[test]
fn a_file_encoded_again_by_rows_takes_a_band_and_what_the_encoder_keeps() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let (w, h) = (1024, 1536);
    let pixels = &pictures(w, h)[0];
    for layout in [Layout::I420, Layout::I422, Layout::I444] {
        let options = EncodeOptions::new(80).with_subsampling(layout);
        for progressive in [false, true] {
            let first = options.with_effort(Effort::Fastest);
            let first = encode_rgb8(pixels, w, h, &first.with_progressive(progressive)).unwrap();
            let still = read(&first, DecodeLimits::default()).unwrap();
            let (_, decoder) = most(|| {
                let nothing = |_: &CodedRows<'_>| Ok::<_, DecodeError>(());
                still.decode_coded_rows(nothing).unwrap();
            });
            let mut planes: Vec<(usize, Vec<u8>)> = vec![(0, Vec::new()); 3];
            still
                .decode_coded_rows(|rows| {
                    for ((width, samples), plane) in planes.iter_mut().zip(rows.planes()) {
                        *width = plane.width() as usize;
                        for y in plane.rows() {
                            samples.extend_from_slice(plane.row(y).unwrap());
                        }
                    }
                    Ok::<_, DecodeError>(())
                })
                .unwrap();
            let whole: usize = planes.iter().map(|(_, samples)| samples.len()).sum();
            let planes = [0, 1, 2].map(|at| InputPlane::new(&planes[at].1, planes[at].0));
            let image = PlanarImage::new(w, h, layout, &planes);

            for effort in [Effort::Best, Effort::Fastest] {
                let context = format!("{layout:?}, progressive: {progressive}, {effort:?}");
                let options = options.with_effort(effort);
                let (expected, encoder) = most(|| encode_planes(&image, &options).unwrap());
                let (file, taken) = most(|| again(&still, &options));
                assert!(file == expected, "{context}");
                // In rows the trellis needs the samples kept.
                let samples = if effort == Effort::Best { whole } else { 0 };
                let kept = encoder + samples as u64;
                assert!(
                    taken <= decoder + kept,
                    "{context}: took {taken}, the decoder alone {decoder} and the encoder {kept}"
                );
                let estimate = options.memory_estimate(w, h, EncodeInput::Planes(layout));
                assert!(encoder <= estimate.unwrap(), "{context}: {encoder}");
                // One band of all planes, and the tables of the decoder. In a
                // progressive file there is more for each scan.
                if !progressive {
                    let band = 16 * whole / h as usize;
                    assert!(decoder <= 6 * band as u64 + 65_536, "{context}: {decoder}");
                    if effort == Effort::Fastest {
                        assert!(taken < whole as u64 / 4, "{context}: {taken} of {whole}");
                    }
                }
            }
        }
    }
}
