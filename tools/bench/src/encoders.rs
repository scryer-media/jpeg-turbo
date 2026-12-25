//! The encoders that are compared.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use jpeg_oracle::reference::{self, Library};
use jpeg_turbo::{Effort, EncodeInput, EncodeOptions, Scans, Subsampling, encode_rgb8};

use crate::memory;

/// A picture to encode: its samples, and the PPM file they are from.
pub struct Source<'a> {
    pub picture: &'a jpeg_oracle::Picture,
    pub ppm: &'a Path,
}

pub trait Encoder: Sync {
    fn name(&self) -> &str;

    /// Encodes at a quality from 1 to 100. `scratch` names a file that may be
    /// written.
    fn encode(&self, source: &Source, quality: u32, scratch: &Path) -> Result<Vec<u8>, String>;

    /// How long an encode takes that starts with the samples in memory, and the
    /// size of the file. For a program this is the time it runs, from the
    /// outside.
    fn time(
        &self,
        source: &Source,
        quality: u32,
        scratch: &Path,
    ) -> Result<(Duration, usize), String> {
        let start = Instant::now();
        let file = self.encode(source, quality, scratch)?;
        Ok((start.elapsed(), file.len()))
    }

    /// Whether [`Encoder::time`] has the start of a program and its reading and
    /// writing in it.
    fn is_program(&self) -> bool {
        false
    }

    /// The most bytes allocated at one time, and what this crate estimates.
    fn memory(&self, _source: &Source, _quality: u32) -> Option<(usize, u64)> {
        None
    }
}

/// This crate's encoder in one setting.
struct Here {
    name: String,
    subsampling: Subsampling,
    set: Setting,
    threads: u16,
}

type Setting = fn(EncodeOptions<'static>) -> EncodeOptions<'static>;

impl Here {
    fn options(&self, quality: u32) -> EncodeOptions<'static> {
        let options = EncodeOptions::new(quality as u8)
            .with_subsampling(self.subsampling)
            .with_threads(self.threads);
        (self.set)(options)
    }
}

impl Encoder for Here {
    fn name(&self) -> &str {
        &self.name
    }

    fn encode(&self, source: &Source, quality: u32, _scratch: &Path) -> Result<Vec<u8>, String> {
        let picture = source.picture;
        let (width, height) = (picture.width as u32, picture.height as u32);
        encode_rgb8(&picture.samples, width, height, &self.options(quality))
            .map_err(|e| e.to_string())
    }

    fn memory(&self, source: &Source, quality: u32) -> Option<(usize, u64)> {
        let (file, most) = memory::most_during(|| self.encode(source, quality, Path::new("")));
        let picture = source.picture;
        let (width, height) = (picture.width as u32, picture.height as u32);
        file.ok()?;
        let options = self.options(quality);
        let estimate = options.memory_estimate(width, height, EncodeInput::Rgb8);
        Some((most, estimate.ok()?))
    }
}

/// This crate's encoder, in each setting that is measured.
fn here(threads: u16) -> Vec<Box<dyn Encoder>> {
    let settings: [(&str, Setting); 10] = [
        ("search", |options| options.with_effort(Effort::Best)),
        ("balanced", |options| options.with_effort(Effort::Balanced)),
        ("fast", |options| options.with_effort(Effort::Fast)),
        ("fastest", |options| options.with_effort(Effort::Fastest)),
        ("fixed scans", |options| options.with_scans(Scans::Refined)),
        ("baseline trellis", |options| {
            options.with_progressive(false)
        }),
        ("progressive plain", |options| {
            options.with_scans(Scans::Refined).with_trellis(false)
        }),
        ("progressive adaptive", |options| {
            let options = options.with_scans(Scans::Refined).with_trellis(false);
            options.with_adaptive_quantization(true)
        }),
        ("baseline adaptive", |options| {
            let options = options.with_progressive(false).with_trellis(false);
            options.with_adaptive_quantization(true)
        }),
        ("baseline plain", |options| {
            options.with_progressive(false).with_trellis(false)
        }),
    ];
    let mut encoders: Vec<Box<dyn Encoder>> = Vec::new();
    for (setting, set) in settings {
        for (name, subsampling) in [("4:2:0", Subsampling::I420), ("4:4:4", Subsampling::I444)] {
            encoders.push(Box::new(Here {
                name: format!("jpeg-turbo {setting} {name}"),
                subsampling,
                set,
                threads,
            }));
        }
    }
    encoders
}

/// The encoder every size is given against.
pub const YARDSTICK: &str = "libjpeg-turbo progressive 4:2:0";

/// Every encoder there is, and what is missing for the others.
pub fn all() -> Result<(Vec<Box<dyn Encoder>>, Vec<String>), String> {
    let mut encoders = here(1);
    let mut missing = Vec::new();
    let turbo = reference::folder()?.join("cjpeg");
    for (setting, switches) in [
        ("baseline 4:2:0", &["-sample", "2x2"][..]),
        ("progressive 4:2:0", &["-sample", "2x2", "-progressive"]),
        ("progressive 4:4:4", &["-sample", "1x1", "-progressive"]),
    ] {
        add(&mut encoders, &turbo, "libjpeg-turbo", setting, switches)?;
    }
    if let Some(folder) = env::var_os("JPEG_TURBO_MOZJPEG") {
        let program = PathBuf::from(folder).join("cjpeg");
        for (setting, switches) in [
            ("4:2:0", &["-sample", "2x2"][..]),
            ("4:4:4", &["-sample", "1x1"]),
        ] {
            add(&mut encoders, &program, "mozjpeg", setting, switches)?;
        }
    } else {
        missing.push("mozjpeg: JPEG_TURBO_MOZJPEG is not set".into());
    }
    if let Some(folder) = env::var_os("JPEG_TURBO_JPEGLI") {
        let program = PathBuf::from(folder).join("tools/cjpegli");
        for (setting, switches) in [
            ("4:2:0", &["--chroma_subsampling=420"][..]),
            ("4:4:4", &["--chroma_subsampling=444"]),
        ] {
            add(&mut encoders, &program, "jpegli", setting, switches)?;
        }
    } else {
        missing.push("jpegli: JPEG_TURBO_JPEGLI is not set".into());
    }
    Ok((encoders, missing))
}

