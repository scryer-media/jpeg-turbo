//! `Still::memory_estimate` against what a decode takes from the allocator.

use std::{
    alloc::{GlobalAlloc, Layout as Block, System},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

use jpeg_turbo::{
    Color, DecodeError, DecodeLimits, DecodeOutput, Scale, Still, Truncated, Unsupported, read,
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

/// What an estimate may be over half more than what was measured.
const SLACK: u64 = 160 << 10;
/// And for each scan of a progressive file, whose tables are not known.
const SCAN: u64 = 16 << 10;

const OUTPUTS: [DecodeOutput; 9] = [
    DecodeOutput::WriteRgba8,
    DecodeOutput::WriteRgb8,
    DecodeOutput::WriteGray8,
    DecodeOutput::ToRgba8,
    DecodeOutput::ToRgb8,
    DecodeOutput::ToGray8,
    DecodeOutput::PixelRows,
    DecodeOutput::RgbRows,
    DecodeOutput::CodedRows,
];

const SCALES: [Scale; 4] = [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth];

fn run(still: &Still<'_>, output: DecodeOutput, buffer: &mut [u8]) -> Result<(), DecodeError> {
    match output {
        DecodeOutput::WriteRgba8 => still.write_rgba8(&mut buffer[..still.rgba_len()]),
        DecodeOutput::WriteRgb8 => still.write_rgb8(&mut buffer[..still.rgb_len()]),
        DecodeOutput::WriteGray8 => still.write_gray8(&mut buffer[..still.gray_len()]),
        DecodeOutput::ToRgba8 => still.to_rgba8().map(drop),
        DecodeOutput::ToRgb8 => still.to_rgb8().map(drop),
        DecodeOutput::ToGray8 => still.to_gray8().map(drop),
        DecodeOutput::PixelRows => still.decode_pixel_rows(|_| Ok(())),
        DecodeOutput::RgbRows => still.decode_rgb_rows(|_| Ok(())),
        DecodeOutput::CodedRows => still.decode_coded_rows(|_| Ok(())),
        other => panic!("{other:?} is not measured"),
    }
}

/// What the decode gives, and the most bytes it had allocated.
fn measure(still: &Still<'_>, output: DecodeOutput) -> (Result<(), DecodeError>, u64) {
    let mut buffer = vec![0; still.rgba_len()];
    let before = USED.load(SeqCst);
    MOST.store(before, SeqCst);
    let result = run(still, output, &mut buffer);
    (result, (MOST.load(SeqCst) - before) as u64)
}

/// Holds the estimate for every form of output, at every size, to what it
/// takes. `extra` is what it may be over that because of the scans or the
/// metadata.
fn check(name: &str, still: &Still<'_>, extra: u64) {
    for (scale, output) in SCALES
        .into_iter()
        .flat_map(|scale| OUTPUTS.map(|output| (scale, output)))
    {
        let still = &still.clone().with_scale(scale);
        let name = format!("{name}, {scale:?}");
        let estimate = still.memory_estimate(output).unwrap();
        let (result, taken) = measure(still, output);
        assert_eq!(result, Ok(()), "{name}, {output:?}");
        assert!(
            taken <= estimate,
            "{name}, {output:?}: took {taken}, estimated {estimate}"
        );
        assert!(
            estimate <= taken + taken / 2 + SLACK + extra,
            "{name}, {output:?}: took {taken}, estimated {estimate}"
        );
    }
}

/// How the scans of a [`picture`] are laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scans {
    /// Baseline, all components in one.
    One,
    /// Baseline, one for each component.
    Each,
    /// Progressive: one for DC, and one of these many for the AC of each
    /// component.
    Progressive(u8),
}

impl Scans {
    /// What an estimate may be over for a file of this many components.
    fn extra(self, components: usize) -> u64 {
        match self {
            Self::One | Self::Each => 0,
            Self::Progressive(passes) => SCAN * (1 + u64::from(passes) * components as u64),
        }
    }
}

/// A grey picture of components with these sampling factors, whose every
/// coefficient is zero.
fn picture(width: usize, height: usize, factors: &[u8], scans: Scans) -> Vec<u8> {
    fn segment(file: &mut Vec<u8>, marker: u8, data: &[u8]) {
        file.extend([0xFF, marker]);
        file.extend((data.len() as u16 + 2).to_be_bytes());
        file.extend(data);
    }
    // Zeros, with ones up to the end of the last byte.
    fn zeros(file: &mut Vec<u8>, bits: usize) {
        file.resize(file.len() + bits / 8, 0);
        if !bits.is_multiple_of(8) {
            file.push(0xFF >> (bits % 8));
        }
    }
    let count = factors.len() as u8;
    let sides: Vec<_> = factors
        .iter()
        .map(|&factor| (usize::from(factor >> 4), usize::from(factor & 15)))
        .collect();
    let across = sides.iter().map(|side| side.0).max().unwrap();
    let down = sides.iter().map(|side| side.1).max().unwrap();
    // The blocks in a scan of all components, and in one of component `i`.
    let mcus = width.div_ceil(8 * across) * height.div_ceil(8 * down);
    let all = mcus * sides.iter().map(|side| side.0 * side.1).sum::<usize>();
    let alone = |i: usize| {
        let (h, v) = sides[i];
        (width * h).div_ceil(across).div_ceil(8) * (height * v).div_ceil(down).div_ceil(8)
    };
    assert!(factors.len() > 1 || factors == [0x11]);

    let mut file = vec![0xFF, 0xD8];
    let mut table = vec![0];
    table.extend([8; 64]);
    segment(&mut file, 0xDB, &table);
    let mut frame = vec![8];
    frame.extend((height as u16).to_be_bytes());
    frame.extend((width as u16).to_be_bytes());
    frame.push(count);
    for (i, factor) in factors.iter().enumerate() {
        frame.extend([i as u8 + 1, *factor, 0]);
    }
    let progressive = matches!(scans, Scans::Progressive(_));
    segment(&mut file, if progressive { 0xC2 } else { 0xC0 }, &frame);
    // One code each: 0, for no difference in DC and for no more AC.
    let mut one_code = [0; 18];
    one_code[1] = 1;
    segment(&mut file, 0xC4, &one_code);
    one_code[0] = 0x10;
    segment(&mut file, 0xC4, &one_code);

    let mut scan = |components: std::ops::Range<u8>, last: [u8; 3], bits: usize| {
        let mut data = vec![components.len() as u8];
        for i in components {
            data.extend([i + 1, 0]);
        }
        data.extend(last);
        segment(&mut file, 0xDA, &data);
        zeros(&mut file, bits);
    };
    match scans {
        Scans::One => scan(0..count, [0, 63, 0], 2 * all),
        Scans::Each => {
            for i in 0..count {
                scan(i..i + 1, [0, 63, 0], 2 * alone(usize::from(i)));
            }
        }
        Scans::Progressive(passes) => {
            scan(0..count, [0, 0, 0], all);
            for pass in 0..passes {
                // The first gives the high bits, and each later one a bit.
                let low = passes - 1 - pass;
                let bits = if pass == 0 { low } else { (low + 1) << 4 | low };
                for i in 0..count {
                    scan(i..i + 1, [1, 63, bits], alone(usize::from(i)));
                }
            }
        }
    }
    file.extend([0xFF, 0xD9]);
    file
}

/// `file` with segments after its start marker.
fn with_segments(file: &[u8], segments: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let start = file.len().min(2);
    let mut out = file[..start].to_vec();
    for (marker, data) in segments {
        out.extend([0xFF, *marker]);
        out.extend(u16::try_from(data.len() + 2).unwrap().to_be_bytes());
        out.extend(data);
    }
    out.extend(&file[start..]);
    out
}

fn adobe(transform: u8) -> (u8, Vec<u8>) {
    let mut data = b"Adobe\0\x64\0\0\0\0".to_vec();
    data.push(transform);
    (0xEE, data)
}

fn alone() -> std::sync::MutexGuard<'static, ()> {
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

const GRAY: &[u8] = &[0x11];
const I444: &[u8] = &[0x11, 0x11, 0x11];
const I422: &[u8] = &[0x21, 0x11, 0x11];
const I440: &[u8] = &[0x12, 0x11, 0x11];
const I420: &[u8] = &[0x22, 0x11, 0x11];
const I411: &[u8] = &[0x41, 0x11, 0x11];

#[test]
fn baseline_pictures_take_no_more_than_estimated() {
    let _alone = alone();
    for factors in [GRAY, I444, I422, I440, I420, I411] {
        for scans in [Scans::One, Scans::Each] {
            // Two that are wide and low, for which the rows on their way are
            // much of the memory, and one that is narrower than the kernels.
            for (width, height) in [(1999, 1333), (16_001, 65), (8000, 9), (9, 3000)] {
                let file = picture(width, height, factors, scans);
                let still = read(&file, u64::MAX).unwrap();
                let name = format!("{width}x{height}, {factors:x?}, {scans:?}");
                check(&name, &still, 0);
                check(&name, &still.with_truncated(Truncated::Fill), 0);
            }
        }
    }
}

/// Every sampling that `read` accepts decodes, and takes what is estimated.
#[test]
fn every_sampling_takes_no_more_than_estimated() {
    let _alone = alone();
    let mut accepted = 0;
    for i in 0..1 << 12 {
        // Each factor from 1 to 4.
        let factors = [i >> 8, i >> 4 & 15, i & 15].map(|i| ((i & 12) << 2 | (i & 3)) as u8 + 0x11);
        for (width, height, scans) in [
            (333, 70, Scans::One),
            (2, 40, Scans::One),
            (5, 17, Scans::Each),
            (50, 33, Scans::Progressive(1)),
        ] {
            let file = picture(width, height, &factors, scans);
            match read(&file, u64::MAX) {
                Ok(still) => {
                    accepted += 1;
                    check(
                        &format!("{width}x{height}, {factors:x?}, {scans:?}"),
                        &still,
                        scans.extra(3),
                    );
                }
                Err(error) => assert_eq!(error, Unsupported::Sampling.into(), "{factors:x?}"),
            }
        }
    }
    // 34 of the 64 mixes in each direction, for each of the four files.
    assert_eq!(accepted, 4 * 34 * 34);
}

#[test]
fn progressive_pictures_take_no_more_than_estimated() {
    let _alone = alone();
    for factors in [GRAY, I444, I422, I440, I420, I411] {
        for passes in [1, 3] {
            for (width, height) in [(1999, 1333), (300, 200), (4001, 65)] {
                let scans = Scans::Progressive(passes);
                let extra = scans.extra(factors.len());
                let file = picture(width, height, factors, scans);
                let still = read(&file, u64::MAX).unwrap();
                let name = format!("{width}x{height}, {factors:x?}, {passes} passes");
                check(&name, &still, extra);
                check(&name, &still.clone().with_progressive_bands(false), 0);
                check(&name, &still.with_truncated(Truncated::Fill), 0);
            }
        }
    }
}

#[test]
fn threads_take_no_more_than_estimated() {
    let _alone = alone();
    for factors in [GRAY, I444, I422, I440, I420, I411] {
        for scans in [Scans::One, Scans::Each, Scans::Progressive(2)] {
            for (width, height) in [(1999, 1333), (16_001, 65), (500, 900)] {
                let file = picture(width, height, factors, scans);
                let extra = scans.extra(factors.len());
                for threads in [2, 4] {
                    let still = read(&file, u64::MAX).unwrap().with_threads(threads);
                    let name =
                        format!("{width}x{height}, {factors:x?}, {scans:?}, {threads} threads");
                    check(&name, &still, extra);
                    check(&name, &still.with_truncated(Truncated::Fill), extra);
                }
            }
        }
    }
}

/// Threads hold a few rows of MCUs, however high the picture is.
#[test]
fn threads_take_the_same_for_a_higher_picture() {
    let _alone = alone();
    for output in [
        DecodeOutput::WriteRgb8,
        DecodeOutput::RgbRows,
        DecodeOutput::CodedRows,
    ] {
        for threads in [2, 4] {
            let taken = [600, 6000].map(|height| {
                let file = picture(3000, height, I420, Scans::One);
                let still = read(&file, u64::MAX).unwrap().with_threads(threads);
                let (result, taken) = measure(&still, output);
                result.unwrap();
                taken
            });
            assert!(taken[0].abs_diff(taken[1]) < 4096, "{output:?}, {taken:?}");
        }
    }
}

/// The estimate is one of the picture, and every scan of it may be as long as
/// the first.
#[test]
fn many_scans_take_no_more_than_estimated() {
    let _alone = alone();
    // One for DC, and 3 for each of 11 passes over AC.
    let mut file = picture(700, 500, I420, Scans::Progressive(11));
    // And 66 more that repeat the last one.
    let last = file
        .windows(2)
        .rposition(|two| two == [0xFF, 0xDA])
        .unwrap();
    let scan = file[last..file.len() - 2].to_vec();
    file.truncate(file.len() - 2);
    for _ in 0..66 {
        file.extend_from_slice(&scan);
    }
    file.extend([0xFF, 0xD9]);
    let still = read(&file, u64::MAX).unwrap();
    check("many scans", &still, 100 * SCAN);
}

#[test]
fn other_colors_take_no_more_than_estimated() {
    let _alone = alone();
    let four = &[0x11; 4];
    let four_halved = &[0x22, 0x11, 0x11, 0x22];
    for (factors, transform, color) in [
        (I444, 0, Color::Rgb),
        (I420, 0, Color::Rgb),
        (four, 0, Color::Cmyk),
        (four, 2, Color::Ycck),
        (four_halved, 2, Color::Ycck),
    ] {
        for scans in [Scans::One, Scans::Each, Scans::Progressive(2)] {
            let file = picture(1501, 1003, factors, scans);
            let file = with_segments(&file, &[adobe(transform)]);
            let still = read(&file, u64::MAX).unwrap();
            assert_eq!(still.color(), color);
            let name = format!("{color:?}, {factors:x?}, {scans:?}");
            check(&name, &still, scans.extra(factors.len()));
        }
    }
}

#[test]
fn metadata_takes_no_more_than_estimated() {
    let _alone = alone();
    let part = |number: u8| {
        let mut data = b"ICC_PROFILE\0".to_vec();
        data.extend([number, 40]);
        data.resize(65_000, 7);
        (0xE2, data)
    };
    let mut segments: Vec<_> = (1..=40).map(part).collect();
    segments.push((0xE1, [&b"Exif\0\0"[..], &[1; 60_000]].concat()));
    // Many that are all but empty, for which the lists are most of it.
    let mut empty = b"http://ns.adobe.com/xmp/extension/\0".to_vec();
    empty.extend([b'0'; 32]);
    empty.extend([0, 0, 1, 0, 0, 0, 0, 0]);
    segments.extend(vec![(0xE1, empty); 200]);
    let file = with_segments(&picture(64, 64, I420, Scans::One), &segments);
    let still = read(&file, u64::MAX).unwrap();
    assert!(still.icc_profile().is_some());
    let bytes = segments.iter().map(|segment| segment.1.len() as u64);
    check("metadata", &still, bytes.sum());
}

/// Segments may fill the decoder's eight slots of Huffman tables, before each
/// scan and more than once, and be as long as the format has them.
#[test]
fn tables_take_no_more_than_estimated() {
    let _alone = alone();
    let tables = |times: usize| {
        let slots = [0, 1, 2, 3, 0x10, 0x11, 0x12, 0x13].into_iter();
        let one = slots.flat_map(|slot| {
            let mut table = vec![slot, 1];
            table.extend([0; 16]);
            table
        });
        let one: Vec<u8> = one.collect();
        (0xC4, one.repeat(times))
    };
    let mut quantization = vec![0];
    quantization.extend([8; 64]);
    let long = (0xDB, quantization.repeat(1000));
    for scans in [Scans::One, Scans::Each, Scans::Progressive(3)] {
        let file = picture(400, 400, I420, scans);
        for segments in [
            vec![tables(1)],
            vec![tables(1), tables(1)],
            vec![tables(450)],
            vec![tables(450), tables(450)],
            vec![long.clone()],
        ] {
            let ahead = with_segments(&file, &segments);
            // The same before every scan.
            let mut before_each = file[..2].to_vec();
            let scan = [0xFF, 0xDA];
            for (i, part) in split(&file[2..], &scan).into_iter().enumerate() {
                if i > 0 {
                    let with = with_segments(&[], &segments);
                    before_each.extend(with);
                    before_each.extend(scan);
                }
                before_each.extend(part);
            }
            for file in [&ahead, &before_each] {
                let still = read(file, u64::MAX).unwrap();
                for output in OUTPUTS {
                    let estimate = still.memory_estimate(output).unwrap();
                    let (result, taken) = measure(&still, output);
                    assert_eq!(result, Ok(()), "{scans:?}, {output:?}");
                    assert!(
                        taken <= estimate,
                        "{scans:?}, {output:?}: took {taken}, estimated {estimate}"
                    );
                }
            }
        }
    }
}

/// The parts of `file` that `between` is between.
fn split<'a>(mut file: &'a [u8], between: &[u8; 2]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    while let Some(at) = file.windows(2).position(|two| two == between) {
        parts.push(&file[..at]);
        file = &file[at + 2..];
    }
    parts.push(file);
    parts
}

