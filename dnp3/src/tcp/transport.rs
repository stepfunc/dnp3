// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::net::SocketAddr;

use tokio::net::TcpListener;

use crate::app::{BoxedListener, Listener, NullListener};
use crate::link::LinkErrorMode;
use crate::tcp::{
    ChannelLoggingMode, ClientConnectionHandler, ClientState, EndpointList, PostConnectionHandler,
};

/// A TCP or TLS client: where it connects, and how it treats the connection
///
/// Masters and outstations both take one. Start from [`TcpClient::new`] with a list of endpoints,
/// or from [`TcpClient::with_handler`] to decide each connection attempt yourself.
pub struct TcpClient {
    pub(crate) handler: Box<dyn ClientConnectionHandler>,
    pub(crate) link_error_mode: LinkErrorMode,
    pub(crate) no_delay: bool,
    pub(crate) channel_logging: ChannelLoggingMode,
    pub(crate) listener: Box<dyn BoxedListener<ClientState>>,
    pub(crate) post_connection: PostConnectionHandler,
}

impl std::fmt::Debug for TcpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TcpClient")
            .field("endpoint", &self.handler.endpoint_span_name())
            .field("link_error_mode", &self.link_error_mode)
            .field("no_delay", &self.no_delay)
            .field("channel_logging", &self.channel_logging)
            .finish_non_exhaustive()
    }
}

impl TcpClient {
    /// A client that connects to the endpoints in `endpoints`, in order
    pub fn new(endpoints: EndpointList) -> Self {
        Self::with_handler(endpoints.into_handler())
    }

    /// A client whose connection attempts `handler` decides
    pub fn with_handler(handler: Box<dyn ClientConnectionHandler>) -> Self {
        Self {
            handler,
            link_error_mode: LinkErrorMode::Close,
            no_delay: true,
            channel_logging: ChannelLoggingMode::default(),
            listener: Box::new(NullListener),
            post_connection: PostConnectionHandler::Tcp,
        }
    }

    /// What a malformed link frame does to the connection (default: [`LinkErrorMode::Close`])
    #[must_use]
    pub fn link_error_mode(self, value: LinkErrorMode) -> Self {
        Self {
            link_error_mode: value,
            ..self
        }
    }

    /// Set `TCP_NODELAY` on the connection (default: true)
    ///
    /// True disables Nagle's algorithm, so the OS sends each frame as soon as it is written,
    /// which suits DNP3. False lets the OS combine small writes, which can lower the number of
    /// segments at the cost of latency.
    #[must_use]
    pub fn no_delay(self, value: bool) -> Self {
        Self {
            no_delay: value,
            ..self
        }
    }

    /// How the client logs its failed attempts to connect (default: [`ChannelLoggingMode::Verbose`])
    #[must_use]
    pub fn channel_logging(self, value: ChannelLoggingMode) -> Self {
        Self {
            channel_logging: value,
            ..self
        }
    }

    /// Receives the client's connection state (default: none)
    #[must_use]
    pub fn listener<L: Listener<ClientState> + 'static>(self, value: L) -> Self {
        Self {
            listener: Box::new(value),
            ..self
        }
    }

    /// Secure the connection with TLS (default: plain TCP)
    ///
    /// A handshake that takes longer than 5 seconds fails the attempt.
    #[cfg(feature = "tls")]
    #[cfg_attr(docsrs, doc(cfg(feature = "tls")))]
    #[must_use]
    pub fn tls(self, value: crate::tcp::tls::TlsClientConfig) -> Self {
        Self {
            post_connection: PostConnectionHandler::Tls(value),
            ..self
        }
    }

    /// Whether the connection uses TLS, for the names of spans
    pub(crate) fn is_tls(&self) -> bool {
        !matches!(self.post_connection, PostConnectionHandler::Tcp)
    }
}

/// Where a TCP server accepts connections
///
/// Master and outstation servers both take one.
#[derive(Debug)]
pub struct TcpServer {
    bind: Bind,
    pub(crate) no_delay: bool,
}

#[derive(Debug)]
enum Bind {
    Address(SocketAddr),
    Listener(TcpListener),
}

impl TcpServer {
    /// A server that binds `addr` when it starts
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            bind: Bind::Address(addr),
            no_delay: true,
        }
    }

    /// A server that accepts on a listener you have already bound
    pub fn from_listener(listener: TcpListener) -> Self {
        Self {
            bind: Bind::Listener(listener),
            no_delay: true,
        }
    }

    /// Set `TCP_NODELAY` on each accepted connection (default: true)
    ///
    /// See [`TcpClient::no_delay`].
    #[must_use]
    pub fn no_delay(self, value: bool) -> Self {
        Self {
            no_delay: value,
            ..self
        }
    }

    /// The listener, bound now if it was given as an address
    pub(crate) async fn bind(self) -> std::io::Result<TcpListener> {
        match self.bind {
            Bind::Address(addr) => TcpListener::bind(addr).await,
            Bind::Listener(listener) => Ok(listener),
        }
    }
}
