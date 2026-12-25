#![no_main]

//! Reads any bytes, and passes the rows of what decodes on to an encoder as they
//! come. That has to give a file which reads again, with the same size and
//! layout and all of its rows.

use jpeg_turbo::{
    Color, DecodeError, DecodeLimits, Effort, EncodeError, EncodeInput, EncodeOptions, Layout,
    RowWriter, Scale, Still, Truncated, read,
};
use libfuzzer_sys::fuzz_target;

#[derive(Debug)]
enum Error {
    Decode,
    Encode(EncodeError),
}

impl From<DecodeError> for Error {
    fn from(_: DecodeError) -> Self {
        Self::Decode
    }
}

impl From<EncodeError> for Error {
    fn from(error: EncodeError) -> Self {
        Self::Encode(error)
    }
}

fn transcode(still: &Still<'_>, options: &EncodeOptions<'_>) -> Result<Vec<u8>, Error> {
    let (width, height) = (still.scaled_width(), still.scaled_height());
    let planes = EncodeInput::Planes(still.scaled_layout());
    let mut writer = RowWriter::new(width, height, planes, options, Vec::new())?;
    still.decode_coded_rows(|rows| -> Result<(), Error> {
        assert_eq!(rows.layout(), still.scaled_layout());
        Ok(writer.push_plane_rows(rows.planes())?)
    })?;
    Ok(writer.finish()?)
}

fuzz_target!(|file: &[u8]| {
    let limits = DecodeLimits::new(1 << 17)
        .with_max_width(2048)
        .with_max_height(2048)
        .with_max_scans(12)
        .with_max_metadata_bytes(1 << 16)
        .with_max_memory(4 << 20);
    let Ok(still) = read(file, limits) else {
        return;
    };
    // Anything that follows from the file will do.
    let choice = file.iter().fold(file.len(), |sum, &byte| {
        sum.wrapping_mul(31).wrapping_add(byte.into())
    });
    let efforts = [
        Effort::Best,
        Effort::Balanced,
        Effort::Fast,
        Effort::Fastest,
    ];
    let scales = [Scale::Full, Scale::Half, Scale::Quarter, Scale::Eighth];
    let truncated = [Truncated::Refuse, Truncated::Fill];
    let options = EncodeOptions::new(1 + (choice % 100) as u8)
        .with_effort(efforts[choice / 100 % 4])
        .with_threads(1 + (choice / 400 % 3) as u16);
    let still = still
        .with_scale(scales[choice / 1200 % 4])
        .with_truncated(truncated[choice / 4800 % 2])
        .with_threads(1 + (choice / 9600 % 3) as u16);

    let layout = still.scaled_layout();
    let copy = match transcode(&still, &options) {
        Ok(copy) => copy,
        Err(Error::Decode) => return,
        Err(Error::Encode(error)) => {
            // Red, green and blue are not taken for luma and chroma, and ink has
            // one plane too many.
            let is_foreign = !matches!(still.color(), Color::Gray | Color::YCbCr);
            let is_written = matches!(
                layout,
                Layout::I400 | Layout::I420 | Layout::I422 | Layout::I444
            );
            match error {
                EncodeError::Layout(refused) => assert!(!is_written && refused == layout),
                EncodeError::PlaneChannel { .. } | EncodeError::PlaneCount { .. } => {
                    assert!(is_foreign, "{error}");
                }
                _ => panic!("{error}"),
            }
            return;
        }
    };
    let size = (still.scaled_width(), still.scaled_height());
    let copy = read(&copy, DecodeLimits::default()).expect("the copy is a file");
    assert_eq!((copy.width(), copy.height()), size);
    assert_eq!(copy.layout(), layout);
    let mut rows = 0;
    copy.decode_coded_rows(|coded| {
        rows = coded.rows().end;
        Ok::<(), DecodeError>(())
    })
    .expect("the copy is whole");
    assert_eq!(rows, size.1);
});
