//! `cargo xtask ci`: the checks `.github/workflows/ci.yml` runs. The workflow
//! runs them through this task, so what passes here is what passes there.

use std::{
    env,
    ffi::OsString,
    iter,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

use crate::cmd::{capture, repo_root};

const USAGE: &str = "\
cargo xtask ci <check>...

  fmt     formatting of every crate
  clippy  lints of the crate, its tasks and the fuzz target
  docs    the crate's documentation, without warnings
  msrv    everything compiles with the oldest Rust the crate names, which has
          to be installed
  doctests
          the examples in the crate's documentation and README alone
  test    tests of the crate
  test-levels
          the same tests once for each CPU level with vector code of its own,
          and once with the portable code
  test-level-<level>
          the same tests at one of those levels: portable, sse2, sse4.1, avx2
          or neon. A level this CPU does not have fails
  fuzz    builds the fuzz targets, for which cargo-fuzz has to be installed
  android compiles the crate for Android, on 64-bit and 32-bit Arm and on
          x86-64, for which those targets have to be installed
  ios     compiles the crate for iOS and for its simulators, the same way
  miri    runs tests of the portable code in Miri, which has to be installed
          for the compiler of the fuzz target
  asan    runs the tests with AddressSanitizer, with the same compiler
  oracle  checks that the decoder gives the samples libjpeg-turbo gives for the
          test images; needs a build of it, which JPEG_TURBO_REFERENCE names
  bench   measures the decoder against the same build, on the JPEG files in the
          folder JPEG_TURBO_BENCH_IMAGES names";

/// One command, with the variable it runs under when it needs one.
struct Step {
    variable: Option<(&'static str, &'static str)>,
    args: &'static [&'static str],
}

const fn step(args: &'static [&'static str]) -> Step {
    Step {
        variable: None,
        args,
    }
}

const FMT: &[Step] = &[
    step(&["fmt", "--all", "--check"]),
    step(&["fmt", "--manifest-path", "fuzz/Cargo.toml", "--check"]),
];

const CLIPPY: &[Step] = &[
    step(&[
        "clippy",
        "--locked",
        "--workspace",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]),
    step(&[
        "clippy",
        "--locked",
        "--manifest-path",
        "fuzz/Cargo.toml",
        "--all-targets",
        "--no-deps",
        "--",
        "-D",
        "warnings",
    ]),
];

const DOCS: &[Step] = &[Step {
    variable: Some(("RUSTDOCFLAGS", "-D warnings")),
    args: &["doc", "--locked", "--no-deps", "-p", "jpeg-turbo"],
}];

const TEST: &[Step] = &[
    step(&[
        "nextest",
        "run",
        "--locked",
        "-p",
        "jpeg-turbo",
        "--no-fail-fast",
    ]),
    step(&[
        "test",
        "--doc",
        "--locked",
        "-p",
        "jpeg-turbo",
        "--no-fail-fast",
    ]),
];

/// The variable that holds the crate to a CPU level, by a name in
/// `src/cpu.rs`, and what has the crate read it.
const LEVEL_VARIABLE: &str = "JPEG_TURBO_CPU_LEVEL";
const LEVEL_CFG: (&str, &str) = ("RUSTFLAGS", "--cfg jpeg_turbo_cpu_level");

const TEST_AT_LEVEL: &[&str] = &[
    "nextest",
    "run",
    "--locked",
    "-p",
    "jpeg-turbo",
    "--no-fail-fast",
];

const MIRI: &[&str] = &["miri", "test", "--locked", "-p", "jpeg-turbo"];

/// What Miri runs, all of it with the portable code: the reader, the options,
/// the threads of the decoder, and small pictures decoded, encoded and passed on
/// by rows. Each is where the tests are and the full names of those to run, or
/// none for all of them. The rest is left to AddressSanitizer.
const MIRI_TESTS: &[(&[&str], &[&str])] = &[
    (
        &["--lib"],
        &[
            "bytestream::reader::tests::not_enough_bytes_is_recoverable",
            "bytestream::reader::tests::std_other_io_error_is_not_recoverable",
            "bytestream::reader::tests::std_unexpected_eof_is_recoverable",
            "options::tests::set_use_unsafe_false_disables_intrinsics",
            "threads_tests::a_file_that_ends_early_is_refused_on_threads_too",
            "threads_tests::a_small_file_is_handed_from_thread_to_thread",
            "threads_tests::a_still_decodes_on_threads_to_the_same_pixels",
        ],
    ),
    (
        &["--test", "pixels"],
        &["a_small_picture_without_vector_code"],
    ),
    (&["--test", "portable"], &[]),
];

