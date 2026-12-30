//! An allocator that knows how much memory each thread holds.
//!
//! A test file that uses it sets `#[global_allocator]` to [`Count`]. Tests
//! run on threads of their own, so each sees its own numbers. Memory that
//! one thread takes and another gives back would be counted wrongly: the
//! codec starts no threads.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static HELD: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn note(change: isize) {
    // A thread that is ending has no counters any more.
    let _ = HELD.try_with(|held| {
        held.set(held.get() + change);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(held.get())));
    });
}

pub struct Count;

// SAFETY: every request goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as isize);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        note(-(layout.size() as isize));
        unsafe { System.dealloc(block, layout) }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // The old and the new block exist together while one is copied.
        note(size as isize);
        note(-(layout.size() as isize));
        unsafe { System.realloc(block, layout, size) }
    }
}

/// Count from here: what this thread holds now is the ground.
pub fn start() {
    HELD.with(|held| held.set(0));
    PEAK.with(|peak| peak.set(0));
}

/// The most that this thread held above the ground since `start`.
pub fn peak() -> usize {
    PEAK.with(|peak| peak.get().max(0) as usize)
}
