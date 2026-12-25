//! How much memory an encode takes.

use super::{
    Block, EncodeOptions, Scans, Subsampling,
    picture::{self, quantizers},
    quant::Quantizer,
    trellis,
};

/// The most scans that are coded at the same time.
const MOST_SCANS: u64 = 9;
/// The bytes of the tables that a thread holds while it codes a scan.
const SCAN_TABLES: u64 = 14 * 1024;

/// The most bytes an encode holds at any time, for a picture whose samples are
/// all noise. Without `subsampling` it is grey.
///
/// The coefficients are most of it and are known. What is coded depends on the
/// picture, and noise takes the most bits there are.
pub(super) fn estimate(
    options: &EncodeOptions<'_>,
    width: usize,
    height: usize,
    subsampling: Option<Subsampling>,
) -> Option<u64> {
    let kept = picture::memory(options, width, height, subsampling)? as u64;
    let (h, v) = subsampling.map_or((1, 1), Subsampling::factors);
    let units_wide = width.div_ceil(8 * h) as u64;
    let units = units_wide * height.div_ceil(8 * v) as u64;
    let luma = (h * v) as u64;

    // The bits of a block of noise.
    let of_table = |quantizer: &Quantizer| {
        let bits = |&entry: &u8| {
            // The spread of noise in steps of the table, and what the code of
            // its category takes. The standard codes suit it badly.
            let code = if options.is_direct() { 5 } else { 3 };
            u64::from(8 - entry.ilog2()) + code
        };
        quantizer.table.iter().map(bits).sum::<u64>()
    };
    let quantizers = quantizers(options, subsampling);
    let bits = quantizers.iter().map(of_table);
    // Of each component there is a block in a unit, but of luma there are more.
    let bits: u64 = bits
        .zip([luma, 1, 1])
        .map(|(bits, blocks)| bits * blocks)
        .sum();
    let coded = units * bits / 8;
    let metadata = [options.icc_profile, options.exif, options.xmp];
    let metadata: usize = metadata.iter().flatten().map(|data| data.len()).sum();
    let metadata = metadata as u64;
    let file = coded + metadata + 4096;

    let mut most = kept;
    if options.is_direct() {
        // The file grows, and is there twice while it moves.
        most += 3 * file;
    } else if options.progressive && options.scans == Scans::Search {
        // The best scans so far, those that may be better, and the header.
        most += 5 * file / 2;
        // The counts of the symbols of each component.
        most += 3 * 4 * 16 * 1024;
    } else {
        // What comes before the first scan moves once.
        most += file + file / 64 + metadata;
    }
    if options.progressive && options.threads > 1 {
        // The scans that are coded at once have tables of their own, and those of
        // the symbols stay until all are done.
        let scans = u64::from(options.threads).min(MOST_SCANS);
        most += scans * SCAN_TABLES + 3 * 12 * 1024;
    }
    if options.trellis {
        let threads = if options.is_direct() {
            1
        } else {
            u64::from(options.threads.max(1))
        };
        // No more threads work than there are bands of blocks.
        let bands = 3 + (kept / size_of::<Block>() as u64).div_ceil(picture::BAND_BLOCKS as u64);
        most += threads.min(bands) * trellis::memory(units_wide as usize * h) as u64;
    }
    // Tables and what is smaller still.
    Some(most + 64 * 1024)
}
