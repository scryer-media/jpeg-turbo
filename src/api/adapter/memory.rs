//! The memory a decode takes, worked out before it starts from what the
//! decoder's own plan says it holds.

use super::{Frame, Mode, Pixels, Source, Truncated};
use crate::mcu_prog_band::CoefficientMemory;
use crate::{
    components::Components,
    decoder::ExtendedXmpSegment,
    huffman::HuffmanTable,
    plan::{Emit, PlanFrame},
};

/// The state the decoder keeps to start a scan again, and its lists, none of
/// which grows with the picture.
const FIXED: u64 = 20 << 10;

/// Where the output of a decode goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::api) enum Form {
    /// The caller's buffer.
    Whole(Pixels),
    /// The caller, row by row.
    Rows(Pixels),
    /// The caller, as rows of the components that are put beside each other.
    Planes,
}

/// The most bytes the decoder has allocated at one time while it decodes
/// `source`, with the components that wait for the others of their rows. A
/// buffer for the whole picture is not counted. It is `u64::MAX` when that is
/// more than this machine can count.
pub(in crate::api) fn decoder_bytes(source: &Source<'_>, form: Form, mode: Mode) -> u64 {
    let Some(bytes) = picture_bytes(source, form, mode) else {
        return u64::MAX;
    };
    fixed_bytes(&source.frame).saturating_add(bytes as u64)
}

/// What does not grow with the picture. The decoder takes no more than that to
/// read the headers.
pub(in crate::api) fn fixed_bytes(frame: &Frame) -> u64 {
    header_bytes(frame)
        .saturating_add(FIXED)
        .saturating_add(table_bytes(frame))
}

/// What grows with the picture.
fn picture_bytes(source: &Source<'_>, form: Form, mode: Mode) -> Option<usize> {
    let frame = source.plan()?;
    let scale = mode.scale.of_decoder();
    let refuse = mode.truncated == Truncated::Refuse;
    let (emit, streamed) = match form {
        Form::Whole(pixels) => (Emit::Buffer(pixels.colorspace()), false),
        Form::Rows(pixels) => {
            let output = pixels.colorspace();
            let waiting = refuse;
            (Emit::Rows { output, waiting }, true)
        }
        Form::Planes => (Emit::Planes, true),
    };
    let bands = bands(source, &frame, mode).filter(|_| streamed);
    let bytes = frame
        .plan(emit, scale, bands, usize::from(mode.threads))?
        .total();
    if form != Form::Planes {
        return Some(bytes);
    }
    // All but the last component of a few rows are copied. The decoder makes
    // the rows of one of them for data that is missing.
    let last = frame.factors().len() - 1;
    let copied = frame.plane_rows(scale).take(last).sum::<usize>();
    let filled = frame.plane_rows(scale).max().filter(|_| !refuse);
    bytes.checked_add(copied)?.checked_add(filled.unwrap_or(0))
}

/// What a decode in bands holds of the coefficients, when the decoder goes
/// about it that way.
fn bands(source: &Source<'_>, frame: &PlanFrame, mode: Mode) -> Option<CoefficientMemory> {
    if !source.frame.progressive || !mode.bands || mode.truncated != Truncated::Refuse {
        return None;
    }
    let memory = frame.coefficient_memory(source.frame.scans as usize)?;
    memory.bands_pay().then_some(memory)
}

/// The Huffman tables.
///
/// A segment may put another in every slot, also when the ones there are
/// still to be used. There are then those of the first scan, of the last one,
/// the ones that are set and the ones being made. The latter are in a list,
/// which doubles its space, with the old one there while it moves.
fn table_bytes(frame: &Frame) -> u64 {
    // A baseline file may do without four of them, which the decoder has.
    let own = if frame.progressive { 0 } else { 4 };
    let tables = own + frame.huffman_tables.min(4 * u64::from(frame.huffman_slots));
    let list = u64::from(frame.huffman_slots).next_power_of_two() * 3 / 2 + 1;
    let each = if frame.progressive {
        HuffmanTable::PROGRESSIVE_BYTES
    } else {
        HuffmanTable::MOST_BYTES
    };
    tables * (each + 64) as u64 + list * (size_of::<HuffmanTable>() + 32) as u64
}

/// The components, a buffer for the segments, and the copies that the decoder
/// makes of the metadata.
pub(in crate::api) fn header_bytes(frame: &Frame) -> u64 {
    // The longest one, in a buffer that grew to it.
    let segment = frame.longest_segment * 3;
    // Extended XMP is put together beside its segments. Lists double their
    // space, with the old one there while they move.
    let list_entry = (3 * size_of::<ExtendedXmpSegment>() + 32) as u64;
    4 * size_of::<Components>() as u64
        + frame.metadata_bytes * 2
        + segment
        + frame.metadata_segments * list_entry
}
