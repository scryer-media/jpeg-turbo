//! `Still::with_scale`: every form of output at a part of the size.

use jpeg_turbo::{
    ColorSpace, DecodeError, DecodeLimits, DecoderOptions, JpegDecoder, JpegScale, Scale, Still,
    Truncated, ZCursor, read,
};

macro_rules! images {
    ($($name:literal)*) => { &[$(($name, include_bytes!($name))),*] };
}

const IMAGES: &[(&str, &[u8])] = images! {
    "generated/baseline_2x2_1x2_200x150.jpg"
    "generated/baseline_420_388x477.jpg"
    "generated/baseline_422_200x150.jpg"
    "generated/baseline_440_200x144.jpg"
    "generated/baseline_444_200x150.jpg"
    "generated/baseline_4x2_200x150.jpg"
    "generated/cmyk_200x150.jpg"
    "generated/grey_adobe_2x2_64x48.jpg"
    "generated/progressive_420_320x240.jpg"
    "generated/progressive_grey_2x2_300x225.jpg"
    "generated/progressive_mixed_533x800.jpg"
    "generated/rgb_scans_32x32.jpg"
    "generated/ycck_progressive_200x150.jpg"
    "images/non_interleaved_422_65x65.jpg"
    "truncation/c420_8x8.jpg"
    "truncation/c420_multiscan.jpg"
    "truncation/grey.jpg"
};

const SCALES: [(Scale, JpegScale, u32); 3] = [
    (Scale::Half, JpegScale::Half, 2),
    (Scale::Quarter, JpegScale::Quarter, 4),
    (Scale::Eighth, JpegScale::Eighth, 8),
];

fn image(name: &str) -> &'static [u8] {
    IMAGES
        .iter()
        .find(|image| image.0.ends_with(name))
        .unwrap()
        .1
}

fn open(file: &[u8]) -> Still<'_> {
    read(file, DecodeLimits::default()).unwrap()
}

/// What `JpegDecoder` makes of `file` at this size.
fn expected(file: &[u8], scale: JpegScale, color: ColorSpace) -> Vec<u8> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(color);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.decode_headers().unwrap();
    let mut out = vec![0; decoder.scaled_output_buffer_size(scale).unwrap()];
    decoder.decode_scaled_into(scale, &mut out).unwrap();
    out
}

fn rows(still: &Still<'_>, channels: usize) -> Vec<u8> {
    let mut pixels = Vec::new();
    let mut next = 0;
    let take = |rows: &jpeg_turbo::PixelRows<'_>| {
        assert_eq!(
            (rows.width(), rows.height(), rows.channels()),
            (still.scaled_width(), still.scaled_height(), channels)
        );
        assert_eq!(rows.rows().start, next);
        next = rows.rows().end;
        pixels.extend_from_slice(rows.pixels());
        Ok::<(), DecodeError>(())
    };
    match channels {
        4 => still.decode_pixel_rows(take).unwrap(),
        _ => still.decode_rgb_rows(take).unwrap(),
    }
    assert_eq!(next, still.scaled_height());
    pixels
}

#[test]
fn every_form_is_the_reduced_decode() {
    for &(name, file) in IMAGES {
        let full = open(file);
        assert_eq!(full.scaled_width(), full.width());
        assert_eq!(full.scaled_height(), full.height());
        for (scale, of_decoder, part) in SCALES {
            let still = full.clone().with_scale(scale);
            let name = format!("{name}, {scale:?}");
            assert_eq!(
                (still.width(), still.height()),
                (full.width(), full.height())
            );
            let width = still.width().div_ceil(part);
            let height = still.height().div_ceil(part);
            assert_eq!(
                (still.scaled_width(), still.scaled_height()),
                (width, height)
            );
            let area = width as usize * height as usize;
            assert_eq!(
                [still.gray_len(), still.rgb_len(), still.rgba_len()],
                [area, area * 3, area * 4]
            );

            let rgba = expected(file, of_decoder, ColorSpace::RGBA);
            let rgb = expected(file, of_decoder, ColorSpace::RGB);
            let gray = expected(file, of_decoder, ColorSpace::Luma);
            assert_eq!(rgba.len(), area * 4);
            for truncated in [Truncated::Refuse, Truncated::Fill] {
                let still = still.clone().with_truncated(truncated);
                assert!(still.to_rgba8().unwrap() == rgba, "{name}, RGBA");
                assert!(still.to_rgb8().unwrap() == rgb, "{name}, RGB");
                assert!(still.to_gray8().unwrap() == gray, "{name}, grey");
                assert!(rows(&still, 4) == rgba, "{name}, RGBA rows");
                assert!(rows(&still, 3) == rgb, "{name}, RGB rows");
            }
            let mut out = vec![1; still.rgba_len()];
            still.write_rgba8(&mut out).unwrap();
            assert!(out == rgba, "{name}, RGBA written");
            let mut out = vec![1; still.rgb_len()];
            still.write_rgb8(&mut out).unwrap();
            assert!(out == rgb, "{name}, RGB written");
            let mut out = vec![1; still.gray_len()];
            still.write_gray8(&mut out).unwrap();
            assert!(out == gray, "{name}, grey written");

            let again = still.with_scale(Scale::Full);
            assert!(again.to_rgb8().unwrap() == full.to_rgb8().unwrap());
        }
    }
}