const ASAN: &[&str] = &[
    "nextest",
    "run",
    "--locked",
    "-p",
    "jpeg-turbo",
    "--no-fail-fast",
    "--target",
];

pub fn ci(args: impl Iterator<Item = String>) -> ExitCode {
    env::set_current_dir(repo_root()).expect("enter the repository root");
    let checks: Vec<String> = args.collect();
    if checks.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    if checks
        .iter()
        .any(|check| check == "-h" || check == "--help")
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut failed = Vec::new();
    for check in &checks {
        let passed = match check.as_str() {
            "fmt" => all(FMT),
            "clippy" => all(CLIPPY),
            "docs" => all(DOCS),
            "msrv" => msrv(),
            "android" => compiles_for(ANDROID),
            "ios" => compiles_for(IOS),
            "test" => all(TEST),
            "doctests" => all(&TEST[1..]),
            "test-levels" => test_levels(None),
            level if level.starts_with("test-level-") => {
                test_levels(level.strip_prefix("test-level-"))
            }
            "fuzz" => fuzz(),
            "miri" => miri(),
            "asan" => asan(),
            "oracle" => oracle(),
            "bench" => bench(),
            other => {
                eprintln!("ci: unknown check '{other}'\n\n{USAGE}");
                return ExitCode::from(2);
            }
        };
        if !passed {
            failed.push(check.as_str());
        }
    }
    if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        eprintln!("ci: failed: {}", failed.join(", "));
        ExitCode::FAILURE
    }
}

/// The Android targets a phone, a tablet or an emulator runs.
const ANDROID: &[&str] = &[
    "aarch64-linux-android",
    "armv7-linux-androideabi",
    "x86_64-linux-android",
];

/// The iOS targets: a device, and the simulators of both kinds of Mac.
const IOS: &[&str] = &[
    "aarch64-apple-ios",
    "aarch64-apple-ios-sim",
    "x86_64-apple-ios",
];

/// Compiles the library for each of `targets`, also after one failed. Nothing
/// is linked, so this needs the targets of the compiler and no more, unless
/// the build assembles code for them.
fn compiles_for(targets: &[&str]) -> bool {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut passed = true;
    for target in targets {
        let args = ["check", "--locked", "--lib", "--target", target];
        passed &= run(Command::new(&cargo).args(args), &args);
    }
    passed
}

/// Runs every step, also after one failed, and says whether all passed.
fn all(steps: &[Step]) -> bool {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut passed = true;
    for step in steps {
        let mut command = Command::new(&cargo);
        command.args(step.args);
        if let Some((name, value)) = step.variable {
            println!("ci: {name}='{value}'");
            command.env(name, value);
        }
        passed &= run(&mut command, step.args);
    }
    passed
}

/// The CPU levels the crate has code for, from the oldest to the newest, and
/// whether this CPU has each. Build this program for x86-64 to test those of
/// x86-64: the crate is built for the same target.
fn cpu_levels() -> Vec<(&'static str, bool)> {
    let mut levels = vec![("portable", true)];
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::is_x86_feature_detected as has;
        let sse41 = has!("sse4.1");
        let avx2 = sse41
            && has!("avx2")
            && has!("bmi1")
            && has!("bmi2")
            && has!("lzcnt")
            && has!("popcnt");
        levels.extend([("sse2", true), ("sse4.1", sse41), ("avx2", avx2)]);
    }
    #[cfg(target_arch = "aarch64")]
    levels.push(("neon", true));
    levels
}

