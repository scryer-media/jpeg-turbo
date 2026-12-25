#![no_main]

//! Encodes small pictures with any options. Nothing may panic, a file has to
//! decode to the size of its picture, and it has to be the same however it is
//! made: whole or from any groups of rows, held or written, on any number of
//! threads. Under a limit of what is estimated an encode takes no more than that,
//! and under a lower one it is refused.

mod counted;

use std::io;

use counted::measure;
use jpeg_turbo::{
    Channel, DecodeLimits, Effort, EncodeError, EncodeInput, EncodeOptions, InputPlane, Layout,
    PlanarFormat, PlanarImage, PlaneRows, QuantTables, RowEncoder, RowWriter, Scans, encode_gray8,
    encode_gray8_into, encode_planes, encode_planes_into, encode_rgb8, encode_rgb8_into,
    encode_rgba8, encode_rgba8_into, read,
};
use libfuzzer_sys::{
    arbitrary::{Arbitrary, Result as Arbitrated, Unstructured},
    fuzz_target,
};

/// How the picture is encoded the second time.
#[derive(Clone, Copy, Debug)]
enum Way {
    Whole,
    WholeInto,
    Rows,
    RowsInto,
}

#[derive(Debug)]
struct Input<'a> {
    form: EncodeInput,
    way: Way,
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
    /// What the rows of each plane have behind them.
    gaps: [u8; 3],
    /// How many rows are pushed at a time, over and over.
    groups: [u8; 4],
    /// The samples, over and over.
    samples: &'a [u8],
}

impl<'a> Arbitrary<'a> for Input<'a> {
    fn arbitrary(input: &mut Unstructured<'a>) -> Arbitrated<Self> {
        Ok(Self {
            form: *input.choose(&[
                EncodeInput::Rgb8,
                EncodeInput::Rgba8,
                EncodeInput::Gray8,
                EncodeInput::Planes(Layout::I400),
                EncodeInput::Planes(Layout::I420),
                EncodeInput::Planes(Layout::I422),
                EncodeInput::Planes(Layout::I444),
                // One that is not written.
                EncodeInput::Planes(Layout::I440),
            ])?,
            way: *input.choose(&[Way::Whole, Way::WholeInto, Way::Rows, Way::RowsInto])?,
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
            gaps: input.arbitrary()?,
            groups: input.arbitrary()?,
            samples: input.bytes(input.len())?,
        })
    }
}

/// The samples of a plane, or all pixels.
struct Plane {
    width: usize,
    stride: usize,
    samples: Vec<u8>,
}

struct Picture {
    width: u32,
    height: u32,
    form: EncodeInput,
    /// Rows of luma to one of chroma.
    down: usize,
    planes: Vec<Plane>,
}

const CHANNELS: [Channel; 3] = [Channel::Luma, Channel::Cb, Channel::Cr];

impl Picture {
    fn new(input: &Input<'_>) -> Self {
        let (width, height) = (usize::from(input.width), usize::from(input.height));
        let (chroma, across, down) = match input.form {
            EncodeInput::Planes(Layout::I420) => (2, 2, 2),
            EncodeInput::Planes(Layout::I422) => (2, 2, 1),
            EncodeInput::Planes(Layout::I440) => (2, 1, 2),
            EncodeInput::Planes(Layout::I444) => (2, 1, 1),
            _ => (0, 1, 1),
        };
        let (bytes, is_planar) = match input.form {
            EncodeInput::Rgb8 => (3, false),
            EncodeInput::Rgba8 => (4, false),
            EncodeInput::Gray8 => (1, false),
            _ => (1, true),
        };
        let mut samples = input.samples.iter().copied().chain([128]).cycle();
        let mut plane = |number: usize| {
            let (width, height) = match number {
                0 => (width * bytes, height),
                _ => (width.div_ceil(across), height.div_ceil(down)),
            };
            let gap = usize::from(input.gaps[number]);
            let stride = if is_planar { width + gap } else { width };
            Plane {
                width,
                stride,
                samples: samples.by_ref().take(stride * height).collect(),
            }
        };
        Self {
            width: width as u32,
            height: height as u32,
            form: input.form,
            down,
            planes: (0..=chroma).map(&mut plane).collect(),
        }
    }

