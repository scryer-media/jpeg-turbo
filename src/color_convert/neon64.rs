/*
 * Copyright (c) 2025.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! Aarch64 color conversion routines
//! NEON is mandatory on aarch64.

#![cfg(target_arch = "aarch64")]
use super::neon_ycc::{load_consts, ycbcr_to_rgb_16_ptr, ycbcr_to_rgb_16_vecs};
use core::arch::aarch64::{
    int16x8_t, uint8x16x3_t, uint8x16x4_t, vaddq_s16, vdupq_n_s16, vdupq_n_u8, vshlq_n_s16,
    vst3q_u8, vst4q_u8,
};

#[inline(always)]
pub fn ycbcr_to_rgb_neon(
    y: &[i16; 16],
    cb: &[i16; 16],
    cr: &[i16; 16],
    out: &mut [u8],
    offset: &mut usize,
) {
    // check if we have enough space to write.
    let out: &mut [u8; 48] = out
        .get_mut(*offset..*offset + 48)
        .expect("Slice to small cannot write")
        .try_into()
        .unwrap();

    // SAFETY: `out` is a validated 48-byte destination, and `vst3q_u8` writes
    // exactly three interleaved 16-byte vectors.
    unsafe {
        let (r, g, b) = ycbcr_to_rgb_16_ptr(
            y.as_ptr(),
            cb.as_ptr(),
            cr.as_ptr(),
            vdupq_n_s16(128),
            load_consts(),
        );
        vst3q_u8(out.as_mut_ptr(), uint8x16x3_t(r, g, b));
    }
    *offset += 48;
}

#[inline(always)]
pub fn ycbcr_to_bgr_neon(
    y: &[i16; 16],
    cb: &[i16; 16],
    cr: &[i16; 16],
    out: &mut [u8],
    offset: &mut usize,
) {
    let out: &mut [u8; 48] = out
        .get_mut(*offset..*offset + 48)
        .expect("Slice to small cannot write")
        .try_into()
        .unwrap();

    // SAFETY: `out` is a validated 48-byte destination, and `vst3q_u8` writes
    // exactly three interleaved 16-byte vectors.
    unsafe {
        let (r, g, b) = ycbcr_to_rgb_16_ptr(
            y.as_ptr(),
            cb.as_ptr(),
            cr.as_ptr(),
            vdupq_n_s16(128),
            load_consts(),
        );
        vst3q_u8(out.as_mut_ptr(), uint8x16x3_t(b, g, r));
    }
    *offset += 48;
}

#[inline(always)]
pub fn ycbcr_to_rgba_neon(
    y: &[i16; 16],
    cb: &[i16; 16],
    cr: &[i16; 16],
    out: &mut [u8],
    offset: &mut usize,
) {
    // check if we have enough space to write.
    let out: &mut [u8; 64] = out
        .get_mut(*offset..*offset + 64)
        .expect("Slice to small cannot write")
        .try_into()
        .unwrap();

    // SAFETY: `out` is a validated 64-byte destination, and `vst4q_u8` writes
    // exactly four interleaved 16-byte vectors.
    unsafe {
        let (r, g, b) = ycbcr_to_rgb_16_ptr(
            y.as_ptr(),
            cb.as_ptr(),
            cr.as_ptr(),
            vdupq_n_s16(128),
            load_consts(),
        );
        vst4q_u8(out.as_mut_ptr(), uint8x16x4_t(r, g, b, vdupq_n_u8(255)));
    }
    *offset += 64;
}

#[inline(always)]
pub fn ycbcr_to_bgra_neon(
    y: &[i16; 16],
    cb: &[i16; 16],
    cr: &[i16; 16],
    out: &mut [u8],
    offset: &mut usize,
) {
    let out: &mut [u8; 64] = out
        .get_mut(*offset..*offset + 64)
        .expect("Slice to small cannot write")
        .try_into()
        .unwrap();

    // SAFETY: `out` is a validated 64-byte destination, and `vst4q_u8` writes
    // exactly four interleaved 16-byte vectors.
    unsafe {
        let (r, g, b) = ycbcr_to_rgb_16_ptr(
            y.as_ptr(),
            cb.as_ptr(),
            cr.as_ptr(),
            vdupq_n_s16(128),
            load_consts(),
        );
        vst4q_u8(out.as_mut_ptr(), uint8x16x4_t(b, g, r, vdupq_n_u8(255)));
    }
    *offset += 64;
}

/// Eight samples, each widened to 16 bits.
///
/// # Safety
/// `from` points to eight readable samples, and the CPU has NEON.
#[inline(always)]
unsafe fn load_wide(from: *const u8) -> int16x8_t {
    use core::arch::aarch64::{vld1_u8, vmovl_u8, vreinterpretq_s16_u16};
    // SAFETY: the caller gives eight readable samples, and has NEON.
    unsafe { vreinterpretq_s16_u16(vmovl_u8(vld1_u8(from))) }
}

/// Fused h1v2 (4:4:0) vertical chroma upsampling + YCbCr -> RGBA/BGRA/RGB/BGR
/// conversion for a pair of rows (`top` and `bot`), keeping upsampled Cb/Cr in
/// NEON registers without writing/rereading intermediate upsample buffers.
///
/// # Safety
/// Caller guarantees AArch64 NEON availability.
#[allow(clippy::too_many_arguments)]
pub unsafe fn ycbcr_h1v2_pair_neon<const CHANNELS: usize, const SWAP_RB: bool>(
    y_top: &[u8],
    y_bot: &[u8],
    cb_in: &[u8],
    cb_near: &[u8],
    cb_far: &[u8],
    cr_in: &[u8],
    cr_near: &[u8],
    cr_far: &[u8],
    out_top: &mut [u8],
    out_bot: Option<&mut [u8]>,
    width: usize,
) {
    use core::arch::aarch64::{vrshrq_n_s16, vshrq_n_s16};

    assert!(
        width >= 16
            && y_top.len() >= width
            && y_bot.len() >= width
            && cb_in.len() >= width
            && cb_near.len() >= width
            && cb_far.len() >= width
            && cr_in.len() >= width
            && cr_near.len() >= width
            && cr_far.len() >= width
            && out_top.len() / CHANNELS >= width
    );
    if let Some(ref bot) = out_bot {
        assert!(bot.len() / CHANNELS >= width);
    }

    let y_top_ptr = y_top.as_ptr();
    let y_bot_ptr = y_bot.as_ptr();
    let cb_in_ptr = cb_in.as_ptr();
    let cb_near_ptr = cb_near.as_ptr();
    let cb_far_ptr = cb_far.as_ptr();
    let cr_in_ptr = cr_in.as_ptr();
    let cr_near_ptr = cr_near.as_ptr();
    let cr_far_ptr = cr_far.as_ptr();
    let out_top_ptr = out_top.as_mut_ptr();
    let out_bot_ptr = out_bot.map(|b| b.as_mut_ptr());

    // SAFETY: the asserts above give every input row, and both outputs, room for `width`
    // pixels. Each step reads and writes sixteen pixels that start at most at `width -
    // 16`.
    unsafe {
        let cb_cr_bias = vdupq_n_s16(128);
        let consts = load_consts();
        let alpha = vdupq_n_u8(255);
        let v_one = vdupq_n_s16(1);

        macro_rules! process_16 {
            ($x:expr, $has_bot:expr) => {{
                let x = $x;
                let cb_i0 = load_wide(cb_in_ptr.add(x));
                let cb_i1 = load_wide(cb_in_ptr.add(x + 8));
                let cb_n0 = load_wide(cb_near_ptr.add(x));
                let cb_n1 = load_wide(cb_near_ptr.add(x + 8));
                let cb_3_0 = vaddq_s16(cb_i0, vshlq_n_s16::<1>(cb_i0));
                let cb_3_1 = vaddq_s16(cb_i1, vshlq_n_s16::<1>(cb_i1));
                let cb_t0 = vshrq_n_s16::<2>(vaddq_s16(vaddq_s16(cb_3_0, cb_n0), v_one));
                let cb_t1 = vshrq_n_s16::<2>(vaddq_s16(vaddq_s16(cb_3_1, cb_n1), v_one));

                let cr_i0 = load_wide(cr_in_ptr.add(x));
                let cr_i1 = load_wide(cr_in_ptr.add(x + 8));
                let cr_n0 = load_wide(cr_near_ptr.add(x));
                let cr_n1 = load_wide(cr_near_ptr.add(x + 8));
                let cr_3_0 = vaddq_s16(cr_i0, vshlq_n_s16::<1>(cr_i0));
                let cr_3_1 = vaddq_s16(cr_i1, vshlq_n_s16::<1>(cr_i1));
                let cr_t0 = vshrq_n_s16::<2>(vaddq_s16(vaddq_s16(cr_3_0, cr_n0), v_one));
                let cr_t1 = vshrq_n_s16::<2>(vaddq_s16(vaddq_s16(cr_3_1, cr_n1), v_one));

                let yt0 = load_wide(y_top_ptr.add(x));
                let yt1 = load_wide(y_top_ptr.add(x + 8));
                let (rt, gt, bt) =
                    ycbcr_to_rgb_16_vecs(yt0, yt1, cb_t0, cb_t1, cr_t0, cr_t1, cb_cr_bias, consts);
                if CHANNELS == 4 {
                    let out_vec = if SWAP_RB {
                        uint8x16x4_t(bt, gt, rt, alpha)
                    } else {
                        uint8x16x4_t(rt, gt, bt, alpha)
                    };
                    vst4q_u8(out_top_ptr.add(x * 4), out_vec);
                } else {
                    let out_vec = if SWAP_RB {
                        uint8x16x3_t(bt, gt, rt)
                    } else {
                        uint8x16x3_t(rt, gt, bt)
                    };
                    vst3q_u8(out_top_ptr.add(x * 3), out_vec);
                }

                if let Some(bot_ptr) = $has_bot {
                    let cb_f0 = load_wide(cb_far_ptr.add(x));
                    let cb_f1 = load_wide(cb_far_ptr.add(x + 8));
                    let cb_b0 = vrshrq_n_s16::<2>(vaddq_s16(cb_3_0, cb_f0));
                    let cb_b1 = vrshrq_n_s16::<2>(vaddq_s16(cb_3_1, cb_f1));

                    let cr_f0 = load_wide(cr_far_ptr.add(x));
                    let cr_f1 = load_wide(cr_far_ptr.add(x + 8));
                    let cr_b0 = vrshrq_n_s16::<2>(vaddq_s16(cr_3_0, cr_f0));
                    let cr_b1 = vrshrq_n_s16::<2>(vaddq_s16(cr_3_1, cr_f1));

                    let yb0 = load_wide(y_bot_ptr.add(x));
                    let yb1 = load_wide(y_bot_ptr.add(x + 8));
                    let (rb, gb, bb) = ycbcr_to_rgb_16_vecs(
                        yb0, yb1, cb_b0, cb_b1, cr_b0, cr_b1, cb_cr_bias, consts,
                    );
                    if CHANNELS == 4 {
                        let out_vec = if SWAP_RB {
                            uint8x16x4_t(bb, gb, rb, alpha)
                        } else {
                            uint8x16x4_t(rb, gb, bb, alpha)
                        };
                        vst4q_u8(bot_ptr.add(x * 4), out_vec);
                    } else {
                        let out_vec = if SWAP_RB {
                            uint8x16x3_t(bb, gb, rb)
                        } else {
                            uint8x16x3_t(rb, gb, bb)
                        };
                        vst3q_u8(bot_ptr.add(x * 3), out_vec);
                    }
                }
            }};
        }

        let mut x = 0usize;
        if let Some(bot_ptr) = out_bot_ptr {
            while x + 16 <= width {
                process_16!(x, Some(bot_ptr));
                x += 16;
            }
            if x < width {
                process_16!(width - 16, Some(bot_ptr));
            }
        } else {
            while x + 16 <= width {
                process_16!(x, Option::<*mut u8>::None);
                x += 16;
            }
            if x < width {
                process_16!(width - 16, Option::<*mut u8>::None);
            }
        }
    }
}

/// Fused h2v2 (4:2:0) HV fancy chroma upsampling + YCbCr -> RGBA/BGRA/RGB/BGR
/// conversion for a pair of rows (`top` and `bot`) when `width` is a multiple of 16
/// (`chroma_width = width / 2 >= 16`). Eliminates all intermediate scratch and
/// upsample_dest memory traffic for Cb and Cr.
///
/// # Safety
/// Caller guarantees AArch64 NEON availability.
#[allow(clippy::too_many_arguments)]
pub unsafe fn ycbcr_h2v2_pair_neon<const CHANNELS: usize, const SWAP_RB: bool>(
    y_top: &[u8],
    y_bot: &[u8],
    cb_in: &[u8],
    cb_near: &[u8],
    cb_far: &[u8],
    cr_in: &[u8],
    cr_near: &[u8],
    cr_far: &[u8],
    out_top: &mut [u8],
    out_bot: Option<&mut [u8]>,
    width: usize,
) {
    use core::arch::aarch64::{vdupq_laneq_s16, vextq_s16, vshrq_n_s16, vzip1q_s16, vzip2q_s16};

    let chroma_w = width / 2;
    assert!(
        width >= 32
            && width.is_multiple_of(16)
            && y_top.len() >= width
            && y_bot.len() >= width
            && cb_in.len() >= chroma_w
            && cb_near.len() >= chroma_w
            && cb_far.len() >= chroma_w
            && cr_in.len() >= chroma_w
            && cr_near.len() >= chroma_w
            && cr_far.len() >= chroma_w
            && out_top.len() / CHANNELS >= width
    );
    if let Some(ref bot) = out_bot {
        assert!(bot.len() / CHANNELS >= width);
    }

    let y_top_ptr = y_top.as_ptr();
    let y_bot_ptr = y_bot.as_ptr();
    let cb_in_ptr = cb_in.as_ptr();
    let cb_near_ptr = cb_near.as_ptr();
    let cb_far_ptr = cb_far.as_ptr();
    let cr_in_ptr = cr_in.as_ptr();
    let cr_near_ptr = cr_near.as_ptr();
    let cr_far_ptr = cr_far.as_ptr();
    let out_top_ptr = out_top.as_mut_ptr();
    let out_bot_ptr = out_bot.map(|b| b.as_mut_ptr());

    // SAFETY: the asserts above give every input row, and both outputs, room for `width`
    // pixels. Each step reads and writes sixteen pixels that start at most at `width -
    // 16`. A chroma row holds half as many samples, and is read within its length.
    unsafe {
        let cb_cr_bias = vdupq_n_s16(128);
        let consts = load_consts();
        let alpha = vdupq_n_u8(255);
        let v_even = vdupq_n_s16(8);
        let v_odd = vdupq_n_s16(7);

        #[inline(always)]
        unsafe fn load_vert(
            in_p: *const u8,
            near_p: *const u8,
            far_p: *const u8,
        ) -> (int16x8_t, int16x8_t) {
            // SAFETY: the caller gives three pointers with eight readable samples each,
            // and has NEON.
            unsafe {
                let v = load_wide(in_p);
                let n = load_wide(near_p);
                let f = load_wide(far_p);
                let c = vaddq_s16(v, vshlq_n_s16::<1>(v));
                (vaddq_s16(c, n), vaddq_s16(c, f))
            }
        }

        #[inline(always)]
        unsafe fn horiz_pair(
            prev: int16x8_t,
            cur: int16x8_t,
            next: int16x8_t,
            v_even: int16x8_t,
            v_odd: int16x8_t,
        ) -> (int16x8_t, int16x8_t) {
            // SAFETY: arithmetic on registers alone; the caller has NEON.
            unsafe {
                let p = vextq_s16::<7>(prev, cur);
                let n = vextq_s16::<1>(cur, next);
                let common = vaddq_s16(cur, vshlq_n_s16::<1>(cur));
                let even = vshrq_n_s16::<4>(vaddq_s16(vaddq_s16(common, p), v_even));
                let odd = vshrq_n_s16::<4>(vaddq_s16(vaddq_s16(common, n), v_odd));
                (vzip1q_s16(even, odd), vzip2q_s16(even, odd))
            }
        }

        macro_rules! emit_16 {
            ($x:expr, $cb_tp:expr, $cb_tc:expr, $cb_tn:expr, $cb_bp:expr, $cb_bc:expr, $cb_bn:expr,
             $cr_tp:expr, $cr_tc:expr, $cr_tn:expr, $cr_bp:expr, $cr_bc:expr, $cr_bn:expr, $bot_opt:expr) => {{
                let x = $x;
                let (cbt0, cbt1) = horiz_pair($cb_tp, $cb_tc, $cb_tn, v_even, v_odd);
                let (crt0, crt1) = horiz_pair($cr_tp, $cr_tc, $cr_tn, v_even, v_odd);
                let yt0 = load_wide(y_top_ptr.add(x));
                let yt1 = load_wide(y_top_ptr.add(x + 8));
                let (rt, gt, bt) =
                    ycbcr_to_rgb_16_vecs(yt0, yt1, cbt0, cbt1, crt0, crt1, cb_cr_bias, consts);
                if CHANNELS == 4 {
                    let out_vec = if SWAP_RB {
                        uint8x16x4_t(bt, gt, rt, alpha)
                    } else {
                        uint8x16x4_t(rt, gt, bt, alpha)
                    };
                    vst4q_u8(out_top_ptr.add(x * 4), out_vec);
                } else {
                    let out_vec = if SWAP_RB {
                        uint8x16x3_t(bt, gt, rt)
                    } else {
                        uint8x16x3_t(rt, gt, bt)
                    };
                    vst3q_u8(out_top_ptr.add(x * 3), out_vec);
                }

                if let Some(bot_ptr) = $bot_opt {
                    let (cbb0, cbb1) = horiz_pair($cb_bp, $cb_bc, $cb_bn, v_even, v_odd);
                    let (crb0, crb1) = horiz_pair($cr_bp, $cr_bc, $cr_bn, v_even, v_odd);
                    let yb0 = load_wide(y_bot_ptr.add(x));
                    let yb1 = load_wide(y_bot_ptr.add(x + 8));
                    let (rb, gb, bb) =
                        ycbcr_to_rgb_16_vecs(yb0, yb1, cbb0, cbb1, crb0, crb1, cb_cr_bias, consts);
                    if CHANNELS == 4 {
                        let out_vec = if SWAP_RB {
                            uint8x16x4_t(bb, gb, rb, alpha)
                        } else {
                            uint8x16x4_t(rb, gb, bb, alpha)
                        };
                        vst4q_u8(bot_ptr.add(x * 4), out_vec);
                    } else {
                        let out_vec = if SWAP_RB {
                            uint8x16x3_t(bb, gb, rb)
                        } else {
                            uint8x16x3_t(rb, gb, bb)
                        };
                        vst3q_u8(bot_ptr.add(x * 3), out_vec);
                    }
                }
            }};
        }

        macro_rules! run_row {
            ($bot_opt:expr) => {{
                let (mut cb_tc, mut cb_bc) = load_vert(cb_in_ptr, cb_near_ptr, cb_far_ptr);
                let (mut cr_tc, mut cr_bc) = load_vert(cr_in_ptr, cr_near_ptr, cr_far_ptr);
                let mut cb_tp = vdupq_laneq_s16::<0>(cb_tc);
                let mut cb_bp = vdupq_laneq_s16::<0>(cb_bc);
                let mut cr_tp = vdupq_laneq_s16::<0>(cr_tc);
                let mut cr_bp = vdupq_laneq_s16::<0>(cr_bc);

                let mut c = 0usize;
                while c + 16 <= chroma_w {
                    let (cb_tn, cb_bn) = load_vert(
                        cb_in_ptr.add(c + 8),
                        cb_near_ptr.add(c + 8),
                        cb_far_ptr.add(c + 8),
                    );
                    let (cr_tn, cr_bn) = load_vert(
                        cr_in_ptr.add(c + 8),
                        cr_near_ptr.add(c + 8),
                        cr_far_ptr.add(c + 8),
                    );
                    emit_16!(
                        c * 2,
                        cb_tp,
                        cb_tc,
                        cb_tn,
                        cb_bp,
                        cb_bc,
                        cb_bn,
                        cr_tp,
                        cr_tc,
                        cr_tn,
                        cr_bp,
                        cr_bc,
                        cr_bn,
                        $bot_opt
                    );
                    cb_tp = cb_tc;
                    cb_bp = cb_bc;
                    cb_tc = cb_tn;
                    cb_bc = cb_bn;
                    cr_tp = cr_tc;
                    cr_bp = cr_bc;
                    cr_tc = cr_tn;
                    cr_bc = cr_bn;
                    c += 8;
                }
                // Final 8 chroma samples (replicate lane 7 for right edge)
                let cb_tn = vdupq_laneq_s16::<7>(cb_tc);
                let cb_bn = vdupq_laneq_s16::<7>(cb_bc);
                let cr_tn = vdupq_laneq_s16::<7>(cr_tc);
                let cr_bn = vdupq_laneq_s16::<7>(cr_bc);
                emit_16!(
                    c * 2,
                    cb_tp,
                    cb_tc,
                    cb_tn,
                    cb_bp,
                    cb_bc,
                    cb_bn,
                    cr_tp,
                    cr_tc,
                    cr_tn,
                    cr_bp,
                    cr_bc,
                    cr_bn,
                    $bot_opt
                );
            }};
        }

        if let Some(bot_ptr) = out_bot_ptr {
            run_row!(Some(bot_ptr));
        } else {
            run_row!(Option::<*mut u8>::None);
        }
    }
}

/// Convert a row of at least 16 pixels to RGB or BGR, overlapping the final vector for a tail.
///
/// # Safety
/// The caller must ensure AArch64 NEON is available and input samples are in `0..=255`.
pub unsafe fn ycbcr_to_rgb_row_neon<const BGR: bool>(
    y_row: &[i16],
    cb_row: &[i16],
    cr_row: &[i16],
    out_row: &mut [u8],
    width: usize,
) {
    assert!(
        width >= 16
            && y_row.len() >= width
            && cb_row.len() >= width
            && cr_row.len() >= width
            && out_row.len() / 3 >= width
    );
    let y_ptr = y_row.as_ptr();
    let cb_ptr = cb_row.as_ptr();
    let cr_ptr = cr_row.as_ptr();
    let out_ptr = out_row.as_mut_ptr();

    // SAFETY: the assert above gives the three rows `width` samples and the output `width`
    // pixels, and `width` is at least 16. Each step reads and writes sixteen pixels that
    // start at most at `width - 16`.
    unsafe {
        let cb_cr_bias = vdupq_n_s16(128);
        let consts = load_consts();
        let mut x = 0usize;
        while x + 16 <= width {
            let (r, g, b) = ycbcr_to_rgb_16_ptr(
                y_ptr.add(x),
                cb_ptr.add(x),
                cr_ptr.add(x),
                cb_cr_bias,
                consts,
            );
            let out_vec = if BGR {
                uint8x16x3_t(b, g, r)
            } else {
                uint8x16x3_t(r, g, b)
            };
            vst3q_u8(out_ptr.add(x * 3), out_vec);
            x += 16;
        }
        if x < width {
            let last = width - 16;
            let (r, g, b) = ycbcr_to_rgb_16_ptr(
                y_ptr.add(last),
                cb_ptr.add(last),
                cr_ptr.add(last),
                cb_cr_bias,
                consts,
            );
            let out_vec = if BGR {
                uint8x16x3_t(b, g, r)
            } else {
                uint8x16x3_t(r, g, b)
            };
            vst3q_u8(out_ptr.add(last * 3), out_vec);
        }
    }
}

/// Convert a row of at least 16 pixels to RGBA or BGRA, overlapping the final vector for a tail.
///
/// # Safety
/// The caller must ensure AArch64 NEON is available and input samples are in `0..=255`.
pub unsafe fn ycbcr_to_rgba_row_neon<const BGRA: bool>(
    y_row: &[i16],
    cb_row: &[i16],
    cr_row: &[i16],
    out_row: &mut [u8],
    width: usize,
) {
    assert!(
        width >= 16
            && y_row.len() >= width
            && cb_row.len() >= width
            && cr_row.len() >= width
            && out_row.len() / 4 >= width
    );
    let y_ptr = y_row.as_ptr();
    let cb_ptr = cb_row.as_ptr();
    let cr_ptr = cr_row.as_ptr();
    let out_ptr = out_row.as_mut_ptr();

    // SAFETY: the assert above gives the three rows `width` samples and the output `width`
    // pixels, and `width` is at least 16. Each step reads and writes sixteen pixels that
    // start at most at `width - 16`.
    unsafe {
        let cb_cr_bias = vdupq_n_s16(128);
        let consts = load_consts();
        let alpha = vdupq_n_u8(255);
        let mut x = 0usize;
        while x + 16 <= width {
            let (r, g, b) = ycbcr_to_rgb_16_ptr(
                y_ptr.add(x),
                cb_ptr.add(x),
                cr_ptr.add(x),
                cb_cr_bias,
                consts,
            );
            let out_vec = if BGRA {
                uint8x16x4_t(b, g, r, alpha)
            } else {
                uint8x16x4_t(r, g, b, alpha)
            };
            vst4q_u8(out_ptr.add(x * 4), out_vec);
            x += 16;
        }
        if x < width {
            let last = width - 16;
            let (r, g, b) = ycbcr_to_rgb_16_ptr(
                y_ptr.add(last),
                cb_ptr.add(last),
                cr_ptr.add(last),
                cb_cr_bias,
                consts,
            );
            let out_vec = if BGRA {
                uint8x16x4_t(b, g, r, alpha)
            } else {
                uint8x16x4_t(r, g, b, alpha)
            };
            vst4q_u8(out_ptr.add(last * 4), out_vec);
        }
    }
}