#[test]
fn rows_of_a_progressive_picture_take_less_in_bands() {
    let _alone = alone();
    let file = picture(3000, 2000, I420, Scans::Progressive(1));
    for scale in SCALES {
        let still = read(&file, u64::MAX).unwrap().with_scale(scale);
        let whole = still.clone().with_progressive_bands(false);
        for output in [
            DecodeOutput::PixelRows,
            DecodeOutput::RgbRows,
            DecodeOutput::CodedRows,
        ] {
            let (result, in_bands) = measure(&still, output);
            result.unwrap();
            let (result, held_whole) = measure(&whole, output);
            result.unwrap();
            assert!(in_bands < held_whole / 8, "{in_bands}, {held_whole}");
            let estimate = |still: &Still<'_>| still.memory_estimate(output).unwrap();
            assert!(estimate(&still) < estimate(&whole) / 8);
        }
    }
}

/// Rows of a baseline picture take less at a smaller size, and no more for a
/// higher picture.
#[test]
fn rows_at_a_reduced_size_do_not_hold_the_picture() {
    let _alone = alone();
    for output in [
        DecodeOutput::PixelRows,
        DecodeOutput::RgbRows,
        DecodeOutput::CodedRows,
    ] {
        let taken = SCALES.map(|scale| {
            [400, 4000].map(|height| {
                let file = picture(3000, height, I420, Scans::One);
                let still = read(&file, u64::MAX).unwrap().with_scale(scale);
                // The numbers are compared exactly, and the thread that
                // started this test may allocate while the first decode
                // runs, which adds to what is counted. So the lower of two.
                let taken = [(); 2].map(|()| {
                    let (result, taken) = measure(&still, output);
                    result.unwrap();
                    taken
                });
                taken[0].min(taken[1])
            })
        });
        assert!(taken.iter().all(|[low, high]| low == high), "{taken:?}");
        assert!(taken.is_sorted_by(|a, b| a[0] > b[0]), "{taken:?}");
    }
}

