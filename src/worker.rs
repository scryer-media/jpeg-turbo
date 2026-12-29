/*
 * Copyright (c) 2023.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */
#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation
)]
use core::cmp::min;
use core::convert::TryInto;

use crate::colorspace::ColorSpace;

use crate::alloc_util::try_vec_filled;
use crate::color_convert::{
    ColorConvertRowPtr, ycbcr_to_grayscale, ycbcr_to_rgb_inner_16_scalar, ycbcr_to_rgb_row_scalar,
};
use crate::decoder::{ColorConvert16Ptr, MAX_COMPONENTS};
use crate::errors::DecodeErrors;

/// fast 0..255 * 0..255 => 0..255 rounded multiplication
///
/// Borrowed from stb
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
#[inline]
fn blinn_8x8(in_val: u8, y: u8) -> u8 {
    let t = i32::from(in_val) * i32::from(y) + 128;
    ((t + (t >> 8)) >> 8) as u8
}

#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_arguments
)]
pub(crate) fn color_convert(
    unprocessed: &[&[i16]; MAX_COMPONENTS],
    color_convert_16: ColorConvert16Ptr,
    color_convert_row: Option<ColorConvertRowPtr>,
    input_colorspace: ColorSpace,
    output_colorspace: ColorSpace,
    output: &mut [u8],
    width: usize,
    padded_width: usize,
) -> Result<(), DecodeErrors> {
    if input_colorspace.num_components() == 3 && input_colorspace == output_colorspace {
        // sort things like RGB to RGB conversion
        copy_removing_padding(unprocessed, width, padded_width, output);
        return Ok(());
    }
    if input_colorspace.num_components() == 4 && input_colorspace == output_colorspace {
        copy_removing_padding_4x(unprocessed, width, padded_width, output);
        return Ok(());
    }
    // color convert
    match (input_colorspace, output_colorspace) {
        (ColorSpace::YCbCr | ColorSpace::Luma, ColorSpace::Luma) => {
            ycbcr_to_grayscale(unprocessed[0], width, padded_width, output);
        }
        (
            ColorSpace::YCbCr,
            ColorSpace::RGB | ColorSpace::RGBA | ColorSpace::BGR | ColorSpace::BGRA,
        ) => {
            color_convert_ycbcr(
                unprocessed,
                width,
                padded_width,
                output_colorspace,
                color_convert_16,
                color_convert_row,
                output,
            );
        }
        (ColorSpace::YCCK, ColorSpace::RGB) => {
            color_convert_ycck_to_rgb::<3>(
                unprocessed,
                width,
                padded_width,
                output_colorspace,
                color_convert_16,
                color_convert_row,
                output,
            );
        }

        (ColorSpace::YCCK, ColorSpace::RGBA) => {
            color_convert_ycck_to_rgb::<4>(
                unprocessed,
                width,
                padded_width,
                output_colorspace,
                color_convert_16,
                color_convert_row,
                output,
            );
        }
        (ColorSpace::YCCK, ColorSpace::CMYK) => {
            color_convert_ycck_to_cmyk(
                unprocessed,
                width,
                padded_width,
                color_convert_16,
                color_convert_row,
                output,
            )?;
        }
        (ColorSpace::CMYK, ColorSpace::RGB) => {
            color_convert_cymk_to_rgb::<3>(unprocessed, width, padded_width, output);
        }
        (ColorSpace::CMYK, ColorSpace::RGBA) => {
            color_convert_cymk_to_rgb::<4>(unprocessed, width, padded_width, output);
        }
        (ColorSpace::MultiBand(n), output_cs)
            if n.get() == 2 && output_cs.num_components() == 2 =>
        {
            copy_removing_padding_generic(
                unprocessed,
                width,
                padded_width,
                output,
                n.get() as usize,
            );
        }
        (ColorSpace::MultiBand(n), _) if n.get() != 2 => {
            return Err(DecodeErrors::Format(format!(
                "Unknown multiband sample ({n}), please share sample"
            )));
        }
        (ColorSpace::Luma, ColorSpace::RGB) => {
            // duplicate the luma channel  three times to form RGB
            // Note, this may assume the direct conversion
            // from luma to RGB is by duplicating
            //
            // There may be a bit more complex ways
            // of doing it but won't get onto it
            convert_luma_to_rgb(unprocessed, width, padded_width, output);
        }
        (ColorSpace::Luma, ColorSpace::RGBA) => {
            // duplicate the luma channel  three times to form RGB
            // add 255 as alpha
            // Note, this may assume the direct conversion
            // from luma to RGB is by duplicating
            //
            // There may be a bit more complex ways
            // of doing it but won't get onto it
            convert_luma_to_rgba(unprocessed, width, padded_width, output);
        }

        (input, output_cs) if goes_through_rgb(input, output_cs) => {
            convert_through_rgb(
                unprocessed,
                input_colorspace,
                output_colorspace,
                output,
                width,
                padded_width,
            )?;
        }
        _ => {
            let msg = format!(
                "Unimplemented colorspace mapping from {input_colorspace:?} to {output_colorspace:?}"
            );

            return Err(DecodeErrors::Format(msg));
        }
    }
    Ok(())
}

