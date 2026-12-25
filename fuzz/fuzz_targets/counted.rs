//! An allocator that counts, for the targets that hold the crate to its
//! estimates of memory.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

/// The system's allocator, and how much of it is in use.
struct Counted;

static USED: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

fn add(bytes: usize) {
    let used = USED.fetch_add(bytes, Relaxed) + bytes;
    MOST.fetch_max(used, Relaxed);
}

// SAFETY: every call goes on to the system's allocator as it is.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, block: Layout) -> *mut u8 {
        add(block.size());
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.alloc(block) }
    }

    unsafe fn alloc_zeroed(&self, block: Layout) -> *mut u8 {
        add(block.size());
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.alloc_zeroed(block) }
    }

    unsafe fn realloc(&self, old: *mut u8, block: Layout, size: usize) -> *mut u8 {
        // Both are there while the contents move.
        add(size);
        // SAFETY: the caller keeps the rules of this same call.
        let new = unsafe { System.realloc(old, block, size) };
        USED.fetch_sub(block.size(), Relaxed);
        new
    }

    unsafe fn dealloc(&self, old: *mut u8, block: Layout) {
        // SAFETY: the caller keeps the rules of this same call.
        unsafe { System.dealloc(old, block) };
        USED.fetch_sub(block.size(), Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// What `work` gives, and the most bytes it had allocated.
pub fn measure<T>(work: impl FnOnce() -> T) -> (T, u64) {
    let before = USED.load(Relaxed);
    MOST.store(before, Relaxed);
    let result = work();
    (result, (MOST.load(Relaxed) - before) as u64)
}
