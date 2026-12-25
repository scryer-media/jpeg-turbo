//! The row and plane callbacks, and luma output of every kind of file.

use std::ops::ControlFlow;

use jpeg_turbo::{ColorSpace, DecodeErrors, DecoderOptions, JpegDecoder, JpegScale, ZCursor};

const FILES: &[(&str, &[u8])] = &[
    ("420", include_bytes!("generated/baseline_420_388x477.jpg")),
    ("422", include_bytes!("generated/baseline_422_200x150.jpg")),
    ("440", include_bytes!("generated/baseline_440_200x144.jpg")),
    (
        "440 scans",
        include_bytes!("images/non_interleaved_440_64x64.jpg"),
    ),
    (
        "444 scans",
        include_bytes!("images/tiny_non_interleaved_444.jpg"),
    ),
    ("4x2", include_bytes!("generated/baseline_4x2_200x150.jpg")),
    (
        "mixed",
        include_bytes!("generated/baseline_2x2_1x2_200x150.jpg"),
    ),
    ("rgb", include_bytes!("generated/rgb_32x32.jpg")),
    ("cmyk", include_bytes!("generated/cmyk_200x150.jpg")),
    ("ycck", include_bytes!("generated/ycck_200x150.jpg")),
    (
        "progressive",
        include_bytes!("generated/progressive_mixed_533x800.jpg"),
    ),
    (
        "progressive 420",
        include_bytes!("generated/progressive_420_320x240.jpg"),
    ),
    (
        "progressive 440",
        include_bytes!("images/progressive_440_65x65.jpg"),
    ),
    (
        "progressive grey",
        include_bytes!("generated/progressive_grey_2x2_300x225.jpg"),
    ),
];

fn decoder(file: &[u8], color: ColorSpace) -> JpegDecoder<ZCursor<&[u8]>> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(color);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.set_refuse_truncated(true);
    decoder
}

