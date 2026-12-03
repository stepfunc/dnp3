// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::atomic::{AtomicBool, Ordering};

/// Whether masters created after this point parse zero-length strings, which the bindings set for
/// every session at once
static PARSE_ZERO_LENGTH_STRINGS: AtomicBool = AtomicBool::new(false);

pub(crate) fn zero_length_strings_parsed() -> bool {
    PARSE_ZERO_LENGTH_STRINGS.load(Ordering::Relaxed)
}

pub(crate) fn parse_zero_length_strings(enabled: bool) {
    PARSE_ZERO_LENGTH_STRINGS.store(enabled, Ordering::Relaxed);
    // the outstation still reads the library's own setting
    dnp3::app::options::parse_zero_length_strings(enabled);
}
