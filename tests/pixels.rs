//! Every tracked image decodes to recorded bytes, however it is decoded.
//! libjpeg-turbo gives the same bytes with its default settings.

use jpeg_turbo::{ColorSpace, DecoderOptions, JpegDecoder, ZCursor};

macro_rules! images {
    ($($name:literal: $rgb:literal, $rgba:literal, $luma:literal;)*) => {
        &[$(($name, include_bytes!($name), [$rgb, $rgba, $luma])),*]
    };
}

type Image = (&'static str, &'static [u8], [u64; 3]);

const COLORS: [ColorSpace; 3] = [ColorSpace::RGB, ColorSpace::RGBA, ColorSpace::Luma];

/// The images, with the fingerprints of their RGB, RGBA and luma samples.
const IMAGES: &[Image] = images! {
    "images/non_interleaved_420_64x64.jpg": 0x613e_e1f9_b28e_d265, 0xc7cd_b99f_6de4_e425, 0x2e2f_ed40_2966_1825;
    "images/non_interleaved_422_64x64.jpg": 0xbf8f_34f4_c7ec_1325, 0x4c70_ba7e_4209_21a5, 0x2e2f_ed40_2966_1825;
    "images/non_interleaved_422_65x65.jpg": 0x2d0c_89d7_c216_c134, 0x1b30_68ab_82e6_7d01, 0x63e5_f772_409d_0f73;
    "images/non_interleaved_440_64x64.jpg": 0x6d41_09e3_c2ef_2765, 0xd19b_746f_e90d_bb25, 0x2e2f_ed40_2966_1825;
    "images/non_interleaved_444_64x64.jpg": 0xbf8f_34f4_c7ec_1325, 0x4c70_ba7e_4209_21a5, 0x2e2f_ed40_2966_1825;
    "images/tiny_non_interleaved_444.jpg": 0xb2d7_ae83_3172_a2b5, 0xfd21_6f28_e962_5485, 0x639f_de79_06e0_60e5;
    "truncation/c420.jpg": 0xbd0f_d88a_2a19_d92b, 0x563b_2410_9682_3bab, 0xfbfb_761e_9703_6e71;
    "truncation/c420_64x48.jpg": 0xdf2a_79e2_4899_ddc0, 0xcbf5_bb59_9352_17c8, 0x1377_23c5_98ca_3bb7;
    "truncation/c420_8x8.jpg": 0xf2cb_b9ab_2f6d_314c, 0x3e17_1f48_5004_f2ea, 0x507c_4e74_ba94_b470;
    "truncation/c420_multiscan.jpg": 0xbd0f_d88a_2a19_d92b, 0x563b_2410_9682_3bab, 0xfbfb_761e_9703_6e71;
    "truncation/c420_prog.jpg": 0xbd0f_d88a_2a19_d92b, 0x563b_2410_9682_3bab, 0xfbfb_761e_9703_6e71;
    "truncation/c420_prog_8x8.jpg": 0xf2cb_b9ab_2f6d_314c, 0x3e17_1f48_5004_f2ea, 0x507c_4e74_ba94_b470;
    "truncation/c420_prog_rst.jpg": 0xbd0f_d88a_2a19_d92b, 0x563b_2410_9682_3bab, 0xfbfb_761e_9703_6e71;
    "truncation/c420_rst.jpg": 0xbd0f_d88a_2a19_d92b, 0x563b_2410_9682_3bab, 0xfbfb_761e_9703_6e71;
    "truncation/c422.jpg": 0xdc14_b172_da47_1666, 0x91cc_638c_a6a5_9522, 0xfbfb_761e_9703_6e71;
    "truncation/c422_prog.jpg": 0xdc14_b172_da47_1666, 0x91cc_638c_a6a5_9522, 0xfbfb_761e_9703_6e71;
    "truncation/c444.jpg": 0xa3b7_8542_04d0_326a, 0x81cb_ac6c_d557_b898, 0xfbfb_761e_9703_6e71;
    "truncation/c444_prog.jpg": 0xa3b7_8542_04d0_326a, 0x81cb_ac6c_d557_b898, 0xfbfb_761e_9703_6e71;
    "truncation/grey.jpg": 0x1377_75fb_42e5_aff0, 0x5209_8e27_d361_9b94, 0x603d_1da0_9de5_323e;
    "truncation/grey_8x8.jpg": 0xb9e1_f24b_429a_766e, 0x91c0_03c0_9029_b9ee, 0x16d9_328f_72c1_e8fc;
    "truncation/grey_prog.jpg": 0x1377_75fb_42e5_aff0, 0x5209_8e27_d361_9b94, 0x603d_1da0_9de5_323e;
    "truncation/grey_rst.jpg": 0x1377_75fb_42e5_aff0, 0x5209_8e27_d361_9b94, 0x603d_1da0_9de5_323e;
};

/// 64-bit FNV-1a.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn whole(file: &[u8], options: DecoderOptions) -> Vec<u8> {
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.decode().unwrap()
}

fn by_rows(file: &[u8], options: DecoderOptions) -> Vec<u8> {
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    let mut pixels = Vec::new();
    decoder
        .decode_rows(&mut |row| pixels.extend_from_slice(row))
        .unwrap();
    pixels
}

#[test]
fn every_image_decodes_to_the_recorded_bytes() {
    for (name, file, expected) in IMAGES {
        for (color, expected) in COLORS.into_iter().zip(expected) {
            for vector_code in [true, false] {
                let options = DecoderOptions::default()
                    .jpeg_set_out_colorspace(color)
                    .set_use_unsafe(vector_code);
                let what = format!("{name} {color:?}, vector code: {vector_code}");
                let pixels = whole(file, options);
                let found = fingerprint(&pixels);
                assert_eq!(found, *expected, "{what}: found {found:#018x}");
                assert!(by_rows(file, options) == pixels, "{what}, rows");
            }
        }
    }
}

/// Small enough for Miri, which runs it without vector code.
#[test]
fn a_small_picture_without_vector_code() {
    for (name, file, expected) in IMAGES.iter().filter(|image| image.0.contains("8x8")) {
        for (color, expected) in COLORS.into_iter().zip(expected) {
            let options = DecoderOptions::default()
                .jpeg_set_out_colorspace(color)
                .set_use_unsafe(false);
            let found = fingerprint(&by_rows(file, options));
            assert_eq!(found, *expected, "{name} {color:?}");
        }
    }
}
