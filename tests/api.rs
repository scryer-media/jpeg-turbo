//! `read` and what `Still` decodes to: the pixels of `JpegDecoder` in every
//! form of output, and the limits and errors on the way there.

use jpeg_turbo::{
    Color, ColorSpace, DecodeError, DecodeLimits, DecoderOptions, Effort, EncodeOptions,
    JpegDecoder, Layout, Limit, MAX_DIMENSION, MAX_PIXELS, Malformed, Still, Truncated,
    Unsupported, ZCursor, decode, encode_rgb8, read,
};

macro_rules! images {
    ($($name:literal)*) => { &[$(($name, include_bytes!($name))),*] };
}

const IMAGES: &[(&str, &[u8])] = images! {
    "images/non_interleaved_420_64x64.jpg"
    "images/non_interleaved_422_64x64.jpg"
    "images/non_interleaved_422_65x65.jpg"
    "images/non_interleaved_440_64x64.jpg"
    "images/non_interleaved_444_64x64.jpg"
    "images/tiny_non_interleaved_444.jpg"
    "truncation/c420.jpg"
    "truncation/c420_64x48.jpg"
    "truncation/c420_8x8.jpg"
    "truncation/c420_multiscan.jpg"
    "truncation/c420_prog.jpg"
    "truncation/c420_prog_8x8.jpg"
    "truncation/c420_prog_rst.jpg"
    "truncation/c420_rst.jpg"
    "truncation/c422.jpg"
    "truncation/c422_prog.jpg"
    "truncation/c444.jpg"
    "truncation/c444_prog.jpg"
    "truncation/grey.jpg"
    "truncation/grey_8x8.jpg"
    "truncation/grey_prog.jpg"
    "truncation/grey_rst.jpg"
};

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

/// What `JpegDecoder` makes of `file`.
#[track_caller]
fn expected(file: &[u8], color: ColorSpace, refuse: bool) -> Vec<u8> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(color);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.set_refuse_truncated(refuse);
    decoder.decode().unwrap()
}

fn rgba_rows(still: &Still<'_>) -> Vec<u8> {
    let mut pixels = Vec::new();
    let mut next = 0;
    still
        .decode_pixel_rows(|rows| {
            assert_eq!(rows.rows().start, next);
            next = rows.rows().end;
            assert_eq!(
                (rows.width(), rows.height()),
                (still.width(), still.height())
            );
            assert_eq!(
                (rows.channels(), rows.stride()),
                (4, still.width() as usize * 4)
            );
            assert_eq!(rows.pixels().len(), rows.stride() * rows.rows().len());
            assert_eq!(rows.row(next), None);
            for y in rows.rows() {
                pixels.extend_from_slice(rows.row(y).unwrap());
            }
            Ok::<(), DecodeError>(())
        })
        .unwrap();
    assert_eq!(next, still.height());
    pixels
}

fn rgb_rows(still: &Still<'_>) -> Vec<u8> {
    let mut pixels = Vec::new();
    still
        .decode_rgb_rows(|rows| {
            assert_eq!(rows.channels(), 3);
            pixels.extend_from_slice(rows.pixels());
            Ok::<(), DecodeError>(())
        })
        .unwrap();
    pixels
}

/// Holds every form of output of `still` to these pixels.
fn check_outputs(name: &str, still: &Still<'_>, rgba: &[u8], rgb: &[u8], gray: &[u8]) {
    assert!(still.to_rgba8().unwrap() == rgba, "{name}, RGBA");
    assert!(still.to_rgb8().unwrap() == rgb, "{name}, RGB");
    assert!(still.to_gray8().unwrap() == gray, "{name}, grey");
    let mut out = vec![1; still.rgba_len()];
    still.write_rgba8(&mut out).unwrap();
    assert!(out == rgba, "{name}, RGBA written");
    let mut out = vec![1; still.rgb_len()];
    still.write_rgb8(&mut out).unwrap();
    assert!(out == rgb, "{name}, RGB written");
    let mut out = vec![1; still.gray_len()];
    still.write_gray8(&mut out).unwrap();
    assert!(out == gray, "{name}, grey written");
    for bands in [true, false] {
        let still = still.clone().with_progressive_bands(bands);
        assert!(rgba_rows(&still) == rgba, "{name}, RGBA rows, {bands}");
        assert!(rgb_rows(&still) == rgb, "{name}, RGB rows, {bands}");
    }
}

