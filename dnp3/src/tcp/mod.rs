// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub use channel_logging::*;
pub use client_state::*;
pub(crate) use connect::*;
pub use connector::*;
pub use endpoint::*;
pub use endpoint_list::*;
pub use master::*;
pub use outstation::*;
pub use server_handle::*;
pub use transport::*;

/// Entry points and types for TLS
#[cfg(feature = "tls")]
#[cfg_attr(docsrs, doc(cfg(feature = "tls")))]
pub mod tls;

mod accept;
mod channel_logging;
mod client_state;
mod connect;
mod connector;
mod endpoint;
mod endpoint_list;
mod master;
mod no_delay;
mod outstation;
mod server_handle;
mod task_pool;
mod transport;

pub(crate) mod client;

#[cfg(test)]
mod spawn_tests;
