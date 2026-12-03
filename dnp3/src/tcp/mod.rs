// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub(crate) use connect::PostConnectionHandler;
pub use connector::*;
pub use endpoint_list::*;
pub use master::*;
pub use no_delay::*;
pub use outstation::*;
pub use server_handle::*;
pub use transport::*;

/// Entry points and types for TLS
#[cfg(feature = "enable-tls")]
pub mod tls;

mod accept;
mod connect;
mod connector;
mod endpoint_list;
mod master;
mod no_delay;
mod outstation;
mod server_handle;
mod transport;

pub(crate) mod client;

#[cfg(test)]
mod spawn_tests;

/// state of TCP client connection
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClientState {
    /// client is disabled
    Disabled,
    /// client attempting to establish a connection
    Connecting,
    /// client is connected
    Connected,
    /// client is waiting to retry after a failed attempt to connect
    WaitAfterFailedConnect(std::time::Duration),
    /// client is waiting to retry after a disconnection
    WaitAfterDisconnect(std::time::Duration),
    /// client has been shut down
    Shutdown,
}
