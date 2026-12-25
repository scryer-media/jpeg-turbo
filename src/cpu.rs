//! Which vector kernels this CPU can run. The decoder and the encoder both ask
//! here.
//!
//! In a build with `--cfg jpeg_turbo_cpu_level`, the variable
//! `JPEG_TURBO_CPU_LEVEL` holds both to a lower level, so that one
//! machine can test every path. `cargo xtask ci test-levels` does that.

/// The kernels that can run, from the fewest to the most. A level includes
/// those before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[allow(dead_code)]
pub(crate) enum Level {
    /// None.
    Portable,
    Neon,
    Sse2,
    Sse41,
    /// AVX2, BMI1, BMI2, LZCNT and POPCNT.
    Avx2,
    /// Also, of AVX-512, F, BW, VL, VBMI and VBMI2, which Ice Lake was the
    /// first to have together, and Zen 4 of AMD's. The CPUs with less of AVX-512
    /// slow down for it the most, so they use AVX2. Only the encoder has kernels
    /// for this level, and it gains little: on Sapphire Rapids, counting the
    /// symbols of detailed blocks for many scans at once is 1.25 to 1.35 times as
    /// fast as with AVX2, that of smooth blocks is slower, and whole files are
    /// encoded 0.98 to 1.05 times as fast.
    Avx512,
}

/// The levels of this architecture, and what the variable calls them.
#[cfg(any(test, jpeg_turbo_cpu_level))]
const LEVELS: &[(&str, Level)] = &[
    ("portable", Level::Portable),
    #[cfg(target_arch = "aarch64")]
    ("neon", Level::Neon),
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    ("sse2", Level::Sse2),
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    ("sse4.1", Level::Sse41),
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    ("avx2", Level::Avx2),
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    ("avx512icl", Level::Avx512),
];

/// What the CPU has. Every feature of a level is asked for by itself.
fn detect() -> Level {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        let has_avx2 = is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2")
            && is_x86_feature_detected!("lzcnt")
            && is_x86_feature_detected!("popcnt");
        if has_avx2 {
            let has_avx512 = is_x86_feature_detected!("avx512f")
                && is_x86_feature_detected!("avx512bw")
                && is_x86_feature_detected!("avx512vl")
                && is_x86_feature_detected!("avx512vbmi")
                && is_x86_feature_detected!("avx512vbmi2");
            return if has_avx512 {
                Level::Avx512
            } else {
                Level::Avx2
            };
        }
        if is_x86_feature_detected!("sse4.1") {
            return Level::Sse41;
        }
        if is_x86_feature_detected!("sse2") {
            return Level::Sse2;
        }
    }
    #[cfg(target_arch = "aarch64")]
    return Level::Neon;
    #[allow(unreachable_code)]
    Level::Portable
}

/// `has`, held to the level called `name`.
///
/// # Panics
///
/// If there is no such level, or the CPU is below it: a test that was to run
/// some code must not pass by running other code.
#[cfg(any(test, jpeg_turbo_cpu_level))]
fn held_to(has: Level, name: &str) -> Level {
    let Some(&(_, level)) = LEVELS.iter().find(|(level, _)| *level == name) else {
        let names: Vec<_> = LEVELS.iter().map(|(name, _)| *name).collect();
        panic!("no CPU level is called '{name}'; there are {names:?}");
    };
    assert!(level <= has, "this CPU has no {name}");
    level
}

/// The level to run at.
#[cfg(not(jpeg_turbo_cpu_level))]
pub(crate) fn level() -> Level {
    detect()
}

/// The level to run at.
#[cfg(jpeg_turbo_cpu_level)]
pub(crate) fn level() -> Level {
    static LEVEL: std::sync::OnceLock<Level> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| match std::env::var("JPEG_TURBO_CPU_LEVEL") {
        Ok(name) => held_to(detect(), &name),
        Err(_) => detect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_can_be_held_to_each_one_below_it() {
        assert!(LEVELS.windows(2).all(|pair| pair[0].1 < pair[1].1));
        let (_, best) = LEVELS[LEVELS.len() - 1];
        for &(name, level) in LEVELS {
            assert_eq!(held_to(best, name), level);
        }
        assert!(LEVELS.iter().any(|&(_, level)| level == detect()));
        assert!(super::level() <= detect());
    }

    #[test]
    #[should_panic(expected = "no CPU level is called 'mmx'")]
    fn an_unknown_level_is_refused() {
        held_to(detect(), "mmx");
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    #[should_panic(expected = "this CPU has no avx2")]
    fn a_level_the_cpu_lacks_is_refused() {
        held_to(Level::Portable, "avx2");
    }
}
