//! JPEG encoding.
//!
//! A file is made small in four ways, each of which can be turned off:
//!
//! - The levels of a block are chosen by what they cost in bits and in error,
//!   not by rounding alone ([`EncodeOptions::with_trellis`]).
//! - The coefficients are split into several scans, which are coded one after
//!   the other ([`EncodeOptions::with_progressive`]).
//! - Several ways to split them are tried ([`EncodeOptions::with_scans`]).
//! - The Huffman tables are made for the picture
//!   ([`EncodeOptions::with_optimized_huffman`]).
//!
//! [`EncodeOptions::with_effort`] sets all four at once.
//!
//! Without the first, the levels are rounded, or rounded and cleared where the
//! picture hides it ([`EncodeOptions::with_adaptive_quantization`]).
//!
//! Much of this is ported from mozjpeg, whose parameters it has, and the
//! quantization tables are those of jpegli. The files that hold ported code say
//! what it is and where it comes from.

// The constants are kept as jpegli writes them.
#[allow(clippy::excessive_precision, clippy::approx_constant)]
mod adaptive;
mod bits;
mod coding;
mod deringing;
mod entropy;
mod error;
mod fdct;
mod huffman;
// The constants are kept as jpegli writes them.
#[allow(clippy::excessive_precision, clippy::approx_constant)]
mod jpegli;
mod kernels;
mod markers;
mod masks;
mod memory;
mod output;
mod parallel;
mod picture;
mod planar;
mod quant;
mod rows;
mod samples;
mod scans;
mod store;
mod tables;
mod tally;
mod trellis;

pub(crate) use self::kernels::HAS_KERNELS;

use std::io;

pub use self::{
    error::{EncodeError, MetadataKind},
    planar::{InputPlane, PlanarFormat, PlanarImage},
    rows::{RowEncoder, RowWriter},
};
use self::{
    memory::Estimate,
    output::{Held, Output, Written},
    picture::{Picture, Pixels, Whole},
};
use crate::Layout;

/// The coefficients of a block, in zigzag order.
type Block = [i16; 64];

/// The layouts in colour that are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Subsampling {
    I444,
    I422,
    I420,
}

impl Subsampling {
    /// That of a picture in colour with this layout.
    fn of(layout: Layout) -> Result<Self, EncodeError> {
        match layout {
            Layout::I444 => Ok(Self::I444),
            Layout::I422 => Ok(Self::I422),
            Layout::I420 => Ok(Self::I420),
            _ => Err(EncodeError::Layout(layout)),
        }
    }

    /// Luma samples to a chroma sample, across and down.
    const fn factors(self) -> (usize, usize) {
        match self {
            Self::I444 => (1, 1),
            Self::I422 => (2, 1),
            Self::I420 => (2, 2),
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

/// How a progressive file is split into scans. All give the same pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Scans {
    /// The smallest of several ways, for each picture.
    Search,
    /// One way that suits most pictures: the coarse half of the luma
    /// coefficients first, and their two lowest bits in scans of their own.
    Refined,
    /// All bits of a coefficient at once: the DC coefficients, and then of each
    /// component the first eight others and the rest. The fastest to encode and
    /// to decode.
    Simple,
}

/// What a picture comes in as, for [`EncodeOptions::memory_estimate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EncodeInput {
    /// Red, green and blue: [`encode_rgb8`] and [`RowEncoder::rgb8`].
    Rgb8,
    /// Red, green, blue and alpha: [`encode_rgba8`] and [`RowEncoder::rgba8`].
    Rgba8,
    /// Grey: [`encode_gray8`] and [`RowEncoder::gray8`].
    Gray8,
    /// Planes of this layout: [`encode_planes`] and [`RowEncoder::planes`].
    Planes(Layout),
}

impl EncodeInput {
    /// The bytes of a pixel, and 0 for planes.
    fn pixel_bytes(self) -> usize {
        Pixels::of(self).map_or(0, Pixels::bytes)
    }