#[test]
fn the_scale_for_a_resize() {
    // 388 by 477: 194 by 239, 97 by 120 and 49 by 60.
    let still = open(image("baseline_420_388x477.jpg"));
    for (width, height, keep, scale) in [
        (388, 477, 1.0, Scale::Full),
        (195, 100, 1.0, Scale::Full),
        (194, 239, 1.0, Scale::Half),
        (97, 239, 1.0, Scale::Half),
        (97, 121, 1.0, Scale::Half),
        (97, 120, 1.0, Scale::Quarter),
        (49, 60, 1.0, Scale::Eighth),
        (1, 1, 1.0, Scale::Eighth),
        (0, 0, 1.0, Scale::Eighth),
        // Twice as many pixels as are needed, or half.
        (97, 60, 2.0, Scale::Half),
        (48, 60, 2.0, Scale::Quarter),
        (98, 120, 0.5, Scale::Eighth),
        (1000, 1000, 1.0, Scale::Full),
        (u32::MAX, u32::MAX, f32::MAX, Scale::Full),
        (10, 10, f32::INFINITY, Scale::Full),
        (10, 10, f32::NAN, Scale::Full),
        (1000, 1000, -1.0, Scale::Eighth),
    ] {
        let chosen = still.scale_for(width, height, keep);
        assert_eq!(chosen, scale, "{width}x{height}, {keep}");
        // It goes by the file, not by a scale that is set.
        let halved = still.clone().with_scale(Scale::Half);
        assert_eq!(halved.scale_for(width, height, keep), scale);
    }
}

#[derive(Debug, PartialEq)]
enum Stop {
    Enough,
    Decode(DecodeError),
}

impl From<DecodeError> for Stop {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

#[test]
fn an_error_of_the_caller_stops_the_rows() {
    for &(name, file) in IMAGES {
        for (scale, ..) in SCALES {
            let still = open(file).with_scale(scale);
            let mut calls = 0;
            let result = still.decode_pixel_rows(|_| {
                calls += 1;
                Err(Stop::Enough)
            });
            assert_eq!((result, calls), (Err(Stop::Enough), 1), "{name}, {scale:?}");
        }
    }
}

#[test]
fn a_file_that_is_cut_short_is_refused_or_filled() {
    for &(name, file) in IMAGES {
        let cut = &file[..file.len() - file.len() / 4];
        let Ok(still) = read(cut, DecodeLimits::default()) else {
            continue;
        };
        for (scale, ..) in SCALES {
            let still = still.clone().with_scale(scale);
            assert_eq!(still.to_rgb8(), Err(DecodeError::Truncated), "{name}");
            let result = still.decode_rgb_rows(|_| Ok::<(), Stop>(()));
            assert_eq!(result, Err(Stop::Decode(DecodeError::Truncated)), "{name}");

            let still = still.with_truncated(Truncated::Fill);
            let full = still.clone().with_scale(Scale::Full).to_rgb8();
            match still.to_rgb8() {
                Ok(pixels) => assert!(rows(&still, 3) == pixels, "{name}, {scale:?}"),
                // One without a scan of the last component.
                error => assert_eq!(error, full, "{name}, {scale:?}"),
            }
        }
    }
}