#[test]
fn a_decode_over_the_limit_is_refused_before_it_starts() {
    let _alone = alone();
    for scans in [Scans::One, Scans::Progressive(1)] {
        let file = picture(1000, 800, I420, scans);
        let estimates = OUTPUTS.map(|output| {
            let still = read(&file, u64::MAX).unwrap();
            still.memory_estimate(output).unwrap()
        });
        let least = SCALES
            .into_iter()
            .flat_map(|scale| {
                let still = read(&file, u64::MAX).unwrap().with_scale(scale);
                OUTPUTS.map(|output| still.memory_estimate(output).unwrap())
            })
            .min()
            .unwrap();
        for (output, estimate) in OUTPUTS.into_iter().zip(estimates) {
            let limits = DecodeLimits::default().with_max_memory(estimate);
            let still = read(&file, limits).unwrap();
            measure(&still, output).0.unwrap();

            if estimate > least {
                let limits = limits.with_max_memory(estimate - 1);
                let still = read(&file, limits).unwrap();
                let (result, taken) = measure(&still, output);
                assert_eq!(result, Err(DecodeError::TooMuchMemory { estimate, limits }));
                assert!(taken < 1024, "{output:?} took {taken}");
            }
        }
        let limits = DecodeLimits::default().with_max_memory(1000);
        assert!(matches!(
            read(&file, limits),
            Err(DecodeError::TooMuchMemory { .. })
        ));
    }
}