    /// The subsampling of the file, or `None` for one in grey.
    fn subsampling(self, options: &EncodeOptions<'_>) -> Result<Option<Subsampling>, EncodeError> {
        match self {
            Self::Rgb8 | Self::Rgba8 => options.chosen_subsampling().map(Some),
            Self::Gray8 | Self::Planes(Layout::I400) => Ok(None),
            Self::Planes(layout) => Subsampling::of(layout).map(Some),
        }
    }
}

/// How much work goes into making the file small.
///
/// It stands for the four options that each level names, and changes no other.
/// Times and sizes are against [`Effort::Best`]: the time on one thread at
/// quality 80, and the size of the files that look the same to SSIMULACRA 2.
///
/// The time and the file size at equal SSIMULACRA 2, both next to those of
/// [`Self::Best`], and the memory while encoding a whole picture, in bytes for
/// each pixel in 4:2:0 and in 4:4:4, without the caller's own. Film and series
/// artwork, on one thread, 500 to 3840 pixels wide, and from 2000 wide for the
/// memory:
///
/// | | Time | Size | Memory |
/// | --- | --: | --: | --: |
/// | `Best` | 1 | 100 % | 0.3 to 0.7, 0.4 to 0.8 |
/// | `Balanced` | 0.62 to 0.66 | 101 to 102 % | 0.2 to 0.5, 0.3 to 0.7 |
/// | `Fast` | 0.18 to 0.22 | 105 to 109 % | 0.2 to 0.6, 0.3 to 0.7 |
/// | `Fastest` | 0.11 to 0.14 | 112 to 131 % | 0.1 to 0.4, 0.2 to 0.5 |
///
/// Some of that is the file. Written out as it is made, by [`encode_rgb8_into`]
/// and the like, `Fastest` holds rows alone, 0.05 bytes for each pixel at these
/// sizes. A [`RowEncoder`] and a [`RowWriter`] keep the samples of the picture for
/// the trellis, so with `Best` and `Balanced` they take 1.6 and 3.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Effort {
    /// The smallest file: [trellis](EncodeOptions::with_trellis),
    /// [progressive](EncodeOptions::with_progressive), [`Scans::Search`].
    Best,
    /// Trellis, progressive, [`Scans::Simple`]. The default.
    Balanced,
    /// Progressive, [`Scans::Simple`], and no trellis.
    Fast,
    /// A baseline file with the
    /// [standard Huffman tables](EncodeOptions::with_optimized_huffman) and no
    /// trellis, written as the rows come.
    Fastest,
}

impl Effort {
    /// What [`EncodeOptions::new`] starts with.
    pub const DEFAULT: Self = Self::Balanced;
}

/// How to encode a picture.
///
/// ```
/// use jpeg_turbo::{EncodeOptions, Layout};
///
/// let options = EncodeOptions::new(85)
///     .with_subsampling(Layout::I444)
///     .with_progressive(false);
/// ```
#[derive(Clone, Copy, Debug)]
#[must_use]
pub struct EncodeOptions<'a> {
    quality: u8,
    progressive: bool,
    subsampling: Option<Layout>,
    optimized_huffman: bool,
    trellis: bool,
    adaptive: bool,
    scans: Scans,
    deringing: bool,
    quant_tables: QuantTables,
    restart_interval: u16,
    icc_profile: Option<&'a [u8]>,
    exif: Option<&'a [u8]>,
    xmp: Option<&'a [u8]>,
    threads: u16,
    max_memory: u64,
}

impl<'a> EncodeOptions<'a> {
    /// A file of [`Effort::DEFAULT`] at a quality from 1, the worst, to 100, on
    /// the scale of the [`QuantTables`]. Any other quality is an error when a
    /// picture is encoded.
    pub const fn new(quality: u8) -> Self {
        Self {
            quality,
            // The effort sets these four.
            progressive: true,
            optimized_huffman: true,
            trellis: true,
            scans: Scans::Simple,
            subsampling: None,
            adaptive: false,
            deringing: true,
            quant_tables: QuantTables::Jpegli,
            restart_interval: 0,
            icc_profile: None,
            exif: None,
            xmp: None,
            threads: 1,
            max_memory: u64::MAX,
        }
        .with_effort(Effort::DEFAULT)
    }

