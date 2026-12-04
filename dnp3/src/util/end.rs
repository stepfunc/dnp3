// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Why a communication session ended.

use crate::link::error::LinkFault;

/// Why a communication session ended
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum EndReason {
    /// Communication was disabled
    Disabled,
    /// Communication was permanently shut down
    Shutdown,
    /// The link layer failed
    Link(LinkFault),
    /// The underlying channel failed or closed
    Io(IoFault),
}

impl std::fmt::Display for EndReason {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            EndReason::Disabled => f.write_str("disabled"),
            EndReason::Shutdown => f.write_str("shutdown"),
            EndReason::Link(fault) => write!(f, "{fault}"),
            EndReason::Io(fault) => write!(f, "{fault}"),
        }
    }
}

impl From<LinkFault> for EndReason {
    fn from(fault: LinkFault) -> Self {
        EndReason::Link(fault)
    }
}

/// An I/O failure of the underlying channel, including the channel closing
///
/// Opaque, so that new causes are additive.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct IoFault {
    kind: std::io::ErrorKind,
}

impl std::fmt::Display for IoFault {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.kind)
    }
}

// conversions from std I/O errors, kept together so that a `no_std` build can leave them out
impl From<std::io::ErrorKind> for IoFault {
    fn from(kind: std::io::ErrorKind) -> Self {
        Self { kind }
    }
}

impl From<std::io::Error> for EndReason {
    fn from(err: std::io::Error) -> Self {
        EndReason::Io(err.kind().into())
    }
}