/// Whether [`color_convert`] has no loop for this conversion and makes the row
/// in RGB first, in a buffer that it allocates.
pub(crate) const fn goes_through_rgb(input: ColorSpace, output: ColorSpace) -> bool {
    matches!(
        (input, output),
        (
            ColorSpace::RGB,
            ColorSpace::Luma | ColorSpace::RGBA | ColorSpace::BGR | ColorSpace::BGRA
        ) | (ColorSpace::Luma, ColorSpace::BGR | ColorSpace::BGRA)
            | (
                ColorSpace::CMYK | ColorSpace::YCCK,
                ColorSpace::Luma | ColorSpace::BGR | ColorSpace::BGRA
            )
    )
}

/// The conversions without a loop of their own: to RGB first, then to the
/// order, alpha or luma the output has.
fn convert_through_rgb(
    planes: &[&[i16]; MAX_COMPONENTS],
    input_colorspace: ColorSpace,
    output_colorspace: ColorSpace,
    output: &mut [u8],
    width: usize,
    padded_width: usize,
) -> Result<(), DecodeErrors> {
    let channels = output_colorspace.num_components();
    let rows = output.len() / (width * channels).max(1);
    let len = rows
        .checked_mul(width)
        .and_then(|len| len.checked_mul(3))
        .ok_or(DecodeErrors::FormatStatic(
            "RGB scratch buffer size overflow",
        ))?;
    let mut rgb = try_vec_filled(len, 0_u8, "Could not allocate the RGB scratch buffer")?;
    match input_colorspace {
        ColorSpace::RGB => copy_removing_padding(planes, width, padded_width, &mut rgb),
        ColorSpace::Luma => convert_luma_to_rgb(planes, width, padded_width, &mut rgb),
        ColorSpace::CMYK => {
            color_convert_cymk_to_rgb::<3>(planes, width, padded_width, &mut rgb);
        }
        _ => {
            // The converters `color_convert` is given write the output's
            // layout, not RGB.
            color_convert_ycck_to_rgb::<3>(
                planes,
                width,
                padded_width,
                ColorSpace::RGB,
                ycbcr_to_rgb_inner_16_scalar::<false>,
                Some(ycbcr_to_rgb_row_scalar::<3, false>),
                &mut rgb,
            );
        }
    }
    let pixels = output.chunks_exact_mut(channels).zip(rgb.chunks_exact(3));
    match output_colorspace {
        // The luma weights of ITU-R BT.601, in 16-bit fixed point.
        ColorSpace::Luma => {
            for (out, rgb) in pixels {
                let [r, g, b] = [rgb[0], rgb[1], rgb[2]].map(u32::from);
                out[0] = ((19_595 * r + 38_470 * g + 7_471 * b + (1 << 15)) >> 16) as u8;
            }
        }
        ColorSpace::BGR | ColorSpace::BGRA => {
            for (out, rgb) in pixels {
                out[0] = rgb[2];
                out[1] = rgb[1];
                out[2] = rgb[0];
                if let Some(alpha) = out.get_mut(3) {
                    *alpha = 255;
                }
            }
        }
        _ => {
            for (out, rgb) in pixels {
                out[..3].copy_from_slice(rgb);
                if let Some(alpha) = out.get_mut(3) {
                    *alpha = 255;
                }
            }
        }
    }
    Ok(())
}

