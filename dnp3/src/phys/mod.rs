// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Physical I/O and datagram handling.

pub(crate) use dnp3_core::driver::PhysAddr;
pub(crate) use layer::*;
pub(crate) use socket::*;

mod display;
mod layer;
mod socket;
#[cfg(test)]
#[cfg(feature = "enable-tls")]
mod tls_tests;
pub(crate) mod udp;
