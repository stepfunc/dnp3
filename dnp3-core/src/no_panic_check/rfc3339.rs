// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::hint::black_box;

use super::{input, Source};

/// RFC 3339 UTC formatting for any `u64` millisecond timestamp
#[no_panic::no_panic]
fn format_rfc3339(millis: u64) -> usize {
    let formatted = crate::util::rfc3339::FormattedUtcMillis::new(millis);
    black_box(formatted.as_str()).len()
}

#[test]
fn rfc3339_with_unknown_input() {
    let data = black_box(input());
    let mut source = Source(&data);
    black_box(format_rfc3339(source.u64()));
}
