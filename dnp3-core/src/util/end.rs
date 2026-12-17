// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Why a communication session ended.

use crate::link::error::LinkFault;

/// Why a master's communication session ended, which your I/O code passes to
/// [`Session::end`](crate::master::Session::end) when the connection ends
///
/// For a connection that closed, either [`Disconnected`](Self::Disconnected) or
/// [`Io`](Self::Io) is fine: both fail the master's tasks with an error of the kind
/// [`TaskErrorKind::NoConnection`](crate::master::TaskErrorKind::NoConnection), and `Io` keeps
/// the error's kind.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EndReason {
    /// The connection was lost, without an I/O error to say why, as when a read returns no bytes
    Disconnected,
    /// Communication was disabled
    Disabled,
    /// Communication was shut down, or the I/O loop was cancelled: what a dropped
    /// [`Session`](crate::master::Session) reports, after which the master can still begin
    /// another session
    Shutdown,
    /// The link layer failed
    Link(LinkFault),
    /// A read or a write on the underlying channel failed
    Io(IoFault),
}

impl core::fmt::Display for EndReason {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            EndReason::Disconnected => f.write_str("disconnected"),
            EndReason::Disabled => f.write_str("disabled"),
            EndReason::Shutdown => f.write_str("shutdown"),
            EndReason::Link(fault) => write!(f, "{fault}"),
            EndReason::Io(fault) => write!(f, "{fault}"),
        }
    }
}

// the fault a link or I/O failure carries is in the text, so it isn't also a source
impl core::error::Error for EndReason {}

/// An I/O failure of the underlying channel
///
/// Opaque, so that new causes are additive. Without the `std` feature, nothing can create one: I/O
/// code reports a lost connection as [`EndReason::Disconnected`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct IoFault(IoRepr);

/// What an [`IoFault`] holds: the kind of the I/O error
#[cfg(feature = "std")]
type IoRepr = std::io::ErrorKind;

/// What an [`IoFault`] holds: nothing, since only `std` has I/O errors
#[cfg(not(feature = "std"))]
type IoRepr = !;

#[cfg(feature = "std")]
// both builds have a `Display`, so this one gets no feature badge
#[cfg_attr(docsrs, doc(auto_cfg = false))]
impl core::fmt::Display for IoFault {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(not(feature = "std"))]
impl core::fmt::Display for IoFault {
    fn fmt(&self, _: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self.0 {}
    }
}

impl core::error::Error for IoFault {}

#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
impl From<std::io::ErrorKind> for IoFault {
    fn from(kind: std::io::ErrorKind) -> Self {
        Self(kind)
    }
}
