//! The bytes the encoder writes, against hashes recorded before.
//!
//! A change that is not meant to alter files leaves this table alone. One that
//! is meant to records it again: the failing test prints the new table.

use jpeg_turbo::{
    Effort, EncodeOptions, Layout, QuantTables, RowEncoder, Scans, encode_gray8, encode_rgb8,
};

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
        ("progressive", |options| options.with_scans(Scans::Refined)),
        ("baseline", |options| options.with_progressive(false)),
        ("direct", |options| {
            let options = options.with_progressive(false);
            options.with_optimized_huffman(false)
        }),
    ]
}

/// All files of a picture, a mode and a quality: with and without trellis as
/// told, in every subsampling and in grey, with restart markers and other
/// tables.
fn hash(image: &Image, options: EncodeOptions<'_>, trellis: &[bool]) -> u64 {
    let mut hash = Hash::NEW;
    for &trellis in trellis {
        add_files(&mut hash, image, options.with_trellis(trellis));
    }
    hash.0
}

fn add_files(hash: &mut Hash, image: &Image, options: EncodeOptions<'_>) {
    let gray: Vec<u8> = image.pixels.iter().step_by(3).copied().collect();
    let (width, height) = (image.width, image.height);
    for subsampling in [Layout::I444, Layout::I422, Layout::I420] {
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

const QUALITIES: [u8; 5] = [5, 40, 75, 92, 100];

/// For each picture and mode, one hash for each of [`QUALITIES`].
type Rows = [(&'static str, &'static str, [u64; 5])];

/// With ImageMagick's quantization tables.
#[rustfmt::skip]
const IMAGE_MAGICK: &Rows = &[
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

/// With jpegli's quantization tables.
#[rustfmt::skip]
const JPEGLI: &Rows = &[
    ("photo", "search", [0x9C5DD090F5EF01CF, 0xC4F6653298C83712, 0x03DA4962374D8F11, 0xD7A3BAC7762463A0, 0x41505697A6270C8C]),
    ("photo", "progressive", [0x21103D3613C0C4DE, 0xB017837E38ADC513, 0x90CE7C5645B9E10F, 0x8281703383C5E0D2, 0xAA09D862FAA89033]),
    ("photo", "baseline", [0x5368CA323C97566D, 0xB0BC06719554B42C, 0xBED38AACE596F6BE, 0x81BDC2FCA3B4A785, 0x635F80EB7DFACB02]),
    ("photo", "direct", [0x6F921D0A13CC6969, 0xC4AE152BAD5D4568, 0x1F6A55B9D67F1F8D, 0x60B411EED99F82E4, 0x7262F07FA6E76728]),
    ("narrow photo", "search", [0x4C4EAB7F3AFCF09C, 0xB55AB2B156AA3DD7, 0x658253DA90CFF98C, 0x106E591BE1215AA9, 0x81E07F0AB033A655]),
    ("narrow photo", "progressive", [0x0A23B8543B156D28, 0x60D6CE52484EB7D2, 0xBFDA74B6E1902256, 0x22FD366C3755ACA7, 0xBF6FF7C8CADA48A8]),
    ("narrow photo", "baseline", [0xF1381E8BD9CE1007, 0x27F0BB57D17218A2, 0xB517B5089FA7B44B, 0xFE640D0DB21F7CEE, 0xA331A5B4FFF44C14]),
    ("narrow photo", "direct", [0x711C7E5A413FB31A, 0xCC363F6F5D1ABD00, 0xAED27B4FDA774DD5, 0x349910E0DF721984, 0x5A7419797CF2B83C]),
    ("noise", "search", [0xFA2BEE7A74F27ED2, 0x1997B38FAE45174D, 0xF05EFF01D3790AF8, 0x34DDFE1FDAD3170A, 0x7AAF0734E7DEB83A]),
    ("noise", "progressive", [0x42DB4573ED87759B, 0x894C1D6971BDE830, 0x5580E5BD6E6CB8AE, 0x09E1C248A063766F, 0x39538ED83E182276]),
    ("noise", "baseline", [0xD045CCAB83D2EBE9, 0xB1CFE7D59AE29D8E, 0xE478E30E281044FC, 0xADDE977BE444D9B3, 0xB111A09C93754EF2]),
    ("noise", "direct", [0x01B921EFA065F811, 0x836322869C43B9F9, 0xFDC8A14D1CE6C590, 0xCC821453BFD4007B, 0xBE237F2A4C647C19]),
    ("extremes", "search", [0xD36FCCA5C81E0E33, 0x6145028972078308, 0x28C0977B4EAE3822, 0x2BB02D0DBBD52B01, 0x2828F0D53B407AAB]),
    ("extremes", "progressive", [0x2520371D18DC01B6, 0xB3F1661E5AC00056, 0xB297414782DA42B2, 0x9DFC7E406AF94189, 0x1BE8AE10ACC63733]),
    ("extremes", "baseline", [0x3509E056F4D1CC16, 0x375E7F5175FB4226, 0x9A508E14DB8F9833, 0x58A7150292736C0B, 0x0E257C353F3300E9]),
    ("extremes", "direct", [0xB8133A0DC89A9EFA, 0xFC286425E7AA1704, 0x05E8DC1C16B0C492, 0x757ACA2015AD820C, 0x30BBF6B340E3C82C]),
    ("text", "search", [0x3FD7C79250B8488D, 0x3F8849FA98EF2BD5, 0xC8B3EDC697EE07E2, 0x7B87DC1E1E4E3C90, 0xD7E34A7984448F05]),
    ("text", "progressive", [0xB19CDB076DAE136E, 0x59A5DA71F6E980E3, 0xC5C03E2EC395ECF8, 0x101040D70BB5C207, 0x3EA99A39E55A47AC]),
    ("text", "baseline", [0xC1F8B9003B4E825E, 0x401E808448E12D44, 0x2F58B2FCF9632DEF, 0x8692414A37D81617, 0x70A911817E64D9D7]),
    ("text", "direct", [0x4C4D550FE7C13D36, 0x861A3E52A36957D1, 0x26797282B3F49892, 0x91BB2C1A877157F3, 0xD8DA2D721ACF6DC0]),
    ("white on photo", "search", [0x149854E1CBBABDE4, 0xCB921F6BDEB5E83B, 0x36ECE8F349FDF8FB, 0xAF4366E25D359C82, 0x19D00F7A6AA928C8]),
    ("white on photo", "progressive", [0x4A4A2B2E2E987752, 0xF3B6E755D9139F02, 0x99EFA363BB438187, 0xBEE43ED760C2E1E1, 0x9DF371E4A8DC5166]),
    ("white on photo", "baseline", [0xF08FDDDE6769D6CA, 0xE7B328046954E345, 0xD42C08E0187D4004, 0xEDDDB3051154172A, 0xF2AB7EAAE402ED6A]),
    ("white on photo", "direct", [0xE56998D86AB70F4E, 0xEE2E265A7844C9D8, 0xFDB1E1A302001BE1, 0xF91F439BD0D3C702, 0x37923990726F9BE0]),
    ("dot", "search", [0x9C2A65C90C1FC229, 0x1EEBF22D8E2CE841, 0x8E081465C20CB311, 0xEEFF93440E655F55, 0xBE6065816D1A1C9D]),
    ("dot", "progressive", [0x682648141BEE5EED, 0x8CCA5B526632F22D, 0xC536E5B91420C17D, 0x6BFF70AFE481AF5D, 0x21DA0C5F22108EF1]),
    ("dot", "baseline", [0xF9F1C75EDFDB7999, 0xBDB77965572AC2C1, 0xC16FDDBCE5936375, 0xBF882BF48E391197, 0x7A61402B7A9EE38D]),
    ("dot", "direct", [0x410E55D36E750BD5, 0xB5CF94B543C145C5, 0x285BC1A54B8B5C91, 0xDF5886BE7C12E86F, 0x74CF959FD4D72855]),
];

/// With jpegli's quantization tables and adaptive quantization.
#[rustfmt::skip]
const ADAPTIVE: &Rows = &[
    ("photo", "search", [0x5677DB870FA76491, 0xF8769C32170B2242, 0x2A0E459395CE6C83, 0xFFCFDD26A3EAD9F9, 0x25CA0B92AC1704C1]),
    ("photo", "progressive", [0xE08108FB83617423, 0x94317F8797C2BBCC, 0x36C695ACFD607FD2, 0x41FEEECF352A3A67, 0x8373C3BD7C2580E4]),
    ("photo", "baseline", [0x5A7E6483AC418B8C, 0xF43BF1EE213D760A, 0x3DF56293E7019571, 0xE59C0B41BC11C032, 0xF5848211D32A661B]),
    ("photo", "direct", [0xCF005D411EAFC0B5, 0xE6C9EB31DE7DEFC1, 0x32B6590945FA0B84, 0x9BEF6BF67E627DDA, 0x3458D3078D358D0B]),
    ("narrow photo", "search", [0x8BA67357ED213D20, 0xDCAABFF977C09B63, 0x71DF3C4878D5E01A, 0xE3E522F08C2BDDCF, 0x4B4F399C8CD25168]),
    ("narrow photo", "progressive", [0x1E6189237595FEA7, 0x4F78DD2279C983E1, 0xE903735A997145EC, 0x7F9F41E34BEEAAD4, 0xD11D7B5018352606]),
    ("narrow photo", "baseline", [0x5D739CD13FC73628, 0xA1EF5F0F85A2A56C, 0x5E6E3A5361729653, 0xD97255951ECB6780, 0x4EAB53B5B393F1AB]),
    ("narrow photo", "direct", [0xBFB0BC041D74E81E, 0x09C03723607DCB1C, 0x23E497AC9EDDC1E4, 0xA76ACD2138E42064, 0x792492F4B854B47C]),
    ("noise", "search", [0xF37202F949B757AC, 0x7B9AD1F6D8F07A82, 0x8132982A6DEF5944, 0x7D91BCE223305599, 0x9615483A27EAB99E]),
    ("noise", "progressive", [0x35158875C2878C16, 0xC46398405C813E19, 0xA5925A1D260C9180, 0x7F5405C95BA9B673, 0x153664316A5E27DD]),
    ("noise", "baseline", [0x77C30AFD29C43370, 0x7D7495695967EDB0, 0xB8826502E4D945C4, 0x3FE35530CAFB6AA8, 0x0DF7C3343B88C698]),
    ("noise", "direct", [0x11E356F678E0FBFD, 0x18CEBE398387EF96, 0x7CF76373DA6358D2, 0x88740236639A6DFB, 0xAF1E110AA8D62EFB]),
    ("extremes", "search", [0x486F94C81C136088, 0x69E5D471E111AF03, 0x366F6AB00521FEB7, 0x6E2464825614AF6A, 0x50207CA6905B5B82]),
    ("extremes", "progressive", [0xF7023DAE833E5616, 0xBD6BB58621401B16, 0x832C70E46F9865CF, 0xAC142257386DFF5A, 0x41399DC490FA074A]),
    ("extremes", "baseline", [0x6573930EE8483040, 0x80EE8F13B4754703, 0x504169C1C9DA5204, 0x3E2311D25CCEF90C, 0xA98176BF233A7191]),
    ("extremes", "direct", [0x43EDCDAF36FE79C5, 0x9930CF8F6610E7F7, 0x79C7EA75648A9912, 0x26B48301CD6245AE, 0x19B81BB698A41A17]),
    ("text", "search", [0xD162623D5365D0D7, 0x69C7D14079501F8B, 0x1A0D75B97D3C5C9D, 0x17C54916AB6F3751, 0x43082499394C65A8]),
    ("text", "progressive", [0x2DD0ACB3D89B2DD0, 0x9261575D1D589230, 0x1440C5467D783A5D, 0x5BA07F0232C4591B, 0x03728423EA511B26]),
    ("text", "baseline", [0x90E1CA3E18AAF10B, 0x9F207081D3353CC8, 0xA7BAF38A82E7281F, 0x1723061AAA678103, 0x3C2E7C06265305C0]),
    ("text", "direct", [0x4D8A51AE2E9007FA, 0x1ACD0B369E98A09D, 0x597020FD19C62820, 0x30B13F45716D0158, 0xD9A29C18687F880F]),
    ("white on photo", "search", [0x57C1E0107B3C3C3F, 0x14648FF06C3E6A36, 0x7B1EE8C874BD5A2C, 0x38848FF704F068FA, 0xEFEC1FFA9E1EF5F7]),
    ("white on photo", "progressive", [0xE82B85D485F66286, 0xF4EE714A093A32C7, 0x009DA121B57278A4, 0x7A4C3061B80C3803, 0x7D56958B1D097FA7]),
    ("white on photo", "baseline", [0xC585D3C296D3276F, 0xDB7D9F02F5745450, 0xCDC091B947DF67DF, 0xC886FDDA23F8A980, 0xA70F2C4A5BC76341]),
    ("white on photo", "direct", [0xA216757A33BB9088, 0x32328D6E307C2F27, 0xC7D215CA40C7C5D4, 0x28A04A2F7DBFDD0B, 0x589900DEF4895F50]),
    ("dot", "search", [0x25AA381F33D65842, 0x71A9B6EE5423F506, 0xA7EF75CB901F1048, 0xD16B9B3D93C258A3, 0x50C6BF3D8EE40603]),
    ("dot", "progressive", [0x7417E3CB83326979, 0x8311AA48B74F17EF, 0xF2AD83E07AE1C91F, 0x8CD0C6C20FCC4516, 0x028CD5E5FC04B49B]),
    ("dot", "baseline", [0x8FBF661EBE6B8A7B, 0xC29A56330BE1504B, 0xF6A237FA1130028D, 0xBD08B713F934D8C6, 0x816AA10BEFF06B67]),
    ("dot", "direct", [0x7364D0A46A6E9497, 0x6F2E18D8FC184D8B, 0xFA32D5D1E88FC064, 0x70986AA3F47B5FB4, 0x460FE45FB6C36CD9]),
];

/// For each effort, with the default tables.
#[rustfmt::skip]
const EFFORTS: &Rows = &[
    ("photo", "best", [0x00A1A69FED531532, 0x6D42982FB9EB2CCD, 0x98B833903D40E1D4, 0x077DD793368A3D8D, 0xC7394C6E154BC21F]),
    ("photo", "balanced", [0xAB729ECBFAB29F6B, 0x19EC288CBBA849EC, 0x605CA90A159D1218, 0x902CE81B7401FF85, 0x3BC8AC8D7432E190]),
    ("photo", "fast", [0xE8A979824C2C0325, 0xD89692B1027C479C, 0x9B22360448E81B89, 0x69CE571F2573AB08, 0x97488DD9A2DB9FBE]),
    ("photo", "fastest", [0x99DB9DC1C76ED3C9, 0x02EB5971828DF5BA, 0xFF084184BA23F3C5, 0xD6E207853EBCD830, 0x243FDB1E08009A9C]),
    ("narrow photo", "best", [0x5205967512BD51FF, 0xE6D951FA71007F40, 0xD4F73AE3C04F366C, 0x9922C588014B26C7, 0x7B14ED3F331A1F2F]),
    ("narrow photo", "balanced", [0x2BB74964F25C1A87, 0xE0DCF9C144710DD2, 0x18988EA67E3D1EA7, 0x279B776EED52A365, 0xD0FEA1651BD8B7EA]),
    ("narrow photo", "fast", [0x5CCC43A07F4D729E, 0xF23068E3170ABF01, 0x376D61C9825233A2, 0x8C171642631E4627, 0x210F61FD265D34BE]),
    ("narrow photo", "fastest", [0x6E15CF4A45579A0A, 0xCDB8FDB345C09DCC, 0x40A08F61CCD8EC39, 0xA4E028215F570807, 0x388ED4FB4C3C1970]),
    ("noise", "best", [0xB95E4930A75F4534, 0x025A22A6182BF3B5, 0xC8A01E2FBFF5894D, 0x7A470F779450C101, 0x59BACB7FDC5DA2BE]),
    ("noise", "balanced", [0x8A78E9E7322B3E68, 0xFCCD7FBCF8198037, 0x3A8B88976AA1DB49, 0x78B1519E344A1548, 0xB16259ADA140D565]),
    ("noise", "fast", [0x529AF44BE09D6D28, 0xEC77883BC98994DB, 0xF861CCB454632C4B, 0x4872BA78C24FCED4, 0x3B4CFBE17AF711DC]),
    ("noise", "fastest", [0xA833A76675588B37, 0x54C1B1CA14F11E05, 0x9D58EEE6538A680F, 0x8ACBA2E6B747966A, 0x882431B9C4088BE2]),
    ("extremes", "best", [0x30F5D96881764BA1, 0x8F8FD2E241903860, 0x7B47FC389B8869FC, 0x243F68AD8900D0A0, 0x3E1FD0E4F8A5E274]),
    ("extremes", "balanced", [0xA58A09E6BDF09277, 0x871FA03D507E3ABC, 0x5ED32E01739196B1, 0x76DB40D7CD92492F, 0x9BFA5DA647E75265]),
    ("extremes", "fast", [0xBAB239C2F168F9F0, 0x0D7136C9E7C4A65B, 0x864C5D2AED4D18AB, 0x9AAA6AC4B6DE9AA6, 0xF38CA5C75ABFB3FB]),
    ("extremes", "fastest", [0x745819856286F4ED, 0x358DA7D08F3B0F47, 0xDA9D92AD3D8A84A8, 0xB5F7997EA564435C, 0x23B8654911BC7C1C]),
    ("text", "best", [0x37F8190CD004FC2D, 0xA7284CABEABED1EA, 0x649676A02E2DDD83, 0xAD160AED3FC9B84B, 0xFFD0916A9A1D655C]),
    ("text", "balanced", [0x96E482F9DBC55B6D, 0xA9CC76E8B1356198, 0x81C3CE399DA0069B, 0xC90F4EA9B9D6B74F, 0x91EE4C9EA15AF420]),
    ("text", "fast", [0x7B52617DB32B9440, 0x2084CE342F571881, 0xAB5CE6C056AF2EDB, 0x4411B71F392FC46C, 0xD14D75D7BD6F8DA9]),
    ("text", "fastest", [0xD4224BDA7528F716, 0x7D1947EAA8DD58B5, 0xB0563AF51FD88D74, 0x35107A3FB8190B6A, 0xD9A29C18687F880F]),
    ("white on photo", "best", [0xB7BBF9B1F31B3505, 0x9B6A9FFEA4EFA52F, 0xC801AC3EE6A8511E, 0xA3D570026BAFCBB5, 0x2D7231CFAFDF22FA]),
    ("white on photo", "balanced", [0x0E845708795D4E05, 0x42977B7C797DAE63, 0x8C153F6F45CFD8EA, 0xF69DACD5444CDE2E, 0x093A6A1038553A8B]),
    ("white on photo", "fast", [0x7B3AD59ECE866ADD, 0x2D38172AEB88697E, 0xF4A970814CEAC671, 0x61E7AFFCC0120B38, 0x07D7DF28086A4BE2]),
    ("white on photo", "fastest", [0x9D4A9688B385323E, 0xA17AF7875235CB49, 0x8FAC58708403A195, 0xC1A3EA3E03FDD2D0, 0x6FAAE21AD9E9C2C8]),
    ("dot", "best", [0x25AA381F33D65842, 0x71A9B6EE5423F506, 0xA7EF75CB901F1048, 0xD16B9B3D93C258A3, 0x50C6BF3D8EE40603]),
    ("dot", "balanced", [0xA2C64B5F3626A550, 0x63E08F7F47B36116, 0xE77D6530FCD2C8FE, 0xC74914CE71A6DE0F, 0xC69767ACA95A4677]),
    ("dot", "fast", [0xA2C64B5F3626A550, 0x63E08F7F47B36116, 0xE77D6530FCD2C8FE, 0xC74914CE71A6DE0F, 0xC69767ACA95A4677]),
    ("dot", "fastest", [0x7364D0A46A6E9497, 0x6F2E18D8FC184D8B, 0xFA32D5D1E88FC064, 0x70986AA3F47B5FB4, 0x460FE45FB6C36CD9]),
];

fn check(expected: &Rows, options: impl Fn(u8) -> EncodeOptions<'static>, trellis: &[bool]) {
    let mut found = Vec::new();
    for image in &pictures() {
        for (mode, set) in modes() {
            let hashes = QUALITIES.map(|quality| hash(image, set(options(quality)), trellis));
            found.push((image.name, mode, hashes));
        }
    }
    compare(&found, expected);
}

fn compare(found: &Rows, expected: &Rows) {
    if found != expected {
        for (name, mode, hashes) in found {
            let hashes = hashes.map(|hash| format!("{hash:#018X}")).join(", ");
            println!("    ({name:?}, {mode:?}, [{hashes}]),");
        }
        for (found, expected) in found.iter().zip(expected) {
            assert_eq!(found, expected);
        }
        panic!("the table has {} rows of {}", expected.len(), found.len());
    }
}

#[test]
fn files_with_the_tables_of_imagemagick_are_the_recorded_ones() {
    let options = |quality| {
        EncodeOptions::new(quality)
            .with_effort(Effort::Best)
            .with_quant_tables(QuantTables::ImageMagick)
    };
    check(IMAGE_MAGICK, options, &[true, false]);
}

#[test]
fn files_with_the_tables_of_jpegli_are_the_recorded_ones() {
    let options = |quality| {
        EncodeOptions::new(quality)
            .with_effort(Effort::Best)
            .with_quant_tables(QuantTables::Jpegli)
    };
    check(JPEGLI, options, &[true, false]);
}

#[test]
fn adaptively_quantized_files_are_the_recorded_ones() {
    let options = |quality| {
        let options = EncodeOptions::new(quality)
            .with_effort(Effort::Best)
            .with_quant_tables(QuantTables::Jpegli);
        options.with_adaptive_quantization(true)
    };
    // It does nothing with the trellis.
    check(ADAPTIVE, options, &[false]);
}

#[test]
fn files_of_each_effort_are_the_recorded_ones() {
    let efforts = [
        ("best", Effort::Best),
        ("balanced", Effort::Balanced),
        ("fast", Effort::Fast),
        ("fastest", Effort::Fastest),
    ];
    let mut found = Vec::new();
    for image in &pictures() {
        for (name, effort) in efforts {
            let hashes = QUALITIES.map(|quality| {
                let mut hash = Hash::NEW;
                let options = EncodeOptions::new(quality).with_effort(effort);
                add_files(&mut hash, image, options);
                hash.0
            });
            found.push((image.name, name, hashes));
        }
    }
    compare(&found, EFFORTS);
}

const LARGE: u64 = 0xAD7B53C17B13CB72;
const LARGE_ADAPTIVE: u64 = 0xD19C15E7A74A4D10;

/// A run of blocks without coefficients longer than one symbol can say, and
/// bands of rows that threads may divide between them.
#[test]
fn a_large_picture_is_the_recorded_one() {
    let large = image("large", 2064, 1100, |x, y| {
        let dot = x < 1100 && y == 1060;
        [if dot { 90 } else { 128 }, 128, 120 + (x / 700)]
    });
    let hash = |options: EncodeOptions<'static>| {
        let mut hash = Hash::NEW;
        for (_, set) in modes() {
            let options = set(options);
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
        hash.0
    };
    let options = EncodeOptions::new(70)
        .with_effort(Effort::Best)
        .with_subsampling(Layout::I420);
    let found = hash(options.with_quant_tables(QuantTables::ImageMagick));
    assert_eq!(found, LARGE, "{found:#018X}");
    let options = options.with_quant_tables(QuantTables::Jpegli);
    let options = options.with_trellis(false).with_adaptive_quantization(true);
    assert_eq!(hash(options), LARGE_ADAPTIVE, "{:#018X}", hash(options));
}
