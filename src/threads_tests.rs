//! A decode on several threads gives what one on a single thread does. In
//! these tests an image of any size is divided.

use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::JpegDecoder;
use crate::bytestream::ZCursor;
use crate::colorspace::ColorSpace;
use crate::errors::DecodeErrors;
use crate::options::DecoderOptions;
use crate::threads::{Division, Source};

const C420: &[u8] = include_bytes!("../tests/truncation/c420_64x48.jpg");
const PROGRESSIVE: &[u8] = include_bytes!("../tests/truncation/c420_prog.jpg");

#[derive(Clone, Copy, Debug)]
enum Form {
    Buffer(ColorSpace),
    Rows(ColorSpace),
    Planes,
}

#[derive(Clone, Copy, Debug)]
struct Way {
    form: Form,
    refuse: bool,
    bands: bool,
    portable: bool,
}

const fn way(form: Form, refuse: bool, bands: bool, portable: bool) -> Way {
    Way {
        form,
        refuse,
        bands,
        portable,
    }
}

const WAYS: [Way; 12] = [
    way(Form::Buffer(ColorSpace::RGB), false, false, false),
    way(Form::Buffer(ColorSpace::RGB), true, false, true),
    way(Form::Buffer(ColorSpace::RGBA), false, false, false),
    way(Form::Buffer(ColorSpace::Luma), false, false, false),
    way(Form::Rows(ColorSpace::RGB), false, false, false),
    way(Form::Rows(ColorSpace::RGB), true, false, false),
    way(Form::Rows(ColorSpace::RGB), true, true, false),
    way(Form::Rows(ColorSpace::RGBA), true, true, true),
    way(Form::Rows(ColorSpace::Luma), true, true, false),
    way(Form::Planes, false, false, false),
    way(Form::Planes, true, false, false),
    way(Form::Planes, true, true, false),
];

type Outcome = (Vec<u8>, Result<(), String>);

fn decoder(file: &[u8], way: Way, threads: usize) -> JpegDecoder<ZCursor<&[u8]>> {
    let color = match way.form {
        Form::Buffer(color) | Form::Rows(color) => color,
        Form::Planes => ColorSpace::RGB,
    };
    let options = DecoderOptions::default()
        .set_use_unsafe(!way.portable)
        .jpeg_set_out_colorspace(color);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.set_refuse_truncated(way.refuse);
    decoder.band_mode = Some(way.bands);
    decoder.set_threads(threads);
    decoder
}

/// Everything a decode hands out, and how it ends.
fn run(decoder: &mut JpegDecoder<ZCursor<&[u8]>>, way: Way) -> Outcome {
    let caller = thread::current().id();
    let mut out = Vec::new();
    let result = match way.form {
        Form::Buffer(_) => decoder.decode_headers().and_then(|()| {
            out = vec![0; decoder.output_buffer_size().unwrap()];
            decoder.decode_into(&mut out)
        }),
        Form::Rows(_) => decoder.decode_rows(&mut |row| {
            assert_eq!(thread::current().id(), caller);
            out.extend_from_slice(row);
        }),
        Form::Planes => decoder.decode_planes(&mut |rows| {
            assert_eq!(thread::current().id(), caller);
            out.push(rows.component as u8);
            out.extend((rows.first_row as u32).to_le_bytes());
            for row in rows.samples.chunks(rows.stride) {
                out.extend_from_slice(&row[..rows.width]);
            }
            ControlFlow::Continue(())
        }),
    };
    (out, result.map_err(|error| format!("{error:?}")))
}

fn assert_same(name: &str, file: &[u8], way: Way, threads: usize) {
    let one = run(&mut decoder(file, way, 1), way);
    let several = run(&mut decoder(file, way, threads), way);
    assert_eq!(several.1, one.1, "{name}, {way:?}, {threads} threads");
    assert!(several.0 == one.0, "{name}, {way:?}, {threads} threads");
}

fn files() -> Vec<(String, Vec<u8>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut files = Vec::new();
    for folder in ["images", "generated", "truncation"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let extension = path.extension().and_then(|e| e.to_str());
            if matches!(extension, Some("jpg" | "jpeg")) {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                files.push((name, std::fs::read(path).unwrap()));
            }
        }
    }
    files.sort();
    assert!(files.len() > 50);
    files
}

#[test]
#[cfg_attr(miri, ignore)]
fn every_file_decodes_as_on_one_thread() {
    for (name, file) in files() {
        for way in WAYS {
            for threads in [2, 3, 4, 8] {
                assert_same(&name, &file, way, threads);
            }
        }
    }
}

