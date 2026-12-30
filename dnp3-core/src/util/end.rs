// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Why a communication session ended.

use crate::link::error::LinkFault;

/// Why a master's communication session ended, which your I/O code passes to
/// [`Session::end`](crate::master::Session::end)
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EndReason {
    /// The connection was lost, without an I/O error to say why, as when a read returns no bytes
    #[error("disconnected")]
    Disconnected,
    /// Communication was disabled
    #[error("disabled")]
    Disabled,
    /// Communication was shut down. A dropped [`Session`](crate::master::Session) reports this
    #[error("shutdown")]
    Shutdown,
    /// The link layer failed
    #[error(transparent)]
    Link(LinkFault),
    /// A read or a write on the underlying channel failed
    #[error(transparent)]
    Io(IoFault),
}

/// An I/O failure of the underlying channel
///
/// Built from a `std::io::ErrorKind` with the `std` feature. Without it, report a lost connection
/// as [`EndReason::Disconnected`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct IoFault(IoRepr);

/// What an [`IoFault`] holds: the kind of the I/O error
#[cfg(feature = "std")]
type IoRepr = std::io::ErrorKind;

/// What an [`IoFault`] holds: nothing, since only `std` has I/O errors
#[cfg(not(feature = "std"))]
type IoRepr = !;

#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
impl From<std::io::ErrorKind> for IoFault {
    fn from(kind: std::io::ErrorKind) -> Self {
        Self(kind)
    }
}
