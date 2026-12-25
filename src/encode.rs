//! JPEG encoding.
//!
//! A file is made small in four ways, each of which can be turned off:
//!
//! - The levels of a block are chosen by what they cost in bits and in error,
//!   not by rounding alone ([`EncodeOptions::with_trellis`]).
//! - The coefficients are split into several scans, which are coded one after
//!   the other ([`EncodeOptions::with_progressive`]).
//! - Several ways to split them are tried
//!   ([`EncodeOptions::with_scan_search`]).
//! - The Huffman tables are made for the picture
//!   ([`EncodeOptions::with_optimized_huffman`]).
//!
//! Without the first, the levels are rounded, or rounded and cleared where the
//! picture hides it ([`EncodeOptions::with_adaptive_quantization`]).
//!
//! Much of this is ported from mozjpeg, whose parameters it has, and the
//! quantization tables are those of jpegli. The files that hold ported code say
//! what it is and where it comes from.

mod adaptive;
mod bits;
mod deringing;
mod entropy;
mod error;
mod fdct;
mod huffman;
mod jpegli;
mod kernels;
mod markers;
mod masks;
mod memory;
mod parallel;
mod picture;
mod quant;
mod rows;
mod samples;
mod scans;
mod tables;
mod tally;
mod trellis;

use self::picture::{Picture, Pixels};
pub use self::{
    error::{EncodeError, Metadata},
    rows::RowEncoder,
};

/// The coefficients of a block, in zigzag order.
type Block = [i16; 64];

/// How many chroma samples a picture in colour has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Subsampling {
    /// 4:4:4, as many as there are pixels.
    S444,
    /// 4:2:2, half the width.
    S422,
    /// 4:2:0, half the width and half the height.
    S420,
}

impl Subsampling {
    /// Luma samples to a chroma sample, across and down.
    const fn factors(self) -> (usize, usize) {
        match self {
            Self::S444 => (1, 1),
            Self::S422 => (2, 1),
            Self::S420 => (2, 2),
        }
    }
}

/// The tables that say how coarse each frequency is, before they are scaled by
/// the quality.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum QuantTables {
    /// The tables in annex K of the JPEG standard, which libjpeg uses.
    AnnexK,
    /// The table mozjpeg uses by default, for luma and chroma alike. It keeps
    /// more of the chroma than [`QuantTables::AnnexK`].
    ImageMagick,
    /// jpegli's tables, one for each component, which differ between 4:2:0 and
    /// the other subsamplings. The quality is on the scale of `cjpegli`, where
    /// the coarse entries grow more slowly than the fine ones as it falls.
    ///
    /// Of the three these make the smallest file for the same likeness as
    /// SSIMULACRA 2 measures it.
    Jpegli,
}

/// How to encode a picture.
///
/// ```
/// use jpeg_turbo::{EncodeOptions, Subsampling};
///
/// let options = EncodeOptions::new(85)
///     .with_subsampling(Subsampling::S444)
///     .with_progressive(false);
/// ```
#[derive(Clone, Copy, Debug)]
#[must_use]
pub struct EncodeOptions<'a> {
    quality: u8,
    progressive: bool,
    subsampling: Option<Subsampling>,
    optimized_huffman: bool,
    trellis: bool,
    adaptive: bool,
    scan_search: bool,
    deringing: bool,
    quant_tables: QuantTables,
    restart_interval: u16,
    icc_profile: Option<&'a [u8]>,
    exif: Option<&'a [u8]>,
    xmp: Option<&'a [u8]>,
    threads: u16,
}

impl<'a> EncodeOptions<'a> {
    /// The smallest file at a quality from 1, the worst, to 100, on the scale
    /// of the [`QuantTables`]. Any other quality is an error when a picture is
    /// encoded.
    pub const fn new(quality: u8) -> Self {
        Self {
            quality,
            progressive: true,
            subsampling: None,
            optimized_huffman: true,
            trellis: true,
            adaptive: false,
            scan_search: true,
            deringing: true,
            quant_tables: QuantTables::Jpegli,
            restart_interval: 0,
            icc_profile: None,
            exif: None,
            xmp: None,
            threads: 1,
        }
    }

    /// Writes a progressive file, which is the default, or a baseline one. A
    /// progressive file is smaller and takes longer to encode and to decode.
    pub const fn with_progressive(mut self, progressive: bool) -> Self {
        self.progressive = progressive;
        self
    }

    /// How many chroma samples to keep.
    ///
    /// By default the quality decides, as in mozjpeg's `cjpeg`: 4:2:0 below
    /// 80, 4:2:2 from 80 and 4:4:4 from 90. At a low quality the bits that
    /// more chroma takes are better spent on luma; at a high one the loss of
    /// chroma would be the largest error left.
    pub const fn with_subsampling(mut self, subsampling: Subsampling) -> Self {
        self.subsampling = Some(subsampling);
        self
    }

    /// Makes Huffman tables for the picture, which is the default, or uses
    /// those in annex K of the standard. A progressive file always has tables
    /// of its own.
    ///
    /// A baseline file with the standard tables is written as the rows come,
    /// and takes the least memory.
    pub const fn with_optimized_huffman(mut self, optimized: bool) -> Self {
        self.optimized_huffman = optimized;
        self
    }