/// A size that is refused is refused before anything is allocated for it.
#[test]
fn a_file_over_the_limits_takes_no_memory() {
    let _alone = alone();
    let mut file = picture(8, 8, I420, Scans::Progressive(1));
    let frame = file.windows(2).position(|two| two == [0xFF, 0xC2]).unwrap();
    file[frame + 5..frame + 9].fill(0xFF);
    let before = USED.load(SeqCst);
    MOST.store(before, SeqCst);
    assert!(read(&file, DecodeLimits::default()).is_err());
    assert!(MOST.load(SeqCst) - before < 1024);
}

/// Metadata is copied by `read`, so that its limit on memory is held against
/// it before.
#[test]
fn metadata_over_the_limit_is_not_copied() {
    let _alone = alone();
    let segments: Vec<_> = (1..=100)
        .map(|number| {
            let mut data = b"ICC_PROFILE\0".to_vec();
            data.extend([number, 100]);
            data.resize(65_000, 7);
            (0xE2, data)
        })
        .collect();
    let file = with_segments(&picture(8, 8, I420, Scans::One), &segments);
    let limits = DecodeLimits::default().with_max_memory(1 << 20);
    let before = USED.load(SeqCst);
    MOST.store(before, SeqCst);
    assert!(matches!(
        read(&file, limits),
        Err(DecodeError::TooMuchMemory { .. })
    ));
    let taken = MOST.load(SeqCst) - before;
    // The list of where the parts are.
    assert!(taken < 16 << 10, "{taken}");
}

