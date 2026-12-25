//! Makes a set of files that covers what an encoder may write.

use std::{
    cell::Cell,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use oracle::{
    Color, Picture,
    reference::{
        COLORSPACE_CMYK, COLORSPACE_YCCK, Decoded, Library, SUBSAMPLING_420, SUBSAMPLING_444,
        folder,
    },
};

/// One picture smaller than a block, one of odd size, whole blocks, whole
/// units of 4:2:0, a little more than those, an even size whose chroma ends
/// inside a block, one of common shape, and one wider than 4096.
const SIZES: [(usize, usize); 9] = [
    (1, 1),
    (7, 5),
    (8, 8),
    (16, 16),
    (17, 33),
    (33, 17),
    (50, 38),
    (227, 149),
    (4097, 19),
];
const COMMON: (usize, usize) = (227, 149);

/// A name, and the switches of `cjpeg`.
type Choice = (&'static str, &'static [&'static str]);

const LAYOUTS: [Choice; 6] = [
    ("444", &["-sample", "1x1"]),
    ("422", &["-sample", "2x1"]),
    ("420", &["-sample", "2x2"]),
    ("440", &["-sample", "1x2"]),
    ("411", &["-sample", "4x1"]),
    ("grey", &["-grayscale"]),
];
/// Rarely written; at one size and quality.
const UNUSUAL: [Choice; 6] = [
    ("rgb", &["-rgb"]),
    ("410", &["-sample", "4x2"]),
    ("31", &["-sample", "3x1"]),
    ("221111-wide-cb", &["-sample", "2x2,2x1,1x1"]),
    ("222112", &["-sample", "2x2,2x1,1x2"]),
    ("chroma-larger", &["-sample", "1x1,2x2,2x2"]),
];
const CODINGS: [Choice; 3] = [
    ("baseline", &[]),
    ("optimized", &["-optimize"]),
    ("progressive", &["-progressive"]),
];
const RESTARTS: [Choice; 3] = [
    ("", &[]),
    ("-rst-row", &["-restart", "1"]),
    ("-rst-3-units", &["-restart", "3B"]),
];
/// Progressive files that stop before every coefficient is exact, as scripts
/// for `cjpeg`. A decoder may smooth over the blocks of such a file.
const UNFINISHED: [(&str, &str); 3] = [
    ("dc-coarse", "0 1 2: 0 0 0 1;\n"),
    ("dc", "0 1 2: 0 0 0 0;\n"),
    (
        "some-ac",
        "0 1 2: 0 0 0 0;\n0: 1 5 0 2;\n1: 1 5 0 2;\n2: 1 5 0 2;\n",
    ),
];
const QUALITY: i32 = 75;
const QUALITIES: [i32; 6] = [5, 25, 50, 90, 95, 100];

pub fn generate(paths: &[PathBuf]) -> Result<(), String> {
    let [out, sources @ ..] = paths else {
        return Err("generate needs a folder".into());
    };
    if sources.is_empty() {
        return Err("generate needs a JPEG file to take pictures from".into());
    }
    let library = Library::from_environment()?;
    let cjpeg = folder()?.join("cjpeg");
    if !cjpeg.is_file() {
        return Err(format!("{} is not there", cjpeg.display()));
    }
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let made = Cell::new(0);
    for source in sources {
        let file = fs::read(source).map_err(|e| format!("{}: {e}", source.display()))?;
        let Decoded::Clean(whole) = library.decode(&file, Color::Rgb) else {
            return Err(format!("{}: not an intact RGB picture", source.display()));
        };
        let name = source.file_stem().unwrap_or_default().to_string_lossy();
        for (width, height) in SIZES {
            let part = part(&whole, width, height);
            let ppm = ppm(&part);
            let start = format!("{name}-{width}x{height}");
            let write = |layout: &Choice, coding: &Choice, restart: &Choice, quality: i32| {
                let file = format!(
                    "{start}-{}-{}{}-q{quality}.jpg",
                    layout.0, coding.0, restart.0
                );
                let switches = [layout.1, coding.1, restart.1].concat();
                made.set(made.get() + 1);
                run(&cjpeg, &switches, quality, &ppm, &out.join(file))
            };
            for layout in &LAYOUTS {
                for coding in &CODINGS {
                    for restart in &RESTARTS {
                        write(layout, coding, restart, QUALITY)?;
                    }
                    if (width, height) == COMMON {
                        for quality in QUALITIES {
                            write(layout, coding, &RESTARTS[0], quality)?;
                        }
                    }
                }
            }
            if (width, height) == COMMON {
                for layout in &UNUSUAL {
                    for coding in &CODINGS {
                        write(layout, coding, &RESTARTS[0], QUALITY)?;
                    }
                }
            }
            if (width, height) == COMMON {
                for (script, scans) in UNFINISHED {
                    let path = out.join(format!("{script}.scans"));
                    fs::write(&path, scans).map_err(|e| e.to_string())?;
                    let path = path.to_str().ok_or("the folder's name is not UTF-8")?;
                    for sampling in ["1x1", "2x2"] {
                        let file = format!("{start}-unfinished-{script}-{sampling}.jpg");
                        let switches = ["-sample", sampling, "-scans", path];
                        run(&cjpeg, &switches, QUALITY, &ppm, &out.join(file))?;
                        made.set(made.get() + 1);
                    }
                }
            }
            let inks = cmyk(&part);
            for (space, colorspace) in [("cmyk", COLORSPACE_CMYK), ("ycck", COLORSPACE_YCCK)] {
                for (sampling, subsampling) in [("444", SUBSAMPLING_444), ("420", SUBSAMPLING_420)]
                {
                    for (coding, progressive) in [("baseline", false), ("progressive", true)] {
                        let data =
                            library.encode(&inks, colorspace, subsampling, QUALITY, progressive)?;
                        let file = format!("{start}-{space}{sampling}-{coding}-q{QUALITY}.jpg");
                        fs::write(out.join(file), data).map_err(|e| e.to_string())?;
                        made.set(made.get() + 1);
                    }
                }
            }
        }
    }
    println!("{} files in {}", made.get(), out.display());
    Ok(())
}

/// The top left of a picture, which is repeated in mirror image where it is
/// too small.
fn part(whole: &Picture, width: usize, height: usize) -> Picture {
    let mirror = |at: usize, size: usize| {
        let at = at % (2 * size);
        at.min(2 * size - 1 - at)
    };
    let mut samples = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let at = (mirror(y, whole.height) * whole.width + mirror(x, whole.width)) * 3;
            samples.extend_from_slice(&whole.samples[at..at + 3]);
        }
    }
    Picture {
        width,
        height,
        color: Color::Rgb,
        samples,
    }
}

fn ppm(picture: &Picture) -> Vec<u8> {
    let mut file = format!("P6\n{} {}\n255\n", picture.width, picture.height).into_bytes();
    file.extend_from_slice(&picture.samples);
    file
}

/// Separates out the black, stored inverted as Adobe's programs do.
fn cmyk(picture: &Picture) -> Picture {
    let mut samples = Vec::with_capacity(picture.width * picture.height * 4);
    for pixel in picture.samples.chunks_exact(3) {
        let light = pixel[0].max(pixel[1]).max(pixel[2]);
        let ink = |value: u8| u16::from(value) * 255 / u16::from(light.max(1));
        samples.extend(pixel.iter().map(|&value| ink(value) as u8));
        samples.push(light);
    }
    Picture {
        color: Color::Cmyk,
        samples,
        ..*picture
    }
}

fn run(
    cjpeg: &Path,
    switches: &[&str],
    quality: i32,
    ppm: &[u8],
    out: &Path,
) -> Result<(), String> {
    let mut child = Command::new(cjpeg)
        .args(["-quality", &quality.to_string()])
        .args(switches)
        .arg("-outfile")
        .arg(out)
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", cjpeg.display()))?;
    let written = child.stdin.take().expect("a pipe").write_all(ppm);
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() && written.is_ok() {
        Ok(())
    } else {
        Err(format!("cjpeg failed for {}", out.display()))
    }
}
