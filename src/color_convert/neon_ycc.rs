/*
 * YCbCr to RGB for sixteen pixels, in NEON.
 *
 * Altered from simd/arm/jdcolor-neon.c and simd/arm/jdcolext-neon.c of
 * libjpeg-turbo, commit a09e1684e478. Changes: in Rust; the input is 16 bits a
 * sample; the green terms are added rather than subtracted.
 *
 * Copyright (C) 2020, Arm Limited.
 * Copyright (C) 2020, 2024-2025, D. R. Commander.
 *
 * This software is provided 'as-is', without any express or implied
 * warranty.  In no event will the authors be held liable for any damages
 * arising from the use of this software.
 *
 * Permission is granted to anyone to use this software for any purpose,
 * including commercial applications, and to alter it and redistribute it
 * freely, subject to the following restrictions:
 *
 * 1. The origin of this software must not be misrepresented; you must not
 *    claim that you wrote the original software. If you use this software
 *    in a product, an acknowledgment in the product documentation would be
 *    appreciated but is not required.
 * 2. Altered source versions must be plainly marked as such, and must not be
 *    misrepresented as being the original software.
 * 3. This notice may not be removed or altered from any source distribution.
 */

#![cfg(target_arch = "aarch64")]

use core::arch::aarch64::*;

// Match native 16-bit fixed-point YCbCr -> RGB conversion bit-for-bit:
//   R = Y + (( 91881 * (Cr - 128) + 32768) >> 16)
//   G = Y + ((-46802 * (Cr - 128) - 22554 * (Cb - 128) + 32768) >> 16)
//   B = Y + ((116130 * (Cb - 128) + 32768) >> 16)
// For all Cb, Cr in 0..=255 (Cb - 128, Cr - 128 in -128..=127):
//   -46802 = 2 * -23401, -22554 = 2 * -11277, 32768 = 2 * 16384 -> exact vrshrn_n_s32::<15>
//   vqrdmulhq_s16(2 * (Cr - 128), 22971) = (91884 * (Cr - 128) + 32768) >> 16 == exact R - Y
//   vqrdmulhq_s16(2 * (Cb - 128), 29033) = (116132 * (Cb - 128) + 32768) >> 16 == exact B - Y
const C_G_CB: i16 = -11_277;
const C_G_CR: i16 = -23_401;
const C_R_CR: i16 = 22_971;
const C_B_CB: i16 = 29_033;

const CONSTS_LO: u64 = u64::from_ne_bytes([
    C_G_CB.to_ne_bytes()[0],
    C_G_CB.to_ne_bytes()[1],
    C_G_CR.to_ne_bytes()[0],
    C_G_CR.to_ne_bytes()[1],
    C_R_CR.to_ne_bytes()[0],
    C_R_CR.to_ne_bytes()[1],
    C_B_CB.to_ne_bytes()[0],
    C_B_CB.to_ne_bytes()[1],
]);

#[inline(always)]
pub(super) unsafe fn load_consts() -> int16x8_t {
    // SAFETY: arithmetic on registers alone; the caller has NEON.
    unsafe { vcombine_s16(vcreate_s16(CONSTS_LO), vcreate_s16(0)) }
}

