//! Where the symbols of a scan go: to a count of each, from which its Huffman
//! tables are made, or to the file.

use super::huffman::{Codes, Counts};

/// The Huffman tables a scan uses, by their place in [`Sink::symbol`].
pub(super) const DC: usize = 0;
pub(super) const AC: usize = 2;
/// Two DC tables and two AC ones, the first of each for luma.
pub(super) const TABLES: usize = 4;

pub(super) trait Sink {
    /// What changes with each symbol. The caller keeps it in a variable of its
    /// own, so that it can stay in registers, and hands it to every function.
    type State;

    /// Whether it matters which bits [`bits`](Self::bits) is given, and not only
    /// how many.
    const WRITES: bool;

    /// Takes the state out, for the first symbols that come next.
    fn take(&mut self) -> Self::State;

    /// Takes it back once they are written.
    fn put_back(&mut self, state: Self::State);

    /// A symbol of the table `table`, and then the lowest `count` bits of
    /// `value`, of which there are at most 16.
    fn symbol(&mut self, state: &mut Self::State, table: usize, symbol: u8, value: u32, count: u32);

    /// The symbols of an AC coefficient after `zeros` others, of the table
    /// `table`. The `low` lowest bits of its magnitude are left out, and what is
    /// left is not zero. A sink is always given the same `low`.
    #[inline(always)]
    fn coefficient(
        &mut self,
        state: &mut Self::State,
        table: usize,
        mut zeros: u32,
        value: i32,
        low: u32,
    ) {
        while zeros > 15 {
            self.symbol(state, table, 0xF0, 0, 0);
            zeros -= 16;
        }
        let (bits, suffix) = split(value, low);
        self.symbol(state, table, (zeros << 4 | bits) as u8, suffix, bits);
    }

    /// The lowest `count` bits of `value`, as they are; at most 64.
    fn bits(&mut self, state: &mut Self::State, value: u64, count: u32);

    /// The end of a restart interval.
    fn restart(&mut self, state: &mut Self::State);
}

/// How many bits the magnitude of an AC coefficient has without its `low` lowest,
/// and what is written of them: for a negative value the complement.
#[inline(always)]
fn split(value: i32, low: u32) -> (u32, u32) {
    let sign = value >> 31;
    let magnitude = ((value ^ sign) - sign) >> low;
    (32 - magnitude.leading_zeros(), (magnitude ^ sign) as u32)
}

pub(super) struct Counter {
    pub(super) counts: Box<[Counts; TABLES]>,
    /// The bits that are written as they are.
    pub(super) plain: u64,
}

impl Counter {
    pub(super) fn new() -> Self {
        Self {
            counts: Box::new([[0; 256]; TABLES]),
            plain: 0,
        }
    }
}

impl Sink for Counter {
    /// The bits that are written as they are.
    type State = u64;
    const WRITES: bool = false;

    #[inline(always)]
    fn take(&mut self) -> u64 {
        self.plain
    }

    #[inline(always)]
    fn put_back(&mut self, plain: u64) {
        self.plain = plain;
    }

    #[inline(always)]
    fn symbol(&mut self, plain: &mut u64, table: usize, symbol: u8, _value: u32, count: u32) {
        self.counts[table][usize::from(symbol)] += 1;
        *plain += u64::from(count);
    }

    #[inline(always)]
    fn bits(&mut self, plain: &mut u64, _value: u64, count: u32) {
        *plain += u64::from(count);
    }

    #[inline(always)]
    fn restart(&mut self, _plain: &mut u64) {}
}

/// Coefficients from `-SMALL` to `SMALL - 1` are written with one table.
const SMALL: i32 = 16;

/// For each number of zeros up to 15, and each of the coefficients that are
/// small: all the bits, and in the lowest eight bits how many they are.
type Small = [[u32; 2 * SMALL as usize]; 16];

