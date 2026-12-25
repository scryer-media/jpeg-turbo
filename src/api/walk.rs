//! Goes over the segments of a file without decoding any, so that its limits
//! are checked before the decoder copies or allocates.
//!
//! Markers are found and segments skipped the way the decoder does it, so
//! both see the same frame and the same scans.

use std::borrow::Cow;

use super::{DecodeError, DecodeLimits, Limit, Malformed, Unsupported, adapter::header_bytes};

const EXIF: &[u8] = b"Exif\0\0";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const ICC: &[u8] = b"ICC_PROFILE\0";

/// The frame and what comes with it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) progressive: bool,
    factors: [(u8, u8); 4],
    components: usize,
    /// The components of the first scan.
    pub(super) first_scan: usize,
    /// The scans, and the components of all of them together.
    pub(super) scans: u32,
    pub(super) scan_components: u64,
    /// Why the walk could not follow the file to the end marker of the
    /// picture, if it could not.
    pub(super) stop: Option<DecodeError>,
    /// Where the data of the first scan starts.
    pub(super) data: usize,
    /// Where the walk ended. The decoder is not to see what lies behind, as
    /// the limits were not held against it.
    pub(super) end: usize,
    /// The application and comment segments: their bytes and their number.
    pub(super) metadata_bytes: u64,
    pub(super) metadata_segments: u64,
    /// The bytes of the longest segment of any kind.
    pub(super) longest_segment: u64,
    /// The Huffman tables that all segments define, and the slots, of the
    /// eight there are, that they are for.
    pub(super) huffman_tables: u64,
    pub(super) huffman_slots: u32,
}

impl Frame {
    /// The horizontal and vertical sampling factors of each component.
    pub(super) fn factors(&self) -> &[(u8, u8)] {
        &self.factors[..self.components]
    }
}

/// The metadata ahead of the first scan, as the file holds it.
#[derive(Clone, Debug)]
pub(super) struct Metadata<'a> {
    pub(super) icc: Option<Cow<'a, [u8]>>,
    pub(super) exif: Option<&'a [u8]>,
    pub(super) xmp: Option<&'a [u8]>,
}

/// Walks the whole of `file`, and refuses it as soon as it is over `limits`.
pub(super) fn walk<'a>(
    file: &'a [u8],
    limits: &DecodeLimits,
) -> Result<(Frame, Metadata<'a>), DecodeError> {
    const START: &[u8] = &[0xFF, 0xD8];
    if !file.starts_with(START) {
        return Err(if START.starts_with(file) {
            DecodeError::Truncated
        } else {
            DecodeError::NotJpeg
        });
    }
    let mut walk = Walk {
        file,
        at: START.len(),
        limits,
        frame: None,
        exif: None,
        xmp: None,
        icc: Vec::new(),
        bytes: 0,
        segments: 0,
        longest: 0,
        tables: 0,
        slots: 0,
        restart_interval: 0,
    };
    let first_scan = walk.headers()?;
    let mut frame = walk.frame.ok_or(Malformed::Frame)?;
    frame.first_scan = first_scan;
    frame.data = walk.at;
    walk.scans(&mut frame)?;
    frame.metadata_bytes = walk.bytes;
    frame.metadata_segments = walk.segments;
    frame.longest_segment = walk.longest;
    frame.huffman_tables = walk.tables;
    frame.huffman_slots = walk.slots.count_ones();
    // The metadata is copied from here on: a profile in parts by this walk,
    // and all of it by the decoder.
    limits.check_memory(header_bytes(&frame))?;
    let metadata = Metadata {
        icc: icc_profile(&walk.icc)?,
        exif: walk.exif,
        xmp: walk.xmp,
    };
    Ok((frame, metadata))
}

/// One of the segments an ICC profile is cut into.
struct Chunk<'a> {
    number: u8,
    count: u8,
    data: &'a [u8],
}

struct Walk<'a, 'l> {
    file: &'a [u8],
    at: usize,
    limits: &'l DecodeLimits,
    frame: Option<Frame>,
    exif: Option<&'a [u8]>,
    xmp: Option<&'a [u8]>,
    icc: Vec<Chunk<'a>>,
    bytes: u64,
    segments: u64,
    longest: u64,
    /// The Huffman tables so far, and a bit for each slot that has one.
    tables: u64,
    slots: u8,
    /// The MCUs between two restart markers, or 0 without any.
    restart_interval: u16,
}

