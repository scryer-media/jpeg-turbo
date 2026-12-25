//! Size and quality of what encoders write.

use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    path::Path,
    process::{self, Command},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use jpeg_oracle::{
    Color, Picture,
    reference::{Decoded, Library},
};

use crate::{
    Arguments,
    encoders::{self, Encoder, Source, YARDSTICK},
    quality,
};

const QUALITIES: [u32; 11] = [30, 40, 50, 60, 70, 75, 80, 85, 90, 93, 96];

/// The measured qualities at which sizes are compared.
const PSNR: [f64; 4] = [34.0, 36.0, 38.0, 40.0];
const SSIM: [f64; 4] = [0.93, 0.95, 0.97, 0.98];
const SSIMULACRA2: [f64; 5] = [50.0, 60.0, 70.0, 80.0, 85.0];

/// One file an encoder wrote.
struct Point {
    source: usize,
    encoder: usize,
    quality: u32,
    bytes: usize,
    psnr: f64,
    ssim: f64,
    ssimulacra2: Option<f64>,
}

/// Names a measure and picks it from a point.
type Measure = (&'static str, &'static [f64], fn(&Point) -> Option<f64>);

pub fn run(arguments: &Arguments) -> Result<(), String> {
    let library = Library::from_environment()?;
    let (encoders, missing) = encoders::all()?;
    for line in &missing {
        println!("Left out: {line}");
    }
    if arguments.ssimulacra2.is_none() {
        println!("Left out: SSIMULACRA 2, whose program --ssimulacra2 names");
    }
    let mut pictures = Vec::new();
    for path in &arguments.paths {
        let file = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        pictures.push(ppm(&file).ok_or(format!("{}: not a PPM file", path.display()))?);
    }
    let mut jobs = Vec::new();
    for source in 0..pictures.len() {
        for encoder in 0..encoders.len() {
            jobs.extend(QUALITIES.map(|quality| (source, encoder, quality)));
        }
    }
    let scratch = env::temp_dir().join(format!("jpeg-turbo-bench-{}", process::id()));
    fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let next = AtomicUsize::new(0);
    let points = Mutex::new(Vec::new());
    let threads = thread::available_parallelism().map_or(1, |n| n.get().min(6));
    thread::scope(|scope| {
        for thread in 0..threads {
            let start = scratch.join(thread.to_string());
            let (next, points, jobs) = (&next, &points, &jobs);
            let (pictures, encoders, library) = (&pictures, &encoders, &library);
            scope.spawn(move || {
                while let Some(&(at, encoder, quality)) =
                    jobs.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    let source = Source {
                        picture: &pictures[at],
                        ppm: &arguments.paths[at],
                    };
                    let point = measure(
                        library,
                        encoders[encoder].as_ref(),
                        &source,
                        quality,
                        arguments.ssimulacra2.as_deref(),
                        &start,
                    );
                    let point = point.map(|point| Point {
                        source: at,
                        encoder,
                        ..point
                    });
                    points.lock().unwrap().push(point);
                }
            });
        }
    });
    let _ = fs::remove_dir_all(&scratch);
    let points = points.into_inner().unwrap();
    let mut points = points.into_iter().collect::<Result<Vec<_>, String>>()?;
    points.sort_by_key(|point| (point.source, point.encoder, point.quality));

    let mut tsv = String::from("file\tencoder\tquality\tbytes\tpsnr\tssim\tssimulacra2\n");
    for point in &points {
        let _ = writeln!(
            tsv,
            "{}\t{}\t{}\t{}\t{:.4}\t{:.6}\t{}",
            arguments.paths[point.source].display(),
            encoders[point.encoder].name(),
            point.quality,
            point.bytes,
            point.psnr,
            point.ssim,
            point
                .ssimulacra2
                .map_or(String::new(), |s| format!("{s:.4}"))
        );
    }
    arguments.write_tsv(&tsv)?;

    by_setting(&points, &encoders, &pictures);
    let measures: [Measure; 3] = [
        ("PSNR", &PSNR, |point| Some(point.psnr)),
        ("SSIM", &SSIM, |point| Some(point.ssim)),
        ("SSIMULACRA 2", &SSIMULACRA2, |point| point.ssimulacra2),
    ];
    for measure in measures {
        at_equal_quality(&points, &encoders, pictures.len(), measure);
    }
    Ok(())
}

fn measure(
    library: &Library,
    encoder: &dyn Encoder,
    source: &Source,
    quality: u32,
    ssimulacra2: Option<&Path>,
    scratch: &Path,
) -> Result<Point, String> {
    let file = encoder.encode(source, quality, &scratch.with_extension("jpg"))?;
    let Decoded::Clean(decoded) = library.decode(&file, Color::Rgb) else {
        return Err(format!(
            "{}: libjpeg-turbo does not read the file at quality {quality}",
            encoder.name()
        ));
    };
    let shape = |picture: &Picture| (picture.width, picture.height);
    if shape(&decoded) != shape(source.picture) {
        return Err(format!("{}: another size", encoder.name()));
    }
    let ssimulacra2 = ssimulacra2
        .map(|program| {
            let path = scratch.with_extension("ppm");
            let mut ppm = format!("P6\n{} {}\n255\n", decoded.width, decoded.height).into_bytes();
            ppm.extend_from_slice(&decoded.samples);
            fs::write(&path, ppm).map_err(|e| e.to_string())?;
            score(program, source.ppm, &path)
        })
        .transpose()?;
    Ok(Point {
        source: 0,
        encoder: 0,
        quality,
        bytes: file.len(),
        psnr: quality::psnr(source.picture, &decoded),
        ssim: quality::ssim(source.picture, &decoded),
        ssimulacra2,
    })
}

