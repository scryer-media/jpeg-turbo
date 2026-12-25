//! Why a picture was not decoded.

use std::fmt;

use super::DecodeLimits;

/// Why a picture was not read or decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DecodeError {
    /// The file does not start as a JPEG file does.
    NotJpeg,
    /// The file ends before the picture does.
    Truncated,
    /// The file breaks the JPEG format.
    Malformed(Malformed),
    /// The file is well formed, but uses something this crate does not read.
    Unsupported(Unsupported),
    /// The file has more of something than [`DecodeLimits`] allow.
    TooMany(Limit),
    /// The picture is larger than [`DecodeLimits`] allow.
    TooLarge {
        /// The width of the picture.
        width: u32,
        /// The height of the picture.
        height: u32,
        /// The limits it was held against.
        limits: DecodeLimits,
    },
    /// The decode may take more memory than [`DecodeLimits`] allow.
    TooMuchMemory {
        /// The bytes it may take, as
        /// [`Still::memory_estimate`](crate::Still::memory_estimate) gives
        /// them.
        estimate: u64,
        /// The limits they were held against.
        limits: DecodeLimits,
    },
    /// There is no memory for the pixels.
    OutOfMemory,
    /// The buffer for the pixels has the wrong size.
    BufferLength {
        /// The bytes the picture needs.
        expected: usize,
        /// The bytes the buffer holds.
        actual: usize,
    },
}

/// The part of a file that breaks the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Malformed {
    /// A segment is shorter than its fixed part, or stands where it may not.
    Segment,
    /// The frame header is missing, is there twice or contradicts itself.
    Frame,
    /// A scan header contradicts itself or the frame.
    Scan,
    /// A quantization table is missing or cannot be read.
    QuantizationTable,
    /// A Huffman table is missing, or it or a code read with it is not valid.
    Huffman,
    /// The coded picture data is damaged.
    Data,
}

/// What a file uses that this crate does not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Unsupported {
    /// Lossless coding.
    Lossless,
    /// Arithmetic coding.
    Arithmetic,
    /// Hierarchical coding, in frames that add to each other.
    Hierarchical,
    /// Samples of this many bits; only 8 are read.
    Precision(u8),
    /// This many components; 1, 3 and 4 are read.
    Components(u8),
    /// Sampling factors that cannot be brought to one size.
    Sampling,
    /// Components that are in no known colour space.
    Color,
    /// A height given after the picture data.
    LateHeight,
}

/// What [`DecodeLimits`] bound the number of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Limit {
    /// Scans.
    Scans,
    /// Bytes of application and comment segments.
    MetadataBytes,
    /// Segments of extended XMP. At most 256 are read, whatever the limits.
    ExtendedXmp,
}

impl From<Malformed> for DecodeError {
    fn from(malformed: Malformed) -> Self {
        Self::Malformed(malformed)
    }
}

impl From<Unsupported> for DecodeError {
    fn from(unsupported: Unsupported) -> Self {
        Self::Unsupported(unsupported)
    }
}

impl From<Limit> for DecodeError {
    fn from(limit: Limit) -> Self {
        Self::TooMany(limit)
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Malformed(malformed) => Some(malformed),
            Self::Unsupported(unsupported) => Some(unsupported),
            _ => None,
        }
    }
}

impl std::error::Error for Malformed {}
impl std::error::Error for Unsupported {}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotJpeg => f.write_str("not a JPEG file"),
            Self::Truncated => f.write_str("JPEG file is cut short"),
            Self::Malformed(_) => f.write_str("malformed JPEG"),
            Self::Unsupported(_) => f.write_str("unsupported JPEG"),
            Self::TooMany(limit) => write!(f, "JPEG file has too many {limit}"),
            Self::TooLarge {
                width,
                height,
                limits,
            } => {
                write!(
                    f,
                    "JPEG picture of {width}x{height} exceeds the limit of {} pixels",
                    limits.max_pixels()
                )?;
                if limits.max_width() != u32::MAX {
                    write!(f, ", width {}", limits.max_width())?;
                }
                if limits.max_height() != u32::MAX {
                    write!(f, ", height {}", limits.max_height())?;
                }
                Ok(())
            }
            Self::TooMuchMemory { estimate, limits } => write!(
                f,
                "decoding the JPEG picture may take {estimate} bytes, over the limit of {}",
                limits.max_memory()
            ),
            Self::OutOfMemory => f.write_str("out of memory while decoding JPEG"),
            Self::BufferLength { expected, actual } => write!(
                f,
                "JPEG output buffer holds {actual} bytes, the picture needs {expected}"
            ),
        }
    }
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Segment => "a segment is too short or out of place",
            Self::Frame => "the frame header is missing or not valid",
            Self::Scan => "a scan header is not valid",
            Self::QuantizationTable => "a quantization table is missing or not valid",
            Self::Huffman => "a Huffman table or code is missing or not valid",
            Self::Data => "the picture data is damaged",
        })
    }
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lossless => f.write_str("lossless coding"),
            Self::Arithmetic => f.write_str("arithmetic coding"),
            Self::Hierarchical => f.write_str("hierarchical coding"),
            Self::Precision(bits) => write!(f, "samples of {bits} bits"),
            Self::Components(count) => write!(f, "{count} components"),
            Self::Sampling => f.write_str("these sampling factors"),
            Self::Color => f.write_str("this colour space"),
            Self::LateHeight => f.write_str("a height given after the picture data"),
        }
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Scans => "scans",
            Self::MetadataBytes => "bytes of metadata",
            Self::ExtendedXmp => "segments of extended XMP",
        })
    }
}
