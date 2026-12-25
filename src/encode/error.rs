//! What can go wrong.

use std::{error::Error, fmt};

/// Metadata that a file can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Metadata {
    IccProfile,
    Exif,
    Xmp,
}

/// Why a picture was not encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// The width and the height must be from 1 to 65535.
    Dimensions { width: u32, height: u32 },
    /// The quality must be from 1 to 100.
    Quality(u8),
    /// The pixels are not as many bytes as the size of the picture needs.
    BufferLength { expected: usize, actual: usize },
    /// The bytes pushed are not whole rows. `expected` is the length of one
    /// row.
    RowLength { expected: usize, actual: usize },
    /// More rows were pushed than the picture has, or too few when it was
    /// finished.
    RowCount { expected: u32, actual: u64 },
    /// The rows of a plane are longer than its stride. The planes are numbered
    /// from 0.
    PlaneStride {
        plane: usize,
        width: usize,
        stride: usize,
    },
    /// A plane has too few samples.
    PlaneLength {
        plane: usize,
        expected: usize,
        actual: usize,
    },
    /// Metadata is longer than a JPEG file can hold.
    MetadataLength {
        metadata: Metadata,
        limit: usize,
        actual: usize,
    },
    /// There is not enough memory for the picture.
    TooLarge,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Dimensions { width, height } => {
                write!(f, "a JPEG picture cannot be {width}x{height}")
            }
            Self::Quality(quality) => write!(f, "the quality {quality} is not from 1 to 100"),
            Self::BufferLength { expected, actual } => {
                write!(f, "the picture needs {expected} bytes, not {actual}")
            }
            Self::RowLength { expected, actual } => {
                write!(f, "{actual} bytes are not whole rows of {expected} bytes")
            }
            Self::RowCount { expected, actual } => {
                write!(f, "the picture has {expected} rows, not {actual}")
            }
            Self::PlaneStride {
                plane,
                width,
                stride,
            } => write!(
                f,
                "plane {plane} is {width} samples wide, more than its stride of {stride}"
            ),
            Self::PlaneLength {
                plane,
                expected,
                actual,
            } => write!(f, "plane {plane} needs {expected} samples, not {actual}"),
            Self::MetadataLength {
                metadata,
                limit,
                actual,
            } => {
                let name = match metadata {
                    Metadata::IccProfile => "ICC profile",
                    Metadata::Exif => "Exif data",
                    Metadata::Xmp => "XMP packet",
                };
                write!(
                    f,
                    "the {name} is {actual} bytes; a file holds at most {limit}"
                )
            }
            Self::TooLarge => f.write_str("there is not enough memory for the picture"),
        }
    }
}

impl Error for EncodeError {}