/// The start and the end of the first segment of `file` with this marker.
fn segment(file: &[u8], marker: u8) -> std::ops::Range<usize> {
    let start = file
        .windows(2)
        .position(|two| two == [0xFF, marker])
        .unwrap();
    let len = usize::from(u16::from_be_bytes([file[start + 2], file[start + 3]]));
    start..start + 2 + len
}

/// `file` with segments after its start marker.
fn with_segments(file: &[u8], segments: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = file[..2].to_vec();
    for (marker, data) in segments {
        out.extend([0xFF, *marker]);
        out.extend(u16::try_from(data.len() + 2).unwrap().to_be_bytes());
        out.extend(data);
    }
    out.extend(&file[2..]);
    out
}

/// `file` with another size in its frame header.
fn with_size(file: &[u8], width: u16, height: u16) -> Vec<u8> {
    let mut out = file.to_vec();
    let marker = if file.windows(2).any(|two| two == [0xFF, 0xC2]) {
        0xC2
    } else {
        0xC0
    };
    let at = segment(file, marker).start + 5;
    out[at..at + 2].copy_from_slice(&height.to_be_bytes());
    out[at + 2..at + 4].copy_from_slice(&width.to_be_bytes());
    out
}

/// The Adobe segment with this colour transform.
fn adobe(transform: u8) -> (u8, Vec<u8>) {
    let mut data = b"Adobe\0\x64\0\0\0\0".to_vec();
    data.push(transform);
    (0xEE, data)
}

/// An 8x8 picture whose components, each with these sampling factors, all
/// have one value. The values are 64 to 127 below 128 or above it.
fn flat(components: &[(u8, i16)]) -> Vec<u8> {
    let count = components.len() as u8;
    let mut file = vec![0xFF, 0xD8];
    let mut add = |marker: u8, data: &[u8]| {
        file.extend([0xFF, marker]);
        file.extend((data.len() as u16 + 2).to_be_bytes());
        file.extend(data);
    };
    // Every step is 8, so a DC value is the distance from 128.
    let mut table = vec![0];
    table.extend([8; 64]);
    add(0xDB, &table);
    let mut frame = vec![8, 0, 8, 0, 8, count];
    for (i, (factors, _)) in components.iter().enumerate() {
        frame.extend([i as u8 + 1, *factors, 0]);
    }
    add(0xC0, &frame);
    // 0 is for a DC difference of 7 bits and 10 for none. 0 is for no AC.
    let mut two_codes = [0; 19];
    two_codes[1..3].fill(1);
    two_codes[17] = 7;
    add(0xC4, &two_codes);
    let mut one_code = [0; 18];
    one_code[0] = 0x10;
    one_code[1] = 1;
    add(0xC4, &one_code);
    let mut scan = vec![count];
    for i in 0..count {
        scan.extend([i + 1, 0]);
    }
    scan.extend([0, 63, 0]);
    add(0xDA, &scan);
    let mut bits = String::new();
    for (factors, value) in components {
        let difference = value - 128;
        assert!((64..128).contains(&difference.abs()));
        let coded = if difference < 0 {
            difference + 127
        } else {
            difference
        };
        bits += &format!("0{coded:07b}0");
        if count > 1 {
            bits += &"100".repeat(usize::from((factors >> 4) * (factors & 15)) - 1);
        }
    }
    while !bits.len().is_multiple_of(8) {
        bits.push('1');
    }
    for byte in bits.as_bytes().chunks(8) {
        let byte = u8::from_str_radix(std::str::from_utf8(byte).unwrap(), 2).unwrap();
        file.push(byte);
        if byte == 0xFF {
            file.push(0);
        }
    }
    file.extend([0xFF, 0xD9]);
    file
}

