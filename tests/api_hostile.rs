//! Files made to be read one way by the walk that holds them to the limits
//! and another way by the decoder behind it, or to cost far more than their
//! size. Each is built here from its bytes.

use jpeg_turbo::{
    DecodeError, DecodeLimits, Limit, Malformed, Still, Truncated, Unsupported, read,
};

/// The bytes of a file.
#[derive(Clone)]
struct File(Vec<u8>);

impl File {
    fn new() -> Self {
        Self(vec![0xFF, 0xD8])
    }

    fn raw(mut self, bytes: &[u8]) -> Self {
        self.0.extend(bytes);
        self
    }

    fn segment(self, marker: u8, data: &[u8]) -> Self {
        let [high, low] = u16::try_from(data.len() + 2).unwrap().to_be_bytes();
        self.raw(&[0xFF, marker, high, low]).raw(data)
    }

    /// The tables, and the header of a frame of 8x8 with these factors, one
    /// for each component.
    fn frame(self, marker: u8, factors: &[u8]) -> Self {
        let mut steps = vec![0];
        steps.extend([8; 64]);
        // One code each: 0, for no difference in DC and for no more AC.
        let mut one_code = [0; 18];
        one_code[1] = 1;
        let dc = one_code;
        one_code[0] = 0x10;
        self.segment(0xDB, &steps)
            .segment(0xC4, &dc)
            .segment(0xC4, &one_code)
            .segment(marker, &header(factors))
    }

    /// A scan of these components, numbered from 1, and its data, in which
    /// every coefficient of each one block is zero.
    fn scan(self, components: std::ops::RangeInclusive<u8>, last: [u8; 3]) -> Self {
        let count = components.clone().count();
        let mut data = vec![count as u8];
        for component in components {
            data.extend([component, 0]);
        }
        data.extend(last);
        // A bit for DC, and one for AC if the scan has both.
        let bits = if last[0] == 0 && last[1] == 63 { 2 } else { 1 } * count;
        self.segment(0xDA, &data).raw(&[0xFF >> bits])
    }

    fn end(self) -> Self {
        self.raw(&[0xFF, 0xD9])
    }
}

fn header(factors: &[u8]) -> Vec<u8> {
    let mut data = vec![8, 0, 8, 0, 8, factors.len() as u8];
    for (i, factor) in factors.iter().enumerate() {
        data.extend([i as u8 + 1, *factor, 0]);
    }
    data
}

const FACTORS: &[u8] = &[0x11; 3];
/// Baseline scans have all coefficients.
const ALL: [u8; 3] = [0, 63, 0];
const DC: [u8; 3] = [0, 0, 0];
const AC: [u8; 3] = [1, 63, 0];

/// A baseline file with a scan for each of three components, with `between`
/// after the first.
fn baseline(between: &[u8]) -> Vec<u8> {
    File::new()
        .frame(0xC0, FACTORS)
        .scan(1..=1, ALL)
        .raw(between)
        .scan(2..=2, ALL)
        .scan(3..=3, ALL)
        .end()
        .0
}

/// A progressive file of four scans, with `between` after the first.
fn progressive(between: &[u8]) -> Vec<u8> {
    let mut file = File::new()
        .frame(0xC2, FACTORS)
        .scan(1..=3, DC)
        .raw(between);
    for component in 1..=3 {
        file = file.scan(component..=component, AC);
    }
    file.end().0
}

fn open(file: &[u8]) -> Result<Still<'_>, DecodeError> {
    read(file, DecodeLimits::default())
}

const GRAY: [u8; 192] = [128; 192];

/// Holds the outputs of a file to each other, for both ways to take a file
/// that is cut short, and gives what the strict one makes of it.
#[track_caller]
fn decode_every_way(file: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let still = open(file)?;
    let [strict, _] = [Truncated::Refuse, Truncated::Fill].map(|truncated| {
        let still = still.clone().with_truncated(truncated);
        let rgb = still.to_rgb8();
        let rgba = rgb.as_ref().map_err(|error| *error).map(|rgb| {
            let (pixels, _) = rgb.as_chunks::<3>();
            pixels
                .iter()
                .flat_map(|&[r, g, b]| [r, g, b, 255])
                .collect::<Vec<_>>()
        });
        assert_eq!(still.to_rgba8(), rgba);
        for bands in [true, false] {
            let still = still.clone().with_progressive_bands(bands);
            let mut rows = Vec::new();
            let result = still.decode_rgb_rows(|some| {
                rows.extend_from_slice(some.pixels());
                Ok::<(), DecodeError>(())
            });
            assert_eq!(result.map(|()| rows), rgb);
        }
        rgb
    });
    strict
}

#[test]
fn the_files_built_here_decode() {
    assert_eq!(decode_every_way(&baseline(&[])), Ok(GRAY.to_vec()));
    assert_eq!(decode_every_way(&progressive(&[])), Ok(GRAY.to_vec()));
}

