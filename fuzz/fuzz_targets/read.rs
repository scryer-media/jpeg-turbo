#![no_main]

//! Opens any bytes with `read` under small limits and decodes what it accepts
//! to every form of output at every size, on one thread and on several. Nothing
//! may panic, hang or read out of bounds, no decode may allocate more than
//! `memory_estimate` gave for it, and all forms of output have to agree on the
//! pixels.

mod counted;

use counted::measure;
use jpeg_turbo::{DecodeError, DecodeLimits, DecodeOutput, Scale, Still, Truncated, read};
use libfuzzer_sys::fuzz_target;

const MAX_METADATA_BYTES: u64 = 1 << 16;
const MAX_MEMORY: u64 = 4 << 20;

type Pixels = Result<Vec<u8>, DecodeError>;

/// The pixels of one form of output. The buffers for them that are not the
/// crate's are allocated outside of what is measured.
fn pixels(still: &Still<'_>, output: DecodeOutput) -> Pixels {
    let estimate = still.memory_estimate(output);
    let mut out = match output {
        DecodeOutput::WriteRgba8 | DecodeOutput::PixelRows => vec![0; still.rgba_len()],
        DecodeOutput::WriteRgb8 | DecodeOutput::RgbRows => vec![0; still.rgb_len()],
        DecodeOutput::WriteGray8 => vec![0; still.gray_len()],
        _ => Vec::new(),
    };
    let mut filled = 0;
    let mut next = 0;
    let mut take = |rows: &jpeg_turbo::PixelRows<'_>| {
        assert_eq!(rows.rows().start, next, "{output:?}");
        next = rows.rows().end;
        out[filled..][..rows.pixels().len()].copy_from_slice(rows.pixels());
        filled += rows.pixels().len();
        Ok::<(), DecodeError>(())
    };
    let (result, taken) = match output {
        DecodeOutput::ToRgba8 => measure(|| still.to_rgba8().map(Some)),
        DecodeOutput::ToRgb8 => measure(|| still.to_rgb8().map(Some)),
        DecodeOutput::ToGray8 => measure(|| still.to_gray8().map(Some)),
        DecodeOutput::PixelRows => measure(|| still.decode_pixel_rows(&mut take).map(|()| None)),
        DecodeOutput::RgbRows => measure(|| still.decode_rgb_rows(&mut take).map(|()| None)),
        DecodeOutput::WriteRgba8 => measure(|| still.write_rgba8(&mut out).map(|()| None)),
        DecodeOutput::WriteRgb8 => measure(|| still.write_rgb8(&mut out).map(|()| None)),
        DecodeOutput::WriteGray8 => measure(|| still.write_gray8(&mut out).map(|()| None)),
        other => panic!("{other:?} is not covered"),
    };
    let estimate = estimate.expect("every form has an estimate");
    let refused = matches!(result, Err(DecodeError::TooMuchMemory { .. }));
    assert_eq!(refused, estimate > MAX_MEMORY, "{output:?}");
    assert!(
        taken <= estimate,
        "{output:?} took {taken}, estimated {estimate}"
    );
    if result.is_ok() && matches!(output, DecodeOutput::PixelRows | DecodeOutput::RgbRows) {
        assert_eq!(next, still.scaled_height(), "{output:?}");
    }
    Ok(result?.unwrap_or(out))
}

/// Holds two decodes to each other. One may be over the limit on memory where
/// the other is not.
fn same<T: PartialEq>(one: &Result<T, DecodeError>, other: &Result<T, DecodeError>, what: &str) {
    let refused = |result| matches!(result, Some(DecodeError::TooMuchMemory { .. }));
    let errors = [one, other].map(|result| result.as_ref().err().copied());
    if !errors.into_iter().any(refused) {
        assert!(one == other, "{what}: {errors:?}");
    }
}

