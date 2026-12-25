//! `oracle compare` reports where this crate's decoder and libjpeg-turbo's
//! differ, and `oracle generate` makes files to compare them on. The README
//! describes both.

mod generate;

use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use oracle::{
    Color, Difference, compare, files,
    frame::Frame,
    here::{self, Mode},
    reference::{Decoded, Library},
};

const USAGE: &str = "\
oracle compare [--mode whole|rows|banded] [--color auto|grey] [--allow N]
               [--tsv FILE] <file or folder>...
oracle generate <empty folder> <JPEG file>...";

#[derive(Default)]
struct Options {
    mode: Option<Mode>,
    grey: bool,
    allow: Option<u8>,
    tsv: Option<PathBuf>,
    paths: Vec<PathBuf>,
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--mode" => {
                let name = value()?;
                options.mode = Some(Mode::from_name(&name).ok_or(format!("no mode '{name}'"))?);
            }
            "--color" => {
                options.grey = match value()?.as_str() {
                    "auto" => false,
                    "grey" => true,
                    other => return Err(format!("no color '{other}'")),
                };
            }
            "--allow" => {
                options.allow = Some(value()?.parse().map_err(|_| "--allow takes 0 to 255")?);
            }
            "--tsv" => options.tsv = Some(value()?.into()),
            _ if arg.starts_with("--") => return Err(format!("no option '{arg}'")),
            _ => options.paths.push(arg.into()),
        }
    }
    if options.paths.is_empty() {
        return Err("no file or folder".into());
    }
    Ok(options)
}

enum Outcome {
    Compared(Difference),
    /// Both decoded, to pictures of different sizes.
    Sizes(String),
    RefusedHere(String),
    RefusedThere(String),
    RefusedByBoth(String, String),
    TooLarge,
}

struct Row {
    path: PathBuf,
    frame: Frame,
    /// What libjpeg-turbo warned of.
    damage: Option<String>,
    outcome: Outcome,
}

impl Row {
    fn status(&self) -> &'static str {
        match &self.outcome {
            Outcome::Compared(difference) if difference.count() == 0 => "identical",
            Outcome::Compared(_) => "differs",
            Outcome::Sizes(_) => "sizes",
            Outcome::RefusedHere(_) => "refused-here",
            Outcome::RefusedThere(_) => "refused-by-reference",
            Outcome::RefusedByBoth(..) => "refused-by-both",
            Outcome::TooLarge => "too-large",
        }
    }

    /// Whether an intact file is off by more than allowed.
    fn exceeds(&self, allow: u8) -> bool {
        self.damage.is_none()
            && match &self.outcome {
                Outcome::Compared(difference) => difference.largest() > allow,
                Outcome::Sizes(_) | Outcome::RefusedHere(_) => true,
                Outcome::RefusedThere(_) | Outcome::RefusedByBoth(..) | Outcome::TooLarge => false,
            }
    }

    const HEADER: &str = "status\tdamaged\tkind\twidth\theight\trestart\tdiffering\tsamples\t\
        largest\tsum\tby channel (count:largest)\tfirst pixel\terror here\terror or warning there\t\
        path\n";

    fn tsv(&self, text: &mut String) {
        let frame = &self.frame;
        let _ = write!(
            text,
            "{}\t{}\t{}\t{}\t{}\t{}\t",
            self.status(),
            if self.damage.is_some() { "yes" } else { "no" },
            frame.kind(),
            frame.width,
            frame.height,
            frame.restart
        );
        if let Outcome::Compared(difference) = &self.outcome {
            let channels: Vec<String> = difference
                .channels
                .iter()
                .map(|(count, largest)| format!("{count}:{largest}"))
                .collect();
            let first = difference
                .first
                .map_or(String::new(), |(x, y)| format!("{x},{y}"));
            let _ = write!(
                text,
                "{}\t{}\t{}\t{}\t{}\t{first}\t",
                difference.count(),
                difference.samples,
                difference.largest(),
                difference.sum,
                channels.join(" ")
            );
        } else {
            text.push_str("\t\t\t\t\t\t");
        }
        let warning = self.damage.as_deref().unwrap_or("");
        let (here, there) = match &self.outcome {
            Outcome::RefusedHere(here) | Outcome::Sizes(here) => (here.as_str(), warning),
            Outcome::RefusedThere(there) => ("", there.as_str()),
            Outcome::RefusedByBoth(here, there) => (here.as_str(), there.as_str()),
            Outcome::Compared(_) | Outcome::TooLarge => ("", warning),
        };
        let here = here.replace(['\n', '\t'], " ");
        let _ = writeln!(text, "{here}\t{there}\t{}", self.path.display());
    }
}

