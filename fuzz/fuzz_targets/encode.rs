#![no_main]

//! Encodes small pictures with any options. Nothing may panic, a file has to
//! decode to the size of its picture, and `RowEncoder` has to write the same
//! file for any groups of rows and any number of threads.

use jpeg_turbo::{
    Effort, EncodeError, EncodeOptions, JpegDecoder, QuantTables, RowEncoder, Scans, Subsampling,
    ZCursor, encode_gray8, encode_rgb8, encode_rgba8,
};
use libfuzzer_sys::{
    arbitrary::{Arbitrary, Result as Arbitrated, Unstructured},
    fuzz_target,
};

#[derive(Clone, Copy, Debug)]
enum Pixels {
    Rgb,
    Rgba,
    Gray,
}

#[derive(Debug)]
struct Input<'a> {
    pixels: Pixels,
    width: u8,
    height: u8,
    quality: u8,
    subsampling: Option<u8>,
    progressive: bool,
    optimized_huffman: bool,
    trellis: bool,
    scans: Scans,
    /// Set after the options it stands for, of which it leaves nothing.
    effort: Option<Effort>,
    deringing: bool,
    adaptive: bool,
    tables: QuantTables,
    restart_interval: u16,
    icc_profile: &'a [u8],
    exif: &'a [u8],
    xmp: &'a [u8],
    threads: u8,
    /// How many rows are pushed at a time, over and over.
    groups: [u8; 4],
    /// The samples, over and over.
    samples: &'a [u8],
}

impl<'a> Arbitrary<'a> for Input<'a> {
    fn arbitrary(input: &mut Unstructured<'a>) -> Arbitrated<Self> {
        Ok(Self {
            pixels: *input.choose(&[Pixels::Rgb, Pixels::Rgba, Pixels::Gray])?,
            width: input.arbitrary()?,
            height: input.arbitrary()?,
            // Every one there is, and one too many either way.
            quality: input.int_in_range(0..=101)?,
            subsampling: input.arbitrary()?,
            progressive: input.arbitrary()?,
            optimized_huffman: input.arbitrary()?,
            trellis: input.arbitrary()?,
            scans: *input.choose(&[Scans::Search, Scans::Refined, Scans::Simple])?,
            effort: *input.choose(&[
                None,
                Some(Effort::Best),
                Some(Effort::Balanced),
                Some(Effort::Fast),
                Some(Effort::Fastest),
            ])?,
            deringing: input.arbitrary()?,
            adaptive: input.arbitrary()?,
            tables: *input.choose(&[
                QuantTables::Jpegli,
                QuantTables::ImageMagick,
                QuantTables::AnnexK,
            ])?,
            restart_interval: input.arbitrary()?,
            icc_profile: input.arbitrary()?,
            exif: input.arbitrary()?,
            xmp: input.arbitrary()?,
            threads: input.arbitrary()?,
            groups: input.arbitrary()?,
            samples: input.bytes(input.len())?,
        })
    }
}

fn by_rows(input: &Input<'_>, samples: &[u8], bytes: usize) -> Result<Vec<u8>, EncodeError> {
    let options = options(input).with_threads(u16::from(input.threads % 5));
    let (width, height) = (u32::from(input.width), u32::from(input.height));
    let new = match input.pixels {
        Pixels::Rgb => RowEncoder::rgb8,
        Pixels::Rgba => RowEncoder::rgba8,
        Pixels::Gray => RowEncoder::gray8,
    };
    let mut encoder = new(width, height, &options)?;
    let mut left = samples;
    let mut groups = input.groups.iter().cycle();
    while !left.is_empty() {
        // One that has no rows would not end this.
        let rows = groups.next().map_or(1, |&rows| usize::from(rows) + 1);
        let (group, rest) = left.split_at(left.len().min(rows * bytes));
        encoder.push_rows(group)?;
        left = rest;
    }
    encoder.finish()
}

fn options<'a>(input: &Input<'a>) -> EncodeOptions<'a> {
    let options = EncodeOptions::new(input.quality)
        .with_progressive(input.progressive)
        .with_optimized_huffman(input.optimized_huffman)
        .with_trellis(input.trellis)
        .with_scans(input.scans)
        .with_deringing(input.deringing)
        .with_restart_interval(input.restart_interval)
        .with_icc_profile(input.icc_profile)
        .with_exif(input.exif)
        .with_xmp(input.xmp)
        .with_adaptive_quantization(input.adaptive)
        .with_quant_tables(input.tables);
    let options = match input.effort {
        None => options,
        Some(effort) => options.with_effort(effort),
    };
    match input.subsampling.map(|number| number % 3) {
        None => options,
        Some(0) => options.with_subsampling(Subsampling::I420),
        Some(1) => options.with_subsampling(Subsampling::I422),
        Some(_) => options.with_subsampling(Subsampling::I444),
    }
}

fuzz_target!(|input: Input<'_>| {
    let (width, height) = (u32::from(input.width), u32::from(input.height));
    type Encode = fn(&[u8], u32, u32, &EncodeOptions<'_>) -> Result<Vec<u8>, EncodeError>;
    let (encode, channels): (Encode, usize) = match input.pixels {
        Pixels::Rgb => (encode_rgb8, 3),
        Pixels::Rgba => (encode_rgba8, 4),
        Pixels::Gray => (encode_gray8, 1),
    };
    let bytes = usize::from(input.width) * channels;
    let samples = input.samples.iter().copied().chain([128]).cycle();
    let samples: Vec<u8> = samples.take(bytes * usize::from(input.height)).collect();

    let file: Result<Vec<u8>, EncodeError> = encode(&samples, width, height, &options(&input));
    assert_eq!(
        by_rows(&input, &samples, bytes).ok(),
        file.as_ref().ok().cloned()
    );

    let Ok(file) = file else { return };
    let mut decoder = JpegDecoder::new(ZCursor::new(&file[..]));
    let pixels = decoder.decode().expect("the file is whole");
    let size = decoder.dimensions();
    assert_eq!(
        size,
        Some((usize::from(input.width), usize::from(input.height)))
    );
    assert!(!pixels.is_empty());
});
