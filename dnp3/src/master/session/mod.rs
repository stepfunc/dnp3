// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master: a sans-I/O core and the Tokio driver that runs it.
//!
//! [`core::MasterCore`] owns the associations, the task in progress with its solicited response
//! phase, the transmit buffer, and the transport and link layers that carry what it sends and
//! receives. It schedules tasks, stages requests and confirms, formats their frames and the link
//! layer's replies, and parses what it reads, and never does I/O or reads a clock.
//! [`task::MasterTask`] passes it the time, writes what it offers, reads what its read arm asks
//! for, waits for handle messages and the deadline, and hands it the input the read arm yields.

pub(crate) mod core;
#[cfg(test)]
pub(crate) mod core_harness;
mod phase;
pub(crate) mod read;
mod started;
pub(crate) mod task;

#[cfg(test)]
mod tests;
