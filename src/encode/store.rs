//! The levels of a picture, held in few bytes until its scans are coded.
//!
//! Most AC levels are zero and nearly all others are small. So a block is held as
//! a mask of those that are not zero, without the bytes at its end that would be
//! empty, and one byte for each of them. DC levels are held by themselves, in 16
//! bits each.

use super::{Block, EncodeError, masks::nonzero};

/// How the levels behind the mask are held: the upper bits of a block's first
/// byte. The lower ones are the bytes of the mask.
const NARROW: u8 = 0;
/// As [`NARROW`], but a byte of [`ESCAPE`] stands for the 16 bits after it.
const ESCAPED: u8 = 0x10;
/// 16 bits for each.
const WIDE: u8 = 0x20;
const ESCAPE: u8 = 0x80;

/// The most bytes of a block: the first, the mask, and 63 levels in 16 bits.
const MOST: usize = 1 + 8 + 63 * 2;

/// The most bytes of a block of which `large` levels are over a byte.
pub(super) const fn most(large: usize) -> usize {
    let more = if large * 2 < 63 { large * 2 } else { 63 };
    1 + 8 + 63 + more
}

/// The least magnitude that takes more than a byte.
pub(super) const LARGE: u32 = 128;

/// How the blocks of a component lie in the picture.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    /// Blocks in a minimum coded unit.
    pub(super) horizontal: usize,
    pub(super) vertical: usize,
    /// Samples there are, without those that fill the last units.
    pub(super) width: usize,
    pub(super) height: usize,
    /// Blocks in a row of whole units.
    pub(super) stride: usize,
    /// Rows of units.
    pub(super) units_high: usize,
}

impl Shape {
    /// Blocks in a row that hold samples of the picture.
    pub(super) const fn blocks_wide(&self) -> usize {
        self.width.div_ceil(8)
    }

    /// Rows of such blocks.
    pub(super) const fn blocks_high(&self) -> usize {
        self.height.div_ceil(8)
    }

    /// Blocks in a row of units.
    pub(super) const fn unit_row(&self) -> usize {
        self.stride * self.vertical
    }

    /// All blocks, with those that fill the last units.
    pub(super) const fn blocks(&self) -> usize {
        self.unit_row() * self.units_high
    }

    /// The rows of samples of the picture in a row of units.
    pub(super) fn rows_in(&self, unit: usize) -> usize {
        let rows = self.vertical * 8;
        self.height.saturating_sub(unit * rows).min(rows)
    }
}

/// The levels of a component.
pub(super) struct Plane {
    shape: Shape,
    /// The DC levels of all blocks, row by row.
    dc: Vec<i16>,
    /// The AC levels of each row of blocks that has samples of the picture. The
    /// others have none.
    rows: Vec<Box<[u8]>>,
}

impl Plane {
    pub(super) fn new(shape: Shape) -> Result<Self, EncodeError> {
        let (mut dc, mut rows) = (Vec::new(), Vec::new());
        dc.try_reserve_exact(shape.blocks())
            .map_err(|_| EncodeError::OutOfMemory)?;
        dc.resize(shape.blocks(), 0);
        rows.try_reserve_exact(shape.blocks_high())
            .map_err(|_| EncodeError::OutOfMemory)?;
        rows.resize_with(shape.blocks_high(), Box::default);
        Ok(Self { shape, dc, rows })
    }

    /// What it holds without the AC levels.
    pub(super) const fn memory(shape: &Shape) -> usize {
        shape.blocks() * 2 + shape.blocks_high() * size_of::<Box<[u8]>>()
    }

    /// The places for the levels, `units` rows of units at a time.
    pub(super) fn places(&mut self, units: usize) -> impl Iterator<Item = Places<'_>> {
        let shape = self.shape;
        let dc = self.dc.chunks_mut(shape.unit_row() * units);
        let rows = self.rows.chunks_mut(shape.vertical * units);
        dc.zip(rows)
            .map(move |(dc, rows)| Places { shape, dc, rows })
    }

    /// The places for one row of units.
    pub(super) fn place(&mut self, unit: usize) -> Places<'_> {
        let shape = self.shape;
        let (dc, rows) = (unit * shape.unit_row(), unit * shape.vertical);
        let last = self.rows.len().min(rows + shape.vertical);
        Places {
            shape,
            dc: &mut self.dc[dc..dc + shape.unit_row()],
            rows: &mut self.rows[rows..last],
        }
    }

    pub(super) const fn shape(&self) -> Shape {
        self.shape
    }

    /// The bytes of its AC levels.
    pub(super) fn held(&self) -> usize {
        self.rows.iter().map(|row| row.len()).sum()
    }

    /// The DC levels of a row of blocks, with those that fill up units.
    pub(super) fn dc(&self, row: usize) -> &[i16] {
        &self.dc[row * self.shape.stride..][..self.shape.stride]
    }

    /// The AC levels of a row of blocks. Blocks without samples have none.
    pub(super) fn row(&self, row: usize) -> Packed<'_> {
        Packed(self.rows.get(row).map_or(&[], |row| row))
    }

    /// Those of all rows that have samples.
    pub(super) fn rows(&self) -> impl Iterator<Item = Packed<'_>> {
        self.rows.iter().map(|row| Packed(row))
    }
}

