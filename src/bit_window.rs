//! Reads the bits of entropy-coded data from the bytes that a reader holds in
//! memory.

#[cfg(doc)]
use crate::huffman::HuffmanTable;
use crate::huffman::STEP_LOOKAHEAD;

/// How many bytes hold eight of data for sure.
pub(crate) const CLEAR_BYTES: usize = 16;

pub(crate) struct BitWindow<'a> {
    bytes: &'a [u8],
    /// How many of `bytes` are in `bits` or were.
    taken: usize,
    /// How many of those were a zero after a byte of 0xFF, which is no data.
    stuffed: usize,
    /// There is no marker before this place in `bytes`.
    clear: usize,
    /// Whether a marker or the end of the bytes came too soon.
    is_short: bool,
    /// The next bits of the stream from the top down, of which `held` are
    /// accounted for. Those below are from the bytes at `taken` or zeros, so
    /// that taking the same bytes again leaves them as they are.
    bits: u64,
    held: u32,
}

impl<'a> BitWindow<'a> {
    /// `bytes` are those after the `held` highest bits of `bits`; the others
    /// are zero.
    #[inline(always)]
    pub(crate) const fn new(bytes: &'a [u8], bits: u64, held: u32) -> Self {
        Self {
            bytes,
            taken: 0,
            stuffed: 0,
            clear: 0,
            is_short: false,
            bits,
            held,
        }
    }

    /// The number of bytes taken, and the bits left as `new` gets them.
    #[inline(always)]
    pub(crate) const fn finish(self) -> (usize, u64, u32) {
        let bits = if self.held == 0 {
            0
        } else {
            self.bits >> (64 - self.held) << (64 - self.held)
        };
        (self.taken, bits, self.held)
    }

    /// Gives back up to three bytes of data, so that the number of those taken
    /// is a multiple of four. If that takes more bits than are held, returns
    /// how many bytes are to be taken for it instead.
    pub(crate) fn round_to_words(&mut self) -> usize {
        let extra = (self.taken - self.stuffed) % 4;
        if self.held < extra as u32 * 8 {
            return 4 - extra;
        }
        self.held -= extra as u32 * 8;
        for _ in 0..extra {
            self.taken -= 1;
            if self.bytes[self.taken] == 0 && self.taken > 0 && self.bytes[self.taken - 1] == 0xFF {
                self.taken -= 1;
                self.stuffed -= 1;
            }
        }
        0
    }

    /// The next bits from the top down.
    #[inline(always)]
    pub(crate) const fn bits(&self) -> u64 {
        self.bits
    }

    /// The next bits as an index of [`HuffmanTable::steps`].
    #[inline(always)]
    pub(crate) const fn next_index(&self) -> usize {
        (self.bits >> (64 - STEP_LOOKAHEAD)) as usize
    }

    #[inline(always)]
    pub(crate) const fn held(&self) -> u32 {
        self.held
    }

    /// Moves past `count` bits, which must be fewer than 64 and held.
    #[inline(always)]
    pub(crate) const fn drop_bits(&mut self, count: u32) {
        self.bits <<= count;
        self.held -= count;
    }

    /// The next `count` bits, which must be fewer than 32 and held.
    #[inline(always)]
    pub(crate) const fn take_bits(&mut self, count: u32) -> u32 {
        let value = (self.bits >> 32 >> (32 - count)) as u32;
        self.drop_bits(count);
        value
    }

    /// Fills up to 56 bits or more. `false` if a marker or the end of the
    /// bytes comes first.
    #[inline(always)]
    pub(crate) fn refill(&mut self) -> bool {
        let next = self
            .bytes
            .get(self.taken..self.taken + 8)
            .map(|next| u64::from_be_bytes(next.try_into().unwrap()));
        match next {
            Some(next) if !has_ff_byte(next) => {
                self.bits |= next >> self.held;
                let bytes = (63 - self.held) >> 3;
                self.taken += bytes as usize;
                self.held += bytes * 8;
                true
            }
            _ => {
                let (taken, bits, held, stuffed) =
                    refill_by_byte(self.bytes, self.taken, self.bits, self.held);
                self.stuffed += stuffed;
                (self.taken, self.bits, self.held) = (taken, bits, held);
                held >= 56
            }
        }
    }

