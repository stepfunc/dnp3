// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// the events waiting to be sent, or to be confirmed
pub(crate) mod buffer;
/// the events of one class and type
mod group;
/// the diagnostic of an event dropped from a response
pub(crate) mod log;
/// visits events of several groups in the order they were inserted
mod oldest_first;
/// queues that share a fixed number of slots
mod queue;
/// an event in the buffer
pub(crate) mod record;
/// module level traits and impls
pub(crate) mod traits;
/// the generated encoding and time fallback of each event variation
mod variation;
/// low-level types and functions for event writing
pub(crate) mod write_fn;
/// event writing
pub(crate) mod writer;

#[cfg(test)]
mod tests;