/// Where the levels of some rows of units go.
pub(super) struct Places<'a> {
    shape: Shape,
    dc: &'a mut [i16],
    rows: &'a mut [Box<[u8]>],
}

impl Places<'_> {
    /// How many rows of units these are for.
    pub(super) const fn units(&self) -> usize {
        self.dc.len() / self.shape.unit_row()
    }

    /// Takes the levels of a whole row of units, of which `unit` is the number
    /// here. `bytes` is room.
    pub(super) fn put(
        &mut self,
        unit: usize,
        blocks: &[Block],
        bytes: &mut Vec<u8>,
    ) -> Result<(), EncodeError> {
        let dc = &mut self.dc[unit * self.shape.unit_row()..];
        for (dc, block) in dc.iter_mut().zip(blocks) {
            *dc = block[0];
        }
        let rows = self.rows[unit * self.shape.vertical..].iter_mut();
        for (row, blocks) in rows.zip(blocks.chunks_exact(self.shape.stride)) {
            let wide = self.shape.blocks_wide();
            bytes.resize(wide * MOST, 0);
            let mut end = 0;
            for block in &blocks[..wide] {
                if let Some(room) = bytes[end..].first_chunk_mut() {
                    end += pack(block, room);
                }
            }
            let mut exact = Vec::new();
            exact
                .try_reserve_exact(end)
                .map_err(|_| EncodeError::OutOfMemory)?;
            exact.extend_from_slice(&bytes[..end]);
            *row = exact.into_boxed_slice();
        }
        Ok(())
    }
}

/// Puts the AC levels of a block into `bytes` and gives how many bytes they take.
#[inline]
fn pack(block: &Block, bytes: &mut [u8; MOST]) -> usize {
    let mask = nonzero(block) & !1;
    let masked = (64 - mask.leading_zeros() as usize).div_ceil(8);
    bytes[1..9].copy_from_slice(&mask.to_le_bytes());
    let start = 1 + masked;
    let mut large = 0;
    let mut left = mask;
    let mut end = start;
    while left != 0 {
        let level = block[left.trailing_zeros() as usize & 63];
        left &= left - 1;
        bytes[end] = level as u8;
        end += 1;
        large += usize::from(level.unsigned_abs() >= LARGE as u16);
    }
    let mut form = NARROW;
    if large > 0 {
        let is_wide = 2 * large > end - start;
        form = if is_wide { WIDE } else { ESCAPED };
        end = start;
        left = mask;
        while left != 0 {
            let level = block[left.trailing_zeros() as usize & 63];
            left &= left - 1;
            if !is_wide {
                let is_small = u32::from(level.unsigned_abs()) < LARGE;
                bytes[end] = if is_small { level as u8 } else { ESCAPE };
                end += 1;
                if is_small {
                    continue;
                }
            }
            bytes[end..end + 2].copy_from_slice(&level.to_le_bytes());
            end += 2;
        }
    }
    bytes[0] = masked as u8 | form;
    end
}

/// The AC levels of blocks that follow one another, as they are held.
#[derive(Clone, Copy)]
pub(super) struct Packed<'a>(&'a [u8]);

impl<'a> Iterator for Packed<'a> {
    type Item = Sparse<'a>;

    #[inline(always)]
    fn next(&mut self) -> Option<Sparse<'a>> {
        let (&first, rest) = self.0.split_first()?;
        let masked = usize::from(first & 0x0F);
        if masked == 0 {
            self.0 = rest;
            return Some(Sparse::NONE);
        }
        let mask = if let Some(mask) = rest.first_chunk::<8>() {
            u64::from_le_bytes(*mask) & !0 >> (64 - 8 * masked)
        } else {
            let mut mask = [0; 8];
            mask[..masked].copy_from_slice(&rest[..masked]);
            u64::from_le_bytes(mask)
        };
        let rest = &rest[masked..];
        let count = mask.count_ones() as usize;
        let form = first & 0xF0;
        let length = match form {
            NARROW => count,
            WIDE => 2 * count,
            _ => (0..count).fold(0, |at, _| at + if rest[at] == ESCAPE { 3 } else { 1 }),
        };
        let (levels, rest) = rest.split_at(length);
        self.0 = rest;
        Some(Sparse { mask, form, levels })
    }
}

/// The AC levels of a block.
#[derive(Clone, Copy)]
pub(super) struct Sparse<'a> {
    /// Those that are not zero.
    pub(super) mask: u64,
    form: u8,
    levels: &'a [u8],
}

impl<'a> Sparse<'a> {
    pub(super) const NONE: Self = Self {
        mask: 0,
        form: NARROW,
        levels: &[],
    };