#[test]
fn every_output_has_the_pixels_of_the_decoder() {
    for (name, file) in IMAGES {
        for truncated in [Truncated::Refuse, Truncated::Fill] {
            let still = open(file).with_truncated(truncated);
            let refuse = truncated == Truncated::Refuse;
            let rgba = expected(file, ColorSpace::RGBA, refuse);
            let rgb = expected(file, ColorSpace::RGB, refuse);
            let gray = expected(file, ColorSpace::Luma, refuse);
            assert_eq!(still.rgba_len(), rgba.len());
            check_outputs(name, &still, &rgba, &rgb, &gray);
            if refuse {
                let whole = decode(file, MAX_PIXELS).unwrap();
                assert_eq!((whole.width, whole.height), (still.width(), still.height()));
                assert!(whole.pixels == rgba, "{name}, decode");
            }
        }
    }
}

#[test]
fn a_still_knows_how_it_is_stored() {
    let cases = [
        ("c420.jpg", 48, 40, Color::YCbCr, Layout::I420, false),
        ("c422_prog.jpg", 48, 40, Color::YCbCr, Layout::I422, true),
        ("c444.jpg", 48, 40, Color::YCbCr, Layout::I444, false),
        ("grey_prog.jpg", 48, 40, Color::Gray, Layout::I400, true),
        (
            "non_interleaved_440_64x64.jpg",
            64,
            64,
            Color::YCbCr,
            Layout::I440,
            false,
        ),
    ];
    for (name, width, height, color, layout, progressive) in cases {
        let still = open(image(name));
        assert_eq!((still.width(), still.height()), (width, height), "{name}");
        assert_eq!((still.color(), still.layout()), (color, layout), "{name}");
        assert_eq!(still.is_progressive(), progressive, "{name}");
        assert_eq!(still.is_monochrome(), color == Color::Gray, "{name}");
        assert_eq!(still.bit_depth(), 8);
    }
}

/// The BT.601 luma of RGB8 pixels.
fn luma(rgb: &[u8]) -> Vec<u8> {
    let luma = |pixel: &[u8]| {
        let [r, g, b] = [0, 1, 2].map(|i| f64::from(pixel[i]));
        (0.299 * r + 0.587 * g + 0.114 * b).round() as u8
    };
    rgb.chunks(3).map(luma).collect()
}

fn opaque(rgb: &[u8]) -> Vec<u8> {
    rgb.chunks(3)
        .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
        .collect()
}

/// Grey may differ by one, as the weights are rounded.
fn check_near(name: &str, found: &[u8], expected: &[u8]) {
    assert_eq!(found.len(), expected.len());
    for (found, expected) in found.iter().zip(expected) {
        assert!(
            found.abs_diff(*expected) <= 1,
            "{name}: {found}, {expected}"
        );
    }
}

#[test]
fn rgb_files_come_in_every_form() {
    for name in ["c444.jpg", "c420.jpg", "c444_prog.jpg", "c420_prog.jpg"] {
        let file = image(name);
        // A JFIF segment would name the colours YCbCr.
        let jfif = segment(file, 0xE0);
        let plain = [&file[..jfif.start], &file[jfif.end..]].concat();
        let coded = with_segments(&plain, &[adobe(0)]);
        assert_eq!(
            open(&with_segments(file, &[adobe(0)])).color(),
            Color::YCbCr
        );
        let still = open(&coded);
        assert_eq!(still.color(), Color::Rgb);
        let rgb = expected(&coded, ColorSpace::RGB, true);
        assert!(rgb != expected(file, ColorSpace::RGB, true));
        let gray = still.to_gray8().unwrap();
        check_near(name, &gray, &luma(&rgb));
        check_outputs(name, &still, &opaque(&rgb), &rgb, &gray);
    }
}

/// An Adobe segment names the colours, but not once a scan was read.
#[test]
fn the_colors_do_not_change_after_the_first_scan() {
    for name in ["c420_multiscan.jpg", "c420_prog.jpg"] {
        let file = image(name);
        let jfif = segment(file, 0xE0);
        let plain = [&file[..jfif.start], &file[jfif.end..]].concat();
        let first = segment(&plain, 0xDA);
        let second = first.end + segment(&plain[first.end..], 0xDA).start;
        let late = with_segments(&[0xFF, 0xD8], &[adobe(0)]);
        let coded = [&plain[..second], &late[2..], &plain[second..]].concat();
        for truncated in [Truncated::Refuse, Truncated::Fill] {
            let still = open(&coded).with_truncated(truncated);
            assert_eq!(still.color(), Color::YCbCr);
            assert!(still.to_rgb8().unwrap() == open(file).to_rgb8().unwrap());
        }
    }
}

