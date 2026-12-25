//! The memory the decoder takes for a frame, from the sizes it allocates.
//!
//! Each part is named after the code that allocates it. The parts are at
//! least what that code asks for, so their sum bounds the decode.

use super::{Frame, Mode, Pixels, Source, Truncated, uses_kernels};
use crate::{
    components::Components, decoder::ExtendedXmpSegment, huffman::HuffmanTable,
    mcu_prog_band::ScanCursor,
};

/// The bytes of a block of coefficients, and of what stands in for it while
/// the first pass of a decode in bands goes over the scans.
const BLOCK: u64 = 128;
const MAPPED_BLOCK: u64 = 10;

/// The most bytes the decoder has allocated at one time while it decodes
/// `source`, row by row or into the caller's buffer, which is not counted.
pub(in crate::api) fn decoder_bytes(
    source: &Source<'_>,
    pixels: Pixels,
    mode: Mode,
    by_rows: bool,
) -> u64 {
    let shape = Shape::new(source, pixels);
    let rows = if by_rows { shape.row_sink(mode) } else { 0 };
    let decode = if source.frame.progressive {
        let work = shape.pixel_work(shape.fused());
        let bands = shape.bands(source);
        if by_rows
            && mode.bands
            && mode.truncated == Truncated::Refuse
            && bands.worst < shape.coefficients()
        {
            bands.scans + bands.first_pass.max(bands.second_pass + work)
        } else {
            shape.coefficients() + work
        }
    } else if source.frame.first_scan == shape.parts.len() {
        shape.pixel_work(shape.fused())
    } else {
        // The planes are put together first, with room for twice the rows for
        // some grey output, and the kernels keep samples of two bytes.
        let coefficients = if shape.coeff == 2 {
            shape.coefficients() * shape.down / shape.across
        } else {
            shape.coefficients()
        };
        coefficients + shape.pixel_work(shape.fused().map(|_| 2))
    };
    header_bytes(&source.frame) + rows + decode
}

/// The components, and the copies that the decoder makes of the metadata.
pub(in crate::api) fn header_bytes(frame: &Frame) -> u64 {
    // The longest segment, in a buffer that grew to it.
    let segment = frame.metadata_bytes.min(u64::from(u16::MAX)) * 3;
    // Extended XMP is put together beside its segments. Lists double their
    // space, with the old one there while they move.
    let list_entry = (3 * size_of::<ExtendedXmpSegment>() + 32) as u64;
    4 * size_of::<Components>() as u64
        + frame.metadata_bytes * 2
        + segment
        + frame.metadata_segments * list_entry
}

/// A component as the decoder lays it out.
#[derive(Clone, Copy)]
struct Part {
    /// Its sampling factors.
    h: u64,
    v: u64,
    /// How often its samples are repeated to the size of the frame.
    across: u64,
    down: u64,
    /// The samples of a row.
    stride: u64,
    /// Whether the output needs its samples.
    needed: bool,
}

impl Part {
    /// The samples of its rows in a row of MCUs.
    fn samples(&self) -> u64 {
        self.stride * self.v * 8
    }
}

struct Shape {
    width: u64,
    height: u64,
    channels: u64,
    parts: Vec<Part>,
    across: u64,
    down: u64,
    /// The MCUs from left to right and from top to bottom.
    mcus: (u64, u64),
    /// The decoder's own factor for grey output of a frame whose chroma has
    /// half the height.
    coeff: u64,
    converts_ycbcr: bool,
}

/// What a decode in bands takes.
struct Bands {
    /// The state and the tables of the scans.
    scans: u64,
    first_pass: u64,
    second_pass: u64,
    /// The bytes the decoder holds against the whole coefficients.
    worst: u64,
}

impl Shape {
    fn new(source: &Source<'_>, pixels: Pixels) -> Self {
        let frame = &source.frame;
        let (width, height) = (u64::from(frame.width), u64::from(frame.height));
        // The factors of a lone component mean nothing.
        let factors: &[(u8, u8)] = match frame.factors() {
            [_] => &[(1, 1)],
            factors => factors,
        };
        let most = |of: fn(&(u8, u8)) -> u8| u64::from(factors.iter().map(of).max().unwrap_or(1));
        let (across, down) = (most(|factor| factor.0), most(|factor| factor.1));
        let mcus = (width.div_ceil(8 * across), height.div_ceil(8 * down));
        let channels = pixels.channels() as u64;
        let first_is_smaller = u64::from(factors[0].0) < across || u64::from(factors[0].1) < down;
        let gray_of_color = pixels == Pixels::Gray && factors.len() > 1;
        let all_needed = factors.len() == 4 || (gray_of_color && first_is_smaller);
        let parts = factors
            .iter()
            .enumerate()
            .map(|(i, &(h, v))| {
                let (h, v) = (u64::from(h), u64::from(v));
                Part {
                    h,
                    v,
                    across: across / h,
                    down: down / v,
                    stride: mcus.0 * h * 8,
                    needed: all_needed || (i as u64) < channels,
                }
            })
            .collect();
        let doubled = gray_of_color && !first_is_smaller && across <= 2 && down == 2;
        Self {
            width,
            height,
            channels,
            parts,
            across,
            down,
            mcus,
            coeff: if doubled { 2 } else { 1 },
            converts_ycbcr: source.color == super::Color::YCbCr && pixels != Pixels::Gray,
        }
    }

