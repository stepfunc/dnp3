// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::net::SocketAddr;

use crate::app::RetryStrategy;
use crate::link::LinkReadMode;

/// The local UDP socket of a master
///
/// The socket is bound when the channel is enabled. A failure to bind it, or to use it, is retried.
#[derive(Copy, Clone, Debug)]
pub struct UdpEndpoint {
    pub(crate) local: SocketAddr,
    pub(crate) read_mode: LinkReadMode,
    pub(crate) retry: RetryStrategy,
}

impl UdpEndpoint {
    /// A socket bound to `local`
    ///
    /// An IPv4 socket can't reach an IPv6 outstation, nor the reverse, except that on Linux a
    /// socket bound to `[::]` reaches both by default.
    pub fn new(local: SocketAddr) -> Self {
        Self {
            local,
            read_mode: LinkReadMode::Datagram,
            retry: RetryStrategy::default(),
        }
    }

    /// How link frames are read from datagrams (default: [`LinkReadMode::Datagram`])
    #[must_use]
    pub fn read_mode(self, value: LinkReadMode) -> Self {
        Self {
            read_mode: value,
            ..self
        }
    }

    /// Delays before binding again after the socket fails to bind or fails while in use
    /// (default: [`RetryStrategy::default`])
    #[must_use]
    pub fn retry(self, value: RetryStrategy) -> Self {
        Self {
            retry: value,
            ..self
        }
    }
}
