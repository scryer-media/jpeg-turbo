//! What the encoder writes, read back by the decoder of this crate.

use std::io;

use jpeg_turbo::{
    Channel, ColorSpace, DecoderOptions, Effort, EncodeError, EncodeInput, EncodeOptions,
    InputPlane, JpegDecoder, Layout, MetadataKind, PlanarFormat, PlanarImage, PlaneRows,
    QuantTables, RowEncoder, RowWriter, Scans, ZCursor, encode_gray8, encode_gray8_into,
    encode_planes, encode_planes_into, encode_rgb8, encode_rgb8_into, encode_rgba8,
    encode_rgba8_into,
};

const SUBSAMPLINGS: [Layout; 3] = [Layout::I444, Layout::I422, Layout::I420];

struct Image {
    name: String,
    width: usize,
    height: usize,
    /// Red, green and blue.
    pixels: Vec<u8>,
}

/// Every kind of file there is.
fn modes(quality: u8) -> Vec<(String, EncodeOptions<'static>)> {
    let mut modes = Vec::new();
    for (levels, trellis, adaptive) in [
        ("trellis", true, false),
        ("rounded", false, false),
        ("adaptive", false, true),
    ] {
        let options = EncodeOptions::new(quality)
            .with_trellis(trellis)
            .with_adaptive_quantization(adaptive);
        for (name, options) in [
            ("search", options),
            ("progressive", options.with_scans(Scans::Refined)),
            ("simple", options.with_scans(Scans::Simple)),
            ("baseline", options.with_progressive(false)),
            (
                "direct",
                options
                    .with_progressive(false)
                    .with_optimized_huffman(false),
            ),
        ] {
            modes.push((format!("{name}, {levels}"), options));
        }
    }
    modes
}

fn decode_as(file: &[u8], colour: ColorSpace) -> (usize, usize, Vec<u8>) {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(colour);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.set_refuse_truncated(true);
    let pixels = decoder.decode().expect("the decoder reads the file");
    let (width, height) = decoder.dimensions().unwrap();
    (width, height, pixels)
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: f64 = a
        .iter()
        .zip(b)
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum();
    if sum == 0.0 {
        return 99.0;
    }
    10.0 * (255.0 * 255.0 * a.len() as f64 / sum).log10()
}

/// A smooth picture: slopes and one wave.
fn smooth(width: usize, height: usize) -> Image {
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let wave = 40.0 * ((x as f64 / 9.0).sin() + (y as f64 / 7.0).cos());
            let slope = |n: usize, of: usize| 120.0 * n as f64 / of as f64;
            pixels.push((60.0 + slope(x, width) + wave / 2.0) as u8);
            pixels.push((70.0 + slope(y, height) + wave / 2.0) as u8);
            pixels.push((180.0 - slope(x + y, width + height) + wave / 2.0) as u8);
        }
    }
    Image {
        name: format!("smooth {width}x{height}"),
        width,
        height,
        pixels,
    }
}

fn noise(width: usize, height: usize) -> Image {
    let mut state = 99_u32;
    let pixels = (0..width * height * 3)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        })
        .collect();
    Image {
        name: format!("noise {width}x{height}"),
        width,
        height,
        pixels,
    }
}

/// Black bars and dots on white.
fn text(width: usize, height: usize) -> Image {
    let pixels = (0..width * height)
        .flat_map(|at| {
            let (x, y) = (at % width, at / width);
            let ink = y % 12 > 3 && (x * 7 + y / 12 * 5) % 11 < 4 || (x / 3 + y / 3) % 17 == 0;
            [if ink { 0 } else { 255 }; 3]
        })
        .collect();
    Image {
        name: format!("text {width}x{height}"),
        width,
        height,
        pixels,
    }
}

