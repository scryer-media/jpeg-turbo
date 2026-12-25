#![no_main]

//! Decodes any bytes with this crate and with libjpeg-turbo. An intact file
//! that libjpeg-turbo reads has to be read here too, in every mode, and its
//! samples may differ by no more than `JPEG_TURBO_ORACLE_ALLOW` says, 0 when it
//! is not set. What libjpeg-turbo warns of or refuses is not compared, and a file
//! that lacks a component is not intact to this crate. Nor are samples compared
//! where libjpeg-turbo with its SIMD code and without it do not agree: that is
//! so when coefficients are beyond what 8-bit samples can give. Nor where a zero
//! follows more than one byte of 0xFF, which the standard does not have: there
//! libjpeg-turbo starts a block again without clearing what it had of it.
//!
//! The library is opened when the target runs; the README says how.

use std::{env, sync::OnceLock};

use jpeg_oracle::{
    Color, Picture, compare,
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

/// Whether libjpeg-turbo makes the same picture without its SIMD code.
fn agrees_with_itself(library: &Library, file: &[u8], color: Color, there: &Picture) -> bool {
    const VARIABLE: &str = "JSIMD_FORCENONE";
    // SAFETY: the target decodes on one thread and starts no other, and
    // libFuzzer runs its inputs one after the other on that thread, so nothing
    // reads the environment meanwhile.
    unsafe { env::set_var(VARIABLE, "1") };
    let plain = library.decode(file, color);
    // SAFETY: as above.
    unsafe { env::remove_var(VARIABLE) };
    matches!(plain, Decoded::Clean(plain) if plain.samples == there.samples)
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
    if file.windows(3).any(|bytes| bytes == [0xFF, 0xFF, 0]) {
        return Corpus::Keep;
    }
    let is_cut_short = Frame::lacks_a_component(file);
    for mode in Mode::ALL {
        let here = here::decode(file, color, mode);
        if mode == Mode::Banded && is_cut_short {
            // The one mode that refuses such files.
            assert!(here.is_err(), "{mode:?}: a component is missing");
            continue;
        }
        let here = here.unwrap_or_else(|error| panic!("{mode:?}: refused: {error}"));
        let difference = compare(&here, &there).expect("pictures of one size");
        if difference.largest() > *allow && !agrees_with_itself(library, file, color, &there) {
            return Corpus::Keep;
        }
        assert!(
            difference.largest() <= *allow,
            "{mode:?}: {} samples differ, by {} at most",
            difference.count(),
            difference.largest()
        );
    }
    Corpus::Keep
});
