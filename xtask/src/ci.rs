//! `cargo xtask ci`: the checks `.github/workflows/ci.yml` runs. The workflow
//! runs them through this task, so what passes here is what passes there.

use std::{
    env,
    path::Path,
    process::{Command, ExitCode},
};

use crate::cmd::repo_root;

const USAGE: &str = "\
cargo xtask ci <check>...

  fmt     formatting of every crate
  clippy  lints of the crate, its tasks and the fuzz target
  docs    the crate's documentation, without warnings
  msrv    everything compiles with the oldest Rust the crate names, which has
          to be installed
  test    tests of the crate
  fuzz    builds the fuzz target, for which cargo-fuzz has to be installed
  miri    runs tests of the portable code in Miri, which has to be installed
          for the compiler of the fuzz target
  asan    runs the tests with AddressSanitizer, with the same compiler";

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

/// What Miri runs: the reader, the options, the headers, and small pictures
/// all the way through without vector code. The rest is left to
/// AddressSanitizer.
const MIRI: &[&[&str]] = &[
    &[
        "miri",
        "test",
        "--locked",
        "-p",
        "jpeg-turbo",
        "--lib",
        "--",
        "bytestream",
        "options",
    ],
    &[
        "miri",
        "test",
        "--locked",
        "-p",
        "jpeg-turbo",
        "--test",
        "pixels",
        "--",
        "a_small_picture_without_vector_code",
    ],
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
            "test" => all(TEST),
            "fuzz" => fuzz(),
            "miri" => miri(),
            "asan" => asan(),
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

/// Builds the fuzz target with the compiler `fuzz/rust-toolchain.toml` pins.
fn fuzz() -> bool {
    // rustup hands down the toolchain it started this program with, in front
    // of the one the directory asks for.
    let in_fuzz = |args: &[&str]| {
        let mut command = Command::new("cargo");
        command.args(args).current_dir("fuzz");
        command.env_remove("RUSTUP_TOOLCHAIN");
        run(&mut command, args)
    };
    // `cargo fuzz` has no `--locked`, so what that would refuse is looked for
    // first.
    in_fuzz(&["tree", "--locked", "--quiet", "--depth", "0"]) && in_fuzz(&["fuzz", "build"])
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

/// Compiles everything with the oldest compiler.
fn msrv() -> bool {
    let args = ["check", "--locked", "--workspace", "--all-targets"];
    let mut command = Command::new("cargo");
    let version = minimum();
    println!("ci: RUSTUP_TOOLCHAIN='{version}'");
    command.args(args).env("RUSTUP_TOOLCHAIN", version);
    run(&mut command, &args)
}

/// Runs a few tests in Miri.
fn miri() -> bool {
    let mut passed = true;
    for args in MIRI {
        let mut command = Command::new("cargo");
        command.args(*args).env("RUSTUP_TOOLCHAIN", nightly());
        passed &= run(&mut command, args);
    }
    passed
}

/// Runs the tests with AddressSanitizer. A target has to be named, or build
/// scripts and procedural macros would be built with it too.
fn asan() -> bool {
    let version = Command::new("rustc").arg("-vV").output();
    let version = String::from_utf8(version.expect("run rustc").stdout).expect("text");
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .expect("a host in what rustc says");
    let mut args = ASAN.to_vec();
    args.push(host);
    let mut command = Command::new("cargo");
    command
        .args(&args)
        .env("RUSTUP_TOOLCHAIN", nightly())
        .env("RUSTFLAGS", "-Zsanitizer=address");
    run(&mut command, &args)
}

fn run(command: &mut Command, args: &[&str]) -> bool {
    let program = Path::new(command.get_program()).file_stem();
    let program = program.unwrap_or_default().display();
    println!("ci: {program} {}", args.join(" "));
    command.status().is_ok_and(|status| status.success())
}