/// The tracked images that are not all alike, and pictures made here.
fn pictures() -> Vec<Image> {
    let mut images = vec![smooth(200, 120), noise(64, 48), text(160, 96)];
    let root = env!("CARGO_MANIFEST_DIR");
    for name in [
        "images/non_interleaved_420_64x64.jpg",
        "images/non_interleaved_444_64x64.jpg",
        "images/non_interleaved_422_65x65.jpg",
        "truncation/c444.jpg",
        "truncation/c420_64x48.jpg",
    ] {
        let file = std::fs::read(format!("{root}/tests/{name}")).unwrap();
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
        let pixels = decoder.decode().unwrap();
        let (width, height) = decoder.dimensions().unwrap();
        images.push(Image {
            name: name.into(),
            width,
            height,
            pixels,
        });
    }
    images
}

fn encode(image: &Image, options: &EncodeOptions<'_>) -> Vec<u8> {
    let (width, height) = (image.width as u32, image.height as u32);
    encode_rgb8(&image.pixels, width, height, options).unwrap()
}

/// Planes of a smooth picture, with rows further apart than they are long.
fn planes(subsampling: Layout, width: usize, height: usize) -> [(Vec<u8>, usize, usize); 3] {
    let (across, down) = match subsampling {
        Layout::I444 => (1, 1),
        Layout::I422 => (2, 1),
        Layout::I420 => (2, 2),
        other => panic!("{other:?} is not written"),
    };
    [(1, 1, 50), (across, down, 90), (across, down, 140)].map(|(across, down, base)| {
        let (width, height) = (width.div_ceil(across), height.div_ceil(down));
        let samples = (0..(width + 3) * height)
            .map(|at| (base + at % (width + 3) / 2 + at / (width + 3)) as u8)
            .collect();
        (samples, width, height)
    })
}

