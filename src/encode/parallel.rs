//! Work that is divided among threads.

use std::{
    sync::{Mutex, PoisonError},
    thread,
};

/// Calls `work` with every item, on up to `threads` threads of which this is
/// one. Items are begun in their order. When a thread cannot be had the others
/// do its part.
pub(super) fn each<T: Send>(threads: usize, items: Vec<T>, work: impl Fn(T) + Sync) {
    let threads = threads.min(items.len());
    if threads < 2 {
        items.into_iter().for_each(work);
        return;
    }
    let items = Mutex::new(items.into_iter());
    let next = || items.lock().unwrap_or_else(PoisonError::into_inner).next();
    let run = || {
        while let Some(item) = next() {
            work(item);
        }
    };
    thread::scope(|scope| {
        for _ in 1..threads {
            if thread::Builder::new().spawn_scoped(scope, &run).is_err() {
                break;
            }
        }
        run();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_comes_once() {
        for threads in [0, 1, 2, 7] {
            for count in [0, 1, 2, 50] {
                let mut seen = vec![0; count];
                each(threads, seen.iter_mut().collect(), |seen| *seen += 1);
                assert_eq!(seen, vec![1; count]);
            }
        }
    }
}
