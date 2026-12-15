// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio driver of the master: [`task::MasterRunner`] takes what the handles ask for, passes
//! the sans-I/O master the time, and does the one thing each of its polls returns: writes the
//! bytes it offers, runs the handling of the input it hands over, or reads into the space it
//! lends until a handle message or the deadline comes first. A disable or a shutdown, which the
//! handles set in the channel's run state, ends a write or a read at once.

mod driver;
pub(crate) mod task;
#[cfg(test)]
mod tests;