fn convert_luma_to_rgb(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    output: &mut [u8],
) {
    for (pix_w, y_w) in output
        .chunks_exact_mut(width * 3)
        .zip(mcu_block[0].chunks_exact(padded_width))
    {
        for (pix, c) in pix_w.chunks_exact_mut(3).zip(y_w) {
            pix[0] = *c as u8;
            pix[1] = *c as u8;
            pix[2] = *c as u8;
        }
    }
}
fn convert_luma_to_rgba(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    output: &mut [u8],
) {
    for (pix_w, y_w) in output
        .chunks_exact_mut(width * 4)
        .zip(mcu_block[0].chunks_exact(padded_width))
    {
        for (pix, c) in pix_w.chunks_exact_mut(4).zip(y_w) {
            pix[0] = *c as u8;
            pix[1] = *c as u8;
            pix[2] = *c as u8;
            pix[3] = 255;
        }
    }
}
/// Copy a block to output removing padding bytes from input
/// if necessary
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn copy_removing_padding(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    output: &mut [u8],
) {
    for (((pix_w, c_w), m_w), y_w) in output
        .chunks_exact_mut(width * 3)
        .zip(mcu_block[0].chunks_exact(padded_width))
        .zip(mcu_block[1].chunks_exact(padded_width))
        .zip(mcu_block[2].chunks_exact(padded_width))
    {
        for (((pix, c), y), m) in pix_w.chunks_exact_mut(3).zip(c_w).zip(m_w).zip(y_w) {
            pix[0] = *c as u8;
            pix[1] = *y as u8;
            pix[2] = *m as u8;
        }
    }
}
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn copy_removing_padding_4x(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    output: &mut [u8],
) {
    for ((((pix_w, c_w), m_w), y_w), k_w) in output
        .chunks_exact_mut(width * 4)
        .zip(mcu_block[0].chunks_exact(padded_width))
        .zip(mcu_block[1].chunks_exact(padded_width))
        .zip(mcu_block[2].chunks_exact(padded_width))
        .zip(mcu_block[3].chunks_exact(padded_width))
    {
        for ((((pix, c), y), m), k) in pix_w
            .chunks_exact_mut(4)
            .zip(c_w)
            .zip(m_w)
            .zip(y_w)
            .zip(k_w)
        {
            pix[0] = *c as u8;
            pix[1] = *y as u8;
            pix[2] = *m as u8;
            pix[3] = *k as u8;
        }
    }
}
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn copy_removing_padding_generic(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    output: &mut [u8],
    channels: usize,
) {
    match channels {
        // just do 2 for now
        2 => {
            for ((pix_w, y_w), k_w) in output
                .chunks_exact_mut(width * channels)
                .zip(mcu_block[0].chunks_exact(padded_width))
                .zip(mcu_block[1].chunks_exact(padded_width))
            {
                for ((pix, c), k) in pix_w.chunks_exact_mut(2).zip(y_w).zip(k_w) {
                    pix[0] = *c as u8;
                    pix[1] = *k as u8;
                }
            }
        }
        _ => unreachable!(),
    }
}
/// Convert YCCK image to rgb
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn color_convert_ycck_to_rgb<const NUM_COMPONENTS: usize>(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    output_colorspace: ColorSpace,
    color_convert_16: ColorConvert16Ptr,
    color_convert_row: Option<ColorConvertRowPtr>,
    output: &mut [u8],
) {
    color_convert_ycbcr(
        mcu_block,
        width,
        padded_width,
        output_colorspace,
        color_convert_16,
        color_convert_row,
        output,
    );
    for (pix_w, m_w) in output
        .chunks_exact_mut(width * NUM_COMPONENTS)
        .zip(mcu_block[3].chunks_exact(padded_width))
    {
        for (pix, m) in pix_w.chunks_exact_mut(NUM_COMPONENTS).zip(m_w) {
            let m = (*m) as u8;
            pix[0] = blinn_8x8(255 - pix[0], m);
            pix[1] = blinn_8x8(255 - pix[1], m);
            pix[2] = blinn_8x8(255 - pix[2], m);
        }
    }
}

