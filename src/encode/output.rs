//! Where the bytes of a file go: to a buffer that becomes the file, or to a
//! writer of the caller.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

use super::EncodeError;

/// The bytes that are gathered before they are passed on, and the size of the
/// parts a file is held in while its length is not known.
pub(super) const PART: usize = 1 << 15;

pub(super) trait Output {
    /// Whether the file stays in memory.
    fn is_held(&self) -> bool {
        false
    }

    /// Sets the most bytes the file may have, if it is held.
    fn limit(&mut self, _bytes: usize) {}

    /// Says that about so many bytes are still to come, before the first.
    fn expect(&mut self, bytes: usize) -> Result<(), EncodeError>;

    /// Takes all of `bytes`, which are the next of the file.
    fn take(&mut self, bytes: &mut Vec<u8>) -> Result<(), EncodeError>;
}

/// Passes `bytes` on when they are many.
#[inline]
pub(super) fn pass(bytes: &mut Vec<u8>, out: &mut dyn Output) -> Result<(), EncodeError> {
    if bytes.len() >= PART / 2 {
        out.take(bytes)?;
    }
    Ok(())
}

/// Keeps the file. It never moves as it grows: what does not fit goes to another
/// part.
pub(super) struct Held {
    parts: Vec<Vec<u8>>,
    /// How many bytes more it may take.
    left: usize,
}

impl Held {
    pub(super) const fn new() -> Self {
        Self {
            parts: Vec::new(),
            left: usize::MAX,
        }
    }

    fn add(&mut self, bytes: usize) -> Result<(), EncodeError> {
        let mut part = Vec::new();
        part.try_reserve_exact(bytes)
            .map_err(|_| EncodeError::OutOfMemory)?;
        self.parts.push(part);
        Ok(())
    }

    /// The file, in one piece.
    pub(super) fn file(mut self) -> Result<Vec<u8>, EncodeError> {
        if self.parts.len() > 1 {
            let parts = std::mem::take(&mut self.parts);
            self.add(parts.iter().map(Vec::len).sum())?;
            for part in parts {
                self.parts[0].extend_from_slice(&part);
            }
        }
        Ok(self.parts.pop().unwrap_or_default())
    }
}

impl Output for Held {
    fn is_held(&self) -> bool {
        true
    }

    fn limit(&mut self, bytes: usize) {
        self.left = bytes;
    }

    fn expect(&mut self, bytes: usize) -> Result<(), EncodeError> {
        if bytes > self.left {
            return Err(EncodeError::OutOfMemory);
        }
        self.add(bytes)
    }

    fn take(&mut self, bytes: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.left = self
            .left
            .checked_sub(bytes.len())
            .ok_or(EncodeError::OutOfMemory)?;
        let mut left = &bytes[..];
        while !left.is_empty() {
            let room = self
                .parts
                .last()
                .map_or(0, |part| part.capacity() - part.len());
            if room == 0 {
                self.add(PART)?;
                continue;
            }
            let (now, later) = left.split_at(room.min(left.len()));
            if let Some(part) = self.parts.last_mut() {
                part.extend_from_slice(now);
            }
            left = later;
        }
        bytes.clear();
        Ok(())
    }
}

/// Writes the file to `W`.
pub(super) struct Written<W>(pub(super) W);

impl<W: io::Write> Output for Written<W> {
    fn expect(&mut self, _: usize) -> Result<(), EncodeError> {
        Ok(())
    }

    fn take(&mut self, bytes: &mut Vec<u8>) -> Result<(), EncodeError> {
        let result = self.0.write_all(bytes);
        bytes.clear();
        result.map_err(|error| EncodeError::Write(error.kind()))
    }
}

/// Appends to it.
impl Output for Vec<u8> {
    fn expect(&mut self, bytes: usize) -> Result<(), EncodeError> {
        self.try_reserve_exact(bytes)
            .map_err(|_| EncodeError::OutOfMemory)
    }

    fn take(&mut self, bytes: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.append(bytes);
        Ok(())
    }
}

/// Only counts the bytes.
pub(super) struct Length(pub(super) usize);

impl Output for Length {
    fn expect(&mut self, _: usize) -> Result<(), EncodeError> {
        Ok(())
    }

    fn take(&mut self, bytes: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.0 += bytes.len();
        bytes.clear();
        Ok(())
    }
}

/// Bytes that may be kept besides, by several threads.
pub(super) struct Room(Arc<AtomicUsize>);

impl Room {
    pub(super) fn new(bytes: usize) -> Self {
        Self(Arc::new(AtomicUsize::new(bytes)))
    }

    /// Takes room for a scan of about so many bytes, if that is left. It is given
    /// back when the scan is dropped.
    pub(super) fn keep(&self, bytes: usize) -> Option<Kept> {
        // `try_update` would say this, but it is newer than the oldest Rust the
        // crate builds with.
        let mut left = self.0.load(Relaxed);
        while let Err(now) =
            self.0
                .compare_exchange_weak(left, left.checked_sub(bytes)?, Relaxed, Relaxed)
        {
            left = now;
        }
        let mut kept = Kept {
            bytes: Vec::new(),
            taken: bytes,
            room: Arc::clone(&self.0),
        };
        kept.bytes.try_reserve_exact(bytes).ok()?;
        Some(kept)
    }
}

/// A scan that is kept while there is room.
pub(super) struct Kept {
    bytes: Vec<u8>,
    taken: usize,
    room: Arc<AtomicUsize>,
}

impl Kept {
    pub(super) const fn bytes(&mut self) -> &mut Vec<u8> {
        &mut self.bytes
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.bytes = Vec::new();
        self.room.fetch_add(self.taken, Relaxed);
    }
}

impl Output for Kept {
    fn expect(&mut self, _: usize) -> Result<(), EncodeError> {
        Ok(())
    }

    /// Fails when the scan is longer than was thought.
    fn take(&mut self, bytes: &mut Vec<u8>) -> Result<(), EncodeError> {
        if bytes.len() > self.taken - self.bytes.len() {
            return Err(EncodeError::OutOfMemory);
        }
        self.bytes.append(bytes);
        Ok(())
    }
}

#[test]
fn a_file_is_the_same_whatever_was_expected() -> Result<(), EncodeError> {
    let bytes: Vec<u8> = (0..300_000_u32).map(|at| (at / 7) as u8).collect();
    for expected in [None, Some(0), Some(10), Some(100_000), Some(300_000)] {
        let mut held = Held::new();
        if let Some(expected) = expected {
            held.expect(expected)?;
        }
        for part in bytes.chunks(33_333) {
            held.take(&mut part.to_vec())?;
        }
        assert!(held.file()? == bytes);
    }
    assert!(Held::new().file()?.is_empty());
    Ok(())
}

#[test]
fn a_file_over_the_limit_is_not_held() {
    let mut held = Held::new();
    held.limit(10);
    assert_eq!(held.expect(11), Err(EncodeError::OutOfMemory));
    assert_eq!(held.take(&mut vec![7; 10]), Ok(()));
    assert_eq!(held.take(&mut vec![7]), Err(EncodeError::OutOfMemory));
}

#[test]
fn a_scan_is_kept_while_there_is_room() {
    let room = Room::new(100);
    let first = room.keep(60);
    assert!(first.is_some() && room.keep(60).is_none());
    drop(first);
    let mut kept = room.keep(100).expect("all of it is left again");
    assert!(kept.take(&mut vec![7; 90]).is_ok());
    assert_eq!(kept.take(&mut vec![7; 11]), Err(EncodeError::OutOfMemory));
    assert_eq!(kept.bytes().len(), 90);
}
