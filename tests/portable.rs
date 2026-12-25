//! Reading, writing and passing rows from one to the other, with pictures small
//! enough for Miri. `cargo xtask ci miri` runs these with the crate held to its
//! portable code.

use jpeg_turbo::{
    DecodeError, DecodeLimits, Effort, EncodeError, EncodeInput, EncodeOptions, Layout,
    PlanarFormat, RowEncoder, RowWriter, Scale, Still, encode_rgb8, read,
};

const BASELINE: &[u8] = include_bytes!("truncation/c420_8x8.jpg");
const PROGRESSIVE: &[u8] = include_bytes!("truncation/c420_prog_8x8.jpg");

fn open(file: &[u8]) -> Still<'_> {
    read(file, DecodeLimits::default()).expect("it reads")
}

/// Slopes with an edge in them.
fn picture(width: u32, height: u32) -> Vec<u8> {
    let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
    let pixel = |(x, y)| [x * 9, y * 11, if x > y { 200 } else { 30 }];
    places.flat_map(pixel).map(|value| value as u8).collect()
}

/// Encodes at `effort`, held, by rows and to a writer, on `threads` threads.
fn round_trip(effort: Effort, threads: u16) {
    let (width, height) = (17, 18);
    let pixels = picture(width, height);
    let options = EncodeOptions::new(90)
        .with_subsampling(Layout::I420)
        .with_effort(effort);
    let file = encode_rgb8(&pixels, width, height, &options).expect("it encodes");

    let options = options.with_threads(threads);
    let mut writer = RowWriter::new(width, height, EncodeInput::Rgb8, &options, Vec::new())
        .expect("the options are good");
    for rows in pixels.chunks(width as usize * 3 * 5) {
        writer.push_rows(rows).expect("the rows fit");
    }
    assert!(writer.finish().expect("all rows are there") == file);

    let still = open(&file);
    assert_eq!((still.width(), still.height()), (width, height));
    assert_eq!(still.layout(), Layout::I420);
    let decoded = still.to_rgb8().expect("the file is whole");
    let error: u64 = decoded
        .iter()
        .zip(&pixels)
        .map(|(one, other)| u64::from(one.abs_diff(*other)).pow(2))
        .sum();
    assert!(error / (pixels.len() as u64) < 400, "{error}");
}

#[test]
fn a_small_encode_at_the_fastest_effort() {
    round_trip(Effort::Fastest, 1);
}

#[test]
fn a_small_encode_at_the_best_effort_on_two_threads() {
    round_trip(Effort::Best, 2);
}

#[derive(Debug)]
enum Error {
    Decode,
    Encode,
}

impl From<DecodeError> for Error {
    fn from(_: DecodeError) -> Self {
        Self::Decode
    }
}

impl From<EncodeError> for Error {
    fn from(_: EncodeError) -> Self {
        Self::Encode
    }
}

#[test]
fn rows_of_planes_go_from_one_file_to_another() -> Result<(), Error> {
    for file in [BASELINE, PROGRESSIVE] {
        for scale in [Scale::Full, Scale::Half] {
            let still = open(file).with_scale(scale);
            let (width, height) = (still.scaled_width(), still.scaled_height());
            let format = PlanarFormat::new(width, height, still.scaled_layout());
            let options = EncodeOptions::new(100).with_effort(Effort::Fastest);
            let mut encoder = RowEncoder::planes(&format, &options)?;
            still.decode_coded_rows(|rows| -> Result<(), Error> {
                Ok(encoder.push_plane_rows(rows.planes())?)
            })?;
            let copy = encoder.finish()?;
            let copy = open(&copy);
            assert_eq!((copy.width(), copy.height()), (width, height));
            assert_eq!(copy.layout(), still.scaled_layout());
            for (one, other) in still.to_gray8()?.iter().zip(copy.to_gray8()?) {
                assert!(one.abs_diff(other) <= 3, "{one} and {other}");
            }
        }
    }
    Ok(())
}
