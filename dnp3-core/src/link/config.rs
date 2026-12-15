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

/// How the link layer reads frames: its error mode and its read mode
#[derive(Copy, Clone, Debug)]
pub(crate) struct LinkConfig {
    pub(crate) error_mode: LinkErrorMode,
    pub(crate) read_mode: LinkReadMode,
}

impl LinkConfig {
    pub(crate) const fn stream(error_mode: LinkErrorMode) -> Self {
        Self {
            error_mode,
            read_mode: LinkReadMode::Stream,
        }
    }

    #[cfg(test)]
    pub(crate) const fn datagram(error_mode: LinkErrorMode) -> Self {
        Self {
            error_mode,
            read_mode: LinkReadMode::Datagram,
        }
    }

    #[cfg(test)]
    pub(crate) const fn test() -> Self {
        Self {
            error_mode: LinkErrorMode::Close,
            read_mode: LinkReadMode::Stream,
        }
    }
}
