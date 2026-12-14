// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The no-panic check's canary, which must fail to link
//!
//! `canary` panics when its argument is zero. `.github/scripts/no-panic-check.sh` links this test
//! with the settings it links the harnesses with and requires the link to fail on `canary`. If it
//! ever links, the check has stopped detecting panics, and a clean link of the harnesses proves
//! nothing.

#![cfg(dnp3_no_panic)]

use std::hint::black_box;

#[no_panic::no_panic]
fn canary(divisor: u8) -> u8 {
    100 / divisor
}

#[test]
fn canary_must_not_link() {
    // taking its address links a standalone copy that knows nothing about its argument
    black_box::<fn(u8) -> u8>(canary);
}