    /// Sets how much work goes into making the file small, in place of what was
    /// set before for the trellis, the scans and the Huffman tables. What is set
    /// after this counts.
    ///
    /// ```
    /// use jpeg_turbo::{Effort, EncodeOptions};
    ///
    /// // Baseline and with the trellis.
    /// let options = EncodeOptions::new(85)
    ///     .with_effort(Effort::Balanced)
    ///     .with_progressive(false);
    /// ```
    pub const fn with_effort(self, effort: Effort) -> Self {
        let (trellis, progressive, scans) = match effort {
            Effort::Best => (true, true, Scans::Search),
            Effort::Balanced => (true, true, Scans::Simple),
            Effort::Fast => (false, true, Scans::Simple),
            // The scans are those that would be fast without the rest.
            Effort::Fastest => (false, false, Scans::Simple),
        };
        self.with_trellis(trellis)
            .with_progressive(progressive)
            .with_scans(scans)
            .with_optimized_huffman(!matches!(effort, Effort::Fastest))
    }

    /// Writes a progressive file or a baseline one. A progressive file is smaller and takes longer to encode and to decode.
    pub const fn with_progressive(mut self, progressive: bool) -> Self {
        self.progressive = progressive;
        self
    }

    /// How many chroma samples to keep.
    ///
    /// By default the quality decides: 4:2:0 below 80 and 4:4:4 from 80. At a
    /// low quality the bits that more chroma takes are better spent on luma; at
    /// a high one the loss of chroma would be the largest error left. 4:2:2 is
    /// only written when it is asked for.
    ///
    /// These three are all there are for a picture in colour: with any other
    /// [`Layout`] an encode gives [`EncodeError::Layout`].
    pub const fn with_subsampling(mut self, subsampling: Layout) -> Self {
        self.subsampling = Some(subsampling);
        self
    }

    /// Makes Huffman tables for the picture, or uses those in annex K of the
    /// standard. A progressive file always has tables
    /// of its own.
    ///
    /// A baseline file with the standard tables is written as the rows come,
    /// and takes the least memory.
    pub const fn with_optimized_huffman(mut self, optimized: bool) -> Self {
        self.optimized_huffman = optimized;
        self
    }

    /// Weighs the bits of each coefficient against the error, or rounds to the
    /// nearest level. Without it the file is larger,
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
    /// It takes about 33 bytes per pixel of the width. A row of units is held
    /// until the next is there.
    pub const fn with_adaptive_quantization(mut self, adaptive: bool) -> Self {
        self.adaptive = adaptive;
        self
    }