/// The standard has one byte of 0xFF before the zero. More of them, which
/// libjpeg-turbo takes too, are the same one byte of data.
#[test]
fn a_repeated_stuffed_byte_is_one_byte() {
    let mut found = 0;
    for (name, file) in IMAGES {
        let first = segment(file, 0xDA).end;
        for (at, _) in file.windows(2).enumerate().skip(first) {
            if file[at..at + 2] != [0xFF, 0] {
                continue;
            }
            found += 1;
            let more = [&file[..at], &[0xFF; 2], &file[at..]].concat();
            assert!(
                open(&more).to_rgb8().unwrap() == open(file).to_rgb8().unwrap(),
                "{name}: at {at}"
            );
            break;
        }
    }
    assert!(found > 0);
}

#[test]
fn four_component_files_come_in_every_form() {
    let plain = flat(&[(0x11, 200), (0x11, 60), (0x11, 10), (0x11, 220)]);
    let ycck = with_segments(&plain, &[adobe(2)]);
    for (name, file, color) in [("CMYK", &plain, Color::Cmyk), ("YCCK", &ycck, Color::Ycck)] {
        let still = open(file);
        assert_eq!((still.color(), still.layout()), (color, Layout::I444));
        let rgb = expected(file, ColorSpace::RGB, true);
        let gray = still.to_gray8().unwrap();
        check_near(name, &gray, &luma(&rgb));
        check_outputs(name, &still, &opaque(&rgb), &rgb, &gray);
    }
    assert_ne!(
        open(&plain).to_rgb8().unwrap(),
        open(&ycck).to_rgb8().unwrap()
    );
}

#[test]
fn a_flat_picture_has_its_value() {
    let file = flat(&[(0x11, 200)]);
    assert_eq!(open(&file).to_gray8().unwrap(), [200; 64]);
}

#[test]
fn metadata_is_the_decoders() {
    let base = image("c444.jpg");
    let icc = |number: u8, count: u8, data: &[u8]| {
        let mut segment = b"ICC_PROFILE\0".to_vec();
        segment.extend([number, count]);
        segment.extend(data);
        (0xE2, segment)
    };
    let exif = |data: &[u8]| (0xE1, [b"Exif\0\0", data].concat());
    let xmp = |data: &[u8]| (0xE1, [b"http://ns.adobe.com/xap/1.0/\0", data].concat());
    let cases = [
        vec![],
        vec![exif(b"II*\0one"), xmp(b"<x/>"), icc(1, 1, b"whole")],
        vec![
            exif(b"MM\0*one"),
            exif(b"MM\0*two"),
            xmp(b"<a/>"),
            xmp(b"<b/>"),
        ],
        vec![icc(2, 3, b"middle"), icc(3, 3, b"end"), icc(1, 3, b"start")],
        vec![icc(1, 3, b"start"), icc(3, 3, b"end")],
        vec![icc(1, 2, b"start"), icc(1, 2, b"start")],
        vec![icc(0, 2, b"start"), icc(1, 2, b"start")],
        vec![icc(0, 1, b"zero")],
        vec![icc(1, 2, b"start"), icc(2, 3, b"end")],
        vec![exif(b""), icc(1, 1, b"")],
        vec![
            (0xFE, b"a comment".to_vec()),
            (0xED, b"Photoshop 3.0\0x".to_vec()),
        ],
    ];
    for (i, segments) in cases.iter().enumerate() {
        let file = with_segments(base, segments);
        let mut decoder = JpegDecoder::new(ZCursor::new(&file));
        decoder.decode_headers().unwrap();
        let still = open(&file);
        assert_eq!(still.icc_profile(), decoder.icc_profile().as_deref(), "{i}");
        assert_eq!(still.exif(), decoder.exif().map(Vec::as_slice), "{i}");
        assert_eq!(still.xmp(), decoder.xmp().map(Vec::as_slice), "{i}");
        assert!(still.to_rgb8().unwrap() == open(base).to_rgb8().unwrap());
    }
    let file = with_segments(base, &cases[3]);
    assert_eq!(open(&file).icc_profile(), Some(&b"startmiddleend"[..]));
}

