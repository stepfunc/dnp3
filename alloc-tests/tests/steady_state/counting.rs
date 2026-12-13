// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::alloc::{alloc, alloc_zeroed, dealloc, realloc, Layout};

use dnp3_alloc_tests::{allocations_in, Counts};

/// Catches a counter that doesn't count each of the calls it should, such as an allocator that
/// isn't the one this binary uses, which would let every other test pass whatever the cores
/// allocate
#[test]
fn counts_this_threads_allocations_and_reallocations() {
    let layout = Layout::new::<u64>();
    let counts = allocations_in(|| {
        // SAFETY: the layout isn't zero-sized, each pointer is checked before it's used, and each
        // block is freed once with the layout it has
        unsafe {
            let zeroed = alloc_zeroed(layout);
            assert!(!zeroed.is_null());
            dealloc(zeroed, layout);

            let block = alloc(layout);
            assert!(!block.is_null());
            let grown = realloc(block, layout, 2 * layout.size());
            assert!(!grown.is_null());
            dealloc(grown, Layout::array::<u64>(2).unwrap());
        }
    });
    assert_eq!(
        counts,
        Counts {
            allocations: 2,
            reallocations: 1,
        }
    );
}