fn score(program: &Path, original: &Path, decoded: &Path) -> Result<f64, String> {
    let output = Command::new(program)
        .args([original, decoded])
        .output()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.trim().parse().map_err(|_| {
        let errors = String::from_utf8_lossy(&output.stderr);
        format!("{} gave no score: {text}{errors}", program.display())
    })
}

/// What each encoder does with its own quality setting.
fn by_setting(points: &[Point], encoders: &[Box<dyn Encoder>], pictures: &[Picture]) {
    println!(
        "\nMeans over {} pictures at each encoder's own quality setting.\n\n\
         | Encoder | Quality | Bits per pixel | PSNR | SSIM | SSIMULACRA 2 |\n\
         | --- | --: | --: | --: | --: | --: |",
        pictures.len()
    );
    for (encoder, name) in encoders.iter().map(|encoder| encoder.name()).enumerate() {
        for quality in QUALITIES {
            let of: Vec<&Point> = points
                .iter()
                .filter(|point| point.encoder == encoder && point.quality == quality)
                .collect();
            let mean = |value: &dyn Fn(&Point) -> f64| {
                of.iter().map(|point| value(point)).sum::<f64>() / of.len() as f64
            };
            let bits = mean(&|point| {
                let picture = &pictures[point.source];
                point.bytes as f64 * 8.0 / (picture.width * picture.height) as f64
            });
            let score = if of.iter().all(|point| point.ssimulacra2.is_some()) {
                format!("{:.1}", mean(&|point| point.ssimulacra2.unwrap_or(0.0)))
            } else {
                String::new()
            };
            println!(
                "| {name} | {quality} | {bits:.3} | {:.2} | {:.4} | {score} |",
                mean(&|point| point.psnr),
                mean(&|point| point.ssim)
            );
        }
    }
}

/// The size an encoder needs for a measured quality, between the two settings
/// around it; the logarithm of the size is taken as linear in between. A measure
/// may fall at a higher setting, so the last place it is crossed counts.
fn size_at(curve: &[(f64, usize)], target: f64) -> Option<f64> {
    curve.windows(2).rev().find_map(|pair| {
        let [(low, small), (high, large)] = [pair[0], pair[1]];
        (low <= target && target <= high && low < high).then(|| {
            let part = (target - low) / (high - low);
            let (small, large) = ((small as f64).ln(), (large as f64).ln());
            (small + part * (large - small)).exp()
        })
    })
}

fn at_equal_quality(
    points: &[Point],
    encoders: &[Box<dyn Encoder>],
    pictures: usize,
    (name, targets, value): Measure,
) {
    let mut curves: BTreeMap<(usize, usize), Vec<(f64, usize)>> = BTreeMap::new();
    for point in points {
        if let Some(value) = value(point) {
            let curve = curves.entry((point.encoder, point.source)).or_default();
            curve.push((value, point.bytes));
        }
    }
    if curves.is_empty() {
        return;
    }
    let yardstick = encoders
        .iter()
        .position(|encoder| encoder.name() == YARDSTICK)
        .expect("libjpeg-turbo is always there");
    println!(
        "\nSize at equal {name}, `{YARDSTICK}` = 100 (geometric mean; in brackets the pictures \
         that reach the value with both encoders).\n"
    );
    let heads: Vec<String> = targets.iter().map(|target| format!("{target}")).collect();
    println!("| Encoder | {} |", heads.join(" | "));
    println!("| --- |{}", " --: |".repeat(targets.len()));
    for (encoder, name) in encoders.iter().map(|encoder| encoder.name()).enumerate() {
        let cells: Vec<String> = targets
            .iter()
            .map(|&target| {
                let ratios: Vec<f64> = (0..pictures)
                    .filter_map(|source| {
                        let size = |encoder| size_at(&curves[&(encoder, source)], target);
                        Some((size(encoder)? / size(yardstick)?).ln())
                    })
                    .collect();
                if ratios.is_empty() {
                    return "none".into();
                }
                let mean = (ratios.iter().sum::<f64>() / ratios.len() as f64).exp();
                format!("{:.1} ({})", mean * 100.0, ratios.len())
            })
            .collect();
        println!("| {name} | {} |", cells.join(" | "));
    }
}

/// Reads a binary PPM file with 8 bits per sample.
pub fn ppm(file: &[u8]) -> Option<Picture> {
    let mut at = 0;
    let mut word = || {
        loop {
            match file.get(at)? {
                b'#' => at += file[at..].iter().position(|&byte| byte == b'\n')?,
                byte if byte.is_ascii_whitespace() => at += 1,
                _ => break,
            }
        }
        let start = at;
        at += file[at..].iter().position(u8::is_ascii_whitespace)?;
        std::str::from_utf8(&file[start..at]).ok()
    };
    if word()? != "P6" {
        return None;
    }
    let width: usize = word()?.parse().ok()?;
    let height: usize = word()?.parse().ok()?;
    if word()? != "255" {
        return None;
    }
    let size = width.checked_mul(height)?.checked_mul(3)?;
    let samples = file.get(at + 1..)?.get(..size)?.to_vec();
    Some(Picture {
        width,
        height,
        color: Color::Rgb,
        samples,
    })
}
