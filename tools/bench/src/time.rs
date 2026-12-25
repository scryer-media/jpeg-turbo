//! Time and memory of encoding.

use std::{
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process,
    time::Instant,
};

use jpeg_oracle::{Color, Picture};

use crate::{
    Arguments,
    encode::ppm,
    encoders::{self, Encoder, Source},
};

const ROUNDS: usize = 9;
const QUALITY: u32 = 80;

/// The encoder every time is given against.
const YARDSTICK: &str = "libjpeg-turbo standard tables 4:2:0";

struct Input {
    path: PathBuf,
    picture: Picture,
}

/// What one encoder takes for one picture, in milliseconds.
struct Times {
    best: f64,
    median: f64,
}

fn milliseconds(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn read(path: &Path) -> Result<Input, String> {
    let file = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let picture = ppm(&file).ok_or(format!("{}: not a PPM file", path.display()))?;
    Ok(Input {
        path: path.to_path_buf(),
        picture,
    })
}

fn times(mut all: Vec<f64>) -> Times {
    all.sort_by(f64::total_cmp);
    Times {
        best: all[0],
        median: all[all.len() / 2],
    }
}

/// The best times to run a program on a picture of 16 by 16 pixels, and to read
/// the PPM file of a picture, are taken off the time of a program.
fn start_of(encoder: &dyn Encoder, small: &Input, scratch: &Path) -> Result<f64, String> {
    let mut best = f64::INFINITY;
    for _ in 0..20 {
        best = best.min(once(encoder, small, QUALITY, scratch)?.0);
    }
    Ok(best)
}

fn once(
    encoder: &dyn Encoder,
    input: &Input,
    quality: u32,
    scratch: &Path,
) -> Result<(f64, usize), String> {
    let source = Source {
        picture: &input.picture,
        ppm: &input.path,
    };
    let (time, size) = encoder.time(&source, quality, scratch)?;
    Ok((time.as_secs_f64() * 1000.0, size))
}

pub fn run(arguments: &Arguments) -> Result<(), String> {
    let rounds = arguments.rounds.unwrap_or(ROUNDS);
    let quality = arguments.quality.unwrap_or(QUALITY);
    let threads = arguments.threads.unwrap_or(1);
    let (mut encoders, missing) = encoders::timed(threads)?;
    for line in &missing {
        println!("Left out: {line}");
    }
    if !arguments.only.is_empty() {
        encoders.retain(|encoder| {
            let name = encoder.name();
            name == YARDSTICK || arguments.only.iter().any(|part| name.contains(&**part))
        });
    }
    let folder = env::temp_dir().join(format!("jpeg-turbo-bench-{}", process::id()));
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let result = measure(arguments, &encoders, rounds, quality, &folder);
    let _ = fs::remove_dir_all(&folder);
    let (all, tsv) = result?;
    arguments.write_tsv(&tsv)?;

    println!(
        "{} pictures, quality {quality}, {rounds} rounds, {threads} thread(s) for jpeg-turbo\n\n\
         | Encoder | Best ms | Median ms | Best, `{YARDSTICK}` = 1 | Bytes per picture \
         | Allocated bytes per pixel | Estimate / allocated |\n\
         | --- | --: | --: | --: | --: | --: | --: |",
        arguments.paths.len()
    );
    let yardstick = encoders
        .iter()
        .position(|encoder| encoder.name() == YARDSTICK)
        .ok_or("the yardstick is not there")?;
    for (encoder, of) in encoders.iter().zip(&all) {
        let count = of.len() as f64;
        let mean = |value: &dyn Fn(&Outcome) -> f64| of.iter().map(value).sum::<f64>() / count;
        let ratio = of
            .iter()
            .zip(&all[yardstick])
            .map(|(one, unit)| (one.times.best / unit.times.best).ln())
            .sum::<f64>();
        let memory = if of.iter().all(|outcome| outcome.memory.is_some()) {
            let part =
                |value: fn((f64, f64)) -> f64| mean(&|outcome| outcome.memory.map_or(0.0, value));
            format!("{:.2} | {:.2}", part(|m| m.0), part(|m| m.1))
        } else {
            " | ".into()
        };
        println!(
            "| {} | {:.2} | {:.2} | {:.2} | {:.0} | {memory} |",
            encoder.name(),
            mean(&|outcome| outcome.times.best),
            mean(&|outcome| outcome.times.median),
            (ratio / count).exp(),
            mean(&|outcome| outcome.bytes as f64),
        );
    }
    Ok(())
}

struct Outcome {
    times: Times,
    bytes: usize,
    /// Bytes allocated for a pixel, and the estimate as a multiple of them.
    memory: Option<(f64, f64)>,
}

/// For each encoder what it took for each picture.
fn measure(
    arguments: &Arguments,
    encoders: &[Box<dyn Encoder>],
    rounds: usize,
    quality: u32,
    folder: &Path,
) -> Result<(Vec<Vec<Outcome>>, String), String> {
    let output = folder.join("out.jpg");
    let small = Input {
        path: folder.join("small.ppm"),
        picture: Picture {
            width: 16,
            height: 16,
            color: Color::Rgb,
            samples: vec![128; 16 * 16 * 3],
        },
    };
    let file = [&b"P6\n16 16\n255\n"[..], &small.picture.samples].concat();
    fs::write(&small.path, file).map_err(|e| e.to_string())?;
    let mut starts = Vec::new();
    for encoder in encoders {
        starts.push(if encoder.is_program() {
            start_of(encoder.as_ref(), &small, &output)?
        } else {
            0.0
        });
    }

    let mut all: Vec<Vec<Outcome>> = encoders.iter().map(|_| Vec::new()).collect();
    let mut tsv = String::from("file\tencoder\tround\tms\n");
    for path in &arguments.paths {
        let input = read(path)?;
        let mut reading = f64::INFINITY;
        for _ in 0..rounds {
            let start = Instant::now();
            fs::read(path).map_err(|e| e.to_string())?;
            reading = reading.min(milliseconds(start));
        }
        let mut taken = vec![Vec::new(); encoders.len()];
        let mut sizes = vec![0; encoders.len()];
        // The encoders take turns, so that what else the machine does falls on
        // all of them.
        for round in 0..rounds {
            for (at, encoder) in encoders.iter().enumerate() {
                let (time, size) = once(encoder.as_ref(), &input, quality, &output)?;
                let less = if encoder.is_program() {
                    starts[at] + reading
                } else {
                    0.0
                };
                let time = (time - less).max(0.0);
                taken[at].push(time);
                sizes[at] = size;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let _ = writeln!(tsv, "{name}\t{}\t{round}\t{time:.4}", encoder.name());
            }
        }
        let pixels = (input.picture.width * input.picture.height) as f64;
        for (at, taken) in taken.into_iter().enumerate() {
            let source = Source {
                picture: &input.picture,
                ppm: &input.path,
            };
            let memory = encoders[at].memory(&source, quality);
            all[at].push(Outcome {
                times: times(taken),
                bytes: sizes[at],
                memory: memory
                    .map(|(most, estimate)| (most as f64 / pixels, estimate as f64 / most as f64)),
            });
        }
    }
    Ok((all, tsv))
}