/// Runs the tests once for each level, or for `only` alone, and says at the
/// end which ones ran. A level that is asked for by name has to be there.
fn test_levels(only: Option<&str>) -> bool {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut args = TEST_AT_LEVEL.to_vec();
    if cfg!(all(target_arch = "x86_64", target_os = "macos")) {
        // On an Apple silicon Mac this program can run under Rosetta, where
        // cargo would build for AArch64.
        args.extend(["--target", "x86_64-apple-darwin"]);
    }
    let mut results = Vec::new();
    let levels = cpu_levels();
    if let Some(only) = only
        && !levels
            .iter()
            .any(|&(level, present)| level == only && present)
    {
        eprintln!("ci: this CPU has no level '{only}'");
        return false;
    }
    for (level, present) in levels {
        if only.is_some_and(|only| only != level) {
            continue;
        }
        if !present {
            results.push(format!("{level}: not run, this CPU has none"));
            continue;
        }
        println!("ci: {LEVEL_VARIABLE}='{level}'");
        let mut command = Command::new(&cargo);
        command
            .args(&args)
            .env(LEVEL_CFG.0, LEVEL_CFG.1)
            .env(LEVEL_VARIABLE, level);
        let passed = run(&mut command, &args);
        let result = if passed { "passed" } else { "failed" };
        results.push(format!("{level}: {result}"));
    }
    println!("ci: test-levels: {}", results.join("; "));
    !results.iter().any(|result| result.ends_with("failed"))
}

/// The compiler `fuzz/rust-toolchain.toml` pins, which Miri and the sanitizers
/// need too.
fn nightly() -> String {
    let file = include_str!("../../fuzz/rust-toolchain.toml");
    let channel = file
        .lines()
        .find_map(|line| line.strip_prefix("channel = "))
        .expect("a channel in fuzz/rust-toolchain.toml");
    channel.trim_matches('"').to_owned()
}

/// The oldest compiler the crate says it builds with.
fn minimum() -> String {
    let file = include_str!("../../Cargo.toml");
    let version = file
        .lines()
        .find_map(|line| line.strip_prefix("rust-version = "))
        .expect("a rust-version in Cargo.toml");
    version.trim_matches('"').to_owned()
}

/// The programs of one toolchain. Its folder goes in front of the others on
/// `PATH`, as `RUSTUP_TOOLCHAIN` alone is only followed by the programs that
/// rustup has put there: a `cargo` from elsewhere takes no notice of it, and
/// `cargo miri` is not found where rustup has made no link to it.
struct Toolchain {
    name: String,
    path: OsString,
    cargo: PathBuf,
}

impl Toolchain {
    /// Finds it, or says what is missing.
    fn find(name: String) -> Option<Self> {
        let which = ["which", "--toolchain", &name, "cargo"];
        let Some(cargo) = capture("rustup", &which) else {
            eprintln!("ci: rustup has no toolchain '{name}' with a cargo");
            return None;
        };
        let cargo = PathBuf::from(cargo);
        let folder = cargo.parent()?.to_path_buf();
        let others = env::var_os("PATH").unwrap_or_default();
        let path = env::join_paths(iter::once(folder).chain(env::split_paths(&others))).ok()?;
        Some(Self { name, path, cargo })
    }

    fn cargo(&self) -> Command {
        println!("ci: with {}", self.name);
        self.with(Command::new(&self.cargo))
    }

    fn with(&self, mut command: Command) -> Command {
        command
            .env("PATH", &self.path)
            .env("RUSTUP_TOOLCHAIN", &self.name);
        command
    }

    /// The target it builds for when none is named.
    fn host(&self) -> Option<String> {
        let rustc = self.cargo.with_file_name("rustc");
        let output = self.with(Command::new(rustc)).arg("-vV").output().ok()?;
        let version = String::from_utf8(output.stdout).ok()?;
        let host = version
            .lines()
            .find_map(|line| line.strip_prefix("host: "))?;
        Some(host.to_owned())
    }
}

/// Builds the fuzz targets.
fn fuzz() -> bool {
    let Some(toolchain) = Toolchain::find(nightly()) else {
        return false;
    };
    let in_fuzz = |args: &[&str]| run(toolchain.cargo().args(args).current_dir("fuzz"), args);
    // `cargo fuzz` has no `--locked`, so what that would refuse is looked for
    // first.
    in_fuzz(&["tree", "--locked", "--quiet", "--depth", "0"]) && in_fuzz(&["fuzz", "build"])
}

/// Compiles everything with the oldest compiler.
fn msrv() -> bool {
    let args = ["check", "--locked", "--workspace", "--all-targets"];
    let Some(toolchain) = Toolchain::find(minimum()) else {
        return false;
    };
    run(toolchain.cargo().args(args), &args)
}

