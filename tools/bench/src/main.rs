//! `bench decode` measures this crate's decoder against libjpeg-turbo's, and
//! `bench encode` the encoders this crate is held to. The README describes
//! both.

mod decode;
mod encode;
mod encoders;
mod memory;
mod quality;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[global_allocator]
static ALLOCATOR: memory::Counting = memory::Counting;

const USAGE: &str = "\
bench decode [--rounds N] [--tsv FILE] <JPEG file or folder>...
bench encode [--ssimulacra2 PROGRAM] [--tsv FILE] <PPM file>...";

#[derive(Default)]
pub struct Arguments {
    pub rounds: Option<usize>,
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
