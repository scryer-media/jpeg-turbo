//! The parts of a file between the coded data, by ITU-T T.81 annex B, the JFIF
//! and Exif specifications, the ICC specification's annex B.4 and the XMP
//! specification, part 3.

use super::{
    EncodeError, EncodeOptions, MetadataKind,
    bits::{AC, TABLES},
    entropy::Scan,
    huffman::Table,
};

const EXIF: &[u8] = b"Exif\0\0";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const ICC: &[u8] = b"ICC_PROFILE\0";

/// The most bytes a segment holds, its length left out.
const SEGMENT: usize = 0xFFFF - 2;
/// The most of a profile that fits in one segment, after its number and how
/// many there are.
const ICC_CHUNK: usize = SEGMENT - ICC.len() - 2;

const APP0: u8 = 0xE0;
const APP1: u8 = 0xE1;
const APP2: u8 = 0xE2;
const DQT: u8 = 0xDB;
const DRI: u8 = 0xDD;
const DHT: u8 = 0xC4;
const SOF0: u8 = 0xC0;
const SOF2: u8 = 0xC2;
const SOS: u8 = 0xDA;

/// What the frame header says of a component.
pub(super) struct Sampling {
    pub(super) horizontal: u8,
    pub(super) vertical: u8,
    /// The number of its quantization table.
    pub(super) table: u8,
}

fn exif_body(exif: &[u8]) -> &[u8] {
    exif.strip_prefix(EXIF).unwrap_or(exif)
}

/// Whether the metadata fits.
pub(super) fn check(options: &EncodeOptions<'_>) -> Result<(), EncodeError> {
    let check = |metadata, data: Option<&[u8]>, limit| match data {
        Some(data) if data.len() > limit => Err(EncodeError::MetadataLength {
            metadata,
            limit,
            actual: data.len(),
        }),
        _ => Ok(()),
    };
    let exif = options.exif.map(exif_body);
    check(MetadataKind::Exif, exif, SEGMENT - EXIF.len())?;
    check(MetadataKind::Xmp, options.xmp, SEGMENT - XMP.len())?;
    check(
        MetadataKind::IccProfile,
        options.icc_profile,
        ICC_CHUNK * 255,
    )
}

/// Appends a segment. The parts together are no longer than [`SEGMENT`].
fn segment(out: &mut Vec<u8>, marker: u8, parts: &[&[u8]]) {
    let length = 2 + parts.iter().map(|part| part.len()).sum::<usize>();
    out.extend([0xFF, marker]);
    out.extend((length as u16).to_be_bytes());
    for part in parts {
        out.extend_from_slice(part);
    }
}

/// Everything before the first scan. The metadata has been checked.
pub(super) fn header(
    options: &EncodeOptions<'_>,
    width: u16,
    height: u16,
    components: &[Sampling],
    tables: &[[u8; 64]],
) -> Vec<u8> {
    let metadata = [options.exif, options.xmp, options.icc_profile];
    let metadata: usize = metadata.iter().flatten().map(|data| data.len()).sum();
    let mut out = Vec::with_capacity(metadata + metadata / 1024 + 1024);
    out.extend([0xFF, 0xD8]);
    // Version 1.01, no density, no thumbnail.
    segment(&mut out, APP0, &[b"JFIF\0", &[1, 1, 0, 0, 1, 0, 1, 0, 0]]);
    if let Some(exif) = options.exif {
        segment(&mut out, APP1, &[EXIF, exif_body(exif)]);
    }
    if let Some(xmp) = options.xmp {
        segment(&mut out, APP1, &[XMP, xmp]);
    }
    if let Some(profile) = options.icc_profile {
        let chunks = profile.chunks(ICC_CHUNK);
        let count = chunks.len() as u8;
        for (number, chunk) in (1..=count).zip(chunks) {
            segment(&mut out, APP2, &[ICC, &[number, count], chunk]);
        }
    }

    let mut body = Vec::new();
    for (number, table) in (0..).zip(tables) {
        body.push(number);
        body.extend_from_slice(table);
    }
    segment(&mut out, DQT, &[&body]);

    let [w1, w0] = width.to_be_bytes();
    let [h1, h0] = height.to_be_bytes();
    body = vec![8, h1, h0, w1, w0, components.len() as u8];
    for (id, component) in (1..).zip(components) {
        let sampling = component.horizontal << 4 | component.vertical;
        body.extend([id, sampling, component.table]);
    }
    let frame = if options.progressive { SOF2 } else { SOF0 };
    segment(&mut out, frame, &[&body]);

    if options.restart_interval > 0 {
        segment(&mut out, DRI, &[&options.restart_interval.to_be_bytes()]);
    }
    out
}

/// The Huffman tables of a scan and its header.
pub(super) fn scan(out: &mut Vec<u8>, scan: &Scan, tables: &[Option<Table>; TABLES]) {
    let mut body = Vec::new();
    // Those of luma, then those of chroma.
    for number in [0, AC, 1, AC + 1] {
        if let Some(table) = &tables[number] {
            body.push(if number < AC {
                number as u8
            } else {
                0x10 | (number - AC) as u8
            });
            body.extend_from_slice(&table.counts);
            body.extend_from_slice(&table.symbols);
        }
    }
    segment(out, DHT, &[&body]);

    body = vec![scan.components as u8];
    for component in scan.first..scan.first + scan.components {
        let table = u8::from(component > 0);
        let dc = if scan.has_dc() { table << 4 } else { 0 };
        let ac = if scan.has_ac() { table } else { 0 };
        body.extend([component as u8 + 1, dc | ac]);
    }
    let bits = (scan.high << 4 | scan.low) as u8;
    body.extend([scan.from as u8, scan.to as u8, bits]);
    segment(out, SOS, &[&body]);
}

pub(super) const END: [u8; 2] = [0xFF, 0xD9];
