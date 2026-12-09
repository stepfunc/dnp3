// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The sans-I/O master.
//!
//! [`core::Master`] owns the associations, the task in progress with its solicited response
//! phase, the transmit buffer, and the transport and link layers that carry what it sends and
//! receives. It schedules tasks, stages requests and confirms, formats their frames and the link
//! layer's replies, and parses what it reads, and never does I/O or reads a clock: your I/O code
//! passes it the time and does the one thing each poll returns: writes the bytes it offers, runs
//! the handling of the input it hands over, or reads into the space it lends.

pub(crate) mod core;
#[cfg(test)]
pub(crate) mod core_harness;
mod phase;
pub(crate) mod read;
mod started;

#[cfg(test)]
mod tests;
