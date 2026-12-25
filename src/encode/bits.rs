//! Where the symbols of a scan go: to a count of each, from which its Huffman
//! tables are made, or to the file.

use super::huffman::{Codes, Counts};

/// The Huffman tables a scan uses, by their place in [`Sink::symbol`].
pub(super) const DC: usize = 0;
pub(super) const AC: usize = 2;
/// Two DC tables and two AC ones, the first of each for luma.
pub(super) const TABLES: usize = 4;

pub(super) trait Sink {
    /// A symbol of the table `table`.
    fn symbol(&mut self, table: usize, symbol: u8);

    /// The lowest `count` bits of `value`, as they are; at most 16.
    fn bits(&mut self, value: u32, count: u32);

    /// The end of a restart interval.
    fn restart(&mut self);
}

pub(super) struct Counter {
    pub(super) counts: Box<[Counts; TABLES]>,
}

impl Counter {
    pub(super) fn new() -> Self {
        Self {
            counts: Box::new([[0; 256]; TABLES]),
        }
    }
}

impl Sink for Counter {
    #[inline]
    fn symbol(&mut self, table: usize, symbol: u8) {
        self.counts[table][usize::from(symbol)] += 1;
    }

    #[inline]
    fn bits(&mut self, _value: u32, _count: u32) {}

    fn restart(&mut self) {}
}

/// Writes the bits of a scan, with a zero after each byte of ones.
pub(super) struct Writer {
    codes: Box<[Codes; TABLES]>,
    out: Vec<u8>,
    /// The bits that are not written yet, the last of them lowest.
    held: u64,
    /// How many there are: fewer than 32 between calls.
    count: u32,
    restarts: u8,
}

impl Writer {
    /// Writes after what `out` holds.
    pub(super) fn new(codes: Box<[Codes; TABLES]>, out: Vec<u8>) -> Self {
        Self {
            codes,
            out,
            held: 0,
            count: 0,
            restarts: 0,
        }
    }

    #[inline]
    fn push(&mut self, value: u32, count: u32) {
        debug_assert!(count <= 16 && value >> count == 0);
        self.held = self.held << count | u64::from(value);
        self.count += count;
        if self.count >= 32 {
            self.count -= 32;
            let word = (self.held >> self.count) as u32;
            // Whether a byte is all ones: its complement has a zero byte.
            let zeros = !word;
            if zeros.wrapping_sub(0x0101_0101) & word & 0x8080_8080 == 0 {
                self.out.extend_from_slice(&word.to_be_bytes());
            } else {
                word.to_be_bytes().iter().for_each(|&byte| self.byte(byte));
            }
        }
    }

    fn byte(&mut self, byte: u8) {
        self.out.push(byte);
        if byte == 0xFF {
            self.out.push(0);
        }
    }

    /// Fills the last byte with ones.
    fn flush(&mut self) {
        let fill = self.count.wrapping_neg() % 8;
        self.held = self.held << fill | ((1 << fill) - 1);
        self.count += fill;
        while self.count > 0 {
            self.count -= 8;
            self.byte((self.held >> self.count) as u8);
        }
    }

    /// Ends the scan and gives back the bytes.
    pub(super) fn finish(mut self) -> Vec<u8> {
        self.flush();
        self.out
    }
}

impl Sink for Writer {
    #[inline]
    fn symbol(&mut self, table: usize, symbol: u8) {
        let codes = &self.codes[table];
        let length = u32::from(codes.length[usize::from(symbol)]);
        debug_assert!(length > 0, "symbol {symbol:#x} has no code");
        self.push(u32::from(codes.code[usize::from(symbol)]), length);
    }

    #[inline]
    fn bits(&mut self, value: u32, count: u32) {
        self.push(value & ((1 << count) - 1), count);
    }

    fn restart(&mut self) {
        self.flush();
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
        let mut writer = Writer::new(Box::new([codes; TABLES]), vec![7]);
        writer.bits(0xFFFF_FFFF, 16);
        writer.bits(0x1234, 16);
        writer.bits(0x0102, 16);
        writer.bits(0x0304, 16);
        writer.bits(0b01, 2);
        writer.restart();
        writer.bits(0xFE, 8);
        writer.bits(1, 1);
        assert_eq!(
            writer.finish(),
            [
                7, 0xFF, 0, 0xFF, 0, 0x12, 0x34, 1, 2, 3, 4, 0x7F, 0xFF, 0xD0, 0xFE, 0xFF, 0
            ]
        );
    }
}
