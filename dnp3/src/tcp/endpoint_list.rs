// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::net::SocketAddr;
use std::time::Duration;

use crate::app::ConnectStrategy;
use crate::tcp::connector::SimpleConnectHandler;
use crate::tcp::{ClientConnectionHandler, Endpoint};

/// List of IP endpoints, and how a TCP client connects to them
///
/// You can write IP addresses or DNS names and the port to connect to. e.g. `"127.0.0.1:20000"` or `"dnp3.myorg.com:20000"`.
///
/// The main endpoint is always favoured. When a successful connection is established, it resets the next endpoint
/// to try, meaning if the connection is lost, the main endpoint will be retried first, then the other endpoints
/// in the order they were defined.
///
/// An attempt that is cut short because the channel was disabled still counts as one: once the channel is
/// enabled again, the client goes on to the next endpoint, or waits the current retry delay first if it has
/// tried them all.
#[derive(Clone, Debug)]
pub struct EndpointList {
    pub(crate) endpoints: Vec<String>,
    pub(crate) connect_strategy: ConnectStrategy,
    pub(crate) local_endpoint: Option<SocketAddr>,
    pub(crate) connect_timeout: Option<Duration>,
}

impl EndpointList {
    pub(crate) fn endpoints(self) -> Vec<Endpoint> {
        self.endpoints.into_iter().map(Endpoint::from).collect()
    }

    /// Create a list with a main endpoint
    pub fn new(addr: impl Into<String>) -> Self {
        Self {
            endpoints: vec![addr.into()],
            connect_strategy: ConnectStrategy::default(),
            local_endpoint: None,
            connect_timeout: None,
        }
    }

    /// Add a fail-over endpoint, tried after those already in the list
    #[must_use]
    pub fn add_endpoint(mut self, addr: impl Into<String>) -> Self {
        self.endpoints.push(addr.into());
        self
    }

    /// Delays between connection attempts (default: [`ConnectStrategy::default`])
    #[must_use]
    pub fn connect_strategy(self, value: ConnectStrategy) -> Self {
        Self {
            connect_strategy: value,
            ..self
        }
    }

    /// Local address the socket binds to (default: any adapter, with a port the OS assigns)
    #[must_use]
    pub fn local_endpoint(self, value: SocketAddr) -> Self {
        Self {
            local_endpoint: Some(value),
            ..self
        }
    }

    /// Time a connection attempt may take, which can be less than the OS's (default: the OS's)
    #[must_use]
    pub fn connect_timeout(self, value: Duration) -> Self {
        Self {
            connect_timeout: Some(value),
            ..self
        }
    }

    /// The handler a [`TcpClient`](crate::tcp::TcpClient) built from this list uses, for wrapping
    /// in a [`ClientConnectionHandler`] of your own
    pub fn into_handler(self) -> Box<dyn ClientConnectionHandler> {
        SimpleConnectHandler::create(self)
    }
}