impl<'a> Walk<'a, '_> {
    fn byte(&mut self) -> Result<u8, DecodeError> {
        let byte = *self.file.get(self.at).ok_or(DecodeError::Truncated)?;
        self.at += 1;
        Ok(byte)
    }

    /// The contents of the segment whose length is next, and moves past it.
    fn segment(&mut self) -> Result<&'a [u8], DecodeError> {
        let rest = &self.file[self.at..];
        let (length, _) = rest
            .split_first_chunk::<2>()
            .ok_or(DecodeError::Truncated)?;
        let length = usize::from(u16::from_be_bytes(*length));
        if length < 2 {
            return Err(Malformed::Segment.into());
        }
        self.longest = self.longest.max(length as u64);
        let contents = rest.get(2..length).ok_or(DecodeError::Truncated)?;
        self.at += length;
        Ok(contents)
    }

    /// Goes past the header of the first scan and gives the number of its
    /// components.
    fn headers(&mut self) -> Result<usize, DecodeError> {
        let mut last = 0;
        loop {
            let mut byte = self.byte()?;
            if last == 0xFF {
                while byte == 0xFF || byte == 0 {
                    last = byte;
                    byte = self.byte()?;
                }
            }
            if last == 0xFF {
                match byte {
                    0xC0..=0xC2 => self.frame_header(byte == 0xC2)?,
                    0xC3 => return Err(Unsupported::Lossless.into()),
                    0xC5..=0xC7 => return Err(Unsupported::Hierarchical.into()),
                    0xC9..=0xCC => return Err(Unsupported::Arithmetic.into()),
                    0xCD..=0xCF => return Err(Unsupported::Hierarchical.into()),
                    0xD9 => return Err(Malformed::Segment.into()),
                    0xDA => return self.scan_header(),
                    0xDC => return Err(Unsupported::LateHeight.into()),
                    0xE0..=0xEF | 0xFE => {
                        let contents = self.metadata_segment()?;
                        self.keep(byte, contents);
                    }
                    0xDD => self.restart_segment()?,
                    0xC4 => self.huffman_segment()?,
                    _ => _ = self.segment()?,
                }
            }
            last = byte;
        }
    }

    fn frame_header(&mut self, progressive: bool) -> Result<(), DecodeError> {
        if self.frame.is_some() {
            return Err(Malformed::Frame.into());
        }
        let contents = self.segment()?;
        let (&[precision, h0, h1, w0, w1, count], components) =
            contents.split_first_chunk::<6>().ok_or(Malformed::Frame)?;
        if precision != 8 {
            return Err(Unsupported::Precision(precision).into());
        }
        let height = u16::from_be_bytes([h0, h1]);
        let width = u16::from_be_bytes([w0, w1]);
        if height == 0 {
            return Err(Unsupported::LateHeight.into());
        }
        let (components, rest) = components.as_chunks::<3>();
        if width == 0 || count == 0 || components.len() != usize::from(count) || !rest.is_empty() {
            return Err(Malformed::Frame.into());
        }
        let (width, height) = (u32::from(width), u32::from(height));
        if !self.limits.allow(width, height) {
            return Err(DecodeError::TooLarge {
                width,
                height,
                limits: *self.limits,
            });
        }
        if !matches!(count, 1 | 3 | 4) {
            return Err(Unsupported::Components(count).into());
        }
        let mut factors = [(1, 1); 4];
        for (factor, &[_, sampling, _]) in factors.iter_mut().zip(components) {
            *factor = (sampling >> 4, sampling & 15);
            if !(1..=4).contains(&factor.0) || !(1..=4).contains(&factor.1) {
                return Err(Malformed::Frame.into());
            }
        }
        self.frame = Some(Frame {
            width,
            height,
            progressive,
            factors,
            components: components.len(),
            first_scan: 0,
            scans: 0,
            scan_components: 0,
            stop: None,
            data: 0,
            end: 0,
            metadata_bytes: 0,
            metadata_segments: 0,
            longest_segment: 0,
            huffman_tables: 0,
            huffman_slots: 0,
        });
        Ok(())
    }

    /// Goes past a scan header and gives the number of its components.
    fn scan_header(&mut self) -> Result<usize, DecodeError> {
        let count = usize::from(*self.segment()?.first().ok_or(Malformed::Scan)?);
        if !(1..=4).contains(&count) {
            return Err(Malformed::Scan.into());
        }
        Ok(count)
    }

    /// Goes past the segment that sets the restart interval.
    fn restart_segment(&mut self) -> Result<(), DecodeError> {
        if let &[high, low] = self.segment()? {
            self.restart_interval = u16::from_be_bytes([high, low]);
        }
        Ok(())
    }

    /// Goes past a segment of Huffman tables and counts them, up to one that
    /// is not whole. The decoder stops there.
    fn huffman_segment(&mut self) -> Result<(), DecodeError> {
        let mut rest = self.segment()?;
        while let Some((&[slot, ref counts @ ..], symbols)) = rest.split_first_chunk::<17>() {
            let symbols_len = counts.iter().map(|count| usize::from(*count)).sum();
            let Some(after) = symbols.get(symbols_len..) else {
                break;
            };
            self.tables += 1;
            self.slots |= 1 << ((slot >> 4 & 1) * 4 + (slot & 3));
            rest = after;
        }
        Ok(())
    }

    /// Goes past an application or comment segment and counts it.
    fn metadata_segment(&mut self) -> Result<&'a [u8], DecodeError> {
        let contents = self.segment()?;
        self.segments += 1;
        self.bytes += contents.len() as u64;
        if self.bytes > self.limits.max_metadata_bytes() {
            return Err(Limit::MetadataBytes.into());
        }
        Ok(contents)
    }

    /// Keeps the metadata of a segment. Of two Exif or XMP segments the
    /// second one counts.
    fn keep(&mut self, marker: u8, contents: &'a [u8]) {
        let after = |prefix| {
            contents
                .strip_prefix(prefix)
                .filter(|rest| !rest.is_empty())
        };
        match marker {
            0xE1 => {
                if let Some(exif) = after(EXIF) {
                    self.exif = Some(exif);
                } else if let Some(xmp) = after(XMP) {
                    self.xmp = Some(xmp);
                }
            }
            0xE2 => {
                // One more than a profile can have is enough to refuse it.
                if let Some(&[number, count, ref data @ ..]) = after(ICC)
                    && !data.is_empty()
                    && self.icc.len() <= usize::from(u8::MAX)
                {
                    self.icc.push(Chunk {
                        number,
                        count,
                        data,
                    });
                }
            }
            _ => {}
        }
    }

    /// Goes over the scans to the end of the picture, or as far as the file
    /// can be followed, and counts them and their components in `frame`.
    fn scans(&mut self, frame: &mut Frame) -> Result<(), DecodeError> {
        frame.scans = 1;
        frame.scan_components = frame.first_scan as u64;
        // The decoder looks for more scans only when the first one does not
        // have every component. A progressive file it reads to the end.
        let in_parts = !frame.progressive && frame.first_scan < frame.components;
        // Whether a segment came after the data of the last scan.
        let mut between = false;
        loop {
            if frame.scans > self.limits.max_scans() {
                return Err(Limit::Scans.into());
            }
            let Some(marker) = self.next_marker() else {
                frame.stop = Some(DecodeError::Truncated);
                frame.end = self.file.len();
                return Ok(());
            };
            let start = self.at;
            let passed = match marker {
                0xD9 => {
                    frame.end = self.at;
                    return Ok(());
                }
                0xDA => self.scan_header().map(|count| {
                    between = false;
                    frame.scans += 1;
                    frame.scan_components += count as u64;
                }),
                // One in the data has no length. The decoder reads one after
                // all others: where the file has no restart interval, and
                // behind another segment.
                0xD0..=0xD7 if !in_parts || (!between && self.restart_interval != 0) => continue,
                0xC4 | 0xCC | 0xDB | 0xDC | 0xDD | 0xE0..=0xEF | 0xFE => {
                    between = true;
                    match marker {
                        0xDD => self.restart_segment(),
                        0xC4 => self.huffman_segment(),
                        0xE0.. => self.metadata_segment().map(drop),
                        _ => self.segment().map(drop),
                    }
                }
                _ if between && in_parts => self.skipped_segment(),
                _ => {
                    between = true;
                    self.segment().map(drop)
                }
            };
            match passed {
                Ok(()) => {}
                Err(over @ DecodeError::TooMany(_)) => return Err(over),
                Err(DecodeError::Truncated) => {
                    frame.stop = Some(DecodeError::Truncated);
                    frame.end = self.file.len();
                    return Ok(());
                }
                // The decoder is to stop here too. It finds a segment that
                // has no length.
                Err(error) => {
                    frame.stop = Some(error);
                    frame.end = start;
                    return Ok(());
                }
            }
        }
    }

    /// Goes past what the decoder skips between the scans of a baseline file,
    /// as it does: a marker it does not expect there has a length, a restart
    /// marker too, and one below 2 is passed over.
    fn skipped_segment(&mut self) -> Result<(), DecodeError> {
        if let Some(&[0, 0 | 1]) = self.file[self.at..].first_chunk::<2>() {
            self.at += 2;
            return Ok(());
        }
        self.segment().map(drop)
    }

    /// Moves past the next marker in or after coded data.
    fn next_marker(&mut self) -> Option<u8> {
        loop {
            self.at += find_ff(self.file.get(self.at..)?)? + 1;
            while *self.file.get(self.at)? == 0xFF {
                self.at += 1;
            }
            let code = self.file[self.at];
            self.at += 1;
            if code != 0 {
                return Some(code);
            }
        }
    }
}