fn compare_file(library: &Library, path: &Path, mode: Mode, grey: bool) -> Row {
    let file = fs::read(path).expect("read a file that was listed");
    let frame = Frame::read(&file);
    let color = if grey {
        Color::Grey
    } else {
        Color::of_components(frame.sampling.len())
    };
    let mut damage = None;
    let outcome = match library.decode(&file, color) {
        Decoded::TooLarge => Outcome::TooLarge,
        Decoded::Refused(there) => match here::decode(&file, color, mode) {
            Ok(_) => Outcome::RefusedThere(there),
            Err(here) => Outcome::RefusedByBoth(here, there),
        },
        Decoded::Clean(there) => compare_with(&there, &file, mode),
        Decoded::Damaged(there, warning) => {
            damage = Some(warning);
            compare_with(&there, &file, mode)
        }
    };
    Row {
        path: path.to_path_buf(),
        frame,
        damage,
        outcome,
    }
}

fn compare_with(there: &oracle::Picture, file: &[u8], mode: Mode) -> Outcome {
    match here::decode(file, there.color, mode) {
        Err(here) => Outcome::RefusedHere(here),
        Ok(here) => compare(&here, there).map_or_else(
            || {
                Outcome::Sizes(format!(
                    "{}x{} here, {}x{} there",
                    here.width, here.height, there.width, there.height
                ))
            },
            Outcome::Compared,
        ),
    }
}

/// What is said about the files of one kind.
#[derive(Default)]
struct Group {
    files: usize,
    identical: usize,
    differ: usize,
    refused_here: usize,
    refused_there: usize,
    refused_by_both: usize,
    too_large: usize,
    differing: usize,
    samples: usize,
    largest: u8,
}

impl Group {
    fn add(&mut self, row: &Row) {
        self.files += 1;
        match &row.outcome {
            Outcome::Compared(difference) => {
                if difference.count() == 0 {
                    self.identical += 1;
                } else {
                    self.differ += 1;
                }
                self.differing += difference.count();
                self.samples += difference.samples;
                self.largest = self.largest.max(difference.largest());
            }
            Outcome::Sizes(_) => self.differ += 1,
            Outcome::RefusedHere(_) => self.refused_here += 1,
            Outcome::RefusedThere(_) => self.refused_there += 1,
            Outcome::RefusedByBoth(..) => self.refused_by_both += 1,
            Outcome::TooLarge => self.too_large += 1,
        }
    }

    fn print(&self, name: &str) {
        let share = 100.0 * self.differing as f64 / self.samples.max(1) as f64;
        println!(
            "  {name:<44} {:>5} files {:>5} identical {:>5} differ (largest {:>3}, {share:>6.2}% of samples)  \
             refused: {} here, {} there, {} both{}",
            self.files,
            self.identical,
            self.differ,
            self.largest,
            self.refused_here,
            self.refused_there,
            self.refused_by_both,
            if self.too_large == 0 {
                String::new()
            } else {
                format!("; {} too large", self.too_large)
            }
        );
    }
}

fn summarize(name: &str, rows: &[Row]) {
    println!("{name}");
    let mut kinds: BTreeMap<String, Group> = BTreeMap::new();
    let (mut intact, mut damaged) = (Group::default(), Group::default());
    for row in rows {
        if row.damage.is_some() {
            damaged.add(row);
        } else {
            intact.add(row);
            kinds.entry(row.frame.kind()).or_default().add(row);
        }
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by_key(|(_, group)| std::cmp::Reverse(group.differ + group.refused_here));
    for (kind, group) in &kinds {
        group.print(kind);
    }
    intact.print("all but damaged files");
    if damaged.files != 0 {
        damaged.print("damaged files");
    }
}

fn compare_folders(options: &Options) -> Result<ExitCode, String> {
    let library = Library::from_environment()?;
    let mode = options.mode.unwrap_or(Mode::Whole);
    std::panic::set_hook(Box::new(|_| {}));
    let mut tsv = String::from(Row::HEADER);
    let mut exceeding = 0;
    for path in &options.paths {
        let files = files::jpegs(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if files.is_empty() {
            return Err(format!("{}: no JPEG file", path.display()));
        }
        let next = AtomicUsize::new(0);
        let rows = Mutex::new(Vec::new());
        let threads = thread::available_parallelism().map_or(1, |n| n.get().min(6));
        thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while let Some(file) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let row = compare_file(&library, file, mode, options.grey);
                        rows.lock().unwrap().push(row);
                    }
                });
            }
        });
        let mut rows = rows.into_inner().unwrap();
        rows.sort_by(|a, b| a.path.cmp(&b.path));
        summarize(&format!("{} ({})", path.display(), mode.name()), &rows);
        for row in &rows {
            row.tsv(&mut tsv);
            if options.allow.is_some_and(|allow| row.exceeds(allow)) {
                exceeding += 1;
                println!("  over the limit: {}: {}", row.path.display(), row.status());
            }
        }
    }
    if let Some(file) = &options.tsv {
        fs::write(file, tsv).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(if exceeding == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let result = match args.next().as_deref() {
        Some("compare") => options(args).and_then(|options| compare_folders(&options)),
        Some("generate") => generate::generate(&args.map(PathBuf::from).collect::<Vec<_>>())
            .map(|()| ExitCode::SUCCESS),
        _ => Err(USAGE.into()),
    };
    result.unwrap_or_else(|error| {
        eprintln!("oracle: {error}");
        ExitCode::from(2)
    })
}