    /// Whether some component's rows are interpolated, for which the decoder
    /// carries rows over from one row of MCUs to the next
    /// (`Components::setup_upsample_scanline`).
    fn carries_rows(&self) -> bool {
        self.parts
            .iter()
            .any(|part| part.across <= 2 && part.down == 2)
    }

    /// The kernels that upsample and convert in one go, a row at a time
    /// (`JpegDecoder::fused_kind`): the bytes of a sample they hold when the
    /// first scan has every component.
    fn fused(&self) -> Option<u64> {
        let [first, second, third] = self.parts[..] else {
            return None;
        };
        let ratio = |part: Part| (part.across, part.down);
        let common = cfg!(any(target_arch = "aarch64", target_arch = "x86_64"))
            && uses_kernels()
            && self.converts_ycbcr
            && self.width >= 16
            && second.stride >= 16
            && ratio(first) == (1, 1)
            && ratio(second) == ratio(third);
        let halved = !self.carries_rows() && ratio(second) == (2, 1);
        let quartered = first.v == 2 && second.v == 1 && third.v == 1 && ratio(second) == (2, 2);
        (common && (halved || quartered)).then_some(1)
    }

    /// Every component's coefficients.
    fn coefficients(&self) -> u64 {
        self.blocks() * BLOCK
    }

    fn blocks(&self) -> u64 {
        self.blocks_across() * self.mcus.1
    }

    /// The blocks of a row of MCUs.
    fn blocks_across(&self) -> u64 {
        self.parts
            .iter()
            .map(|part| self.mcus.0 * part.h * part.v)
            .sum()
    }

    /// The samples of a row of MCUs and what turns them into pixels. `fused`
    /// is what [`Self::fused`] gives, or `None` for the general path, which
    /// takes at least as much.
    fn pixel_work(&self, fused: Option<u64>) -> u64 {
        let sample = fused.unwrap_or(2);
        let carries_rows = self.carries_rows();
        // The decoder makes the upsampled rows of a component twice as long
        // when the first one has a factor of 2.
        let first_has_two = self.parts[0].h == 2 || self.parts[0].v == 2;
        let mut samples = 0;
        for (i, part) in self.parts.iter().enumerate() {
            let ratio = part.across * part.down;
            if part.needed {
                samples += part.samples();
            }
            if carries_rows {
                samples += part.stride * part.v * (2 + ratio);
            }
            if fused.is_none() && part.needed && ratio > 1 {
                let twice = i > 0 && first_has_two && (part.h, part.v) != (1, 1);
                let made = part.stride * ratio * 8 * if twice { 2 } else { 1 };
                let resized = match (part.across, part.down) {
                    (2, 1) => part.samples() * 2,
                    _ => 0,
                };
                samples += if resized > made {
                    made + resized.max(2 * made)
                } else {
                    made
                };
            }
        }
        if fused.is_none() && carries_rows {
            // `worker::Scratch`.
            samples += self.parts.iter().map(|part| part.stride).max().unwrap_or(0) * 8;
        }
        samples * sample
    }

    /// The rows on their way to the caller (`RowSink`).
    fn row_sink(&self, mode: Mode) -> u64 {
        let row = self.width * self.channels;
        let rows = (8 + u64::from(self.carries_rows())) * self.coeff * self.down;
        let window = if self.fused().is_some() { 1 } else { rows };
        let held = match mode.truncated {
            Truncated::Refuse => rows.min(self.height),
            // The one row that stands for all that are missing.
            Truncated::Fill => 1,
        };
        (window + held) * row
    }

    /// What `JpegDecoder::bands_fit` weighs and `decode_progressive_bands`
    /// allocates.
    fn bands(&self, source: &Source<'_>) -> Bands {
        let (cursor, table) = (
            size_of::<ScanCursor>() as u64,
            size_of::<HuffmanTable>() as u64,
        );
        let scans = u64::from(source.frame.scans);
        let band = self.blocks_across() * BLOCK;
        let first_pass = self.blocks() * MAPPED_BLOCK;
        // A refining scan holds the maps of a row of blocks.
        let maps = self.blocks_across() * 8;
        // Lists start with four entries and double, and the old space is
        // there while they move.
        let list = |len: u64, entry: u64| (3 * len).max(4) * entry;
        Bands {
            scans: list(scans, cursor) + list(source.frame.scan_components, table),
            first_pass: first_pass + maps,
            second_pass: band + maps,
            worst: first_pass + band + (scans + 1) * (cursor + 4 * table),
        }
    }
}