#[test]
fn every_mode_size_and_input_is_read_back() {
    const FLOORS: [(u8, f64); 3] = [(30, 24.0), (75, 28.0), (95, 32.0)];
    for (width, height) in [(1, 1), (7, 5), (17, 33), (65, 65), (100, 23)] {
        let image = smooth(width, height);
        let rgba: Vec<u8> = image
            .pixels
            .chunks_exact(3)
            .enumerate()
            .flat_map(|(at, p)| [p[0], p[1], p[2], at as u8])
            .collect();
        let gray: Vec<u8> = image.pixels.iter().step_by(3).copied().collect();
        let (w, h) = (width as u32, height as u32);
        for (quality, floor) in FLOORS {
            for (mode, options) in modes(quality) {
                let context = format!("{mode}, {width}x{height}, quality {quality}");
                let file = encode_gray8(&gray, w, h, &options).unwrap();
                let (found_w, found_h, found) = decode_as(&file, ColorSpace::Luma);
                assert_eq!((found_w, found_h), (width, height), "{context}");
                let score = psnr(&gray, &found);
                assert!(score > floor, "grey, {context}: {score}");

                for subsampling in SUBSAMPLINGS {
                    let context = format!("{subsampling:?}, {context}");
                    for interval in [0, 3] {
                        let options = options
                            .with_subsampling(subsampling)
                            .with_restart_interval(interval);
                        let file = encode(&image, &options);
                        let (found_w, found_h, found) = decode_as(&file, ColorSpace::RGB);
                        assert_eq!((found_w, found_h), (width, height), "{context}");
                        let score = psnr(&image.pixels, &found);
                        assert!(score > floor, "{context}: {score}");
                        // Alpha changes nothing.
                        assert!(file == encode_rgba8(&rgba, w, h, &options).unwrap());
                    }

                    let own = planes(subsampling, width, height);
                    let input = own
                        .each_ref()
                        .map(|(samples, width, _)| InputPlane::new(samples, width + 3));
                    let input = PlanarImage::new(w, h, subsampling, &input);
                    let file = encode_planes(&input, &options).unwrap();
                    let (found_w, found_h, found) = decode_as(&file, ColorSpace::YCbCr);
                    assert_eq!((found_w, found_h), (width, height), "{context}");
                    let expected: Vec<u8> = own[0]
                        .0
                        .chunks(width + 3)
                        .flat_map(|row| &row[..width])
                        .copied()
                        .collect();
                    let luma: Vec<u8> = found.iter().step_by(3).copied().collect();
                    let score = psnr(&expected, &luma);
                    assert!(score > floor, "planes, {context}: {score}");
                    if subsampling == Layout::I444 {
                        for plane in [1, 2] {
                            let expected: Vec<u8> = own[plane]
                                .0
                                .chunks(width + 3)
                                .flat_map(|row| &row[..width])
                                .copied()
                                .collect();
                            let samples = found.iter().skip(plane).step_by(3);
                            let samples: Vec<u8> = samples.copied().collect();
                            let score = psnr(&expected, &samples);
                            assert!(score > floor, "plane {plane}, {context}: {score}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn rows_give_the_same_file_however_they_come() {
    for image in [smooth(65, 65), noise(33, 40), text(100, 31)] {
        let (width, height) = (image.width as u32, image.height as u32);
        for (mode, options) in modes(80) {
            for subsampling in SUBSAMPLINGS {
                let options = options.with_subsampling(subsampling);
                let whole = encode(&image, &options);
                for group in [1, 7, 16, 100] {
                    let mut encoder = RowEncoder::rgb8(width, height, &options).unwrap();
                    encoder.push_rows(&[]).unwrap();
                    for rows in image.pixels.chunks(group * image.width * 3) {
                        encoder.push_rows(rows).unwrap();
                    }
                    let file = encoder.finish().unwrap();
                    assert!(file == whole, "{mode}, {subsampling:?}, by {group}");
                }
                assert!(whole == encode(&image, &options.with_threads(2)), "{mode}");
            }
            let gray: Vec<u8> = image.pixels.iter().step_by(3).copied().collect();
            let mut encoder = RowEncoder::gray8(width, height, &options).unwrap();
            for rows in gray.chunks(3 * image.width) {
                encoder.push_rows(rows).unwrap();
            }
            let whole = encode_gray8(&gray, width, height, &options.with_threads(2)).unwrap();
            assert!(encoder.finish().unwrap() == whole, "{mode}");
        }
    }
}

#[test]
fn a_file_that_is_written_out_is_the_same() {
    for image in [smooth(65, 65), noise(130, 140)] {
        let (width, height) = (image.width as u32, image.height as u32);
        let (rgb, row) = (&image.pixels, image.width * 3);
        for (mode, options) in modes(80) {
            for threads in [1, 3] {
                let options = options.with_threads(threads);
                let mut file = Vec::new();
                encode_rgb8_into(rgb, width, height, &options, &mut file).unwrap();
                assert!(file == encode(&image, &options), "{mode}, {threads}");

                let mut writer =
                    RowWriter::new(width, height, EncodeInput::Rgb8, &options, vec![7]).unwrap();
                for rows in rgb.chunks(5 * row) {
                    writer.push_rows(rows).unwrap();
                }
                let written = writer.finish().unwrap();
                assert!(written[0] == 7 && written[1..] == file, "{mode}, {threads}");
            }

            let rgba: Vec<u8> = rgb.chunks(3).flat_map(|p| [p[0], p[1], p[2], 9]).collect();
            let mut file = Vec::new();
            encode_rgba8_into(&rgba, width, height, &options, &mut file).unwrap();
            assert!(file == encode(&image, &options), "{mode}");

            let gray = &rgb[..image.width * image.height];
            file.clear();
            encode_gray8_into(gray, width, height, &options, &mut file).unwrap();
            assert!(file == encode_gray8(gray, width, height, &options).unwrap());

            let planes = [InputPlane::new(rgb, image.width); 3];
            let planes = PlanarImage::new(width, height, Layout::I420, &planes);
            file.clear();
            encode_planes_into(&planes, &options, &mut file).unwrap();
            assert!(file == encode_planes(&planes, &options).unwrap(), "{mode}");
        }
    }
}

/// Takes some bytes and then no more.
struct Full(usize);

impl io::Write for Full {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0 == 0 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let taken = bytes.len().min(self.0);
        self.0 -= taken;
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_writer_that_fails_ends_the_encode() {
    let image = noise(200, 200);
    let error = EncodeError::Write(io::ErrorKind::StorageFull);
    for (mode, options) in modes(90) {
        let whole = encode(&image, &options).len();
        for room in [0, 10, 5000, whole - 1] {
            for threads in [1, 3] {
                let options = options.with_threads(threads);
                let result = encode_rgb8_into(&image.pixels, 200, 200, &options, Full(room));
                assert_eq!(result, Err(error), "{mode}, {room}");
            }
            let mut writer =
                RowWriter::new(200, 200, EncodeInput::Rgb8, &options, Full(room)).unwrap();
            // Once it failed it takes no more.
            let mut failed = false;
            for rows in image.pixels.chunks(20 * 600) {
                match writer.push_rows(rows) {
                    Ok(()) => assert!(!failed, "{mode}, {room}"),
                    Err(result) => {
                        assert_eq!(result, error);
                        failed = true;
                    }
                }
            }
            assert_eq!(writer.finish().err(), Some(error), "{mode}, {room}");
        }
        let result = encode_rgb8_into(&image.pixels, 200, 200, &options, Full(whole));
        assert_eq!(result, Ok(()), "{mode}");
    }
    assert!(error.to_string().contains("writing"), "{error}");
}

#[test]
fn metadata_comes_back() {
    let icc: Vec<u8> = (0..200_000_u32).map(|at| (at * 7 / 3) as u8).collect();
    let exif = b"MM\0*\0\0\0\x08\0\0\0\0\0\0";
    let prefixed = [b"Exif\0\0", &exif[..]].concat();
    let xmp = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>";
    let image = smooth(20, 20);
    for (_, options) in modes(80) {
        for exif_as_given in [&exif[..], &prefixed] {
            let options = options
                .with_icc_profile(&icc)
                .with_exif(exif_as_given)
                .with_xmp(xmp);
            let file = encode(&image, &options);
            let mut decoder = JpegDecoder::new(ZCursor::new(&file));
            decoder.decode().unwrap();
            assert!(decoder.icc_profile().as_deref() == Some(&icc[..]));
            assert_eq!(decoder.exif().map(Vec::as_slice), Some(&exif[..]));
            assert_eq!(decoder.xmp().map(Vec::as_slice), Some(&xmp[..]));
        }
    }

    let empty = EncodeOptions::new(80)
        .with_icc_profile(&[])
        .with_exif(&[])
        .with_xmp(&[]);
    assert!(encode(&image, &empty) == encode(&image, &EncodeOptions::new(80)));
}

#[test]
fn metadata_that_is_too_long_is_refused() {
    let image = smooth(8, 8);
    let options = EncodeOptions::new(80);
    let data = vec![1; 65_519 * 255 + 1];
    let error = |options: &EncodeOptions<'_>| encode_rgb8(&image.pixels, 8, 8, options).err();
    for (metadata, limit) in [
        (MetadataKind::Exif, 65_527),
        (MetadataKind::Xmp, 65_504),
        (MetadataKind::IccProfile, 65_519 * 255),
    ] {
        let with = |length| match metadata {
            MetadataKind::Exif => options.with_exif(&data[..length]),
            MetadataKind::Xmp => options.with_xmp(&data[..length]),
            _ => options.with_icc_profile(&data[..length]),
        };
        assert_eq!(error(&with(limit)), None);
        let actual = limit + 1;
        assert_eq!(
            error(&with(actual)),
            Some(EncodeError::MetadataLength {
                metadata,
                limit,
                actual
            })
        );
    }
}

/// Over the whole set, and for each picture that has not been a JPEG file
/// before. One that has been is nearest at the quality it was made with.
#[test]
fn more_quality_is_never_worse() {
    let images = pictures();
    for trellis in [true, false] {
        let mut before = vec![0.0; images.len() + 1];
        for quality in [10, 25, 40, 55, 70, 85, 95, 100] {
            let options = EncodeOptions::new(quality)
                .with_subsampling(Layout::I444)
                .with_trellis(trellis);
            let (mut all, mut all_found) = (Vec::new(), Vec::new());
            let mut scores = Vec::new();
            for image in &images {
                let (_, _, found) = decode_as(&encode(image, &options), ColorSpace::RGB);
                scores.push(psnr(&image.pixels, &found));
                all.extend_from_slice(&image.pixels);
                all_found.extend(found);
            }
            scores.push(psnr(&all, &all_found));
            for (at, (score, before)) in scores.iter().zip(&before).enumerate() {
                let name = images.get(at).map_or("all", |image| &image.name);
                assert!(
                    score >= before || name.ends_with(".jpg"),
                    "{name}, trellis {trellis}, quality {quality}: {score} after {before}"
                );
            }
            before = scores;
        }
    }
}

/// The trellis goes by code lengths it expects, not by those the file gets in
/// the end, so a file of a few hundred bytes may be a byte or two larger.
#[test]
fn the_default_effort_is_balanced() {
    assert_eq!(Effort::DEFAULT, Effort::Balanced);
    let image = &pictures()[0];
    let default = EncodeOptions::new(80);
    assert_eq!(
        encode(image, &default),
        encode(image, &default.with_effort(Effort::Balanced))
    );
    assert_ne!(
        encode(image, &default),
        encode(image, &default.with_effort(Effort::Best))
    );
}

#[test]
fn each_way_to_save_bytes_saves_them() {
    let mut totals = [0; 2];
    for image in pictures() {
        for quality in [30, 60, 75, 85, 95] {
            for subsampling in SUBSAMPLINGS {
                let options = EncodeOptions::new(quality)
                    .with_effort(Effort::Best)
                    .with_subsampling(subsampling);
                let size = |options: EncodeOptions<'_>| encode(&image, &options).len();
                let context = format!("{}, {subsampling:?}, quality {quality}", image.name);
                for (mode, options) in [
                    ("search", options),
                    ("progressive", options.with_scans(Scans::Refined)),
                    ("baseline", options.with_progressive(false)),
                ] {
                    let (with, without) = (size(options), size(options.with_trellis(false)));
                    assert!(
                        with <= without + without / 200,
                        "{context}, {mode}: {with} with trellis, {without} without"
                    );
                    totals[0] += with;
                    totals[1] += without;
                }
                let baseline = options.with_progressive(false);
                let direct = baseline.with_optimized_huffman(false);
                assert!(size(baseline) <= size(direct), "{context}");
                assert!(
                    size(options) <= size(options.with_scans(Scans::Refined)),
                    "{context}"
                );
            }
        }
    }
    println!("{} bytes with trellis, {} without", totals[0], totals[1]);
    assert!(totals[0] < totals[1] * 97 / 100);
}

/// The scans hold the same coefficients however they are divided.
#[test]
fn scans_do_not_change_the_picture() {
    for image in pictures() {
        for subsampling in SUBSAMPLINGS {
            let options = EncodeOptions::new(85)
                .with_subsampling(subsampling)
                .with_trellis(false);
            let decoded = |options: EncodeOptions<'_>| {
                decode_as(&encode(&image, &options), ColorSpace::YCbCr).2
            };
            let expected = decoded(
                options
                    .with_progressive(false)
                    .with_optimized_huffman(false),
            );
            for options in [
                options,
                options.with_restart_interval(5),
                options.with_scans(Scans::Refined),
                options.with_scans(Scans::Refined).with_restart_interval(1),
                options.with_scans(Scans::Simple),
                options.with_scans(Scans::Simple).with_restart_interval(3),
                options.with_progressive(false),
            ] {
                assert!(expected == decoded(options), "{}", image.name);
            }
        }
    }
}

/// An effort is the options it names, whatever was set before, and what is set
/// after it counts.
#[test]
fn an_effort_stands_for_four_options() {
    let image = smooth(90, 70);
    let file = |options| encode(&image, &options);
    let new = EncodeOptions::new(70);
    let direct = new.with_progressive(false).with_optimized_huffman(false);
    for (effort, trellis, options) in [
        (Effort::Best, true, new.with_scans(Scans::Search)),
        (Effort::Balanced, true, new.with_scans(Scans::Simple)),
        (Effort::Fast, false, new.with_scans(Scans::Simple)),
        (Effort::Fastest, false, direct),
    ] {
        let expected = file(options.with_trellis(trellis));
        for before in [new, direct.with_trellis(false)] {
            assert!(file(before.with_effort(effort)) == expected, "{effort:?}");
        }
        let after = new.with_effort(effort).with_trellis(!trellis);
        assert!(file(after) == file(options.with_trellis(!trellis)));
    }
    assert!(file(new) == file(new.with_effort(Effort::DEFAULT)));
}

#[test]
fn quality_decides_the_subsampling() {
    let image = smooth(32, 32);
    for (quality, subsampling) in [(79, Layout::I420), (80, Layout::I444)] {
        let options = EncodeOptions::new(quality);
        assert!(encode(&image, &options) == encode(&image, &options.with_subsampling(subsampling)));
    }
}

/// What the levels are chosen by does not change with the way they are coded.
#[test]
fn adaptive_levels_do_not_depend_on_the_mode() {
    for image in pictures() {
        for subsampling in SUBSAMPLINGS {
            for tables in [QuantTables::Jpegli, QuantTables::AnnexK] {
                let options = EncodeOptions::new(60)
                    .with_subsampling(subsampling)
                    .with_quant_tables(tables)
                    .with_trellis(false);
                let adaptive = options.with_adaptive_quantization(true);
                let decoded = |options: EncodeOptions<'_>| {
                    decode_as(&encode(&image, &options), ColorSpace::YCbCr).2
                };
                let direct = adaptive
                    .with_progressive(false)
                    .with_optimized_huffman(false);
                let context = format!("{}, {subsampling:?}, {tables:?}", image.name);
                assert!(decoded(adaptive) == decoded(direct), "{context}");
                let sizes = [adaptive, options].map(|options| encode(&image, &options).len());
                assert!(
                    sizes[0] <= sizes[1] + sizes[1] / 200,
                    "{context}: {sizes:?}"
                );
            }
        }
    }
}

/// The trellis weighs each block itself.
#[test]
fn adaptive_quantization_does_nothing_with_the_trellis() {
    let image = text(100, 60);
    let options = EncodeOptions::new(70);
    let adaptive = options.with_adaptive_quantization(true);
    assert!(encode(&image, &options) == encode(&image, &adaptive));
    assert_eq!(
        options.memory_estimate(100, 60, EncodeInput::Rgb8),
        adaptive.memory_estimate(100, 60, EncodeInput::Rgb8)
    );
}

#[test]
fn small_pictures_can_be_adaptive() {
    let sizes = [1, 2, 7, 8, 9, 16, 17];
    for width in sizes {
        for height in sizes {
            for image in [smooth(width, height), noise(width, height)] {
                for subsampling in SUBSAMPLINGS {
                    for quality in [1, 50, 100] {
                        let options = EncodeOptions::new(quality)
                            .with_subsampling(subsampling)
                            .with_trellis(false)
                            .with_adaptive_quantization(true);
                        for options in [
                            options,
                            options
                                .with_progressive(false)
                                .with_optimized_huffman(false),
                        ] {
                            let file = encode(&image, &options);
                            let (w, h, _) = decode_as(&file, ColorSpace::RGB);
                            assert_eq!((w, h), (width, height), "{}", image.name);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn annex_k_tables_are_written() {
    let options = EncodeOptions::new(50).with_quant_tables(QuantTables::AnnexK);
    let file = encode(&smooth(16, 16), &options);
    // Both tables in one segment after the JFIF one.
    assert_eq!(file[20..28], [0xFF, 0xDB, 0, 132, 0, 16, 11, 12]);
    assert_eq!(file[24 + 65..24 + 69], [1, 17, 18, 18]);
}

#[test]
fn wrong_input_is_an_error() {
    let options = EncodeOptions::new(80);
    for (width, height) in [
        (0, 1),
        (1, 0),
        (65_536, 1),
        (1, 65_536),
        (u32::MAX, u32::MAX),
    ] {
        let expected = Some(EncodeError::Dimensions { width, height });
        assert_eq!(encode_rgb8(&[], width, height, &options).err(), expected);
        assert_eq!(RowEncoder::gray8(width, height, &options).err(), expected);
    }
    for quality in [0, 101] {
        let found = encode_gray8(&[0], 1, 1, &EncodeOptions::new(quality)).err();
        assert_eq!(found, Some(EncodeError::Quality(quality)));
    }
    for layout in [Layout::I400, Layout::I440, Layout::I411, Layout::Other] {
        let options = options.with_subsampling(layout);
        let expected = Some(EncodeError::Layout(layout));
        assert_eq!(encode_rgb8(&[0; 3], 1, 1, &options).err(), expected);
        assert_eq!(RowEncoder::rgba8(1, 1, &options).err(), expected);
        // Grey has no chroma, and the planes have a layout of their own.
        assert_eq!(encode_gray8(&[0], 1, 1, &options).err(), None);
    }
    assert_eq!(
        encode_rgba8(&[0; 15], 2, 2, &options).err(),
        Some(EncodeError::BufferLength {
            expected: 16,
            actual: 15
        })
    );

    let mut encoder = RowEncoder::rgb8(2, 3, &options).unwrap();
    assert_eq!(
        encoder.push_rows(&[0; 7]),
        Err(EncodeError::RowLength {
            expected: 6,
            actual: 7
        })
    );
    encoder.push_rows(&[0; 12]).unwrap();
    let too_many = EncodeError::RowCount {
        expected: 3,
        actual: 4,
    };
    assert_eq!(encoder.push_rows(&[0; 12]), Err(too_many));
    assert_eq!(
        encoder.finish().err(),
        Some(EncodeError::RowCount {
            expected: 3,
            actual: 2
        })
    );

    let samples = [0; 16];
    let plane = |length, stride| InputPlane::new(&samples[..length], stride);
    let encode_as = |layout, planes: &[InputPlane<'_>]| {
        encode_planes(&PlanarImage::new(3, 3, layout, planes), &options).err()
    };
    let encode = |planes: [InputPlane<'_>; 3]| encode_as(Layout::I420, &planes);
    let chroma = plane(4, 2);
    assert_eq!(encode([plane(9, 3), chroma, chroma]), None);
    assert_eq!(encode([plane(11, 4), chroma, chroma]), None);
    assert_eq!(encode_as(Layout::I400, &[plane(9, 3)]), None);
    for (layout, expected, planes) in [
        (Layout::I400, 1, &[plane(9, 3); 3][..]),
        (Layout::I420, 3, &[plane(9, 3)]),
        (Layout::I444, 3, &[]),
    ] {
        let actual = planes.len();
        let expected = Some(EncodeError::PlaneCount { expected, actual });
        assert_eq!(encode_as(layout, planes), expected);
    }
    for layout in [Layout::I440, Layout::I411, Layout::Other] {
        let expected = Some(EncodeError::Layout(layout));
        assert_eq!(encode_as(layout, &[plane(9, 3); 3]), expected);
        let format = PlanarFormat::new(3, 3, layout);
        assert_eq!(RowEncoder::planes(&format, &options).err(), expected);
    }
    assert_eq!(
        encode([plane(9, 3), plane(4, 1), chroma]),
        Some(EncodeError::PlaneStride {
            plane: Channel::Cb,
            width: 2,
            stride: 1
        })
    );
    assert_eq!(
        encode([plane(9, 3), chroma, plane(3, 2)]),
        Some(EncodeError::PlaneLength {
            plane: Channel::Cr,
            expected: 4,
            actual: 3
        })
    );
}

#[test]
fn wrong_rows_of_planes_are_an_error_and_not_taken() {
    use Channel::{Cb, Cr, Luma, Red};

    let options = EncodeOptions::new(80);
    let samples = [90; 64];
    let rows = |channel, width, rows| PlaneRows::new(channel, width, rows, 8, &samples);
    // 5 by 7 pixels in 4:2:0.
    let first = [rows(Luma, 5, 0..4), rows(Cb, 3, 0..2), rows(Cr, 3, 0..2)];
    let last = [rows(Luma, 5, 4..7), rows(Cb, 3, 2..4), rows(Cr, 3, 2..4)];
    let nothing = [rows(Luma, 5, 7..7), rows(Cb, 3, 4..4), rows(Cr, 3, 4..4)];

    let format = PlanarFormat::new(5, 7, Layout::I420);
    let mut encoder = RowEncoder::planes(&format, &options).unwrap();
    let [luma, cb, cr] = first.clone();
    let short = PlaneRows::new(Cr, 3, 0..2, 8, &samples[..10]);
    let narrow = PlaneRows::new(Cb, 3, 0..2, 2, &samples);
    let far = PlaneRows::new(Cb, 3, 0..2, usize::MAX, &samples);
    let start = |plane, expected, actual| EncodeError::PlaneStart {
        plane,
        expected,
        actual,
    };
    let count = |plane, expected, actual| EncodeError::PlaneRowCount {
        plane,
        expected,
        actual,
    };
    let wrong: [(&[PlaneRows<'_>], EncodeError); 13] = [
        (
            &[],
            EncodeError::PlaneCount {
                expected: 3,
                actual: 0,
            },
        ),
        (
            std::slice::from_ref(&luma),
            EncodeError::PlaneCount {
                expected: 3,
                actual: 1,
            },
        ),
        (
            &[rows(Red, 5, 0..4), cb.clone(), cr.clone()],
            EncodeError::PlaneChannel {
                expected: Luma,
                actual: Red,
            },
        ),
        (
            &[luma.clone(), cr.clone(), cb.clone()],
            EncodeError::PlaneChannel {
                expected: Cb,
                actual: Cr,
            },
        ),
        (
            &[luma.clone(), rows(Cb, 2, 0..2), cr.clone()],
            EncodeError::PlaneWidth {
                plane: Cb,
                expected: 3,
                actual: 2,
            },
        ),
        (&last, start(Luma, 0, 4)),
        (
            &[luma.clone(), cb.clone(), rows(Cr, 3, 1..3)],
            start(Cr, 0, 1),
        ),
        (
            &[rows(Luma, 5, 0..3), cb.clone(), cr.clone()],
            count(Luma, 4, 3),
        ),
        (
            &[luma.clone(), cb.clone(), rows(Cr, 3, 0..1)],
            count(Cr, 2, 1),
        ),
        (
            &[rows(Luma, 5, 0..8), rows(Cb, 3, 0..4), rows(Cr, 3, 0..4)],
            EncodeError::RowCount {
                expected: 7,
                actual: 8,
            },
        ),
        (
            &[luma.clone(), narrow, cr.clone()],
            EncodeError::PlaneStride {
                plane: Cb,
                width: 3,
                stride: 2,
            },
        ),
        (
            &[luma.clone(), cb.clone(), short],
            EncodeError::PlaneLength {
                plane: Cr,
                expected: 11,
                actual: 10,
            },
        ),
        (
            &[luma.clone(), far, cr],
            EncodeError::PlaneLength {
                plane: Cb,
                expected: usize::MAX,
                actual: 64,
            },
        ),
    ];
    for (planes, expected) in &wrong {
        assert_eq!(encoder.push_plane_rows(planes), Err(*expected));
    }
    let planes = EncodeInput::Planes(Layout::I420);
    assert_eq!(encoder.push_rows(&[]), Err(EncodeError::Input(planes)));
    assert_eq!(encoder.push_plane_rows(&first), Ok(()));
    assert_eq!(encoder.push_plane_rows(&first), Err(start(Luma, 4, 0)));
    assert_eq!(encoder.push_plane_rows(&last), Ok(()));
    assert_eq!(encoder.push_plane_rows(&nothing), Ok(()));
    let file = encoder.finish().unwrap();
    let plane = |width| InputPlane::new(&samples, width);
    let planes = [plane(5), plane(3), plane(3)];
    let whole = PlanarImage::new(5, 7, Layout::I420, &planes);
    assert!(file == encode_planes(&whole, &options).unwrap());

    let mut encoder = RowEncoder::gray8(5, 7, &options).unwrap();
    assert_eq!(
        encoder.push_plane_rows(&first[..1]),
        Err(EncodeError::Input(EncodeInput::Gray8))
    );
    let encoder = RowEncoder::planes(&format, &options).unwrap();
    assert_eq!(
        encoder.finish().err(),
        Some(EncodeError::RowCount {
            expected: 7,
            actual: 0
        })
    );
}
