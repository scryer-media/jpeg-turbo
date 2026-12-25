//! Decodes every JPEG file under the given paths with this crate and with the
//! `zune-jpeg` in `reference`, and reports each difference.
//!
//! Each file is decoded to RGB, RGBA and luma, whole and by rows, with
//! progressive files in bands and as whole planes, and with files that end
//! early refused and filled. The bytes have to be the same, and so does the
//! error: its variant and its text.

use std::{
    env, fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

const COLORS: [&str; 3] = ["rgb", "rgba", "luma"];

/// What one decode gave: the bytes handed out, and how it ended.
#[derive(PartialEq)]
struct Outcome {
    bytes: Vec<u8>,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct Mode {
    color: usize,
    by_rows: bool,
    in_bands: bool,
    refuse_truncated: bool,
}

/// The variant of an error, whose `Debug` output is only its message.
macro_rules! variant {
    ($errors:path, $error:expr) => {{
        use $errors as E;
        match $error {
            E::Format(_) => "Format",
            E::FormatStatic(_) => "FormatStatic",
            E::IllegalMagicBytes(_) => "IllegalMagicBytes",
            E::HuffmanDecode(_) => "HuffmanDecode",
            E::ZeroError => "ZeroError",
            E::DqtError(_) => "DqtError",
            E::SosError(_) => "SosError",
            E::SofError(_) => "SofError",
            E::Unsupported(_) => "Unsupported",
            E::MCUError(_) => "MCUError",
            E::ExhaustedData => "ExhaustedData",
            E::LargeDimensions(_) => "LargeDimensions",
            E::TooSmallOutput(..) => "TooSmallOutput",
            E::IoErrors(_) => "IoErrors",
            E::Truncated => "Truncated",
            // The two enums do not have to have the same variants.
            #[allow(unreachable_patterns)]
            _ => "another",
        }
    }};
}

macro_rules! decode_with {
    ($name:ident, $decoder:path, $options:path, $cursor:path, $colors:path, $errors:path) => {
        fn $name(file: &[u8], mode: Mode) -> Outcome {
            use $colors as C;
            use $cursor as Cursor;
            use $decoder as Decoder;
            use $options as Options;

            let color = [C::RGB, C::RGBA, C::Luma][mode.color];
            let options = Options::default().jpeg_set_out_colorspace(color);
            let mut decoder = Decoder::new_with_options(Cursor::new(file), options);
            decoder.set_progressive_bands(mode.in_bands);
            decoder.set_refuse_truncated(mode.refuse_truncated);
            let mut bytes = Vec::new();
            let result = catch_unwind(AssertUnwindSafe(|| {
                if mode.by_rows {
                    decoder.decode_rows(&mut |row| bytes.extend_from_slice(row))
                } else {
                    decoder.decode().map(|pixels| bytes = pixels)
                }
            }));
            let error = match result {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(format!("{}: {error:?}", variant!($errors, &error))),
                Err(_) => Some("panic".to_owned()),
            };
            Outcome { bytes, error }
        }
    };
}

decode_with!(
    decode_here,
    jpeg_turbo::JpegDecoder,
    jpeg_turbo::DecoderOptions,
    jpeg_turbo::ZCursor,
    jpeg_turbo::ColorSpace,
    jpeg_turbo::DecodeErrors
);
decode_with!(
    decode_reference,
    zune_jpeg::JpegDecoder,
    zune_core::options::DecoderOptions,
    zune_core::bytestream::ZCursor,
    zune_core::colorspace::ColorSpace,
    zune_jpeg::errors::DecodeErrors
);

#[derive(Default)]
struct Totals {
    files: usize,
    decoded: usize,
    refused: usize,
    panicked: usize,
    decodes: usize,
    different: Vec<String>,
}

fn modes() -> Vec<Mode> {
    let mut modes = Vec::new();
    for color in 0..COLORS.len() {
        for flags in 0..8 {
            modes.push(Mode {
                color,
                by_rows: flags & 1 != 0,
                in_bands: flags & 2 != 0,
                refuse_truncated: flags & 4 != 0,
            });
        }
    }
    modes
}

fn compare(path: &Path, totals: &Mutex<Totals>) {
    let file = fs::read(path).expect("read a file that was listed");
    if !file.starts_with(&[0xFF, 0xD8]) {
        return;
    }
    let mut different = Vec::new();
    let mut plain = None;
    let modes = modes();
    for &mode in &modes {
        let here = decode_here(&file, mode);
        let reference = decode_reference(&file, mode);
        if here != reference {
            different.push(format!(
                "{}: {mode:?}: {} bytes, {:?}; the reference {} bytes, {:?}",
                path.display(),
                here.bytes.len(),
                here.error,
                reference.bytes.len(),
                reference.error
            ));
        }
        // The first mode is the default one: RGB, whole, filled at the end.
        plain.get_or_insert(here.error);
    }
    let mut totals = totals.lock().unwrap();
    totals.files += 1;
    totals.decodes += modes.len();
    match plain.flatten().as_deref() {
        None => totals.decoded += 1,
        Some("panic") => totals.panicked += 1,
        Some(_) => totals.refused += 1,
    }
    totals.different.extend(different);
}

fn list(path: &Path, files: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).expect("list a folder") {
            list(&entry.expect("list a folder").path(), files);
        }
    } else {
        files.push(path.to_path_buf());
    }
}

fn main() -> ExitCode {
    let groups: Vec<PathBuf> = env::args_os().skip(1).map(PathBuf::from).collect();
    if groups.is_empty() {
        eprintln!("same-pixels <file or folder>...");
        return ExitCode::from(2);
    }
    std::panic::set_hook(Box::new(|_| {}));
    let mut same = true;
    for group in groups {
        let mut files = Vec::new();
        list(&group, &mut files);
        files.sort();
        let next = AtomicUsize::new(0);
        let totals = Mutex::new(Totals::default());
        let threads = thread::available_parallelism().map_or(1, |n| n.get().min(6));
        thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                        compare(path, &totals);
                    }
                });
            }
        });
        let totals = totals.into_inner().unwrap();
        for line in &totals.different {
            println!("{line}");
        }
        println!(
            "{}: {} files: {} decoded, {} refused, {} panicked; {} decodes each way, {} different",
            group.display(),
            totals.files,
            totals.decoded,
            totals.refused,
            totals.panicked,
            totals.decodes,
            totals.different.len()
        );
        same &= totals.different.is_empty();
    }
    if same {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
