//! Pictures that come as planes: what is asked of them, whole and by rows.

use super::{EncodeError, EncodeInput, Subsampling, picture::Picture};
use crate::{Channel, Layout, PlaneRows};

/// One plane of a [`PlanarImage`], 8 bits a sample, row by row.
#[derive(Clone, Copy, Debug)]
#[must_use]
pub struct InputPlane<'a> {
    samples: &'a [u8],
    stride: usize,
}

impl<'a> InputPlane<'a> {
    /// `stride` is the distance between the starts of two rows, in samples.
    /// Samples between the end of a row and the start of the next are not
    /// read, and the last row may end with its last sample.
    pub const fn new(samples: &'a [u8], stride: usize) -> Self {
        Self { samples, stride }
    }
}

/// What the planes of a picture to encode are. Their samples have 8 bits and are
/// what JFIF has: full-range BT.601 luma, and the blue and the red colour
/// difference around 128. Nothing here is checked until the picture is encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[must_use]
pub struct PlanarFormat {
    width: u32,
    height: u32,
    layout: Layout,
}

impl PlanarFormat {
    /// `width` and `height` are those of the picture. The layout is
    /// [`Layout::I420`], [`Layout::I422`], [`Layout::I444`], or
    /// [`Layout::I400`] for a picture in grey; no other is written.
    ///
    /// Where the chroma planes have half the width or the height of the picture,
    /// half of an odd number is rounded up.
    pub const fn new(width: u32, height: u32, layout: Layout) -> Self {
        Self {
            width,
            height,
            layout,
        }
    }

    /// The width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// The height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The planes, and how their chroma is subsampled.
    #[must_use]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    pub(super) const fn input(&self) -> EncodeInput {
        EncodeInput::Planes(self.layout)
    }
}

/// A picture to encode as it is, sample for sample. Nothing here is checked until
/// [`encode_planes`](crate::encode_planes) takes it.
#[derive(Clone, Copy, Debug)]
#[must_use]
pub struct PlanarImage<'a> {
    format: PlanarFormat,
    planes: &'a [InputPlane<'a>],
}

impl<'a> PlanarImage<'a> {
    /// `planes` holds the luma, and unless the layout is [`Layout::I400`] then
    /// the blue and the red colour difference, each of the size that
    /// [`PlanarFormat::new`] says.
    pub const fn new(
        width: u32,
        height: u32,
        layout: Layout,
        planes: &'a [InputPlane<'a>],
    ) -> Self {
        Self {
            format: PlanarFormat::new(width, height, layout),
            planes,
        }
    }

    /// What its planes are.
    pub const fn format(&self) -> &PlanarFormat {
        &self.format
    }
}

/// The planes of a file.
const fn channels(subsampling: Option<Subsampling>) -> &'static [Channel] {
    match subsampling {
        None => &[Channel::Luma],
        Some(_) => &[Channel::Luma, Channel::Cb, Channel::Cr],
    }
}

/// Pixels of the picture to a sample of the plane, across and down.
fn factors(plane: Channel, subsampling: Option<Subsampling>) -> (usize, usize) {
    match plane {
        Channel::Luma => (1, 1),
        _ => subsampling.map_or((1, 1), Subsampling::factors),
    }
}

/// Checks that `samples` hold so many rows, which are `width` samples long and
/// begin `stride` apart.
fn check_samples(
    plane: Channel,
    (width, rows): (usize, usize),
    stride: usize,
    samples: &[u8],
) -> Result<(), EncodeError> {
    if stride < width {
        return Err(EncodeError::PlaneStride {
            plane,
            width,
            stride,
        });
    }
    let Some(before) = rows.checked_sub(1) else {
        return Ok(());
    };
    let expected = stride.saturating_mul(before).saturating_add(width);
    if samples.len() < expected {
        return Err(EncodeError::PlaneLength {
            plane,
            expected,
            actual: samples.len(),
        });
    }
    Ok(())
}

fn check_count(channels: &[Channel], actual: usize) -> Result<(), EncodeError> {
    let expected = channels.len();
    if actual != expected {
        return Err(EncodeError::PlaneCount { expected, actual });
    }
    Ok(())
}

impl PlanarImage<'_> {
    /// Checks the planes for a picture whose size and layout have been checked.
    pub(super) fn check(&self, subsampling: Option<Subsampling>) -> Result<(), EncodeError> {
        let PlanarFormat { width, height, .. } = self.format;
        let channels = channels(subsampling);
        check_count(channels, self.planes.len())?;
        for (&channel, plane) in channels.iter().zip(self.planes) {
            let (across, down) = factors(channel, subsampling);
            let width = (width as usize).div_ceil(across);
            let height = (height as usize).div_ceil(down);
            check_samples(channel, (width, height), plane.stride, plane.samples)?;
        }
        Ok(())
    }

    /// Gives all rows to `picture`. The planes have been checked for it.
    pub(super) fn push_to(&self, picture: &mut Picture<'_>) {
        picture.push_planes(self.format.height as usize, |plane, y| {
            let InputPlane { samples, stride } = self.planes[plane];
            &samples[y * stride..]
        });
    }
}

/// Gives the next rows of all planes to `picture`, or none of them when they are
/// not those.
pub(super) fn push_rows(
    picture: &mut Picture<'_>,
    planes: &[PlaneRows<'_>],
) -> Result<(), EncodeError> {
    let subsampling = picture.subsampling();
    let (width, height) = picture.size();
    let channels = channels(subsampling);
    check_count(channels, planes.len())?;

    // Where the rows of the picture end that these are.
    let taken = picture.rows();
    let after = taken as u64 + planes[0].rows().len() as u64;
    let (_, together) = subsampling.map_or((1, 1), Subsampling::factors);
    let whole = after.next_multiple_of(together as u64).min(height as u64) as usize;
    for (&channel, plane) in channels.iter().zip(planes) {
        if plane.channel() != channel {
            return Err(EncodeError::PlaneChannel {
                expected: channel,
                actual: plane.channel(),
            });
        }
        let (across, down) = factors(channel, subsampling);
        let width = width.div_ceil(across);
        if plane.width() as usize != width {
            return Err(EncodeError::PlaneWidth {
                plane: channel,
                expected: width as u32,
                actual: plane.width(),
            });
        }
        let first = taken.div_ceil(down);
        if plane.rows().start as usize != first {
            return Err(EncodeError::PlaneStart {
                plane: channel,
                expected: first as u32,
                actual: plane.rows().start,
            });
        }
        if after > height as u64 {
            return Err(EncodeError::RowCount {
                expected: height as u32,
                actual: after,
            });
        }
        let (expected, rows) = (whole.div_ceil(down) - first, plane.rows().len());
        if rows != expected {
            return Err(EncodeError::PlaneRowCount {
                plane: channel,
                expected: expected as u32,
                actual: rows as u32,
            });
        }
        check_samples(channel, (width, rows), plane.stride(), plane.samples())?;
    }
    picture.push_planes(whole, |plane, y| {
        let plane = &planes[plane];
        &plane.samples()[(y - plane.rows().start as usize) * plane.stride()..]
    });
    Ok(())
}
