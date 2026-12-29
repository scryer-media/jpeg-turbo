//! The limit on the scans of a progressive image is held before each scan.

use jpeg_turbo::{DecodeErrors, DecoderOptions, JpegDecoder, ZCursor};

const DC: ([u8; 3], &[u8]) = ([0, 0, 0], &[0x3F]);
const AC: ([u8; 3], &[u8]) = ([1, 63, 0], &[0x3F]);
/// One whose data is missing.
const AC_CUT: ([u8; 3], &[u8]) = ([1, 63, 0], &[]);
const DC_CUT: ([u8; 3], &[u8]) = ([0, 0, 0], &[]);

/// A grey progressive image of 16x8 pixels, all of whose coefficients are
/// zero, with these scans and no end marker.
fn image(scans: &[([u8; 3], &[u8])]) -> Vec<u8> {
    let mut file = vec![0xFF, 0xD8, 0xFF, 0xDB, 0, 67, 0];
    file.extend([8; 64]);
    file.extend([0xFF, 0xC2, 0, 11, 8, 0, 8, 0, 16, 1, 1, 0x11, 0]);
    for slot in [0, 0x10] {
        file.extend([0xFF, 0xC4, 0, 20, slot, 1]);
        file.extend([0; 16]);
    }
    for (parameters, data) in scans {
        file.extend([0xFF, 0xDA, 0, 8, 1, 1, 0]);
        file.extend(parameters);
        file.extend(*data);
    }
    file
}

/// Decodes into a buffer and by rows, which have to give the same.
fn decode(file: &[u8], max_scans: usize) -> Result<Vec<u8>, DecodeErrors> {
    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .jpeg_set_max_scans(max_scans);
    let decoder = || JpegDecoder::new_with_options(ZCursor::new(file), options);
    let whole = decoder().decode();
    let mut rows = Vec::new();
    let by_rows = decoder().decode_rows(&mut |row| rows.extend_from_slice(row));
    match (&whole, by_rows) {
        (Ok(pixels), Ok(())) => assert_eq!(&rows, pixels),
        (Err(whole), Err(by_rows)) => {
            assert_eq!(format!("{whole:?}"), format!("{by_rows:?}"));
            assert!(rows.is_empty());
        }
        (whole, by_rows) => panic!("{whole:?}, by rows {by_rows:?}"),
    }
    whole
}

#[track_caller]
fn assert_refused(file: &[u8], max_scans: usize) {
    let error = decode(file, max_scans).unwrap_err();
    assert!(
        matches!(&error, DecodeErrors::Format(message)
            if *message == format!("Too many scans, exceeded limit of {max_scans}")),
        "{error:?}"
    );
}

#[test]
fn as_many_scans_as_allowed_decode() {
    let mut file = image(&[DC, AC]);
    file.extend([0xFF, 0xD9]);
    let expected = decode(&file, 100).unwrap();
    assert_eq!(decode(&file, 2).unwrap(), expected);
    assert_refused(&file, 1);
    assert_refused(&file, 0);
}

/// A scan that is cut off ends a decode that is not strict without an error,
/// unless it is one too many.
#[test]
fn a_scan_over_the_limit_is_refused_before_its_data() {
    let file = image(&[DC, AC_CUT]);
    decode(&file, 2).unwrap();
    assert_refused(&file, 1);
}

#[test]
fn no_scans_allowed_refuses_the_first() {
    assert_refused(&image(&[DC]), 0);
    assert_refused(&image(&[DC_CUT]), 0);
}