fn small(codes: &Codes, low: u32) -> Small {
    let mut small = [[0; 2 * SMALL as usize]; 16];
    for (value, at) in (-SMALL..SMALL).zip(0..) {
        let (bits, suffix) = split(value, low);
        let suffix = suffix & ((1 << bits) - 1);
        for (zeros, entries) in small.iter_mut().enumerate() {
            let symbol = zeros << 4 | bits as usize;
            let (code, length) = (codes.code[symbol], codes.length[symbol]);
            let all = u32::from(code) << bits | suffix;
            entries[at] = all << 8 | (u32::from(length) + bits);
        }
    }
    small
}

/// Bytes held before they go to the file.
const HELD: usize = 1024;

/// Writes the bits of a scan, with a zero after each byte of ones.
///
/// Each symbol writes eight bytes to a buffer and goes on by as many as are
/// whole. Whether one is whole is as good as random, so there is no branch on
/// it. The bytes of ones are found later, eight bytes at a time.
pub(super) struct Writer {
    /// For each symbol its code, and in the lowest eight bits its length.
    codes: Box<[[u32; 256]; TABLES]>,
    /// The same for whole coefficients, of the AC tables.
    small: Box<[Small; TABLES - AC]>,
    out: Vec<u8>,
    held: Box<[u8; HELD]>,
    place: Place,
    restarts: u8,
}

/// Where the next bits go.
#[derive(Clone, Copy, Default)]
pub(super) struct Place {
    /// The whole bytes that are held.
    bytes: usize,
    /// The bits behind them, the last of them lowest. What is above them was
    /// written before.
    last: u64,
    /// How many there are: fewer than 8 between calls.
    count: u32,
}

impl Writer {
    /// Writes after what `out` holds. `low` is what
    /// [`coefficient`](Sink::coefficient) will be given.
    pub(super) fn new(codes: &[Codes; TABLES], low: u32, out: Vec<u8>) -> Self {
        let mut packed = Box::new([[0; 256]; TABLES]);
        for (packed, codes) in packed.iter_mut().zip(codes) {
            for ((packed, &code), &length) in packed.iter_mut().zip(&codes.code).zip(&codes.length)
            {
                *packed = u32::from(code) << 8 | u32::from(length);
            }
        }
        Self {
            codes: packed,
            small: Box::new([&codes[AC], &codes[AC + 1]].map(|codes| small(codes, low))),
            out,
            held: Box::new([0; HELD]),
            place: Place::default(),
            restarts: 0,
        }
    }

    /// Takes `count` bits, at most 32, with nothing above them in `value`.
    #[inline(always)]
    fn push(&mut self, place: &mut Place, value: u64, count: u32) {
        debug_assert!(count <= 32 && value >> count == 0);
        if place.bytes > HELD - 8 {
            stuff(&mut self.out, &self.held[..HELD.min(place.bytes)]);
            place.bytes = 0;
        }
        let last = place.last << count | value;
        let count = place.count + count;
        // Without any bits this writes something else, which the next bits
        // write over.
        let word = last.wrapping_shl(64 - count);
        self.held[place.bytes..place.bytes + 8].copy_from_slice(&word.to_be_bytes());
        *place = Place {
            bytes: place.bytes + count as usize / 8,
            last,
            count: count % 8,
        };
    }

    /// Fills the last byte with ones, and gives all bytes to the file.
    #[inline(never)]
    fn flush(&mut self, mut place: Place) {
        let fill = place.count.wrapping_neg() % 8;
        self.push(&mut place, (1 << fill) - 1, fill);
        stuff(&mut self.out, &self.held[..place.bytes]);
    }

    /// The bytes that are written, for the caller to take away.
    pub(super) const fn out(&mut self) -> &mut Vec<u8> {
        &mut self.out
    }

    /// Ends the scan and gives back the bytes.
    pub(super) fn finish(mut self) -> Vec<u8> {
        self.flush(self.place);
        self.out
    }
}