#[test]
#[cfg_attr(miri, ignore)]
fn cut_and_damaged_files_decode_as_on_one_thread() {
    let mut state = 0x2545_F491_u32;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % below.max(1)
    };
    for (name, file) in files() {
        for round in 0..12 {
            let mut file = file.clone();
            let from = file.len() / 8;
            if round % 3 == 0 {
                file.truncate(from + random(file.len() - from));
            } else {
                for _ in 0..=random(3) {
                    let at = from + random(file.len() - from);
                    file[at] = if random(4) == 0 {
                        0xFF
                    } else {
                        random(256) as u8
                    };
                }
            }
            let threads = [2, 3, 4, 8][random(4)];
            for way in WAYS {
                assert_same(&format!("{name}, round {round}"), &file, way, threads);
            }
        }
    }
}

#[test]
fn a_small_file_is_handed_from_thread_to_thread() {
    for (file, bands) in [(C420, false), (PROGRESSIVE, false), (PROGRESSIVE, true)] {
        for form in [Form::Rows(ColorSpace::RGB), Form::Planes] {
            assert_same("small", file, way(form, true, bands, false), 3);
        }
    }
}

#[test]
fn a_still_decodes_on_threads_to_the_same_pixels() {
    for file in [C420, PROGRESSIVE] {
        let still = crate::read(file, crate::DecodeLimits::default()).unwrap();
        let one = still.to_rgb8().unwrap();
        assert!(still.with_threads(3).to_rgb8().unwrap() == one);
    }
}

#[test]
fn a_caller_that_stops_gets_the_same_rows() {
    for file in [C420, PROGRESSIVE] {
        for stop in 1..40 {
            let [one, several] = [1, 4].map(|threads| {
                let way = way(Form::Rows(ColorSpace::RGB), true, false, false);
                let mut rows = Vec::new();
                let result = decoder(file, way, threads).try_decode_rows(&mut |row| {
                    rows.extend_from_slice(row);
                    if rows.len() / row.len() == stop {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                });
                (rows, format!("{result:?}"))
            });
            assert_eq!(one, several, "{stop}");
        }
    }
}

#[test]
fn a_panic_of_the_caller_ends_the_threads() {
    for stop in 0..30 {
        for form in [Form::Rows(ColorSpace::RGB), Form::Planes] {
            let mut decoder = decoder(C420, way(form, true, false, false), 4);
            let mut calls = 0;
            let mut call = || {
                calls += 1;
                // Past the last call there is nothing to stop.
                assert!(calls <= stop, "stopped");
            };
            let ended = catch_unwind(AssertUnwindSafe(|| match form {
                Form::Planes => decoder.decode_planes(&mut |_| {
                    call();
                    ControlFlow::Continue(())
                }),
                _ => decoder.decode_rows(&mut |_| call()),
            }));
            assert_eq!(ended.is_err(), calls > stop);
            assert!(calls > 0);
        }
    }
}

#[test]
fn a_cancelled_decode_gives_the_same_rows_and_can_be_repeated() {
    for file in [C420, PROGRESSIVE] {
        let way = way(Form::Buffer(ColorSpace::RGB), false, false, false);
        let whole = run(&mut decoder(file, way, 1), way);
        for polls in 0..20 {
            let [one, several] = [1, 4].map(|threads| {
                let polled = AtomicUsize::new(0);
                let mut decoder = decoder(file, way, threads);
                decoder.set_cancel_interval(1);
                decoder.set_cancel(move || polled.fetch_add(1, Ordering::Relaxed) >= polls);
                let cancelled = run(&mut decoder, way);
                decoder.set_cancel(|| false);
                assert!(run(&mut decoder, way) == whole, "{polls}, {threads}");
                cancelled
            });
            assert!(one == several, "{polls}: {:?}, {:?}", one.1, several.1);
        }
    }
}

#[test]
fn a_decode_is_divided_by_its_size() {
    let division = |threads, width, count, source| Division::new(threads, width, 16, count, source);
    let whole = Source::Whole;
    // One thread, one MCU row, and one beside the last.
    assert_eq!(division(1, 4000, 100, whole), None);
    assert_eq!(division(4, 4000, 1, whole), None);
    assert_eq!(division(4, 4000, 2, whole), None);
    // Wide rows are a job each, and narrow ones share it.
    let parts = |threads, width, count, source| {
        let division: Division = division(threads, width, count, source).unwrap();
        (division.threads, division.slots, division.rows)
    };
    assert_eq!(parts(8, 4000, 100, whole), (4, 5, 1));
    assert_eq!(parts(8, 4000, 100, Source::Baseline), (3, 4, 1));
    assert_eq!(parts(8, 4000, 100, Source::Bands), (2, 4, 1));
    assert_eq!(parts(2, 500, 100, Source::Baseline), (2, 4, 2));
    assert_eq!(parts(8, 8, 5, whole), (4, 4, 1));
}

#[test]
fn a_file_that_ends_early_is_refused_on_threads_too() {
    let way = way(Form::Rows(ColorSpace::RGB), true, false, false);
    let mut decoder = decoder(&C420[..C420.len() - 20], way, 4);
    let result = decoder.decode_rows(&mut |_| {});
    assert!(matches!(result, Err(DecodeErrors::Truncated)));
}
