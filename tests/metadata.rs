use std::io::Cursor;

use jpeg_turbo::{DecodeErrors, DecoderOptions, JpegDecoder, UnsupportedSchemes, ZCursor};

/// A small image with `segments` after its start marker, each a marker's
/// second byte and its data.
fn with_segments(segments: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let image = include_bytes!("images/tiny_non_interleaved_444.jpg");
    let mut file = image[..2].to_vec();
    for (marker, data) in segments {
        file.extend([0xFF, *marker]);
        file.extend(u16::try_from(data.len() + 2).unwrap().to_be_bytes());
        file.extend(data);
    }
    file.extend(&image[2..]);
    file
}

fn extended_xmp_segment(guid: &[u8; 32], total: u32, offset: u32, part: &[u8]) -> (u8, Vec<u8>) {
    let mut data = b"http://ns.adobe.com/xmp/extension/\0".to_vec();
    data.extend(guid);
    data.extend(total.to_be_bytes());
    data.extend(offset.to_be_bytes());
    data.extend(part);
    (0xE1, data)
}

#[test]
fn iptc_metadata() {
    let iptc = b"8BIM\x04\x04\0\0\0\0\0\x0B\x1C\x02\x5A\0\x06Vienna\0";
    let mut data = b"Photoshop 3.0\0".to_vec();
    data.extend(iptc);
    let file = with_segments(&[(0xED, data)]);

    let mut decoder = JpegDecoder::new(Cursor::new(file));
    decoder.decode_headers().unwrap();
    assert_eq!(decoder.iptc(), Some(&iptc.to_vec()));
}

#[test]
fn extended_xmp_is_put_together_by_offset() {
    let guid = b"0123456789ABCDEF0123456789ABCDEF";
    let xmp: Vec<u8> = (0..=255).cycle().take(1000).collect();
    let file = with_segments(&[
        extended_xmp_segment(guid, 1000, 600, &xmp[600..]),
        extended_xmp_segment(guid, 1000, 0, &xmp[..600]),
    ]);

    let mut decoder = JpegDecoder::new(Cursor::new(file));
    decoder.decode_headers().unwrap();
    let info = decoder.info().unwrap();
    assert_eq!(info.extended_xmp_guid, Some(guid.to_vec()));
    assert_eq!(info.extended_xmp, Some(xmp));
}

#[test]
fn test_sample_ratios() {
    use jpeg_turbo::SampleRatios;

    let images = [
        (
            include_bytes!("images/non_interleaved_444_64x64.jpg").as_slice(),
            SampleRatios::None,
        ),
        (
            include_bytes!("images/non_interleaved_420_64x64.jpg").as_slice(),
            SampleRatios::HV,
        ),
        (
            include_bytes!("images/non_interleaved_422_64x64.jpg").as_slice(),
            SampleRatios::H,
        ),
        (
            include_bytes!("images/non_interleaved_440_64x64.jpg").as_slice(),
            SampleRatios::V,
        ),
    ];

    for (data, expected) in images {
        let mut decoder = JpegDecoder::new(Cursor::new(data));
        decoder.decode_headers().unwrap();

        let info = decoder.info().unwrap();
        assert_eq!(
            info.sample_ratio, expected,
            "Expected sample ratio {:?} for image",
            expected
        );
    }
}

#[test]
fn bad_icc_chunk_numbering_drops_the_profile_not_the_image() {
    fn with_icc_chunks(base: &[u8], chunks: &[(u8, u8)]) -> Vec<u8> {
        let mut data = base[..2].to_vec();
        for &(seq_no, num_markers) in chunks {
            data.extend_from_slice(&[0xFF, 0xE2, 0x00, 0x14]);
            data.extend_from_slice(b"ICC_PROFILE\0");
            let tag = b'0'.wrapping_add(seq_no);
            data.extend_from_slice(&[seq_no, num_markers, b'i', b'c', b'c', tag]);
        }
        data.extend_from_slice(&base[2..]);
        data
    }

    let base: &[u8] = include_bytes!("generated/baseline_2x2_1x2_200x150.jpg");
    let expected = JpegDecoder::new(ZCursor::new(base)).decode().unwrap();

    // libjpeg-turbo keeps every APP2 segment and decodes these images. Only
    // jpeg_read_icc_profile() refuses the numbering, with a warning.
    let bad_numbering: [&[(u8, u8)]; 5] = [
        &[(0, 0)],
        &[(1, 0)],
        &[(0, 1)],
        &[(2, 1)],
        &[(1, 1), (3, 2)],
    ];
    for chunks in bad_numbering {
        let data = with_icc_chunks(base, chunks);
        for strict in [false, true] {
            let options = DecoderOptions::default().set_strict_mode(strict);
            let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&data), options);
            let pixels = decoder
                .decode()
                .unwrap_or_else(|error| panic!("{chunks:?}, strict {strict}: {error:?}"));
            assert_eq!(pixels, expected, "{chunks:?}, strict {strict}");
            assert_eq!(decoder.icc_profile(), None, "{chunks:?}, strict {strict}");
        }
    }

    let data = with_icc_chunks(base, &[(2, 2), (1, 2)]);
    let mut decoder = JpegDecoder::new(ZCursor::new(&data));
    decoder.decode_headers().unwrap();
    assert_eq!(
        decoder.icc_profile().as_deref(),
        Some(b"icc1icc2".as_slice())
    );

    let chunks: Vec<(u8, u8)> = (1..=255).map(|seq_no| (seq_no, 255)).collect();
    let data = with_icc_chunks(base, &chunks);
    let mut decoder = JpegDecoder::new(ZCursor::new(&data));
    decoder.decode_headers().unwrap();
    let profile: Vec<u8> = (1..=255)
        .flat_map(|seq_no| [b'i', b'c', b'c', b'0'.wrapping_add(seq_no)])
        .collect();
    assert_eq!(decoder.icc_profile(), Some(profile));
}

