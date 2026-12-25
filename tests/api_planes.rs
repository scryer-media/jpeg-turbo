//! `Still::decode_coded_rows`: the components as the file stores them.

use std::ops::ControlFlow;

use jpeg_turbo::{
    Channel, CodedRows, Color, ComponentRows, DecodeError, DecodeLimits, JpegDecoder, Layout,
    PlaneRows, Scale, Still, Truncated, ZCursor, read,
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
    "generated/cmyk_32x32.jpg"
    "generated/grey_adobe_2x2_64x48.jpg"
    "generated/progressive_420_320x240.jpg"
    "generated/progressive_grey_2x2_300x225.jpg"
    "generated/progressive_mixed_533x800.jpg"
    "generated/rgb_32x32.jpg"
    "generated/rgb_progressive_32x32.jpg"
    "generated/rgb_scans_32x32.jpg"
    "generated/ycck_200x150.jpg"
    "generated/ycck_progressive_200x150.jpg"
    "images/non_interleaved_422_65x65.jpg"
    "images/non_interleaved_440_64x64.jpg"
    "truncation/c420.jpg"
    "truncation/c420_8x8.jpg"
    "truncation/c420_multiscan.jpg"
    "truncation/c444.jpg"
    "truncation/c444_prog.jpg"
    "truncation/grey.jpg"
};

const SCALES: [Scale; 4] = [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth];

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

fn channels(color: Color) -> &'static [Channel] {
    use Channel::*;
    match color {
        Color::Gray => &[Luma],
        Color::YCbCr => &[Luma, Cb, Cr],
        Color::Rgb => &[Red, Green, Blue],
        Color::Cmyk => &[Cyan, Magenta, Yellow, Black],
        Color::Ycck => &[Luma, Cb, Cr, Black],
        other => panic!("{other:?}"),
    }
}

/// A whole component.
#[derive(Default, PartialEq)]
struct Plane {
    width: u32,
    height: u32,
    samples: Vec<u8>,
}

fn sizes(planes: &[Plane]) -> Vec<(u32, u32)> {
    planes
        .iter()
        .map(|plane| (plane.width, plane.height))
        .collect()
}

/// The components put together, with what holds for every call checked.
fn planes(still: &Still<'_>) -> (Vec<Plane>, Layout) {
    let mut whole: Vec<Plane> = Vec::new();
    let mut layout = None;
    let mut next = 0;
    let mut heights = Vec::new();
    still
        .decode_coded_rows(|coded| {
            assert_eq!(
                (coded.width(), coded.height()),
                (still.scaled_width(), still.scaled_height())
            );
            assert_eq!(coded.color(), still.color());
            assert_eq!((coded.bit_depth(), coded.is_full_range()), (8, true));
            assert_eq!(*layout.get_or_insert(coded.layout()), coded.layout());
            assert_eq!(coded.rows().start, next);
            assert!(!coded.rows().is_empty());
            next = coded.rows().end;
            let stored: Vec<_> = coded.planes().iter().map(PlaneRows::channel).collect();
            assert_eq!(stored, channels(still.color()));
            whole.resize_with(stored.len(), Plane::default);
            for (plane, whole) in coded.planes().iter().zip(&mut whole) {
                let same = coded.plane(plane.channel()).unwrap();
                assert_eq!(same.samples().as_ptr(), plane.samples().as_ptr());
                whole.width = plane.width();
                assert_eq!(plane.rows().start, whole.height);
                assert!(!plane.rows().is_empty());
                whole.height = plane.rows().end;
                assert_eq!(plane.samples().len(), plane.stride() * plane.rows().len());
                for y in plane.rows() {
                    let row = plane.row(y).unwrap();
                    assert_eq!(row.len(), plane.width() as usize);
                    whole.samples.extend_from_slice(row);
                }
                assert_eq!(plane.row(plane.rows().end), None);
                assert_eq!(plane.row(plane.rows().start.wrapping_sub(1)), None);
            }
            heights.push(coded.rows().len());
            Ok::<(), DecodeError>(())
        })
        .unwrap();
    assert_eq!(next, still.scaled_height());
    // Every call but the last has as many rows.
    let (_, full) = heights.split_last().unwrap();
    assert!(full.iter().all(|rows| *rows == heights[0]));
    (whole, layout.unwrap())
}

#[test]
fn the_planes_are_those_of_the_decoder() {
    for &(name, file) in IMAGES {
        let mut stored: Vec<Plane> = Vec::new();
        JpegDecoder::new(ZCursor::new(file))
            .decode_planes(&mut |rows: ComponentRows<'_>| {
                if stored.len() <= rows.component {
                    stored.resize_with(rows.component + 1, Plane::default);
                }
                let plane = &mut stored[rows.component];
                plane.width = rows.width as u32;
                plane.height += rows.rows as u32;
                for row in rows.samples.chunks(rows.stride).take(rows.rows) {
                    plane.samples.extend_from_slice(&row[..rows.width]);
                }
                ControlFlow::Continue(())
            })
            .unwrap();
        for truncated in [Truncated::Refuse, Truncated::Fill] {
            for bands in [true, false] {
                let still = open(file)
                    .with_truncated(truncated)
                    .with_progressive_bands(bands);
                let (planes, layout) = planes(&still);
                assert_eq!(sizes(&planes), sizes(&stored), "{name}");
                assert!(planes == stored, "{name}, {truncated:?}, bands {bands}");
                assert_eq!(layout, still.layout(), "{name}");
            }
        }
    }
}