#[inline(always)]
pub(super) unsafe fn ycbcr_to_rgb_16_ptr(
    y: *const i16,
    cb: *const i16,
    cr: *const i16,
    cb_cr_bias: int16x8_t,
    consts: int16x8_t,
) -> (uint8x16_t, uint8x16_t, uint8x16_t) {
    // SAFETY: Caller guarantees at least 16 readable i16 elements at y, cb, cr
    // and AArch64 NEON availability.
    unsafe {
        let y0 = vld1q_s16(y);
        let y1 = vld1q_s16(y.add(8));

        let cb0 = vsubq_s16(vld1q_s16(cb), cb_cr_bias);
        let cb1 = vsubq_s16(vld1q_s16(cb.add(8)), cb_cr_bias);

        let cr0 = vsubq_s16(vld1q_s16(cr), cb_cr_bias);
        let cr1 = vsubq_s16(vld1q_s16(cr.add(8)), cb_cr_bias);

        let g0_lo = vmlal_laneq_s16::<1>(
            vmull_laneq_s16::<0>(vget_low_s16(cb0), consts),
            vget_low_s16(cr0),
            consts,
        );
        let g0_hi = vmlal_high_laneq_s16::<1>(vmull_high_laneq_s16::<0>(cb0, consts), cr0, consts);
        let g1_lo = vmlal_laneq_s16::<1>(
            vmull_laneq_s16::<0>(vget_low_s16(cb1), consts),
            vget_low_s16(cr1),
            consts,
        );
        let g1_hi = vmlal_high_laneq_s16::<1>(vmull_high_laneq_s16::<0>(cb1, consts), cr1, consts);

        let g_sub_y0 = vrshrn_high_n_s32::<15>(vrshrn_n_s32::<15>(g0_lo), g0_hi);
        let g_sub_y1 = vrshrn_high_n_s32::<15>(vrshrn_n_s32::<15>(g1_lo), g1_hi);

        let r_sub_y0 = vqrdmulhq_laneq_s16::<2>(vshlq_n_s16::<1>(cr0), consts);
        let r_sub_y1 = vqrdmulhq_laneq_s16::<2>(vshlq_n_s16::<1>(cr1), consts);

        let b_sub_y0 = vqrdmulhq_laneq_s16::<3>(vshlq_n_s16::<1>(cb0), consts);
        let b_sub_y1 = vqrdmulhq_laneq_s16::<3>(vshlq_n_s16::<1>(cb1), consts);

        let r0 = vaddq_s16(y0, r_sub_y0);
        let r1 = vaddq_s16(y1, r_sub_y1);
        let g0 = vaddq_s16(y0, g_sub_y0);
        let g1 = vaddq_s16(y1, g_sub_y1);
        let b0 = vaddq_s16(y0, b_sub_y0);
        let b1 = vaddq_s16(y1, b_sub_y1);

        let r = vqmovun_high_s16(vqmovun_s16(r0), r1);
        let g = vqmovun_high_s16(vqmovun_s16(g0), g1);
        let b = vqmovun_high_s16(vqmovun_s16(b0), b1);

        (r, g, b)
    }
}

#[inline(always)]
pub(super) unsafe fn ycbcr_to_rgb_16_vecs(
    y0: int16x8_t,
    y1: int16x8_t,
    cb0: int16x8_t,
    cb1: int16x8_t,
    cr0: int16x8_t,
    cr1: int16x8_t,
    cb_cr_bias: int16x8_t,
    consts: int16x8_t,
) -> (uint8x16_t, uint8x16_t, uint8x16_t) {
    // SAFETY: arithmetic on registers alone; the caller has NEON.
    unsafe {
        let cb0 = vsubq_s16(cb0, cb_cr_bias);
        let cb1 = vsubq_s16(cb1, cb_cr_bias);
        let cr0 = vsubq_s16(cr0, cb_cr_bias);
        let cr1 = vsubq_s16(cr1, cb_cr_bias);

        let g0_lo = vmlal_laneq_s16::<1>(
            vmull_laneq_s16::<0>(vget_low_s16(cb0), consts),
            vget_low_s16(cr0),
            consts,
        );
        let g0_hi = vmlal_high_laneq_s16::<1>(vmull_high_laneq_s16::<0>(cb0, consts), cr0, consts);
        let g1_lo = vmlal_laneq_s16::<1>(
            vmull_laneq_s16::<0>(vget_low_s16(cb1), consts),
            vget_low_s16(cr1),
            consts,
        );
        let g1_hi = vmlal_high_laneq_s16::<1>(vmull_high_laneq_s16::<0>(cb1, consts), cr1, consts);

        let g_sub_y0 = vrshrn_high_n_s32::<15>(vrshrn_n_s32::<15>(g0_lo), g0_hi);
        let g_sub_y1 = vrshrn_high_n_s32::<15>(vrshrn_n_s32::<15>(g1_lo), g1_hi);

        let r_sub_y0 = vqrdmulhq_laneq_s16::<2>(vshlq_n_s16::<1>(cr0), consts);
        let r_sub_y1 = vqrdmulhq_laneq_s16::<2>(vshlq_n_s16::<1>(cr1), consts);

        let b_sub_y0 = vqrdmulhq_laneq_s16::<3>(vshlq_n_s16::<1>(cb0), consts);
        let b_sub_y1 = vqrdmulhq_laneq_s16::<3>(vshlq_n_s16::<1>(cb1), consts);

        let r0 = vaddq_s16(y0, r_sub_y0);
        let r1 = vaddq_s16(y1, r_sub_y1);
        let g0 = vaddq_s16(y0, g_sub_y0);
        let g1 = vaddq_s16(y1, g_sub_y1);
        let b0 = vaddq_s16(y0, b_sub_y0);
        let b1 = vaddq_s16(y1, b_sub_y1);

        let r = vqmovun_high_s16(vqmovun_s16(r0), r1);
        let g = vqmovun_high_s16(vqmovun_s16(g0), g1);
        let b = vqmovun_high_s16(vqmovun_s16(b0), b1);

        (r, g, b)
    }
}