    /// How a progressive file is split into scans. A baseline file has one.
    pub const fn with_scans(mut self, scans: Scans) -> Self {
        self.scans = scans;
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

    /// Sets the most bytes an encode may allocate. An encode whose
    /// [`memory_estimate`](Self::memory_estimate) is over it is refused with
    /// [`EncodeError::TooMuchMemory`], before memory is taken for the picture.
    /// For a file that is written out the estimate is
    /// [`memory_estimate_into`](Self::memory_estimate_into). `u64::MAX` is no
    /// limit, and the default.
    pub const fn with_max_memory(mut self, max_memory: u64) -> Self {
        self.max_memory = max_memory;
        self
    }

    /// The most bytes that encoding a picture of this size from `input` may have
    /// allocated at one time, the file among them. It leaves out the caller's
    /// own buffers and the stack.
    ///
    /// It is what a picture of the strongest noise may take, by the
    /// quantization tables in use. How long the file gets is the larger part of
    /// it, and the file is there twice in the end if it is baseline with the
    /// standard Huffman tables. Photographs take far less, most of them less than
    /// a fifth, unless a [`RowEncoder`] keeps their samples for the trellis. [`memory_estimate_into`](Self::memory_estimate_into)
    /// is for a file that is not held.
    ///
    /// A picture made for it can give a file a little longer than is thought
    /// here, one that has more bytes of ones than chance gives. With a
    /// [limit](Self::with_max_memory) such a file ends in
    /// [`EncodeError::OutOfMemory`] instead of taking more.
    ///
    /// # Errors
    ///
    /// Those an encode with these options and this size gives before it looks at
    /// the picture: [`EncodeError::Dimensions`], [`EncodeError::Quality`],
    /// [`EncodeError::Layout`] and [`EncodeError::MetadataLength`], and
    /// [`EncodeError::OutOfMemory`] for more bytes than an address of this
    /// processor can tell apart.
    /// [`with_max_memory`](Self::with_max_memory) is not looked at.
    pub fn memory_estimate(
        &self,
        width: u32,
        height: u32,
        input: EncodeInput,
    ) -> Result<u64, EncodeError> {
        let (width, height) = self.check(width, height)?;
        self.estimate(width, height, input.subsampling(self)?, true)
            .map(|estimate| estimate.most)
    }

    /// The same for a file that is not held but written out, by
    /// [`encode_rgb8_into`] and the functions like it or a [`RowWriter`].
    ///
    /// # Errors
    ///
    /// Those of [`memory_estimate`](Self::memory_estimate).
    pub fn memory_estimate_into(
        &self,
        width: u32,
        height: u32,
        input: EncodeInput,
    ) -> Result<u64, EncodeError> {
        let (width, height) = self.check(width, height)?;
        self.estimate(width, height, input.subsampling(self)?, false)
            .map(|estimate| estimate.most)
    }

    fn estimate(
        &self,
        width: u16,
        height: u16,
        subsampling: Option<Subsampling>,
        is_held: bool,
    ) -> Result<Estimate, EncodeError> {
        memory::estimate(self, width.into(), height.into(), subsampling, is_held)
            .ok_or(EncodeError::OutOfMemory)
    }

    fn chosen_subsampling(&self) -> Result<Subsampling, EncodeError> {
        match self.subsampling {
            Some(layout) => Subsampling::of(layout),
            None if self.quality >= 80 => Ok(Subsampling::I444),
            None => Ok(Subsampling::I420),
        }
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

    /// Checks everything but the pixels, holds the encode to the limit, and
    /// takes the memory for it. `is_whole` says that the picture stays there.
    /// The file goes to `out`.
    fn picture(
        &self,
        width: u32,
        height: u32,
        input: EncodeInput,
        is_whole: bool,
        out: &mut dyn Output,
    ) -> Result<Picture<'a>, EncodeError> {
        let (width, height) = self.check(width, height)?;
        let subsampling = input.subsampling(self)?;
        if self.max_memory != u64::MAX {
            let is_held = out.is_held();
            let Estimate { most, file } = self.estimate(width, height, subsampling, is_held)?;
            out.limit(file);
            let estimate = most;
            if estimate > self.max_memory {
                return Err(EncodeError::TooMuchMemory {
                    estimate,
                    limit: self.max_memory,
                });
            }
        }
        Picture::new(self, width, height, subsampling, is_whole)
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
    encode(pixels, width, height, options, EncodeInput::Rgb8)
}

/// Encodes red, green, blue and alpha, row by row. A JPEG file has no alpha: it
/// is ignored, and the colour under transparent pixels is encoded as it is.
pub fn encode_rgba8(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
) -> Result<Vec<u8>, EncodeError> {
    encode(pixels, width, height, options, EncodeInput::Rgba8)
}

/// Encodes grey, row by row, as a file with one component.
pub fn encode_gray8(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
) -> Result<Vec<u8>, EncodeError> {
    encode(pixels, width, height, options, EncodeInput::Gray8)
}

/// Encodes as [`encode_rgb8`] does, and writes the file to `out`.
///
/// Scans are written as they are made, and a baseline file with the
/// [standard Huffman tables](EncodeOptions::with_optimized_huffman) as the rows
/// are coded, some ten thousand bytes at a time. So the memory for the file is
/// saved: [`EncodeOptions::memory_estimate_into`] says how much is left. After an
/// error a part of the file may have been written. `out` is not flushed.
///
/// ```
/// use jpeg_turbo::{Effort, EncodeOptions, encode_rgb8_into};
///
/// let pixels = [200, 120, 40].repeat(64 * 48);
/// let options = EncodeOptions::new(80).with_effort(Effort::Fastest);
/// let mut file = Vec::new(); // or a `File`, or any other writer
/// encode_rgb8_into(&pixels, 64, 48, &options, &mut file)?;
/// # assert_eq!(file, jpeg_turbo::encode_rgb8(&pixels, 64, 48, &options)?);
/// # Ok::<(), jpeg_turbo::EncodeError>(())
/// ```
pub fn encode_rgb8_into(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
    out: impl io::Write,
) -> Result<(), EncodeError> {
    let out = &mut Written(out);
    encode_to(pixels, width, height, options, EncodeInput::Rgb8, out)
}

/// Encodes as [`encode_rgba8`] does, and writes the file to `out`.
/// [`encode_rgb8_into`] says more.
pub fn encode_rgba8_into(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
    out: impl io::Write,
) -> Result<(), EncodeError> {
    let out = &mut Written(out);
    encode_to(pixels, width, height, options, EncodeInput::Rgba8, out)
}

/// Encodes as [`encode_gray8`] does, and writes the file to `out`.
/// [`encode_rgb8_into`] says more.
pub fn encode_gray8_into(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
    out: impl io::Write,
) -> Result<(), EncodeError> {
    let out = &mut Written(out);
    encode_to(pixels, width, height, options, EncodeInput::Gray8, out)
}

fn encode(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
    input: EncodeInput,
) -> Result<Vec<u8>, EncodeError> {
    let mut file = Held::new();
    encode_to(pixels, width, height, options, input, &mut file)?;
    file.file()
}

fn encode_to(
    pixels: &[u8],
    width: u32,
    height: u32,
    options: &EncodeOptions<'_>,
    input: EncodeInput,
    out: &mut dyn Output,
) -> Result<(), EncodeError> {
    options.check(width, height)?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|count| count.checked_mul(input.pixel_bytes()))
        .ok_or(EncodeError::OutOfMemory)?;
    if pixels.len() != expected {
        return Err(EncodeError::BufferLength {
            expected,
            actual: pixels.len(),
        });
    }
    let of = Pixels::of(input).ok_or(EncodeError::Input(input))?;
    let mut picture = options.picture(width, height, input, true, out)?;
    let whole = Whole::Pixels(pixels, of);
    picture.push_whole(whole, out)?;
    picture.finish(Some(whole), out)
}

/// Encodes planes as they are, without converting or scaling them, as a file
/// with their layout. [`EncodeOptions::with_subsampling`] does nothing.
///
/// [`RowEncoder::planes`] takes them a few rows at a time.
///
/// ```
/// use jpeg_turbo::{EncodeOptions, InputPlane, Layout, PlanarImage, encode_planes};
///
/// // 4:2:0, each plane without a gap between its rows.
/// let luma = vec![90; 64 * 48];
/// let chroma = vec![128; 32 * 24];
/// let planes = [
///     InputPlane::new(&luma, 64),
///     InputPlane::new(&chroma, 32),
///     InputPlane::new(&chroma, 32),
/// ];
/// let image = PlanarImage::new(64, 48, Layout::I420, &planes);
/// let file = encode_planes(&image, &EncodeOptions::new(80))?;
/// # Ok::<(), jpeg_turbo::EncodeError>(())
/// ```
pub fn encode_planes(
    image: &PlanarImage<'_>,
    options: &EncodeOptions<'_>,
) -> Result<Vec<u8>, EncodeError> {
    let mut file = Held::new();
    encode_planes_to(image, options, &mut file)?;
    file.file()
}

/// Encodes as [`encode_planes`] does, and writes the file to `out`.
/// [`encode_rgb8_into`] says more.
pub fn encode_planes_into(
    image: &PlanarImage<'_>,
    options: &EncodeOptions<'_>,
    out: impl io::Write,
) -> Result<(), EncodeError> {
    encode_planes_to(image, options, &mut Written(out))
}

fn encode_planes_to(
    image: &PlanarImage<'_>,
    options: &EncodeOptions<'_>,
    out: &mut dyn Output,
) -> Result<(), EncodeError> {
    let format = image.format();
    let (width, height, input) = (format.width(), format.height(), format.input());
    options.check(width, height)?;
    image.check(input.subsampling(options)?)?;
    let mut picture = options.picture(width, height, input, true, out)?;
    let whole = Whole::Planes(image);
    picture.push_whole(whole, out)?;
    picture.finish(Some(whole), out)
}
