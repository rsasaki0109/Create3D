//! Memory for `WebAssembly` with threads.
//!
//! There, all threads wait at one lock for every piece of memory, which made four of them
//! hardly faster than one. Here small pieces come from several shelves, and each thread
//! looks for one that nobody else is using.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, UnsafeCell};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

/// Small pieces have 16, 32, 64, ... bytes, up to 32 KiB.
const SIZES: usize = 12;
const LARGEST: usize = 16 << (SIZES - 1);
/// New pieces are cut from blocks of this size.
const BLOCK: usize = 2 * LARGEST;
/// More than there are threads.
const SHELVES: usize = 32;

/// Unused pieces by size. Each starts with the address of the next one.
struct Shelf {
    taken: AtomicBool,
    free: UnsafeCell<[*mut u8; SIZES]>,
}

pub(crate) struct Memory([Shelf; SHELVES]);

// SAFETY: a shelf is only used between taking it and giving it back.
unsafe impl Sync for Memory {}

thread_local! {
    /// The shelf this thread used last. Needs no memory itself.
    static MINE: Cell<usize> = const { Cell::new(0) };
}

impl Memory {
    pub(crate) const fn new() -> Self {
        Self(
            [const {
                Shelf {
                    taken: AtomicBool::new(false),
                    free: UnsafeCell::new([null_mut(); SIZES]),
                }
            }; SHELVES],
        )
    }

    /// Use the list for a size on a shelf that is free at the moment.
    fn with_list<R>(&self, size: usize, run: impl FnOnce(&mut *mut u8) -> R) -> R {
        let mut at = MINE.get();
        while self.0[at].taken.swap(true, Ordering::Acquire) {
            at = (at + 1) % SHELVES;
            MINE.set(at);
        }
        // SAFETY: the flag keeps all others away, and `run` does not get here again.
        let result = run(unsafe { &mut (*self.0[at].free.get())[size] });
        self.0[at].taken.store(false, Ordering::Release);
        result
    }
}

/// Which size of small pieces fits, if any does.
fn size_for(layout: Layout) -> Option<usize> {
    let bytes = layout.size().max(16);
    (bytes <= LARGEST && layout.align() <= 16)
        .then(|| (bytes.next_power_of_two().trailing_zeros() - 4) as usize)
}

// SAFETY: pieces are aligned to 16 bytes, at least as large as asked for, and on a list
// only while nobody uses them. A layout always leads to the same size, so each piece
// goes back to a list of its own size. All else is left to the system.
unsafe impl GlobalAlloc for Memory {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(size) = size_for(layout) else {
            return System.alloc(layout);
        };
        self.with_list(size, |list| {
            if list.is_null() {
                let block = System.alloc(Layout::from_size_align_unchecked(BLOCK, 16));
                if block.is_null() {
                    return block;
                }
                for start in (0..BLOCK).step_by(16 << size) {
                    let piece = block.add(start);
                    piece.cast::<*mut u8>().write(*list);
                    *list = piece;
                }
            }
            let piece = *list;
            *list = piece.cast::<*mut u8>().read();
            piece
        })
    }

    unsafe fn dealloc(&self, piece: *mut u8, layout: Layout) {
        let Some(size) = size_for(layout) else {
            return System.dealloc(piece, layout);
        };
        self.with_list(size, |list| {
            piece.cast::<*mut u8>().write(*list);
            *list = piece;
        });
    }

    unsafe fn realloc(&self, piece: *mut u8, layout: Layout, bytes: usize) -> *mut u8 {
        let new = Layout::from_size_align_unchecked(bytes, layout.align());
        match (size_for(layout), size_for(new)) {
            (None, None) => System.realloc(piece, layout, bytes),
            (Some(old), Some(new)) if old == new => piece,
            _ => {
                let moved = self.alloc(new);
                if !moved.is_null() {
                    moved.copy_from_nonoverlapping(piece, layout.size().min(bytes));
                    self.dealloc(piece, layout);
                }
                moved
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_never_overlap() {
        static MEMORY: Memory = Memory::new();
        std::thread::scope(|scope| {
            for thread in 0..8usize {
                scope.spawn(move || {
                    let mut held: Vec<(*mut u8, Layout, u8)> = Vec::new();
                    for step in 0..20_000usize {
                        let random = (step * 7919 + thread * 104_729) % 65_537;
                        let layout = Layout::from_size_align(1 + random, 8).expect("layout");
                        let mark = (random % 251) as u8;
                        // SAFETY: each piece is filled within its size, and freed once.
                        unsafe {
                            let piece = MEMORY.alloc(layout);
                            assert!(!piece.is_null() && (piece as usize).is_multiple_of(8));
                            piece.write_bytes(mark, layout.size());
                            held.push((piece, layout, mark));
                            if held.len() > 40 {
                                let (piece, layout, mark) = held.swap_remove(random % 40);
                                let bytes = 1 + (random * 31) % 65_537;
                                let piece = MEMORY.realloc(piece, layout, bytes);
                                let kept = layout.size().min(bytes);
                                let content = std::slice::from_raw_parts(piece, kept);
                                assert!(content.iter().all(|byte| *byte == mark));
                                let layout = Layout::from_size_align(bytes, 8).expect("layout");
                                MEMORY.dealloc(piece, layout);
                            }
                        }
                    }
                    for (piece, layout, _) in held {
                        // SAFETY: as above.
                        unsafe { MEMORY.dealloc(piece, layout) };
                    }
                });
            }
        });
    }
}