/// The encoders whose time is taken: this crate's on `threads` threads, and the
/// others on one, in the settings nearest to its own.
pub fn timed(threads: u16) -> Result<(Vec<Box<dyn Encoder>>, Vec<String>), String> {
    let mut encoders = here(threads);
    let mut missing = Vec::new();
    let library = Library::from_environment()?;
    for (setting, subsampling, progressive) in [
        ("progressive 4:2:0", reference::SUBSAMPLING_420, true),
        ("standard tables 4:2:0", reference::SUBSAMPLING_420, false),
        ("standard tables 4:4:4", reference::SUBSAMPLING_444, false),
    ] {
        encoders.push(Box::new(InProcess {
            name: format!("libjpeg-turbo {setting}"),
            library,
            subsampling,
            progressive,
        }));
    }
    let turbo = reference::folder()?.join("cjpeg");
    let settings = [
        ("standard tables 4:2:0, program", &["-sample", "2x2"][..]),
        ("baseline 4:2:0, program", &["-sample", "2x2", "-optimize"]),
        ("baseline 4:4:4, program", &["-sample", "1x1", "-optimize"]),
    ];
    for (setting, switches) in settings {
        add(&mut encoders, &turbo, "libjpeg-turbo", setting, switches)?;
    }
    if let Some(folder) = env::var_os("JPEG_TURBO_MOZJPEG") {
        let program = PathBuf::from(folder).join("cjpeg");
        for (setting, switches) in [
            ("search 4:2:0", &["-sample", "2x2"][..]),
            ("search 4:4:4", &["-sample", "1x1"]),
            ("fixed scans 4:2:0", &["-sample", "2x2", "-fastcrush"]),
            ("baseline trellis 4:2:0", &["-sample", "2x2", "-baseline"]),
            ("baseline trellis 4:4:4", &["-sample", "1x1", "-baseline"]),
            (
                "baseline plain 4:2:0",
                &["-sample", "2x2", "-baseline", "-notrellis"],
            ),
        ] {
            add(&mut encoders, &program, "mozjpeg", setting, switches)?;
        }
    } else {
        missing.push("mozjpeg: JPEG_TURBO_MOZJPEG is not set".into());
    }
    if let Some(folder) = env::var_os("JPEG_TURBO_JPEGLI") {
        let program = PathBuf::from(folder).join("tools/cjpegli");
        for (setting, switches) in [
            ("progressive 4:2:0", &["--chroma_subsampling=420"][..]),
            ("progressive 4:4:4", &["--chroma_subsampling=444"]),
            ("baseline 4:2:0", &["--chroma_subsampling=420", "-p", "0"]),
        ] {
            add(&mut encoders, &program, "jpegli", setting, switches)?;
        }
    } else {
        missing.push("jpegli: JPEG_TURBO_JPEGLI is not set".into());
    }
    Ok((encoders, missing))
}

/// libjpeg-turbo, called through its library.
struct InProcess {
    name: String,
    library: Library,
    subsampling: i32,
    progressive: bool,
}

impl Encoder for InProcess {
    fn name(&self) -> &str {
        &self.name
    }

    fn encode(&self, source: &Source, quality: u32, _scratch: &Path) -> Result<Vec<u8>, String> {
        self.library.encode(
            source.picture,
            reference::COLORSPACE_YCBCR,
            self.subsampling,
            quality as i32,
            self.progressive,
        )
    }
}

fn add(
    encoders: &mut Vec<Box<dyn Encoder>>,
    program: &Path,
    name: &str,
    setting: &str,
    switches: &'static [&'static str],
) -> Result<(), String> {
    if !program.is_file() {
        return Err(format!("{} is not there", program.display()));
    }
    encoders.push(Box::new(Program {
        name: format!("{name} {setting}"),
        program: program.to_path_buf(),
        switches,
    }));
    Ok(())
}

struct Program {
    name: String,
    program: PathBuf,
    switches: &'static [&'static str],
}

impl Encoder for Program {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_program(&self) -> bool {
        true
    }

    fn encode(&self, source: &Source, quality: u32, scratch: &Path) -> Result<Vec<u8>, String> {
        let mut command = Command::new(&self.program);
        if self.program.ends_with("cjpegli") {
            command
                .args([source.ppm, scratch])
                .arg(format!("--quality={quality}"))
                .args(self.switches);
        } else {
            command
                .args(["-quality", &quality.to_string()])
                .args(self.switches)
                .arg("-outfile")
                .args([scratch, source.ppm]);
        }
        let output = command
            .stdout(Stdio::null())
            .output()
            .map_err(|e| format!("{}: {e}", self.program.display()))?;
        if !output.status.success() {
            let text = String::from_utf8_lossy(&output.stderr);
            return Err(format!("{} failed: {text}", self.name));
        }
        fs::read(scratch).map_err(|e| e.to_string())
    }
}
