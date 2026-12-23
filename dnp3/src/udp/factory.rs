// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! UDP endpoint construction for channel runners.

use std::net::SocketAddr;

use crate::phys::{udp::UdpLayer, PhysLayer};

/// Opens the socket of a UDP channel
pub(crate) enum UdpFactory {
    /// A socket that exchanges datagrams with any remote address
    Bound(SocketAddr),
    /// A socket that exchanges datagrams only with `remote`
    Connected {
        local: SocketAddr,
        remote: SocketAddr,
    },
}

impl UdpFactory {
    pub(crate) async fn open(&self) -> std::io::Result<PhysLayer> {
        let layer = match *self {
            Self::Bound(local) => UdpLayer::bind(local).await?,
            Self::Connected { local, remote } => UdpLayer::connect(local, remote).await?,
        };
        Ok(PhysLayer::udp(layer))
    }
}
