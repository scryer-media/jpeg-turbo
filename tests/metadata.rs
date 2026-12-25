use std::io::Cursor;

use jpeg_turbo::JpegDecoder;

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
