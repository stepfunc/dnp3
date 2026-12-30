// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tests that a running master and outstation don't allocate
//!
//! Each test runs a master and an outstation of `dnp3-core` against each other in memory, through
//! the same public calls any I/O loop makes. It completes the startup sequence, warms up for two
//! cycles, then counts what its own thread asks of the allocator over 64 complete cycles. It checks
//! that the cycles ran, exactly as often as expected, and that none of them allocated or
//! reallocated. The work an application starts (adding associations, polls or requests) may
//! allocate, and the tests do all of it before they measure.
//!
//! The counts are per thread, so the tests can run in parallel. What a Tokio driver allocates is
//! outside them.

mod counting;
mod fixture;
mod keep_alive;
mod octet_strings;
mod polls;
mod time_sync;
mod unsolicited;
