//! Transforms and conversions with vector instructions.
//!
//! What runs everywhere is beside each caller, and is the definition: a kernel
//! gives the same integers for every input it is given. NEON and SSE2 are there
//! on every CPU of their architectures, and only a build that tests a level can
//! go without them; whether AVX2 and AVX-512 are, is asked at run time.

#[cfg(target_arch = "x86_64")]
mod avx2;
#[cfg(target_arch = "x86_64")]
mod avx512;
#[cfg(target_arch = "aarch64")]
pub(super) mod neon;
#[cfg(target_arch = "x86_64")]
pub(super) mod x86;

#[cfg(target_arch = "x86_64")]
pub(super) use {avx2::Avx2, avx512::Avx512};

#[cfg(any(target_arch = "x86_64", jpeg_turbo_cpu_level))]
use crate::cpu;

/// Whether there are any for this architecture.
pub(crate) const HAS_KERNELS: bool = cfg!(any(target_arch = "aarch64", target_arch = "x86_64"));

/// Whether those that every CPU of the architecture can run are used.
#[cfg(not(jpeg_turbo_cpu_level))]
#[inline(always)]
pub(super) const fn has_base() -> bool {
    HAS_KERNELS
}

/// Whether those that every CPU of the architecture can run are used: at every
/// level but the portable one.
#[cfg(jpeg_turbo_cpu_level)]
#[inline(always)]
pub(super) fn has_base() -> bool {
    HAS_KERNELS && cpu::level() != cpu::Level::Portable
}

/// The levels of [`cpu::Level`](crate::cpu::Level) between which the encoder
/// tells. Each has all that those before it have.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Level {
    /// What every x86-64 CPU has. [`has_base`] says whether that is used.
    Sse2,
    Avx2,
    Avx512,
}

#[cfg(target_arch = "x86_64")]
impl Level {
    /// The level that is used.
    #[inline]
    pub(super) fn get() -> Self {
        let level = match cpu::level() {
            cpu::Level::Avx512 => Self::Avx512,
            cpu::Level::Avx2 => Self::Avx2,
            _ => Self::Sse2,
        };
        #[cfg(test)]
        let level = HERE.get().map_or(level, |here| here.min(level));
        level
    }
}

/// Whether the functions in [`x86`] that need more than SSE2 may run. They are
/// all compiled for the same features.
#[cfg(target_arch = "x86_64")]
#[inline]
pub(super) fn has_avx2() -> bool {
    Level::get() >= Level::Avx2
}

#[cfg(all(test, target_arch = "x86_64"))]
thread_local! {
    /// The highest level that [`each_level`] lets this thread use. Tests that
    /// run at the same time do not change each other's.
    static HERE: std::cell::Cell<Option<Level>> = const { std::cell::Cell::new(None) };
}

/// Runs `run` with each level that this CPU has, and its name. Other threads that
/// it starts keep to the highest.
#[cfg(test)]
pub(super) fn each_level(mut run: impl FnMut(&'static str)) {
    #[cfg(target_arch = "x86_64")]
    {
        let most = Level::get();
        for (name, level) in [
            (if has_base() { "sse2" } else { "portable" }, Level::Sse2),
            ("avx2", Level::Avx2),
            ("avx512icl", Level::Avx512),
        ] {
            if level <= most {
                HERE.set(Some(level));
                run(name);
            }
        }
        HERE.set(None);
    }
    #[cfg(target_arch = "aarch64")]
    run(if has_base() { "neon" } else { "portable" });
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    run("portable");
}

#[cfg(test)]
mod tests {
    use super::{
        super::{Effort, EncodeOptions, encode_rgb8, encode_rgba8},
        each_level,
    };

    #[test]
    fn every_level_gives_the_same_file() {
        let (width, height) = (253, 90);
        let rgb = (width * height * 3) as usize;
        let mut state = 1_u32;
        // Slopes, which leave few coefficients, and noise, which leaves many.
        let pixels: Vec<u8> = (0..width * height * 4)
            .map(|at| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let (x, y) = (at / 4 % width, at / 4 / width);
                let noise = (state >> 16) % if x < 100 { 3 } else { 200 };
                (x / 3 + y / 2 + noise).min(255) as u8
            })
            .collect();
        for effort in [
            Effort::Best,
            Effort::Balanced,
            Effort::Fast,
            Effort::Fastest,
        ] {
            for quality in [30, 75, 95] {
                for subsampling in [crate::Layout::I420, crate::Layout::I444] {
                    let options = EncodeOptions::new(quality)
                        .with_effort(effort)
                        .with_subsampling(subsampling);
                    let adaptive = options.with_trellis(false).with_adaptive_quantization(true);
                    let mut first = None;
                    each_level(|level| {
                        let files = [
                            encode_rgba8(&pixels, width, height, &options),
                            encode_rgb8(&pixels[..rgb], width, height, &adaptive),
                        ];
                        let files = files.map(|file| file.expect("it encodes"));
                        assert!(
                            *first.get_or_insert_with(|| files.clone()) == files,
                            "{level}"
                        );
                    });
                }
            }
        }
    }
}
