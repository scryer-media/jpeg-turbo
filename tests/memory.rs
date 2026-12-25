//! The most bytes that a decode has allocated at one time.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError};

use jpeg_turbo::{ColorSpace, DecoderOptions, JpegDecoder, JpegScale, ZCursor};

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
        USED.fetch_sub(block.size(), SeqCst);
        new
    }

    unsafe fn dealloc(&self, old: *mut u8, block: Layout) {
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.dealloc(old, block) };
        USED.fetch_sub(block.size(), SeqCst);
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

fn alone() -> MutexGuard<'static, ()> {
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A grey picture of three components, whose every coefficient is zero. The
/// sampling factors of the first are `luma`, those of the others 1.
fn picture(width: usize, height: usize, luma: u8, progressive: bool) -> Vec<u8> {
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
    let (across, down) = (usize::from(luma >> 4), usize::from(luma & 15));
    let mcus = width.div_ceil(8 * across) * height.div_ceil(8 * down);
    let all = mcus * (across * down + 2);
    // The blocks in a scan of one component.
    let alone = |i: usize| {
        let (h, v) = if i == 0 { (across, down) } else { (1, 1) };
        (width * h).div_ceil(across).div_ceil(8) * (height * v).div_ceil(down).div_ceil(8)
    };

    let mut file = vec![0xFF, 0xD8];
    let mut table = vec![0];
    table.extend([8; 64]);
    segment(&mut file, 0xDB, &table);
    let mut frame = vec![8];
    frame.extend((height as u16).to_be_bytes());
    frame.extend((width as u16).to_be_bytes());
    frame.extend([3, 1, luma, 0, 2, 0x11, 0, 3, 0x11, 0]);
    segment(&mut file, if progressive { 0xC2 } else { 0xC0 }, &frame);
    // One code each: 0, for no difference in DC and for no more AC.
    let mut one_code = [0; 18];
    one_code[1] = 1;
    segment(&mut file, 0xC4, &one_code);
    one_code[0] = 0x10;
    segment(&mut file, 0xC4, &one_code);
    if progressive {
        segment(&mut file, 0xDA, &[3, 1, 0, 2, 0, 3, 0, 0, 0, 0]);
        zeros(&mut file, all);
        // The high bits, and then the last one.
        for bits in [0x01, 0x10] {
            for i in 0..3 {
                segment(&mut file, 0xDA, &[1, i + 1, 0, 1, 63, bits]);
                zeros(&mut file, alone(usize::from(i)));
            }
        }
    } else {
        segment(&mut file, 0xDA, &[3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
        zeros(&mut file, 2 * all);
    }
    file.extend([0xFF, 0xD9]);
    file
}

/// The most bytes a decode by rows had allocated.
fn rows(file: &[u8], refuse: bool) -> usize {
    rows_at(file, refuse, None)
}

fn rows_at(file: &[u8], refuse: bool, scale: Option<JpegScale>) -> usize {
    let before = USED.load(SeqCst);
    MOST.store(before, SeqCst);
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .jpeg_set_scale(scale);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.set_refuse_truncated(refuse);
    decoder.set_progressive_bands(refuse);
    let mut rows = 0;
    decoder.decode_rows(&mut |_| rows += 1).unwrap();
    assert_eq!(rows, decoder.output_dimensions().unwrap().1);
    MOST.load(SeqCst) - before
}

/// Tables, the scratch of upsampling, and what else does not grow with an
/// MCU row.
const TABLES: usize = 40_000;

#[test]
fn rows_of_a_baseline_image_take_one_mcu_row_of_samples() {
    let _alone = alone();
    for (luma, chroma) in [(0x11, 2), (0x21, 1)] {
        for width in [2000, 3840] {
            let file = picture(width, 64, luma, false);
            let samples = width * 8 + width * 8 * chroma;
            // Seven rows of 16 bits of the output's width.
            let scratch = 7 * 2 * width;
            let taken = rows(&file, false);
            assert!(
                taken <= samples + scratch + TABLES,
                "{luma:x} {width}: {taken}"
            );
            // The MCU row that waits for the next one.
            let taken = rows(&file, true);
            assert!(
                taken <= 2 * samples + scratch + TABLES,
                "{luma:x} {width}: {taken}"
            );
        }
    }
    // Both ways, where one MCU row used to take 18 rows of pixels besides.
    for (width, most) in [(2000, 187_776), (3840, 358_896)] {
        let taken = rows(&picture(width, 64, 0x22, false), true);
        assert!(taken <= most, "{width}: {taken}");
    }
}

#[test]
fn bands_take_their_coefficients_after_the_map_is_freed() {
    let _alone = alone();
    let (width, height) = (2000, 1504);
    let blocks = width * height / 64 * 3 / 2;
    let taken = rows(&picture(width, height, 0x22, true), true);
    // A map of 8 bytes for each block.
    assert!(taken <= blocks * 8 + TABLES, "{taken}");
}

#[test]
fn a_progressive_image_takes_its_coefficients_and_a_byte_a_block() {
    let _alone = alone();
    let (width, height) = (2000, 1504);
    let blocks = width * height / 64 * 3 / 2;
    let samples = width * 16 * 3 / 2;
    let taken = rows(&picture(width, height, 0x22, true), false);
    assert!(
        taken <= blocks * (64 * 2 + 1) + samples + 14 * width + TABLES,
        "{taken}"
    );
}

#[test]
fn a_reduced_image_takes_what_an_mcu_row_of_it_does() {
    let _alone = alone();
    let (width, height) = (2000, 1504);
    let blocks = width * height / 64 * 3 / 2;
    let [baseline, progressive] =
        [false, true].map(|progressive| picture(width, height, 0x22, progressive));
    for (scale, by) in [
        (JpegScale::Half, 2),
        (JpegScale::Quarter, 4),
        (JpegScale::Eighth, 8),
    ] {
        // An MCU row of three components of the output's size, one that
        // waits, and the rows above.
        let samples = (2 * 16 / by + 1) * 3 * (width / by);
        // A row of 16 bits of each component, and one of pixels.
        let output = 9 * (width / by + 16);
        let taken = rows_at(&baseline, true, Some(scale));
        assert!(taken <= samples + output + TABLES, "{by}: {taken}");
        // In bands, no more than the first pass of a decode at full size.
        let taken = rows_at(&progressive, true, Some(scale));
        assert!(taken <= blocks * 8 + TABLES, "{by}: {taken}");
    }
}

#[test]
fn a_reduced_image_is_written_to_its_buffer_as_it_is_decoded() {
    let _alone = alone();
    let (width, height) = (2000, 1504);
    let file = picture(width, height, 0x22, false);
    let mut pixels = vec![0; width / 2 * height / 2 * 3];
    let before = USED.load(SeqCst);
    MOST.store(before, SeqCst);
    JpegDecoder::new(ZCursor::new(&file))
        .decode_scaled_into(JpegScale::Half, &mut pixels)
        .unwrap();
    let taken = MOST.load(SeqCst) - before;
    assert!(
        taken <= 9 * width / 2 * 3 + 6 * width / 2 + TABLES,
        "{taken}"
    );
}