/// Appends bytes, with a zero after each that is all ones.
fn each(out: &mut Vec<u8>, bytes: &[u8]) {
    for &byte in bytes {
        out.push(byte);
        if byte == 0xFF {
            out.push(0);
        }
    }
}

/// Does the same, eight bytes at a time.
#[inline(never)]
fn stuff(out: &mut Vec<u8>, bytes: &[u8]) {
    let (words, rest) = bytes.as_chunks::<8>();
    for bytes in words {
        let word = u64::from_ne_bytes(*bytes);
        // Whether a byte is all ones: its complement has a zero byte.
        let ones = 0x0101_0101_0101_0101;
        if (!word).wrapping_sub(ones) & word & (ones << 7) == 0 {
            out.extend_from_slice(bytes);
        } else {
            each(out, bytes);
        }
    }
    each(out, rest);
}

impl Sink for Writer {
    type State = Place;
    const WRITES: bool = true;

    #[inline(always)]
    fn take(&mut self) -> Place {
        self.place
    }

    #[inline(always)]
    fn put_back(&mut self, place: Place) {
        self.place = place;
    }

    #[inline(always)]
    fn symbol(&mut self, place: &mut Place, table: usize, symbol: u8, value: u32, count: u32) {
        let packed = self.codes[table][usize::from(symbol)];
        let (code, length) = (packed >> 8, packed & 0xFF);
        debug_assert!(length > 0, "symbol {symbol:#x} has no code");
        let value = u64::from(value) & ((1 << count) - 1);
        self.push(place, u64::from(code) << count | value, length + count);
    }

    #[inline(always)]
    fn coefficient(
        &mut self,
        place: &mut Place,
        table: usize,
        mut zeros: u32,
        value: i32,
        low: u32,
    ) {
        while zeros > 15 {
            self.symbol(place, table, 0xF0, 0, 0);
            zeros -= 16;
        }
        let at = (value + SMALL) as usize;
        if at < 2 * SMALL as usize {
            let packed = self.small[table - AC][zeros as usize & 15][at];
            self.push(place, u64::from(packed >> 8), packed & 0xFF);
        } else {
            let (bits, suffix) = split(value, low);
            self.symbol(place, table, (zeros << 4 | bits) as u8, suffix, bits);
        }
    }

    #[inline(always)]
    fn bits(&mut self, place: &mut Place, value: u64, count: u32) {
        if count > 32 {
            let rest = count - 32;
            self.push(place, value << (64 - count) >> 32, 32);
            self.push(place, value & ((1 << rest) - 1), rest);
        } else {
            self.push(place, value & ((1 << count) - 1), count);
        }
    }

    #[inline(always)]
    fn restart(&mut self, place: &mut Place) {
        self.flush(*place);
        *place = Place::default();
        self.out.extend([0xFF, 0xD0 + self.restarts]);
        self.restarts = (self.restarts + 1) % 8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_of_ones_are_stuffed_and_the_last_is_filled() {
        let codes = Codes {
            code: [0; 256],
            length: [0; 256],
        };
        let mut writer = Writer::new(&[codes; TABLES], 0, vec![7]);
        let mut place = writer.take();
        writer.bits(&mut place, 0xFFFF_FFFF, 16);
        writer.bits(&mut place, 0x1234, 16);
        writer.bits(&mut place, 0x0102, 16);
        writer.bits(&mut place, 0x0304, 16);
        writer.bits(&mut place, 0xAB_FFFF_0506_0708, 40);
        writer.bits(&mut place, 0b01, 2);
        writer.restart(&mut place);
        writer.bits(&mut place, 0xFE, 8);
        writer.bits(&mut place, 1, 1);
        writer.put_back(place);
        assert_eq!(
            writer.finish(),
            [
                7, 0xFF, 0, 0xFF, 0, 0x12, 0x34, 1, 2, 3, 4, 0xFF, 0, 5, 6, 7, 8, 0x7F, 0xFF, 0xD0,
                0xFE, 0xFF, 0
            ]
        );
    }
}
