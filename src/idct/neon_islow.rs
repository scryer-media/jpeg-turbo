/*
 * The passes of the accurate integer inverse DCT, in NEON.
 *
 * Altered from simd/arm/jidctint-neon.c of libjpeg-turbo, commit
 * a09e1684e478. Changes: in Rust; the output is 16 bits a sample; the
 * constants are paired differently; the sparse passes cover four rows of
 * coefficients.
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

use super::{CONST_BITS, PASS1_SHIFT};

// Sparse 4x4 constants:
// SC0: [4433, -10704, 10703, 9633, 2260, -6436, -11363, 6437]
// SC1: [-11362, 2261, -2259, 11363, 0, 0, 0, 0]
// Factored 8x8 constants (12 odd muls instead of 16):
// FC0: [4433, -10704, 10703, 9633, -6436, 6437, -7373, -20995]
// FC1: [-4927, 4926, -4176, 4177, 0, 0, 0, 0]
#[repr(align(16))]
struct AlignedConsts([i16; 16]);

static SPARSE_CONSTS: AlignedConsts = AlignedConsts([
    4433, -10704, 10703, 9633, 2260, -6436, -11363, 6437, -11362, 2261, -2259, 11363, 0, 0, 0, 0,
]);

static FULL_CONSTS: AlignedConsts = AlignedConsts([
    4433, -10704, 10703, 9633, -6436, 6437, -7373, -20995, -4927, 4926, -4176, 4177, 0, 0, 0, 0,
]);

#[inline(always)]
pub(super) unsafe fn load_sparse_consts() -> (int16x8_t, int16x8_t) {
    // SAFETY: the table holds sixteen numbers, which are the two loads.
    unsafe {
        let ptr = core::hint::black_box(SPARSE_CONSTS.0.as_ptr());
        (vld1q_s16(ptr), vld1q_s16(ptr.add(8)))
    }
}

#[inline(always)]
pub(super) unsafe fn load_full_consts() -> (int16x8_t, int16x8_t) {
    // SAFETY: the table holds sixteen numbers, which are the two loads.
    unsafe {
        let ptr = core::hint::black_box(FULL_CONSTS.0.as_ptr());
        (vld1q_s16(ptr), vld1q_s16(ptr.add(8)))
    }
}

/// Factored 12-mul 1D IDCT Pass 1 on 4 columns (rows 0..7 in i16), narrowing directly
/// via vrshrn_n_s32::<11> to 8 int16x4_t outputs.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn idct_pass1_4_factored(
    r0: int16x4_t,
    r1: int16x4_t,
    r2: int16x4_t,
    r3: int16x4_t,
    r4: int16x4_t,
    r5: int16x4_t,
    r6: int16x4_t,
    r7: int16x4_t,
    c0: int16x8_t,
    c1: int16x8_t,
) -> [int16x4_t; 8] {
    // SAFETY: arithmetic on registers alone; the caller has NEON.
    unsafe {
        let even_t2 = vmlal_laneq_s16::<1>(vmull_laneq_s16::<0>(r2, c0), r6, c0);
        let even_t3 = vmlal_laneq_s16::<0>(vmull_laneq_s16::<2>(r2, c0), r6, c0);

        let t0_r = vshlq_n_s32::<CONST_BITS>(vaddl_s16(r0, r4));
        let t1_r = vshlq_n_s32::<CONST_BITS>(vsubl_s16(r0, r4));

        let x0 = vaddq_s32(t0_r, even_t3);
        let x3 = vsubq_s32(t0_r, even_t3);
        let x1 = vaddq_s32(t1_r, even_t2);
        let x2 = vsubq_s32(t1_r, even_t2);

        let z3 = vadd_s16(r7, r3);
        let z4 = vadd_s16(r5, r1);
        let z3_32 = vmlal_laneq_s16::<3>(vmull_laneq_s16::<4>(z3, c0), z4, c0);
        let z4_32 = vmlal_laneq_s16::<5>(vmull_laneq_s16::<3>(z3, c0), z4, c0);

        let t0 = vmlal_laneq_s16::<6>(vmlal_laneq_s16::<0>(z3_32, r7, c1), r1, c0);
        let t3 = vmlal_laneq_s16::<1>(vmlal_laneq_s16::<6>(z4_32, r7, c0), r1, c1);
        let t1 = vmlal_laneq_s16::<7>(vmlal_laneq_s16::<2>(z4_32, r5, c1), r3, c0);
        let t2 = vmlal_laneq_s16::<3>(vmlal_laneq_s16::<7>(z3_32, r5, c0), r3, c1);

        [
            vrshrn_n_s32::<PASS1_SHIFT>(vaddq_s32(x0, t3)),
            vrshrn_n_s32::<PASS1_SHIFT>(vaddq_s32(x1, t2)),
            vrshrn_n_s32::<PASS1_SHIFT>(vaddq_s32(x2, t1)),
            vrshrn_n_s32::<PASS1_SHIFT>(vaddq_s32(x3, t0)),
            vrshrn_n_s32::<PASS1_SHIFT>(vsubq_s32(x3, t0)),
            vrshrn_n_s32::<PASS1_SHIFT>(vsubq_s32(x2, t1)),
            vrshrn_n_s32::<PASS1_SHIFT>(vsubq_s32(x1, t2)),
            vrshrn_n_s32::<PASS1_SHIFT>(vsubq_s32(x0, t3)),
        ]
    }
}

/// Store 4 output rows (rows 0..3 or 4..7) from 8 column sums (x0±t3, x1±t2, x2±t1, x3±t0)
/// using libjpeg-turbo's exact vaddhn/vsubhn + vqrshrn_n_s16::<2> + 128 + 8-bit transpose.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn descale_transpose_store_4rows(
    x0: int32x4_t,
    x1: int32x4_t,
    x2: int32x4_t,
    x3: int32x4_t,
    t0: int32x4_t,
    t1: int32x4_t,
    t2: int32x4_t,
    t3: int32x4_t,
    out_ptr: *mut i16,
    stride: usize,
) {
    // SAFETY: the caller gives a pointer that four rows of eight samples, `stride` apart,
    // can be written through, and has NEON.
    unsafe {
        let cols_02 = vcombine_s16(vaddhn_s32(x0, t3), vaddhn_s32(x2, t1));
        let cols_13 = vcombine_s16(vaddhn_s32(x1, t2), vaddhn_s32(x3, t0));
        let cols_46 = vcombine_s16(vsubhn_s32(x3, t0), vsubhn_s32(x1, t2));
        let cols_57 = vcombine_s16(vsubhn_s32(x2, t1), vsubhn_s32(x0, t3));

        let v_128 = vdup_n_u8(128);
        let u_02 = vadd_u8(vreinterpret_u8_s8(vqrshrn_n_s16::<2>(cols_02)), v_128);
        let u_13 = vadd_u8(vreinterpret_u8_s8(vqrshrn_n_s16::<2>(cols_13)), v_128);
        let u_46 = vadd_u8(vreinterpret_u8_s8(vqrshrn_n_s16::<2>(cols_46)), v_128);
        let u_57 = vadd_u8(vreinterpret_u8_s8(vqrshrn_n_s16::<2>(cols_57)), v_128);

        let z0 = vreinterpret_u16_u8(vzip1_u8(u_02, u_13));
        let z1 = vreinterpret_u16_u8(vzip2_u8(u_02, u_13));
        let z2 = vreinterpret_u16_u8(vzip1_u8(u_46, u_57));
        let z3 = vreinterpret_u16_u8(vzip2_u8(u_46, u_57));

        let w0 = vreinterpret_u32_u16(vzip1_u16(z0, z1));
        let w1 = vreinterpret_u32_u16(vzip2_u16(z0, z1));
        let w2 = vreinterpret_u32_u16(vzip1_u16(z2, z3));
        let w3 = vreinterpret_u32_u16(vzip2_u16(z2, z3));

        let row0 = vreinterpret_u8_u32(vzip1_u32(w0, w2));
        let row1 = vreinterpret_u8_u32(vzip2_u32(w0, w2));
        let row2 = vreinterpret_u8_u32(vzip1_u32(w1, w3));
        let row3 = vreinterpret_u8_u32(vzip2_u32(w1, w3));

        vst1q_u16(out_ptr.cast(), vmovl_u8(row0));
        vst1q_u16(out_ptr.add(stride).cast(), vmovl_u8(row1));
        vst1q_u16(out_ptr.add(2 * stride).cast(), vmovl_u8(row2));
        vst1q_u16(out_ptr.add(3 * stride).cast(), vmovl_u8(row3));
    }
}

/// Factored 12-mul 1D IDCT Pass 2 on 4 rows, writing directly to out_ptr[0..4*stride].
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn idct_pass2_4_factored_store(
    r0: int16x4_t,
    r1: int16x4_t,
    r2: int16x4_t,
    r3: int16x4_t,
    r4: int16x4_t,
    r5: int16x4_t,
    r6: int16x4_t,
    r7: int16x4_t,
    c0: int16x8_t,
    c1: int16x8_t,
    out_ptr: *mut i16,
    stride: usize,
) {
    // SAFETY: arithmetic on registers; the pointer is passed on under the terms it came
    // with.
    unsafe {
        let even_t2 = vmlal_laneq_s16::<1>(vmull_laneq_s16::<0>(r2, c0), r6, c0);
        let even_t3 = vmlal_laneq_s16::<0>(vmull_laneq_s16::<2>(r2, c0), r6, c0);

        let t0_r = vshlq_n_s32::<CONST_BITS>(vaddl_s16(r0, r4));
        let t1_r = vshlq_n_s32::<CONST_BITS>(vsubl_s16(r0, r4));

        let x0 = vaddq_s32(t0_r, even_t3);
        let x3 = vsubq_s32(t0_r, even_t3);
        let x1 = vaddq_s32(t1_r, even_t2);
        let x2 = vsubq_s32(t1_r, even_t2);

        let z3 = vadd_s16(r7, r3);
        let z4 = vadd_s16(r5, r1);
        let z3_32 = vmlal_laneq_s16::<3>(vmull_laneq_s16::<4>(z3, c0), z4, c0);
        let z4_32 = vmlal_laneq_s16::<5>(vmull_laneq_s16::<3>(z3, c0), z4, c0);

        let t0 = vmlal_laneq_s16::<6>(vmlal_laneq_s16::<0>(z3_32, r7, c1), r1, c0);
        let t3 = vmlal_laneq_s16::<1>(vmlal_laneq_s16::<6>(z4_32, r7, c0), r1, c1);
        let t1 = vmlal_laneq_s16::<7>(vmlal_laneq_s16::<2>(z4_32, r5, c1), r3, c0);
        let t2 = vmlal_laneq_s16::<3>(vmlal_laneq_s16::<7>(z3_32, r5, c0), r3, c1);

        descale_transpose_store_4rows(x0, x1, x2, x3, t0, t1, t2, t3, out_ptr, stride);
    }
}

/// Sparse 1D IDCT Pass 1 on 4 columns where r4..r7 == 0, with fused vrshrn_n_s32::<11>.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn idct_pass1_4_sparse_s16(
    r0: int16x4_t,
    r1: int16x4_t,
    r2: int16x4_t,
    r3: int16x4_t,
    c0: int16x8_t,
    c1: int16x8_t,
) -> [int16x4_t; 8] {
    // SAFETY: arithmetic on registers alone; the caller has NEON.
    unsafe {
        let even_t2 = vmull_laneq_s16::<0>(r2, c0);
        let even_t3 = vmull_laneq_s16::<2>(r2, c0);
        let t0_r = vshll_n_s16::<CONST_BITS>(r0);

        let x0 = vaddq_s32(t0_r, even_t3);
        let x3 = vsubq_s32(t0_r, even_t3);
        let x1 = vaddq_s32(t0_r, even_t2);
        let x2 = vsubq_s32(t0_r, even_t2);

        let t0 = vmlal_laneq_s16::<5>(vmull_laneq_s16::<4>(r1, c0), r3, c0);
        let t1 = vmlal_laneq_s16::<0>(vmull_laneq_s16::<7>(r1, c0), r3, c1);
        let t2 = vmlal_laneq_s16::<2>(vmull_laneq_s16::<3>(r1, c0), r3, c1);
        let t3 = vmlal_laneq_s16::<3>(vmull_laneq_s16::<3>(r1, c1), r3, c0);

        [
            vrshrn_n_s32::<PASS1_SHIFT>(vaddq_s32(x0, t3)),
            vrshrn_n_s32::<PASS1_SHIFT>(vaddq_s32(x1, t2)),
            vrshrn_n_s32::<PASS1_SHIFT>(vaddq_s32(x2, t1)),
            vrshrn_n_s32::<PASS1_SHIFT>(vaddq_s32(x3, t0)),
            vrshrn_n_s32::<PASS1_SHIFT>(vsubq_s32(x3, t0)),
            vrshrn_n_s32::<PASS1_SHIFT>(vsubq_s32(x2, t1)),
            vrshrn_n_s32::<PASS1_SHIFT>(vsubq_s32(x1, t2)),
            vrshrn_n_s32::<PASS1_SHIFT>(vsubq_s32(x0, t3)),
        ]
    }
}

/// Sparse 1D IDCT Pass 2 on 4 rows where r4..r7 == 0, writing directly to out_ptr[0..4*stride].
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn idct_pass2_4_sparse_store(
    r0: int16x4_t,
    r1: int16x4_t,
    r2: int16x4_t,
    r3: int16x4_t,
    c0: int16x8_t,
    c1: int16x8_t,
    out_ptr: *mut i16,
    stride: usize,
) {
    // SAFETY: arithmetic on registers; the pointer is passed on under the terms it came
    // with.
    unsafe {
        let even_t2 = vmull_laneq_s16::<0>(r2, c0);
        let even_t3 = vmull_laneq_s16::<2>(r2, c0);
        let t0_r = vshll_n_s16::<CONST_BITS>(r0);

        let x0 = vaddq_s32(t0_r, even_t3);
        let x3 = vsubq_s32(t0_r, even_t3);
        let x1 = vaddq_s32(t0_r, even_t2);
        let x2 = vsubq_s32(t0_r, even_t2);

        let t0 = vmlal_laneq_s16::<5>(vmull_laneq_s16::<4>(r1, c0), r3, c0);
        let t1 = vmlal_laneq_s16::<0>(vmull_laneq_s16::<7>(r1, c0), r3, c1);
        let t2 = vmlal_laneq_s16::<2>(vmull_laneq_s16::<3>(r1, c0), r3, c1);
        let t3 = vmlal_laneq_s16::<3>(vmull_laneq_s16::<3>(r1, c1), r3, c0);

        descale_transpose_store_4rows(x0, x1, x2, x3, t0, t1, t2, t3, out_ptr, stride);
    }
}
