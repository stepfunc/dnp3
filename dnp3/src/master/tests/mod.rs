// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The tests of what the Tokio driver adds to the master: frames on mock I/O, the order of its
//! reads and writes, how a session ends, reconnection, and the handles' requests

pub(crate) mod harness;

mod controls;
mod file;
mod link_frames;
mod outcomes;
mod read_errors;
mod read_types;
mod reconnect;
mod restart;
mod scheduling;
mod time_sync;
