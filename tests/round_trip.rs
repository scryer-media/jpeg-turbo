//! What the encoder writes, opened with `read` and decoded again.

use jpeg_turbo::{
    Channel, Color, DecodeError, DecodeLimits, Effort, EncodeOptions, InputPlane, Layout,
    MAX_DIMENSION, PlanarFormat, PlanarImage, PlaneRows, RowEncoder, Scale, Still, encode_gray8,
    encode_planes, encode_rgb8, encode_rgba8, read,
};

const EFFORTS: [Effort; 4] = [
    Effort::Best,
    Effort::Balanced,
    Effort::Fast,
    Effort::Fastest,
];

const LAYOUTS: [Layout; 3] = [Layout::I420, Layout::I422, Layout::I444];

/// One pixel, the edges of a block and of a unit, and more than one unit.
const SIZES: [(u32, u32); 5] = [(1, 1), (8, 8), (17, 9), (16, 33), (203, 121)];

/// Slopes and one wave, in `channels` channels. The fourth is noise.
fn picture(width: u32, height: u32, channels: u32) -> Vec<u8> {
    let mut samples = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let wave = 20.0 * ((f64::from(x) / 19.0).sin() + (f64::from(y) / 17.0).cos());
            let slopes = [x / 3 + 60, y / 2 + 70, 180 - (x + y) / 4, x * 97 + y * 31];
            for (channel, slope) in slopes.into_iter().take(channels as usize).enumerate() {
                samples.push(if channel == 3 {
                    slope as u8
                } else {
                    (f64::from(slope) + wave) as u8
                });
            }
        }
    }
    samples
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let squares = a
        .iter()
        .zip(b)
        .map(|(&a, &b)| u64::from(a.abs_diff(b)).pow(2));
    match squares.sum::<u64>() {
        0 => f64::INFINITY,
        sum => 10.0 * (255.0 * 255.0 * a.len() as f64 / sum as f64).log10(),
    }
}

fn open(file: &[u8]) -> Still<'_> {
    read(file, DecodeLimits::default()).expect("the file is read")
}

/// The components as the file stores them, each without what is behind its rows.
fn planes(still: &Still<'_>) -> Vec<(Channel, usize, Vec<u8>)> {
    let mut planes: Vec<(Channel, usize, Vec<u8>)> = Vec::new();
    still
        .decode_coded_rows(|rows| {
            for (number, part) in rows.planes().iter().enumerate() {
                if planes.len() == number {
                    planes.push((part.channel(), part.width() as usize, Vec::new()));
                }
                for y in part.rows() {
                    let row = part.row(y).expect("a row of the part");
                    planes[number].2.extend_from_slice(row);
                }
            }
            Ok::<_, DecodeError>(())
        })
        .expect("the components are decoded");
    planes
}

#[test]
fn every_effort_is_read_back() {
    for (width, height) in SIZES {
        let rgb = picture(width, height, 3);
        let rgba = picture(width, height, 4);
        let gray = picture(width, height, 1);
        for effort in EFFORTS {
            for layout in LAYOUTS {
                let context = format!("{width}x{height}, {effort:?}, {layout:?}");
                let options = EncodeOptions::new(90)
                    .with_effort(effort)
                    .with_subsampling(layout);
                let file = encode_rgb8(&rgb, width, height, &options).expect("it encodes");
                let still = open(&file);
                assert_eq!(
                    (still.width(), still.height()),
                    (width, height),
                    "{context}"
                );
                assert_eq!(still.color(), Color::YCbCr, "{context}");
                assert_eq!(still.layout(), layout, "{context}");
                let found = still.to_rgb8().expect("it decodes");
                let score = psnr(&rgb, &found);
                assert!(score > 34.0, "{context}: {score}");

                // The alpha is ignored, and 255 when it is read back.
                let same = encode_rgba8(&rgba, width, height, &options).expect("it encodes");
                assert!(same == file, "{context}");
                let found = still.to_rgba8().expect("it decodes");
                assert!(found.chunks(4).all(|pixel| pixel[3] == 255), "{context}");
            }

            let context = format!("{width}x{height}, {effort:?}, grey");
            let options = EncodeOptions::new(90).with_effort(effort);
            let file = encode_gray8(&gray, width, height, &options).expect("it encodes");
            let still = open(&file);
            assert_eq!(
                (still.width(), still.height()),
                (width, height),
                "{context}"
            );
            assert_eq!(still.color(), Color::Gray, "{context}");
            assert_eq!(still.layout(), Layout::I400, "{context}");
            let score = psnr(&gray, &still.to_gray8().expect("it decodes"));
            assert!(score > 34.0, "{context}: {score}");
        }
    }
}

#[test]
fn decoded_rows_can_be_encoded_as_they_come() {
    let (width, height) = (203, 121);
    let options = EncodeOptions::new(90);
    let first = encode_rgb8(&picture(width, height, 3), width, height, &options).unwrap();
    let still = open(&first);
    let mut encoder = RowEncoder::rgb8(width, height, &options).unwrap();
    still
        .decode_rgb_rows(|rows| {
            for y in rows.rows() {
                encoder.push_rows(rows.row(y).unwrap()).unwrap();
            }
            Ok::<_, DecodeError>(())
        })
        .unwrap();
    let whole = encode_rgb8(&still.to_rgb8().unwrap(), width, height, &options).unwrap();
    assert!(encoder.finish().unwrap() == whole);
}