/// 9x3000, three scans of one component each, every block flat.
fn tall_non_interleaved() -> Vec<u8> {
    let mut file = vec![0xFF, 0xD8, 0xFF, 0xDB, 0, 0x43, 0];
    file.extend([8; 64]);
    file.extend([0xFF, 0xC0, 0, 17, 8]);
    file.extend(3000_u16.to_be_bytes());
    file.extend([0, 9, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    for table in [0x00, 0x10] {
        file.extend([0xFF, 0xC4, 0, 20, table, 1]);
        file.extend([0; 16]);
    }
    for id in 1..=3 {
        file.extend([0xFF, 0xDA, 0, 8, 1, id, 0, 0, 63, 0]);
        // Two zero bits for each of 2 * 375 blocks, then ones.
        file.extend([0; 187]);
        file.push(0x0F);
    }
    file.extend([0xFF, 0xD9]);
    file
}

#[test]
fn complete_files_are_not_refused() {
    let tall = tall_non_interleaved();
    let files = FILES.iter().copied().chain([("tall", tall.as_slice())]);
    for (name, file) in files {
        for color in [ColorSpace::Luma, ColorSpace::RGB, ColorSpace::RGBA] {
            let mut lenient = decoder(file, color);
            lenient.set_refuse_truncated(false);
            let expected = lenient.decode().unwrap();
            let whole = decoder(file, color).decode();
            assert_eq!(
                whole.unwrap_or_else(|e| panic!("{name} {color:?}: {e:?}")),
                expected
            );
            for bands in [false, true] {
                let mut by_rows = decoder(file, color);
                by_rows.set_progressive_bands(bands);
                let mut rows = Vec::new();
                by_rows
                    .decode_rows(&mut |row| rows.extend_from_slice(row))
                    .unwrap_or_else(|e| panic!("{name} {color:?}, rows: {e:?}"));
                assert!(rows == expected, "{name} {color:?}, rows");
            }
        }
    }
}

#[test]
fn planes_are_those_of_the_raw_output() {
    for (name, file) in FILES {
        for bands in [false, true] {
            let mut raw = decoder(file, ColorSpace::RGB);
            raw.decode_headers().unwrap();
            let mut raw = raw.raw_output();
            let layout = raw.layout().unwrap();
            let count = raw.num_components().unwrap();
            let mut expected: Vec<Vec<u8>> = layout[..count]
                .iter()
                .map(|plane| vec![0; plane.width * plane.height])
                .collect();
            let strides: Vec<usize> = layout[..count].iter().map(|plane| plane.width).collect();
            let mut slices: Vec<&mut [u8]> = expected.iter_mut().map(Vec::as_mut_slice).collect();
            raw.decode_into_planes_strided(&mut slices, &strides)
                .unwrap();

            let mut planes = vec![Vec::new(); count];
            let mut source = decoder(file, ColorSpace::Luma);
            source.set_progressive_bands(bands);
            source
                .decode_planes(&mut |rows| {
                    let plane = &mut planes[rows.component];
                    assert_eq!(rows.width, layout[rows.component].width);
                    assert_eq!(rows.first_row * rows.width, plane.len());
                    assert_eq!(rows.samples.len(), rows.rows * rows.stride);
                    for row in rows.samples.chunks_exact(rows.stride) {
                        plane.extend_from_slice(&row[..rows.width]);
                    }
                    ControlFlow::Continue(())
                })
                .unwrap();
            assert!(planes == expected, "{name}, bands {bands}");
        }
    }
}

#[test]
fn a_callback_stops_the_decode() {
    for (name, file) in FILES {
        for bands in [false, true] {
            let mut source = decoder(file, ColorSpace::RGB);
            source.set_progressive_bands(bands);
            let mut rows = 0;
            let stopped = source.try_decode_rows(&mut |_| {
                rows += 1;
                if rows == 5 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
            assert!(matches!(stopped, Err(DecodeErrors::Cancelled)), "{name}");
            assert_eq!(rows, 5, "{name}");

            let mut calls = 0;
            let stopped = source.decode_planes(&mut |_| {
                calls += 1;
                ControlFlow::Break(())
            });
            assert!(matches!(stopped, Err(DecodeErrors::Cancelled)), "{name}");
            assert_eq!(calls, 1, "{name}");

            // The decoder starts over, and gives the whole picture.
            let mut again = Vec::new();
            source
                .decode_rows(&mut |row| again.extend_from_slice(row))
                .unwrap();
            assert!(
                again == decoder(file, ColorSpace::RGB).decode().unwrap(),
                "{name}"
            );
        }
    }
}

/// A 16x16 frame of three components, all blocks flat, with the given sampling factors.
fn sampled(factors: [u8; 3]) -> Vec<u8> {
    let mut file = vec![0xFF, 0xD8, 0xFF, 0xDB, 0, 0x43, 0];
    file.extend([8; 64]);
    file.extend([0xFF, 0xC0, 0, 17, 8, 0, 16, 0, 16, 3]);
    for (id, factor) in (1..).zip(factors) {
        file.extend([id, factor, 0]);
    }
    for table in [0x00, 0x10] {
        file.extend([0xFF, 0xC4, 0, 20, table, 1]);
        file.extend([0; 16]);
    }
    file.extend([0xFF, 0xDA, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
    file.extend([0; 32]);
    file.extend([0xFF, 0xD9]);
    file
}

#[test]
fn sampling_factors_that_do_not_divide_are_refused() {
    for factors in [
        [0x13, 0x12, 0x12],
        [0x31, 0x21, 0x21],
        [0x13, 0x12, 0x11],
        [0x22, 0x13, 0x11],
    ] {
        let file = sampled(factors);
        for color in [ColorSpace::RGB, ColorSpace::RGBA] {
            let error = decoder(&file, color).decode().unwrap_err();
            assert!(
                matches!(error, DecodeErrors::Unsupported(_)),
                "{factors:x?} {color:?}: {error:?}"
            );
        }
    }
    for factors in [[0x31, 0x11, 0x11], [0x13, 0x11, 0x11], [0x41, 0x21, 0x11]] {
        let pixels = decoder(&sampled(factors), ColorSpace::RGB)
            .decode()
            .unwrap();
        assert!(pixels.iter().all(|&sample| sample == 128), "{factors:x?}");
    }
}

/// Whatever the file's colours, RGBA is RGB with an opaque alpha, and luma is close to the
/// luma of the RGB.
#[test]
fn other_outputs_agree_with_rgb() {
    for (name, file) in FILES {
        let rgb = decoder(file, ColorSpace::RGB).decode().unwrap();
        let rgba = decoder(file, ColorSpace::RGBA).decode().unwrap();
        let bgr = decoder(file, ColorSpace::BGR).decode().unwrap();
        let luma = decoder(file, ColorSpace::Luma).decode().unwrap();
        assert_eq!(luma.len() * 3, rgb.len());
        for (((rgb, rgba), bgr), &luma) in rgb
            .chunks_exact(3)
            .zip(rgba.chunks_exact(4))
            .zip(bgr.chunks_exact(3))
            .zip(&luma)
        {
            assert_eq!(rgba, [rgb[0], rgb[1], rgb[2], 255], "{name}");
            assert_eq!(bgr, [rgb[2], rgb[1], rgb[0]], "{name}");
            // A colour outside RGB is clamped, which moves its luma.
            if rgb.iter().all(|&sample| sample > 0 && sample < 255) {
                let [r, g, b] = [rgb[0], rgb[1], rgb[2]].map(f64::from);
                let want = 0.299 * r + 0.587 * g + 0.114 * b;
                assert!(
                    (want - f64::from(luma)).abs() < 2.0,
                    "{name}: {rgb:?} {luma}"
                );
            }
        }
    }
}

#[test]
fn reduced_sizes_round_up_and_leave_by_rows() {
    let file = include_bytes!("generated/baseline_420_388x477.jpg");
    for (scale, size) in [
        (JpegScale::Half, (194, 239)),
        (JpegScale::Quarter, (97, 120)),
        (JpegScale::Eighth, (49, 60)),
    ] {
        let options = DecoderOptions::default().jpeg_set_scale(scale);
        let mut source = JpegDecoder::new_with_options(ZCursor::new(file), options);
        source.decode_headers().unwrap();
        assert_eq!(source.output_dimensions(), Some(size));
        // One MCU row of three components, and the row above it.
        let plan = source.rows_plan().unwrap();
        let mcu_row = 25 * 16 * 24 * scale.numerator() / scale.denominator();
        assert!(plan.samples <= mcu_row * 3, "{plan:?}");
        let whole = source.decode().unwrap();
        assert_eq!(whole.len(), size.0 * size.1 * 3);
        let mut rows = Vec::new();
        source
            .decode_rows(&mut |row| rows.extend_from_slice(row))
            .unwrap();
        assert!(rows == whole);
    }
}

const SCALES: [JpegScale; 7] = [
    JpegScale::Eighth,
    JpegScale::Quarter,
    JpegScale::ThreeEighths,
    JpegScale::Half,
    JpegScale::FiveEighths,
    JpegScale::ThreeQuarters,
    JpegScale::SevenEighths,
];

/// The pixels of a decode that holds the whole reduced image.
fn reduced(file: &[u8], options: DecoderOptions, scale: JpegScale) -> Vec<u8> {
    let mut source = JpegDecoder::new_with_options(ZCursor::new(file), options);
    source.set_incremental_mode(true);
    source.decode_headers().unwrap();
    let mut pixels = vec![0; source.scaled_output_buffer_size(scale).unwrap()];
    source.decode_scaled_into(scale, &mut pixels).unwrap();
    pixels
}

#[test]
fn reduced_rows_are_those_of_the_whole_reduced_image() {
    for (name, file) in FILES {
        for color in [ColorSpace::RGB, ColorSpace::RGBA, ColorSpace::Luma] {
            for scale in SCALES {
                let options = DecoderOptions::default().jpeg_set_out_colorspace(color);
                let expected = reduced(file, options, scale);
                let options = options.jpeg_set_scale(Some(scale));
                for refuse in [false, true] {
                    let mut source = JpegDecoder::new_with_options(ZCursor::new(file), options);
                    source.set_refuse_truncated(refuse);
                    let mut rows = Vec::new();
                    source
                        .decode_rows(&mut |row| rows.extend_from_slice(row))
                        .unwrap();
                    assert!(rows == expected, "{name} {color:?} {scale:?} {refuse}");
                    let mut into = vec![0; expected.len()];
                    source.decode_into(&mut into).unwrap();
                    assert!(into == expected, "{name} {color:?} {scale:?} {refuse}");
                }
            }
        }
    }
}

/// At a reduced size too, each component comes an MCU row at a time, with the
/// samples that the pixels are made from.
#[test]
fn reduced_planes_are_the_samples_of_the_reduced_image() {
    for (name, file) in FILES {
        for scale in SCALES {
            let options = DecoderOptions::default().jpeg_set_scale(Some(scale));
            let mut source = JpegDecoder::new_with_options(ZCursor::new(file), options);
            source.decode_headers().unwrap();
            let (width, height) = source.output_dimensions().unwrap();
            let count = source.input_colorspace().unwrap().num_components();
            let (mut planes, mut widths) = (vec![Vec::new(); count], vec![0; count]);
            let mut next = 0;
            source
                .decode_planes(&mut |rows| {
                    assert!(rows.component == next % count || rows.first_row > 0);
                    next = rows.component + 1;
                    widths[rows.component] = rows.width;
                    assert_eq!(
                        rows.first_row * rows.width,
                        planes[rows.component].len(),
                        "{name} {scale:?}"
                    );
                    for row in rows.samples.chunks_exact(rows.stride) {
                        planes[rows.component].extend_from_slice(&row[..rows.width]);
                    }
                    ControlFlow::Continue(())
                })
                .unwrap();
            // Those of the size of the output are the output in YCbCr.
            if widths.iter().all(|&each| each == width)
                && planes.iter().all(|plane| plane.len() == width * height)
                && source.input_colorspace() == Some(ColorSpace::YCbCr)
            {
                let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::YCbCr);
                let expected = reduced(file, options, scale);
                for (at, pixel) in expected.chunks_exact(3).enumerate() {
                    assert_eq!(
                        pixel,
                        [planes[0][at], planes[1][at], planes[2][at]],
                        "{name} {scale:?} {at}"
                    );
                }
            } else if source.input_colorspace() == Some(ColorSpace::Luma) {
                let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
                assert!(
                    planes[0] == reduced(file, options, scale),
                    "{name} {scale:?}"
                );
            }
        }
    }
}

/// A progressive file cut in its first scan, with truncation accepted: a whole picture, whose
/// missing part is filled.
#[test]
fn a_progressive_file_cut_in_its_first_scan_fills_the_rest() {
    let file = include_bytes!("generated/progressive_mixed_533x800.jpg");
    let sos = file.windows(2).position(|at| at == [0xFF, 0xDA]).unwrap();
    for cut in [sos + 14, sos + 40, sos + 400] {
        let mut source = JpegDecoder::new(ZCursor::new(&file[..cut]));
        let whole = source.decode().unwrap();
        assert_eq!(whole.len(), 533 * 800 * 3);
        assert!(matches!(
            decoder(&file[..cut], ColorSpace::RGB).decode(),
            Err(DecodeErrors::Truncated)
        ));
    }
}
