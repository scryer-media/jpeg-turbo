//! What the tools and the fuzz target share: this crate's decoder and
//! libjpeg-turbo's behind the same few types.

pub mod files;
pub mod frame;
pub mod here;
pub mod reference;

/// The samples a decode is asked for, 8 bits each and interleaved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Rgb,
    Grey,
    Cmyk,
}

impl Color {
    pub const fn channels(self) -> usize {
        match self {
            Self::Rgb => 3,
            Self::Grey => 1,
            Self::Cmyk => 4,
        }
    }

    /// What a file with this many components is compared in. The library has
    /// no conversion from CMYK to RGB, so there is nothing to compare one with.
    pub const fn of_components(components: usize) -> Self {
        match components {
            1 => Self::Grey,
            4 => Self::Cmyk,
            _ => Self::Rgb,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub color: Color,
    pub samples: Vec<u8>,
}

/// How many samples a picture of this size has, unless it has more than
/// [`reference::MOST_PIXELS`]. What is made for a picture whose size a header gives
/// is only as large as this says.
pub fn samples_of(width: usize, height: usize, color: Color) -> Result<usize, String> {
    width
        .checked_mul(height)
        .filter(|&pixels| pixels <= reference::MOST_PIXELS)
        .and_then(|pixels| pixels.checked_mul(color.channels()))
        .ok_or_else(|| {
            let most = reference::MOST_PIXELS;
            format!("{width}x{height} is over the limit of {most} pixels")
        })
}

/// How two pictures of one size differ.
#[derive(Clone, Debug, Default)]
pub struct Difference {
    /// How many samples each picture has.
    pub samples: usize,
    /// For each channel, how many samples differ and by how much at most.
    pub channels: Vec<(usize, u8)>,
    /// The sum of the absolute differences.
    pub sum: u64,
    /// Column and row of the first pixel that differs.
    pub first: Option<(usize, usize)>,
}

impl Difference {
    pub fn count(&self) -> usize {
        self.channels.iter().map(|channel| channel.0).sum()
    }

    pub fn largest(&self) -> u8 {
        self.channels.iter().map(|c| c.1).max().unwrap_or(0)
    }
}

/// Compares two pictures, or gives `None` when they are not the same shape.
pub fn compare(a: &Picture, b: &Picture) -> Option<Difference> {
    if (a.width, a.height, a.color, a.samples.len())
        != (b.width, b.height, b.color, b.samples.len())
    {
        return None;
    }
    let channels = a.color.channels();
    let mut difference = Difference {
        samples: a.samples.len(),
        channels: vec![(0, 0); channels],
        ..Difference::default()
    };
    if a.samples == b.samples {
        return Some(difference);
    }
    let pixels = a.samples.chunks(channels).zip(b.samples.chunks(channels));
    for (at, (a_pixel, b_pixel)) in pixels.enumerate() {
        for (channel, (&x, &y)) in a_pixel.iter().zip(b_pixel).enumerate() {
            let by = x.abs_diff(y);
            if by != 0 {
                difference.channels[channel].0 += 1;
                difference.channels[channel].1 = difference.channels[channel].1.max(by);
                difference.sum += u64::from(by);
                difference.first.get_or_insert((at % a.width, at / a.width));
            }
        }
    }
    Some(difference)
}

#[test]
fn a_picture_over_the_limit_has_no_samples() {
    let most = reference::MOST_PIXELS;
    assert_eq!(samples_of(most, 1, Color::Cmyk), Ok(most * 4));
    for (width, height) in [(most + 1, 1), (65_535, 65_535), (usize::MAX, 2)] {
        assert!(samples_of(width, height, Color::Grey).is_err());
    }
}
