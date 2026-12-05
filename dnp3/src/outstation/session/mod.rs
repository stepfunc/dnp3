// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Sans-I/O outstation protocol core and thin Tokio driver.
//!
//! [`OutstationCore`](self::core::OutstationCore) owns all application-layer protocol state, response buffers,
//! handler callbacks, the owner of its database, and the formatting of the frames it sends; it has
//! no clock, so its caller passes the time.
//! [`OutstationTask`](crate::outstation::session::task::OutstationTask) is a thin Tokio driver
//! that wires it to a transport [`Reader`](crate::transport::real::reader::Reader),
//! [`PhysLayer`](crate::phys::PhysLayer), its clock, and the change notifications of a
//! [`DatabaseHandle`](crate::outstation::database::DatabaseHandle).

mod broadcast;
mod context;
mod control;
mod core;
#[cfg(test)]
pub(crate) mod core_harness;
pub(crate) mod deferred;
mod non_read;
mod phase;
mod request;
mod response;
mod state;
pub(crate) mod task;
#[cfg(test)]
mod tests;
mod unsolicited;
mod write;