/// Segments with tables of one code each for these slots.
fn one_code_tables(slots: &[u8]) -> (u8, Vec<u8>) {
    let tables = slots.iter().flat_map(|&slot| {
        let mut table = vec![slot, 1];
        table.resize(18, 0);
        table
    });
    (0xC4, tables.collect())
}

/// The least that any output is estimated to take.
fn least_estimate(file: &[u8]) -> u64 {
    let still = read(file, u64::MAX).unwrap();
    let estimates = OUTPUTS.map(|output| still.memory_estimate(output).unwrap());
    estimates.into_iter().min().unwrap()
}

/// Reads `file` under this limit, and gives the most bytes that took.
fn measure_read(file: &[u8], max_memory: u64) -> (Result<Still<'_>, DecodeError>, u64) {
    let limits = DecodeLimits::default().with_max_memory(max_memory);
    let before = USED.load(SeqCst);
    MOST.store(before, SeqCst);
    let result = read(file, limits);
    (result, (MOST.load(SeqCst) - before) as u64)
}

/// `read` builds the tables of the first scan, so that its limit on memory is
/// held against them before.
#[test]
fn tables_over_the_limit_are_not_built() {
    let _alone = alone();
    let tables = one_code_tables(&[0x10, 0x11, 0x12, 0x13]);
    for scans in [Scans::One, Scans::Progressive(1)] {
        let file = with_segments(&picture(8, 8, GRAY, scans), std::slice::from_ref(&tables));
        let least = least_estimate(&file);
        for max_memory in (0..least).step_by(1024) {
            let (result, taken) = measure_read(&file, max_memory);
            assert!(
                matches!(result, Err(DecodeError::TooMuchMemory { .. })),
                "{scans:?}, {max_memory}"
            );
            // The walk through the file takes a little of its own.
            assert!(
                taken <= max_memory.max(1024),
                "{scans:?}, {max_memory}: took {taken}"
            );
        }
        let (result, taken) = measure_read(&file, least);
        result.unwrap();
        assert!(taken <= least, "{scans:?}: took {taken} of {least}");
    }
}