/// Holds a baseline file with these bytes after its first scan to the limits
/// on its scans and on metadata behind the bytes.
#[track_caller]
fn check_counted(between: &[u8]) {
    let file = baseline(between);
    assert_eq!(
        decode_every_way(&file),
        Ok(GRAY.to_vec()),
        "{between:x?} is between scans"
    );
    let limits = DecodeLimits::default();
    assert!(read(&file, limits.with_max_scans(3)).is_ok());
    assert_eq!(
        read(&file, limits.with_max_scans(2)).unwrap_err(),
        Limit::Scans.into(),
        "{between:x?}"
    );

    let metadata = File(between.to_vec()).segment(0xE2, &[0; 1000]).0;
    assert_eq!(
        read(&baseline(&metadata), limits.with_max_metadata_bytes(999)).unwrap_err(),
        Limit::MetadataBytes.into(),
        "{between:x?}"
    );
}

/// Between the scans of a baseline file the decoder goes past a marker that it
/// does not expect, also with a length that is too small, and it reads a
/// length after a restart marker too. A walk that ends at such a marker, or
/// finds an end marker in the bytes the decoder skips, would count none of
/// the scans and metadata behind it.
#[test]
fn nothing_after_the_first_scan_goes_uncounted() {
    let comment = [0xFF, 0xFE, 0, 2];
    for hidden in [
        &[0xFF, 0xC8, 0, 0][..],
        &[0xFF, 0xC8, 0, 1],
        &[0xFF, 0x01, 0, 0],
        &[0xFF, 0xD8, 0, 1],
        &[0xFF, 0xD0, 0, 0],
        &[0xFF, 0xD0, 0, 4, 0xFF, 0xD9],
        &[0xFF, 0xD7, 0, 4, 0xFF, 0xD9],
        &[0xFF, 0xC0, 0, 4, 0xFF, 0xD9],
    ] {
        check_counted(&[&comment, hidden].concat());
    }
    // Without a restart interval, a restart marker at the end of the first
    // scan has a length as well.
    check_counted(&[0xFF, 0xD0, 0, 4, 0xFF, 0xD9]);
    // With one, the first one that is due has none.
    let restarts = |between: &[u8]| {
        let plain = baseline(between);
        File::new().segment(0xDD, &[0, 1]).raw(&plain[2..]).0
    };
    assert_eq!(
        decode_every_way(&restarts(&[0xFF, 0xD0])),
        Ok(GRAY.to_vec())
    );
    let limits = DecodeLimits::default().with_max_scans(2);
    assert_eq!(
        read(&restarts(&[0xFF, 0xD0]), limits).unwrap_err(),
        Limit::Scans.into()
    );
}

/// A segment that the decoder reads in full has a length of 2 or more, and
/// both end at one that has not.
#[test]
fn a_segment_without_a_length_ends_the_picture() {
    let comment = [0xFF, 0xFE, 0, 2];
    for code in [0xC4, 0xCC, 0xDB, 0xDC, 0xDD, 0xE0, 0xE5, 0xEE, 0xEF, 0xFE] {
        for ahead in [&[][..], &comment] {
            let file = baseline(&[ahead, &[0xFF, code, 0, 1]].concat());
            assert!(decode_every_way(&file).is_err(), "{code:x}");
            assert!(read(&file, DecodeLimits::default().with_max_scans(1)).is_ok());
        }
    }
}

/// The decoder goes past 64 segments between two scans of a baseline file.
#[test]
fn segments_between_scans_are_bounded() {
    let comments = |count| [0xFF, 0xFE, 0, 2].repeat(count);
    assert_eq!(
        decode_every_way(&baseline(&comments(64))),
        Ok(GRAY.to_vec())
    );
    assert_eq!(
        decode_every_way(&baseline(&comments(66))),
        Err(Malformed::Data.into())
    );
}

/// What the walk could not follow, the decoder does not get to see.
#[test]
fn the_decoder_stops_where_the_walk_does() {
    let limits = DecodeLimits::default().with_max_scans(1);
    for stop in [&[0xFF, 0xC8, 0, 0][..], &[0xFF, 0xFE, 0, 1]] {
        let file = progressive(stop);
        let still = read(&file, limits).unwrap();
        assert_eq!(
            still.to_rgb8(),
            Err(Malformed::Segment.into()),
            "{stop:x?} ends the walk"
        );
        _ = decode_every_way(&file);
    }
    // Bytes after the end marker, with scans of their own, are not the
    // picture's.
    for (file, scans) in [(baseline(&[]), 3), (progressive(&[]), 4)] {
        let limits = DecodeLimits::default().with_max_scans(scans);
        for behind in [&[0xFF][..], &[0; 9], &file] {
            let file = [&file, behind].concat();
            assert_eq!(read(&file, limits).unwrap().to_rgb8(), Ok(GRAY.to_vec()));
            assert_eq!(decode_every_way(&file), Ok(GRAY.to_vec()));
        }
    }
}

