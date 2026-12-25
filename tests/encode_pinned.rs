//! The bytes the encoder writes, against hashes recorded before.
//!
//! A change that is not meant to alter files leaves this table alone. One that
//! is meant to records it again: the failing test prints the new table.

use jpeg_turbo::{EncodeOptions, QuantTables, RowEncoder, Subsampling, encode_gray8, encode_rgb8};

/// FNV-1a, 64 bits.
#[derive(Clone, Copy)]
struct Hash(u64);

impl Hash {
    const NEW: Self = Self(0xCBF2_9CE4_8422_2325);

    fn add(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01B3);
        }
    }

    fn add_file(&mut self, file: &[u8]) {
        self.add(&(file.len() as u64).to_le_bytes());
        self.add(file);
    }
}

struct Image {
    name: &'static str,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

/// Pseudo-random numbers that depend on a place and nothing else.
fn random(x: u32, y: u32, seed: u32) -> u32 {
    let mut n = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77) ^ seed;
    n = (n ^ n >> 15).wrapping_mul(0x2C1B_3C6D);
    n = (n ^ n >> 12).wrapping_mul(0x297A_2D39);
    n ^ n >> 15
}

/// Random values at every `step` samples and slopes between, from 0 to 255.
fn slopes(x: u32, y: u32, step: u32, seed: u32) -> u32 {
    let (left, top) = (x / step, y / step);
    let (right, down) = (x % step, y % step);
    let corner = |dx, dy| random(left + dx, top + dy, seed) & 255;
    let along = |dy| corner(0, dy) * (step - right) + corner(1, dy) * right;
    (along(0) * (step - down) + along(1) * down) / (step * step)
}

fn image(
    name: &'static str,
    width: u32,
    height: u32,
    pixel: impl Fn(u32, u32) -> [u32; 3],
) -> Image {
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            pixels.extend(pixel(x, y).map(|sample| sample.min(255) as u8));
        }
    }
    Image {
        name,
        width,
        height,
        pixels,
    }
}

fn pictures() -> Vec<Image> {
    // Something like a photograph: large slopes, small ones, and a grain.
    let photo = |x, y| {
        let all = slopes(x, y, 16, 4) / 4 + slopes(x, y, 5, 5) / 6 + random(x, y, 6) % 7;
        [1, 2, 3].map(|seed| slopes(x, y, 64, seed) * 3 / 5 + all)
    };
    let ink = |x: u32, y: u32| y % 12 > 3 && (x * 7 + y / 12 * 5) % 11 < 4;
    vec![
        image("photo", 203, 141, photo),
        image("narrow photo", 9, 70, photo),
        image("noise", 64, 50, |x, y| {
            [1, 2, 3].map(|seed| random(x, y, seed) & 255)
        }),
        image("extremes", 48, 48, |x, y| {
            [1, 2, 3].map(|seed| (random(x, y, seed) >> 9 & 1) * 255)
        }),
        image("text", 160, 90, |x, y| [if ink(x, y) { 0 } else { 255 }; 3]),
        image("white on photo", 120, 64, |x, y| {
            let bright = photo(x, y).map(|sample| sample * 2);
            if ink(x, y / 2) { [255; 3] } else { bright }
        }),
        image("dot", 1, 1, |_, _| [200, 30, 90]),
    ]
}