    fn whole(&self, options: &EncodeOptions<'_>) -> Result<Vec<u8>, EncodeError> {
        let (pixels, w, h) = (&self.planes[0].samples[..], self.width, self.height);
        match self.form {
            EncodeInput::Rgb8 => encode_rgb8(pixels, w, h, options),
            EncodeInput::Rgba8 => encode_rgba8(pixels, w, h, options),
            EncodeInput::Gray8 => encode_gray8(pixels, w, h, options),
            _ => self.planar(|image| encode_planes(image, options)),
        }
    }

    fn whole_into(
        &self,
        options: &EncodeOptions<'_>,
        out: Same<'_, '_>,
    ) -> Result<(), EncodeError> {
        let (pixels, w, h) = (&self.planes[0].samples[..], self.width, self.height);
        match self.form {
            EncodeInput::Rgb8 => encode_rgb8_into(pixels, w, h, options, out),
            EncodeInput::Rgba8 => encode_rgba8_into(pixels, w, h, options, out),
            EncodeInput::Gray8 => encode_gray8_into(pixels, w, h, options, out),
            _ => self.planar(|image| encode_planes_into(image, options, out)),
        }
    }

    fn planar<T>(&self, encode: impl FnOnce(&PlanarImage<'_>) -> T) -> T {
        const NONE: InputPlane<'_> = InputPlane::new(&[], 0);
        let EncodeInput::Planes(layout) = self.form else {
            unreachable!("the others are pixels");
        };
        // Not in a vector, which would be counted.
        let mut planes = [NONE; 3];
        for (to, plane) in planes.iter_mut().zip(&self.planes) {
            *to = InputPlane::new(&plane.samples, plane.stride);
        }
        let planes = &planes[..self.planes.len()];
        encode(&PlanarImage::new(self.width, self.height, layout, planes))
    }

    /// Pushes all rows, `groups` of them at a time.
    fn push(
        &self,
        groups: [u8; 4],
        mut push: impl FnMut(Rows<'_>) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        let mut taken = 0;
        let mut groups = groups.iter().cycle();
        let height = self.height as usize;
        while taken < height {
            // One that has no rows would not end this, and one that ends within a
            // row of chroma is refused.
            let rows = groups.next().map_or(1, |&rows| usize::from(rows) + 1);
            let end = (taken + rows).next_multiple_of(self.down).min(height);
            let part = |number: usize| {
                let plane = &self.planes[number.min(self.planes.len() - 1)];
                let down = if number == 0 { 1 } else { self.down };
                let rows = taken.div_ceil(down)..end.div_ceil(down);
                let samples = &plane.samples[rows.start * plane.stride..rows.end * plane.stride];
                (plane, rows, samples)
            };
            if matches!(self.form, EncodeInput::Planes(_)) {
                let planes = [0, 1, 2].map(|number| {
                    let (plane, rows, samples) = part(number);
                    let rows = rows.start as u32..rows.end as u32;
                    let width = plane.width as u32;
                    PlaneRows::new(CHANNELS[number], width, rows, plane.stride, samples)
                });
                push(Rows::Planes(&planes[..self.planes.len()]))?;
            } else {
                push(Rows::Pixels(part(0).2))?;
            }
            taken = end;
        }
        Ok(())
    }

    fn by_rows(
        &self,
        groups: [u8; 4],
        options: &EncodeOptions<'_>,
    ) -> Result<Vec<u8>, EncodeError> {
        let (w, h) = (self.width, self.height);
        let mut encoder = match self.form {
            EncodeInput::Rgb8 => RowEncoder::rgb8(w, h, options)?,
            EncodeInput::Rgba8 => RowEncoder::rgba8(w, h, options)?,
            EncodeInput::Planes(layout) => {
                RowEncoder::planes(&PlanarFormat::new(w, h, layout), options)?
            }
            _ => RowEncoder::gray8(w, h, options)?,
        };
        self.push(groups, |rows| match rows {
            Rows::Pixels(rows) => encoder.push_rows(rows),
            Rows::Planes(rows) => encoder.push_plane_rows(rows),
        })?;
        encoder.finish()
    }

    fn by_rows_into(
        &self,
        groups: [u8; 4],
        options: &EncodeOptions<'_>,
        out: Same<'_, '_>,
    ) -> Result<(), EncodeError> {
        let mut writer = RowWriter::new(self.width, self.height, self.form, options, out)?;
        self.push(groups, |rows| match rows {
            Rows::Pixels(rows) => writer.push_rows(rows),
            Rows::Planes(rows) => writer.push_plane_rows(rows),
        })?;
        writer.finish().map(drop)
    }
}

enum Rows<'a> {
    Pixels(&'a [u8]),
    Planes(&'a [PlaneRows<'a>]),
}

/// A writer that is to be given these bytes. What is left it keeps outside, and
/// it allocates nothing.
struct Same<'a, 'b>(&'a mut &'b [u8]);

impl io::Write for Same<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let rest = self.0.strip_prefix(bytes);
        *self.0 = rest.expect("the bytes that the held file has");
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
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
        Some(0) => options.with_subsampling(Layout::I420),
        Some(1) => options.with_subsampling(Layout::I422),
        Some(_) => options.with_subsampling(Layout::I444),
    }
}

