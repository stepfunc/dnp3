// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The tests of what the Tokio driver adds to the outstation: frames on mock I/O, wakeups, timing
//! under a real clock, and reconnection

pub(crate) mod harness;

/// a control callback that takes real time
mod controls;
/// events left unconfirmed by a dropped connection
mod read_states;
/// an ordinary request and response at each decode level
mod request_filtering;
/// a change through the handle after a long idle
mod timeouts;