/// Runs a few tests in Miri, with the crate held to its portable code. A test
/// that is named and not there fails the check: it would be left out in silence.
fn miri() -> bool {
    let Some(toolchain) = Toolchain::find(nightly()) else {
        return false;
    };
    let mut passed = true;
    for (place, names) in MIRI_TESTS {
        let command = |args: &[&str]| {
            let mut command = toolchain.cargo();
            command
                .args(args)
                .env(LEVEL_CFG.0, LEVEL_CFG.1)
                .env(LEVEL_VARIABLE, "portable")
                // Miri keeps the environment from the program otherwise.
                .env("MIRIFLAGS", format!("-Zmiri-env-forward={LEVEL_VARIABLE}"));
            command
        };
        if !names.is_empty() {
            let list = [MIRI, place, &["--", "--list", "--format", "terse"]].concat();
            let Ok(list) = command(&list).stderr(Stdio::inherit()).output() else {
                return false;
            };
            let list = String::from_utf8_lossy(&list.stdout).into_owned();
            let is_there = |name: &str| {
                let mut tests = list.lines().filter_map(|line| line.strip_suffix(": test"));
                tests.any(|test| test == name)
            };
            for name in names.iter().filter(|name| !is_there(name)) {
                eprintln!("ci: miri: there is no test '{name}'");
                passed = false;
            }
        }
        let args = [MIRI, place, &["--", "--exact"], names].concat();
        passed &= run(&mut command(&args), &args);
    }
    passed
}

/// Runs the tests with AddressSanitizer. A target has to be named, or build
/// scripts and procedural macros would be built with it too.
fn asan() -> bool {
    let Some(toolchain) = Toolchain::find(nightly()) else {
        return false;
    };
    let Some(host) = toolchain.host() else {
        eprintln!("ci: asan: rustc does not say what it builds for");
        return false;
    };
    let args = [ASAN, &[&host]].concat();
    let mut command = toolchain.cargo();
    command.args(&args).env("RUSTFLAGS", "-Zsanitizer=address");
    run(&mut command, &args)
}

/// Compares every way of decoding with libjpeg-turbo. The samples of an intact
/// file have to be the same.
fn oracle() -> bool {
    if !has_reference("oracle") {
        return false;
    }
    let mut passed = true;
    for mode in ["whole", "rows", "banded"] {
        let mut args = tool("tools/oracle/Cargo.toml");
        args.extend(["compare", "--mode", mode, "--allow", "0"]);
        args.extend(["tests/images", "tests/truncation"]);
        passed &= run(Command::new("cargo").args(&args), &args);
    }
    passed
}

/// Measures the decoder against libjpeg-turbo.
fn bench() -> bool {
    let mut ready = has_reference("bench");
    let images = env::var("JPEG_TURBO_BENCH_IMAGES").unwrap_or_default();
    if !Path::new(&images).is_dir() {
        eprintln!("ci: bench needs a folder of JPEG files, named by JPEG_TURBO_BENCH_IMAGES");
        ready = false;
    }
    if !ready {
        return false;
    }
    let mut args = tool("tools/bench/Cargo.toml");
    args.extend(["decode", &images]);
    run(Command::new("cargo").args(&args), &args)
}

/// How a tool, which is a workspace of its own, is run.
fn tool(manifest: &str) -> Vec<&str> {
    let args = ["run", "--release", "--locked", "--quiet", "--manifest-path"];
    [&args[..], &[manifest, "--"]].concat()
}

/// Whether there is a build of libjpeg-turbo, and if not, says what is missing.
fn has_reference(check: &str) -> bool {
    const VARIABLE: &str = "JPEG_TURBO_REFERENCE";
    let Some(folder) = env::var_os(VARIABLE) else {
        eprintln!(
            "ci: {check} needs a build folder of libjpeg-turbo, named by {VARIABLE}; \
             tools/oracle/README.md says how to make one"
        );
        return false;
    };
    let library = Path::new(&folder).join(if cfg!(target_vendor = "apple") {
        "libturbojpeg.dylib"
    } else {
        "libturbojpeg.so"
    });
    if !library.is_file() {
        eprintln!(
            "ci: {check}: {VARIABLE} is set, but {} is not there",
            library.display()
        );
        return false;
    }
    true
}

fn run(command: &mut Command, args: &[&str]) -> bool {
    let program = Path::new(command.get_program()).file_stem();
    let program = program.unwrap_or_default().display();
    println!("ci: {program} {}", args.join(" "));
    command.status().is_ok_and(|status| status.success())
}