/// Tables ahead of the frame header are there before it is known what kind of
/// scans they are for.
#[test]
fn tables_ahead_of_the_frame_take_no_more_than_estimated() {
    let _alone = alone();
    let tables = one_code_tables(&[0x10, 0x11, 0x12, 0x13]);
    for scans in [Scans::One, Scans::Progressive(1)] {
        for times in 1..=3 {
            let file = with_segments(&picture(1, 1, GRAY, scans), &vec![tables.clone(); times]);
            let least = least_estimate(&file);
            let (result, taken) = measure_read(&file, least);
            result.unwrap();
            assert!(taken <= least, "{scans:?}: took {taken} of {least}");
            for output in OUTPUTS {
                let still = read(&file, u64::MAX).unwrap();
                let estimate = still.memory_estimate(output).unwrap();
                let (result, taken) = measure(&still, output);
                result.unwrap();
                assert!(
                    taken <= estimate,
                    "{scans:?}, {output:?}: took {taken}, estimated {estimate}"
                );
            }
        }
    }
}

/// Every thread that converts rows through RGB has a row of it.
#[test]
fn threads_that_convert_through_rgb_take_no_more_than_estimated() {
    let _alone = alone();
    let width = 65_535;
    let file = picture(width, 64, I444, Scans::Progressive(1));
    let file = with_segments(&file, &[adobe(0)]);
    let still = read(&file, u64::MAX).unwrap();
    assert_eq!(still.color(), Color::Rgb);
    let of_threads = |output| {
        let estimate = |threads| {
            let still = still.clone().with_threads(threads);
            still.memory_estimate(output).unwrap()
        };
        estimate(4) - estimate(1)
    };
    // RGB is written as it is, and grey is made from a row of it.
    assert_eq!(
        of_threads(DecodeOutput::WriteGray8) - of_threads(DecodeOutput::WriteRgb8),
        4 * 3 * width as u64
    );
    for threads in [2, 4] {
        let still = still.clone().with_threads(threads);
        for output in OUTPUTS {
            let estimate = still.memory_estimate(output).unwrap();
            let (result, taken) = measure(&still, output);
            assert_eq!(result, Ok(()), "{output:?}, {threads} threads");
            assert!(
                taken <= estimate,
                "{output:?}, {threads} threads: took {taken}, estimated {estimate}"
            );
        }
    }
}

/// So has a decode at a reduced size, which a wide and low picture shows.
#[test]
fn reduced_sizes_through_rgb_take_no_more_than_estimated() {
    let _alone = alone();
    let four = &[0x11; 4];
    for (factors, transform) in [(I444, 0), (four, 0), (four, 2)] {
        for scans in [Scans::One, Scans::Progressive(1)] {
            let file = picture(65_535, 8, factors, scans);
            let file = with_segments(&file, &[adobe(transform)]);
            for (scale, output) in SCALES
                .into_iter()
                .flat_map(|scale| OUTPUTS.map(|output| (scale, output)))
            {
                let still = read(&file, u64::MAX).unwrap().with_scale(scale);
                let name = format!("{:?}, {scans:?}, {scale:?}, {output:?}", still.color());
                let estimate = still.memory_estimate(output).unwrap();
                let limits = DecodeLimits::default().with_max_memory(estimate);
                let still = read(&file, limits).unwrap().with_scale(scale);
                let (result, taken) = measure(&still, output);
                assert_eq!(result, Ok(()), "{name}");
                assert!(
                    taken <= estimate,
                    "{name}: took {taken}, estimated {estimate}"
                );
            }
        }
    }
}
