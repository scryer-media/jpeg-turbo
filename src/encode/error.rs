//! Why a picture was not encoded.

use std::{error::Error, fmt};

use crate::{Channel, Layout};

/// A kind of metadata that a file can hold, for [`EncodeError::MetadataLength`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MetadataKind {
    /// An ICC profile.
    IccProfile,
    /// Exif data.
    Exif,
    /// An XMP packet.
    Xmp,
}

/// Why a picture was not encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EncodeError {
    /// The width or the height is zero or over
    /// [`MAX_DIMENSION`](crate::MAX_DIMENSION).
    Dimensions {
        /// The width asked for.
        width: u32,
        /// The height asked for.
        height: u32,
    },
    /// The quality is not from 1 to 100.
    Quality(u8),
    /// The encoder does not write this layout for a picture in colour, only
    /// 4:4:4, 4:2:2 and 4:2:0.
    Layout(Layout),
    /// The buffer of the pixels has the wrong size.
    BufferLength {
        /// The bytes the picture needs.
        expected: usize,
        /// The bytes the buffer holds.
        actual: usize,
    },
    /// What was pushed to a [`RowEncoder`](crate::RowEncoder) is not whole rows.
    RowLength {
        /// The bytes of one row.
        expected: usize,
        /// The bytes pushed.
        actual: usize,
    },
    /// A [`RowEncoder`](crate::RowEncoder) was pushed more rows than its picture
    /// has, or was finished before it had them all.
    RowCount {
        /// The rows of the picture.
        expected: u32,
        /// The rows there would have been after the push, or those that had
        /// come when it was finished.
        actual: u64,
    },
    /// The rows of a plane are closer together than they are long.
    PlaneStride {
        /// The plane.
        plane: Channel,
        /// The samples in a row.
        width: usize,
        /// The stride given.
        stride: usize,
    },
    /// A plane ends before its last row does.
    PlaneLength {
        /// The plane.
        plane: Channel,
        /// The samples its size and stride call for, at least.
        expected: usize,
        /// The samples it holds.
        actual: usize,
    },
    /// Metadata is longer than a JPEG file can hold.
    MetadataLength {
        /// Which it is.
        metadata: MetadataKind,
        /// The most bytes a file can hold of it.
        limit: usize,
        /// The bytes given.
        actual: usize,
    },
    /// The encode may take more memory than
    /// [`EncodeOptions::with_max_memory`](crate::EncodeOptions::with_max_memory)
    /// allows.
    TooMuchMemory {
        /// The bytes it may take, as
        /// [`EncodeOptions::memory_estimate`](crate::EncodeOptions::memory_estimate)
        /// gives them.
        estimate: u64,
        /// The most bytes it was allowed.
        limit: u64,
    },
    /// There is no memory for the picture.
    OutOfMemory,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Dimensions { width, height } => {
                write!(f, "a JPEG picture cannot be {width}x{height}")
            }
            Self::Quality(quality) => write!(f, "the quality {quality} is not from 1 to 100"),
            Self::Layout(layout) => write!(f, "the layout {layout:?} is not written"),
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
                "the {plane:?} plane is {width} samples wide, more than its stride of {stride}"
            ),
            Self::PlaneLength {
                plane,
                expected,
                actual,
            } => write!(
                f,
                "the {plane:?} plane needs {expected} samples, not {actual}"
            ),
            Self::MetadataLength {
                metadata,
                limit,
                actual,
            } => {
                let name = match metadata {
                    MetadataKind::IccProfile => "ICC profile",
                    MetadataKind::Exif => "Exif data",
                    MetadataKind::Xmp => "XMP packet",
                };
                write!(
                    f,
                    "the {name} is {actual} bytes; a file holds at most {limit}"
                )
            }
            Self::TooMuchMemory { estimate, limit } => write!(
                f,
                "encoding the JPEG picture may take {estimate} bytes, over the limit of {limit}"
            ),
            Self::OutOfMemory => f.write_str("there is not enough memory for the picture"),
        }
    }
}

impl Error for EncodeError {}