/// Convert a YCCK image to CMYK.
///
/// Adobe writes YCCK by inverting CMY and running it through the YCbCr transform, leaving K
/// alone. Undoing that gives back CMYK: convert YCbCr to RGB, invert those three, and copy K.
///
/// Unlike the YCCK to RGB path this does not multiply by K. That step composites the image onto
/// white, which a caller asking for CMYK wants to do itself.
///
/// The YCbCr conversion runs into a three component scratch buffer because `color_convert_16`
/// only ever writes RGB-sized pixels; asking it for a four component stride would interleave
/// the channels wrongly.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn color_convert_ycck_to_cmyk(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    color_convert_16: ColorConvert16Ptr,
    color_convert_row: Option<ColorConvertRowPtr>,
    output: &mut [u8],
) -> Result<(), DecodeErrors> {
    let rows = width
        .checked_mul(4)
        .filter(|&row_bytes| row_bytes != 0)
        .map_or(0, |row_bytes| output.len() / row_bytes);
    let rgb_len = width
        .checked_mul(3)
        .and_then(|row_bytes| row_bytes.checked_mul(rows))
        .ok_or(DecodeErrors::FormatStatic(
            "YCCK to CMYK scratch buffer size overflow",
        ))?;
    let mut rgb = try_vec_filled(
        rgb_len,
        0_u8,
        "Could not allocate YCCK to CMYK scratch buffer",
    )?;
    color_convert_ycbcr(
        mcu_block,
        width,
        padded_width,
        ColorSpace::RGB,
        color_convert_16,
        color_convert_row,
        &mut rgb,
    );
    for ((pix_w, rgb_w), k_w) in output
        .chunks_exact_mut(width * 4)
        .zip(rgb.chunks_exact(width * 3))
        .zip(mcu_block[3].chunks_exact(padded_width))
    {
        for ((pix, src), k) in pix_w
            .chunks_exact_mut(4)
            .zip(rgb_w.chunks_exact(3))
            .zip(k_w)
        {
            pix[0] = 255 - src[0];
            pix[1] = 255 - src[1];
            pix[2] = 255 - src[2];
            pix[3] = (*k) as u8;
        }
    }
    Ok(())
}

#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn color_convert_cymk_to_rgb<const NUM_COMPONENTS: usize>(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    output: &mut [u8],
) {
    for ((((pix_w, c_w), m_w), y_w), k_w) in output
        .chunks_exact_mut(width * NUM_COMPONENTS)
        .zip(mcu_block[0].chunks_exact(padded_width))
        .zip(mcu_block[1].chunks_exact(padded_width))
        .zip(mcu_block[2].chunks_exact(padded_width))
        .zip(mcu_block[3].chunks_exact(padded_width))
    {
        for ((((pix, c), m), y), k) in pix_w
            .chunks_exact_mut(NUM_COMPONENTS)
            .zip(c_w)
            .zip(m_w)
            .zip(y_w)
            .zip(k_w)
        {
            let c = *c as u8;
            let m = *m as u8;
            let y = *y as u8;
            let k = *k as u8;

            pix[0] = blinn_8x8(c, k);
            pix[1] = blinn_8x8(m, k);
            pix[2] = blinn_8x8(y, k);
            if NUM_COMPONENTS == 4 {
                pix[3] = 255;
            }
        }
    }
}

