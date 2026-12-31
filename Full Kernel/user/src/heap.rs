//! Memory for `alloc` in user programs: blocks of 16, 32, 64, ... bytes from `sbrk`, with a list of freed
//! blocks for each size. Programs have one thread, so there is no lock.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;

const SMALLEST: usize = 4;
const CLASSES: usize = 28;
/// What is asked of the kernel at once.
const CHUNK: usize = 64 * 1024;

struct State {
    free: [*mut u8; CLASSES],
    at: usize,
    end: usize,
}

pub struct Heap(UnsafeCell<State>);

// SAFETY: a program has exactly one thread.
unsafe impl Sync for Heap {}

#[global_allocator]
static HEAP: Heap = Heap(UnsafeCell::new(State { free: [ptr::null_mut(); CLASSES], at: 0, end: 0 }));

/// Which size of block holds `layout`: 2^(SMALLEST + class) bytes, aligned to its size (up to a page).
fn class(layout: &Layout) -> Option<usize> {
    let bits = layout.size().max(layout.align()).max(1 << SMALLEST).checked_next_power_of_two()?.trailing_zeros() as usize;
    Some(bits - SMALLEST).filter(|c| *c < CLASSES && layout.align() <= 4096)
}

// SAFETY: blocks come from fresh `sbrk` memory or a free list, are at least as large and aligned as asked,
// and never overlap.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(c) = class(&layout) else { return ptr::null_mut() };
        // SAFETY: one thread, and nothing in here allocates.
        let s = unsafe { &mut *self.0.get() };
        let head = s.free[c];
        if !head.is_null() {
            // SAFETY: a freed block starts with the address of the next one.
            s.free[c] = unsafe { *(head as *mut *mut u8) };
            return head;
        }
        let size = 1usize << (SMALLEST + c);
        let align = size.min(4096);
        let start = s.at.next_multiple_of(align);
        if start + size > s.end {
            let want = (size + align).max(CHUNK);
            let got = crate::sbrk(want as u64);
            if got < 0 {
                return ptr::null_mut();
            }
            if got as usize != s.end {
                s.at = got as usize;
            }
            s.end = (got as usize + want).next_multiple_of(4096);
        }
        let start = s.at.next_multiple_of(align);
        if start + size > s.end {
            return ptr::null_mut();
        }
        s.at = start + size;
        start as *mut u8
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        let Some(c) = class(&layout) else { return };
        // SAFETY: one thread; the block is ours again and holds at least 16 bytes.
        unsafe {
            let s = &mut *self.0.get();
            *(p as *mut *mut u8) = s.free[c];
            s.free[c] = p;
        }
    }
}
