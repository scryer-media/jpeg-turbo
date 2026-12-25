use std::io::Cursor;

use jpeg_turbo::JpegDecoder;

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
