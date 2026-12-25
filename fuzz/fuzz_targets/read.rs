#![no_main]

//! Opens any bytes with `read` under small limits and decodes what it accepts
//! to every form of output at every size. Nothing may panic, hang or read out of bounds, no
//! decode may allocate more than `memory_estimate` gave for it, and all forms
//! of output have to agree on the pixels.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

use jpeg_turbo::{DecodeError, DecodeLimits, DecodeOutput, Scale, Still, Truncated, read};
use libfuzzer_sys::fuzz_target;

/// The system's allocator, and how much of it is in use.
struct Counted;

static USED: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

fn add(bytes: usize) {
    let used = USED.fetch_add(bytes, Relaxed) + bytes;
    MOST.fetch_max(used, Relaxed);
}

// SAFETY: every call goes on to the system's allocator as it is.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, block: Layout) -> *mut u8 {
        add(block.size());
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.alloc(block) }
    }

    unsafe fn alloc_zeroed(&self, block: Layout) -> *mut u8 {
        add(block.size());
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.alloc_zeroed(block) }
    }

    unsafe fn realloc(&self, old: *mut u8, block: Layout, size: usize) -> *mut u8 {
        // Both are there while the contents move.
        add(size);
        // SAFETY: the caller keeps the rules of this same call.
        let new = unsafe { System.realloc(old, block, size) };
        USED.fetch_sub(block.size(), Relaxed);
        new
    }

    unsafe fn dealloc(&self, old: *mut u8, block: Layout) {
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.dealloc(old, block) };
        USED.fetch_sub(block.size(), Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// What `work` gives, and the most bytes it had allocated.
fn measure<T>(work: impl FnOnce() -> T) -> (T, u64) {
    let before = USED.load(Relaxed);
    MOST.store(before, Relaxed);
    let result = work();
    (result, (MOST.load(Relaxed) - before) as u64)
}

const MAX_METADATA_BYTES: u64 = 1 << 16;
const MAX_MEMORY: u64 = 4 << 20;

type Pixels = Result<Vec<u8>, DecodeError>;

/// The pixels of one form of output. The buffers for them that are not the
/// crate's are allocated outside of what is measured.
fn pixels(still: &Still<'_>, output: DecodeOutput) -> Pixels {
    let estimate = still.memory_estimate(output);
    let mut out = match output {
        DecodeOutput::WriteRgba8 | DecodeOutput::PixelRows => vec![0; still.rgba_len()],
        DecodeOutput::WriteRgb8 | DecodeOutput::RgbRows => vec![0; still.rgb_len()],
        DecodeOutput::WriteGray8 => vec![0; still.gray_len()],
        _ => Vec::new(),
    };
    let mut filled = 0;
    let mut next = 0;
    let mut take = |rows: &jpeg_turbo::PixelRows<'_>| {
        assert_eq!(rows.rows().start, next, "{output:?}");
        next = rows.rows().end;
        out[filled..][..rows.pixels().len()].copy_from_slice(rows.pixels());
        filled += rows.pixels().len();
        Ok::<(), DecodeError>(())
    };
    let (result, taken) = match output {
        DecodeOutput::ToRgba8 => measure(|| still.to_rgba8().map(Some)),
        DecodeOutput::ToRgb8 => measure(|| still.to_rgb8().map(Some)),
        DecodeOutput::ToGray8 => measure(|| still.to_gray8().map(Some)),
        DecodeOutput::PixelRows => measure(|| still.decode_pixel_rows(&mut take).map(|()| None)),
        DecodeOutput::RgbRows => measure(|| still.decode_rgb_rows(&mut take).map(|()| None)),
        DecodeOutput::WriteRgba8 => measure(|| still.write_rgba8(&mut out).map(|()| None)),
        DecodeOutput::WriteRgb8 => measure(|| still.write_rgb8(&mut out).map(|()| None)),
        DecodeOutput::WriteGray8 => measure(|| still.write_gray8(&mut out).map(|()| None)),
        other => panic!("{other:?} is not covered"),
    };
    let estimate = estimate.expect("every form has an estimate");
    let refused = matches!(result, Err(DecodeError::TooMuchMemory { .. }));
    assert_eq!(refused, estimate > MAX_MEMORY, "{output:?}");
    assert!(
        taken <= estimate,
        "{output:?} took {taken}, estimated {estimate}"
    );
    if result.is_ok() && matches!(output, DecodeOutput::PixelRows | DecodeOutput::RgbRows) {
        assert_eq!(next, still.scaled_height(), "{output:?}");
    }
    Ok(result?.unwrap_or(out))
}

