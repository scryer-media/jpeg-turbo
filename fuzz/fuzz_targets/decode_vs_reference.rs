#![no_main]

//! Decodes any bytes with this crate and with libjpeg-turbo. An intact file
//! that libjpeg-turbo reads has to be read here too, in every mode, and its
//! samples may differ by no more than `JPEG_TURBO_ORACLE_ALLOW` says, 0 when it
//! is not set. What libjpeg-turbo warns of or refuses is not compared.
//!
//! The library is opened when the target runs; the README says how.

use std::{env, sync::OnceLock};

use jpeg_oracle::{
    Color, compare,
    frame::Frame,
    here::{self, Mode},
    reference::{Decoded, Library},
};
use libfuzzer_sys::{Corpus, fuzz_target};

/// Larger pictures are left out, so that a few bytes of input do not cost
/// seconds of decoding.
const MOST_PIXELS: usize = 512 * 512;

static REFERENCE: OnceLock<(Library, u8)> = OnceLock::new();

fn reference() -> &'static (Library, u8) {
    REFERENCE.get_or_init(|| {
        let library = Library::from_environment().expect("open libjpeg-turbo");
        let allow = env::var("JPEG_TURBO_ORACLE_ALLOW").map_or(0, |allow| {
            allow.parse().expect("JPEG_TURBO_ORACLE_ALLOW is 0 to 255")
        });
        (library, allow)
    })
}

fuzz_target!(|file: &[u8]| -> Corpus {
    let (library, allow) = reference();
    if file.is_empty() {
        return Corpus::Reject;
    }
    match library.size(file) {
        Ok((width, height)) if width * height <= MOST_PIXELS => {}
        _ => return Corpus::Reject,
    }
    let color = Color::of_components(Frame::read(file).sampling.len());
    let Decoded::Clean(there) = library.decode(file, color) else {
        // Kept: a change to it may make an intact file.
        return Corpus::Keep;
    };
    for mode in Mode::ALL {
        let here = here::decode(file, color, mode);
        let here = here.unwrap_or_else(|error| panic!("{mode:?}: refused: {error}"));
        let difference = compare(&here, &there).expect("pictures of one size");
        assert!(
            difference.largest() <= *allow,
            "{mode:?}: {} samples differ, by {} at most",
            difference.count(),
            difference.largest()
        );
    }
    Corpus::Keep
});
