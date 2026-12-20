// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// How the link layer handles a malformed frame
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum LinkErrorMode {
    /// Skip the malformed bytes and keep reading. Use this on serial ports, and on TCP through
    /// a terminal server.
    Discard,
    /// End the session. Suitable for TCP, which corrects errors itself.
    Close,
}

/// Whether a link frame can span more than one read of the physical layer
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LinkReadMode {
    /// A stream (TCP, serial): a frame can span reads
    Stream,
    /// Datagrams (UDP): each frame is within one datagram
    Datagram,
}

/// What the link layer reads
#[derive(Copy, Clone, Debug)]
pub(crate) enum LinkConfig {
    /// A stream, such as TCP, TLS or a serial port, whose frames may span reads, treating a
    /// malformed frame as the error mode says
    Stream(LinkErrorMode),
    /// A UDP socket, whose reads return whole datagrams, treating frames that span datagrams as
    /// the read mode says. Malformed frames are discarded, since any sender can send one.
    Udp(LinkReadMode),
}

impl LinkConfig {
    pub(crate) const fn error_mode(self) -> LinkErrorMode {
        match self {
            Self::Stream(error_mode) => error_mode,
            Self::Udp(_) => LinkErrorMode::Discard,
        }
    }

    pub(crate) const fn read_mode(self) -> LinkReadMode {
        match self {
            Self::Stream(_) => LinkReadMode::Stream,
            Self::Udp(read_mode) => read_mode,
        }
    }

    /// Whether reads return whole datagrams, which decides the space each gets
    pub(crate) const fn datagram_socket(self) -> bool {
        matches!(self, Self::Udp(_))
    }

    #[cfg(test)]
    pub(crate) const fn test() -> Self {
        Self::Stream(LinkErrorMode::Close)
    }
}