    /// [`refill`](Self::refill) for a caller that goes back if a marker or the
    /// end of the bytes came first. It gets zeros after the last bits, and
    /// [`is_short`](Self::is_short) then says so.
    #[inline(always)]
    pub(crate) fn refill_or_pad(&mut self) {
        if !self.refill() {
            // The bits below those held are zeros already: `refill` got here by
            // single bytes.
            self.held = 63;
            self.is_short = true;
        }
    }

    /// Whether there is no marker and no end of the bytes in the next eight
    /// bytes of data. [`is_short`](Self::is_short) says so from then on.
    #[inline(always)]
    pub(crate) fn stays_clear(&mut self) -> bool {
        if self.taken + CLEAR_BYTES > self.clear {
            self.look_ahead();
        }
        !self.is_short
    }

    #[cold]
    #[inline(never)]
    fn look_ahead(&mut self) {
        // One more, to see what follows a byte of 0xFF.
        let mut at = self.taken;
        let end = at + CLEAR_BYTES + 8 * 5;
        while at < end {
            let Some(next) = self.bytes.get(at..at + 9) else {
                break;
            };
            let word = u64::from_be_bytes(next[..8].try_into().unwrap());
            if has_ff_byte(word) && next.windows(2).any(|pair| pair[0] == 0xFF && pair[1] != 0) {
                break;
            }
            at += 8;
        }
        self.clear = at;
        self.is_short |= self.taken + CLEAR_BYTES > at;
    }

    #[inline(always)]
    pub(crate) const fn is_short(&self) -> bool {
        self.is_short
    }

    /// A copy to go back to.
    #[inline(always)]
    pub(crate) const fn keep(&self) -> Self {
        Self { ..*self }
    }
}

/// Whether one of the eight bytes is 0xFF.
#[inline(always)]
pub(crate) const fn has_ff_byte(bytes: u64) -> bool {
    // A byte carries into its neighbour only if it is 0xFF, so the answer for
    // all of them is exact.
    bytes & !bytes.wrapping_add(0x0101_0101_0101_0101) & 0x8080_8080_8080_8080 != 0
}

/// Takes one byte after the other until there are 56 bits or more, or a marker
/// or the end of the bytes comes, and leaves out the zero after a byte of 0xFF.
#[cold]
#[inline(never)]
fn refill_by_byte(
    bytes: &[u8],
    mut taken: usize,
    mut bits: u64,
    mut held: u32,
) -> (usize, u64, u32, usize) {
    let mut stuffed = 0;
    while held < 56 {
        let Some(&byte) = bytes.get(taken) else {
            break;
        };
        if byte == 0xFF {
            if bytes.get(taken + 1) != Some(&0) {
                break;
            }
            taken += 1;
            stuffed += 1;
        }
        taken += 1;
        bits |= u64::from(byte) << (56 - held);
        held += 8;
    }
    (taken, bits, held, stuffed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each byte's bits, up to a marker or the end.
    fn data_bits(bytes: &[u8]) -> Vec<bool> {
        let mut bits = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at] == 0xFF && bytes.get(at + 1) != Some(&0) {
                break;
            }
            bits.extend((0..8).rev().map(|bit| bytes[at] >> bit & 1 != 0));
            at += if bytes[at] == 0xFF { 2 } else { 1 };
        }
        bits
    }

    #[test]
    fn every_bit_comes_once() {
        let mut state = 1_u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for round in 0..200 {
            let mut bytes = Vec::new();
            for _ in 0..next() % 300 {
                match next() % 12 {
                    0 => bytes.extend([0xFF, 0]),
                    1 => bytes.push(0xFE),
                    2 => bytes.push(0),
                    3 if round % 4 == 0 => bytes.extend([0xFF, 0xD9]),
                    _ => bytes.push((next() % 255) as u8),
                }
            }
            if round % 5 == 1 {
                bytes.push(0xFF);
            }
            let expected = data_bits(&bytes);
            let mut found = Vec::new();
            let (mut start, mut bits, mut held) = (0, 0, 0);
            loop {
                // Stops and goes on, as from one call to the next.
                let mut window = BitWindow::new(&bytes[start..], bits, held);
                for _ in 0..next() % 4 {
                    assert_eq!(window.refill(), window.held() >= 56);
                    let count = window.held().min(next() % 32);
                    let value = window.take_bits(count);
                    found.extend((0..count).rev().map(|bit| value >> bit & 1 != 0));
                }
                let taken;
                (taken, bits, held) = window.finish();
                start += taken;
                if found.len() == expected.len() {
                    break;
                }
            }
            assert_eq!(found, expected);
        }
    }
}