#[test]
fn planes_have_the_sizes_of_their_sampling() {
    let size = |name, scale| {
        let (planes, layout) = planes(&open(image(name)).with_scale(scale));
        (sizes(&planes), layout)
    };
    for (name, expected, layout) in [
        (
            "baseline_420_388x477.jpg",
            [(388, 477), (194, 239), (194, 239)],
            Layout::I420,
        ),
        (
            "baseline_422_200x150.jpg",
            [(200, 150), (100, 150), (100, 150)],
            Layout::I422,
        ),
        (
            "baseline_440_200x144.jpg",
            [(200, 144), (200, 72), (200, 72)],
            Layout::I440,
        ),
        ("baseline_444_200x150.jpg", [(200, 150); 3], Layout::I444),
    ] {
        assert_eq!(size(name, Scale::Full), (expected.to_vec(), layout));
    }
    // The transform brings the planes as close to one size as it can.
    let half = |name| size(name, Scale::Half);
    assert_eq!(
        half("baseline_420_388x477.jpg"),
        (vec![(194, 239); 3], Layout::I444)
    );
    assert_eq!(
        half("baseline_422_200x150.jpg"),
        (vec![(100, 75), (50, 75), (50, 75)], Layout::I422)
    );
    // The factors of a single component mean nothing.
    for (name, width, height) in [
        ("progressive_grey_2x2_300x225.jpg", 300, 225_u32),
        ("grey_adobe_2x2_64x48.jpg", 64, 48),
    ] {
        for (scale, part) in SCALES.into_iter().zip([1, 2, 4, 8]) {
            assert_eq!(
                size(name, scale),
                (
                    vec![(u32::div_ceil(width, part), height.div_ceil(part))],
                    Layout::I400
                )
            );
        }
    }
}

/// Where no component is smaller than the picture, the pixels are the planes
/// put through the equations of JFIF.
#[test]
fn planes_of_one_size_convert_to_the_pixels() {
    let clamp = |value: i32| value.clamp(0, 255) as u8;
    let mut converted = 0;
    for &(name, file) in IMAGES {
        for scale in SCALES {
            let still = open(file).with_scale(scale);
            let (planes, layout) = planes(&still);
            if !matches!(layout, Layout::I444 | Layout::I400) {
                continue;
            }
            let pixel = |i: usize| {
                let [a, b, c] =
                    [0, 1, 2].map(|p| planes.get(p).map_or(0, |p| i32::from(p.samples[i])));
                match still.color() {
                    Color::Gray => [a as u8; 3],
                    Color::Rgb => [a as u8, b as u8, c as u8],
                    Color::YCbCr => {
                        // In parts of 65,536, rounded to the nearest.
                        let (blue, red) = (b - 128, c - 128);
                        let part = |sum: i32| (sum + (1 << 15)) >> 16;
                        [
                            clamp(a + part(91_881 * red)),
                            clamp(a + part(-22_554 * blue - 46_802 * red)),
                            clamp(a + part(116_130 * blue)),
                        ]
                    }
                    other => panic!("{other:?}"),
                }
            };
            if matches!(still.color(), Color::Cmyk | Color::Ycck) {
                continue;
            }
            let rgb: Vec<_> = (0..planes[0].samples.len()).flat_map(pixel).collect();
            assert!(rgb == still.to_rgb8().unwrap(), "{name}, {scale:?}");
            converted += 1;
        }
    }
    assert!(converted > 20, "{converted}");
}

/// The error of a caller.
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
fn an_error_of_the_caller_stops_the_decode() {
    for &(name, file) in IMAGES {
        for scale in SCALES {
            let still = open(file).with_scale(scale);
            let mut calls = 0;
            let result = still.decode_coded_rows(|_: &CodedRows<'_>| {
                calls += 1;
                Err(Stop::Enough)
            });
            assert_eq!((result, calls), (Err(Stop::Enough), 1), "{name}, {scale:?}");
        }
    }
}

#[test]
fn planes_of_a_file_that_is_cut_short() {
    for &(name, file) in IMAGES {
        let cut = &file[..file.len() - file.len() / 4];
        let Ok(still) = read(cut, DecodeLimits::default()) else {
            continue;
        };
        for scale in SCALES {
            let still = still.clone().with_scale(scale);
            let result = still.decode_coded_rows(|_| Ok::<(), Stop>(()));
            let expected = Err(Stop::Decode(DecodeError::Truncated));
            assert_eq!(result, expected, "{name}, {scale:?}");

            let still = still.with_truncated(Truncated::Fill);
            if still.to_rgb8() == Err(DecodeError::Truncated) {
                // Without a scan of the last component.
                assert!(name.contains("non_interleaved") || name.contains("scan"));
                continue;
            }
            let (planes, _) = planes(&still);
            for plane in planes {
                let len = plane.width as usize * plane.height as usize;
                assert_eq!(plane.samples.len(), len, "{name}, {scale:?}");
            }
        }
    }
}
