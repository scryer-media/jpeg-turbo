//! Every tracked image decodes to recorded bytes, however it is decoded. The
//! recorded ones are those of the decoder this crate was made from.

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
    "images/non_interleaved_420_64x64.jpg": 0xcb8f_aa9b_4c94_a0e5, 0x0d3e_1aef_2880_96a5, 0x2e2f_ed40_2966_1825;
    "images/non_interleaved_422_64x64.jpg": 0x7352_ab6d_859a_9565, 0xb784_1583_bd22_ae25, 0x2e2f_ed40_2966_1825;
    "images/non_interleaved_422_65x65.jpg": 0x09fe_436d_9aec_8b13, 0x39bf_a611_4a12_fe0e, 0xe7da_f55a_efb5_33db;
    "images/non_interleaved_440_64x64.jpg": 0xcb8f_aa9b_4c94_a0e5, 0x0d3e_1aef_2880_96a5, 0x2e2f_ed40_2966_1825;
    "images/non_interleaved_444_64x64.jpg": 0x7352_ab6d_859a_9565, 0xb784_1583_bd22_ae25, 0x2e2f_ed40_2966_1825;
    "images/tiny_non_interleaved_444.jpg": 0xb2d7_ae83_3172_a2b5, 0xfd21_6f28_e962_5485, 0x639f_de79_06e0_60e5;
    "truncation/c420.jpg": 0xdbb6_d0f0_3563_8b28, 0xc396_eed9_74e5_bdcc, 0x0efb_a943_68be_24e3;
    "truncation/c420_64x48.jpg": 0x5653_039d_7444_13d1, 0xc787_25db_2828_16a9, 0x22fd_8962_cc55_dffe;
    "truncation/c420_8x8.jpg": 0x815d_5a66_d27e_0cf0, 0xfa55_cd3a_74bb_b1be, 0x507c_4e74_ba94_b470;
    "truncation/c420_multiscan.jpg": 0xdbb6_d0f0_3563_8b28, 0xc396_eed9_74e5_bdcc, 0x0efb_a943_68be_24e3;
    "truncation/c420_prog.jpg": 0xdbb6_d0f0_3563_8b28, 0xc396_eed9_74e5_bdcc, 0x0efb_a943_68be_24e3;
    "truncation/c420_prog_8x8.jpg": 0x815d_5a66_d27e_0cf0, 0xfa55_cd3a_74bb_b1be, 0x507c_4e74_ba94_b470;
    "truncation/c420_prog_rst.jpg": 0xdbb6_d0f0_3563_8b28, 0xc396_eed9_74e5_bdcc, 0x0efb_a943_68be_24e3;
    "truncation/c420_rst.jpg": 0xdbb6_d0f0_3563_8b28, 0xc396_eed9_74e5_bdcc, 0x0efb_a943_68be_24e3;
    "truncation/c422.jpg": 0x87af_1018_93f8_113e, 0xc639_01af_1f1d_964c, 0x0efb_a943_68be_24e3;
    "truncation/c422_prog.jpg": 0x87af_1018_93f8_113e, 0xc639_01af_1f1d_964c, 0x0efb_a943_68be_24e3;
    "truncation/c444.jpg": 0x7728_6fab_e693_0f99, 0x98b8_a77d_367c_f1c9, 0x0efb_a943_68be_24e3;
    "truncation/c444_prog.jpg": 0x7728_6fab_e693_0f99, 0x98b8_a77d_367c_f1c9, 0x0efb_a943_68be_24e3;
    "truncation/grey.jpg": 0x2d24_eb3f_472a_0967, 0x6bc7_c178_f347_664b, 0x7a56_3af4_0ea6_0217;
    "truncation/grey_8x8.jpg": 0xb9e1_f24b_429a_766e, 0x91c0_03c0_9029_b9ee, 0x16d9_328f_72c1_e8fc;
    "truncation/grey_prog.jpg": 0x2d24_eb3f_472a_0967, 0x6bc7_c178_f347_664b, 0x7a56_3af4_0ea6_0217;
    "truncation/grey_rst.jpg": 0x2d24_eb3f_472a_0967, 0x6bc7_c178_f347_664b, 0x7a56_3af4_0ea6_0217;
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