    /// The levels that are not zero without their `low` bits, whole and one after
    /// the other, and where they are, if each is held in a byte. `room` is for
    /// them.
    #[inline(always)]
    pub(super) fn narrow<'b>(&self, low: u32, room: &'b mut [u8; 64]) -> Option<(u64, &'b [u8])>
    where
        'a: 'b,
    {
        if self.form != NARROW {
            return None;
        }
        if low == 0 {
            return Some((self.mask, self.levels));
        }
        let (mut left, mut mask, mut count) = (self.mask, 0, 0);
        for &level in self.levels {
            let at = left & left.wrapping_neg();
            left ^= at;
            let is_there = (level as i8).unsigned_abs() >> low != 0;
            mask |= if is_there { at } else { 0 };
            room[count & 63] = level;
            count += usize::from(is_there);
        }
        Some((mask, &room[..count.min(63)]))
    }

    /// The block, with zero for the DC level.
    #[inline(always)]
    pub(super) fn block(&self) -> Block {
        let mut block = [0; 64];
        let mut mask = self.mask;
        let mut place = || {
            let at = mask.trailing_zeros() as usize & 63;
            mask &= mask.wrapping_sub(1);
            at
        };
        match self.form {
            NARROW => {
                for &level in self.levels {
                    block[place()] = i16::from(level as i8);
                }
            }
            WIDE => {
                for &level in self.levels.as_chunks::<2>().0 {
                    block[place()] = i16::from_le_bytes(level);
                }
            }
            _ => {
                let mut levels = self.levels.iter();
                while let Some(&level) = levels.next() {
                    block[place()] = match (level, levels.as_slice()) {
                        (ESCAPE, &[low, high, ..]) => {
                            levels.nth(1);
                            i16::from_le_bytes([low, high])
                        }
                        _ => i16::from(level as i8),
                    };
                }
            }
        }
        block
    }
}

/// Blocks as they are held, for tests.
#[cfg(test)]
pub(super) fn packed(blocks: &[Block]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for block in blocks {
        let mut room = [0; MOST];
        let end = pack(block, &mut room);
        bytes.extend_from_slice(&room[..end]);
    }
    bytes
}

#[cfg(test)]
impl<'a> Packed<'a> {
    /// What [`packed`] gave.
    pub(super) const fn of(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_come_back_as_they_were() {
        let mut state = 1_u32;
        let mut random = |below: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 12) % below
        };
        let mut blocks = vec![[0; 64], [1023; 64], [-1023; 64], [-128; 64], [127; 64]];
        for round in 0..2000 {
            let (every, range) = ([1, 2, 9, 60][round % 4], [3, 255, 300, 2047][round / 4 % 4]);
            blocks.push(std::array::from_fn(|_| {
                let level = random(range) as i16 - (range / 2) as i16;
                if random(every) == 0 { level } else { 0 }
            }));
        }
        for block in &mut blocks {
            block[0] = 0;
            let large = block.iter().filter(|level| level.unsigned_abs() >= 128);
            assert!(packed(std::slice::from_ref(block)).len() <= most(large.count()));
        }
        let bytes = packed(&blocks);
        let found: Vec<Block> = Packed::of(&bytes).map(|sparse| sparse.block()).collect();
        assert!(found == blocks);
    }

    #[test]
    fn a_picture_whose_units_are_not_whole() -> Result<(), EncodeError> {
        // 3 by 3 blocks of samples in 2 by 2 units of 2 by 2 blocks.
        let shape = Shape {
            horizontal: 2,
            vertical: 2,
            width: 20,
            height: 17,
            stride: 4,
            units_high: 2,
        };
        let block = |at: usize| {
            let mut block = [0; 64];
            block[0] = at as i16;
            // Blocks without samples have a DC level alone.
            if at % 4 < 3 && at / 4 < 3 {
                block[1 + at] = -300;
            }
            block
        };
        let blocks: Vec<Block> = (0..16).map(block).collect();
        let mut plane = Plane::new(shape)?;
        let mut bytes = Vec::new();
        plane.place(0).put(0, &blocks[..8], &mut bytes)?;
        plane.place(1).put(0, &blocks[8..], &mut bytes)?;
        let found = |plane: &Plane| -> Vec<Block> {
            let row = |row: usize| {
                let levels = plane.row(row).chain(std::iter::repeat(Sparse::NONE));
                let with_dc = |(sparse, &dc): (Sparse<'_>, &i16)| {
                    let mut block = sparse.block();
                    block[0] = dc;
                    block
                };
                levels.zip(plane.dc(row)).map(with_dc).collect::<Vec<_>>()
            };
            (0..4).flat_map(row).collect()
        };
        assert!(found(&plane) == blocks);
        assert_eq!(plane.rows().count(), 3);

        let mut again = Plane::new(shape)?;
        for mut places in again.places(2) {
            places.put(0, &blocks[..8], &mut bytes)?;
            places.put(1, &blocks[8..], &mut bytes)?;
        }
        assert!(found(&again) == blocks);
        Ok(())
    }
}