/// Do color-conversion for interleaved MCU
#[allow(
    clippy::similar_names,
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    clippy::unwrap_used
)]
fn color_convert_ycbcr(
    mcu_block: &[&[i16]; MAX_COMPONENTS],
    width: usize,
    padded_width: usize,
    output_colorspace: ColorSpace,
    color_convert_16: ColorConvert16Ptr,
    color_convert_row: Option<ColorConvertRowPtr>,
    output: &mut [u8],
) {
    let num_components = output_colorspace.num_components();

    let stride = width * num_components;
    // Allocate temporary buffer for small widths less than  16.
    let mut temp = [0; 64];
    // We need to chunk per width to ensure we can discard extra values at the end of the width.
    // Since the encoder may pad bits to ensure the width is a multiple of 8.
    for (((y_width, cb_width), cr_width), out) in mcu_block[0]
        .chunks_exact(padded_width)
        .zip(mcu_block[1].chunks_exact(padded_width))
        .zip(mcu_block[2].chunks_exact(padded_width))
        .zip(output.chunks_exact_mut(stride))
    {
        if width < 16 {
            // allocate temporary buffers for the values received from idct
            let mut y_out = [0; 16];
            let mut cb_out = [0; 16];
            let mut cr_out = [0; 16];
            // copy those small widths to that buffer
            // Use a min with 16 to prevent some panics
            y_out[0..min(y_width.len(), 16)].copy_from_slice(&y_width[0..min(y_width.len(), 16)]);
            cb_out[0..min(cb_width.len(), 16)]
                .copy_from_slice(&cb_width[0..min(cb_width.len(), 16)]);
            cr_out[0..min(cr_width.len(), 16)]
                .copy_from_slice(&cr_width[0..min(cr_width.len(), 16)]);
            // we handle widths less than 16 a bit differently, allocating a temporary
            // buffer and writing to that and then flushing to the out buffer
            // because of the optimizations applied below,
            (color_convert_16)(&y_out, &cb_out, &cr_out, &mut temp, &mut 0);
            // copy to stride
            out[0..width * num_components].copy_from_slice(&temp[0..width * num_components]);
            // next
            continue;
        }

        if let Some(convert_row) = color_convert_row {
            convert_row(y_width, cb_width, cr_width, out, width);
            continue;
        }

        // Chunk in outputs of 16 to pass to color_convert as an array of 16 i16's.
        for (((y, cb), cr), out_c) in y_width
            .chunks_exact(16)
            .zip(cb_width.chunks_exact(16))
            .zip(cr_width.chunks_exact(16))
            .zip(out.chunks_exact_mut(16 * num_components))
        {
            (color_convert_16)(
                y.try_into().unwrap(),
                cb.try_into().unwrap(),
                cr.try_into().unwrap(),
                out_c,
                &mut 0,
            );
        }
        if !width.is_multiple_of(16) {
            //we have more pixels in the end that can't be handled by the main loop.
            //move pointer back a little bit to get last 16 bytes,
            //color convert, and overwrite
            //This means some values will be color converted twice.
            for ((y, cb), cr) in y_width[width - 16..]
                .chunks_exact(16)
                .zip(cb_width[width - 16..].chunks_exact(16))
                .zip(cr_width[width - 16..].chunks_exact(16))
                .take(1)
            {
                (color_convert_16)(
                    y.try_into().unwrap(),
                    cb.try_into().unwrap(),
                    cr.try_into().unwrap(),
                    &mut temp,
                    &mut 0,
                );
            }

            let rem = out[(width - 16) * num_components..]
                .chunks_exact_mut(16 * num_components)
                .next()
                .unwrap();

            rem.copy_from_slice(&temp[0..rem.len()]);
        }
    }
}

#[cfg(test)]
mod color_row_tests {

    use crate::options::DecoderOptions;

    use super::*;
    use crate::color_convert::{choose_ycbcr_to_rgb_convert_func, choose_ycbcr_to_rgb_row_func};