fn modes() -> [(
    &'static str,
    fn(EncodeOptions<'static>) -> EncodeOptions<'static>,
); 4] {
    [
        ("search", |options| options),
        ("progressive", |options| options.with_scan_search(false)),
        ("baseline", |options| options.with_progressive(false)),
        ("direct", |options| {
            let options = options.with_progressive(false);
            options.with_optimized_huffman(false)
        }),
    ]
}

/// All files of a picture, a mode and a quality: with and without trellis, in
/// every subsampling and in grey, with restart markers and other tables.
fn hash(image: &Image, options: EncodeOptions<'_>) -> u64 {
    let gray: Vec<u8> = image.pixels.iter().step_by(3).copied().collect();
    let (width, height) = (image.width, image.height);
    let mut hash = Hash::NEW;
    for trellis in [true, false] {
        let options = options.with_trellis(trellis);
        for subsampling in [Subsampling::S444, Subsampling::S422, Subsampling::S420] {
            let options = options.with_subsampling(subsampling);
            hash.add_file(&encode_rgb8(&image.pixels, width, height, &options).unwrap());
        }
        for options in [
            options.with_restart_interval(7),
            options.with_quant_tables(QuantTables::AnnexK),
            options.with_deringing(false),
        ] {
            hash.add_file(&encode_rgb8(&image.pixels, width, height, &options).unwrap());
        }
        hash.add_file(&encode_gray8(&gray, width, height, &options).unwrap());
    }
    hash.0
}

const QUALITIES: [u8; 5] = [5, 40, 75, 92, 100];

/// For each picture and mode, one hash for each of [`QUALITIES`].
#[rustfmt::skip]
const EXPECTED: &[(&str, &str, [u64; 5])] = &[
    ("photo", "search", [0x9503F7196CFCC92E, 0x481FD66D5D4E3002, 0xBE6F849FD69AD943, 0x880B783F9F716085, 0x1FECB67A39D2A3F6]),
    ("photo", "progressive", [0x17FDCDA480EF38D8, 0x7CA29496DEF5A246, 0x0B2AE9EDBA37F5CA, 0x8497207FD261F0FE, 0xB51A831F342703DC]),
    ("photo", "baseline", [0x4B6FE6C114EA9076, 0x736AF9E5BEC17C0B, 0x7E4441B05292E02C, 0x739C7837FF451F34, 0x84813BF77D4EAD58]),
    ("photo", "direct", [0x53402F3AD4826006, 0x83C1EB34018B08DA, 0x30A91E2233D38BA3, 0x76CE517372F9522A, 0xBD38C01A7F3DF520]),
    ("narrow photo", "search", [0xC248E420C9567A6B, 0xF371002823E1855E, 0x0EBD49EC21878D78, 0x82FAE94A4C93357B, 0x8D7B151D067614DB]),
    ("narrow photo", "progressive", [0xAE40D1ADD00BC441, 0x193B79C3066547E0, 0xD67896F9E3DCDBE7, 0x781E0FB350F2CA90, 0x4480BD48CA07B087]),
    ("narrow photo", "baseline", [0xA890567688B9C9FD, 0x864214BB3494E004, 0x5AA2ED43371FD05E, 0xE1191B06F5C23A14, 0xD20D7BDA0AE2BEDC]),
    ("narrow photo", "direct", [0xCC7A5AA422F140D3, 0x0DDF4010E722526F, 0x8B94A6C154E35BE5, 0xE74206C2241A68D4, 0xC3D4D85550FF49AB]),
    ("noise", "search", [0x806AEC9185D339FF, 0x1C90FC954580A6E1, 0xFA2E116D79502950, 0x3F719F681E23E0FB, 0x8676BCC9A1B5E024]),
    ("noise", "progressive", [0x0BF7B1F86CE791DA, 0xE9D414AA6A8F186B, 0x741D4DAF179CB26B, 0xF2CADCD46D302CA8, 0xFF04E73FBD3B3006]),
    ("noise", "baseline", [0xB421AC0F8F53F63B, 0x0AF7B805C074783D, 0x7FDD2B1A41BE2ACD, 0x91130FCB913B2553, 0xD3AEA878EEC6FAFF]),
    ("noise", "direct", [0x968D6572AC626735, 0x18C27B6F50F90909, 0x9B9DB0C4DAA6AB90, 0xC2F03D60C0EA1AD2, 0xB157FF2344820423]),
    ("extremes", "search", [0x4EC301A064C8FC37, 0x0B80CA42A0543AFD, 0xC9B9EC8E7F2FDD9A, 0x37222EFF1DB8B0FC, 0x8223BC8FDCF621FF]),
    ("extremes", "progressive", [0x49D871E5C49F5A02, 0xC5F8C4124CB59872, 0x43C0E75ACD517D39, 0x8A906103C8601C5B, 0x65845CD1588E6EC5]),
    ("extremes", "baseline", [0x05E21AED37AF9D3D, 0x7B2309CF723247A5, 0x9851AD3B26BDF3C7, 0x62AD28F9EDF78004, 0x78490AB225961B40]),
    ("extremes", "direct", [0xAC41FD2ABABCECCE, 0x7824458974F228F3, 0xD2760C014547E0A1, 0xC8FC812CBFE4FD53, 0xC3A66B4A966485AC]),
    ("text", "search", [0x383848C81967B287, 0x1B18D811BAEA0387, 0xD0E31E88FFA50C8C, 0x6AC30CBECC6FF078, 0x113E84D6F0911915]),
    ("text", "progressive", [0x0AC452B43BAAFCB1, 0x3D742D8B2A5DA436, 0x25B74C73FAE530F7, 0xFCA646625319CB06, 0x5058651A0B9E985E]),
    ("text", "baseline", [0x01BBAEDA1A6AF54E, 0xC4BCC40219D8B083, 0x4491F5233818B490, 0xE86D4875D61F4FC7, 0x42384E6D7226869E]),
    ("text", "direct", [0x328E112694A384B2, 0x03439E082CC7B271, 0xE0E100DBC1DE3A1E, 0xF7D806567A8C0E21, 0x15612FF5BE7C2EEB]),
    ("white on photo", "search", [0xE773F553F1C22380, 0x21D8292A0B91D28B, 0x6F73AE3D97F5416C, 0xC58C13797D857175, 0xA9CCC23B0F6B403B]),
    ("white on photo", "progressive", [0x2AAD13D9F88304E6, 0x46B12A44801FE629, 0x6B026F7D3941BED5, 0xDBEFCB057E9938A7, 0xC6D9E944C65875B2]),
    ("white on photo", "baseline", [0x5E9B0CA830B446F3, 0x7D09A0D648A48E6A, 0x676485CEB822E22B, 0xD65E593F762770CD, 0x6B4F226983B66519]),
    ("white on photo", "direct", [0x18B586A1A76E0C2E, 0x2FCB2AF9232F9CD0, 0x61761A07F94E347B, 0x36768975050469C0, 0x1FB2D67A4D5BCE06]),
    ("dot", "search", [0xC80CF3471E4E34E1, 0x770B459C8AC50EF5, 0x82347E9BC1E4ACC1, 0x40845A907336EF2D, 0x765BFCF3426E473D]),
    ("dot", "progressive", [0x6B1BDD8A06D67781, 0x50F7D8C53AE08485, 0x9119E92338E56BDD, 0xCB03E67E9151F84D, 0x002F82508F84CF95]),
    ("dot", "baseline", [0x432A547396365535, 0x0864F913208FF545, 0x70B246A705B76BF9, 0x9EB8F62438079CF9, 0x80FA0DD9975B5585]),
    ("dot", "direct", [0xDE7754CE12A16B61, 0x94F5F3393D4C3D89, 0x465A185DB4E83001, 0x6413A2D5A7C58329, 0x44A747E6ED4C4F25]),
];

const LARGE: u64 = 0xAD7B53C17B13CB72;

#[test]
fn files_are_the_recorded_ones() {
    let mut found = Vec::new();
    for image in &pictures() {
        for (mode, set) in modes() {
            let hashes = QUALITIES.map(|quality| hash(image, set(EncodeOptions::new(quality))));
            found.push((image.name, mode, hashes));
        }
    }
    if found != EXPECTED {
        for (name, mode, hashes) in &found {
            let hashes = hashes.map(|hash| format!("{hash:#018X}")).join(", ");
            println!("    ({name:?}, {mode:?}, [{hashes}]),");
        }
        for (found, expected) in found.iter().zip(EXPECTED) {
            assert_eq!(found, expected);
        }
        panic!("the table has {} rows of {}", EXPECTED.len(), found.len());
    }
}

/// A run of blocks without coefficients longer than one symbol can say, and
/// bands of rows that threads may divide between them.
#[test]
fn a_large_picture_is_the_recorded_one() {
    let large = image("large", 2064, 1100, |x, y| {
        let dot = x < 1100 && y == 1060;
        [if dot { 90 } else { 128 }, 128, 120 + (x / 700)]
    });
    let mut hash = Hash::NEW;
    for (_, set) in modes() {
        let options = set(EncodeOptions::new(70));
        let (width, height) = (large.width, large.height);
        let file = encode_rgb8(&large.pixels, width, height, &options).unwrap();
        for threads in [2, 5] {
            let options = options.with_threads(threads);
            let mut encoder = RowEncoder::rgb8(width, height, &options).unwrap();
            for rows in large.pixels.chunks(width as usize * 3 * 37) {
                encoder.push_rows(rows).unwrap();
            }
            assert!(encoder.finish().unwrap() == file, "{threads} threads");
        }
        hash.add_file(&file);
    }
    assert_eq!(hash.0, LARGE, "{:#018X}", hash.0);
}