fuzz_target!(|input: Input<'_>| {
    let picture = Picture::new(&input);
    let (w, h, form) = (picture.width, picture.height, picture.form);
    let options = options(&input);
    let file = picture.whole(&options);

    let options = options.with_threads(u16::from(input.threads % 5));
    let is_held = matches!(input.way, Way::Whole | Way::Rows);
    let estimate = if is_held {
        options.memory_estimate(w, h, form)
    } else {
        options.memory_estimate_into(w, h, form)
    };
    let expected = file.as_deref().unwrap_or_default();
    let again = |options: &EncodeOptions<'_>| {
        let mut left = expected;
        let out = Same(&mut left);
        let (result, taken) = measure(|| match input.way {
            Way::Whole => picture.whole(options).map(Some),
            Way::Rows => picture.by_rows(input.groups, options).map(Some),
            Way::WholeInto => picture.whole_into(options, out).map(|()| None),
            Way::RowsInto => picture
                .by_rows_into(input.groups, options, out)
                .map(|()| None),
        });
        if let Ok(held) = &result {
            assert!(held.as_deref().unwrap_or(expected) == expected);
            assert!(is_held || left.is_empty(), "the file is cut short");
        }
        (result.map(drop), taken)
    };

    let estimate = match estimate {
        Ok(estimate) => estimate,
        Err(error) => {
            assert_eq!(file.as_ref().err(), Some(&error));
            assert_eq!(again(&options).0, Err(error));
            return;
        }
    };
    let (result, taken) = again(&options.with_max_memory(estimate));
    assert!(taken <= estimate, "took {taken}, estimated {estimate}");
    // A file that is longer than was thought is given up under a limit.
    if result != Err(EncodeError::OutOfMemory) {
        assert_eq!(result, file.as_ref().map(drop).map_err(|&error| error));
    }
    let limit = estimate - 1;
    let refused = EncodeError::TooMuchMemory { estimate, limit };
    assert_eq!(again(&options.with_max_memory(limit)).0, Err(refused));

    let file = file.expect("the options are good, and there is memory");
    let still = read(&file, DecodeLimits::default()).expect("it is a file");
    assert_eq!((still.width(), still.height()), (w, h));
    match form {
        EncodeInput::Planes(layout) => assert_eq!(still.layout(), layout),
        _ => assert_eq!(still.is_monochrome(), form == EncodeInput::Gray8),
    }
    still.to_rgb8().expect("the file is whole");
});
