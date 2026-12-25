//! RGBA output of four-component (CMYK and YCCK) images is the RGB output plus an opaque
//! alpha channel.

use jpeg_turbo::ColorSpace;
use jpeg_turbo::DecoderOptions;
use jpeg_turbo::JpegDecoder;
use jpeg_turbo::ZCursor;

fn decode(data: &[u8], colorspace: ColorSpace) -> (Vec<u8>, Option<ColorSpace>) {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(colorspace);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    let pixels = decoder.decode().unwrap();
    (pixels, decoder.input_colorspace())
}

fn check(name: &str, data: &[u8], input: ColorSpace) {
    let (rgb, input_colorspace) = decode(data, ColorSpace::RGB);
    assert_eq!(input_colorspace, Some(input), "{name}");
    let (rgba, _) = decode(data, ColorSpace::RGBA);

    assert_eq!(rgba.len(), rgb.len() / 3 * 4, "{name}");
    for (i, (rgba, rgb)) in rgba.chunks_exact(4).zip(rgb.chunks_exact(3)).enumerate() {
        assert!(
            rgba[..3] == rgb[..] && rgba[3] == 255,
            "{name}: pixel {i} is {rgba:?} in RGBA, {rgb:?} in RGB"
        );
    }
}

#[test]
fn cmyk_rgba_is_rgb_with_opaque_alpha() {
    check(
        "cmyk",
        include_bytes!("generated/cmyk_200x150.jpg"),
        ColorSpace::CMYK,
    );
}

#[test]
fn ycck_rgba_is_rgb_with_opaque_alpha() {
    check(
        "ycck",
        include_bytes!("generated/ycck_200x150.jpg"),
        ColorSpace::YCCK,
    );
}
