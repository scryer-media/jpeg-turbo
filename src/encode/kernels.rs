//! Transforms and conversions with vector instructions.
//!
//! What runs everywhere is beside each caller, and is the definition: a kernel
//! gives the same integers for every input it is given. NEON and SSE2 are there
//! on every CPU of their architectures; whether AVX2 and AVX-512 are, is asked at
//! run time.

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

/// What the vector code may use. Each level has all that those before it have.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Level {
    /// What every x86-64 CPU has.
    Sse2,
    /// AVX2, BMI1, BMI2 and LZCNT.
    Avx2,
    /// Also POPCNT and, of AVX-512, F, BW, VL, VBMI and VBMI2, which Ice
    /// Lake was the first to have together, and Zen 4 of AMD's. The CPUs with
    /// less of AVX-512 slow down for it the most, so they use AVX2.
    Avx512,
}

#[cfg(target_arch = "x86_64")]
impl Level {
    /// The names that the variable `JPEG_TURBO_CPU_LEVEL` may have.
    #[cfg(any(test, jpeg_turbo_cpu_level))]
    pub(super) const ALL: [(&'static str, Self); 3] = [
        ("sse2", Self::Sse2),
        ("avx2", Self::Avx2),
        ("avx512icl", Self::Avx512),
    ];

    /// The level of this CPU. Every feature is asked for by itself.
    fn detected() -> Self {
        let has_avx2 = is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2")
            && is_x86_feature_detected!("lzcnt");
        if !has_avx2 {
            return Self::Sse2;
        }
        let has_avx512 = is_x86_feature_detected!("popcnt")
            && is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx512bw")
            && is_x86_feature_detected!("avx512vl")
            && is_x86_feature_detected!("avx512vbmi")
            && is_x86_feature_detected!("avx512vbmi2");
        if has_avx512 { Self::Avx512 } else { Self::Avx2 }
    }

    /// The level that is used.
    #[inline]
    pub(super) fn get() -> Self {
        let detected = Self::detected();
        #[cfg(any(test, jpeg_turbo_cpu_level))]
        let detected = detected.min(most::get());
        detected
    }
}

/// Whether the functions in [`x86`] that need more than SSE2 may run. They are
/// all compiled for the same features.
#[cfg(target_arch = "x86_64")]
#[inline]
pub(super) fn has_avx2() -> bool {
    Level::get() >= Level::Avx2
}

/// The highest level that tests let the encoder use, so that a CPU can run what
/// a lesser one would. It is only there in the tests of the crate, and with
/// `--cfg jpeg_turbo_cpu_level`.
#[cfg(all(target_arch = "x86_64", any(test, jpeg_turbo_cpu_level)))]
mod most {
    use std::sync::LazyLock;

    use super::Level;

    /// That of the variable, or the last one.
    static ASKED: LazyLock<Level> = LazyLock::new(|| {
        let Ok(asked) = std::env::var("JPEG_TURBO_CPU_LEVEL") else {
            return Level::ALL[Level::ALL.len() - 1].1;
        };
        let found = Level::ALL.iter().find(|(name, _)| *name == asked);
        let known = Level::ALL.map(|(name, _)| name);
        found
            .unwrap_or_else(|| panic!("no level '{asked}' in {known:?}"))
            .1
    });

    #[cfg(test)]
    thread_local! {
        /// That of [`each_level`](super::each_level), for one thread, so that
        /// tests that run at the same time do not change each other's.
        pub(super) static HERE: std::cell::Cell<Option<Level>> =
            const { std::cell::Cell::new(None) };
    }

    pub(super) fn get() -> Level {
        #[cfg(test)]
        if let Some(here) = HERE.get() {
            return here.min(*ASKED);
        }
        *ASKED
    }
}

/// Runs `run` with each level that this CPU has, and its name. Other threads that
/// it starts keep to the highest.
#[cfg(test)]
pub(super) fn each_level(mut run: impl FnMut(&'static str)) {
    #[cfg(target_arch = "x86_64")]
    {
        let most = Level::get();
        for (name, level) in Level::ALL {
            if level <= most {
                most::HERE.set(Some(level));
                run(name);
            }
        }
        most::HERE.set(None);
    }
    #[cfg(target_arch = "aarch64")]
    run("neon");
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    run("portable");
}

#[cfg(test)]
mod tests {
    use super::{
        super::{Effort, EncodeOptions, Subsampling, encode_rgb8, encode_rgba8},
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
                for subsampling in [Subsampling::S420, Subsampling::S444] {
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