#[test]
fn decoded_components_can_be_encoded_again() {
    for (width, height) in SIZES {
        let rgb = picture(width, height, 3);
        for effort in EFFORTS {
            for layout in LAYOUTS {
                let context = format!("{width}x{height}, {effort:?}, {layout:?}");
                let options = EncodeOptions::new(95)
                    .with_effort(effort)
                    .with_subsampling(layout);
                let file = encode_rgb8(&rgb, width, height, &options).expect("it encodes");
                let before = planes(&open(&file));
                let [luma, cb, cr] = &before[..] else {
                    panic!("{context}: {} components", before.len());
                };
                assert_eq!(
                    [luma.0, cb.0, cr.0],
                    [Channel::Luma, Channel::Cb, Channel::Cr],
                    "{context}"
                );
                let input =
                    [luma, cb, cr].map(|(_, width, samples)| InputPlane::new(samples, *width));
                let input = PlanarImage::new(width, height, layout, &input);
                let again = encode_planes(&input, &options).expect("it encodes");
                let still = open(&again);
                assert_eq!(
                    (still.width(), still.height()),
                    (width, height),
                    "{context}"
                );
                assert_eq!(still.layout(), layout, "{context}");
                for (before, after) in before.iter().zip(planes(&still)) {
                    assert_eq!((before.0, before.1), (after.0, after.1), "{context}");
                    let score = psnr(&before.2, &after.2);
                    assert!(score > 40.0, "{:?} of {context}: {score}", before.0);
                }
            }
        }
    }
}

#[test]
fn the_longest_row_is_read_back() {
    let row: Vec<u8> = (0..MAX_DIMENSION * 3).map(|at| (at / 900) as u8).collect();
    let options = EncodeOptions::new(80).with_effort(Effort::Fastest);
    let file = encode_rgb8(&row, MAX_DIMENSION, 1, &options).unwrap();
    let still = open(&file);
    assert_eq!((still.width(), still.height()), (MAX_DIMENSION, 1));
    let score = psnr(&row, &still.to_rgb8().unwrap());
    assert!(score > 34.0, "{score}");
}

/// The rows of the decoder go straight on, at every size.
#[test]
fn decoded_components_can_be_encoded_as_they_come() {
    let options = EncodeOptions::new(85);
    for (width, height) in SIZES {
        let rgb = picture(width, height, 3);
        let gray = picture(width, height, 1);
        let mut files = vec![encode_gray8(&gray, width, height, &options).unwrap()];
        for layout in LAYOUTS {
            for effort in [Effort::Fast, Effort::Fastest] {
                let options = options.with_effort(effort).with_subsampling(layout);
                files.push(encode_rgb8(&rgb, width, height, &options).unwrap());
            }
        }
        for file in &files {
            for scale in [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth] {
                let still = open(file).with_scale(scale);
                let (width, height) = (still.scaled_width(), still.scaled_height());
                let layout = still.scaled_layout();
                let context = format!("{width}x{height}, {:?}, {scale:?}", still.layout());
                let format = PlanarFormat::new(width, height, layout);
                for effort in [Effort::Best, Effort::Fastest] {
                    let options = options.with_effort(effort);
                    let mut encoder = RowEncoder::planes(&format, &options).unwrap();
                    still
                        .decode_coded_rows(|rows| {
                            assert_eq!(rows.layout(), layout, "{context}");
                            encoder.push_plane_rows(rows.planes()).expect(&context);
                            Ok::<_, DecodeError>(())
                        })
                        .unwrap();
                    let found = encoder.finish().expect(&context);

                    let planes = planes(&still);
                    let input: Vec<_> = planes
                        .iter()
                        .map(|(_, width, samples)| InputPlane::new(samples, *width))
                        .collect();
                    let whole = PlanarImage::new(width, height, layout, &input);
                    let whole = encode_planes(&whole, &options).unwrap();
                    assert!(found == whole, "{context}, {effort:?}");
                }
            }
        }
    }
}

#[test]
fn rows_of_planes_give_the_same_file_however_they_come() {
    let (width, height) = (45, 39);
    let samples = picture(width + 1, height, 1);
    for layout in [Layout::I400, Layout::I420, Layout::I422, Layout::I444] {
        let (across, down) = match layout {
            Layout::I420 => (2, 2),
            Layout::I422 => (2, 1),
            _ => (1, 1),
        };
        let channels = [Channel::Luma, Channel::Cb, Channel::Cr];
        let count = if layout == Layout::I400 { 1 } else { 3 };
        let sizes = [
            (width, 1),
            (width.div_ceil(across), down),
            (width.div_ceil(across), down),
        ];
        let input = sizes.map(|(width, _)| InputPlane::new(&samples, width as usize + 1));
        let image = PlanarImage::new(width, height, layout, &input[..count]);
        for effort in [Effort::Best, Effort::Fastest] {
            let options = EncodeOptions::new(75).with_effort(effort);
            let whole = encode_planes(&image, &options).unwrap();
            for step in [down, 6, 16, 22, height] {
                let mut encoder = RowEncoder::planes(image.format(), &options).unwrap();
                for start in (0..height).step_by(step as usize) {
                    let end = height.min(start + step);
                    let planes = [0, 1, 2].map(|at| {
                        let (width, down) = sizes[at];
                        let rows = start / down..end.div_ceil(down);
                        let stride = width as usize + 1;
                        let samples = &samples[rows.start as usize * stride..];
                        PlaneRows::new(channels[at], width, rows, stride, samples)
                    });
                    encoder.push_plane_rows(&planes[..count]).unwrap();
                }
                assert!(encoder.finish().unwrap() == whole, "{layout:?}, {step}");
            }
        }
    }
}