/// Holds two forms of output to each other. One may be over the limit on
/// memory where the other is not.
fn same(one: &Pixels, other: &Pixels, what: &str) {
    let refused = |pixels: &Pixels| matches!(pixels, Err(DecodeError::TooMuchMemory { .. }));
    if !refused(one) && !refused(other) {
        assert!(
            one == other,
            "{what}: {:?} and {:?}",
            one.as_ref().map(Vec::len),
            other.as_ref().map(Vec::len)
        );
    }
}

/// Takes the components, and holds the calls to each other: every row of the
/// picture and of each component comes once, from the top down.
fn check_coded(still: &Still<'_>) {
    let estimate = still
        .memory_estimate(DecodeOutput::CodedRows)
        .expect("every form has an estimate");
    let mut next = 0;
    let mut ends = [0; 4];
    let (result, taken) = measure(|| {
        still.decode_coded_rows(|coded| {
            assert_eq!(coded.rows().start, next);
            assert!(!coded.rows().is_empty());
            next = coded.rows().end;
            for (plane, end) in coded.planes().iter().zip(&mut ends) {
                assert_eq!(plane.rows().start, *end);
                assert!(!plane.rows().is_empty());
                *end = plane.rows().end;
                assert_eq!(plane.samples().len(), plane.stride() * plane.rows().len());
            }
            Ok::<(), DecodeError>(())
        })
    });
    let refused = matches!(result, Err(DecodeError::TooMuchMemory { .. }));
    assert_eq!(refused, estimate > MAX_MEMORY);
    assert!(
        taken <= estimate,
        "components took {taken}, estimated {estimate}"
    );
    if result.is_ok() {
        assert_eq!(next, still.scaled_height());
    }
}

fn check(still: &Still<'_>) {
    check_coded(still);
    let rgb = pixels(still, DecodeOutput::ToRgb8);
    let rgba = pixels(still, DecodeOutput::ToRgba8);
    let gray = pixels(still, DecodeOutput::ToGray8);
    let opaque = rgb.as_ref().map_err(|error| *error).map(|rgb| {
        let (pixels, rest) = rgb.as_chunks::<3>();
        assert!(rest.is_empty());
        pixels
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect()
    });
    same(&rgba, &opaque, "RGBA and RGB");
    same(&rgb, &pixels(still, DecodeOutput::WriteRgb8), "RGB written");
    same(
        &rgba,
        &pixels(still, DecodeOutput::WriteRgba8),
        "RGBA written",
    );
    same(
        &gray,
        &pixels(still, DecodeOutput::WriteGray8),
        "grey written",
    );
    for bands in [true, false] {
        let still = &still.clone().with_progressive_bands(bands);
        same(&rgb, &pixels(still, DecodeOutput::RgbRows), "RGB rows");
        same(&rgba, &pixels(still, DecodeOutput::PixelRows), "RGBA rows");
        if !still.is_progressive() {
            break;
        }
    }
    for (pixels, len) in [
        (&rgb, still.rgb_len()),
        (&rgba, still.rgba_len()),
        (&gray, still.gray_len()),
    ] {
        if let Ok(pixels) = pixels {
            assert_eq!(pixels.len(), len);
        }
    }
}

fuzz_target!(|file: &[u8]| {
    let limits = DecodeLimits::new(1 << 17)
        .with_max_width(2048)
        .with_max_height(2048)
        .with_max_scans(12)
        .with_max_metadata_bytes(MAX_METADATA_BYTES)
        .with_max_memory(MAX_MEMORY);
    let (still, taken) = measure(|| read(file, limits));
    // The metadata is copied, and is under two limits.
    assert!(taken <= MAX_MEMORY.min(16 * MAX_METADATA_BYTES), "{taken}");
    let Ok(still) = still else {
        return;
    };

    let (width, height) = (still.width(), still.height());
    assert!(width > 0 && width <= 2048 && height > 0 && height <= 2048);
    assert!(width * height <= 1 << 17);
    let area = width as usize * height as usize;
    assert_eq!(
        [still.gray_len(), still.rgb_len(), still.rgba_len()],
        [area, area * 3, area * 4]
    );
    assert_eq!(still.bit_depth(), 8);
    let metadata = [still.icc_profile(), still.exif(), still.xmp()];
    let held: usize = metadata.iter().flatten().map(|data| data.len()).sum();
    assert!(held as u64 <= MAX_METADATA_BYTES);
    _ = format!(
        "{still:?} {:?} {:?} {}",
        still.color(),
        still.layout(),
        still.is_monochrome()
    );

    for truncated in [Truncated::Refuse, Truncated::Fill] {
        for scale in [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth] {
            check(&still.clone().with_truncated(truncated).with_scale(scale));
        }
    }
});
