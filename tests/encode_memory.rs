//! `EncodeOptions::memory_estimate` against what an encode takes from the
//! allocator.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

use jpeg_turbo::{
    Effort, EncodeError, EncodeInput, EncodeOptions, InputPlane, InputPlanes, MetadataKind,
    RowEncoder, Scans, Subsampling, encode_gray8, encode_rgb8, encode_rgba8, encode_ycbcr8_planes,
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
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(layout.size());
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        add(layout.size());
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, old: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // Both are there while the contents move.
        add(size);
        // SAFETY: the caller keeps the rules of this same call.
        let new = unsafe { System.realloc(old, layout, size) };
        USED.fetch_sub(layout.size(), SeqCst);
        new
    }

    unsafe fn dealloc(&self, old: *mut u8, layout: Layout) {
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.dealloc(old, layout) };
        USED.fetch_sub(layout.size(), SeqCst);
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// What an estimate may be over three times what was measured.
const SLACK: u64 = 1 << 19;

/// What `run` gives, and the most bytes that were allocated.
fn most<T>(run: impl FnOnce() -> T) -> (T, u64) {
    let before = USED.load(SeqCst);
    MOST.store(before, SeqCst);
    let result = run();
    (result, (MOST.load(SeqCst) - before) as u64)
}

/// The size of the file, and the most bytes that were allocated.
fn measure(pixels: &[u8], w: u32, h: u32, options: &EncodeOptions<'_>) -> (u64, u64) {
    let (file, taken) = most(|| encode_rgb8(pixels, w, h, options).unwrap());
    (file.len() as u64, taken)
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

/// Calls `check` with options, and whether they keep the whole picture.
fn each_mode(mut check: impl FnMut(&EncodeOptions<'_>, bool)) {
    // Each is with trellis, adaptive or neither.
    let quantizers = [(true, false), (false, true), (false, false)];
    for quality in [1, 80, 100] {
        for subsampling in [Subsampling::I420, Subsampling::I444] {
            for effort in [
                Effort::Best,
                Effort::Balanced,
                Effort::Fast,
                Effort::Fastest,
            ] {
                let options = EncodeOptions::new(quality).with_subsampling(subsampling);
                for threads in [1, 8] {
                    let options = options.with_effort(effort).with_threads(threads);
                    check(&options, effort != Effort::Fastest);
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
                            mode < 4,
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn an_encode_takes_at_most_the_estimate() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let (w, h) = (500, 400);
    for (number, pixels) in pictures(w, h).iter().enumerate() {
        each_mode(|options, is_kept| {
            let (_, taken) = measure(pixels, w, h, options);
            let estimate = options.memory_estimate(w, h, EncodeInput::Rgb8).unwrap();
            assert!(
                taken <= estimate,
                "picture {number}, {options:?}: took {taken}, estimated {estimate}"
            );
            // What is written as the rows come is little but the file.
            if is_kept {
                assert!(
                    estimate <= 3 * taken + SLACK,
                    "picture {number}, {options:?}: took {taken}, estimated {estimate}"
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
            each_mode(|options, is_kept| {
                let options = options.with_icc_profile(&metadata).with_exif(&metadata);
                let (_, taken) = measure(&pixels, w, h, &options);
                let estimate = options.memory_estimate(w, h, EncodeInput::Rgb8).unwrap();
                assert!(
                    taken <= estimate,
                    "{w}x{h}: took {taken}, estimated {estimate}"
                );
                assert!(!is_kept || estimate <= 3 * taken + SLACK);
            });
        }
    }
}

#[test]
fn rows_are_not_kept_for_a_file_that_is_written_at_once() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let options = EncodeOptions::new(80)
        .with_progressive(false)
        .with_optimized_huffman(false);
    let (w, h) = (640, 3000);
    let pixels = &pictures(w, h)[1];
    let adaptive = options.with_trellis(false).with_adaptive_quantization(true);
    for options in [options, adaptive] {
        let (file, taken) = measure(pixels, w, h, &options);
        // The file may be there twice while it grows, and half as much again.
        assert!(taken <= 3 * file + 200_000, "took {taken} for {file}");
    }
}

/// The ways a picture can come in, planes in each subsampling.
const INPUTS: [EncodeInput; 6] = [
    EncodeInput::Rgb8,
    EncodeInput::Rgba8,
    EncodeInput::Gray8,
    EncodeInput::Planes(Subsampling::I420),
    EncodeInput::Planes(Subsampling::I422),
    EncodeInput::Planes(Subsampling::I444),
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
        EncodeInput::Planes(subsampling) => {
            let plane = InputPlane::new(samples, w as usize);
            encode_ycbcr8_planes(&InputPlanes::new(subsampling, [plane; 3]), w, h, options)
        }
        other => panic!("{other:?} is not measured"),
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
    for (w, h) in [(300, 200), (17, 9)] {
        let samples = noise(w, h);
        for input in INPUTS {
            each_mode(|options, is_kept| {
                let estimate = options.memory_estimate(w, h, input).unwrap();
                let (file, taken) = most(|| encode(&samples, (w, h), input, options));
                file.unwrap();
                assert!(
                    taken <= estimate,
                    "{input:?}, {options:?}: took {taken}, estimated {estimate}"
                );
                assert!(
                    !is_kept || estimate <= 3 * taken + SLACK,
                    "{input:?}, {options:?}: took {taken}, estimated {estimate}"
                );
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

            let rows = match input {
                EncodeInput::Rgb8 => RowEncoder::rgb8,
                EncodeInput::Rgba8 => RowEncoder::rgba8,
                EncodeInput::Gray8 => RowEncoder::gray8,
                _ => continue,
            };
            let (encoder, taken) = most(|| rows(w, h, &too_little).err());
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
    assert!(options.memory_estimate(65_535, 65_535, input).is_ok());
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
