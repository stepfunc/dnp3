// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A global allocator that counts the allocations and reallocations of each thread, for the
//! tests in `tests/` that check a running master and outstation don't allocate.
//!
//! The counts are per thread, so tests running in parallel each count only their own.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::thread::LocalKey;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The system allocator, counting what each thread asks of it
struct Counting;

thread_local! {
    // const-initialized and without a destructor, so counting never allocates itself
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static REALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: each method passes its arguments to the same method of `System`, which meets the
// contract of `GlobalAlloc`, and only counts besides
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(&ALLOCATIONS);
        // SAFETY: the caller meets the contract of `alloc`
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(&ALLOCATIONS);
        // SAFETY: the caller meets the contract of `alloc_zeroed`
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller meets the contract of `dealloc`, and `ptr` came from `System`
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(&REALLOCATIONS);
        // SAFETY: the caller meets the contract of `realloc`, and `ptr` came from `System`
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Add one to this thread's `counter`
fn count(counter: &'static LocalKey<Cell<usize>>) {
    // a thread whose locals are gone is being torn down, and isn't running a test
    let _ = counter.try_with(|count| count.set(count.get().wrapping_add(1)));
}

/// What a thread asked of the allocator
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// allocations, zeroed or not
    pub allocations: usize,
    /// reallocations
    pub reallocations: usize,
}

impl Counts {
    /// This thread's counts so far
    fn of_thread() -> Self {
        Self {
            allocations: ALLOCATIONS.with(Cell::get),
            reallocations: REALLOCATIONS.with(Cell::get),
        }
    }
}

/// Run `f` on this thread, and return what it asked of the allocator
pub fn allocations_in<F: FnOnce()>(f: F) -> Counts {
    let before = Counts::of_thread();
    f();
    let after = Counts::of_thread();
    Counts {
        allocations: after.allocations.wrapping_sub(before.allocations),
        reallocations: after.reallocations.wrapping_sub(before.reallocations),
    }
}