#[test]
fn a_size_over_the_limits_is_refused() {
    let largest = u16::try_from(MAX_DIMENSION).unwrap();
    for name in ["c420_8x8.jpg", "c420_prog_8x8.jpg", "grey_8x8.jpg"] {
        let file = with_size(image(name), largest, largest);
        let limits = DecodeLimits::default();
        assert_eq!(
            read(&file, limits).unwrap_err(),
            DecodeError::TooLarge {
                width: MAX_DIMENSION,
                height: MAX_DIMENSION,
                limits,
            }
        );
        // The size alone is enough to refuse a file that has nothing else.
        let cut = &file[..file.len() - 40];
        assert!(matches!(
            read(cut, limits),
            Err(DecodeError::TooLarge { .. })
        ));
        assert_eq!(read(&file, u64::MAX).unwrap().width(), MAX_DIMENSION);
    }
    let file = image("c420.jpg");
    let limits = DecodeLimits::default;
    assert!(read(file, 48 * 40).is_ok());
    assert!(read(file, 48 * 40 - 1).is_err());
    assert!(read(file, limits().with_max_width(48).with_max_height(40)).is_ok());
    assert!(read(file, limits().with_max_width(47)).is_err());
    assert!(read(file, limits().with_max_height(39)).is_err());
}

#[test]
fn scans_over_the_limit_are_refused() {
    let scans = |file: &[u8]| file.windows(2).filter(|two| *two == [0xFF, 0xDA]).count() as u32;
    for name in [
        "c420.jpg",
        "c420_multiscan.jpg",
        "c420_prog.jpg",
        "grey_prog.jpg",
    ] {
        let file = image(name);
        let limits = DecodeLimits::default().with_max_scans(scans(file));
        assert!(open(file).to_rgb8().unwrap() == read(file, limits).unwrap().to_rgb8().unwrap());
        let limits = limits.with_max_scans(scans(file) - 1);
        assert_eq!(
            read(file, limits).unwrap_err(),
            DecodeError::TooMany(Limit::Scans)
        );
    }

    // The last scan of a progressive file, again and again.
    let file = image("c420_prog_8x8.jpg");
    let last = file
        .windows(2)
        .rposition(|two| two == [0xFF, 0xDA])
        .unwrap();
    let mut bomb = file[..last].to_vec();
    for _ in 0..1000 {
        bomb.extend(&file[last..file.len() - 2]);
    }
    bomb.extend([0xFF, 0xD9]);
    assert_eq!(
        read(&bomb, DecodeLimits::default()).unwrap_err(),
        DecodeError::TooMany(Limit::Scans)
    );
}

#[test]
fn metadata_over_the_limit_is_refused() {
    let part = [&b"ICC_PROFILE\0\x01\x01"[..], &[7; 60_000]].concat();
    let file = with_segments(image("c444.jpg"), &vec![(0xE2, part); 300]);
    assert_eq!(
        read(&file, DecodeLimits::default()).unwrap_err(),
        DecodeError::TooMany(Limit::MetadataBytes)
    );
    let limits = DecodeLimits::default().with_max_metadata_bytes(u64::MAX);
    let still = read(&file, limits).unwrap();
    assert_eq!(still.icc_profile(), None);
    assert!(still.to_rgb8().unwrap() == open(image("c444.jpg")).to_rgb8().unwrap());
}

#[test]
fn a_cut_file_is_refused_or_filled() {
    for name in [
        "c420_64x48.jpg",
        "c420_prog.jpg",
        "c420_multiscan.jpg",
        "grey_rst.jpg",
    ] {
        let file = image(name);
        let data = segment(file, 0xDA).end;
        for cut in [data + 1, (data + file.len()) / 2, file.len() - 2] {
            let cut = &file[..cut];
            let still = open(cut);
            assert_eq!(still.to_rgba8(), Err(DecodeError::Truncated), "{name}");
            assert_eq!(still.to_gray8(), Err(DecodeError::Truncated), "{name}");
            let whole = open(file).to_rgb8().unwrap();
            let mut rows = Vec::new();
            let result = still.decode_rgb_rows(|some| {
                rows.extend_from_slice(some.pixels());
                Ok::<(), DecodeError>(())
            });
            assert_eq!(result, Err(DecodeError::Truncated), "{name}");
            assert!(whole.starts_with(&rows), "{name}: a row that is not final");

            let still = still.with_truncated(Truncated::Fill);
            let rgba = expected(cut, ColorSpace::RGBA, false);
            let rgb = expected(cut, ColorSpace::RGB, false);
            let gray = expected(cut, ColorSpace::Luma, false);
            check_outputs(name, &still, &rgba, &rgb, &gray);
        }
        for cut in 0..data {
            assert_eq!(
                read(&file[..cut], DecodeLimits::default()).unwrap_err(),
                DecodeError::Truncated,
                "{name}, {cut} bytes"
            );
        }
    }
}

