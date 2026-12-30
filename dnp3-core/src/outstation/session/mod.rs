// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The sans-I/O outstation.
//!
//! [`Outstation`] owns the outstations of a channel, each with its application-layer protocol
//! state, response buffers, handler callbacks and the access to its database, and the frames they
//! send and receive; it has no clock, so your I/O code passes the time.

pub(crate) mod admission;
mod broadcast;
mod context;
mod control;
mod core;
#[cfg(test)]
pub(crate) mod core_harness;
// logging is left out, since the check can't see into a logger
#[cfg(all(test, dnp3_no_panic, not(any(feature = "tracing", feature = "log"))))]
pub(crate) mod no_panic_steps;
mod non_read;
mod phase;
pub(crate) mod queued;
#[cfg(test)]
mod receive_tests;
mod request;
mod response;
mod state;
mod station;
#[cfg(test)]
mod tests;
mod unsolicited;
mod write;

pub use self::core::*;