    /// Weighs the bits of each coefficient against the error, which is the
    /// default, or rounds to the nearest level. Without it the file is larger,
    /// a little closer to the picture, and made faster.
    pub const fn with_trellis(mut self, trellis: bool) -> Self {
        self.trellis = trellis;
        self
    }

    /// Clears the small coefficients of a block, the more of them the busier
    /// that part of the picture is, as jpegli does; or rounds alone, which is
    /// the default. It only counts together with `with_trellis(false)`: the
    /// trellis weighs what each block hides itself, and makes smaller files.
    ///
    /// The file becomes smaller and less like the picture. At low qualities that
    /// is a gain over plain rounding at a lower quality still; at high ones, and
    /// in small pictures in 4:2:0, it is a loss.
    ///
    /// It takes about 33 bytes per pixel of the width, and 4 for each block of 8
    /// by 8 pixels of a file that is not written as the rows come. One that is
    /// still holds one row of units, which is written when the next is there.
    pub const fn with_adaptive_quantization(mut self, adaptive: bool) -> Self {
        self.adaptive = adaptive;
        self
    }

    /// Tries several ways to split a progressive file into scans and keeps the
    /// smallest, which is the default, or uses one that suits most pictures.
    /// Both give the same pixels.
    pub const fn with_scan_search(mut self, search: bool) -> Self {
        self.scan_search = search;
        self
    }

    /// Codes white next to an edge as brighter than white, which is the
    /// default. A decoder makes it white again, and there is less ringing
    /// around dark text on white.
    pub const fn with_deringing(mut self, deringing: bool) -> Self {
        self.deringing = deringing;
        self
    }

    /// The quantization tables, [`QuantTables::Jpegli`] by default.
    pub const fn with_quant_tables(mut self, tables: QuantTables) -> Self {
        self.quant_tables = tables;
        self
    }

    /// Writes a restart marker after every `interval` minimum coded units, or
    /// none for 0, which is the default. A decoder can go on at a marker when
    /// data before it is damaged.
    ///
    /// A unit is a block of 8 by 8 samples in a scan of one component, and
    /// otherwise 8 by 8 pixels in 4:4:4, 16 by 8 in 4:2:2 and 16 by 16 in
    /// 4:2:0.
    pub const fn with_restart_interval(mut self, interval: u16) -> Self {
        self.restart_interval = interval;
        self
    }

    /// Stores an ICC profile, which says what the colours are. An empty one is
    /// left out.
    pub fn with_icc_profile(mut self, profile: &'a [u8]) -> Self {
        self.icc_profile = Some(profile).filter(|profile| !profile.is_empty());
        self
    }

    /// Stores Exif data, which starts with its TIFF header; an `Exif\0\0` in
    /// front of that may be there or not. Empty data is left out.
    pub fn with_exif(mut self, exif: &'a [u8]) -> Self {
        self.exif = Some(exif).filter(|exif| !exif.is_empty());
        self
    }

    /// Stores an XMP packet. An empty one is left out.
    pub fn with_xmp(mut self, xmp: &'a [u8]) -> Self {
        self.xmp = Some(xmp).filter(|xmp| !xmp.is_empty());
        self
    }

    /// Encodes on up to `threads` threads, 1 by default; 0 is taken for 1.
    ///
    /// Rows are transformed on one as they come. Once all are there, the levels
    /// are chosen for several rows of blocks at once, and several scans are
    /// coded at once. A baseline file without
    /// [`with_trellis`](Self::with_trellis), and one with the standard Huffman
    /// tables, use one thread. The file is the same for any number.
    pub const fn with_threads(mut self, threads: u16) -> Self {
        self.threads = threads;
        self
    }

    /// The most bytes that encoding a picture in colour of this size holds at
    /// any time, the file among them, without the pixels that come in.
    ///
    /// The coefficients of the picture take two bytes for each sample: per
    /// pixel 6 bytes in 4:4:4, 4 in 4:2:2 and 3 in 4:2:0. A baseline file with
    /// the standard Huffman tables needs only those of one row of minimum coded
    /// units. [`EncodeOptions::with_adaptive_quantization`] adds about 33 bytes
    /// per pixel of the width and, unless the file is written as the rows come,
    /// a sixteenth of a byte per pixel. To this comes what is coded: the file,
    /// and up to one and a half times as much again for the scans that are
    /// tried. How large that is depends on the picture, and is counted here for
    /// one of noise, which takes the most.
    ///
    /// So a picture takes at most this, and a smooth one takes less: at quality
    /// 100 little more than a third of it. With a baseline file of the standard
    /// tables a picture takes little more than its file does. A grey picture
    /// takes less than one in colour.
    #[must_use]
    pub fn memory_estimate(&self, width: u32, height: u32) -> u64 {
        let [width, height] = [width, height].map(|size| size.min(0xFFFF) as usize);
        memory::estimate(self, width, height, self.chosen_subsampling()).unwrap_or(u64::MAX)
    }