#[derive(Debug, PartialEq)]
enum Reason {
    Enough,
    Decode(DecodeError),
}

impl From<DecodeError> for Reason {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

/// Pictures large enough for a decode to use the threads it may.
#[test]
fn threads_do_not_change_the_pixels() {
    let (width, height) = (1500_u32, 1100_u32);
    let pixels: Vec<u8> = (0..width * height)
        .flat_map(|i| {
            let (x, y) = (i % width, i / width);
            [x * y / 97, x / 5 + (y * 7 % 31), (x ^ y) / 3].map(|v| v as u8)
        })
        .collect();
    for progressive in [false, true] {
        let options = EncodeOptions::new(70)
            .with_effort(Effort::Fastest)
            .with_progressive(progressive);
        let file = encode_rgb8(&pixels, width, height, &options).unwrap();
        let cut = &file[..file.len() / 2];
        let one = open(&file);
        let (rgba, rgb, gray) = (
            one.to_rgba8().unwrap(),
            one.to_rgb8().unwrap(),
            one.to_gray8().unwrap(),
        );
        let filled = open(cut).with_truncated(Truncated::Fill).to_rgb8().unwrap();
        for threads in [0, 2, 4, u16::MAX] {
            let name = format!("progressive {progressive}, {threads} threads");
            check_outputs(
                &name,
                &one.clone().with_threads(threads),
                &rgba,
                &rgb,
                &gray,
            );
            let cut = open(cut).with_threads(threads);
            assert_eq!(cut.to_rgb8(), Err(DecodeError::Truncated), "{name}");
            let cut = cut.with_truncated(Truncated::Fill);
            assert!(cut.to_rgb8().unwrap() == filled, "{name}, cut");

            let still = one.clone().with_threads(threads);
            let mut calls = 0;
            let result = still.decode_pixel_rows(|rows| {
                calls += 1;
                if rows.rows().contains(&500) {
                    return Err(Reason::Enough);
                }
                Ok(())
            });
            assert_eq!((result, calls), (Err(Reason::Enough), 501), "{name}");
        }
    }
}

#[test]
fn an_error_from_the_caller_stops_the_decode() {
    for (name, file) in IMAGES {
        for truncated in [Truncated::Refuse, Truncated::Fill] {
            for stop in [0, 5, open(file).height() - 1] {
                let still = open(file).with_truncated(truncated);
                let mut calls = 0;
                let result = still.decode_pixel_rows(|rows| {
                    calls += 1;
                    if rows.rows().contains(&stop) {
                        return Err(Reason::Enough);
                    }
                    Ok(())
                });
                assert_eq!(result, Err(Reason::Enough), "{name}, {stop}");
                assert_eq!(calls, stop + 1, "{name}, {stop}");
            }
        }
    }
    let file = image("c420.jpg");
    let result = open(&file[..file.len() - 9]).decode_rgb_rows(|_| Ok::<(), Reason>(()));
    assert_eq!(result, Err(Reason::Decode(DecodeError::Truncated)));
}

#[test]
fn a_buffer_of_another_size_is_refused() {
    let still = open(image("c420.jpg"));
    for expected in [still.rgba_len(), still.rgb_len(), still.gray_len()] {
        for actual in [0, expected - 1, expected + 1] {
            let out = &mut vec![0; actual];
            let result = match expected / still.gray_len() {
                4 => still.write_rgba8(out),
                3 => still.write_rgb8(out),
                _ => still.write_gray8(out),
            };
            assert_eq!(result, Err(DecodeError::BufferLength { expected, actual }));
        }
    }
}

#[test]
fn what_cannot_be_read_is_named() {
    let base = image("c444.jpg");
    let frame = segment(base, 0xC0).start;
    let set = |at: usize, value: u8| {
        let mut file = base.to_vec();
        file[at] = value;
        file
    };
    let cases: [(Vec<u8>, DecodeError); 12] = [
        (b"GIF89a".to_vec(), DecodeError::NotJpeg),
        (vec![0xFF], DecodeError::Truncated),
        (vec![0xFF, 0xD8, 0xFF, 0xD9], Malformed::Segment.into()),
        (set(frame + 1, 0xC3), Unsupported::Lossless.into()),
        (set(frame + 1, 0xC5), Unsupported::Hierarchical.into()),
        (set(frame + 1, 0xC9), Unsupported::Arithmetic.into()),
        (set(frame + 1, 0xE5), Malformed::Frame.into()),
        (set(frame + 4, 12), Unsupported::Precision(12).into()),
        (with_size(base, 48, 0), Unsupported::LateHeight.into()),
        (with_size(base, 0, 40), Malformed::Frame.into()),
        (set(frame + 11, 0x01), Malformed::Frame.into()),
        (
            flat(&[(0x11, 200), (0x11, 200)]),
            Unsupported::Components(2).into(),
        ),
    ];
    for (i, (file, error)) in cases.iter().enumerate() {
        assert_eq!(
            read(file, DecodeLimits::default()).unwrap_err(),
            *error,
            "case {i}"
        );
    }
    // Sampling factors that do not divide the largest one.
    for factors in [[0x13, 0x12, 0x12], [0x31, 0x21, 0x21], [0x22, 0x13, 0x11]] {
        let file = flat(&factors.map(|factor| (factor, 200)));
        assert_eq!(
            read(&file, DecodeLimits::default()).unwrap_err(),
            Unsupported::Sampling.into()
        );
    }
}

/// A file is read when its sampling factors divide the largest ones, and then
/// it decodes.
#[test]
fn every_sampling_whose_factors_divide_the_largest_decodes() {
    let mut accepted = 0;
    for i in 0..1 << 12 {
        // Each factor from 1 to 4.
        let factors = [i >> 8, i >> 4 & 15, i & 15].map(|i| ((i & 12) << 2 | (i & 3)) as u8 + 0x11);
        let divide = [4, 0].into_iter().all(|shift| {
            let sides = factors.map(|factor| factor >> shift & 15);
            let largest = sides.into_iter().max().unwrap();
            sides.into_iter().all(|side| largest % side == 0)
        });
        let file = flat(&factors.map(|factor| (factor, 200)));
        let still = match read(&file, DecodeLimits::default()) {
            Ok(still) => {
                assert!(divide, "{factors:x?}");
                still
            }
            Err(error) => {
                assert_eq!(error, Unsupported::Sampling.into(), "{factors:x?}");
                assert!(!divide, "{factors:x?}");
                continue;
            }
        };
        accepted += 1;
        let pixels = [255, 124, 255].repeat(64);
        assert_eq!(still.to_rgb8(), Ok(pixels), "{factors:x?}");
        assert_eq!(still.to_gray8(), Ok(vec![200; 64]), "{factors:x?}");
    }
    // 34 of the 64 in each direction.
    assert_eq!(accepted, 34 * 34);
}

#[test]
fn errors_give_their_cause() {
    use std::error::Error;

    let error = DecodeError::from(Unsupported::Precision(12));
    assert_eq!(error.to_string(), "unsupported JPEG");
    assert_eq!(error.source().unwrap().to_string(), "samples of 12 bits");
    assert!(DecodeError::Truncated.source().is_none());
}

/// Damage anywhere gives an error or pixels, and never a panic.
#[test]
fn damaged_files_are_safe_to_read() {
    for name in ["c420_8x8.jpg", "c420_prog_8x8.jpg", "grey_8x8.jpg"] {
        let file = image(name);
        for at in 0..file.len() {
            for value in [0, 0xFF, file[at] ^ 0x10] {
                let mut file = file.to_vec();
                file[at] = value;
                let Ok(still) = read(&file, 1 << 16) else {
                    continue;
                };
                for truncated in [Truncated::Refuse, Truncated::Fill] {
                    let still = still.clone().with_truncated(truncated);
                    let _ = still.to_gray8();
                    let _ = still.decode_pixel_rows(|_| Ok::<(), DecodeError>(()));
                }
            }
        }
    }
}
