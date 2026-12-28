// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Period;
use crate::phys::PhysLayer;
use std::net::SocketAddr;
use tokio::net::TcpStream;

/// Why an attempt to connect to an address failed
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConnectError {
    #[error("unable to create a socket: {0}")]
    Socket(std::io::Error),
    #[error("unable to bind the socket to {0}: {1}")]
    Bind(SocketAddr, std::io::Error),
    #[error("no connection within the timeout of {0}")]
    Timeout(Period),
    #[error("{0}")]
    Connect(std::io::Error),
    #[cfg(feature = "tls")]
    #[error("{0}")]
    Handshake(crate::tcp::tls::HandshakeError),
}

pub(crate) enum PostConnectionHandler {
    Tcp,
    #[cfg(feature = "tls")]
    Tls(crate::tcp::tls::TlsClientConfig),
}

impl PostConnectionHandler {
    pub(crate) async fn post_connect(&self, socket: TcpStream) -> Result<PhysLayer, ConnectError> {
        match self {
            Self::Tcp => Ok(PhysLayer::tcp(socket)),
            #[cfg(feature = "tls")]
            Self::Tls(config) => config
                .handle_connection(socket)
                .await
                .map_err(ConnectError::Handshake),
        }
    }
}
