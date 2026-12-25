//! Where the symbols of a scan go: to a count of each, from which its Huffman
//! tables are made, or to the file.

use super::huffman::{Codes, Counts};

/// The Huffman tables a scan uses, by their place in [`Sink::symbol`].
pub(super) const DC: usize = 0;
pub(super) const AC: usize = 2;
/// Two DC tables and two AC ones, the first of each for luma.
pub(super) const TABLES: usize = 4;

pub(super) trait Sink {
    /// A symbol of the table `table`, and then the lowest `count` bits of
    /// `value`, of which there are at most 16.
    fn symbol(&mut self, table: usize, symbol: u8, value: u32, count: u32);

    /// The lowest `count` bits of `value`, as they are; at most 64.
    fn bits(&mut self, value: u64, count: u32);

    /// The end of a restart interval.
    fn restart(&mut self);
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
    #[inline(always)]
    fn symbol(&mut self, table: usize, symbol: u8, _value: u32, count: u32) {
        self.counts[table][usize::from(symbol)] += 1;
        self.plain += u64::from(count);
    }

    #[inline(always)]
    fn bits(&mut self, _value: u64, count: u32) {
        self.plain += u64::from(count);
    }

    fn restart(&mut self) {}
}

/// Writes the bits of a scan, with a zero after each byte of ones.
pub(super) struct Writer {
    /// For each symbol its code, and in the lowest eight bits its length.
    codes: Box<[[u32; 256]; TABLES]>,
    out: Vec<u8>,
    /// The bits that are not written yet, the last of them lowest. What is
    /// above them was written before.
    held: u64,
    /// How many there are: fewer than 64 between calls.
    count: u32,
    restarts: u8,
}

impl Writer {
    /// Writes after what `out` holds.
    pub(super) fn new(codes: &[Codes; TABLES], out: Vec<u8>) -> Self {
        let mut packed = Box::new([[0; 256]; TABLES]);
        for (packed, codes) in packed.iter_mut().zip(codes) {
            for ((packed, &code), &length) in packed.iter_mut().zip(&codes.code).zip(&codes.length)
            {
                *packed = u32::from(code) << 8 | u32::from(length);
            }
        }
        Self {
            codes: packed,
            out,
            held: 0,
            count: 0,
            restarts: 0,
        }
    }

    /// Takes `count` bits, at most 32, with nothing above them in `value`.
    #[inline(always)]
    fn push(&mut self, value: u64, count: u32) {
        debug_assert!(count <= 32 && value >> count == 0);
        let all = self.count + count;
        if all < 64 {
            self.held = self.held << count | value;
            self.count = all;
            return;
        }
        let over = all - 64;
        let word = self.held << (count - over) | value >> over;
        self.held = value;
        self.count = over;
        // Whether a byte is all ones: its complement has a zero byte.
        let ones = 0x0101_0101_0101_0101;
        if (!word).wrapping_sub(ones) & word & (ones << 7) == 0 {
            self.out.extend_from_slice(&word.to_be_bytes());
        } else {
            self.stuffed(word);
        }
    }

    #[cold]
    fn stuffed(&mut self, word: u64) {
        word.to_be_bytes().iter().for_each(|&byte| self.byte(byte));
    }

    fn byte(&mut self, byte: u8) {
        self.out.push(byte);
        if byte == 0xFF {
            self.out.push(0);
        }
    }

    /// Fills the last byte with ones.
    fn flush(&mut self) {
        while self.count >= 8 {
            self.count -= 8;
            self.byte((self.held >> self.count) as u8);
        }
        if self.count > 0 {
            let fill = 8 - self.count;
            self.byte((self.held << fill) as u8 | ((1 << fill) - 1));
            self.count = 0;
        }
    }

    /// Ends the scan and gives back the bytes.
    pub(super) fn finish(mut self) -> Vec<u8> {
        self.flush();
        self.out
    }
}

impl Sink for Writer {
    #[inline(always)]
    fn symbol(&mut self, table: usize, symbol: u8, value: u32, count: u32) {
        let packed = self.codes[table][usize::from(symbol)];
        let (code, length) = (packed >> 8, packed & 0xFF);
        debug_assert!(length > 0, "symbol {symbol:#x} has no code");
        let value = u64::from(value) & ((1 << count) - 1);
        self.push(u64::from(code) << count | value, length + count);
    }

    #[inline]
    fn bits(&mut self, value: u64, count: u32) {
        if count > 32 {
            let rest = count - 32;
            self.push(value << (64 - count) >> 32, 32);
            self.push(value & ((1 << rest) - 1), rest);
        } else {
            self.push(value & ((1 << count) - 1), count);
        }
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
        let mut writer = Writer::new(&[codes; TABLES], vec![7]);
        writer.bits(0xFFFF_FFFF, 16);
        writer.bits(0x1234, 16);
        writer.bits(0x0102, 16);
        writer.bits(0x0304, 16);
        writer.bits(0xAB_FFFF_0506_0708, 40);
        writer.bits(0b01, 2);
        writer.restart();
        writer.bits(0xFE, 8);
        writer.bits(1, 1);
        assert_eq!(
            writer.finish(),
            [
                7, 0xFF, 0, 0xFF, 0, 0x12, 0x34, 1, 2, 3, 4, 0xFF, 0, 5, 6, 7, 8, 0x7F, 0xFF, 0xD0,
                0xFE, 0xFF, 0
            ]
        );
    }
}