/// Extended XMP that is never complete does not cost anything again at the
/// markers behind it, and no number of its segments is too many.
#[test]
fn markers_after_extended_xmp_cost_nothing_more() {
    // The first part of one of 1 MiB.
    let mut part = b"http://ns.adobe.com/xmp/extension/\0".to_vec();
    part.extend([b'0'; 32]);
    part.extend([0, 0x10, 0, 0, 0, 0, 0, 0]);
    // One that says it is complete, and is not.
    let mut complete = part.clone();
    complete[67..75].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
    for part in [part, complete] {
        let mut file = File::new();
        for _ in 0..20_000 {
            file = file.segment(0xE1, &part);
        }
        for code in [0xFE, 0xE5, 0x01] {
            file = file.raw(&[0xFF, code, 0, 2].repeat(100_000));
        }
        let file = file.frame(0xC0, FACTORS).scan(1..=3, ALL).end().0;
        let start = std::time::Instant::now();
        assert_eq!(open(&file).unwrap().to_rgb8(), Ok(GRAY.to_vec()));
        // Going over them all at each marker would take minutes.
        assert!(start.elapsed().as_secs() < 30);
    }
}

/// An APP0 segment of any length ends where its length says.
#[test]
fn a_short_app0_segment_is_passed_over() {
    let plain = File::new().frame(0xC0, FACTORS).scan(1..=3, ALL).end().0;
    for len in [0, 1, 2, 3, 4, 5, 6, 14] {
        let file = File::new().segment(0xE0, &vec![0; len]).raw(&plain[2..]).0;
        assert_eq!(decode_every_way(&file), Ok(GRAY.to_vec()), "{len}");
    }
}

#[test]
fn a_frame_header_counts_once_and_ahead_of_the_scans() {
    let twice = File::new()
        .frame(0xC0, FACTORS)
        .segment(0xC0, &header(FACTORS))
        .scan(1..=3, ALL)
        .end();
    assert_eq!(open(&twice.0).unwrap_err(), Malformed::Frame.into());
    let none = File::new().scan(1..=3, ALL).frame(0xC0, FACTORS).end();
    assert_eq!(open(&none.0).unwrap_err(), Malformed::Frame.into());

    // A larger one after the first scan.
    let mut larger = header(FACTORS);
    larger[1..5].fill(0xFF);
    for marker in [0xC0, 0xC2] {
        let late = File(Vec::new()).segment(marker, &larger).0;
        for file in [baseline(&late), progressive(&late)] {
            let still = open(&file).unwrap();
            assert_eq!((still.width(), still.height()), (8, 8));
            assert!(still.to_rgb8().is_err());
            _ = decode_every_way(&file);
        }
    }
}

#[test]
fn a_late_height_is_refused() {
    let lines = [0, 8];
    let ahead = File::new()
        .frame(0xC0, FACTORS)
        .segment(0xDC, &lines)
        .scan(1..=3, ALL)
        .end();
    assert_eq!(open(&ahead.0).unwrap_err(), Unsupported::LateHeight.into());
    // After the scan of a frame that gave its height, it changes nothing.
    let after = File::new()
        .frame(0xC0, FACTORS)
        .scan(1..=3, ALL)
        .segment(0xDC, &[0xFF, 0xFF])
        .end();
    assert_eq!(open(&after.0).unwrap().height(), 8);
    _ = decode_every_way(&after.0);
}

/// Every marker code, with lengths that are too small, right for no segment,
/// and past the end of the file, at every place a marker can stand.
#[test]
fn any_marker_anywhere_is_safe() {
    let head = |marker| File::new().frame(marker, FACTORS);
    for code in 0..=0xFF {
        for tail in [
            &[][..],
            &[0, 0],
            &[0, 1],
            &[0, 2],
            &[0, 3, 0],
            &[0, 4, 0xFF, 0xD9],
            &[0, 6, 0, 0, 0, 0],
            &[0, 14, 65, 100, 111, 98, 101, 0, 100, 0, 0, 0, 0, 9],
            &[0xFF, 0xFF],
        ] {
            let marker = [&[0xFF, code], tail].concat();
            let comment = [&[0xFF, 0xFE, 0, 2], &marker[..]].concat();
            let files = [
                File::new()
                    .raw(&marker)
                    .frame(0xC0, FACTORS)
                    .scan(1..=3, ALL)
                    .end(),
                head(0xC0).raw(&marker).scan(1..=3, ALL).end(),
                head(0xC2).raw(&marker).scan(1..=3, DC).end(),
                head(0xC0).scan(1..=3, ALL).raw(&marker).end(),
                head(0xC0).scan(1..=3, ALL).raw(&marker),
                File(baseline(&marker)),
                File(baseline(&comment)),
                File(progressive(&marker)),
                File(progressive(&comment)),
            ];
            for file in files {
                _ = decode_every_way(&file.0);
            }
        }
    }
}

/// A file cut anywhere, also in the length or the contents of a segment
/// between its scans.
#[test]
fn a_cut_file_is_cut_short() {
    let comment = File(Vec::new()).segment(0xFE, &[1; 9]).0;
    for file in [baseline(&comment), progressive(&comment)] {
        for cut in 2..file.len() {
            assert_eq!(
                decode_every_way(&file[..cut]),
                Err(DecodeError::Truncated),
                "{cut} of {}",
                file.len()
            );
        }
    }
}
