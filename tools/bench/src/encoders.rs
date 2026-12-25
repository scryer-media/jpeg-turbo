//! The encoders that are compared.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use jpeg_oracle::reference;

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
}

/// This crate's encoder, in each setting that is measured. There is none yet:
/// one is a type that implements [`Encoder`] on `source.picture`.
fn here() -> Vec<Box<dyn Encoder>> {
    Vec::new()
}

/// The encoder every size is given against.
pub const YARDSTICK: &str = "libjpeg-turbo progressive 4:2:0";

/// Every encoder there is, and what is missing for the others.
pub fn all() -> Result<(Vec<Box<dyn Encoder>>, Vec<String>), String> {
    let mut encoders = here();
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
