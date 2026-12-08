// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::fmt;
use core::net::SocketAddr;

/// Source or destination at the physical layer from which a link frame was read/written: a
/// socket address on an unconnected UDP socket, and none on a stream or a connected UDP socket,
/// which have one peer. A frame that answers another, such as a link-layer reply or the confirm of
/// an unsolicited response, goes to where that frame came from, so the I/O code writes each chunk
/// to its own destination.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct PhysAddr(Option<SocketAddr>);

impl PhysAddr {
    /// No physical address, as on a stream or a connected UDP socket
    pub const NONE: Self = Self(None);

    /// The socket address, if there is one
    pub const fn socket_addr(self) -> Option<SocketAddr> {
        self.0
    }
}

impl From<SocketAddr> for PhysAddr {
    fn from(value: SocketAddr) -> Self {
        Self(Some(value))
    }
}

// the UDP layer logs a destination with Debug, as `None` or `Udp(address)`
impl fmt::Debug for PhysAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => f.write_str("None"),
            Some(addr) => f.debug_tuple("Udp").field(&addr).finish(),
        }
    }
}
