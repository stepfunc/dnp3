// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The sans-I/O outstation.
//!
//! [`Outstation`] owns all application-layer protocol state, response buffers, handler callbacks,
//! the access to its database, the frames it sends and the frames it receives; it has no clock,
//! so your I/O code passes the time.

mod broadcast;
mod context;
mod control;
mod core;
#[cfg(test)]
pub(crate) mod core_harness;
pub(crate) mod deferred;
mod non_read;
mod phase;
#[cfg(test)]
mod read_arm_tests;
mod request;
mod response;
mod state;
#[cfg(test)]
mod tests;
mod unsolicited;
mod write;

pub use self::core::Outstation;