#[test]
fn only_the_first_gain_map_segment_is_kept() {
    fn gain_map_segment(payload: &[u8]) -> Vec<u8> {
        let mut body = b"urn:iso:std:iso:ts:21496:-1\0".to_vec();
        body.extend_from_slice(payload);
        let mut segment = vec![0xFF, 0xE2];
        segment.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
        segment.extend_from_slice(&body);
        segment
    }

    let base: &[u8] = include_bytes!("generated/baseline_2x2_1x2_200x150.jpg");
    let eoi = base
        .windows(2)
        .rposition(|marker| marker == [0xFF, 0xD9])
        .unwrap();
    let mut data = base[..2].to_vec();
    data.extend_from_slice(&gain_map_segment(b"first gain map"));
    data.extend_from_slice(&gain_map_segment(b"second gain map"));
    data.extend_from_slice(&base[2..eoi]);
    data.extend_from_slice(&gain_map_segment(b"gain map after the scan"));
    data.extend_from_slice(&base[eoi..]);

    let mut decoder = JpegDecoder::new(ZCursor::new(&data));
    let pixels = decoder.decode().unwrap();
    assert_eq!(
        pixels,
        JpegDecoder::new(ZCursor::new(base)).decode().unwrap()
    );
    let gain_map_info = decoder.info().unwrap().gain_map_info;
    assert_eq!(gain_map_info.len(), 1);
    assert_eq!(gain_map_info[0].data, b"first gain map");
}

#[test]
fn metadata_past_the_limit_is_dropped_and_the_image_decodes() {
    let base: &[u8] = include_bytes!("generated/baseline_2x2_1x2_200x150.jpg");
    let mut data = base[..2].to_vec();
    for seq_no in 1..=2 {
        data.extend_from_slice(&[0xFF, 0xE2, 0x00, 0x14]);
        data.extend_from_slice(b"ICC_PROFILE\0");
        data.extend_from_slice(&[seq_no, 2, b'i', b'c', b'c', b'0' + seq_no]);
    }
    data.extend_from_slice(&base[2..]);
    let expected = JpegDecoder::new(ZCursor::new(base)).decode().unwrap();

    for (limit, profile) in [(8, Some(b"icc1icc2".to_vec())), (7, None)] {
        let options = DecoderOptions::default().jpeg_set_max_metadata_size(limit);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&data), options);
        assert_eq!(decoder.decode().unwrap(), expected, "limit {limit}");
        assert_eq!(decoder.icc_profile(), profile, "limit {limit}");
    }

    let guid = b"0123456789ABCDEF0123456789ABCDEF";
    let part = vec![b'x'; 500];
    let xmp = with_segments(&[
        extended_xmp_segment(guid, 1000, 0, &part),
        extended_xmp_segment(guid, 1000, 500, &part),
    ]);
    let expected = JpegDecoder::new(ZCursor::new(&xmp)).decode().unwrap();
    for (limit, length) in [(2000, Some(1000)), (999, None)] {
        let options = DecoderOptions::default().jpeg_set_max_metadata_size(limit);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&xmp), options);
        assert_eq!(decoder.decode().unwrap(), expected, "limit {limit}");
        let xmp_length = decoder.info().unwrap().extended_xmp.map(|xmp| xmp.len());
        assert_eq!(xmp_length, length, "limit {limit}");
    }
}

#[test]
fn extended_huffman_8_bit_decode_remains_supported() {
    let baseline = include_bytes!("generated/baseline_2x2_1x2_200x150.jpg");
    let mut extended = baseline.to_vec();
    let sof = extended
        .windows(2)
        .position(|bytes| bytes == [0xFF, 0xC0])
        .expect("fixture must contain SOF0");
    extended[sof + 1] = 0xC1;

    let mut baseline_decoder = JpegDecoder::new(ZCursor::new(baseline));
    let expected = baseline_decoder
        .decode()
        .expect("SOF0 fixture should decode");

    let mut decoder = JpegDecoder::new(ZCursor::new(&extended));
    decoder
        .decode_headers()
        .expect("8-bit SOF1 headers should parse");

    let actual = decoder.decode().expect("8-bit SOF1 pixels should decode");
    assert_eq!(actual, expected);
}

#[test]
fn unsupported_frames_give_a_typed_error() {
    let base = include_bytes!("generated/baseline_422_200x150.jpg");
    let sof = base.windows(2).position(|b| b == [0xFF, 0xC0]).unwrap();
    for (marker, scheme) in [
        (0xC3, "LosslessHuffman"),
        (0xC9, "ExtendedSequentialDctArithmetic"),
        (0xCA, "ProgressiveDctArithmetic"),
        (0xCB, "LosslessArithmetic"),
    ] {
        let mut data = base.to_vec();
        data[sof + 1] = marker;
        let error = JpegDecoder::new(ZCursor::new(&data)).decode().unwrap_err();
        assert!(
            matches!(
                (&error, scheme),
                (
                    DecodeErrors::Unsupported(UnsupportedSchemes::LosslessHuffman),
                    "LosslessHuffman"
                ) | (
                    DecodeErrors::Unsupported(UnsupportedSchemes::ExtendedSequentialDctArithmetic),
                    "ExtendedSequentialDctArithmetic"
                ) | (
                    DecodeErrors::Unsupported(UnsupportedSchemes::ProgressiveDctArithmetic),
                    "ProgressiveDctArithmetic"
                ) | (
                    DecodeErrors::Unsupported(UnsupportedSchemes::LosslessArithmetic),
                    "LosslessArithmetic"
                )
            ),
            "{scheme}: {error:?}"
        );
    }
}