    #[test]
    fn configured_row_dispatch_executes_for_eligible_widths() {
        use core::cell::Cell;

        std::thread_local! {
            static SELECTED: Cell<Option<ColorConvertRowPtr>> = const { Cell::new(None) };
            static CALLS: Cell<usize> = const { Cell::new(0) };
        }
        fn observed(y: &[i16], cb: &[i16], cr: &[i16], out: &mut [u8], width: usize) {
            CALLS.with(|count| count.set(count.get() + 1));
            SELECTED.with(|selected| {
                selected.get().unwrap()(y, cb, cr, out, width);
            });
        }
        for width in [1, 15, 16, 17, 31, 32, 33, 64] {
            for format in [
                ColorSpace::RGB,
                ColorSpace::BGR,
                ColorSpace::RGBA,
                ColorSpace::BGRA,
            ] {
                for use_simd in [false, true] {
                    let options = DecoderOptions::default().set_use_unsafe(use_simd);
                    let block = choose_ycbcr_to_rgb_convert_func(format, &options).unwrap();
                    // Every format here has a row converter, SIMD or scalar.
                    let row = choose_ycbcr_to_rgb_row_func(format, &options).unwrap();
                    SELECTED.with(|selected| selected.set(Some(row)));
                    CALLS.with(|count| count.set(0));
                    let padded = (width + 15) & !15;
                    let y = vec![171; padded * 3];
                    let cb = vec![31; padded * 3];
                    let cr = vec![225; padded * 3];
                    let planes = [&y[..], &cb[..], &cr[..], &[]];
                    let mut actual = vec![0xa5; width * format.num_components() * 3 + 11];
                    let mut expected = actual.clone();
                    color_convert_ycbcr(
                        &planes,
                        width,
                        padded,
                        format,
                        block,
                        Some(observed),
                        &mut actual,
                    );
                    let reference_options = options.set_use_unsafe(false);
                    let reference_block =
                        choose_ycbcr_to_rgb_convert_func(format, &reference_options).unwrap();
                    color_convert_ycbcr(
                        &planes,
                        width,
                        padded,
                        format,
                        reference_block,
                        None,
                        &mut expected,
                    );
                    CALLS.with(|count| {
                        assert_eq!(count.get(), if width >= 16 { 3 } else { 0 });
                    });
                    assert_eq!(actual, expected);
                    assert_eq!(&actual[actual.len() - 11..], &[0xa5; 11]);
                }
            }
        }
    }

    #[test]
    fn dispatched_rows_match_scalar_at_width_boundaries() {
        for width in 1..=129 {
            let padded_width = (width + 7) & !7;
            let y = vec![171; padded_width * 3];
            let cb = vec![31; padded_width * 3];
            let cr = vec![225; padded_width * 3];
            let planes = [&y[..], &cb[..], &cr[..], &[]];
            for format in [
                ColorSpace::RGB,
                ColorSpace::BGR,
                ColorSpace::RGBA,
                ColorSpace::BGRA,
            ] {
                let mut actual = vec![0xa5; width * format.num_components() * 3 + 11];
                let mut expected = actual.clone();
                for (options, out) in [
                    (DecoderOptions::default(), &mut actual),
                    (
                        DecoderOptions::default().set_use_unsafe(false),
                        &mut expected,
                    ),
                ] {
                    color_convert_ycbcr(
                        &planes,
                        width,
                        padded_width,
                        format,
                        choose_ycbcr_to_rgb_convert_func(format, &options).unwrap(),
                        choose_ycbcr_to_rgb_row_func(format, &options),
                        out,
                    );
                }
                assert_eq!(actual, expected, "width {width}, format {format:?}");
                assert_eq!(&actual[actual.len() - 11..], &[0xa5; 11]);
            }
        }
    }

    #[test]
    fn aligned_rows_do_not_reconvert_the_tail() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn converter(
            _: &[i16; 16],
            _: &[i16; 16],
            _: &[i16; 16],
            out: &mut [u8],
            offset: &mut usize,
        ) {
            CALLS.fetch_add(1, Ordering::Relaxed);
            out[*offset..*offset + 48].fill(42);
            *offset += 48;
        }
        for width in [1, 15, 16, 17, 31, 32, 33, 48, 64] {
            CALLS.store(0, Ordering::Relaxed);
            let padded_width = (width + 15) & !15;
            let samples = vec![128; padded_width];
            let planes = [&samples[..], &samples[..], &samples[..], &[]];
            let mut out = vec![0; width * 3];
            color_convert_ycbcr(
                &planes,
                width,
                padded_width,
                ColorSpace::RGB,
                converter,
                None,
                &mut out,
            );
            assert_eq!(CALLS.load(Ordering::Relaxed), width.div_ceil(16));
            assert!(out.iter().all(|&byte| byte == 42));
        }
    }
}
