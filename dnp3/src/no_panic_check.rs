// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links the functions of this crate marked `no_panic`, the count of bytes a write took, into the
//! test binary with input the compiler can't know, so the link fails if the optimizer can't remove
//! every path to a panic from one of them. The parsers and the rest of the receive path are
//! checked in `dnp3-core`.
//!
//! Built by the `no-panic` CI job with `--cfg dnp3_no_panic`, in release with LTO and one
//! codegen unit.

use core::hint::black_box;

use crate::phys::WriteProgress;

#[test]
fn write_progress_with_unknown_counts() {
    let mut progress = WriteProgress::default();
    for count in black_box([0, 1, 291, usize::MAX]) {
        progress.wrote(black_box(count));
    }
    black_box(progress);
}
