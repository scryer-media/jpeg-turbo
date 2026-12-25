//! `rows_plan` bounds what `decode_rows` holds.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use jpeg_turbo::{ColorSpace, DecoderOptions, JpegDecoder, ZCursor};

struct PeakAlloc;

static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn record_growth(size: usize) {
    let now = ALLOCATED.fetch_add(size, Ordering::SeqCst) + size;
    PEAK.fetch_max(now, Ordering::SeqCst);
}

// SAFETY: every call goes to the system allocator with the caller's own
// arguments; the counters are atomics and allocate nothing.
unsafe impl GlobalAlloc for PeakAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_growth(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_growth(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        ALLOCATED.fetch_sub(layout.size(), Ordering::SeqCst);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                record_growth(new_size - layout.size());
            } else {
                ALLOCATED.fetch_sub(layout.size() - new_size, Ordering::SeqCst);
            }
        }
        new_ptr
    }
}

// The counters are global, so this file holds one test. A second test would run beside it.
#[global_allocator]
static GLOBAL: PeakAlloc = PeakAlloc;

const FILES: &[(&str, &[u8])] = &[
    ("420", include_bytes!("generated/baseline_420_388x477.jpg")),
    ("422", include_bytes!("generated/baseline_422_200x150.jpg")),
    ("440", include_bytes!("generated/baseline_440_200x144.jpg")),
    ("444", include_bytes!("generated/baseline_444_200x150.jpg")),
    ("4x2", include_bytes!("generated/baseline_4x2_200x150.jpg")),
    (
        "mixed",
        include_bytes!("generated/baseline_2x2_1x2_200x150.jpg"),
    ),
    ("cmyk", include_bytes!("generated/cmyk_200x150.jpg")),
    ("ycck", include_bytes!("generated/ycck_200x150.jpg")),
    (
        "scans",
        include_bytes!("images/baseline_non_interleaved.jpg"),
    ),
    (
        "progressive",
        include_bytes!("generated/progressive_mixed_533x800.jpg"),
    ),
    (
        "progressive 420",
        include_bytes!("generated/progressive_420_320x240.jpg"),
    ),
    (
        "progressive ycck",
        include_bytes!("generated/ycck_progressive_200x150.jpg"),
    ),
    (
        "progressive grey",
        include_bytes!("generated/progressive_grey_2x2_300x225.jpg"),
    ),
];

/// The decoder's fixed tables and scratch, and the bookkeeping of the scans.
const FIXED: usize = 192 << 10;

#[test]
fn the_plan_bounds_what_a_decode_by_rows_holds() {
    let mut banded = 0;
    for (name, file) in FILES {
        for color in [ColorSpace::RGB, ColorSpace::RGBA, ColorSpace::Luma] {
            for refuse in [false, true] {
                // Few enough scans that the bookkeeping of the bands stays
                // below the planes of these small pictures.
                let options = DecoderOptions::default()
                    .jpeg_set_out_colorspace(color)
                    .jpeg_set_max_scans(24);
                let mut decoder = JpegDecoder::new_with_options(ZCursor::new(*file), options);
                decoder.set_refuse_truncated(refuse);
                decoder.set_progressive_bands(refuse);
                assert_eq!(decoder.rows_plan(), None);
                decoder.decode_headers().unwrap();
                let plan = decoder.rows_plan().unwrap();
                banded += usize::from(plan.bands);

                let before = ALLOCATED.load(Ordering::SeqCst);
                PEAK.store(before, Ordering::SeqCst);
                let mut rows = 0;
                decoder.decode_rows(&mut |_| rows += 1).unwrap();
                assert_eq!(rows, decoder.dimensions().unwrap().1);
                let held = PEAK.load(Ordering::SeqCst) - before;
                assert!(
                    held <= plan.total() + FIXED,
                    "{name} {color:?} refuse {refuse}: held {held}, planned {plan:?}"
                );
                println!(
                    "{name} {color:?} {refuse} held {held} of {} {plan:?}",
                    plan.total()
                );
            }
        }
    }
    assert!(banded > 0);
}
