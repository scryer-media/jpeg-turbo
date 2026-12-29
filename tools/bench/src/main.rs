//! `bench decode` measures this crate's decoder against libjpeg-turbo's, and
//! `bench encode` and `bench time` this crate's encoder and those it is held to.
//! The README describes them.

mod decode;
mod encode;
mod encoders;
mod memory;
mod quality;
mod scratch;
mod time;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[global_allocator]
static ALLOCATOR: memory::Counting = memory::Counting;

const USAGE: &str = "\
bench decode [--rounds N] [--tsv FILE] <JPEG file or folder>...
bench encode [--ssimulacra2 PROGRAM] [--tsv FILE] <PPM file>...
bench time [--rounds N] [--threads N] [--quality N] [--only TEXT] [--tsv FILE] <PPM file>...";

#[derive(Default)]
pub struct Arguments {
    pub rounds: Option<usize>,
    pub threads: Option<u16>,
    pub quality: Option<u32>,
    /// Encoders whose name has none of these are left out.
    pub only: Vec<String>,
    pub ssimulacra2: Option<PathBuf>,
    pub tsv: Option<PathBuf>,
    pub paths: Vec<PathBuf>,
}

impl Arguments {
    fn read(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut arguments = Self::default();
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--rounds" => match value()?.parse() {
                    Ok(rounds @ 1..) => arguments.rounds = Some(rounds),
                    _ => return Err("--rounds takes a number from 1".into()),
                },
                "--threads" => match value()?.parse() {
                    Ok(threads @ 1..) => arguments.threads = Some(threads),
                    _ => return Err("--threads takes a number from 1".into()),
                },
                "--quality" => match value()?.parse() {
                    Ok(quality @ 1..=100) => arguments.quality = Some(quality),
                    _ => return Err("--quality takes a number from 1 to 100".into()),
                },
                "--only" => arguments.only.push(value()?),
                "--ssimulacra2" => arguments.ssimulacra2 = Some(value()?.into()),
                "--tsv" => arguments.tsv = Some(value()?.into()),
                _ if arg.starts_with("--") => return Err(format!("no option '{arg}'")),
                _ => arguments.paths.push(arg.into()),
            }
        }
        if arguments.paths.is_empty() {
            return Err("no file".into());
        }
        Ok(arguments)
    }

    pub fn write_tsv(&self, text: &str) -> Result<(), String> {
        match &self.tsv {
            Some(file) => fs::write(file, text).map_err(|e| format!("{}: {e}", file.display())),
            None => Ok(()),
        }
    }
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let result = match args.next().as_deref() {
        Some("decode") => Arguments::read(args).and_then(|arguments| decode::run(&arguments)),
        Some("encode") => Arguments::read(args).and_then(|arguments| encode::run(&arguments)),
        Some("time") => Arguments::read(args).and_then(|arguments| time::run(&arguments)),
        // Started by `decode`, to measure the memory of a process.
        Some("decode-once") => match (args.next(), args.next()) {
            (Some(mode), Some(path)) => decode::once(&mode, Path::new(&path)),
            _ => Err(USAGE.into()),
        },
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bench: {error}");
            ExitCode::from(2)
        }
    }
}