    fn chosen_subsampling(&self) -> Subsampling {
        self.subsampling.unwrap_or(match self.quality {
            90.. => Subsampling::S444,
            80.. => Subsampling::S422,
            _ => Subsampling::S420,
        })
    }

    /// Whether the strengths for adaptive quantization are needed.
    const fn is_adaptive(&self) -> bool {
        self.adaptive && !self.trellis
    }

    /// Whether the file is written as the rows come.
    const fn is_direct(&self) -> bool {
        !self.progressive && !self.optimized_huffman
    }

    /// Checks everything but the pixels.
    fn check(&self, width: u32, height: u32) -> Result<(u16, u16), EncodeError> {
        let size = (u16::try_from(width), u16::try_from(height));
        let (Ok(w @ 1..), Ok(h @ 1..)) = size else {
            return Err(EncodeError::Dimensions { width, height });
        };
        if !(1..=100).contains(&self.quality) {
            return Err(EncodeError::Quality(self.quality));
        }
        markers::check(self)?;
        Ok((w, h))
    }
}

/// Encodes red, green and blue, row by row.
///
/// ```
/// use jpeg_turbo::{EncodeOptions, encode_rgb8};
///
/// let pixels = [200, 120, 40].repeat(64 * 48);
/// let file = encode_rgb8(&pixels, 64, 48, &EncodeOptions::new(80))?;
/// # Ok::<(), jpeg_turbo::EncodeError>(())
/// ```
pub fn encode_rgb8(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
) -> Result<Vec<u8>, EncodeError> {
    encode(pixels, width, height, options, Pixels::Rgb)
}

/// Encodes red, green, blue and alpha, row by row. A JPEG file has no alpha: it
/// is ignored, and the colour under transparent pixels is encoded as it is.
pub fn encode_rgba8(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
) -> Result<Vec<u8>, EncodeError> {
    encode(pixels, width, height, options, Pixels::Rgba)
}

/// Encodes grey, row by row, as a file with one component.
pub fn encode_gray8(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
) -> Result<Vec<u8>, EncodeError> {
    encode(pixels, width, height, options, Pixels::Gray)
}

fn encode(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
    kind: Pixels,
) -> Result<Vec<u8>, EncodeError> {
    options.check(width, height)?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|count| count.checked_mul(kind.bytes()))
        .ok_or(EncodeError::TooLarge)?;
    if pixels.len() != expected {
        return Err(EncodeError::BufferLength {
            expected,
            actual: pixels.len(),
        });
    }
    let mut encoder = RowEncoder::new(width, height, options, kind)?;
    encoder.push_rows(pixels)?;
    encoder.finish()
}

/// Samples of one component, row by row.
#[derive(Clone, Copy, Debug)]
pub struct InputPlane<'a> {
    samples: &'a [u8],
    stride: usize,
}

impl<'a> InputPlane<'a> {
    /// Rows that begin `stride` samples apart. The last one may end with its
    /// last sample.
    #[must_use]
    pub const fn new(samples: &'a [u8], stride: usize) -> Self {
        Self { samples, stride }
    }
}

/// A picture as JPEG has it: full-range BT.601 luma, blue chroma and red
/// chroma, each in a plane.
#[derive(Clone, Copy, Debug)]
pub struct InputPlanes<'a> {
    subsampling: Subsampling,
    planes: [InputPlane<'a>; 3],
}

impl<'a> InputPlanes<'a> {
    /// The planes in the order Y, Cb, Cr. Where the chroma planes have half the
    /// width or the height of the picture, half of an odd number is rounded up.
    #[must_use]
    pub const fn new(subsampling: Subsampling, planes: [InputPlane<'a>; 3]) -> Self {
        Self {
            subsampling,
            planes,
        }
    }
}

/// Encodes planes as they are, without converting or scaling them. The planes
/// decide the subsampling, and [`EncodeOptions::with_subsampling`] does
/// nothing.
pub fn encode_ycbcr8_planes(
    planes: &InputPlanes<'_>,
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
) -> Result<Vec<u8>, EncodeError> {
    let (w, h) = options.check(width, height)?;
    let (across, down) = planes.subsampling.factors();
    for (number, plane) in planes.planes.iter().enumerate() {
        let (across, down) = if number == 0 { (1, 1) } else { (across, down) };
        let width = usize::from(w).div_ceil(across);
        let height = usize::from(h).div_ceil(down);
        if plane.stride < width {
            return Err(EncodeError::PlaneStride {
                plane: number,
                width,
                stride: plane.stride,
            });
        }
        let expected = plane
            .stride
            .checked_mul(height - 1)
            .and_then(|before| before.checked_add(width))
            .ok_or(EncodeError::TooLarge)?;
        if plane.samples.len() < expected {
            return Err(EncodeError::PlaneLength {
                plane: number,
                expected,
                actual: plane.samples.len(),
            });
        }
    }
    let mut picture = Picture::new(options, w, h, Some(planes.subsampling))?;
    picture.push_planes(|plane, row| {
        let InputPlane { samples, stride } = planes.planes[plane];
        &samples[row * stride..]
    });
    Ok(picture.finish())
}
