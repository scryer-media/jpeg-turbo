//! The memory a decode takes, worked out before it starts from what the
//! decoder's own plan says it holds.

use super::{Frame, Mode, Pixels, Source, Truncated};
use crate::{
    components::Components,
    decoder::ExtendedXmpSegment,
    plan::{PlanFrame, Samples},
};

/// The decoder's tables, the state it keeps to start a scan again, and its
/// lists, none of which grows with the picture.
const FIXED: usize = 128 << 10;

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
    header_bytes(&source.frame)
        .saturating_add(FIXED as u64)
        .saturating_add(bytes as u64)
}

/// What grows with the picture.
fn picture_bytes(source: &Source<'_>, form: Form, mode: Mode) -> Option<usize> {
    let frame = source.plan()?;
    let scale = mode.scale.of_decoder();
    // All but the last component of a few rows are copied, and the decoder
    // has the largest one of them.
    let planes = || {
        let rows = || frame.plane_rows(scale);
        rows().sum::<usize>() + rows().max().unwrap_or(0)
    };
    if let Some(scale) = scale {
        let (output, planes) = match form {
            Form::Whole(pixels) | Form::Rows(pixels) => (Some(pixels.colorspace()), 0),
            Form::Planes => (None, planes()),
        };
        return frame
            .coefficients()?
            .checked_add(frame.samples(output)?.work)?
            .checked_add(frame.scaled(scale)?)?
            .checked_add(planes);
    }
    match form {
        Form::Whole(pixels) => {
            let Samples { work, convert, .. } = frame.samples(Some(pixels.colorspace()))?;
            frame
                .coefficients()?
                .checked_add(work)?
                .checked_add(convert)
        }
        Form::Rows(pixels) => {
            let refuse = mode.truncated == Truncated::Refuse;
            let bands = bands(source, &frame, mode);
            Some(frame.rows(pixels.colorspace(), refuse, bands)?.total())
        }
        Form::Planes => {
            let coefficients = match bands(source, &frame, mode) {
                Some(bands) => bands,
                None => frame.coefficients()?,
            };
            coefficients
                .checked_add(frame.samples(None)?.work)?
                .checked_add(planes())
        }
    }
}

/// What a decode in bands holds of the coefficients, when the decoder goes
/// about it that way.
fn bands(source: &Source<'_>, frame: &PlanFrame, mode: Mode) -> Option<usize> {
    if !source.frame.progressive || !mode.bands || mode.truncated != Truncated::Refuse {
        return None;
    }
    let memory = frame.coefficient_memory(source.frame.scans as usize)?;
    memory.bands_pay().then_some(memory.bands)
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