/// Where the first byte of `0xFF` is.
fn find_ff(bytes: &[u8]) -> Option<usize> {
    const ONES: u64 = u64::from_ne_bytes([1; 8]);
    const TOPS: u64 = u64::from_ne_bytes([0x80; 8]);
    let (words, rest) = bytes.as_chunks::<8>();
    for (i, word) in words.iter().enumerate() {
        // The lowest top bit that is set belongs to the first byte that is
        // zero once inverted.
        let inverted = !u64::from_le_bytes(*word);
        let found = inverted.wrapping_sub(ONES) & !inverted & TOPS;
        if found != 0 {
            return Some(i * 8 + found.trailing_zeros() as usize / 8);
        }
    }
    let start = words.len() * 8;
    rest.iter()
        .position(|&byte| byte == 0xFF)
        .map(|at| start + at)
}

/// The profile in `chunks`, or `None` when they are not each of the parts of
/// one profile once. A profile in one part is borrowed.
fn icc_profile<'a>(chunks: &[Chunk<'a>]) -> Result<Option<Cow<'a, [u8]>>, DecodeError> {
    if let [chunk] = chunks
        && (chunk.number, chunk.count) == (1, 1)
    {
        return Ok(Some(Cow::Borrowed(chunk.data)));
    }
    if chunks.is_empty() || chunks.len() >= usize::from(u8::MAX) {
        return Ok(None);
    }
    let mut parts: [Option<&[u8]>; 256] = [None; 256];
    for chunk in chunks {
        let part = &mut parts[usize::from(chunk.number)];
        if usize::from(chunk.count) != chunks.len() || part.replace(chunk.data).is_some() {
            return Ok(None);
        }
    }
    let parts = &parts[1..=chunks.len()];
    if parts.iter().any(Option::is_none) {
        return Ok(None);
    }
    let mut profile = Vec::new();
    profile
        .try_reserve_exact(parts.iter().flatten().map(|part| part.len()).sum())
        .map_err(|_| DecodeError::OutOfMemory)?;
    for part in parts.iter().flatten() {
        profile.extend_from_slice(part);
    }
    Ok(Some(Cow::Owned(profile)))
}

#[cfg(test)]
mod tests {
    use super::find_ff;

    #[test]
    fn the_first_ff_is_found_wherever_it_is() {
        for len in 0..24 {
            let mut bytes = vec![0xFE; len];
            assert_eq!(find_ff(&bytes), None);
            for at in (0..len).rev() {
                bytes[at] = 0xFF;
                assert_eq!(find_ff(&bytes), Some(at), "{at} of {len}");
                if at > 0 {
                    // Neighbours that a carry could take for a match.
                    bytes[at - 1] = 0;
                    assert_eq!(find_ff(&bytes), Some(at), "{at} of {len}");
                    bytes[at - 1] = 0xFE;
                }
            }
        }
    }
}
