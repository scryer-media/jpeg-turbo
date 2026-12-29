//! Time and memory of decoding.

use std::{
    env,
    fmt::Write as _,
    fs,
    hint::black_box,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

use jpeg_oracle::{
    Color, files,
    frame::Frame,
    here::{self, Mode},
    reference::{self, Library},
    samples_of,
};

use crate::{Arguments, memory};

const ROUNDS: usize = 25;

/// Decodes by rows, looking at one sample of each.
fn rows(file: &[u8], color: Color, banded: bool) -> Result<(), String> {
    here::decode_rows(file, color, banded, &mut |row| {
        black_box(row[row.len() / 2]);
    })
}

fn milliseconds(work: impl FnOnce() -> Result<(), String>) -> Result<f64, String> {
    let start = Instant::now();
    work()?;
    Ok(start.elapsed().as_secs_f64() * 1000.0)
}

struct Times {
    best: f64,
    median: f64,
    /// How far the ninth decile is above the median, as a share of it.
    spread: f64,
}

fn times(mut all: Vec<f64>) -> Times {
    all.sort_by(f64::total_cmp);
    let median = all[all.len() / 2];
    Times {
        best: all[0],
        median,
        spread: all[all.len() * 9 / 10] / median - 1.0,
    }
}

pub fn run(arguments: &Arguments) -> Result<(), String> {
    let library = Library::from_environment()?;
    let djpeg = reference::folder()?.join("djpeg");
    let rounds = arguments.rounds.unwrap_or(ROUNDS);
    let mut tsv = String::from("file\tdecoder\tround\tms\n");
    println!(
        "{rounds} rounds, one thread\n\n\
         | File | Decoder | Best ms | Median ms | P90 above median | Best, libjpeg-turbo = 1 \
         | Median, the same | Allocated MiB | Resident MiB |\n\
         | --- | --- | --: | --: | --: | --: | --: | --: | --: |"
    );
    for path in &arguments.paths {
        for path in files::jpegs(path).map_err(|e| format!("{}: {e}", path.display()))? {
            measure(&library, &djpeg, rounds, &path, &mut tsv)
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    arguments.write_tsv(&tsv)
}

fn measure(
    library: &Library,
    djpeg: &Path,
    rounds: usize,
    path: &Path,
    tsv: &mut String,
) -> Result<(), String> {
    let file = fs::read(path).map_err(|e| e.to_string())?;
    let frame = Frame::read(&file);
    let color = Color::of_components(frame.sampling.len());
    let size = library.size(&file)?;
    let mut samples = vec![0; samples_of(size.0, size.1, color)?];
    let mut all = [const { Vec::new() }; 4];
    // The first round warms the caches and is dropped.
    for round in 0..=rounds {
        let round_times = [
            milliseconds(|| here::decode_into(&file, color, &mut samples))?,
            milliseconds(|| rows(&file, color, false))?,
            milliseconds(|| rows(&file, color, true))?,
            milliseconds(|| library.decode_into(&file, color, size, &mut samples, true))?,
        ];
        if round > 0 {
            for (times, time) in all.iter_mut().zip(round_times) {
                times.push(time);
            }
        }
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let decoders = ["whole", "rows", "banded", "libjpeg-turbo"];
    for (decoder, times) in decoders.iter().zip(&all) {
        for (round, time) in times.iter().enumerate() {
            let _ = writeln!(tsv, "{name}\t{decoder}\t{round}\t{time:.4}");
        }
    }
    let all = all.map(times);
    let unit = (all[3].best, all[3].median);
    for (decoder, times) in decoders.iter().zip(&all) {
        let mode = Mode::from_name(decoder);
        let allocated = mode.map_or(Ok("".into()), |mode| {
            allocated(&file, color, mode).map(mebibytes)
        })?;
        let resident = match mode {
            Some(mode) => {
                let this = env::current_exe().map_err(|e| e.to_string())?;
                resident(
                    Command::new(time_program()?)
                        .arg(TIME_SWITCH)
                        .arg(this)
                        .args(["decode-once", mode.name(), &path.to_string_lossy()]),
                )
            }
            None => resident(
                Command::new(time_program()?)
                    .arg(TIME_SWITCH)
                    .arg(djpeg)
                    .args(["-outfile", "/dev/null"])
                    .arg(path),
            ),
        }?;
        println!(
            "| {name}, {}x{} {} | {decoder} | {:.2} | {:.2} | {:.0}% | {:.2} | {:.2} | {allocated} | {} |",
            size.0,
            size.1,
            frame.kind(),
            times.best,
            times.median,
            times.spread * 100.0,
            times.best / unit.0,
            times.median / unit.1,
            mebibytes(resident)
        );
    }
    Ok(())
}

fn mebibytes(bytes: usize) -> String {
    format!("{:.2}", bytes as f64 / 1_048_576.0)
}

fn allocated(file: &[u8], color: Color, mode: Mode) -> Result<usize, String> {
    let (result, most) = memory::most_during(|| match mode {
        Mode::Whole => here::decode(file, color, mode).map(drop),
        Mode::Rows => rows(file, color, false),
        Mode::Banded => rows(file, color, true),
    });
    result.map(|()| most)
}

/// What a process does whose memory is measured.
pub fn once(mode: &str, path: &Path) -> Result<(), String> {
    let mode = Mode::from_name(mode).ok_or("no such mode")?;
    let file = fs::read(path).map_err(|e| e.to_string())?;
    let color = Color::of_components(Frame::read(&file).sampling.len());
    match mode {
        Mode::Whole => here::decode(&file, color, mode).map(drop),
        Mode::Rows => rows(&file, color, false),
        Mode::Banded => rows(&file, color, true),
    }
}

/// Makes `time` print the most memory the program had: in bytes on macOS, and
/// in kilobytes with GNU's.
const TIME_SWITCH: &str = if cfg!(target_vendor = "apple") {
    "-l"
} else {
    "-v"
};

fn time_program() -> Result<PathBuf, String> {
    let program = PathBuf::from("/usr/bin/time");
    if program.is_file() {
        Ok(program)
    } else {
        Err("/usr/bin/time is not there, which measures the memory of a process".into())
    }
}

fn resident(command: &mut Command) -> Result<usize, String> {
    let output = command
        .stdout(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(format!("a decode in a process of its own failed: {text}"));
    }
    text.lines()
        .find_map(|line| {
            let line = line.trim();
            if let Some(kilobytes) = line.strip_prefix("Maximum resident set size (kbytes): ") {
                return kilobytes.parse::<usize>().ok().map(|n| n * 1024);
            }
            line.strip_suffix("maximum resident set size")?
                .trim()
                .parse()
                .ok()
        })
        .ok_or("/usr/bin/time did not say how much memory was used".into())
}
