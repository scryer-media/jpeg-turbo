//! `cargo xtask release --dry-run`: the checks of a release that can be made on
//! this machine. Nothing is tagged, pushed or published from here: a release is
//! a run of `.github/workflows/release.yml` on main; see `docs/publishing.md`.

use std::{env, process::ExitCode};

use crate::cmd::{capture, cargo, read, repo_root, succeeds};

/// The crate this repository publishes.
const CRATE: &str = "jpeg-turbo";
const CHANGELOG: &str = "CHANGELOG.md";
const README: &str = "README.md";

const USAGE: &str = "\
cargo xtask release --dry-run [--skip-tests]

  --dry-run     report every problem, change nothing; works on any branch and
                on a dirty tree
  --skip-tests  leave out native tests and doctests; the workflow refuses a
                commit that CI did not run them on

To publish, run the release workflow on main from the Actions tab. Pushing a
tag starts no release.";

struct Release {
    problems: u32,
}

impl Release {
    /// A problem is reported and the checks go on.
    fn problem(&mut self, message: &str) {
        eprintln!("release: {message}");
        self.problems += 1;
    }
}

pub fn release(args: impl Iterator<Item = String>) -> ExitCode {
    let (mut dry_run, mut skip_tests) = (false, false);
    for arg in args {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--skip-tests" => skip_tests = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("release: unknown option '{other}'\n\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    if !dry_run {
        eprintln!("release: nothing is released from this machine\n\n{USAGE}");
        return ExitCode::from(2);
    }
    let mut run = Release { problems: 0 };
    match run.check(skip_tests) {
        Ok(()) if run.problems == 0 => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

impl Release {
    fn check(&mut self, skip_tests: bool) -> Result<(), ()> {
        let root = repo_root();
        env::set_current_dir(&root).expect("enter the repository root");

        let Some(version) = crate_version() else {
            eprintln!("release: `cargo pkgid -p {CRATE}` did not name a version");
            return Err(());
        };
        let minor = version
            .rsplit_once('.')
            .map_or(version.as_str(), |(minor, _)| minor);
        println!("release: {CRATE} {version}");

        let branch = capture("git", &["branch", "--show-current"]).unwrap_or_default();
        if branch != "main" {
            self.problem(&format!("on '{branch}', releases are made from main"));
        }
        let dirty = capture("git", &["status", "--porcelain"]).unwrap_or_default();
        if !dirty.is_empty() {
            self.problem(&format!("the tree is not clean:\n{dirty}"));
        }
        if !succeeds("git", &["verify-commit", "HEAD"]) {
            self.problem("HEAD is not a signed commit");
        }
        let heading = format!("## {version}");
        if !read(&root, CHANGELOG).lines().any(|line| line == heading) {
            self.problem(&format!(
                "{CHANGELOG} has no heading '{heading}', which is the version alone: no date, and not unreleased"
            ));
        }

        // The README's dependency lines may name the full version or just
        // major.minor.
        let readme = read(&root, README);
        let shown = [&version[..], minor].iter().any(|v| {
            readme.lines().any(|line| {
                line.starts_with(&format!("{CRATE} = \"{v}\""))
                    || line.starts_with(&format!("{CRATE} = {{ version = \"{v}\""))
            })
        });
        if !shown {
            self.problem(&format!(
                "{README} shows neither \"{version}\" nor \"{minor}\" in its dependency lines"
            ));
        }

        if skip_tests {
            println!("release: skipping native tests and doctests");
        } else {
            println!("release: cargo nextest run --locked -p {CRATE} --release");
            if !cargo(&[
                "nextest",
                "run",
                "--locked",
                "-p",
                CRATE,
                "--release",
                "--no-fail-fast",
            ]) {
                self.problem("tests failed");
            }
            // Nextest runs native tests; rustdoc still runs documentation examples.
            println!("release: cargo test --doc --locked -p {CRATE} --release");
            if !cargo(&[
                "test",
                "--doc",
                "--locked",
                "-p",
                CRATE,
                "--release",
                "--no-fail-fast",
            ]) {
                self.problem("doctests failed");
            }
        }

        println!("release: cargo publish --dry-run");
        let mut package = vec!["publish", "-p", CRATE, "--locked", "--dry-run"];
        if !dirty.is_empty() {
            package.push("--allow-dirty");
        }
        if !cargo(&package) {
            self.problem("cargo publish --dry-run failed");
        }

        if self.problems == 0 {
            println!("release: clean; the release workflow on main publishes {version}");
        } else {
            eprintln!("release: found {} problem(s)", self.problems);
        }
        Ok(())
    }
}

fn crate_version() -> Option<String> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let id = capture(&cargo, &["pkgid", "-p", CRATE])?;
    let version = id.rsplit(['#', '@']).next()?;
    Some(version.to_owned())
}