/// Takes the components, and holds the calls to each other: every row of the
/// picture and of each component comes once, from the top down. Gives a hash of
/// the samples of each.
fn coded(still: &Still<'_>) -> Result<[u64; 4], DecodeError> {
    let estimate = still
        .memory_estimate(DecodeOutput::CodedRows)
        .expect("every form has an estimate");
    let mut next = 0;
    let mut ends = [0; 4];
    let mut hashes = [0xcbf2_9ce4_8422_2325_u64; 4];
    let (result, taken) = measure(|| {
        still.decode_coded_rows(|coded| {
            assert_eq!(coded.rows().start, next);
            assert!(!coded.rows().is_empty());
            next = coded.rows().end;
            let planes = coded.planes().iter().zip(&mut ends).zip(&mut hashes);
            for ((plane, end), hash) in planes {
                assert_eq!(plane.rows().start, *end);
                assert!(!plane.rows().is_empty());
                *end = plane.rows().end;
                assert_eq!(plane.samples().len(), plane.stride() * plane.rows().len());
                for row in plane.samples().chunks(plane.stride()) {
                    for &sample in &row[..plane.width() as usize] {
                        *hash = (*hash ^ u64::from(sample)).wrapping_mul(0x0100_0000_01b3);
                    }
                }
            }
            Ok::<(), DecodeError>(())
        })
    });
    let refused = matches!(result, Err(DecodeError::TooMuchMemory { .. }));
    assert_eq!(refused, estimate > MAX_MEMORY);
    assert!(
        taken <= estimate,
        "components took {taken}, estimated {estimate}"
    );
    if result.is_ok() {
        assert_eq!(next, still.scaled_height());
    }
    result.map(|()| hashes)
}

/// Decodes on one thread, and then to most forms again on `threads`.
fn check(still: &Still<'_>, threads: u16) {
    let rgb = pixels(still, DecodeOutput::ToRgb8);
    let rgba = pixels(still, DecodeOutput::ToRgba8);
    let gray = pixels(still, DecodeOutput::ToGray8);
    let opaque = rgb.as_ref().map_err(|error| *error).map(|rgb| {
        let (pixels, rest) = rgb.as_chunks::<3>();
        assert!(rest.is_empty());
        pixels
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect()
    });
    same(&rgba, &opaque, "RGBA and RGB");
    same(&rgb, &pixels(still, DecodeOutput::WriteRgb8), "RGB written");
    same(
        &rgba,
        &pixels(still, DecodeOutput::WriteRgba8),
        "RGBA written",
    );
    same(
        &gray,
        &pixels(still, DecodeOutput::WriteGray8),
        "grey written",
    );
    let components = coded(still);
    let several = still.clone().with_threads(threads);
    same(&rgb, &pixels(&several, DecodeOutput::ToRgb8), "threads");
    same(&gray, &pixels(&several, DecodeOutput::ToGray8), "threads");
    for still in [still, &several] {
        for bands in [true, false] {
            let still = &still.clone().with_progressive_bands(bands);
            same(&rgb, &pixels(still, DecodeOutput::RgbRows), "RGB rows");
            same(&rgba, &pixels(still, DecodeOutput::PixelRows), "RGBA rows");
            same(&components, &coded(still), "components");
            if !still.is_progressive() {
                break;
            }
        }
    }
    for (pixels, len) in [
        (&rgb, still.rgb_len()),
        (&rgba, still.rgba_len()),
        (&gray, still.gray_len()),
    ] {
        if let Ok(pixels) = pixels {
            assert_eq!(pixels.len(), len);
        }
    }
}

fuzz_target!(|file: &[u8]| {
    let limits = DecodeLimits::new(1 << 17)
        .with_max_width(2048)
        .with_max_height(2048)
        .with_max_scans(12)
        .with_max_metadata_bytes(MAX_METADATA_BYTES)
        .with_max_memory(MAX_MEMORY);
    let (still, taken) = measure(|| read(file, limits));
    // The metadata is copied, and is under two limits.
    assert!(taken <= MAX_MEMORY.min(16 * MAX_METADATA_BYTES), "{taken}");
    let Ok(still) = still else {
        return;
    };

    let (width, height) = (still.width(), still.height());
    assert!(width > 0 && width <= 2048 && height > 0 && height <= 2048);
    assert!(width * height <= 1 << 17);
    let area = width as usize * height as usize;
    assert_eq!(
        [still.gray_len(), still.rgb_len(), still.rgba_len()],
        [area, area * 3, area * 4]
    );
    assert_eq!(still.bit_depth(), 8);
    let metadata = [still.icc_profile(), still.exif(), still.xmp()];
    let held: usize = metadata.iter().flatten().map(|data| data.len()).sum();
    assert!(held as u64 <= MAX_METADATA_BYTES);
    _ = format!(
        "{still:?} {:?} {:?} {}",
        still.color(),
        still.layout(),
        still.is_monochrome()
    );

    // Any number that follows from the file will do.
    let threads = 2 + (file.len() % 3) as u16;
    for truncated in [Truncated::Refuse, Truncated::Fill] {
        for scale in [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth] {
            let still = still.clone().with_truncated(truncated).with_scale(scale);
            check(&still, threads);
        }
    }
});
