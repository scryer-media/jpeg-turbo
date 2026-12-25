//! The components of a picture as the file stores them.

use std::{fmt, ops::Range};

use super::{Color, Layout};
use crate::sink::PlaneRows as ComponentRows;

/// What a component of a picture is. A [`Color`] has these, in the order the
/// file has them:
///
/// - [`Color::Gray`] has `Luma`
/// - [`Color::YCbCr`] has `Luma`, `Cb`, `Cr`
/// - [`Color::Rgb`] has `Red`, `Green`, `Blue`
/// - [`Color::Cmyk`] has `Cyan`, `Magenta`, `Yellow`, `Black`
/// - [`Color::Ycck`]: `Luma`, `Cb`, `Cr`, `Black`
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Channel {
    /// Luma, or grey.
    Luma,
    /// The blue colour difference.
    Cb,
    /// The red colour difference.
    Cr,
    /// Red.
    Red,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Cyan ink.
    Cyan,
    /// Magenta ink.
    Magenta,
    /// Yellow ink.
    Yellow,
    /// Black ink.
    Black,
}

impl Channel {
    /// The components of a file with these colours, in its order.
    pub(super) fn all(color: Color) -> &'static [Self] {
        match color {
            Color::Gray => &[Self::Luma],
            Color::YCbCr => &[Self::Luma, Self::Cb, Self::Cr],
            Color::Rgb => &[Self::Red, Self::Green, Self::Blue],
            Color::Cmyk => &[Self::Cyan, Self::Magenta, Self::Yellow, Self::Black],
            Color::Ycck => &[Self::Luma, Self::Cb, Self::Cr, Self::Black],
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Luma => "luma",
            Self::Cb => "Cb",
            Self::Cr => "Cr",
            Self::Red => "red",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Cyan => "cyan",
            Self::Magenta => "magenta",
            Self::Yellow => "yellow",
            Self::Black => "black",
        })
    }
}

/// Some rows of all components of the picture, from
/// [`Still::decode_coded_rows`](crate::Still::decode_coded_rows): the samples
/// of the file before anything is upsampled or converted.
///
/// The samples have 8 bits and the full range, as JFIF has them: 128 is no
/// colour in `Cb` and `Cr`. Ink is given as it is stored, and files with an
/// Adobe segment store it inverted, so that 255 is none.
#[derive(Clone, Debug)]
pub struct CodedRows<'a> {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rows: Range<u32>,
    pub(super) color: Color,
    pub(super) layout: Layout,
    pub(super) planes: &'a [PlaneRows<'a>],
}

impl<'a> CodedRows<'a> {
    /// Which rows of the picture these are, counted from the top. The next
    /// ones handed out start where these end, and the last ones end at
    /// [`Self::height`]. A plane with fewer rows than the picture has its own
    /// [`PlaneRows::rows`].
    #[must_use]
    pub fn rows(&self) -> Range<u32> {
        self.rows.clone()
    }

    /// The width of the picture in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The height of the whole picture in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The bits of a sample. It is always 8.
    #[must_use]
    pub fn bit_depth(&self) -> u8 {
        8
    }

    /// The colours of the components.
    #[must_use]
    pub fn color(&self) -> Color {
        self.color
    }

    /// The sizes of these planes beside each other. At a reduced size they may
    /// be closer to each other than [`Still::layout`](crate::Still::layout)
    /// says: at half the size the planes of a 4:2:0 file are all of one size.
    #[must_use]
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Whether black and white are 0 and 255. They always are.
    #[must_use]
    pub fn is_full_range(&self) -> bool {
        true
    }

    /// The rows of this component, or `None` when the file does not have it.
    #[must_use]
    pub fn plane(&self, channel: Channel) -> Option<&PlaneRows<'a>> {
        self.planes.iter().find(|plane| plane.channel == channel)
    }

    /// The rows of every component, in the order of the file.
    #[must_use]
    pub fn planes(&self) -> &[PlaneRows<'a>] {
        self.planes
    }
}

/// Some rows of one component, of [`CodedRows`] or for
/// [`RowEncoder::push_plane_rows`](crate::RowEncoder::push_plane_rows).
#[derive(Clone, Debug)]
pub struct PlaneRows<'a> {
    channel: Channel,
    width: u32,
    rows: Range<u32>,
    stride: usize,
    samples: &'a [u8],
}

impl<'a> PlaneRows<'a> {
    /// Rows to encode: `rows` of a component, counted from its top, of `width`
    /// samples each. In `samples` the first of them comes first, and `stride` is
    /// the distance between the starts of two rows; the last one may end with its
    /// last sample.
    ///
    /// Nothing is checked until an encoder takes them.
    #[must_use]
    pub const fn new(
        channel: Channel,
        width: u32,
        rows: Range<u32>,
        stride: usize,
        samples: &'a [u8],
    ) -> Self {
        Self {
            channel,
            width,
            rows,
            stride,
            samples,
        }
    }

    /// The rows as the decoder hands them out.
    pub(super) fn of_decoder(channel: Channel, from: &ComponentRows<'a>) -> Self {
        Self {
            channel,
            width: from.width as u32,
            rows: rows_of(from),
            stride: from.stride,
            samples: from.samples,
        }
    }

    /// Which component this is.
    #[must_use]
    pub fn channel(&self) -> Channel {
        self.channel
    }

    /// The samples in a row.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Which rows of the component these are, counted from the top. The next
    /// ones handed out start where these end.
    #[must_use]
    pub fn rows(&self) -> Range<u32> {
        self.rows.clone()
    }

    /// The bytes from the start of one row to that of the next in
    /// [`Self::samples`]. It may be more than [`Self::width`], and then the
    /// bytes between two rows mean nothing. It may differ between components.
    #[must_use]
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// The samples of all the rows from left to right, [`Self::stride`] bytes
    /// for each of [`Self::rows`].
    #[must_use]
    pub fn samples(&self) -> &'a [u8] {
        self.samples
    }

    /// The samples of row `y` of the component, [`Self::width`] bytes; `None`
    /// unless it is in [`Self::rows`] and all of it is there.
    #[must_use]
    pub fn row(&self, y: u32) -> Option<&'a [u8]> {
        if !self.rows.contains(&y) {
            return None;
        }
        let start = ((y - self.rows.start) as usize).checked_mul(self.stride)?;
        self.samples.get(start..)?.get(..self.width as usize)
    }
}

/// Rows of a component that wait for the others of the same MCUs. The decoder
/// hands out one component after the other and keeps none.
#[derive(Default)]
pub(super) struct Waiting {
    width: u32,
    rows: Range<u32>,
    samples: Vec<u8>,
}

impl Waiting {
    /// Copies the rows, without what is between them. It is false when there is
    /// no memory for them.
    #[must_use]
    pub(super) fn keep(&mut self, from: &ComponentRows<'_>) -> bool {
        self.samples.clear();
        let len = from.width * from.rows;
        if self.samples.try_reserve_exact(len).is_err() {
            return false;
        }
        for row in from.samples.chunks(from.stride).take(from.rows) {
            self.samples.extend_from_slice(&row[..from.width]);
        }
        self.width = from.width as u32;
        self.rows = rows_of(from);
        true
    }

    pub(super) fn plane(&self, channel: Channel) -> PlaneRows<'_> {
        PlaneRows {
            channel,
            width: self.width,
            rows: self.rows.clone(),
            stride: self.width as usize,
            samples: &self.samples,
        }
    }
}

fn rows_of(from: &ComponentRows<'_>) -> Range<u32> {
    from.first_row as u32..(from.first_row + from.rows) as u32
}
